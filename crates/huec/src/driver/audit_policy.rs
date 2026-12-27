//! A review baseline can reject the current audit. It cannot supply any fact
//! to verification, change proof caching or authorize an otherwise invalid call.
use hue::{Check, diag::Diagnostic};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

type Index<'a> = BTreeMap<&'a str, &'a Value>;

fn index<'a>(audit: &'a Value, field: &str) -> Result<Index<'a>, String> {
    let mut entries = BTreeMap::new();
    for row in audit[field]
        .as_array()
        .ok_or_else(|| format!("missing {field} array"))?
    {
        let id = row["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("missing audit ID")?;
        if entries.insert(id, row).is_some() {
            return Err(format!("duplicate audit ID {id}"));
        }
    }
    Ok(entries)
}

fn dependencies<'a>(function: &'a Value, sites: &Index<'_>) -> Result<BTreeSet<&'a str>, String> {
    let mut dependencies = BTreeSet::new();
    for field in ["transitive_sites", "transitive_unchecked_sites"] {
        let entries = function[field]
            .as_array()
            .ok_or_else(|| format!("missing {field}"))?;
        for site in entries {
            let id = site
                .as_str()
                .filter(|id| sites.contains_key(id))
                .ok_or_else(|| format!("unknown {field} dependency"))?;
            if (sites[id]["kind"] == "unchecked_bounds") != (field == "transitive_unchecked_sites")
                || !dependencies.insert(id)
            {
                return Err(format!("misclassified or repeated dependency {id}"));
            }
        }
    }
    Ok(dependencies)
}

fn comparable(site: &Value) -> Value {
    let mut copy = site.clone();
    // Paths can be absolute and machine-specific. Site IDs already encode
    // the qualified owner and source position. Call edges are checked below.
    if let Some(fields) = copy.as_object_mut() {
        for key in ["location", "trust_location", "depends_on"] {
            fields.remove(key);
        }
    }
    copy
}

fn compare(current: &Value, path: &Path) -> Result<Vec<Value>, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    let document: Value =
        serde_json::from_slice(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw))
            .map_err(|e| format!("invalid JSON ({e})"))?;
    let old = document.get("audit").unwrap_or(&document);
    if old["schema"] != current["schema"]
        || !matches!(
            old["status"].as_str(),
            Some("VERIFIED" | "CONDITIONAL" | "UNVERIFIED")
        )
        || old["target"] != current["target"]
        || old["summary"]["unsupported_categories"] != current["summary"]["unsupported_categories"]
        || old["summary"]["supported_unchecked_categories"]
            != current["summary"]["supported_unchecked_categories"]
    {
        return Err(
            "expected a successful audit with the same schema, target and verification categories"
                .into(),
        );
    }
    let sites = index(old, "sites")?;
    let functions = index(old, "functions")?;
    let summary = &old["summary"];
    let active_count = sites
        .values()
        .filter(|site| site["status"] == "conditional")
        .count();
    let inactive_count = sites
        .values()
        .filter(|site| site["status"] == "INACTIVE" && site["kind"] != "unchecked_bounds")
        .count();
    let conditional_count = functions
        .values()
        .filter(|f| f["status"] == "CONDITIONAL")
        .count();
    let unverified_count = functions
        .values()
        .filter(|f| f["status"] == "UNVERIFIED")
        .count();
    let unchecked_count = sites
        .values()
        .filter(|site| site["kind"] == "unchecked_bounds" && site["status"] == "UNVERIFIED")
        .count();
    let inactive_unchecked_count = sites
        .values()
        .filter(|site| site["kind"] == "unchecked_bounds" && site["status"] == "INACTIVE")
        .count();
    if summary["functions"].as_u64() != Some(functions.len() as u64)
        || summary["conditional_functions"].as_u64() != Some(conditional_count as u64)
        || summary["unverified_functions"].as_u64() != Some(unverified_count as u64)
        || summary["fully_proven_functions"].as_u64()
            != Some((functions.len() - conditional_count - unverified_count) as u64)
        || summary["conditional_sites"].as_u64() != Some(active_count as u64)
        || summary["inactive_trust_sites"].as_u64() != Some(inactive_count as u64)
        || summary["unchecked_sites"].as_u64() != Some(unchecked_count as u64)
        || summary["inactive_unchecked_sites"].as_u64() != Some(inactive_unchecked_count as u64)
        || old["status"]
            != if unchecked_count + unverified_count > 0 {
                "UNVERIFIED"
            } else if active_count + conditional_count > 0 {
                "CONDITIONAL"
            } else {
                "VERIFIED"
            }
        || active_count + inactive_count + unchecked_count + inactive_unchecked_count != sites.len()
        || summary["rejected_functions"] != 0
        || summary["unavailable_functions"] != 0
        || summary["missing_contracts"] != 0
    {
        return Err("inconsistent baseline inventory".into());
    }
    let mut allowed = BTreeMap::new();
    for (id, function) in functions {
        let deps = dependencies(function, &sites)?;
        if deps.iter().any(|site| {
            !matches!(
                sites[site]["status"].as_str(),
                Some("conditional" | "UNVERIFIED")
            )
        }) {
            return Err(format!("inconsistent proof status for {id}"));
        }
        let has_unchecked_dependency = deps
            .iter()
            .any(|site| sites[site]["kind"] == "unchecked_bounds");
        let consistent = match function["status"].as_str() {
            Some("VERIFIED") => deps.is_empty(),
            Some("CONDITIONAL") => !deps.is_empty() && !has_unchecked_dependency,
            Some("UNVERIFIED") => !deps.is_empty() && has_unchecked_dependency,
            _ => false,
        };
        if !consistent {
            return Err(format!("inconsistent proof status for {id}"));
        }
        allowed.insert(id, deps);
    }
    let active = index(current, "sites")?;
    let mut changes = Vec::new();
    for (&id, &site) in &active {
        let kind = match sites.get(id) {
            None => "new_site",
            Some(previous) if comparable(previous) != comparable(site) => "changed_site",
            Some(_) => continue,
        };
        changes.push(json!({"kind":kind, "id":id, "location":site["location"]}));
    }
    for (id, function) in index(current, "functions")? {
        let deps = dependencies(function, &active)?;
        let added: Vec<_> = deps
            .into_iter()
            .filter(|site| !allowed.get(id).is_some_and(|old| old.contains(site)))
            .collect();
        if !added.is_empty() {
            changes.push(json!({"kind":"new_dependencies", "id":id,
                "function":function["function"], "sites":added, "location":function["location"]}));
        }
    }
    Ok(changes)
}

pub(super) fn enforce(
    check: &Check,
    audit: &mut Value,
    locations: &super::audit::Locations,
    path: &Path,
) -> Option<Diagnostic> {
    audit["policy"]["baseline_file"] = json!(path);
    let (code, message) = match compare(audit, path) {
        Ok(changes) => {
            let first = changes
                .first()
                .map(|entry| format!("{} {}", entry["kind"], entry["id"]));
            audit["policy"]["changes"] = Value::Array(changes);
            let first = first?;
            (
                "HUE-V016",
                format!("verification audit exceeds the reviewed baseline at {first}"),
            )
        }
        Err(reason) => (
            "HUE-V017",
            format!(
                "cannot compare audit baseline '{}': {reason}",
                path.display()
            ),
        ),
    };
    audit["status"] = json!("REJECTED");
    audit["policy"]["denied"] = json!(true);
    audit["policy"]["diagnostic"] = json!(code);
    let first = &audit["policy"]["changes"][0];
    // Baseline input failures refer to the policy file, never to a made-up
    // location in a Hue source file.
    let span = first["id"]
        .as_str()
        .and_then(|id| locations.sites.get(id).copied())
        .or_else(|| {
            let name = first["function"].as_str()?;
            check
                .functions
                .iter()
                .find(|f| super::qualified_name(check, f.id) == name)
                .map(|f| f.signature.declaration)
        })
        .unwrap_or_default();
    let mut diagnostic = Diagnostic::error(code, message, span);
    diagnostic.help.push("Review audit.policy.changes and the current source. Use a reviewed baseline from a successful verify --audit --json on this target.".into());
    Some(diagnostic)
}
