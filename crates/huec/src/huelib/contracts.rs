//! Declarative contract subset shared by the library producer and consumer.
//!
//! No syntax trees, executable expressions or untrusted textual proof programs
//! cross the native boundary. The header fixes all names and scalar widths.
//! Parameter references are zero-based positions; no expression can call code.
use serde::{Deserialize, Serialize};

pub const MARKER: &str = "/* Hue contracts required: v1 */\n";
const MAX_CLAUSES: usize = 256;
const MAX_TABLE_CLAUSES: usize = 16_384;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub functions: Vec<Function>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub symbol: String,
    pub params: Vec<Param>,
    pub result: String,
    pub req: Vec<Predicate>,
    pub ens: Vec<Predicate>,
    pub effects: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Param {
    pub name: String,
    pub ty: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Predicate {
    pub lhs: Term,
    pub op: Cmp,
    pub rhs: Term,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cmp {
    Lt,
    Le,
    Eq,
    Ne,
    Ge,
    Gt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Term {
    Arg(u16),
    Result,
    Int(i64),
    Add(u16, i64),
    Sub(u16, i64),
}

/// Called after the scalar header preamble. Never interpret comment text:
/// the contract table must reproduce it exactly during validation.
pub(super) fn skip_annotations(body: &str) -> &str {
    let Some(mut rest) = body.strip_prefix(MARKER) else {
        return body;
    };
    while let Some(row) = rest.strip_prefix("/* Hue contract: ") {
        let Some((_, next)) = row.split_once('\n') else {
            return rest;
        };
        rest = next;
    }
    rest
}

impl Table {
    pub fn from_header(header: &str) -> Result<Self, String> {
        Ok(Self {
            functions: super::bindings::parse_header(header)?,
        })
    }

    /// Header equality and a closed grammar prevent contract/signature drift.
    /// They do not establish that the library honors these claims.
    pub fn validate(&self, header: &str) -> Result<(), String> {
        let normalized = header.replace("\r\n", "\n");
        let (prefix, rest) = normalized
            .split_once("\n\n")
            .ok_or("missing generated native header preamble")?;
        if !rest.starts_with(MARKER) {
            return Err("missing required contract marker in C header".into());
        }
        let unmarked = format!("{prefix}\n\n{}", skip_annotations(rest));
        if self.annotate_header(&unmarked)? != normalized {
            return Err("contract table and C header annotations disagree".into());
        }
        Ok(())
    }

    pub fn annotate_header(&self, header: &str) -> Result<String, String> {
        let header = header.replace("\r\n", "\n");
        if header.contains(MARKER) {
            return Err("expected an unmarked native header".into());
        }
        self.validate_types(&header)?;
        let (prefix, rest) = header
            .split_once("\n\n")
            .ok_or("missing generated native header preamble")?;
        let mut out = format!("{prefix}\n\n{MARKER}");
        for f in &self.functions {
            if f.req.is_empty() && f.ens.is_empty() {
                continue;
            }
            out.push_str(&format!(
                "/* Hue contract: {}{} */\n",
                f.symbol,
                f.clauses()
            ));
        }
        out.push_str(rest);
        if out.len() > super::MAX_HEADER {
            return Err("contract annotations exceed native header size limit".into());
        }
        Ok(out)
    }

    fn validate_types(&self, header: &str) -> Result<(), String> {
        let parsed = Self::from_header(header)?;
        if parsed.functions.len() != self.functions.len() {
            return Err("contract table and public header have different export counts".into());
        }
        let mut count = 0;
        for (actual, expected) in self.functions.iter().zip(&parsed.functions) {
            if actual.symbol != expected.symbol
                || actual.params != expected.params
                || actual.result != expected.result
            {
                return Err(format!(
                    "contract table does not match C signature for {}",
                    expected.symbol
                ));
            }
            if !actual.effects.is_empty() {
                return Err(format!(
                    "unsupported native effects for {}",
                    expected.symbol
                ));
            }
            if actual.params.iter().any(|p| p.name == "result") {
                return Err("contracted exports reserve the parameter name 'result'".into());
            }
            let clauses = actual.req.len() + actual.ens.len();
            count += clauses;
            if clauses > MAX_CLAUSES || count > MAX_TABLE_CLAUSES {
                return Err("native contract table exceeds the clause limit".into());
            }
            for (assertions, post) in [(&actual.req, false), (&actual.ens, true)] {
                for pred in assertions {
                    actual
                        .validate_predicate(*pred, post)
                        .map_err(|why| format!("invalid contract for {}: {why}", actual.symbol))?;
                }
            }
        }
        if count == 0 {
            return Err("native contract table has no clauses".into());
        }
        Ok(())
    }
}

fn integer_range(ty: &str) -> Option<(i128, i128)> {
    let (signed, bits) = match ty {
        "i8" => (true, 8),
        "i16" => (true, 16),
        "i32" => (true, 32),
        "i64" => (true, 64),
        "u8" => (false, 8),
        "u16" => (false, 16),
        "u32" => (false, 32),
        "u64" => (false, 64),
        _ => return None,
    };
    if signed {
        let limit = 1_i128 << (bits - 1);
        Some((-limit, limit - 1))
    } else {
        Some((0, (1_i128 << bits) - 1))
    }
}

impl Function {
    fn validate_predicate(&self, pred: Predicate, post: bool) -> Result<(), &'static str> {
        let mut ty = None;
        let mut mentions_result = false;
        let mut arg_ty = |t: Term| -> Result<(), &'static str> {
            let next = match t {
                Term::Int(_) => return Ok(()),
                Term::Result => {
                    if !post {
                        return Err("result cannot appear in req");
                    }
                    mentions_result = true;
                    self.result.as_str()
                }
                Term::Arg(i) | Term::Add(i, _) | Term::Sub(i, _) => self
                    .params
                    .get(i as usize)
                    .ok_or("invalid parameter position")?
                    .ty
                    .as_str(),
            };
            if ty.replace(next).is_some_and(|prev| prev != next) {
                return Err("predicate operands require the same integer type");
            }
            Ok(())
        };
        arg_ty(pred.lhs)?;
        arg_ty(pred.rhs)?;
        if post && !mentions_result {
            return Err("ens must describe the result");
        }
        let (lo, hi) = ty
            .and_then(integer_range)
            .ok_or("expected an integer parameter or result")?;
        for t in [pred.lhs, pred.rhs] {
            let n = match t {
                Term::Int(n) => n,
                Term::Add(_, n) | Term::Sub(_, n) if n >= 0 && post => n,
                Term::Add(..) | Term::Sub(..) => {
                    return Err("arithmetic is restricted to nonnegative offsets in ens");
                }
                _ => continue,
            };
            if !(lo..=hi).contains(&i128::from(n)) {
                return Err("integer literal does not fit contract type");
            }
        }
        Ok(())
    }

    /// Render *validated* data using only the previously parsed C identifiers.
    pub(super) fn clauses(&self) -> String {
        let mut out = String::new();
        let render = |term: Term| -> String {
            let name = |i: u16| &self.params[usize::from(i)].name;
            match term {
                Term::Arg(i) => name(i).clone(),
                Term::Result => "result".to_owned(),
                Term::Int(n) => n.to_string(),
                Term::Add(i, n) => format!("({} + {n})", name(i)),
                Term::Sub(i, n) => format!("({} - {n})", name(i)),
            }
        };
        for (label, clauses) in [("req", &self.req), ("ens", &self.ens)] {
            if clauses.is_empty() {
                continue;
            }
            out.push_str(&format!(" {label}: ["));
            for (i, p) in clauses.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let op = match p.op {
                    Cmp::Lt => "<",
                    Cmp::Le => "<=",
                    Cmp::Eq => "==",
                    Cmp::Ne => "!=",
                    Cmp::Ge => ">=",
                    Cmp::Gt => ">",
                };
                out.push_str(&format!("{} {op} {}", render(p.lhs), render(p.rhs)));
            }
            out.push(']');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const H: &str = "/* Generated by Hue. C11 public interface. */\n#pragma once\n#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\nint32_t b(int32_t a);\n";

    fn table() -> Table {
        let mut t = Table::from_header(H).unwrap();
        t.functions[0].req.push(Predicate {
            lhs: Term::Arg(0),
            op: Cmp::Lt,
            rhs: Term::Int(10),
        });
        t.functions[0].ens.push(Predicate {
            lhs: Term::Result,
            op: Cmp::Eq,
            rhs: Term::Add(0, 1),
        });
        t
    }

    #[test]
    fn c_caller_sees_the_same_obligation_as_the_hue_caller() {
        let table = table();
        let header = table.annotate_header(H).unwrap();
        assert!(header.contains("/* Hue contract: b req: [a < 10] ens: [result == (a + 1)] */"));
        assert!(header.ends_with("int32_t b(int32_t a);\n"));
        table.validate(&header).unwrap();
        table.validate(&header.replace('\n', "\r\n")).unwrap();
        assert!(table.validate(H).is_err());
        assert!(
            table
                .validate(&header.replace("a < 10", "a <= 10"))
                .is_err()
        );
        assert!(
            table
                .validate(&header.replace("int32_t a", "int16_t a"))
                .is_err()
        );
        assert!(
            table
                .validate(&header.replace("/* Hue contract:", "/* Unexpected contract:"))
                .is_err()
        );
        assert!(
            table
                .validate(&header.replace("b(int32_t a)", "other(int32_t a)"))
                .is_err()
        );
        let mut changed = table.clone();
        changed.functions[0].req[0].op = Cmp::Le;
        assert!(changed.validate(&header).is_err());
    }

    #[test]
    fn reject_out_of_schema_predicates_before_projection() {
        let bad: &[fn(&mut Function)] = &[
            |f| f.req[0].lhs = Term::Arg(1),
            |f| f.req[0].lhs = Term::Result,
            |f| f.req[0].rhs = Term::Int(i64::MAX),
            |f| f.ens[0].lhs = Term::Arg(0),
            |f| f.ens[0].rhs = Term::Sub(0, -1),
            |f| f.req[0].rhs = Term::Add(0, 1),
            |f| f.effects.push("Write".into()),
            |f| f.ens = vec![f.ens[0]; MAX_CLAUSES + 1],
            |f| f.params[0].ty = "u32".into(),
            |f| f.params.clear(),
        ];
        for mutate in bad {
            let mut t = table();
            mutate(&mut t.functions[0]);
            assert!(t.annotate_header(H).is_err(), "{t:?}");
        }
        let mut t = table();
        t.functions.push(t.functions[0].clone());
        assert!(t.annotate_header(H).is_err());
        let mut data = serde_json::to_value(table()).unwrap();
        data["functions"][0]["unrecognized"] = serde_json::Value::Bool(true);
        assert!(serde_json::from_value::<Table>(data).is_err());
    }

    #[test]
    fn no_implicit_integer_conversion_between_native_operands() {
        let h = H.replace("int32_t a", "int32_t a, uint32_t n");
        let mut tab = Table::from_header(&h).unwrap();
        tab.functions[0].req.push(Predicate {
            lhs: Term::Arg(0),
            op: Cmp::Lt,
            rhs: Term::Arg(1),
        });
        assert!(tab.annotate_header(&h).is_err());
        tab.functions[0].req[0].lhs = Term::Int(-1);
        assert!(tab.annotate_header(&h).is_err());
        tab.functions[0].req[0].lhs = Term::Int(1);
        tab.validate(&tab.annotate_header(&h).unwrap()).unwrap();
    }
}
