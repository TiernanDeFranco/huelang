use serde::Serialize;
use std::{
    fmt::Write,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
pub struct Span {
    pub file: usize,
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(file: usize, start: usize, end: usize) -> Self {
        Self { file, start, end }
    }

    pub fn join(self, other: Self) -> Self {
        debug_assert_eq!(self.file, other.file);
        Self::new(
            self.file,
            self.start.min(other.start),
            self.end.max(other.end),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Related {
    pub span: Span,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CoherenceConflict {
    pub trait_path: String,
    pub trait_arguments: Vec<String>,
    pub receiver: String,
    pub implementations: Vec<ImplementationLocation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImplementationLocation {
    pub package: String,
    pub module: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub span: Span,
    pub status: Option<String>,
    /// The represented facts contradict this obligation on the checked path.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub contradiction: bool,
    pub known: Vec<String>,
    pub required: Vec<String>,
    pub reason: Vec<String>,
    pub help: Vec<String>,
    pub related: Vec<Related>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coherence: Option<Box<CoherenceConflict>>,
}

impl Diagnostic {
    pub fn error(code: &str, message: impl Into<String>, span: Span) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            span,
            status: None,
            contradiction: false,
            known: Vec::new(),
            required: Vec::new(),
            reason: Vec::new(),
            help: Vec::new(),
            related: Vec::new(),
            coherence: None,
        }
    }

    pub fn render(&self, sources: &Sources) -> String {
        let mut out = String::new();
        let status = match (self.status.as_deref(), self.analysis_limit()) {
            (Some(status), Some(limit)) => format!(" ({status}, {limit})"),
            (Some(status), None) => format!(" ({status})"),
            _ => String::new(),
        };
        let _ = writeln!(out, "error[{}]{status}: {}", self.code, self.message);
        sources.annotate(&mut out, self.span);
        for (label, values) in [
            ("known", &self.known),
            ("required", &self.required),
            ("reason", &self.reason),
            ("help", &self.help),
        ] {
            for value in values {
                let _ = writeln!(out, "   = {label}: {value}");
            }
        }
        for related in &self.related {
            let _ = writeln!(out, "   = {}", related.message);
            sources.annotate(&mut out, related.span);
        }
        for (trace, token) in sources.expansion_trace(self.span) {
            let _ = writeln!(out, "   = expanded from #{}", trace.name);
            sources.annotate(&mut out, trace.invocation);
            let _ = writeln!(out, "   = macro defined here");
            sources.annotate(&mut out, trace.definition);
            if let Some(input) = trace.input {
                let _ = writeln!(out, "   = declaration supplied to the attribute");
                sources.annotate(&mut out, input);
            }
            if let Some(token) = token {
                let _ = writeln!(out, "   = origin of the generated token");
                sources.annotate(&mut out, token.source);
            }
        }
        out
    }

    fn analysis_limit(&self) -> Option<&'static str> {
        match self.code.as_str() {
            "HUE-K001" | "HUE-M090" | "HUE-M092" => Some("UNSUPPORTED_ANALYSIS"),
            "HUE-M017" | "HUE-M091" | "HUE-M093" => Some("PROOF_BUDGET"),
            _ => None,
        }
    }

    pub fn json(&self, sources: &Sources) -> serde_json::Value {
        let mut result = serde_json::to_value(self).expect("serialize diagnostic");
        result["severity"] = "error".into();
        if let Some(limit) = self.analysis_limit() {
            result["analysis_limit"] = limit.into();
        }
        result["location"] = sources.location(self.span);
        if let Some(conflict) = &self.coherence {
            let entries = result["coherence"]["implementations"]
                .as_array_mut()
                .expect("serialized implementation locations");
            for (entry, implementation) in entries.iter_mut().zip(&conflict.implementations) {
                entry["location"] = sources.location(implementation.span);
            }
        }
        let expansions: Vec<_> = sources
            .expansion_trace(self.span)
            .map(|(trace, token)| {
                serde_json::json!({
                    "macro": trace.name,
                    "invocation": sources.location(trace.invocation),
                    "definition": sources.location(trace.definition),
                    "input": trace.input.map(|span| sources.location(span)),
                    "token_origin": token.map(|token| sources.location(token.source)),
                    "from_definition": token.map(|token| token.from_definition),
                })
            })
            .collect();
        if !expansions.is_empty() {
            result["expansion_trace"] = expansions.into();
        }
        for (entry, related) in result["related"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(&self.related)
        {
            entry["location"] = sources.location(related.span);
        }
        result
    }
}

#[derive(Debug)]
pub struct Source {
    pub path: PathBuf,
    pub text: Arc<String>,
    line_starts: OnceLock<Vec<usize>>,
    expansion: Option<ExpansionTrace>,
}

#[derive(Debug)]
pub(crate) struct ExpansionTrace {
    pub name: String,
    pub invocation: Span,
    pub definition: Span,
    pub input: Option<Span>,
    pub token_origins: Vec<ExpansionToken>,
}

#[derive(Debug)]
pub(crate) struct ExpansionToken {
    pub start: usize,
    pub end: usize,
    pub source: Span,
    pub from_definition: bool,
}

#[derive(Debug, Default)]
pub struct Sources {
    pub files: Vec<Source>,
}

impl Sources {
    pub fn add(&mut self, path: PathBuf, text: String) -> usize {
        self.add_shared(path, Arc::new(text))
    }

    pub(crate) fn add_shared(&mut self, path: PathBuf, text: Arc<String>) -> usize {
        let id = self.files.len();
        self.files.push(Source {
            path,
            text,
            line_starts: OnceLock::new(),
            expansion: None,
        });
        id
    }

    pub(crate) fn add_expansion(
        &mut self,
        path: PathBuf,
        text: String,
        trace: ExpansionTrace,
    ) -> usize {
        let id = self.add(path, text);
        self.files[id].expansion = Some(trace);
        id
    }

    pub fn expansion_origins(&self, file: usize) -> serde_json::Value {
        let Some(trace) = self
            .files
            .get(file)
            .and_then(|source| source.expansion.as_ref())
        else {
            return serde_json::Value::Null;
        };
        serde_json::Value::Array(
            trace
                .token_origins
                .iter()
                .map(|token| {
                    serde_json::json!({
                        "start": token.start,
                        "end": token.end,
                        "from_definition": token.from_definition,
                        "source": self.location(token.source),
                    })
                })
                .collect(),
        )
    }

    fn expansion_trace(
        &self,
        span: Span,
    ) -> impl Iterator<Item = (&ExpansionTrace, Option<&ExpansionToken>)> {
        std::iter::successors(Some(span), |previous| {
            let trace = self.files.get(previous.file)?.expansion.as_ref()?;
            (trace.invocation.file < previous.file).then_some(trace.invocation)
        })
        .filter_map(|span| {
            let trace = self.files.get(span.file)?.expansion.as_ref()?;
            let token = trace
                .token_origins
                .iter()
                .find(|token| token.start <= span.start && span.start < token.end);
            Some((trace, token))
        })
    }

    fn line(source: &Source, offset: usize) -> (usize, usize, usize, &str) {
        let mut offset = offset.min(source.text.len());
        while !source.text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line_starts = source.line_starts.get_or_init(|| {
            std::iter::once(0)
                .chain(
                    source
                        .text
                        .match_indices('\n')
                        .map(|(offset, _)| offset + 1),
                )
                .collect()
        });
        let line = line_starts.partition_point(|&start| start <= offset);
        let start = line_starts[line - 1];
        let end = line_starts.get(line).copied().unwrap_or(source.text.len());
        (
            line,
            source.text[start..offset].chars().count() + 1,
            start,
            source.text[start..end].trim_end_matches(['\r', '\n']),
        )
    }

    pub fn location(&self, span: Span) -> serde_json::Value {
        let Some(source) = self.files.get(span.file) else {
            return serde_json::Value::Null;
        };
        let (line, column, _, text) = Self::line(source, span.start);
        let (end_line, end_column, _, _) = Self::line(source, span.end);
        serde_json::json!({"path":source.path,"line":line,"column":column,"end_line":end_line,"end_column":end_column,"source_line":text})
    }

    fn annotate(&self, out: &mut String, span: Span) {
        let Some(source) = self.files.get(span.file) else {
            return;
        };
        let (line, col, start, text) = Self::line(source, span.start);
        let offset = span.start.clamp(start, start + text.len());
        let end = span.end.clamp(offset, start + text.len());
        let width = source
            .text
            .get(offset..end)
            .map_or(1, |s| s.chars().count().max(1));
        let padding: String = text
            .chars()
            .take(col - 1)
            .map(|c| if c == '\t' { '\t' } else { ' ' })
            .collect();
        let gutter = " ".repeat(line.to_string().len());
        let _ = writeln!(
            out,
            "  --> {}:{line}:{col}\n {gutter} |\n {line} | {text}\n {gutter} | {padding}{}",
            source.path.display(),
            "^".repeat(width)
        );
    }
}
