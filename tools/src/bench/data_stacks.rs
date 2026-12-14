#![allow(dead_code)]
pub const WIDTH: usize = 16;
pub const SALT: u32 = 2_654_435_769;
const SEED: u32 = 123_456_789;
const HEADER: &str = r#"fn checksum(positions: &[u32], indices: &[u32]) -> u32
    req: [positions.len() == 4, indices.len() == 4]
{
    positions[0].shr(1).bit_xor(positions[1].bit_and(536870911).shl(3))
        .bit_xor(positions[2].shr(5)).bit_xor(positions[3].bit_and(33554431).shl(7))
        .bit_xor(indices[0].bit_and(1073741823).shl(2)).bit_xor(indices[1].shr(3))
        .bit_xor(indices[2].shr(11)).bit_xor(indices[3].bit_and(268435455).shl(4))
}

"#;
pub fn workload(storage: &str, depth: usize) -> String {
    let arrays = [
        (
            "positions",
            [
                "seed",
                "seed.shr(3).bit_xor(2654435769)",
                "seed.bit_and(134217727).shl(5).bit_xor(seed.shr(7))",
                "seed.bit_xor(2779096485)",
            ],
        ),
        (
            "indices",
            [
                "seed.bit_xor(1664525)",
                "seed.shr(2)",
                "seed.bit_and(536870911).shl(3).bit_xor(1013904223)",
                "seed.shr(4).bit_xor(65599)",
            ],
        ),
    ];
    let (declaration, call) = if storage == "heap" {
        ("@fn", "@")
    } else {
        ("fn", "")
    };
    let mut result = HEADER.to_owned();
    result.push_str(&format!(
        "{declaration} step(seed: u32) -> Option<u32> {{\n"
    ));
    for (name, items) in arrays {
        let line = match storage {
            "fixed" => format!("    let {name}: [u32; 4] = [{}];\n", items.join(", ")),
            "data" => format!("    let mut {name}: [u32] = data_stack(4);\n"),
            _ => format!("    let mut {name}: @[u32] = @[];\n"),
        };
        result.push_str(&line);
    }
    if storage != "fixed" {
        for index in 0..4 {
            for (name, items) in arrays {
                let item = items[index];
                let text = if storage == "heap" {
                    format!("    if !{name}.try_push@({item}) {{ return None; }}\n")
                } else {
                    format!("    {name}.push({item});\n")
                };
                result.push_str(&text);
            }
        }
    }
    result.push_str(if storage == "data" {
        "    checksum(positions[0..positions.len()], indices[0..indices.len()])\n}\n\n"
    } else {
        "    checksum(&positions, &indices)\n}\n\n"
    });
    let mut previous = "step".to_string();
    for group in 0..depth {
        let name = format!("batch_{group}");
        result.push_str(&format!("{declaration} {name}(seed: u32) -> Option<u32> {{\n    let mut value = seed;\n    let mut i: usize = 0;\n    while i < {WIDTH} {{\n        let next = {previous}{call}(value);\n        if next == None {{ return None; }}\n        value = next.inner();\n        i += 1;\n    }}\n    value\n}}\n\n"));
        previous = name;
    }
    result.push_str(&format!("{declaration} main() -> i32 {{\n    let checked = {previous}{call}({SEED});\n    if checked == None {{ return 251; }}\n    i32(checked.inner() % 251)\n}}\n"));
    result
}
pub fn checksum(rounds: usize, salt: u32) -> i32 {
    let mut value = SEED;
    for _ in 0..rounds {
        let p = [
            value,
            (value >> 3) ^ salt,
            (value << 5) ^ (value >> 7),
            value ^ 2779096485,
        ];
        let i = [
            value ^ 1664525,
            value >> 2,
            (value << 3) ^ 1013904223,
            (value >> 4) ^ 65599,
        ];
        value = (p[0] >> 1)
            ^ (p[1] << 3)
            ^ (p[2] >> 5)
            ^ (p[3] << 7)
            ^ (i[0] << 2)
            ^ (i[1] >> 3)
            ^ (i[2] >> 11)
            ^ (i[3] << 4);
    }
    (value % 251) as i32
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reference_exit_statuses() {
        assert_eq!(
            [1, 16, 256, 1048576].map(|rounds| checksum(rounds, SALT)),
            [54, 105, 213, 194]
        );
        assert_eq!(checksum(16, SALT + 1), 211);
    }
}
