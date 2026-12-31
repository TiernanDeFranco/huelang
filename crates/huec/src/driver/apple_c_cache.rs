//! Conservative identity for the stock Apple Silicon C compiler driver.
//! Explicit/custom toolchains keep their ordinary uncached behavior.
use super::{Options, c_cache};
use std::{
    env,
    ffi::OsStr,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

pub(super) struct Identity {
    pub(super) compiler: [u8; 32],
    pub(super) objc_compiler: Option<[u8; 32]>,
    developer: PathBuf,
    sdk: PathBuf,
    canonical_sdk: PathBuf,
    clang: PathBuf,
    canonical_clang: PathBuf,
    resource: PathBuf,
    canonical_resource: PathBuf,
    snapshots: Vec<(PathBuf, FileState)>,
}

// Only a same-build race guard. Cross-build identity always hashes full bytes.
#[derive(PartialEq, Eq)]
struct FileState {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: i64,
    nsec: i64,
}
impl FileState {
    fn read(path: &Path) -> Option<Self> {
        let m = fs::metadata(path).ok()?;
        Some(Self {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            mtime: m.mtime(),
            nsec: m.mtime_nsec(),
        })
    }
}

impl Identity {
    pub(super) fn discover(options: &Options, driver: &OsStr, has_objc: bool) -> Option<Self> {
        // Never guess the identity of a custom compiler, SDK, target, plugin
        // configuration or environment-specific compiler wrapper.
        if options.cc.is_some()
            || driver != "cc"
            || env::var_os("HUE_CC").is_some()
            || env::vars_os().any(|(name, _)| {
                let name = name.to_string_lossy();
                matches!(
                    name.as_ref(),
                    "DEVELOPER_DIR"
                        | "SDKROOT"
                        | "TOOLCHAINS"
                        | "MACOSX_DEPLOYMENT_TARGET"
                        | "IPHONEOS_DEPLOYMENT_TARGET"
                        | "TVOS_DEPLOYMENT_TARGET"
                        | "WATCHOS_DEPLOYMENT_TARGET"
                        | "XROS_DEPLOYMENT_TARGET"
                        | "CPATH"
                        | "C_INCLUDE_PATH"
                        | "CPLUS_INCLUDE_PATH"
                        | "OBJC_INCLUDE_PATH"
                        | "LIBRARY_PATH"
                        | "COMPILER_PATH"
                        | "GCC_EXEC_PREFIX"
                        | "CCC_OVERRIDE_OPTIONS"
                        | "ARCHFLAGS"
                        | "SOURCE_DATE_EPOCH"
                        | "SDK_NAME"
                        | "SDK_VERSION"
                        | "SDK_DIR"
                        | "SDK_VARIANT"
                        | "CLANG_MODULE_CACHE_PATH"
                ) || name.starts_with("DYLD_")
                    || name.starts_with("CLANG_")
                    || name.starts_with("RC_")
                    || name.starts_with("CCC_")
            })
        {
            return None;
        }
        // PATH can contain user wrappers. Refuse relative search entries
        // because the actual driver executes in each private build directory.
        let paths = env::var_os("PATH")?;
        let mut found = None;
        for dir in env::split_paths(&paths) {
            if !dir.is_absolute() {
                return None;
            }
            let candidate = dir.join("cc");
            if fs::metadata(&candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            {
                found = Some(candidate);
                break;
            }
        }
        if found.as_deref() != Some(Path::new("/usr/bin/cc")) {
            return None;
        }
        let developer = absolute_output("/usr/bin/xcode-select", &["-p"])?;
        let sdk = absolute_output("/usr/bin/xcrun", &["--show-sdk-path"])?;
        let clang = absolute_output("/usr/bin/xcrun", &["--find", "clang"])?;
        if !developer.is_dir()
            || !sdk.is_dir()
            || !clang.is_file()
            || !clang.starts_with(&developer)
        {
            return None;
        }
        let canonical_sdk = fs::canonicalize(&sdk).ok()?;
        let canonical_clang = fs::canonicalize(&clang).ok()?;
        let resource = absolute_output("/usr/bin/cc", &["-print-resource-dir"])?;
        if !resource.is_dir() || !resource.starts_with(&developer) {
            return None;
        }
        let canonical_resource = fs::canonicalize(&resource).ok()?;
        let sdk_settings = canonical_sdk.join("SDKSettings.json");
        let os = output("/usr/sbin/sysctl", &["-n", "kern.osversion"])?;
        let mut identity = Self {
            compiler: [0; 32],
            objc_compiler: None,
            developer,
            sdk,
            canonical_sdk,
            clang,
            canonical_clang,
            resource,
            canonical_resource,
            snapshots: vec![],
        };
        let mut hash = blake3::Hasher::new();
        hash.update(b"Hue Apple stock Clang identity v1\0");
        for path in [
            &identity.developer,
            &identity.sdk,
            &identity.canonical_sdk,
            &identity.canonical_clang,
            &identity.resource,
            &identity.canonical_resource,
        ] {
            field(&mut hash, path.as_os_str().as_encoded_bytes());
        }
        field(&mut hash, &os);
        // The resource/SDK header bytes that are used by a unit are in its
        // preprocessed input. Also include SDK metadata and complete Clang
        // executable bytes, not just a version string or file timestamp.

        // Effective cc1 arguments include the real target triple, CPU and
        // feature flags, SDK/resource location, deployment target and
        // driver config. Probe generated and foreign, preprocessing and
        // preprocessed codegen with exactly the compiler's profile options.
        // Stable probe cwd/input/output avoids project-local cache keys.
        for generated in [true, false] {
            for preprocess in [true, false] {
                let stock = identity.probe(options, generated, preprocess, false)?;
                field(&mut hash, &stock);
            }
        }
        for path in [&identity.canonical_clang, &sdk_settings] {
            let state = FileState::read(path)?;
            field(&mut hash, &c_cache::digest_tool(path, state.len).ok()?);
            if FileState::read(path).as_ref() != Some(&state) {
                return None;
            }
            identity.snapshots.push((path.clone(), state));
        }
        identity.compiler = *hash.finalize().as_bytes();
        if has_objc {
            identity.objc_compiler = identity.objc_identity(options);
        }
        identity.unchanged().then_some(identity)
    }

    // Reuse the already fingerprinted C identity, but keep Objective-C's
    // language, runtime ABI and non-ARC codegen flags in a distinct digest.
    // A failing Objective-C probe must not invalidate ordinary C caching.
    fn objc_identity(&self, options: &Options) -> Option<[u8; 32]> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"Hue Apple stock Objective-C non-ARC identity v1\0");
        field(&mut hash, &self.compiler);
        for preprocess in [true, false] {
            field(&mut hash, &self.probe(options, false, preprocess, true)?);
        }
        Some(*hash.finalize().as_bytes())
    }

    fn probe(
        &self,
        options: &Options,
        generated: bool,
        preprocess: bool,
        objc: bool,
    ) -> Option<Vec<u8>> {
        let mut stock = Command::new("/usr/bin/cc");
        let mut pinned = Command::new("/usr/bin/cc");
        self.configure(&mut pinned);
        let probe = |cmd: &mut Command| {
            cmd.current_dir("/").args(["-###", "-std=c11"]);
            super::configure_profile(cmd, options.release, generated);
            if preprocess {
                cmd.args(["-E", "-x", if objc { "objective-c" } else { "c" }]);
            } else {
                cmd.args([
                    "-c",
                    "-x",
                    if objc {
                        "objective-c-cpp-output"
                    } else {
                        "cpp-output"
                    },
                ]);
            }
            cmd.args(["/dev/null", "-o", "/dev/null"]);
        };
        probe(&mut stock);
        probe(&mut pinned);
        let stock = trace(&mut stock)?;
        let pinned = trace(&mut pinned)?;
        if stock != pinned {
            return None;
        }
        let text = std::str::from_utf8(&stock).ok()?;
        // Reject a different compiler/program, a non-native triple,
        // or arbitrary toolchain plugins/profiles. Stock Apple Clang
        // emits one cc1 job for these probes.
        let jobs: Vec<_> = text
            .lines()
            .filter(|line| line.trim_start().starts_with('"'))
            .collect();
        let job = jobs.first()?;
        let prefix = format!("\"{}\" \"-cc1\"", self.clang.to_str()?);
        if jobs.len() != 1
            || !job.trim_start().starts_with(&prefix)
            || !job.contains("\"-triple\" \"arm64-apple-macosx")
            || !job.contains(&format!(
                "\"-resource-dir\" \"{}\"",
                self.resource.to_str()?
            ))
            || (preprocess && !job.contains(&format!("\"-isysroot\" \"{}\"", self.sdk.to_str()?)))
            || text.contains("Configuration file:")
            || text.contains("\"-load\"")
            || text.contains("-fpass-plugin")
            || text.contains("-fplugin")
            || text.contains("-fprofile")
            || text.contains("-fmodule-file")
            || text.contains("-fmodules")
            || text.contains("-include-pch")
            || text.contains("-fthinlto-index")
        {
            return None;
        }
        if objc {
            let input_language = if preprocess {
                "objective-c"
            } else {
                "objective-c-cpp-output"
            };
            if !job.contains(&format!("\"-x\" \"{input_language}\""))
                || !job.contains("\"-fobjc-runtime=macosx-")
                || text.contains("\"-fobjc-arc\"")
            {
                return None;
            }
        }
        Some(stock)
    }

    pub(super) fn unchanged(&self) -> bool {
        fs::canonicalize(&self.sdk).ok().as_ref() == Some(&self.canonical_sdk)
            && fs::canonicalize(&self.clang).ok().as_ref() == Some(&self.canonical_clang)
            && fs::canonicalize(&self.resource).ok().as_ref() == Some(&self.canonical_resource)
            && self
                .snapshots
                .iter()
                .all(|(path, state)| FileState::read(path).as_ref() == Some(state))
    }

    pub(super) fn configure(&self, command: &mut Command) {
        // Pin Xcode while retaining its own default SDK selection. Setting
        // SDKROOT explicitly changes Apple's implicit include flags; never
        // do so. The exact default SDK from the pinned Xcode is fingerprinted
        // and checked against the stock effective command above.
        command.env("DEVELOPER_DIR", &self.developer);
    }
}
fn field(hash: &mut blake3::Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}
fn output(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let result = Command::new(program).args(args).output().ok()?;
    if !result.status.success() || result.stdout.is_empty() {
        return None;
    }
    Some(result.stdout)
}
fn absolute_output(program: &str, args: &[&str]) -> Option<PathBuf> {
    let value = output(program, args)?;
    let str = std::str::from_utf8(&value).ok()?.trim();
    let path = PathBuf::from(str);
    (path.is_absolute() && !str.contains('\n')).then_some(path)
}
fn trace(command: &mut Command) -> Option<Vec<u8>> {
    let out = command.output().ok()?;
    (out.status.success() && out.stdout.is_empty() && !out.stderr.is_empty()).then_some(out.stderr)
}
