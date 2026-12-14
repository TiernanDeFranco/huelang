# Linux adapter used by the Rust CLI on both native Linux and Windows/WSL.
# Probe never creates files or accesses the network.
set -euo pipefail
export LC_ALL=C
PATH=/usr/bin:/bin
export PATH
unset UNZIP UNZIPOPT ZIPINFO ZIPINFOOPT

url=https://cosmo.zip/pub/cosmocc/cosmocc-4.0.2.zip
archive_sha=85b8c37a406d862e656ad4ec14be9f6ce474c1b436b9615e91a55208aced3f44
wrapper_sha=76f90c8d0de4d1197a581aaae659998e532720e6c034f5264b9719cc18f8b617
archive_limit=441763966
driver=bin/x86_64-unknown-cosmo-cc
marker=.hue-archive-sha256

die() {
    printf 'Hue APE SDK: %s\n' "$*" >&2
    exit 1
}

sha256() {
    local digest
    digest=$(sha256sum < "$1") || return 1
    printf '%s' "${digest%% *}"
}

magic() {
    head -c "$2" -- "$1" | od -An -tx1 | tr -d ' \n'
}

private_directory() {
    local path=$1 owner mode
    [[ -d $path && ! -L $path ]] || return 1
    read -r owner mode < <(stat -c '%u %a' -- "$path") || return 1
    [[ $owner == "$EUID" && $mode =~ ^[0-7]+$ ]] && (( (8#$mode & 022) == 0 ))
}

# Return 1 only for a missing cache; corrupt caches are reported, never overwritten.
installed() {
    local root=$1 path resolved
    [[ -e $root || -L $root ]] || return 1
    private_directory "$root" &&
        [[ -f $root/$marker && ! -L $root/$marker ]] &&
        [[ $(stat -c '%s' -- "$root/$marker") == "${#archive_sha}" ]] &&
        [[ $(< "$root/$marker") == "$archive_sha" ]] &&
        [[ $(realpath -e -- "$root/$driver") == "$root/bin/cosmocross" ]] &&
        [[ -f $root/$driver && -x $root/$driver ]] &&
        [[ $(sha256 "$root/$driver") == "$wrapper_sha" ]] ||
        die "invalid SDK cache: $root"
    for path in "$root"/bin/{x86_64-linux-cosmo-gcc,fixupobj,zipcopy}; do
        resolved=$(realpath -e -- "$path") || die "missing SDK helper: ${path##*/}"
        [[ $resolved == "$root/"* && -f $path && -x $path && $(magic "$path" 4) == 7f454c46 ]] ||
            die "invalid SDK helper: ${path##*/}"
    done
}

stage_archive() {
    local output=$1 fixture=$2 status size
    if [[ -n $fixture ]]; then
        [[ $fixture == /* && -f $fixture ]] ||
            die "local SDK archive must be an absolute Linux path to a regular file"
        head -c "$((archive_limit + 1))" -- "$fixture" > "$output"
    else
        command -v curl >/dev/null || die "SDK download requires curl; or set HUE_APE_ARCHIVE to the pinned archive"
        # No redirects, no user curlrc, and a process file-size limit also bounds
        # a response with no trustworthy Content-Length.
        status=$(
            ulimit -f "$(((archive_limit + 1023) / 1024))"
            curl -q --proto '=https' --connect-timeout 60 --max-time 1800 \
                --max-filesize "$archive_limit" --fail --silent --show-error \
                --output "$output" --write-out '%{http_code}' -- "$url"
        ) || die "SDK download failed"
        [[ $status == 200 ]] || die "unexpected SDK download HTTP status: $status"
    fi
    size=$(stat -c '%s' -- "$output")
    (( size <= archive_limit )) || die "unexpected SDK archive size"
    [[ $(sha256 "$output") == "$archive_sha" ]] ||
        die "Cosmopolitan 4.0.2 archive SHA-256 mismatch"
}

prepare() {
    local root=$1 stage_dir=$2 path output resolved
    local loader=$root/bin/ape-x86_64.elf converter=$root/bin/assimilate
    local -a work=()
    find "$root" -type l -print0 > "$stage_dir/links"
    while IFS= read -r -d '' path; do
        [[ $(readlink -- "$path") != /* ]] || die "unsafe SDK link: $path"
        resolved=$(realpath -e -- "$path") || die "invalid SDK link: $path"
        [[ $resolved == "$root/"* ]] || die "SDK link chain leaves the installation"
    done < "$stage_dir/links"
    [[ -z $(find "$root" ! \( -type f -o -type d -o -type l \) -print -quit) ]] ||
        die "unsupported SDK member type"
    find "$root" \( -type f -o -type d \) -exec chmod u-s,g-s,o-t,go-rwx -- {} +
    find "$root/bin" "$root/libexec" -type f -perm -u=x -print0 > "$stage_dir/tools"
    while IFS= read -r -d '' path; do
        [[ $(magic "$path" 8) == 4d5a714670443d27 ]] || continue
        [[ $path == "$converter" ]] || work+=("$path")
    done < "$stage_dir/tools"
    # The converter is itself APE; leave it until the other tools are done.
    if [[ $(magic "$converter" 8) == 4d5a714670443d27 ]]; then work+=("$converter"); fi
    for path in "${work[@]}"; do
        output=${path%/*}/.hue-elf-${path##*/}
        [[ ! -e $output && ! -L $output ]] || die "unexpected SDK tool conversion destination"
        (cd "$root" && timeout 30 "$loader" "$converter" -x -e -o "$output" "$path") >/dev/null ||
            die "SDK tool conversion failed: ${path##*/}"
        [[ $(magic "$output" 4) == 7f454c46 ]] || die "SDK tool conversion did not produce ELF"
        chmod --reference="$path" -- "$output"
        mv -T -- "$output" "$path"
    done
}

main() {
    local action=${1-} cache=${2-} fixture=${3-} base parent dest root
    [[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] ||
        die "the APE SDK requires x86-64 Linux or WSL"
    [[ $action == probe || $action == install ]] || die "expected probe or install"
    base=${cache:-${XDG_CACHE_HOME:-${HOME:?missing Linux home directory}/.cache}}
    [[ $base == /* ]] || die "expected an absolute Linux cache path"
    base=$(realpath -m -- "$base")
    parent=${base%/}/hue/cosmocc
    [[ ! $parent =~ [[:space:]] ]] || die "Cosmopolitan requires a cache path without spaces"
    dest=$parent/4.0.2-x86_64
    if ! installed "$dest"; then
        [[ $action == install ]] || exit 3
        if [[ -z $fixture ]]; then
            command -v unzip >/dev/null || die "SDK installation requires unzip on Linux"
        fi
        umask 077
        mkdir -p -- "$parent"
        [[ $(realpath -e -- "$parent") == "$parent" ]] && private_directory "$parent" ||
            die "expected a private SDK cache directory"
        stage=$(mktemp -d -- "$parent/.install-XXXXXXXX")
        [[ $stage == "$parent/.install-"* && $(realpath -e -- "$stage") == "$stage" ]] ||
            die "invalid SDK staging directory"
        trap 'rm -rf -- "$stage"' EXIT
        stage_archive "$stage/sdk.zip" "$fixture"
        command -v unzip >/dev/null || die "SDK installation requires unzip on Linux"
        root=$stage/sdk
        mkdir -- "$root"
        # Only the exact pinned archive reaches the extractor; never unpack
        # arbitrary network/fixture input. Preserve SDK executable modes.
        unzip -q "$stage/sdk.zip" -d "$root" || die "could not extract the pinned SDK archive"
        prepare "$root" "$stage"
        printf '%s' "$archive_sha" > "$root/$marker"
        installed "$root"
        if ! mv -T -- "$root" "$dest" 2>/dev/null; then
            installed "$dest" || die "cannot publish the prepared SDK cache"
        fi
    fi
    printf '%s\n' "$dest/$driver"
}

main "$@"
