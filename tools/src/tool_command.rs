use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub fn locate(name: &OsStr) -> Option<PathBuf> {
    let path = Path::new(name);
    let explicit = path.is_absolute() || path.components().count() > 1;
    let roots = if explicit {
        vec![PathBuf::new()]
    } else {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|p| !p.as_os_str().is_empty())
            .collect()
    };
    for root in roots {
        let candidate = root.join(path);
        #[cfg(windows)]
        let choices = if candidate.extension().is_none() {
            vec![
                candidate.with_extension("exe"),
                candidate.with_extension("com"),
                candidate,
            ]
        } else {
            vec![candidate]
        };
        #[cfg(not(windows))]
        let choices = [candidate];
        for path in choices {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            #[cfg(windows)]
            if path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd")
            }) {
                continue;
            }
            // Use ordinary absolute paths instead of Windows verbatim paths: some child tools
            // treat a verbatim filename passed as an argument differently.
            return std::path::absolute(path).ok();
        }
    }
    None
}

pub fn run(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    timeout: Duration,
    input: Option<Vec<u8>>,
) -> io::Result<(Output, f64)> {
    let start = Instant::now();
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let writer = input.map(|input| {
        let mut stdin = child.stdin.take().expect("piped child stdin");
        thread::spawn(move || stdin.write_all(&input))
    });
    fn read_pipe(mut pipe: impl Read) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    let stdout = child.stdout.take().expect("piped child stdout");
    let stderr = child.stderr.take().expect("piped child stderr");
    let stdout = thread::spawn(move || read_pipe(stdout));
    let stderr = thread::spawn(move || read_pipe(stderr));
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timed out running {}", program.display()),
            ));
        }
        thread::sleep(Duration::from_millis(5));
    };
    if let Some(writer) = writer {
        match writer
            .join()
            .map_err(|_| io::Error::other("child input thread failed"))?
        {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error),
            _ => {}
        }
    }
    let stdout = stdout
        .join()
        .map_err(|_| io::Error::other("child output thread failed"))??;
    let stderr = stderr
        .join()
        .map_err(|_| io::Error::other("child error thread failed"))??;
    Ok((
        Output {
            status,
            stdout,
            stderr,
        },
        elapsed(start),
    ))
}

pub fn elapsed(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 100_000.0).round() / 100.0
}

pub fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_start_matches('\u{feff}')
        .to_string()
}
