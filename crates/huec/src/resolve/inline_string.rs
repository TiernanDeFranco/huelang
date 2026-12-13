use crate::ir::Record;

use super::{Project, Target};

pub(super) const CAPACITIES: std::ops::RangeInclusive<usize> = 1..=4096;
const RECORD_PREFIX: &str = "HueInlineString_";

#[derive(Debug)]
pub(super) struct Instance {
    pub record: usize,
    pub from_bytes: usize,
    pub from: usize,
}

pub(super) fn record_name(capacity: usize) -> String {
    format!("{RECORD_PREFIX}{capacity}")
}

impl Record {
    // Keep the generated identifier for binding and native code, but present
    // the type users can write in diagnostics and reflected signatures.
    pub(crate) fn display_name(&self) -> std::borrow::Cow<'_, str> {
        if let Some(name) = self.name.strip_prefix("std::string::inline::")
            && let Some(capacity) = name
                .strip_prefix(RECORD_PREFIX)
                .and_then(|n| n.parse::<usize>().ok())
            && CAPACITIES.contains(&capacity)
        {
            return format!("std::string::inline::InlineString<{capacity}>").into();
        }
        self.name.as_str().into()
    }
}

impl Project {
    pub(crate) fn inline_string_capacity(&self, record: &Record) -> Option<usize> {
        let (module_name, name) = record.name.rsplit_once("::")?;
        let capacity = name.strip_prefix(RECORD_PREFIX)?.parse().ok()?;
        let instance = self.inline_strings.get(&capacity)?;
        let entry = &self.records[instance.record];
        (entry.module == record.module && self.qualified_module(entry.module) == module_name)
            .then_some(capacity)
    }

    pub(super) fn lookup_inline_string_member(
        &self,
        owner: usize,
        capacity: usize,
        method: Option<&str>,
    ) -> Result<Target, String> {
        if !CAPACITIES.contains(&capacity) {
            return Err("InlineString requires a byte capacity from 1 to 4096".into());
        }
        let instance = self
            .inline_strings
            .get(&capacity)
            .filter(|instance| self.records[instance.record].module == owner)
            .ok_or_else(|| format!("InlineString<{capacity}> could not be specialized"))?;
        match method {
            None => Ok(Target::Record(instance.record)),
            Some("from_bytes") => Ok(Target::Function(instance.from_bytes)),
            Some("from") => Ok(Target::Function(instance.from)),
            Some(method) => Err(format!(
                "InlineString<{capacity}> has no constructor '{method}'"
            )),
        }
    }
}
