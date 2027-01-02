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
    ctime:i64,
    ctime_nsec:i64,
    mode:u32,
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
            ctime:m.ctime(),
            ctime_nsec:m.ctime_nsec(),
            mode:m.mode(),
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
                        | "TOOLCHAINS"
                        | "MACOSX_DEPLOYMENT_TARGET"
                        | "IPHONEOS_DEPLOYMENT_TARGET"
                        | "TVOS_DEPLOYMENT_TARGET"
                        | "WATCHOS_DEPLOYMENT_TARGET"
                        | "XROS_DEPLOYMENT_TARGET"
                        | "C_INCLUDE_PATH"
                        | "CPLUS_INCLUDE_PATH"
                        | "OBJC_INCLUDE_PATH"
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
        // Permit the actual ambient SDK selection only when it resolves to
        // the same installed Xcode SDK. Preserve its spelling and flags.
        let sdkroot = env::var_os("SDKROOT");
        if let Some(value) = &sdkroot {
            let path = Path::new(value);
            // Independently discover Xcode's default SDK, without altering
            // any real build/probe environment or accepting a custom SDK.
            let stock=Command::new("/usr/bin/xcrun").arg("--show-sdk-path").env_remove("SDKROOT").output().ok()?;
            if !stock.status.success(){return None;}
            let stock=PathBuf::from(std::str::from_utf8(&stock.stdout).ok()?.trim());
            if !stock.is_absolute() || fs::canonicalize(&stock).ok()?!=canonical_sdk || !path.is_absolute() || fs::canonicalize(path).ok()? != canonical_sdk {
                return None;
            }
        }
        // CPATH is part of Clang's include search. Relative/empty components
        // are cwd-dependent; decline those. The exact preprocessed content
        // in every object key covers changes and newly shadowing headers.
        let cpath = env::var_os("CPATH");
        if let Some(value) = &cpath {
            if env::split_paths(value).any(|path| !path.is_absolute()) {
                return None;
            }
        }
        let library_path=env::var_os("LIBRARY_PATH");
        if let Some(value)=&library_path {
            if env::split_paths(value).any(|path| !path.is_absolute()) { return None; }
        }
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
        hash.update(b"Hue Apple stock Clang identity v2\0");
        for value in [&sdkroot, &cpath, &library_path] {
            hash.update(&[u8::from(value.is_some())]);
            if let Some(value) = value { field(&mut hash, value.as_encoded_bytes()); }
        }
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

        // Every existing effective cc1 trace and full content digest is still
        // performed. Only independent subprocess/hash work overlaps, bounded
        // by this package's actual assigned worker budget. Retain exact hash
        // order and keep optional Objective-C failure independent of C.
        let mut probes=vec![(true,true,false),(true,false,false),(false,true,false),(false,false,false)];
        if has_objc {probes.extend([(false,true,true),(false,false,true)]);}
        let tool_paths=[identity.canonical_clang.clone(),sdk_settings];
        let tool_states=[FileState::read(&tool_paths[0])?,FileState::read(&tool_paths[1])?];
        enum Part {Trace(Option<Vec<u8>>),Digest([u8;32])}
        let jobs=options.jobs.unwrap_or_else(||std::thread::available_parallelism().map_or(1,usize::from));
        let count=probes.len();
        let parts=super::super::schedule::run_indexed(count+tool_paths.len(),jobs,|i|{
            if let Some(&(generated,preprocess,objc))=probes.get(i){
                let trace=identity.probe(options,generated,preprocess,objc);
                if !objc&&trace.is_none(){return Err(());}
                Ok(Part::Trace(trace))
            }else{
                let slot=i-count;let path=&tool_paths[slot];let state=&tool_states[slot];
                let digest=c_cache::digest_tool(path,state.len).map_err(|_|())?;
                if FileState::read(path).as_ref()!=Some(state){return Err(());}
                Ok(Part::Digest(digest))
            }
        }).ok()?;
        // Reject same-build tool/SDK retargeting or content change across the
        // whole probe group, not merely within an individual hash worker.
        if tool_paths.iter().zip(&tool_states).any(|(p,s)|FileState::read(p).as_ref()!=Some(s)){return None;}
        for part in &parts[..4]{let Part::Trace(Some(trace))=part else{return None;};field(&mut hash,trace);}
        for part in &parts[count..]{let Part::Digest(digest)=part else{return None;};field(&mut hash,digest);}
        identity.snapshots.extend(tool_paths.into_iter().zip(tool_states));
        identity.compiler=*hash.finalize().as_bytes();
        if has_objc {
            // Preserve the separate optional non-ARC identity domain.
            if let [Part::Trace(Some(first)),Part::Trace(Some(second))]=&parts[4..6]{
                let mut hash=blake3::Hasher::new();hash.update(b"Hue Apple stock Objective-C non-ARC identity v1\0");
                field(&mut hash,&identity.compiler);field(&mut hash,first);field(&mut hash,second);
                identity.objc_compiler=Some(*hash.finalize().as_bytes());
            }
        }
        identity.unchanged().then_some(identity)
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

// The actual preprocessed translation unit can still ask the assembler to
// read unrelated files (e.g. .incbin/.include). Permit only simple asm symbol
// labels, not arbitrary assembler statements, strings, escapes or operands.
// This also applies to the object-cache lane now admitted under ambient paths.
pub(super) fn closed_c_asm(path:&Path)->bool {
    let Ok(data)=fs::read(path) else{return false;};closed_asm_bytes(&data)
}
fn closed_asm_bytes(b:&[u8])->bool {
    fn ws(b:&[u8],i:&mut usize){while b.get(*i).is_some_and(u8::is_ascii_whitespace){*i+=1;}}
    fn ident(c:u8)->bool{c.is_ascii_alphanumeric()||c==b'_'||c==b'$'}
    fn eat(b:&[u8],i:&mut usize,token:&[u8])->bool{
        ws(b,i);if b.get(*i..i.saturating_add(token.len()))==Some(token){*i+=token.len();true}else{false}
    }
    fn operand(b:&[u8],i:&mut usize,constraint:&[u8])->bool{
        if !eat(b,i,constraint)||!eat(b,i,b"("){return false;}ws(b,i);
        let start=*i;if !b.get(*i).is_some_and(|x|x.is_ascii_alphabetic()||*x==b'_'){return false;}
        while b.get(*i).is_some_and(|x|ident(*x)){*i+=1;}
        *i>start&&eat(b,i,b")")
    }
    let mut i=0;
    while i<b.len(){
        if matches!(b[i],b'\"'|b'\'') {
            let quote=b[i];i+=1;
            while i<b.len(){let c=b[i];i+=1;if c==quote{break;}if c==b'\\'{i=i.saturating_add(1);}}
        }else if b[i]==b'/'&&b.get(i+1)==Some(&b'*'){
            i+=2;while i+1<b.len()&&&b[i..i+2]!=b"*/"{i+=1;}i=i.saturating_add(2);
        }else if b[i]==b'/'&&b.get(i+1)==Some(&b'/'){
            i+=2;while i<b.len()&&b[i]!=b'\n'{i+=1;}
        }else if ident(b[i]){
            let start=i;while i<b.len()&&ident(b[i]){i+=1;}
            if !matches!(&b[start..i],b"asm"|b"__asm"|b"__asm__"){continue;}
            ws(b,&mut i);let mut volatile=false;
            for token in [b"__volatile__".as_slice(),b"__volatile",b"volatile"]{
                if b.get(i..i+token.len())==Some(token)&&!b.get(i+token.len()).is_some_and(|c|ident(*c)){
                    i+=token.len();volatile=true;break;
                }
            }
            if !eat(b,&mut i,b"("){return false;}ws(b,&mut i);
            let mut text=Vec::new();let mut any=false;
            while b.get(i)==Some(&b'\"'){
                any=true;i+=1;
                while i<b.len()&&b[i]!=b'\"'{if b[i]==b'\\'||b[i]==b'\n'||b[i]==b'\r'||text.len()>128{return false;}text.push(b[i]);i+=1;}
                if b.get(i)!=Some(&b'\"'){return false;}i+=1;ws(b,&mut i);
            }
            if !any{return false;}
            if text.is_empty(){
                if eat(b,&mut i,b")"){continue;}
                if !eat(b,&mut i,b":"){return false;}
                if eat(b,&mut i,b":"){
                    if !eat(b,&mut i,b":")||!eat(b,&mut i,b"\"memory\"")||!eat(b,&mut i,b")"){return false;}
                }else if !operand(b,&mut i,b"\"+r\"")||!eat(b,&mut i,b")"){return false;}
            }else if matches!(text.as_slice(),b"crc32b %w0, %w0, %w1"|b"crc32x %w0, %w0, %x1"){
                if !volatile||!eat(b,&mut i,b":")||!operand(b,&mut i,b"\"+r\"")||!eat(b,&mut i,b":")||!operand(b,&mut i,b"\"r\"")||!eat(b,&mut i,b")"){return false;}
            }else if volatile||!text.iter().all(|c|ident(*c)||*c==b'.')||!eat(b,&mut i,b")"){return false;}
        }else{i+=1;}
    }
    true
}


#[cfg(test)]
mod ambient_asm_tests {
use super::*;
 #[test]
 fn closed_assembler_label_does_not_admit_late_file_reads(){
    assert!(closed_asm_bytes(br#"extern int x(void) __asm("_x" "$UNIX2003"); const char *s="asm (.incbin)";"#));
    for input in [br#"asm(".incbin \"secret\"");"#.as_slice(),br#"__asm__(".inc" "lude \"x\"");"#.as_slice(),br#"asm volatile ("nop");"#.as_slice(),br#"asm volatile ("crc32b %w0, %w0, %w1; .incbin" : "+r"(crc) : "r"(v));"#.as_slice(),br#"asm volatile ("crc32x %w0, %w0, %x1" : "+r"(crc) : "i"(v));"#.as_slice(),br#"asm volatile ("crc32x %w0, %w0, %x1" : "+r"(crc) : "r"(v+1));"#.as_slice(),br#"asm("\x2eincbin");"#.as_slice()]{assert!(!closed_asm_bytes(input));}
    for input in [br#"__asm__ __volatile__("" ::: "memory");"#.as_slice(),br#"asm("" : "+r" (acc));"#.as_slice(),br#"asm volatile("crc32b %w0, %w0, %w1" : "+r"(crc) : "r"(val));"#.as_slice(),br#"asm volatile("crc32x %w0, %w0, %x1" : "+r"(crc) : "r"(val0));"#.as_slice()]{assert!(closed_asm_bytes(input));}
 }
}
