# Hue source documentation

`hue doc` checks a project, then generates its public API reference from the checked source.

```powershell
cargo run -- doc std/src/lib.hue
cargo run -- doc std/src/lib.hue --json
cargo run -- doc std/src/lib.hue --test
cargo run -- doc std/src/lib.hue --test > std-api.md
```

The default output is Markdown. JSON includes source locations, declarations, allocation effects, explicit and inferred contracts, audited foreign effects, resource bounds, and available verification status. Diagnostic and test summaries go to stderr when writing Markdown. This phase covers exported source functions, records and fields, unit and payload enums (including generic enums such as `Result<T, E>` and `Poll<T>`), traits and methods, and module paths. Reexport tables, generated declaration pages, cross-reference resolution, and HTML rendering are future work.

Public predicates, specification functions and named proofs also have documentation entries. Named proofs expose their `req` and `ens` with the proof's verification status. Predicates and specification values are type-checked definitions whose definedness is checked when they are used. Proof declarations have no runtime allocation field value.

## Writing docs

Put `//! ` comments at the start of an external module file. Use an adjacent block of `/// ` lines above a public declaration or field. Put a function's docs above its contract directives. Use a bare `///` for a blank line within the documentation.

~~~~text
/// Reads an initialized element at a checked index.
///
/// ```hue,check
/// use std::array::get_i32;
///
/// fn example() {
///     let values = [3, 5, 8];
///     let answer = get_i32(&values, 1);
///     #[assert(answer == 5)];
/// }
/// ```
pub fn read(items: &[i32], i: usize) -> i32
    req: [i < items.len()]
{
    items[i]
}
~~~~

The example fence opts in to checking with `--test`. Put a complete standalone Hue source file in each fence. The checker isolates it from other examples and loads std normally. An unmarked `hue` fence illustrates usage without running a check. Documentation prose supplies no proof facts.

The example check runs the frontend only. Proof obligations such as `#[assert(condition)];` must pass, and the documentation command returns a failure exit code if an example fails. If `--assume-allocation-success` is requested and used, the example is labeled conditional. Example reports include the original documentation location and diagnostics relative to the example body.

Use a `hue,check,assume-allocation-success` fence to opt one hosted example into the explicit heap premise. Its result is `CONDITIONAL` if it reaches allocation. Other examples continue to use the command's verification settings.

## Examples that must fail

Use `hue,fail,<code>,<status>,<line>` to test a rejected proof. Count lines from the first line inside the fence. For an analysis limit, add `UNSUPPORTED_ANALYSIS` or `PROOF_BUDGET` as the final field.

~~~~text
/// ```hue,fail,HUE-M001,UNPROVEN,2
/// fn unchecked(items: &[i32], i: usize) -> i32 {
///     items[i]
/// }
/// ```
~~~~

`--test` requires exactly one diagnostic with that code, status, line and analysis limit in the example source. Unexpected acceptance and extra errors fail the documentation check. The expected rejection appears as `EXPECTED_FAILURE` with the actual diagnostic in JSON. Pair the rejected example with a `hue,check` example that demonstrates the repair. [Checked array examples](../std/src/array.hue)
