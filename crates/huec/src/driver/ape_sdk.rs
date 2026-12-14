//! Optional per-user compiler SDK for APE. A manifest can select the target,
//! never grant network access. Probing is read-only; only the CLI may opt in.
use std::{
    env,
    io::{self, BufRead, IsTerminal, Write},
    process::Command,
};

const MANAGER: &str = include_str!("ape_sdk.sh");
const HELP: &str = "Use --install-ape to install the portable compiler SDK, or set HUE_COSMOCC to its absolute Linux driver path.";

#[derive(Clone, Default)]
pub(in crate::build) enum Sdk {
    #[default]
    Unchecked,
    Missing {
        interactive: bool,
    },
    Unavailable(String),
    Ready(String),
}

impl Sdk {
    pub(in crate::build) fn probe(allow_prompt: bool) -> Self {
        let result = match env::var("HUE_COSMOCC") {
            Ok(path) => Ok(Some(path)),
            Err(env::VarError::NotPresent) => manager("probe"),
            Err(_) => Err("invalid HUE_COSMOCC path".into()),
        };
        match result {
            Ok(Some(path)) => Self::driver(path),
            Ok(None) => Self::Missing {
                interactive: allow_prompt
                    && env::var_os("CI").is_none()
                    && io::stdin().is_terminal()
                    && io::stderr().is_terminal(),
            },
            Err(reason) => Self::Unavailable(format!("APE SDK unavailable: {reason}. {HELP}")),
        }
    }

    fn driver(path: String) -> Self {
        if path.starts_with('/') && path.rsplit('/').next() == Some(super::DRIVER) {
            Self::Ready(path)
        } else {
            Self::Unavailable(format!(
                "target 'ape' requires HUE_COSMOCC set to the absolute Linux path of {} (Cosmopolitan 4.0.2)",
                super::DRIVER
            ))
        }
    }

    pub(in crate::build) fn ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    pub(in crate::build) fn ensure(&self, install: bool) -> Result<Self, String> {
        if let Self::Missing { interactive } = self {
            if !install {
                if !interactive {
                    return Err(format!("No portable compiler SDK found. {HELP}"));
                }
                let consent = ask(
                    io::stdin().lock(),
                    io::stderr().lock(),
                    env::var_os("HUE_APE_ARCHIVE").is_some_and(|p| !p.is_empty()),
                )
                .map_err(|e| format!("cannot read SDK confirmation: {e}"))?;
                if !consent {
                    return Err(
                        "Portable SDK installation declined. No download or build performed."
                            .into(),
                    );
                }
            }
            let path = manager("install")?.ok_or("SDK installation did not publish a compiler")?;
            let sdk = Self::driver(path);
            sdk.path()?;
            Ok(sdk)
        } else {
            self.path()?;
            Ok(self.clone())
        }
    }

    pub(super) fn path(&self) -> Result<&str, String> {
        match self {
            Self::Ready(path) => Ok(path),
            Self::Unavailable(message) => Err(message.clone()),
            _ => Err(format!("No portable compiler SDK found. {HELP}")),
        }
    }
}

fn ask(mut input: impl BufRead, mut output: impl Write, local: bool) -> io::Result<bool> {
    let action = if local {
        "Install the pinned Cosmopolitan 4.0.2 SDK from HUE_APE_ARCHIVE"
    } else {
        "Download Cosmopolitan 4.0.2 from cosmo.zip (442 MB) and install it"
    };
    write!(
        output,
        "Portable builds need an optional SDK. {action} in your Linux user cache? [y/N] "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(windows)]
pub(super) fn wsl() -> Result<Command, String> {
    use std::sync::OnceLock;
    static DISTRO: OnceLock<Result<String, String>> = OnceLock::new();
    let distro = DISTRO.get_or_init(|| {
        if let Ok(name) = env::var("HUE_APE_WSL_DISTRO") && !name.is_empty() {
            return Ok(name);
        }
        // Docker Desktop can be the default. Never put an SDK in its VM.
        let out = Command::new("wsl.exe").args(["--list", "--quiet"]).output()
            .map_err(|e| format!("x86-64 WSL is required: {e}"))?;
        let names = if out.stdout.contains(&0) {
            String::from_utf16_lossy(&out.stdout.chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0],b[1]])).collect::<Vec<_>>())
        } else { String::from_utf8_lossy(&out.stdout).into_owned() };
        let candidates: Vec<_> = names.trim_start_matches('\u{feff}').lines().map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("docker-desktop")).collect();
        if out.status.success() && candidates.len() == 1 {
            Ok(candidates[0].to_string())
        } else {
            Err("select one x86-64 Linux distribution with HUE_APE_WSL_DISTRO (for example Ubuntu-24.04)".into())
        }
    }).as_ref().map_err(Clone::clone)?;
    let mut cmd = Command::new("wsl.exe");
    cmd.arg("--distribution").arg(distro);
    Ok(cmd)
}

fn sdk_shell() -> Result<Command, String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = wsl()?;
        cmd.args(["--cd", "/", "--exec", "/bin/bash"]);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = Command::new("/bin/bash");
    cmd.args(["--noprofile", "--norc", "-p"]);
    Ok(cmd)
}

fn manager(action: &str) -> Result<Option<String>, String> {
    let mut cmd = sdk_shell()?;
    let archive = if action == "install" {
        env::var_os("HUE_APE_ARCHIVE").unwrap_or_default()
    } else {
        Default::default()
    };
    let out = cmd
        .arg("-c")
        .arg(MANAGER.replace("\r\n", "\n"))
        .args(["hue-ape-sdk", action])
        .arg(env::var_os("HUE_APE_CACHE").unwrap_or_default())
        .arg(archive)
        .output()
        .map_err(|e| format!("running the SDK manager requires Bash on Linux: {e}"))?;
    if out.status.code() == Some(3) && action == "probe" {
        return Ok(None);
    }
    if !out.status.success() {
        return Err(format!(
            "portable SDK {action} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(Some(
        String::from_utf8(out.stdout)
            .map_err(|_| "invalid SDK output")?
            .trim_end()
            .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_yes_allows_installation() {
        for (input, expected) in [
            ("", false),
            ("\n", false),
            ("n\nyes\n", false),
            ("sure\n", false),
            (" Y \n", true),
            ("yes\n", true),
        ] {
            let mut out = Vec::new();
            assert_eq!(ask(input.as_bytes(), &mut out, false).unwrap(), expected);
            let message = String::from_utf8(out).unwrap();
            assert_eq!(message.matches("[y/N]").count(), 1);
            assert!(message.contains("cosmo.zip") && message.contains("442 MB"));
        }
    }

    #[test]
    fn probe_does_not_write_and_bad_archive_is_never_published() {
        let Ok(mut check) = sdk_shell() else {
            eprintln!("skipping APE SDK adapter checks: no Linux shell");
            return;
        };
        if !check
            .args(["-c", "test \"$(uname -s):$(uname -m)\" = Linux:x86_64"])
            .status()
            .is_ok_and(|status| status.success())
        {
            eprintln!("skipping APE SDK adapter checks: no x86-64 Linux shell");
            return;
        }
        let out = sdk_shell()
            .unwrap()
            .args([
                "-c",
                r#"
                    set -euo pipefail
                    base=$(mktemp -d /tmp/hue-ape-sdk-test.XXXXXXXX)
                    trap 'rmdir -- "$base"/cache/hue/cosmocc "$base"/cache/hue "$base"/cache 2>/dev/null || :; rm -f -- "$base/stdout" "$base/stderr" "$base/bad.zip"; rmdir -- "$base"' EXIT
                    cache=$base/cache
                    run() { /bin/bash --noprofile --norc -p -c "$1" hue-ape-sdk "${@:2}"; }
                    status=0
                    run "$1" probe "$cache" >"$base/stdout" 2>"$base/stderr" || status=$?
                    [[ $status == 3 && ! -e $cache && ! -s $base/stdout && ! -s $base/stderr ]]
                    printf 'not a pinned archive\n' >"$base/bad.zip"
                    status=0
                    run "$1" install "$cache" "$base/bad.zip" >"$base/stdout" 2>"$base/stderr" || status=$?
                    [[ $status == 1 && ! -s $base/stdout ]]
                    grep -q 'archive SHA-256 mismatch' "$base/stderr"
                    [[ -d $cache/hue/cosmocc && -z $(ls -A -- "$cache/hue/cosmocc") ]]
                "#,
                "hue-ape-sdk-test",
            ])
            .arg(MANAGER.replace("\r\n", "\n"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "SDK adapter failure ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
