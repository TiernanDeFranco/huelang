//! Test per-user Hue Setup against an isolated registry key and process PATH.
#[path = "../windows_release.rs"]
mod common;
use clap::Parser;
use common::*;
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Exercise isolated Hue setup with a scratch key and process-only PATH")]
struct Args {
    setup: PathBuf,
    test_key: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    windows_only()?;
    #[cfg(windows)]
    return windows::smoke(&args.setup, &args.test_key);
    #[cfg(not(windows))]
    {
        let _ = args;
        unreachable!()
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        env,
        ffi::c_void,
        fs, io,
        os::windows::ffi::OsStrExt,
        path::Path,
        process::Command,
        ptr::{null, null_mut},
        thread,
        time::{Duration, Instant},
    };

    const HKCU: isize = 0x80000001_u32 as i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const NOT_FOUND: i32 = 2;
    const SILENT: &[&str] = &["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"];
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            h: isize,
            subkey: *const u16,
            opt: u32,
            access: u32,
            result: *mut isize,
        ) -> i32;
        fn RegCreateKeyExW(
            h: isize,
            subkey: *const u16,
            reserved: u32,
            class: *mut u16,
            opt: u32,
            access: u32,
            security: *const c_void,
            result: *mut isize,
            disposition: *mut u32,
        ) -> i32;
        fn RegCloseKey(h: isize) -> i32;
        fn RegQueryValueExW(
            h: isize,
            name: *const u16,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            bytes: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            h: isize,
            name: *const u16,
            reserved: u32,
            kind: u32,
            data: *const u8,
            bytes: u32,
        ) -> i32;
        fn RegDeleteValueW(h: isize, value: *const u16) -> i32;
        fn RegDeleteKeyW(h: isize, subkey: *const u16) -> i32;
        fn RegQueryInfoKeyW(
            h: isize,
            class: *mut u16,
            class_len: *mut u32,
            reserved: *mut u32,
            subkeys: *mut u32,
            max_subkey: *mut u32,
            max_class: *mut u32,
            values: *mut u32,
            max_name: *mut u32,
            max_value: *mut u32,
            sec_desc: *mut u32,
            last_write: *mut c_void,
        ) -> i32;
    }
    #[link(name = "version")]
    unsafe extern "system" {
        fn GetFileVersionInfoSizeW(path: *const u16, unused: *mut u32) -> u32;
        fn GetFileVersionInfoW(
            path: *const u16,
            unused: u32,
            bytes: u32,
            result: *mut c_void,
        ) -> i32;
        fn VerQueryValueW(
            block: *const c_void,
            subblock: *const u16,
            result: *mut *const c_void,
            words: *mut u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ExpandEnvironmentStringsW(source: *const u16, target: *mut u16, capacity: u32) -> u32;
    }
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }
    fn status(code: i32) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code).into())
        }
    }
    fn status_or_missing(code: i32) -> Result<()> {
        if code == NOT_FOUND {
            Ok(())
        } else {
            status(code)
        }
    }
    struct Key(isize);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    fn open(path: &str) -> Result<Option<Key>> {
        let mut out = 0;
        let result = unsafe { RegOpenKeyExW(HKCU, wide(path).as_ptr(), 0, KEY_READ, &mut out) };
        if result == NOT_FOUND {
            return Ok(None);
        }
        status(result)?;
        Ok(Some(Key(out)))
    }
    fn create(path: &str) -> Result<Key> {
        let mut out = 0;
        status(unsafe {
            RegCreateKeyExW(
                HKCU,
                wide(path).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut out,
                null_mut(),
            )
        })?;
        Ok(Key(out))
    }
    fn erase(path: &str) -> Result<()> {
        status_or_missing(unsafe { RegDeleteKeyW(HKCU, wide(path).as_ptr()) })
    }
    fn empty(key: &Key) -> Result<bool> {
        let (mut keys, mut values) = (0, 0);
        status(unsafe {
            RegQueryInfoKeyW(
                key.0,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut keys,
                null_mut(),
                null_mut(),
                &mut values,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        })?;
        Ok(keys == 0 && values == 0)
    }
    fn seed_path(path: &str, value: Option<&str>) -> Result<()> {
        let key = create(path)?;
        let name = wide("Path");
        if let Some(value) = value {
            let data = wide(value);
            status(unsafe {
                RegSetValueExW(
                    key.0,
                    name.as_ptr(),
                    0,
                    REG_EXPAND_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2).try_into()?,
                )
            })
        } else {
            status_or_missing(unsafe { RegDeleteValueW(key.0, name.as_ptr()) })
        }
    }
    fn path_value(path: &str) -> Result<Option<(String, u32)>> {
        let Some(key) = open(path)? else {
            return Ok(None);
        };
        let name = wide("Path");
        let (mut bytes, mut kind) = (0, 0);
        let result = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null_mut(),
                &mut kind,
                null_mut(),
                &mut bytes,
            )
        };
        if result == NOT_FOUND {
            return Ok(None);
        }
        status(result)?;
        if ![REG_SZ, REG_EXPAND_SZ].contains(&kind) || bytes % 2 != 0 {
            return Err(
                format!("Unexpected scratch PATH registry format: {kind}, {bytes} bytes").into(),
            );
        }
        let mut data = vec![0u16; (bytes / 2) as usize];
        status(unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null_mut(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        })?;
        let slice = data
            .get(..(bytes / 2) as usize)
            .ok_or("Scratch PATH changed while reading")?;
        let length = slice.iter().position(|&x| x == 0).unwrap_or(slice.len());
        Ok(Some((String::from_utf16(&slice[..length])?, kind)))
    }
    fn expect_path(path: &str, value: Option<&str>, kind: u32) -> Result<()> {
        let current = path_value(path)?;
        let expected = value.map(|v| (v.to_owned(), kind));
        if current != expected {
            return Err(format!(
                "Unexpected scratch PATH: expected {expected:?}, found {current:?}"
            )
            .into());
        }
        Ok(())
    }
    fn file_description(path: &Path) -> Result<Option<String>> {
        let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), null_mut()) };
        if size == 0 {
            return Ok(None);
        }
        let mut resource = vec![0u32; (size as usize).div_ceil(4)];
        if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, resource.as_mut_ptr().cast()) } == 0
        {
            return Ok(None);
        }
        let query = |key: &str| -> Option<(*const c_void, u32)> {
            let mut ptr = null();
            let mut len = 0;
            (unsafe {
                VerQueryValueW(
                    resource.as_ptr().cast(),
                    wide(key).as_ptr(),
                    &mut ptr,
                    &mut len,
                )
            } != 0
                && !ptr.is_null())
            .then_some((ptr, len))
        };
        let Some((translations, bytes)) = query(r"\VarFileInfo\Translation") else {
            return Ok(None);
        };
        for language in
            unsafe { std::slice::from_raw_parts(translations.cast::<u16>(), (bytes / 2) as usize) }
                .chunks_exact(2)
        {
            let path = format!(
                r"\StringFileInfo\{:04x}{:04x}\FileDescription",
                language[0], language[1]
            );
            if let Some((ptr, len)) = query(&path) {
                let data = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize) };
                let length = data.iter().position(|&x| x == 0).unwrap_or(data.len());
                return Ok(Some(
                    String::from_utf16(&data[..length])?.trim_end().to_owned(),
                ));
            }
        }
        Ok(None)
    }
    fn expand(input: &str) -> Result<String> {
        let input = wide(input);
        let count = unsafe { ExpandEnvironmentStringsW(input.as_ptr(), null_mut(), 0) };
        if count == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut buf = vec![0; count as usize];
        let actual = unsafe { ExpandEnvironmentStringsW(input.as_ptr(), buf.as_mut_ptr(), count) };
        if actual == 0 || actual > count {
            return Err("Unable to expand scratch process PATH".into());
        }
        Ok(String::from_utf16(&buf[..(actual - 1) as usize])?)
    }
    fn wait_uninstall(log: &Path) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(bytes) = fs::read(log) {
                let text = decode_log(&bytes);
                if text.trim_end().ends_with("Log closed.") {
                    if !text.contains("Uninstallation process succeeded.") {
                        return Err(format!("Uninstall failed:\n{text}").into());
                    }
                    match fs::remove_file(log) {
                        Ok(()) => return Ok(()),
                        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {}
                        Err(err) => return Err(err.into()),
                    }
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        Err(format!("Uninstaller did not finish writing {}", log.display()).into())
    }
    fn run_example(install: &Path, work: &Path, path: &str) -> Result<()> {
        let mut settings = windows_env()?;
        let path_entry = expand(path)?;
        add_path(&mut settings, &path_entry)?;
        settings.push(("PATHEXT".into(), ".COM;.EXE;.BAT;.CMD".into()));
        let where_exe = PathBuf::from(env::var_os("SystemRoot").ok_or("SystemRoot is not set")?)
            .join("System32/where.exe");
        let timeout = Duration::from_secs(120);
        let out = run(
            Command::new(&where_exe)
                .arg("hue")
                .current_dir(work)
                .env_clear()
                .envs(settings.iter().cloned()),
            0,
            timeout,
            None,
        )?;
        let stdout = String::from_utf8(out.stdout)?;
        let actual = stdout.lines().next().ok_or("hue did not resolve")?;
        if Path::new(actual).canonicalize()? != install.join("hue.exe").canonicalize()? {
            return Err(format!("hue did not resolve to the installed compiler: {stdout}").into());
        }
        fs::copy(
            install.join("examples/hello/main.hue"),
            work.join("main.hue"),
        )?;
        run(
            Command::new(actual)
                .args(["build", "main.hue", "--out", "hello.exe"])
                .current_dir(work)
                .env_clear()
                .envs(settings.iter().cloned()),
            0,
            timeout,
            None,
        )?;
        run(
            Command::new(work.join("hello.exe"))
                .current_dir(work)
                .env_clear()
                .envs(settings),
            0,
            timeout,
            None,
        )?;
        Ok(())
    }
    fn lifecycle(setup: &Path, key: &str, install: &Path, work: &Path, case: &str) -> Result<()> {
        let install_text = install.to_str().ok_or("Non-Unicode test path")?;
        let base = format!(r"%SystemRoot%\System32;{install_text} tools;C:\Hue Harness\Keep");
        let (original, expected, kind) = match case {
            "preexisting" => {
                let s = format!("{base};\"{install_text}\\\"");
                (Some(s.clone()), s, REG_EXPAND_SZ)
            }
            "missing" => (None, install_text.to_owned(), REG_SZ),
            _ => (
                Some(base.clone()),
                format!("{base};{install_text}"),
                REG_EXPAND_SZ,
            ),
        };
        seed_path(key, original.as_deref())?;
        let later = r"C:\Hue Harness\Added Later";
        let after = original.as_ref().map(|s| format!("{s};{later}"));
        let log = work.join("setup.log");
        let uninstaller = install.join("unins000.exe");
        let timeout = Duration::from_secs(120);
        let run_setup = || {
            run(
                Command::new(setup)
                    .args(SILENT)
                    .args([
                        "/SP-",
                        &format!("/DIR={install_text}"),
                        &format!("/LOG={}", log.display()),
                    ])
                    .current_dir(work),
                0,
                timeout,
                Some(&log),
            )
        };
        let work_result = (|| -> Result<()> {
            run_setup()?;
            expect_path(key, Some(&expected), kind)?;
            if case == "new" {
                run_setup()?;
                expect_path(key, Some(&expected), kind)?;
                run_example(install, work, &expected)?;
            }
            if original.is_some() {
                seed_path(key, Some(&format!("{expected};{later}")))?;
            }
            Ok(())
        })();
        let clean_result = (|| -> Result<()> {
            if uninstaller.is_file() {
                let log = work.join(format!("uninstall-{case}.log"));
                run(
                    Command::new(&uninstaller)
                        .args(SILENT)
                        .arg(format!("/LOG={}", log.display()))
                        .current_dir(work),
                    0,
                    timeout,
                    Some(&log),
                )?;
                wait_uninstall(&log)?;
            }
            Ok(())
        })();
        work_result.and(clean_result)?;
        expect_path(key, after.as_deref(), REG_EXPAND_SZ)?;
        if install.join("hue.exe").exists() {
            return Err("Uninstall left the installed compiler in place".into());
        }
        Ok(())
    }
    pub fn smoke(setup: &Path, key: &str) -> Result<()> {
        let id = test_id(key)?;
        let expected_desc = format!("Hue isolated test: {id}");
        if file_description(&absolute(setup)?)?.as_deref() != Some(&expected_desc) {
            return Err(
                "The executable is not an isolated Hue installer for the requested key".into(),
            );
        }
        let setup = absolute(setup)?;
        if open(key)?.is_some() {
            return Err(format!("Scratch registry key already exists: {key}").into());
        }
        let had_prefix = open(TEST_PREFIX)?.is_some();
        let key_env = format!(r"{key}\Environment");
        let sandbox = scratch(&env::temp_dir(), "Hue installer smoke ")?;
        let work = sandbox.path().join("user project");
        fs::create_dir(&work)?;
        let work_result = (|| -> Result<()> {
            for (case, dir, finished) in [
                (
                    "new",
                    "first Hue install",
                    "install, reinstall and uninstall preserved expandable PATH entries; hue resolved via process PATH and ran its sample",
                ),
                (
                    "preexisting",
                    "preexisting Hue install",
                    "uninstall preserved a preexisting quoted Hue PATH entry",
                ),
                (
                    "missing",
                    "Hue with no PATH",
                    "uninstall restored the absence of a user PATH value",
                ),
            ] {
                lifecycle(&setup, &key_env, &sandbox.path().join(dir), &work, case)?;
                println!("{finished}");
            }
            Ok(())
        })();
        let cleanup = (|| -> Result<()> {
            for path in [&key_env, &format!(r"{key}\State"), key] {
                erase(path)?;
            }
            if !had_prefix && let Some(prefix) = open(TEST_PREFIX)? {
                let no_children = empty(&prefix)?;
                drop(prefix);
                if no_children {
                    erase(TEST_PREFIX)?;
                }
            }
            Ok(())
        })();
        work_result.and(cleanup)
    }
}
