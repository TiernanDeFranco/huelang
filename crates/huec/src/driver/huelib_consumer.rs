//! The immutable snapshot checked against hue.lock supplies both the optional
//! generated interface and the actual bytes staged for the linker.
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use hue::{
    huelib::{Kind, Package, Target},
    target::SourceOs,
};

pub(crate) type Dependencies = BTreeMap<String, Dependency>;

#[derive(Clone)]
pub(crate) struct Dependency {
    pub(crate) package: Arc<Package>,
    pub(crate) path: PathBuf,
    pub(crate) digest: String,
    pub(crate) bindings: Option<Arc<hue::huelib::Bindings>>,
    pub(crate) windows: bool,
    pub(crate) linux: bool,
}

impl Dependency {
    pub(super) fn read(
        key: &str,
        path: PathBuf,
        os: SourceOs,
        trusted: bool,
    ) -> Result<Self, String> {
        if !path.is_file() {
            return Err(format!("{} is not a .huelib file", path.display()));
        }
        let (package, digest) = Package::read_with_digest(&path)?;
        if package.name != key {
            return Err(format!(
                "dependency '{key}' must match .huelib package name '{}' at {}",
                package.name,
                path.display()
            ));
        }
        if package.contracts.is_some() && !trusted {
            return Err(format!(
                "contract-bearing .huelib '{key}' requires trusted = true after reviewing the native ABI, contracts and effects"
            ));
        }
        let bindings = trusted.then(|| package.bindings().map(Arc::new)).transpose()
            .map_err(|reason| if package.contracts.is_some() {
                format!("cannot project native contracts for '{key}': {reason}")
            } else {
                format!("cannot generate lib.hue for '{key}': {reason}; omit trusted and declare the audited FFI manually")
            })?;
        Ok(Self {
            bindings,
            package: Arc::new(package),
            path,
            digest,
            windows: os == SourceOs::Windows,
            linux: os == SourceOs::Linux,
        })
    }
}

pub(super) fn merge(into: &mut Dependencies, other: &Dependencies) -> Result<(), String> {
    for (key, dependency) in other {
        if let Some(prior) = into.get_mut(key) {
            if prior.digest != dependency.digest || !super::same_path(&prior.path, &dependency.path)
            {
                return Err(format!(
                    "conflicting .huelib dependency '{key}': {} and {}",
                    prior.path.display(),
                    dependency.path.display()
                ));
            }
            if prior.bindings.is_none() {
                prior.bindings.clone_from(&dependency.bindings);
            }
            prior.windows |= dependency.windows;
            prior.linux |= dependency.linux;
        } else {
            into.insert(key.clone(), dependency.clone());
        }
    }
    Ok(())
}

// On case-insensitive volumes, two names can designate the same deployed
// file (or, on macOS, even the same linker input in the staging directory).
pub(super) fn check_runtime_names(dependencies: &Dependencies) -> Result<(), String> {
    let mut seen = BTreeMap::new();
    for (name, dep) in dependencies {
        if dep.package.kind == Kind::Dynamic
            && let Some(prior) = seen.insert(name.to_ascii_lowercase(), name)
        {
            return Err(format!(
                "conflicting runtime .huelib names '{prior}' and '{name}' differ only by case"
            ));
        }
    }
    Ok(())
}

pub(super) fn check_bundle(dependencies: &Dependencies) -> Result<(), String> {
    check_runtime_names(dependencies)?;
    if let Some((name, _)) = dependencies
        .iter()
        .find(|(_, dep)| dep.package.contracts.is_some())
    {
        return Err(format!(
            "target 'ape' cannot enforce contract-bearing .huelib '{name}'; use a hosted native target"
        ));
    }
    if let Some((name, _)) = dependencies
        .iter()
        .find(|(_, dep)| dep.package.kind == Kind::Static)
    {
        return Err(format!(
            "target 'ape' cannot link hosted static .huelib '{name}'; use portable source compiled with Cosmopolitan instead"
        ));
    }
    if let Some((name, _)) = dependencies.iter().find(|(_, dep)| dep.bindings.is_some()) {
        return Err(format!(
            "generated lib.hue imports for '{name}' require a native host link; for APE omit trusted and use the explicit dynamic bridge"
        ));
    }
    Ok(())
}

pub(super) fn host_target() -> Result<Target, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok(Target::Windows),
        ("linux", "x86_64") => Ok(Target::Linux),
        ("macos", "aarch64") => Ok(Target::Macos),
        (os, arch) => Err(format!("no .huelib slice for {os}-{arch}")),
    }
}

#[derive(Default)]
pub(crate) struct LinkInputs {
    files: Vec<String>,
    // An output may be shared by several projects, but never replaced with
    // another library's bytes. The linker stage is on the same filesystem.
    runtime: Vec<(PathBuf, PathBuf)>,
}

impl LinkInputs {
    pub(crate) fn prepare(
        dependencies: &Dependencies,
        workspace: &Path,
        output: &Path,
        outputs: &[&PathBuf],
    ) -> Result<Self, String> {
        let mut inputs = Self::default();
        if dependencies.is_empty() {
            return Ok(inputs);
        }
        let target = host_target()?;
        for (index, (name, dependency)) in dependencies.iter().enumerate() {
            let package = &dependency.package;
            let payload = package.payload(target);
            let file = match (package.kind, target) {
                (Kind::Static, _) => format!("unit{index}.a"),
                (Kind::Dynamic, Target::Windows) => format!("unit{index}.lib"),
                (Kind::Dynamic, Target::Linux) => format!("lib{name}.so"),
                (Kind::Dynamic, Target::Macos) => format!("lib{name}.dylib"),
            };
            let link_file = workspace.join(&file);
            let link_bytes = match (package.kind, target) {
                (Kind::Dynamic, Target::Windows) => package
                    .import_lib
                    .as_deref()
                    .ok_or_else(|| format!("missing Windows import library for '{name}'"))?,
                _ => payload,
            };
            fs::write(&link_file, link_bytes)
                .map_err(|error| format!("cannot stage .huelib '{name}': {error}"))?;
            if package.kind == Kind::Dynamic {
                let (staged, runtime_name) = if target == Target::Windows {
                    let staged = workspace.join(format!("unit{index}.dll"));
                    fs::write(&staged, payload)
                        .map_err(|e| format!("cannot stage .huelib DLL for '{name}': {e}"))?;
                    (staged, format!("{name}.dll"))
                } else {
                    (link_file, file.clone())
                };
                let destination = output.with_file_name(runtime_name);
                if outputs
                    .iter()
                    .any(|out| super::same_path(out, &destination))
                {
                    return Err(format!(
                        "output conflicts with runtime .huelib dependency {}",
                        destination.display()
                    ));
                }
                check_destination(&destination, payload)?;
                inputs.runtime.push((staged, destination));
            }
            inputs.files.push(file);
        }
        Ok(inputs)
    }

    pub(crate) fn add_to(&self, command: &mut Command) {
        // Relative basenames (not full staging paths) also work for ELF
        // libraries without DT_SONAME. Arguments never participate in -l search.
        command.args(&self.files);
        if !self.runtime.is_empty() {
            if cfg!(target_os = "linux") {
                command.arg("-Wl,-rpath,$ORIGIN");
            } else if cfg!(target_os = "macos") {
                command.arg("-Wl,-rpath,@loader_path");
            }
        }
    }

    pub(crate) fn publish(&self) -> Result<(), String> {
        for (source, destination) in &self.runtime {
            // Publish a fully written file without replacing an unrelated DLL
            // (even if it was created by another build after our preflight).
            match fs::hard_link(source, destination) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let expected = fs::read(source).map_err(|e| e.to_string())?;
                    check_destination(destination, &expected)?;
                }
                Err(e) => {
                    return Err(format!(
                        "cannot publish .huelib runtime {}: {e}",
                        destination.display()
                    ));
                }
            }
        }
        Ok(())
    }
}

fn check_destination(path: &Path, bytes: &[u8]) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
        Ok(metadata) if metadata.file_type().is_file() && metadata.len() == bytes.len() as u64 => {
            if fs::read(path).is_ok_and(|prior| prior == bytes) {
                return Ok(());
            }
        }
        _ => (),
    }
    Err(format!(
        "refusing to overwrite a different runtime .huelib dependency at {}; choose a clean output directory or move the existing file",
        path.display()
    ))
}

pub(crate) fn is_staged_library(name: &str) -> bool {
    name.strip_prefix("lib")
        .and_then(|name| {
            name.strip_suffix(".so")
                .or_else(|| name.strip_suffix(".dylib"))
        })
        .is_some_and(|name| {
            !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}
