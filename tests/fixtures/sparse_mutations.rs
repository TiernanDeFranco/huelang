// Same deliberate fault for the proof client and the independent native model.
pub const COMPONENT_COPY: &str = "index >= (*self).components.len ||\n                  CopiedFrom((*self).components.data[index], old((*self).components.data[(*self).components.len - 1]))";

// Keep body coordinates fixed while changing just the generation used
// for lookup. The keyed model starts with a live generation of ten.
pub fn lookup_generation(ops: &str, generation: &str) -> String {
    let ops = ops.replace("\r\n", "\n");
    let (before, method) = ops.split_once("pub fn remove(").unwrap();
    let body = method
        .replacen("let row = lookup(", &format!(
            "let candidate = Key {{ slot: key.slot, generation: {generation:width$} }};\n        let row = lookup(",
            width="key.generation".len()), 1)
        .replacen("            key\n", "            candidate\n", 1)
        .replacen("data[index] == key", "data[index] == candidate", 1);
    format!("{before}pub fn remove({body}")
}

pub fn wrong_tail_component(ops: &str) -> String {
    let ops = ops.replace("\r\n", "\n");
    let weakened = ops.replace(COMPONENT_COPY, "true");
    assert_ne!(ops, weakened);
    let damaged = weakened.replace(
        "(*self).sparse.data[removed_key.slot] = 4;",
        "(*self).sparse.data[removed_key.slot] = 4;
        if index < last { (*self).components.data[index] = removed; };",
    );
    assert_ne!(damaged, weakened);
    damaged
}

pub fn overwrite_full(ops: &str) -> String {
    let fault = ops.replace(
        "if (*self).entities.len >= 4 { return false; }",
        "if (*self).entities.len >= 4 { (*self).components.data[0] = value; return false; }",
    );
    assert_ne!(ops, fault);
    fault
}

pub fn occupied_guard(ops: &str, comparison: &str) -> String {
    let original = "(*self).sparse.data[key.slot] < (*self).entities.len";
    assert_eq!(ops.matches(original).count(), 1);
    ops.replace(
        original,
        &format!("(*self).sparse.data[key.slot] {comparison:2} (*self).entities.len"),
    )
}
