use hue::{
    resolve::{
        PACKAGE_MANIFEST, PackageGraph, PackageKind, SourcePackage, TargetKind, AssetLimits, conventional_entry,
    },
    target::{FirmwareTarget, SourceOs},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[path = "huelib_consumer.rs"]
pub(super) mod huelib_consumer;

const LOCK: &str = "hue.lock";
const MANIFEST_FORMAT: u32 = 1;
const LOCK_FORMAT: u32 = 2;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_DEPTH: usize = 128;

#[derive(Debug)]
pub(super) struct Error {
    path: PathBuf,
    message: String,
    help: &'static str,
}

impl Error {
    fn manifest(path: &Path, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            help: "Correct the local package entry or dependency in hue.toml.",
        }
    }

    fn lock(path: &Path, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            help: "Review the dependency graph and run hue lock PROJECT to record it.",
        }
    }

    pub(super) fn report(self, json: bool) -> bool {
        if json {
            println!(
                "{}",
                serde_json::json!({"status":"REJECTED", "diagnostics":[{"code":"HUE-PKG001",
                    "severity":"error", "message":self.message, "path":self.path.to_string_lossy(), "help":[self.help]}]})
            );
        } else {
            eprintln!(
                "error[HUE-PKG001]: {}\n  --> {}\n  = help: {}",
                self.message,
                self.path.display(),
                self.help
            );
        }
        false
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: Option<u32>,
    name: String,
    version: Option<String>,
    default: Option<String>,
    target_dir: Option<PathBuf>,
    kind: Option<ManifestKind>,
    entry: Option<PathBuf>,
    source_root: Option<PathBuf>,
    deps: Option<Vec<String>>,
    #[serde(default)]
    build: BuildSpec,
    #[serde(default)]
    dependencies: BTreeMap<String, ExternalSpec>,
    #[serde(default)]
    packages: BTreeMap<String, PackageSpec>,
    #[serde(default)]
    targets: BTreeMap<String, PathBuf>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ManifestKind {
    Exe,
    Lib,
}

impl From<ManifestKind> for PackageKind {
    fn from(kind: ManifestKind) -> Self {
        match kind {
            ManifestKind::Exe => Self::Exe,
            ManifestKind::Lib => Self::Lib,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PackageSpec {
    Path(PathBuf),
    Details(PackageDetails),
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageDetails {
    path: Option<PathBuf>,
    kind: Option<ManifestKind>,
    entry: Option<PathBuf>,
    source_root: Option<PathBuf>,
    version: Option<String>,
    deps: Option<Vec<String>>,
    #[serde(default)]
    build: BuildSpec,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ExternalSpec {
    Path(PathBuf),
    Details(ExternalDetails),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalDetails {
    path: PathBuf,
    package: Option<String>,
    target: Option<Vec<String>>,
    trusted: Option<bool>,
}

impl ExternalSpec {
    fn path(&self) -> &Path {
        match self {
            Self::Path(path) => path,
            Self::Details(details) => &details.path,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildSpec {
    target: Option<String>,
    preset: Option<String>,
    environment: Option<String>,
    heap: Option<String>,
    backend: Option<String>,
    profile: Option<String>,
    jobs: Option<usize>,
    asset_files: Option<usize>,
    asset_bytes: Option<usize>,
    #[serde(default)]
    c_includes: Vec<PathBuf>,
    #[serde(default)]
    c_library_paths: Vec<PathBuf>,
    #[serde(default)]
    c_defines: Vec<String>,
    #[serde(default)]
    c_contracts: BTreeMap<String, String>,
    c_cache: Option<bool>,
    c_hermetic_cache: Option<bool>,
    #[serde(default)]
    c_hermetic_roots: Vec<PathBuf>,
}

#[derive(Clone, Default)]
pub(super) struct BuildConfig {
    pub(super) huelibs: huelib_consumer::Dependencies,
    pub(super) firmware: Option<FirmwareTarget>,
    pub(super) ape: bool,
    pub(super) environment: Option<TargetKind>,
    pub(super) forbid_heap: bool,
    pub(super) asset_limits: AssetLimits,
    pub(super) backend: Option<String>,
    pub(super) release: Option<bool>,
    pub(super) jobs: Option<usize>,
    pub(super) c_includes: Vec<PathBuf>,
    pub(super) c_library_paths: Vec<PathBuf>,
    pub(super) c_defines: Vec<OsString>,
    pub(super) c_contracts: BTreeMap<String, String>,
    pub(super) c_cache: Option<bool>,
    pub(super) c_hermetic_cache: Option<bool>,
    pub(super) c_hermetic_roots: Vec<PathBuf>,
}

impl BuildConfig {
    fn apply(&mut self, spec: BuildSpec, manifest: &Path, base: &Path) -> Result<(), Error> {
        if let Some(target) = spec.target {
            self.ape = target == "ape";
            self.firmware = FirmwareTarget::from_name(&target);
            if !self.ape && self.firmware.is_none() {
                return Err(Error::manifest(
                    manifest,
                    format!(
                        "unsupported build.target '{target}'; expected '{}' or 'ape'",
                        FirmwareTarget::X86_64Qemu.name()
                    ),
                ));
            }
        }
        if let Some(preset) = spec.preset {
            if preset != "embedded" {
                return Err(Error::manifest(manifest, "build.preset must be 'embedded'"));
            }
            self.environment = Some(TargetKind::Freestanding);
            self.forbid_heap = true;
        }
        if let Some(environment) = spec.environment {
            self.environment = Some(match environment.as_str() {
                "hosted" => TargetKind::Hosted,
                "freestanding" => TargetKind::Freestanding,
                _ => {
                    return Err(Error::manifest(
                        manifest,
                        "build.environment must be 'hosted' or 'freestanding'",
                    ));
                }
            });
        }
        if let Some(heap) = spec.heap {
            self.forbid_heap = match heap.as_str() {
                "allow" => false,
                "forbid" => true,
                _ => {
                    return Err(Error::manifest(
                        manifest,
                        "build.heap must be 'allow' or 'forbid'",
                    ));
                }
            };
        }
        self.asset_limits = AssetLimits::new(spec.asset_files.unwrap_or(self.asset_limits.files()),
            spec.asset_bytes.unwrap_or(self.asset_limits.bytes()))
            .map_err(|message| Error::manifest(manifest, message))?;
        if let Some(backend) = spec.backend {
            if !matches!(backend.as_str(), "c" | "cranelift") {
                return Err(Error::manifest(
                    manifest,
                    "build.backend must be 'c' or 'cranelift'",
                ));
            }
            self.backend = Some(backend);
        }
        if let Some(profile) = spec.profile {
            self.release = Some(match profile.as_str() {
                "dev" => false,
                "release" => true,
                _ => {
                    return Err(Error::manifest(
                        manifest,
                        "build.profile must be 'dev' or 'release'",
                    ));
                }
            });
        }
        if let Some(jobs) = spec.jobs {
            if jobs == 0 {
                return Err(Error::manifest(
                    manifest,
                    "build.jobs must be a positive worker count",
                ));
            }
            self.jobs = Some(jobs);
        }
        for path in spec.c_includes {
            self.c_includes.push(local_path(manifest, base, &path)?);
        }
        for path in spec.c_library_paths {
            self.c_library_paths
                .push(local_path(manifest, base, &path)?);
        }
        for define in spec.c_defines {
            let mut bytes = define.split('=').next().unwrap().bytes();
            if !bytes
                .next()
                .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
                || !bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
            {
                return Err(Error::manifest(
                    manifest,
                    "build.c_defines entries must start with a C identifier",
                ));
            }
            self.c_defines.push(define.into());
        }
        self.c_contracts.extend(spec.c_contracts);
        self.c_cache = spec.c_cache.or(self.c_cache);
        self.c_hermetic_cache = spec.c_hermetic_cache.or(self.c_hermetic_cache);
        for path in spec.c_hermetic_roots {
            if path.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
                return Err(Error::manifest(manifest, "build.c_hermetic_roots requires explicit nonescaping relative directories"));
            }
            let resolved = local_path(manifest, base, &path)?;
            if !resolved.is_dir() {
                return Err(Error::manifest(manifest, "build.c_hermetic_roots directory does not exist"));
            }
            self.c_hermetic_roots.push(resolved);
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Lock {
    format: u32,
    root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<String>,
    members: Vec<String>,
    packages: BTreeMap<String, LockedPackage>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct LockedPackage {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    huelibs: BTreeMap<String, LockedLibrary>,
    manifest: String,
    path: String,
    entry: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    source_root: String,
    dependencies: Vec<String>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct LockedLibrary {
    path: String,
    blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interface_blake3: Option<String>,
}

#[derive(Clone)]
struct Package {
    manifest: PathBuf,
    directory: PathBuf,
    source: SourcePackage,
    version: Option<String>,
    build: BuildConfig,
}

struct Configuration {
    name: String,
    version: Option<String>,
    default: Option<String>,
    output_dir: PathBuf,
    executable_dir: PathBuf,
    jobs: Option<usize>,
    members: BTreeMap<String, Package>,
    externals: BTreeMap<String, ExternalSpec>,
    target_files: BTreeMap<String, PathBuf>,
}

#[derive(Default)]
struct Graph {
    os: SourceOs,
    configurations: BTreeMap<PathBuf, Configuration>,
    packages: BTreeMap<String, Package>,
    active: Vec<String>,
    order: Vec<String>,
}

pub(super) struct Target {
    pub(super) name: String,
    pub(super) packages: PackageGraph,
    pub(super) alternate: Option<PackageGraph>,
    pub(super) kind: PackageKind,
    pub(super) version: Option<String>,
    pub(super) build: BuildConfig,
}

impl Target {
    pub(super) fn merge_bundle_libraries(&mut self, other: &Self) -> Result<(), String> {
        huelib_consumer::merge(&mut self.build.huelibs, &other.build.huelibs)?;
        huelib_consumer::check_bundle(&self.build.huelibs)
    }

    pub(super) fn select_bundle(&mut self) -> Result<(), String> {
        huelib_consumer::check_bundle(&self.build.huelibs)?;
        if self.kind != PackageKind::Exe
            || self.build.firmware.is_some()
            || self.build.environment == Some(TargetKind::Freestanding)
            || self.build.backend.as_deref() == Some("cranelift")
        {
            return Err(format!(
                "bundle requires a hosted ape executable with the C backend; package '{}' selects an incompatible kind, firmware, environment or backend",
                self.name
            ));
        }
        self.build.ape = true;
        self.build.environment = Some(TargetKind::Hosted);
        self.packages.ape = true;
        self.packages.target = Some(TargetKind::Hosted);
        Ok(())
    }
}

pub(super) fn build_dependencies(targets: &[Target]) -> Vec<Vec<usize>> {
    let indices: BTreeMap<_, _> = targets
        .iter()
        .enumerate()
        .map(|(index, target)| (target.name.as_str(), index))
        .collect();
    targets
        .iter()
        .map(|target| {
            let mut prerequisites = BTreeSet::new();
            let mut visited = BTreeSet::new();
            let mut pending: Vec<_> = target.packages.root.dependencies.iter().collect();
            while let Some(name) = pending.pop() {
                if let Some(&index) = indices.get(name.as_str()) {
                    prerequisites.insert(index);
                } else if visited.insert(name) {
                    // An external dependency can lead back to another member.
                    pending.extend(&target.packages.dependencies[name].dependencies);
                }
            }
            prerequisites.into_iter().collect()
        })
        .collect()
}

pub(super) struct Project {
    manifest: PathBuf,
    output_dir: PathBuf,
    executable_dir: PathBuf,
    pub(super) jobs: Option<usize>,
    path: PathBuf,
    lock: Lock,
    inputs: Vec<PathBuf>,
    package_dirs: BTreeSet<PathBuf>,
    packages: BTreeMap<String, Package>,
    order: Vec<String>,
}

impl Project {
    pub(super) fn load(path: &Path, locked: bool) -> Result<Option<Self>, Error> {
        Self::load_for(path, locked, SourceOs::default())
    }

    pub(super) fn load_for(path: &Path, locked: bool, os: SourceOs) -> Result<Option<Self>, Error> {
        let candidate = if path.is_dir() {
            path.join(PACKAGE_MANIFEST)
        } else if path
            .file_name()
            .is_some_and(|name| name == PACKAGE_MANIFEST)
        {
            path.to_owned()
        } else {
            if locked {
                return Err(Error::manifest(
                    path,
                    "--locked requires a package manifest",
                ));
            }
            return Ok(None);
        };
        if path.is_dir()
            && !candidate
                .try_exists()
                .map_err(|error| Error::manifest(&candidate, error.to_string()))?
        {
            if locked {
                return Err(Error::manifest(
                    &candidate,
                    "--locked requires a package manifest",
                ));
            }
            return Ok(None);
        }
        let manifest = manifest_path(&candidate)?;
        let base = manifest.parent().expect("canonical manifest is a file");
        let path = base.join(LOCK);
        let mut graph = Graph {
            os,
            ..Graph::default()
        };
        graph.configure(&manifest)?;
        let members: Vec<_> = graph.configurations[&manifest]
            .members
            .keys()
            .cloned()
            .collect();
        for name in &members {
            graph.visit(&manifest, name).map_err(|mut error| {
                error.message = format!(
                    "{}: {}: {}",
                    os.name(),
                    graph.active.join(" -> "),
                    error.message
                );
                error
            })?;
        }
        let configuration = &graph.configurations[&manifest];
        for package in graph.packages.values() {
            for name in package.build.huelibs.keys() {
                if graph.packages.contains_key(name) {
                    return Err(Error::manifest(
                        &package.manifest,
                        format!("'{name}' names both a Hue source package and a .huelib"),
                    ));
                }
            }
        }
        let lock = Lock {
            format: LOCK_FORMAT,
            root: configuration.name.clone(),
            version: configuration.version.clone(),
            default: configuration.default.clone(),
            members,
            packages: graph
                .packages
                .iter()
                .map(|(name, package)| {
                    let source = &package.source;
                    let kind = match source.kind {
                        PackageKind::Exe => "exe",
                        PackageKind::Lib => "lib",
                    };
                    Ok((
                        name.clone(),
                        LockedPackage {
                            huelibs: package
                                .build
                                .huelibs
                                .iter()
                                .map(|(name, binary)| {
                                    Ok((
                                        name.clone(),
                                        LockedLibrary {
                                            path: relative(base, &binary.path)?,
                                            blake3: binary.digest.clone(),
                                            interface_blake3: binary.bindings.as_ref().map(|b| {
                                                blake3::hash(b.source.as_bytes())
                                                    .to_hex()
                                                    .to_string()
                                            }),
                                        },
                                    ))
                                })
                                .collect::<Result<_, Error>>()?,
                            manifest: relative(base, &package.manifest)?,
                            path: relative(base, &package.directory)?,
                            entry: relative(base, &source.entry)?,
                            kind: kind.into(),
                            version: package.version.clone(),
                            source_root: relative(base, &source.source_root)?,
                            dependencies: source.dependencies.iter().cloned().collect(),
                        },
                    ))
                })
                .collect::<Result<_, Error>>()?,
        };
        if locked {
            let previous: Lock = read_json(&path).map_err(|error| Error::lock(&path, error))?;
            if previous != lock {
                if os != SourceOs::default() {
                    let mut error = Error::lock(
                        &path,
                        format!(
                            "{}: locked dependency graph differs from the manifests; multi-host locks are not supported yet",
                            os.name()
                        ),
                    );
                    error.help =
                        "Use an unlocked bundle or a dependency graph shared by both hosts.";
                    return Err(error);
                }
                return Err(Error::lock(
                    &path,
                    format!(
                        "{}: locked dependency graph differs from the manifests",
                        os.name()
                    ),
                ));
            }
        }
        let inputs = std::iter::once(path.clone())
            .chain(graph.configurations.keys().cloned())
            .chain(graph.configurations.values().flat_map(|c| c.target_files.values())
                .filter_map(|p| fs::canonicalize(p).ok().or_else(|| {
                    Some(fs::canonicalize(p.parent()?).ok()?.join(p.file_name()?))
                })))
            .chain(
                graph
                    .packages
                    .values()
                    .flat_map(|p| p.build.huelibs.values().map(|dep| dep.path.clone())),
            )
            .chain(
                graph
                    .packages
                    .values()
                    .map(|package| package.source.entry.clone()),
            )
            .collect();
        let package_dirs = graph
            .configurations
            .values()
            .flat_map(|configuration| configuration.members.values())
            .map(|package| package.directory.clone())
            .collect();
        let order = graph
            .order
            .into_iter()
            .filter(|name| configuration.members.contains_key(name))
            .collect();
        let output_dir = configuration.output_dir.clone();
        Ok(Some(Self {
            manifest,
            output_dir,
            executable_dir: configuration.executable_dir.clone(),
            jobs: configuration.jobs,
            path,
            lock,
            inputs,
            package_dirs,
            packages: graph.packages,
            order,
        }))
    }

    pub(super) fn root(&self) -> &Path {
        self.manifest.parent().unwrap()
    }

    pub(super) fn output_dir(&self) -> &Path {
        &self.output_dir
    }

    pub(super) fn executable_dir(&self) -> &Path {
        &self.executable_dir
    }

    pub(super) fn select(&self, name: Option<&str>, all: bool) -> Result<Vec<Target>, Error> {
        if all && name.is_some() {
            return Err(Error::manifest(&self.manifest, "choose a package or --all"));
        }
        if all {
            return self.order.iter().map(|name| self.target(name)).collect();
        }
        let name = if let Some(name) = name {
            if self
                .lock
                .members
                .binary_search_by(|member| member.as_str().cmp(name))
                .is_err()
            {
                return Err(Error::manifest(
                    &self.manifest,
                    format!(
                        "unknown package '{name}'; available packages: {}",
                        self.lock.members.join(", ")
                    ),
                ));
            }
            name
        } else {
            self.lock.default.as_deref().ok_or_else(|| {
                Error::manifest(
                    &self.manifest,
                    format!(
                        "select a package or set default in hue.toml; available packages: {}",
                        self.lock.members.join(", ")
                    ),
                )
            })?
        };
        Ok(vec![self.target(name)?])
    }

    fn target(&self, name: &str) -> Result<Target, Error> {
        let package = &self.packages[name];
        let mut build = package.build.clone();
        let mut dependencies = BTreeMap::new();
        let mut pending: Vec<_> = package.source.dependencies.iter().collect();
        while let Some(name) = pending.pop() {
            if dependencies.contains_key(name) {
                continue;
            }
            let dependency = &self.packages[name];
            huelib_consumer::merge(&mut build.huelibs, &dependency.build.huelibs)
                .map_err(|e| Error::manifest(&package.manifest, e))?;
            let source = &dependency.source;
            dependencies.insert(name.clone(), source.clone());
            pending.extend(source.dependencies.iter());
        }
        if !build.huelibs.is_empty() {
            if build.ape {
                huelib_consumer::check_bundle(&build.huelibs)
            } else {
                huelib_consumer::check_runtime_names(&build.huelibs)
            }
            .map_err(|e| Error::manifest(&package.manifest, e))?;
            if build.firmware.is_some() || build.environment == Some(TargetKind::Freestanding) {
                return Err(Error::manifest(
                    &package.manifest,
                    "freestanding targets cannot use hosted .huelib dependencies",
                ));
            }
            huelib_consumer::host_target().map_err(|e| Error::manifest(&package.manifest, e))?;
        }
        let mut root = package.source.clone();
        let mut native_interfaces = BTreeMap::new();
        let mut symbols = BTreeMap::new();
        // Each source package may import only its own trusted direct edges,
        // regardless of whether a sibling or transitive dep trusted the archive.
        for (owner, source) in dependencies
            .iter_mut()
            .map(|(owner, source)| (owner.as_str(), source))
            .chain(std::iter::once((name, &mut root)))
        {
            for (binary, dep) in &self.packages[owner].build.huelibs {
                if dep.bindings.is_some() {
                    source.dependencies.insert(binary.clone());
                }
            }
        }
        for (binary, dep) in &build.huelibs {
            let Some(bindings) = &dep.bindings else {
                continue;
            };
            for symbol in bindings.symbols.keys() {
                if let Some(prior) = symbols.insert(symbol.as_str(), binary) {
                    return Err(Error::manifest(
                        &package.manifest,
                        format!(
                            "native symbol '{symbol}' is exported by both '{prior}' and '{binary}'"
                        ),
                    ));
                }
            }
            native_interfaces.insert(binary.clone(), bindings.source.clone());
            dependencies.insert(
                binary.clone(),
                SourcePackage {
                    entry: dep.path.join("lib.hue"),
                    source_root: dep.path.clone(),
                    kind: PackageKind::Lib,
                    dependencies: BTreeSet::new(),
                },
            );
        }
        // A linker-only dependency can also shadow a generated symbol.
        // Reject known collisions even if only one package requested imports.
        if !symbols.is_empty() {
            for (binary, dep) in &build.huelibs {
                if dep.bindings.is_some() {
                    continue;
                }
                for symbol in dep
                    .package
                    .public_symbols()
                    .map_err(|e| Error::manifest(&package.manifest, e))?
                {
                    if let Some(prior) = symbols.get(symbol) {
                        return Err(Error::manifest(
                            &package.manifest,
                            format!(
                                "native symbol '{symbol}' is exported by both '{prior}' and '{binary}'"
                            ),
                        ));
                    }
                }
            }
        }
        Ok(Target {
            name: name.into(),
            kind: package.source.kind,
            version: package.version.clone(),
            alternate: None,
            packages: PackageGraph {
                name: name.into(),
                root,
                native_interfaces,
                dependencies,
                target: package.build.environment,
                firmware: package.build.firmware,
                ape: package.build.ape,
                forbid_heap: package.build.forbid_heap,
                asset_limits: package.build.asset_limits,
                package_dirs: self.package_dirs.clone(),
            },
            build,
        })
    }
}

impl Graph {
    fn configure(&mut self, manifest: &Path) -> Result<(), Error> {
        if !self.configurations.contains_key(manifest) {
            let configuration = Configuration::load(manifest, self.os)?;
            self.configurations.insert(manifest.into(), configuration);
        }
        Ok(())
    }

    fn visit(&mut self, manifest: &Path, name: &str) -> Result<(), Error> {
        if let Some(previous) = self.packages.get(name) {
            if !same_path(&previous.manifest, manifest) {
                return Err(Error::manifest(
                    manifest,
                    format!(
                        "package '{name}' also names {}",
                        previous.manifest.display()
                    ),
                ));
            }
            if let Some(start) = self.active.iter().position(|active| active == name) {
                let chain = self.active[start..]
                    .iter()
                    .map(String::as_str)
                    .chain([name])
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(Error::manifest(
                    manifest,
                    format!("package dependency cycle: {chain}"),
                ));
            }
            return Ok(());
        }
        if self.active.len() >= MAX_DEPTH {
            return Err(Error::manifest(
                manifest,
                "package graph exceeds 128 levels of dependencies",
            ));
        }
        let configuration = &self.configurations[manifest];
        let package = configuration.members.get(name).cloned().ok_or_else(|| {
            Error::manifest(
                manifest,
                format!(
                    "dependency '{name}' points to project '{}' with packages: {}",
                    configuration.name,
                    configuration
                        .members
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        })?;
        self.active.push(name.into());
        let dependencies = package.source.dependencies.clone();
        self.packages.insert(name.into(), package);
        for dependency in &dependencies {
            let configuration = &self.configurations[manifest];
            if configuration.members.contains_key(dependency) {
                self.visit(manifest, dependency)?;
                continue;
            }
            let location = &configuration.externals[dependency];
            let location = local_path(manifest, manifest.parent().unwrap(), location.path())?;
            let child_manifest = manifest_path(&location).map_err(|mut error| {
                error.message = format!(
                    "dependency '{dependency}' at {}: {}",
                    location.display(),
                    error.message
                );
                error
            })?;
            self.configure(&child_manifest)?;
            self.visit(&child_manifest, dependency)?;
        }
        self.active.pop();
        self.order.push(name.into());
        Ok(())
    }
}

impl Configuration {
    fn load(path: &Path, os: SourceOs) -> Result<Self, Error> {
        let bytes = bounded_bytes(path).map_err(|error| Error::manifest(path, error))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|error| Error::manifest(path, format!("manifest must be UTF-8: {error}")))?;
        let mut manifest: Manifest =
            toml::from_str(text).map_err(|error| Error::manifest(path, error.to_string()))?;
        if let Some(format) = manifest.format
            && format != MANIFEST_FORMAT
        {
            return Err(Error::manifest(
                path,
                format!("unsupported manifest format {format}; expected {MANIFEST_FORMAT}"),
            ));
        }
        check_name(path, &manifest.name)?;
        check_version(path, manifest.version.as_deref())?;
        let base = path.parent().unwrap();
        let target_files = target_files(path, &manifest.targets)?;
        let (output_dir, executable_dir) = if let Some(dir) = &manifest.target_dir {
            let dir = local_path(path, base, dir)?;
            (dir.clone(), dir)
        } else {
            (base.join("target/hue"), base.join(".output"))
        };
        let mut build = BuildConfig::default();
        build.apply(manifest.build, path, base)?;
        let implicit = manifest.packages.is_empty();
        if implicit {
            manifest.packages.insert(
                manifest.name.clone(),
                PackageSpec::Details(PackageDetails {
                    path: Some(PathBuf::from(".")),
                    kind: manifest.kind,
                    entry: manifest.entry,
                    source_root: manifest.source_root,
                    ..PackageDetails::default()
                }),
            );
        } else if manifest.kind.is_some()
            || manifest.entry.is_some()
            || manifest.source_root.is_some()
        {
            return Err(Error::manifest(
                path,
                "set kind, entry and source_root on individual packages",
            ));
        }
        let names: BTreeSet<_> = manifest.packages.keys().cloned().collect();
        if cfg!(windows) {
            let mut filenames = BTreeMap::new();
            for name in &names {
                if let Some(previous) = filenames.insert(name.to_ascii_lowercase(), name) {
                    return Err(Error::manifest(
                        path,
                        format!(
                            "packages '{previous}' and '{name}' have the same output name on Windows"
                        ),
                    ));
                }
            }
        }
        for (name, dependency) in &manifest.dependencies {
            check_name(path, name)?;
            if let ExternalSpec::Details(details) = dependency
                && details.trusted.is_some()
                && details.path.extension().is_none_or(|ext| ext != "huelib")
            {
                return Err(Error::manifest(
                    path,
                    "trusted applies only to .huelib dependencies",
                ));
            }
            if let ExternalSpec::Details(ExternalDetails {
                target: Some(hosts),
                ..
            }) = dependency
                && (hosts.is_empty()
                    || hosts
                        .iter()
                        .any(|v| !matches!(v.as_str(), "windows" | "linux" | "macos"))
                    || hosts.iter().collect::<BTreeSet<_>>().len() != hosts.len())
            {
                return Err(Error::manifest(
                    path,
                    format!("dependency '{name}' target must list unique hosts: windows, linux, macos"),
                ));
            }
            if names.contains(name) {
                return Err(Error::manifest(
                    path,
                    format!("dependency '{name}' also names a project package"),
                ));
            }
            if let ExternalSpec::Details(details) = dependency
                && details
                    .package
                    .as_deref()
                    .is_some_and(|target| target != name)
            {
                return Err(Error::manifest(
                    path,
                    format!("dependency key '{name}' must match its package name"),
                ));
            }
        }
        let inherited = manifest.deps.unwrap_or_else(|| {
            if implicit {
                manifest.dependencies.keys().cloned().collect()
            } else {
                Vec::new()
            }
        });
        let mut members = BTreeMap::new();
        let mut directories: BTreeMap<PathBuf, String> = BTreeMap::new();
        for (name, spec) in manifest.packages {
            check_name(path, &name)?;
            let mut details = match spec {
                PackageSpec::Path(path) => PackageDetails {
                    path: Some(path),
                    ..PackageDetails::default()
                },
                PackageSpec::Details(details) => details,
            };
            let mut dependencies = BTreeSet::new();
            for dependency in details.deps.take().as_deref().unwrap_or(&inherited) {
                if !names.contains(dependency) && !manifest.dependencies.contains_key(dependency) {
                    return Err(Error::manifest(
                        path,
                        format!("package '{name}' has unknown dependency '{dependency}'"),
                    ));
                }
                if !dependencies.insert(dependency.clone()) {
                    return Err(Error::manifest(
                        path,
                        format!("package '{name}' repeats dependency '{dependency}'"),
                    ));
                }
            }
            let version = details.version.take().or_else(|| manifest.version.clone());
            check_version(path, version.as_deref())?;
            let directory = details.path.as_deref().unwrap_or_else(|| Path::new(&name));
            let directory = canonical(path, &local_path(path, base, directory)?)?;
            if !directory.is_dir() || !directory.starts_with(base) {
                return Err(Error::manifest(
                    path,
                    format!("package '{name}' path must be a directory inside the project"),
                ));
            }
            if let Some(previous) = directories.insert(directory.clone(), name.clone()) {
                return Err(Error::manifest(
                    path,
                    format!("packages '{previous}' and '{name}' share a package directory"),
                ));
            }
            let mut build = build.clone();
            build.apply(std::mem::take(&mut details.build), path, &directory)?;
            dependencies.retain(|key| match manifest.dependencies.get(key) {
                Some(ExternalSpec::Details(ExternalDetails {
                    target: Some(hosts),
                    ..
                })) => {
                    build.firmware.is_none()
                        && build.environment != Some(TargetKind::Freestanding)
                        && hosts.iter().any(|host| host == os.name())
                }
                _ => true,
            });
            // Keep binary edges out of the source graph until the target closure
            // is known. Inactive binary packages must not be opened.
            let binaries: Vec<_> = dependencies
                .iter()
                .filter(|key| {
                    manifest.dependencies.get(*key).is_some_and(|spec| {
                        spec.path().extension().is_some_and(|ext| ext == "huelib")
                    })
                })
                .cloned()
                .collect();
            for key in binaries {
                let file = canonical(
                    path,
                    &local_path(path, base, manifest.dependencies[&key].path())?,
                )?;
                let trusted = matches!(&manifest.dependencies[&key], ExternalSpec::Details(details) if details.trusted == Some(true));
                let binary = huelib_consumer::Dependency::read(&key, file, os, trusted)
                    .map_err(|e| Error::manifest(path, e))?;
                dependencies.remove(&key);
                build.huelibs.insert(key, binary);
            }
            let source = source_package(path, &directory, &name, &details, dependencies)?;
            if build.ape {
                if source.kind != PackageKind::Exe
                    || build.environment == Some(TargetKind::Freestanding)
                    || build.backend.as_deref() == Some("cranelift")
                {
                    return Err(Error::manifest(
                        path,
                        format!(
                            "build.target 'ape' requires a hosted executable with the C backend for package '{name}'"
                        ),
                    ));
                }
                build.environment = Some(TargetKind::Hosted);
            }
            if build.firmware.is_some() {
                if source.kind != PackageKind::Exe {
                    return Err(Error::manifest(
                        path,
                        format!(
                            "firmware build.target requires an executable package; set it on an executable member instead of '{name}'"
                        ),
                    ));
                }
                if build.environment == Some(TargetKind::Hosted) {
                    return Err(Error::manifest(
                        path,
                        format!(
                            "firmware build.target requires a freestanding environment for package '{name}'"
                        ),
                    ));
                }
            }
            members.insert(
                name,
                Package {
                    manifest: path.into(),
                    directory,
                    source,
                    version,
                    build,
                },
            );
        }
        for (name, package) in &members {
            for ancestor in package.source.entry.ancestors() {
                if ancestor == package.directory {
                    break;
                }
                if let Some(owner) = directories.get(ancestor) {
                    return Err(Error::manifest(
                        path,
                        format!("package '{name}' entry is inside package '{owner}'"),
                    ));
                }
            }
        }
        let default = if let Some(default) = manifest.default {
            if !members.contains_key(&default) {
                return Err(Error::manifest(
                    path,
                    format!("unknown default package '{default}'"),
                ));
            }
            Some(default)
        } else if members.len() == 1 {
            members.keys().next().cloned()
        } else {
            let mut executables = members
                .iter()
                .filter(|(_, package)| package.source.kind == PackageKind::Exe)
                .map(|(name, _)| name);
            let first = executables.next();
            if executables.next().is_none() {
                first.cloned()
            } else {
                None
            }
        };
        Ok(Self {
            name: manifest.name,
            version: manifest.version,
            default,
            output_dir,
            executable_dir,
            jobs: build.jobs,
            members,
            externals: manifest.dependencies,
            target_files,
        })
    }
}

fn source_package(
    manifest: &Path,
    directory: &Path,
    name: &str,
    details: &PackageDetails,
    dependencies: BTreeSet<String>,
) -> Result<SourcePackage, Error> {
    let source_root = details
        .source_root
        .as_ref()
        .map(|root| canonical(manifest, &local_path(manifest, directory, root)?))
        .transpose()?;
    let configured = details.kind.map(PackageKind::from);
    let entry = if let Some(entry) = &details.entry {
        local_path(manifest, directory, entry)?
    } else if let Some(kind) = configured {
        let file = match kind {
            PackageKind::Exe => "main.hue",
            PackageKind::Lib => "lib.hue",
        };
        let nested = directory.join("src");
        let roots = if let Some(root) = &source_root {
            vec![root.as_path()]
        } else {
            vec![directory, &nested]
        };
        let mut entries = roots
            .into_iter()
            .map(|root| root.join(file))
            .filter(|file| file.is_file());
        let entry = entries.next().ok_or_else(|| {
            Error::manifest(
                manifest,
                format!("package '{name}' needs {file}; set an explicit entry for a custom layout"),
            )
        })?;
        if entries.next().is_some() {
            return Err(Error::manifest(
                manifest,
                format!(
                    "package '{name}' has {file} both at the root and under src; choose a source root or entry file"
                ),
            ));
        }
        entry
    } else {
        conventional_entry(directory, source_root.as_deref(), false)
            .map_err(|message| Error::manifest(manifest, format!("package '{name}': {message}")))?
    };
    let entry = canonical(manifest, &entry)?;
    if !entry.is_file() || entry.extension().is_none_or(|ext| ext != "hue") {
        return Err(Error::manifest(
            manifest,
            format!("package '{name}' entry must name a regular .hue file"),
        ));
    }
    if !entry.starts_with(directory) {
        return Err(Error::manifest(
            manifest,
            format!("package '{name}' entry must stay inside its package directory"),
        ));
    }
    let source_root = source_root.unwrap_or_else(|| entry.parent().unwrap().to_owned());
    if !source_root.is_dir()
        || !source_root.starts_with(directory)
        || !entry.starts_with(&source_root)
    {
        return Err(Error::manifest(
            manifest,
            format!(
                "package '{name}' source_root must be a package directory that contains the entry"
            ),
        ));
    }
    for part in entry
        .strip_prefix(&source_root)
        .unwrap()
        .with_extension("")
        .iter()
    {
        check_name(manifest, &part.to_string_lossy())?;
    }
    let kind = configured.unwrap_or_else(|| {
        if entry.file_name().is_some_and(|name| name == "lib.hue") {
            PackageKind::Lib
        } else {
            PackageKind::Exe
        }
    });
    Ok(SourcePackage {
        entry,
        source_root,
        dependencies,
        kind,
    })
}

fn canonical(manifest: &Path, path: &Path) -> Result<PathBuf, Error> {
    fs::canonicalize(path)
        .map_err(|error| Error::manifest(manifest, format!("{}: {error}", path.display())))
}

fn check_version(path: &Path, version: Option<&str>) -> Result<(), Error> {
    if version.is_some_and(|version| version.trim().is_empty()) {
        return Err(Error::manifest(path, "package version must be nonempty"));
    }
    Ok(())
}

fn check_name(path: &Path, name: &str) -> Result<(), Error> {
    let (tokens, errors) = hue::syntax::lex(0, name);
    if tokens.len() != 2
        || tokens[0].kind != hue::syntax::TokenKind::Ident
        || tokens[0].span.end != name.len()
        || tokens[0].span.start != 0
        || !errors.is_empty()
        || matches!(name, "pkg" | "self" | "super" | "std" | "dep")
    {
        return Err(Error::manifest(
            path,
            format!("'{name}' is not a valid package name"),
        ));
    }
    Ok(())
}

impl Project {
    pub(super) fn protect(&self, path: &Path) -> Result<(), Error> {
        let absolute = fs::canonicalize(path).or_else(|_| -> io::Result<PathBuf> {
            let path = std::path::absolute(path)?;
            let parent = fs::canonicalize(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            Ok(parent.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?))
        });
        if let Ok(absolute) = absolute
            && self.inputs.iter().any(|input| same_path(input, &absolute))
        {
            return Err(Error::manifest(
                path,
                "choose an output path separate from package configuration",
            ));
        }
        Ok(())
    }

    pub(super) fn write_lock(&self) -> Result<(), Error> {
        if let Ok(metadata) = self.path.symlink_metadata()
            && !metadata.file_type().is_file()
        {
            return Err(Error::lock(
                &self.path,
                "lockfile path must be a regular file",
            ));
        }
        let mut bytes = serde_json::to_vec_pretty(&self.lock)
            .map_err(|error| Error::lock(&self.path, error.to_string()))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(Error::lock(
                &self.path,
                "dependency graph exceeds the lockfile size limit",
            ));
        }
        if bounded_bytes(&self.path).is_ok_and(|current| current == bytes) {
            return Ok(());
        }
        let staging = self
            .path
            .with_extension(format!("lock.{}.tmp", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
            .map_err(|error| Error::lock(&staging, error.to_string()))?;
        let written = file.write_all(&bytes);
        drop(file);
        let published = written.and_then(|()| fs::rename(&staging, &self.path));
        if let Err(error) = published {
            let _ = fs::remove_file(&staging);
            return Err(Error::lock(&self.path, error.to_string()));
        }
        Ok(())
    }
}

fn local_path(manifest: &Path, base: &Path, path: &Path) -> Result<PathBuf, Error> {
    if path.as_os_str().is_empty()
        || path.has_root()
        || matches!(
            path.components().next(),
            Some(std::path::Component::Prefix(_))
        )
    {
        return Err(Error::manifest(
            manifest,
            "package paths must be nonempty and relative",
        ));
    }
    Ok(base.join(path))
}

/// Simple project-selected target names cannot be confused with paths.
pub(super) fn target_label(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn target_files(manifest: &Path, targets: &BTreeMap<String, PathBuf>) -> Result<BTreeMap<String, PathBuf>, Error> {
    let mut folded = BTreeMap::new();
    targets.iter().map(|(name, path)| {
        if !target_label(name) || path.extension().and_then(|v| v.to_str()) != Some("toml") {
            return Err(Error::manifest(manifest, format!("target '{name}' must use an ASCII label (letters, digits, hyphens, underscores) and a relative .toml file")));
        }
        if let Some(previous) = folded.insert(name.to_ascii_lowercase(), name) {
            return Err(Error::manifest(manifest, format!("target names '{previous}' and '{name}' differ only by case; target artifact namespaces must be unambiguous on every filesystem")));
        }
        Ok((name.clone(), local_path(manifest, manifest.parent().unwrap(), path)?))
    }).collect()
}

/// Resolve the explicitly selected alias before loading the OS-filtered graph.
/// Merely declaring a target never loads its SDK or executes its commands.
pub(super) fn named_target(project: &Path, name: &str) -> Result<PathBuf, Error> {
    let manifest = manifest_path(project)?;
    if !target_label(name) {
        return Err(Error::manifest(&manifest, "target names must be ASCII labels, not paths"));
    }
    let bytes = bounded_bytes(&manifest).map_err(|error| Error::manifest(&manifest, error))?;
    let text = std::str::from_utf8(&bytes).map_err(|error| Error::manifest(&manifest, error.to_string()))?;
    let data: Manifest = toml::from_str(text).map_err(|error| Error::manifest(&manifest, error.to_string()))?;
    if data.format.is_some_and(|format| format != MANIFEST_FORMAT) {
        return Err(Error::manifest(&manifest, "unsupported package manifest format"));
    }
    let files = target_files(&manifest, &data.targets)?;
    if let Some(file) = files.get(name) {
        return Ok(file.clone());
    }
    // Do not accidentally fall back to an installed profile with a spelling
    // differing only in case from a project declaration. The alias uniquely
    // names its artifact namespace, including on case-insensitive filesystems.
    if let Some((exact, _)) = files.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)) {
        return Err(Error::manifest(&manifest, format!("target '{name}' does not match the exact declared name '{exact}'; target names are case-sensitive")));
    }
    // Only explicitly selected installed targets are loaded. Project overrides
    // win, and the compiler's installation (not PATH/CWD) supplies the registry.
    let registry = hue::installation::executable_path().ok().and_then(|exe| {
        exe.parent().map(|dir| dir.join("libexec").join("targets"))
    });
    if let Some(registry) = registry {
        // Directory entry spelling is authoritative even on a filesystem that
        // treats Foo.toml and foo.toml as the same path. Never load a differently
        // cased profile by accident, or accept two case-colliding target packs.
        if let Ok(entries) = fs::read_dir(&registry) {
            let wanted = format!("{name}.toml");
            let mut matching = entries.filter_map(Result::ok).filter_map(|entry| {
                let filename = entry.file_name().into_string().ok()?;
                (filename.eq_ignore_ascii_case(&wanted) && entry.path().is_file()).then_some((filename, entry.path()))
            }).collect::<Vec<_>>();
            matching.sort_by(|a,b| a.0.cmp(&b.0));
            if matching.len() > 1 {
                return Err(Error::manifest(&manifest, format!("installed targets {} differ only by case; target artifact namespaces must be unambiguous", matching.iter().map(|(filename,_)| filename.as_str()).collect::<Vec<_>>().join(", "))));
            }
            if let Some((filename, installed)) = matching.pop() {
                if filename == wanted {
                    return Ok(installed);
                }
                return Err(Error::manifest(&manifest, format!("target '{name}' does not match exact installed file '{filename}'; target names are case-sensitive")));
            }
        }
    }
    Err(Error::manifest(&manifest, format!("unknown target '{name}'; declared targets: {}. Install the matching Hue target pack or use --target ./file.toml for a direct manifest.", files.keys().cloned().collect::<Vec<_>>().join(", "))))
}

fn manifest_path(path: &Path) -> Result<PathBuf, Error> {
    let file = if path.is_dir() {
        path.join(PACKAGE_MANIFEST)
    } else {
        path.to_owned()
    };
    let canonical =
        fs::canonicalize(&file).map_err(|error| Error::manifest(&file, error.to_string()))?;
    if !canonical.is_file()
        || canonical
            .file_name()
            .is_none_or(|name| name != PACKAGE_MANIFEST)
    {
        return Err(Error::manifest(
            &file,
            "dependency path must name hue.toml or its directory",
        ));
    }
    Ok(canonical)
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn relative(base: &Path, file: &Path) -> Result<String, Error> {
    if same_path(base, file) {
        return Ok(".".into());
    }
    let base_parts: Vec<_> = base.components().collect();
    let file_parts: Vec<_> = file.components().collect();
    let common = base_parts
        .iter()
        .zip(&file_parts)
        .take_while(|(left, right)| {
            same_path(Path::new(left.as_os_str()), Path::new(right.as_os_str()))
        })
        .count();
    if common == 0 {
        return Err(Error::manifest(
            file,
            "lock paths must share the project filesystem root",
        ));
    }
    let mut parts = vec![".."; base_parts.len() - common];
    for component in &file_parts[common..] {
        let part = component
            .as_os_str()
            .to_str()
            .ok_or_else(|| Error::manifest(file, "lock paths must be UTF-8"))?;
        parts.push(part);
    }
    Ok(parts.join("/"))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = bounded_bytes(path)?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

fn bounded_bytes(path: &Path) -> Result<Vec<u8>, String> {
    if !fs::metadata(path)
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("package configuration must be a regular file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("package configuration exceeds 1 MiB".into());
    }
    Ok(bytes)
}

pub(super) fn nearest_manifest(from: &Path) -> Option<PathBuf> {
    from.ancestors()
        .map(|directory| directory.join(PACKAGE_MANIFEST))
        .find(|path| path.is_file())
}

pub(super) fn run_lock(args: impl Iterator<Item = OsString>) -> Result<bool, String> {
    let mut path = None;
    let mut json = false;
    for arg in args {
        match arg.to_str() {
            Some("--json") => json = true,
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown lock option '{flag}'"));
            }
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err("lock needs one project directory or manifest path".into()),
        }
    }
    let path = if let Some(path) = path {
        path
    } else {
        let directory = std::env::current_dir().map_err(|error| error.to_string())?;
        nearest_manifest(&directory).unwrap_or_else(|| directory.join(PACKAGE_MANIFEST))
    };
    let path = if path.is_dir() {
        path.join(PACKAGE_MANIFEST)
    } else {
        path
    };
    let project = match Project::load(&path, false) {
        Ok(Some(project)) => project,
        Ok(None) => {
            return Ok(Error::manifest(&path, "lock requires a hue.toml manifest").report(json));
        }
        Err(error) => return Ok(error.report(json)),
    };
    if let Err(error) = project.write_lock() {
        return Ok(error.report(json));
    }
    if json {
        println!(
            "{}",
            serde_json::json!({"lockfile": project.path.to_string_lossy(), "packages": project.lock.packages.len()})
        );
    } else {
        println!(
            "Locked {} packages in {}",
            project.lock.packages.len(),
            project.path.display()
        );
    }
    Ok(true)
}
