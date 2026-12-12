use hue::{Check, Session, Settings};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const MODEL: &str = r"
export trait Stackable {
    export spec fn count(&self) -> u32;
    export spec fn capacity(&self) -> u32;
    export contract Valid(&self) { self.count() <= self.capacity() }
    export fn inspect(&self) -> u32
        req: [Valid(self)]
        ens: [result <= self.capacity()]
       ;
}
";

const APP: &str = r"
use model::Stackable;
struct Item { quantity: u32 }
impl Stackable for Item {
    spec fn count(&self) -> u32 = (*self).quantity;
    spec fn capacity(&self) -> u32 = 100099;
    fn inspect(&self) -> u32 { (*self).quantity }
}
fn main() -> i32 {
    let item = Item { quantity: 99 };
    Stackable::inspect(&item);
    0
}
";

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("hue-trait-model-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let project = Self(root);
        project.write("main.hue", APP);
        project.write("model.hue", MODEL);
        project
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }

    fn check(&self, session: &mut Session) -> Check {
        session.check(&self.0, Settings::default())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        for name in ["main.hue", "model.hue", "proofs.json"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn trait_models_check_concrete_inherited_contracts_and_erase() {
    let project = Project::new();
    let result = project.check(&mut Session::one_shot());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert_eq!(result.functions.len(), 2);
    let inspect = result
        .functions
        .iter()
        .find(|function| function.signature.name.ends_with("::inspect"))
        .unwrap();
    assert_eq!(inspect.signature.requires.len(), 1);
    assert_eq!(inspect.signature.ensures.len(), 1);
    assert_eq!(result.reports[inspect.id].read_footprint.reads.len(), 1);
    let generated = hue::native::emit(&result).unwrap();
    assert!(generated.units.iter().all(|unit| !unit.contains("100099")));
}

#[test]
fn trait_models_recheck_inherited_requirements_after_provider_edit() {
    let project = Project::new();
    let mut session = Session::default();
    let first = project.check(&mut session);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(project.check(&mut session).cache.hits, 2);
    project.write("main.hue", &APP.replace("u32 = 100099;", "u32 = 98;"));
    let edited = project.check(&mut session);
    let clean = project.check(&mut Session::one_shot());
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(
        edited.diagnostics[0].code, "HUE-M009",
        "{:#?}",
        edited.diagnostics
    );
}

#[test]
fn trait_models_fail_closed_for_invalid_uses() {
    let project = Project::new();
    for (source, code) in [
        (
            APP.replace(
                "fn inspect(&self) -> u32 { (*self).quantity }",
                "fn inspect(&self) -> u32 { 100100 }",
            ),
            "HUE-M009",
        ),
        (
            APP.replace(
                "spec fn capacity(&self) -> u32 = 100099;",
                "fn capacity(&self) -> u32 { 99 }",
            ),
            "HUE-R009",
        ),
        (
            APP.replace("Stackable::inspect(&item);", "Stackable::capacity(&item);"),
            "HUE-T002",
        ),
        (
            format!("{APP}\nfn generic<T: Stackable>(x: &T) -> u32 {{ x.inspect() }}"),
            "HUE-R010",
        ),
        (
            APP.replace(
                "u32 = 100099;",
                "u32 = 100099;\n    contract Valid(&self) { true }",
            ),
            "HUE-R009",
        ),
        (
            APP.replace("u32 = 100099;", "u32 = self.capacity();"),
            "HUE-T020",
        ),
    ] {
        project.write("main.hue", &source);
        let checked = project.check(&mut Session::one_shot());
        assert!(
            checked.diagnostics.iter().any(|diag| diag.code == code),
            "{code}\n{:#?}",
            checked.diagnostics
        );
    }
}

#[test]
fn abstract_predicates_allow_implementation_specific_rules() {
    let project = Project::new();
    project.write(
        "model.hue",
        &MODEL.replace("{ self.count() <= self.capacity() }", "{}"),
    );
    for predicate in ["self.count() == 99", "self.count() <= self.capacity()"] {
        project.write(
            "main.hue",
            &APP.replace(
                "spec fn capacity(&self) -> u32 = 100099;",
                &format!("spec fn capacity(&self) -> u32 = 100099;\n    contract Valid(&self) {{ {predicate} }}"),
            ),
        );
        let checked = project.check(&mut Session::one_shot());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    }
    project.write(
        "main.hue",
        &APP.replace(
            "spec fn capacity(&self) -> u32 = 100099;",
            "spec fn capacity(&self) -> u32 = 100099;\n    spec fn Valid(&self) -> bool = true;",
        ),
    );
    assert!(
        project
            .check(&mut Session::one_shot())
            .diagnostics
            .iter()
            .any(|diag| diag.code == "HUE-R009")
    );
}

#[test]
fn model_names_respect_bound_values_and_generic_ranges_are_not_concretized() {
    let project = Project::new();
    project.write(
        "model.hue",
        &MODEL.replace(
            "self.count() <= self.capacity()",
            "for count in 0..1 { count(self) < self.capacity() }",
        ),
    );
    let checked = project.check(&mut Session::one_shot());
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diag| diag.code == "HUE-R009"),
        "{:#?}",
        checked.diagnostics
    );

    // `len` also names an ordinary built-in. The model must stay behind the
    // concrete implementation boundary even with that spelling.
    project.write("model.hue", &MODEL.replace("capacity", "len"));
    project.write(
        "main.hue",
        &format!(
            "{}\nfn generic<T: Stackable>(x: &T) -> u32 {{ x.inspect() }}",
            APP.replace("capacity", "len")
        ),
    );
    let checked = project.check(&mut Session::one_shot());
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diag| diag.code == "HUE-R010"),
        "{:#?}",
        checked.diagnostics
    );
}
