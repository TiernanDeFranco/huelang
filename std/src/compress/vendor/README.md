# Bundled compression sources

Hue builds these pinned sources only for native code reaching their corresponding standard-library codec. The build needs the bundled C toolchain and does not download dependencies.

- Zstandard v1.5.7 under the upstream BSD license. The zstd.c file comes from the upstream Python amalgamation script. Hue disables worker threads, legacy formats, assembly and dictionary training in the amalgamation. The public headers match the same tag. The upstream dual-license notices accompany the sources. [Zstandard release](https://github.com/facebook/zstd/releases/tag/v1.5.7)
- zlib v1.3.1 under the upstream zlib license. Only the core compression and decompression files are used. Hue adds include guards to inflate.h and inftrees.h for single-translation-unit compilation. There are no file or archive APIs in this build. The bridge enables zlib's prefixed linkage. [zlib release](https://github.com/madler/zlib/releases/tag/v1.3.1)

SHA-256 of the pinned GitHub tag archives used to build this source directory

```text
37d7284556b20954e56e1ca85b80226768902e2edabd3b649e9e72c0c9012ee3  zstd v1.5.7
17e88863f3600672ab49182f217281b6fc4d3c762bde361935e436a95214d05c  zlib v1.3.1
```

To regenerate the Zstandard amalgamation, take `build/single_file_libs/zstd-in.c` from the upstream tag. Delete the conditional definition of `ZSTD_MULTITHREAD` and the four `dictBuilder` includes. Run the upstream `combine.py` with `-r ../../lib -x legacy/zstd_legacy.h -o zstd.c` on that template.
