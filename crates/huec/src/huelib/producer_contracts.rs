//! Project only verified native entry points into the portable contract grammar.
//! Predicates come from typed signatures, not text recovered from a header or
//! copied from source. The C header independently fixes export names and types.
use super::contracts::{Cmp, Predicate, Table, Term};
use crate::{
    Check, VerificationStatus,
    ir::{Effects, Expr, ExprKind as E, Signature, Type},
    syntax::{BinOp, FfiAbi},
};
use std::collections::BTreeMap;

fn scalar(ty: &Type) -> Option<String> {
    match ty {
        Type::Unit => Some("void".into()),
        Type::Int(int) if matches!(int.bits, 8 | 16 | 32 | 64) => Some(ty.to_string()),
        Type::CFloat(bits @ (32 | 64)) => Some(format!("f{bits}")),
        _ => None,
    }
}

fn term(expr: &Expr, arity: usize) -> Option<Term> {
    if !matches!(expr.ty, Type::Int(_)) {
        return None;
    }
    let argument = |i: usize| {
        if i < arity {
            u16::try_from(i).ok()
        } else {
            None
        }
    };
    match &expr.kind {
        E::Local(usize::MAX) => Some(Term::Result),
        E::Local(i) => Some(Term::Arg(argument(*i)?)),
        E::Int(n) => Some(Term::Int(i64::try_from(*n).ok()?)),
        E::Neg(n) => {
            let E::Int(n) = n.kind else { return None };
            Some(Term::Int(i64::try_from(-i128::try_from(n).ok()?).ok()?))
        }
        E::Binary(op @ (BinOp::Add | BinOp::Sub), a, b) => {
            let (E::Local(i), E::Int(n)) = (&a.kind, &b.kind) else {
                return None;
            };
            let i = argument(*i)?;
            let offset = i64::try_from(*n).ok()?;
            Some(match op {
                BinOp::Add => Term::Add(i, offset),
                _ => Term::Sub(i, offset),
            })
        }
        _ => None,
    }
}

fn predicate(expr: &Expr, arity: usize) -> Option<Predicate> {
    let E::Binary(op, a, b) = &expr.kind else {
        return None;
    };
    let op = match op {
        BinOp::Lt => Cmp::Lt,
        BinOp::Le => Cmp::Le,
        BinOp::Eq => Cmp::Eq,
        BinOp::Ne => Cmp::Ne,
        BinOp::Ge => Cmp::Ge,
        BinOp::Gt => Cmp::Gt,
        _ => return None,
    };
    Some(Predicate {
        lhs: term(a, arity)?,
        op,
        rhs: term(b, arity)?,
    })
}

fn eligible(sig: &Signature) -> bool {
    sig.ffi.as_ref().is_some_and(|ffi| {
        ffi.export && !ffi.trusted_caller && ffi.abi == FfiAbi::C && ffi.library.is_none()
    }) && sig.foreign.is_none()
        && !sig.inferred_requirement
        && sig.type_params == 0
        && scalar(&sig.ret).is_some()
        && sig
            .params
            .iter()
            .all(|p| !p.mutable && scalar(&p.ty).is_some())
}

// This check never bypasses body verification. A library build can accept
// scalar caller obligations only if each can be published, in order.
pub(crate) fn allows_preconditions(sig: &Signature) -> bool {
    eligible(sig)
        && sig.requires.iter().all(|p| {
            let Some(p) = predicate(p, sig.params.len()) else {
                return false;
            };
            [p.lhs, p.rhs]
                .iter()
                .all(|t| matches!(t, Term::Arg(_) | Term::Int(_)))
        })
}

/// None means no native contract was declared: keep the existing raw native
/// artifact (including legacy non-scalar C interfaces) byte compatible.
pub fn export_table(check: &Check, header: &str) -> Result<Option<Table>, String> {
    if !check.diagnostics.is_empty() {
        return Err("native library contracts require a successful source check".into());
    }
    let mut exports = BTreeMap::new();
    for f in &check.functions {
        if let Some(ffi) = &f.signature.ffi
            && ffi.export
            && check
                .project
                .is_entry_package(check.project.functions[f.id].module)
        {
            if check.project.projected_contract_exports.contains(&f.id) {
                return Err(format!(
                    "cannot represent logical CRepr contracts for '{}'",
                    ffi.symbol
                ));
            }
            if exports.insert(ffi.symbol.as_str(), f).is_some() {
                return Err(format!("duplicate native symbol '{}'", ffi.symbol));
            }
        }
    }
    if exports.is_empty() {
        return Err("a native library must define at least one ffi export fn".into());
    }
    if exports
        .values()
        .all(|f| f.signature.requires.is_empty() && f.signature.ensures.is_empty())
    {
        return Ok(None);
    }
    let mut table = Table::from_header(header)?;
    if exports.len() != table.functions.len() {
        return Err("native export count differs from the generated C header".into());
    }
    for item in &mut table.functions {
        let symbol = item.symbol.as_str();
        let f = exports
            .get(symbol)
            .ok_or_else(|| format!("unverified native symbol '{symbol}'"))?;
        let sig = &f.signature;
        if !eligible(sig)
            || scalar(&sig.ret).as_deref() != Some(item.result.as_str())
            || sig.params.len() != item.params.len()
            || sig
                .params
                .iter()
                .zip(&item.params)
                .any(|(p, q)| p.name != q.name || scalar(&p.ty).as_deref() != Some(q.ty.as_str()))
        {
            return Err(format!(
                "'{symbol}' requires a matching scalar C ABI signature for library contracts"
            ));
        }
        let summary = &check.summaries[f.id];
        let report = &check.reports[f.id];
        if summary.status != VerificationStatus::Verified
            || summary.assumes_foreign_contracts
            || summary.assumes_allocation_success
            || summary.effects != Effects::default()
            || report.unknown_static_effects()
            || report.static_writes().next().is_some()
            || report.static_reads().next().is_some()
            || report.read_footprint.unknown
            || !report.read_footprint.reads.is_empty()
            || report.write_footprint.unknown
            || !report.write_footprint.writes.is_empty()
        {
            return Err(format!(
                "'{symbol}' requires a verified empty effect set for library contracts"
            ));
        }
        let clauses = |label: &str, src: &[Expr]| {
            src.iter().enumerate().map(|(index, expr)| {
                predicate(expr, sig.params.len()).ok_or_else(|| format!(
                    "unsupported {label} clause {} on '{symbol}': expected an integer comparison in the native contract subset", index + 1))
            }).collect::<Result<Vec<_>, _>>()
        };
        item.req = clauses("req", &sig.requires)?;
        item.ens = clauses("ens", &sig.ensures)?;
    }
    Ok(Some(table))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Session, Settings, native,
        resolve::{PackageGraph, PackageKind, SourcePackage, TargetKind},
    };
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    fn check(text: &str) -> (Check, Check) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-contract-producer-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let source = root.join("lib.hue");
        fs::write(&source, text).unwrap();
        let graph = PackageGraph {
            name: "library".into(),
            root: SourcePackage {
                entry: source.clone(),
                source_root: root.clone(),
                kind: PackageKind::Lib,
                dependencies: Default::default(),
            },
            dependencies: Default::default(),
            target: Some(TargetKind::Hosted),
            firmware: None,
            ape: false,
            forbid_heap: false,
            native_interfaces: Default::default(),
            package_dirs: [root.clone()].into(),
        };
        // Reuse the same graph, typed bodies and verified reports. Native entry
        // policy must still switch back to ordinary exports on the second check.
        let mut session = Session::default();
        let library = session.check_native_library_source(&graph, None);
        let ordinary = session.check_package(&graph, Settings::default());
        fs::remove_file(source).unwrap();
        fs::remove_dir(root).unwrap();
        (library, ordinary)
    }

    #[test]
    fn source_contract_uses_only_ffi_exported_names_and_checks_the_body() {
        let (checked, ordinary) = check(
            r#"
            export fn other(n: i32) -> i32 { n }
            ffi export fn inc(a: i32) -> i32
                symbol: "b"
                req: [a < 10]
                ens: [result == a + 1]
            { a + 1 }
        "#,
        );
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(ordinary.cache.hits > 0);
        assert!(ordinary.diagnostics.iter().any(|d| d.code == "HUE-F020"));
        let h = native::c_library_header(&checked).unwrap();
        assert!(!h.contains("other("));
        assert!(!h.contains("inc("));
        let table = export_table(&checked, &h).unwrap().unwrap();
        let [b] = table.functions.as_slice() else {
            panic!("wrong native symbols")
        };
        assert_eq!(b.symbol, "b");
        assert_eq!(
            b.req,
            [Predicate {
                lhs: Term::Arg(0),
                op: Cmp::Lt,
                rhs: Term::Int(10)
            }]
        );
        assert_eq!(
            b.ens,
            [Predicate {
                lhs: Term::Result,
                op: Cmp::Eq,
                rhs: Term::Add(0, 1)
            }]
        );
        table.validate(&h).unwrap();
        assert!(h.contains("int32_t b(int32_t a);"));
        assert!(h.contains("b req: [a < 10] ens: [result == (a + 1)]"));
        assert!(export_table(&checked, &h.replace("int32_t a", "uint32_t a")).is_err());
        let (broken, _) =
            check("ffi export fn b(a:i32) -> i32 req:[a < 10] ens:[result == a + 1] { a }");
        assert!(
            broken.diagnostics.iter().any(|d| d.code == "HUE-M009"),
            "{:?}",
            broken.diagnostics
        );
        assert!(export_table(&broken, &h).is_err());
    }

    #[test]
    fn plain_exports_are_not_a_native_interface_and_legacy_headers_need_no_sidecar() {
        let (plain, _) = check("export fn b(a:i32) -> i32 req:[a < 10] { a }");
        assert!(plain.diagnostics.is_empty(), "{:?}", plain.diagnostics);
        let diagnostic = native::c_library_header(&plain).unwrap_err();
        assert!(diagnostic.reason.join(" ").contains("ffi export fn"));
        let (legacy, _) = check("ffi export fn b(a:i32) -> i32 { a }");
        let h = native::c_library_header(&legacy).unwrap();
        assert!(export_table(&legacy, &h).unwrap().is_none());
    }

    #[test]
    fn unsupported_clauses_are_never_dropped_or_exported_as_empty() {
        let (req, _) = check("ffi export fn sample(a:i32) -> i32 req: [a > 0 && a < 10] { a }");
        assert!(
            req.diagnostics.iter().any(|d| d.code == "HUE-F020"),
            "{:?}",
            req.diagnostics
        );
        let (ens, _) =
            check("ffi export fn sample(a:i32) -> i32 ens: [result == a && result == a] { a }");
        let diagnostic = native::c_library_header(&ens).unwrap_err();
        assert!(diagnostic.reason.join(" ").contains("unsupported ens"));
    }

    #[test]
    fn projected_exports_cannot_erase_logical_ensures() {
        let (library, ordinary) =
            check("ffi export fn maybe(n:i32) -> Option<i32> ens: [n == n] { Option::Some(n) }");
        assert!(
            ordinary.diagnostics.is_empty(),
            "{:?}",
            ordinary.diagnostics
        );
        assert!(
            library
                .diagnostics
                .iter()
                .any(|d| d.code == "HUE-F020" && d.reason.join(" ").contains("CRepr")),
            "{:?}",
            library.diagnostics
        );
        assert!(native::c_library_header(&ordinary).is_err());
        let (uncontracted, _) =
            check("ffi export fn maybe(n:i32) -> Option<i32> { Option::Some(n) }");
        let (header, table) = native::c_library_interface(&uncontracted).unwrap();
        assert!(header.contains("uint8_t tag; int32_t item;"));
        assert!(table.is_none());
    }
}
