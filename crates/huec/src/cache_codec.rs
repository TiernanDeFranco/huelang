//! Adaptive, bounded disk representation for immutable cache payloads.
//! Compression never changes the caller's artifact key.
use std::{borrow::Cow, io};
pub(crate) const MAGIC: &[u8; 12] = b"HUE-LZ4-v1!!";
const HEADER: usize = 12 + 1 + 8 + 32;
fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid compressed cache artifact",
    )
}

pub fn encode(bytes: &[u8]) -> Cow<'_, [u8]> {
    if bytes.len() < 4096 && !bytes.starts_with(MAGIC) {
        return Cow::Borrowed(bytes);
    }
    let compressed = if bytes.len() >= 4096 {
        lz4_flex::block::compress(bytes)
    } else {
        Vec::new()
    };
    let use_compressed = !compressed.is_empty()
        && compressed.len().saturating_add(HEADER) <= bytes.len() - bytes.len() / 8;
    if !use_compressed && !bytes.starts_with(MAGIC) {
        return Cow::Borrowed(bytes);
    }
    let payload = if use_compressed {
        compressed.as_slice()
    } else {
        bytes
    };
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend_from_slice(MAGIC);
    out.push(u8::from(use_compressed));
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(blake3::hash(bytes).as_bytes());
    out.extend_from_slice(payload);
    Cow::Owned(out)
}
pub fn decode(bytes: Vec<u8>, maximum: usize) -> io::Result<Vec<u8>> {
    if !bytes.starts_with(MAGIC) {
        return if bytes.len() <= maximum {
            Ok(bytes)
        } else {
            Err(invalid())
        };
    }
    let header = bytes.get(..HEADER).ok_or_else(invalid)?;
    let n = usize::try_from(u64::from_le_bytes(header[13..21].try_into().unwrap()))
        .map_err(|_| invalid())?;
    if n > maximum {
        return Err(invalid());
    }
    let payload = &bytes[HEADER..];
    if payload.len() > maximum {
        return Err(invalid());
    }
    let decoded = match header[12] {
        0 if payload.len() == n => payload.to_vec(),
        1 => {
            let mut raw = vec![0; n];
            let written =
                lz4_flex::block::decompress_into(payload, &mut raw).map_err(|_| invalid())?;
            if written != n {
                return Err(invalid());
            }
            raw
        }
        _ => return Err(invalid()),
    };
    if blake3::hash(&decoded).as_bytes() != &header[21..HEADER] {
        return Err(invalid());
    }
    Ok(decoded)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adaptive_codec_roundtrips_and_bounds() {
        for raw in [
            vec![7; 65536],
            b"tiny".to_vec(),
            MAGIC.to_vec(),
            (0..8192).map(|i| (i * 137 + i / 31) as u8).collect(),
        ] {
            let encoded = encode(&raw);
            assert_eq!(decode(encoded.to_vec(), raw.len()).unwrap(), raw);
            if !raw.is_empty() {
                assert!(decode(encoded.to_vec(), raw.len() - 1).is_err());
            }
        }
        let raw = vec![1; 100000];
        let packed = encode(&raw).into_owned();
        assert!(packed.len() < raw.len() / 4);
        let mut bad = packed.clone();
        bad[13..21].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(decode(bad, raw.len()).is_err());
        let mut bad = packed.clone();
        bad[21] ^= 1;
        assert!(decode(bad, raw.len()).is_err());
        assert!(decode(packed[..HEADER - 1].to_vec(), raw.len()).is_err());
        assert!(decode(packed[..packed.len() - 1].to_vec(), raw.len()).is_err());
    }
}
