use std::collections::BTreeSet;

#[test]
fn keyword_reference_covers_the_lexer_parser_and_module_paths() {
    let actual: BTreeSet<_> = hue::syntax::RESERVED_WORDS
        .iter()
        .chain(hue::syntax::CONTEXTUAL_WORDS)
        .chain(hue::resolve::PATH_ROOTS)
        .chain(hue::resolve::RESERVED_DIRECTIVES)
        .chain(hue::resolve::C_DIRECTIVES)
        .copied()
        .collect();

    let (keywords, proof_functions) = include_str!("../docs/KEYWORDS.md")
        .split_once("## Proof functions and foreign effects")
        .expect("named proof and foreign effect function table");
    let documented_words = |section: &'static str| -> BTreeSet<&'static str> {
        section
            .lines()
            .filter_map(|line| line.strip_prefix("| `"))
            .filter_map(|row| row.split_once("` |").map(|(word, _)| word))
            .collect()
    };
    let documented = documented_words(keywords);
    let missing: Vec<_> = actual.difference(&documented).collect();
    let stale: Vec<_> = documented.difference(&actual).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "Update docs/KEYWORDS.md. Missing: {missing:?}. Stale: {stale:?}."
    );

    let grammar: serde_json::Value =
        serde_json::from_str(include_str!("../editors/hue/syntaxes/hue.tmLanguage.json")).unwrap();
    let highlighted: BTreeSet<_> = ["keywords", "literals", "directives"]
        .iter()
        .flat_map(|group| {
            grammar["repository"][*group]["patterns"]
                .as_array()
                .unwrap()
        })
        .filter_map(|rule| rule["match"].as_str())
        .filter_map(|pattern| pattern.split_once(r"\b(?:"))
        .filter_map(|(_, words)| words.split_once(r")\b"))
        .flat_map(|(words, _)| words.split('|'))
        .collect();
    let missing: Vec<_> = documented.difference(&highlighted).collect();
    let stale: Vec<_> = highlighted.difference(&documented).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "Run npm run sync in editors/hue. Missing: {missing:?}. Stale: {stale:?}."
    );

    let pattern = grammar["repository"]["names"]["patterns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["name"] == "support.function.proof.hue")
        .unwrap()["match"]
        .as_str()
        .unwrap();
    let (functions, _) = pattern
        .strip_prefix(r"\b(?:")
        .unwrap()
        .split_once(r")\b")
        .unwrap();
    assert_eq!(
        documented_words(proof_functions),
        functions.split('|').collect()
    );
}
