use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{Expr, ExprKind},
};

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct CBuildConfig {
    pub includes: Vec<PathBuf>,
    pub library_paths: Vec<PathBuf>,
    pub defines: Vec<String>,
    #[serde(skip)]
    definition_origins: BTreeMap<String, Span>,
}

pub(super) const DIRECTIVES: &[&str] = &["c_include", "c_library_path", "c_define"];

pub(super) fn is_directive(name: &str) -> bool {
    DIRECTIVES.contains(&name)
}

impl CBuildConfig {
    pub(super) fn record(
        &mut self,
        directive: &str,
        argument: &Expr,
        entry: &Path,
    ) -> Result<(), Box<Diagnostic>> {
        let error = |message| Box::new(Diagnostic::error("HUE-R008", message, argument.span));
        let ExprKind::Text(value) = &argument.kind else {
            return Err(error(format!("'#{directive}' expects a string literal")));
        };
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err(error(format!(
                "'#{directive}' expects a nonempty string without control characters"
            )));
        }
        if directive == "c_define" {
            return self.define(value, argument.span);
        }
        let paths = match directive {
            "c_include" => &mut self.includes,
            "c_library_path" => &mut self.library_paths,
            _ => unreachable!("validated C configuration directive"),
        };
        let path = entry.parent().unwrap_or(Path::new(".")).join(value);
        let directory = path.canonicalize().map_err(|cause| {
            error(format!(
                "'#{directive}' cannot open directory {}: {cause}",
                path.display()
            ))
        })?;
        if !directory.is_dir() {
            return Err(error(format!(
                "'#{directive}' requires a directory: {}",
                path.display()
            )));
        }
        if !paths.contains(&directory) {
            paths.push(directory);
        }
        Ok(())
    }

    fn define(&mut self, definition: &str, span: Span) -> Result<(), Box<Diagnostic>> {
        let name = definition
            .split_once('=')
            .map_or(definition, |(name, _)| name);
        let mut bytes = name.bytes();
        if !bytes
            .next()
            .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
            || !bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
        {
            return Err(Box::new(Diagnostic::error(
                "HUE-R008",
                "'#c_define' expects a C identifier and an optional '=VALUE'",
                span,
            )));
        }
        if self.defines.iter().any(|previous| previous == definition) {
            return Ok(());
        }
        if let Some(&previous) = self.definition_origins.get(name) {
            let mut diagnostic = Diagnostic::error(
                "HUE-R007",
                format!("The project defines C macro '{name}' more than once"),
                span,
            );
            diagnostic.related.push(Related {
                span: previous,
                message: "First definition".into(),
            });
            diagnostic
                .help
                .push("Keep one '#c_define' value for this macro.".into());
            return Err(Box::new(diagnostic));
        }
        self.definition_origins.insert(name.into(), span);
        self.defines.push(definition.into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str, span: Span) -> Expr {
        Expr {
            kind: ExprKind::Text(value.into()),
            span,
        }
    }

    #[test]
    fn resolves_source_directories_in_order_and_deduplicates() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let entry = root.join("main.hue");
        let span = Span::default();
        let mut config = CBuildConfig::default();
        for path in ["docs", "crates", "./docs"] {
            config
                .record("c_include", &text(path, span), &entry)
                .unwrap();
        }
        assert_eq!(
            config.includes,
            [
                root.join("docs").canonicalize().unwrap(),
                root.join("crates").canonicalize().unwrap()
            ]
        );
        assert!(
            config
                .record("c_library_path", &text("Cargo.toml", span), &entry)
                .is_err()
        );
    }

    #[test]
    fn rejects_invalid_or_conflicting_macro_definitions() {
        let mut config = CBuildConfig::default();
        let span = Span::new(0, 1, 2);
        let duplicate = Span::new(0, 5, 6);
        let entry = Path::new("main.hue");
        let value = text("COUNT=2", span);
        config.record("c_define", &value, entry).unwrap();
        config.record("c_define", &value, entry).unwrap();
        let conflict = config
            .record("c_define", &text("COUNT=3", duplicate), entry)
            .unwrap_err();
        assert_eq!(conflict.span, duplicate);
        assert_eq!(conflict.related[0].span, span);
        assert_eq!(config.defines, ["COUNT=2"]);
        assert!(
            config
                .record("c_define", &text("BAD-NAME=1", span), entry)
                .is_err()
        );
    }
}
