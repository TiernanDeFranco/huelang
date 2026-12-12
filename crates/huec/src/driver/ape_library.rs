//! Embed just the dynamic libraries used by each APE projection. The SDK
//! compiles one private loader shim; the project's trusted C boundary owns
//! symbol selection, ABI conventions, and library/symbol lifetimes.
use super::Options;
use hue::huelib::Kind;
use std::{fmt::Write, process::Command};

pub(super) fn validate(options: &Options) -> Result<(), String> {
    for (name, dependency) in &options.huelibs {
        if dependency.package.kind != Kind::Dynamic {
            return Err(format!(
                "target 'ape' cannot link hosted static library '{name}'; use portable C source or a dynamic .huelib with a trusted C bridge"
            ));
        }
        // A dependency key is a C string literal, never a filename or symbol.
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || !(dependency.windows || dependency.linux)
        {
            return Err(format!("invalid APE library selection '{name}'"));
        }
    }
    Ok(())
}

pub(super) fn stage(
    options: &Options,
    cc: &mut Command,
    mut write: impl FnMut(&str, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    if options.huelibs.is_empty() {
        return Ok(());
    }
    let mut code = String::from(LOADER);
    let mut lookup = String::from(
        "static int hue_payload(const char *name, const unsigned char **bytes, size_t *length) {\n",
    );
    let mut index = 0;
    for (name, dependency) in &options.huelibs {
        writeln!(lookup, "  if (!strcmp(name, \"{name}\")) {{").unwrap();
        for (include, predicate, payload) in [
            (
                dependency.windows,
                "IsWindows()",
                &dependency.package.windows,
            ),
            (dependency.linux, "IsLinux()", &dependency.package.linux),
        ] {
            if !include {
                continue;
            }
            // File and assembler identifiers are generated, never taken from
            // package metadata. incbin avoids formatting each byte as C text.
            let label = format!("hue_blob_{index}");
            index += 1;
            write(&format!("{label}.bin"), payload)?;
            writeln!(code, "extern const unsigned char {label}[];").unwrap();
            writeln!(
                code,
                r#"__asm__(".pushsection .rodata\n{label}:\n.incbin \"{label}.bin\"\n.popsection");"#
            ).unwrap();
            writeln!(
                lookup,
                "    if ({predicate}) {{ *bytes = {label}; *length = {}; return 1; }}",
                payload.len()
            )
            .unwrap();
        }
        lookup.push_str("  }\n");
    }
    code.push_str(&lookup);
    code.push_str("  return 0;\n}\n");
    write("hue_libraries.h", HEADER.as_bytes())?;
    write("hue_libraries.c", code.as_bytes())?;
    cc.arg("hue_libraries.c");
    Ok(())
}

const HEADER: &str = r#"#ifndef HUE_APE_LIBRARIES_H
#define HUE_APE_LIBRARIES_H
#include <limits.h>

/* For use only inside a trusted project C bridge. Do not copy this value.
   An opened library and its exported symbols live until the matching close. */
typedef struct {
    void *handle;
    char directory[PATH_MAX];
    char file[PATH_MAX];
} HueLibrary;

int hue_library_open(HueLibrary *library, const char *name);
int hue_library_close(HueLibrary *library);
#endif
"#;

const LOADER: &str = r#"#define _COSMO_SOURCE
#include "hue_libraries.h"
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <libc/dce.h>
#include <libc/temp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int hue_payload(const char *, const unsigned char **, size_t *);

static int hue_cleanup(HueLibrary *library) {
    int failed = 0;
    if (library->file[0] && unlink(library->file)) failed = 1;
    if (library->directory[0] && rmdir(library->directory)) failed = 1;
    *library = (HueLibrary){0};
    return failed;
}

int hue_library_close(HueLibrary *library) {
    if (!library || !library->handle) return 1;
    if (cosmo_dlclose(library->handle)) return 1;
    return hue_cleanup(library);
}

int hue_library_open(HueLibrary *library, const char *name) {
    const unsigned char *bytes;
    size_t length;
    if (!library || !name || !hue_payload(name, &bytes, &length)) return 1;
    *library = (HueLibrary){0};
    const char *temp = getenv("TMPDIR");
    if (!temp || !*temp) temp = IsWindows() ? getenv("TEMP") : "/tmp";
    if ((!temp || !*temp) && IsWindows()) temp = getenv("TMP");
    char base[PATH_MAX];
    if (!temp || !*temp || !realpath(temp, base)) return 2;
    int n = snprintf(library->directory, PATH_MAX, "%s/hue-XXXXXX", base);
    if (n < 0 || n >= PATH_MAX || !mkdtemp(library->directory)) return 2;
    char path[PATH_MAX];
    n = snprintf(path, PATH_MAX, "%s/plugin.%s", library->directory,
                 IsWindows() ? "dll" : "so");
    if (n < 0 || n >= PATH_MAX) {
        hue_cleanup(library);
        return 2;
    }
    int fd = open(path, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC, 0600);
    if (fd < 0) {
        hue_cleanup(library);
        return 2;
    }
    memcpy(library->file, path, n + 1);
    while (length) {
        ssize_t count = write(fd, bytes, length);
        if (count < 0 && errno == EINTR) continue;
        if (count <= 0) break;
        bytes += count;
        length -= count;
    }
    if (close(fd) || length) {
        hue_cleanup(library);
        return 3;
    }
    library->handle = cosmo_dlopen(library->file, RTLD_NOW | RTLD_LOCAL);
    if (!library->handle) {
        const char *detail = cosmo_dlerror();
        fprintf(stderr, "Cannot open embedded Hue library %s: %s%s\n", name,
                detail ? detail : "loader unavailable",
                IsLinux() ? " (Cosmopolitan may require cc for first use)" : "");
        hue_cleanup(library);
        return 4;
    }
    return 0;
}
"#;
