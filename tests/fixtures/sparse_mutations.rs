// Same deliberate fault for the proof client and the independent native model.
pub const COMPONENT_COPY: &str = "index >= (*self).components.len ||\n                  CopiedFrom((*self).components.data[index], old((*self).components.data[(*self).components.len - 1]))";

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
