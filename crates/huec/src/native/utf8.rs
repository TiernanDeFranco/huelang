//! Shared transition table for the native byte-slice validator.
//! State 0 is accepting, 1..=3 count continuation bytes, 4..=7 restrict
//! the first continuation to exclude overlong forms, surrogates and > U+10FFFF.
//! State 8 is a sink. No lookahead or terminator byte is needed.
use std::fmt::Write;

pub(super) fn table() -> Vec<u8> {
    (0..9)
        .flat_map(|state| {
            (0..=255u8).map(move |byte| match (state, byte) {
                (0, 0..=0x7f) => 0,
                (0, 0xc2..=0xdf) => 1,
                (0, 0xe0) => 4,
                (0, 0xed) => 5,
                (0, 0xe1..=0xef) => 2,
                (0, 0xf0) => 6,
                (0, 0xf4) => 7,
                (0, 0xf1..=0xf3) => 3,
                (1..=3, 0x80..=0xbf) => state - 1,
                (4, 0xa0..=0xbf) | (5, 0x80..=0x9f) => 1,
                (6, 0x90..=0xbf) | (7, 0x80..=0x8f) => 2,
                _ => 8,
            })
        })
        .collect()
}

pub(super) fn emit_c(out: &mut String) {
    out.push_str("static bool hue_valid_utf8(const uint8_t *data, uint64_t len) {\n    static const uint8_t transitions[] = {\n");
    for row in table().chunks(32) {
        for byte in row {
            write!(out, "{byte},").unwrap();
        }
        out.push('\n');
    }
    out.push_str("    };\n    uint8_t state = 0;\n    for (uint64_t i = 0; i < len; ++i) state = transitions[state * 256 + data[i]];\n    return state == 0;\n}\n");
}

#[test]
fn utf8_transition_boundaries_match_rust() {
    let dfa = table();
    let valid = |bytes: &[u8]| {
        bytes
            .iter()
            .fold(0u8, |s, &b| dfa[256 * s as usize + b as usize])
            == 0
    };
    for lead in 0..=255 {
        for first in 0..=255 {
            let bytes = [lead, first, 0x80, 0xbf];
            for n in 0..=4 {
                assert_eq!(
                    valid(&bytes[..n]),
                    std::str::from_utf8(&bytes[..n]).is_ok(),
                    "{:?}",
                    &bytes[..n]
                );
            }
        }
    }
}
