//! Reserved staging names for disposable, locked cache buckets. A writer holds
//! the bucket lock from creation to publication, so after acquiring an exclusive
//! lock any recognized regular staging file is abandoned by its prior writer.
const PREFIX: &str = ".hue-cache-stage-v2.";

pub(super) fn name(key: &str, pid: u32, nonce: u128) -> String {
    format!("{PREFIX}{key}.{pid}.{nonce}.tmp")
}

pub(super) fn recognized(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(PREFIX) else {
        return false;
    };
    let mut pieces = rest.split('.');
    let (Some(key), Some(pid), Some(nonce), Some("tmp"), None) = (
        pieces.next(),
        pieces.next(),
        pieces.next(),
        pieces.next(),
        pieces.next(),
    ) else {
        return false;
    };
    key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && pid.parse::<u32>().is_ok()
        && !nonce.is_empty()
        && nonce.bytes().all(|b| b.is_ascii_digit())
        && nonce.parse::<u128>().is_ok()
}
