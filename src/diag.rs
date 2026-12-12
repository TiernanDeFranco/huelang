use serde::Serialize;
use std::{fmt::Write, path::PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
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
        Self::new(self.file, self.start.min(other.start), self.end.max(other.end))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Related {
    pub span: Span,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub span: Span,
    pub status: Option<String>,
    pub known: Vec<String>,
    pub required: Vec<String>,
    pub reason: Vec<String>,
    pub help: Vec<String>,
    pub related: Vec<Related>,
}

impl Diagnostic {
    pub fn error(code: &str, message: impl Into<String>, span: Span) -> Self {
        Self {
            code: code.into(), message: message.into(), span, status: None,
            known: Vec::new(), required: Vec::new(), reason: Vec::new(), help: Vec::new(),
            related: Vec::new(),
        }
    }

    pub fn render(&self, sources: &Sources) -> String {
        let mut out = String::new();
        let status = self.status.as_deref().map(|s| format!(" ({s})")).unwrap_or_default();
        let _ = writeln!(out, "error[{}]{status}: {}", self.code, self.message);
        sources.annotate(&mut out, self.span);
        for (label, values) in [
            ("known", &self.known), ("required", &self.required), ("reason", &self.reason),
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
        out
    }

    pub fn json(&self, sources: &Sources) -> serde_json::Value {
        let mut result = serde_json::to_value(self).expect("serialize diagnostic");
        result["severity"] = "error".into();
        result["location"] = sources.location(self.span);
        for (entry, related) in result["related"].as_array_mut().unwrap().iter_mut().zip(&self.related) {
            entry["location"] = sources.location(related.span);
        }
        result
    }
}

#[derive(Debug)]
pub struct Source {
    pub path: PathBuf,
    pub text: String,
    line_starts: Vec<usize>,
}

#[derive(Debug, Default)]
pub struct Sources {
    pub files: Vec<Source>,
}

impl Sources {
    pub fn add(&mut self, path: PathBuf, text: String) -> usize {
        let id = self.files.len();
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(offset, _)| offset + 1));
        self.files.push(Source { path, text, line_starts });
        id
    }

    fn line(source: &Source, offset: usize) -> (usize, usize, usize, &str) {
        let mut offset = offset.min(source.text.len());
        while !source.text.is_char_boundary(offset) { offset -= 1; }
        let line = source.line_starts.partition_point(|&start| start <= offset);
        let start = source.line_starts[line - 1];
        let end = source.line_starts.get(line).copied().unwrap_or(source.text.len());
        (line, source.text[start..offset].chars().count() + 1, start, source.text[start..end].trim_end_matches(['\r','\n']))
    }

    fn location(&self, span: Span) -> serde_json::Value {
        let Some(source) = self.files.get(span.file) else { return serde_json::Value::Null };
        let (line, column, _, text) = Self::line(source, span.start);
        let (end_line, end_column, _, _) = Self::line(source, span.end);
        serde_json::json!({"path":source.path,"line":line,"column":column,"end_line":end_line,"end_column":end_column,"source_line":text})
    }

    fn annotate(&self, out: &mut String, span: Span) {
        let Some(source) = self.files.get(span.file) else { return };
        let (line, col, start, text) = Self::line(source, span.start);
        let offset = span.start.clamp(start, start + text.len());
        let end = span.end.clamp(offset, start + text.len());
        let width = source.text.get(offset..end).map_or(1, |s| s.chars().count().max(1));
        let padding: String = text.chars().take(col - 1).map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
        let gutter = " ".repeat(line.to_string().len());
        let _ = writeln!(out, "  --> {}:{line}:{col}\n {gutter} |\n {line} | {text}\n {gutter} | {padding}{}", source.path.display(), "^".repeat(width));
    }
}
