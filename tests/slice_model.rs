use hue::{Session, Settings};
use std::{fmt::Write, fs};

#[test]
fn small_slice_aliases_and_ranges_match_concrete_storage() {
    const INITIAL: [i32; 3] = [11, 22, 33];
    let width = INITIAL.len();
    let mut source = String::new();
    let mut cases = 0;

    let mut selections = Vec::new();
    for start in 0..width {
        for end in start + 1..=width {
            selections.extend((0..end - start).map(|index| (start, end, index)));
        }
    }
    for &(left_start, left_end, left_index) in &selections {
        for &(right_start, right_end, right_index) in &selections {
            let mut cells = INITIAL;
            cells[left_start..left_end][left_index] = 81;
            cells[right_start..right_end][right_index] = 92;

            let nested_end = left_index + 1;
            writeln!(
                source,
                "fn alias_{cases}() {{
                    let data = [11, 22, 33];
                    let left = data[{left_start}..{left_end}];
                    let right = data[{right_start}..{right_end}];
                    let nested = left[{left_index}..{nested_end}];
                    nested[0] = 81;
                    right[{right_index}] = 92;"
            )
            .unwrap();
            let overlaps =
                (left_start..left_end).any(|index| (right_start..right_end).contains(&index));
            let negate = if overlaps { "!" } else { "" };
            writeln!(
                source,
                "#[assert({negate}Disjoint(left, left.len(), right, right.len()))];"
            )
            .unwrap();
            for (index, result) in cells.iter().enumerate() {
                writeln!(source, "#[assert(data[{index}] == {result})];").unwrap();
            }
            for (view, range) in [
                ("left", left_start..left_end),
                ("right", right_start..right_end),
            ] {
                for (index, result) in cells[range].iter().enumerate() {
                    writeln!(source, "#[assert({view}[{index}] == {result})];").unwrap();
                }
            }
            writeln!(source, "}}").unwrap();
            cases += 1;
        }
    }

    let mut invalid = Vec::new();
    for start in 0..=width + 1 {
        for end in 0..=width + 1 {
            writeln!(
                source,
                "fn bounds_{start}_{end}() {{ let data = [11, 22, 33];"
            )
            .unwrap();
            write!(source, "let view = ").unwrap();
            let access_start = source.len();
            writeln!(source, "data[{start}..{end}];").unwrap();
            if let Some(slice) = INITIAL.get(start..end) {
                writeln!(source, "#[assert(view.len() == {})];", slice.len()).unwrap();
            } else {
                invalid.push(access_start);
            }
            writeln!(source, "}}").unwrap();
        }
    }

    let path = std::env::temp_dir().join(format!("hue-slice-model-{}.hue", std::process::id()));
    fs::write(&path, source).unwrap();
    let checked = Session::default().check(&path, Settings::default());
    fs::remove_file(&path).unwrap();
    assert_eq!(checked.reports.len(), cases + (width + 2).pow(2));
    let mut found = Vec::new();
    for diagnostic in &checked.diagnostics {
        assert_eq!(diagnostic.code, "HUE-M001", "{diagnostic:#?}");
        assert_eq!(diagnostic.status.as_deref(), Some("VIOLATION"));
        found.push(diagnostic.span.start);
    }
    assert_eq!(found, invalid, "{:#?}", checked.diagnostics);
}
