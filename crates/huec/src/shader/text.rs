//! Preserve source locations through module composition and generated WGSL.
use std::{ops::Range, path::PathBuf, sync::Arc};

#[derive(Debug)]
pub(crate) struct ShaderError {
    pub path: PathBuf,
    pub offset: usize,
    pub message: String,
}

impl std::fmt::Display for ShaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}: {}",
            self.path.display(),
            self.offset,
            self.message
        )
    }
}

#[derive(Debug)]
struct Segment {
    start: usize,
    file: Arc<PathBuf>,
    offset: usize,
    generated: bool,
}

#[derive(Debug)]
pub(super) struct Source {
    pub text: String,
    origin: Arc<PathBuf>,
    segments: Vec<Segment>,
}

pub(super) struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

impl Source {
    pub fn empty(path: PathBuf) -> Self {
        Self {
            text: String::new(),
            origin: Arc::new(path),
            segments: Vec::new(),
        }
    }

    pub fn file(path: PathBuf, text: String) -> Self {
        let mut source = Self::empty(path);
        source.segments.push(Segment {
            start: 0,
            file: source.origin.clone(),
            offset: 0,
            generated: false,
        });
        source.text = text;
        source
    }

    fn position(&self, at: usize) -> (Arc<PathBuf>, usize) {
        let count = self.segments.partition_point(|s| s.start <= at);
        if count == 0 {
            return (self.origin.clone(), at);
        }
        let s = &self.segments[count - 1];
        let delta = if s.generated { 0 } else { at - s.start };
        (s.file.clone(), s.offset + delta)
    }

    pub fn error(&self, offset: usize, message: impl Into<String>) -> ShaderError {
        let (file, offset) = self.position(offset);
        ShaderError {
            path: (*file).clone(),
            offset,
            message: message.into(),
        }
    }

    pub fn append_generated(&mut self, text: &str, origin: &Self, offset: usize) {
        if text.is_empty() {
            return;
        }
        let (file, offset) = origin.position(offset);
        self.segments.push(Segment {
            start: self.text.len(),
            file,
            offset,
            generated: true,
        });
        self.text.push_str(text);
    }

    pub fn append_range(&mut self, other: &Self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let start = self.text.len();
        let from = other
            .segments
            .partition_point(|s| s.start <= range.start)
            .saturating_sub(1);
        for segment in &other.segments[from..] {
            if segment.start >= range.end {
                break;
            }
            let at = segment.start.max(range.start);
            let delta = if segment.generated {
                0
            } else {
                at - segment.start
            };
            self.segments.push(Segment {
                start: start + (at - range.start),
                file: segment.file.clone(),
                offset: segment.offset + delta,
                generated: segment.generated,
            });
        }
        self.text.push_str(&other.text[range]);
    }

    pub fn append(&mut self, other: &Self) {
        self.append_range(other, 0..other.text.len());
    }

    pub fn edit(&self, mut edits: Vec<Edit>) -> Self {
        let mut output = Self::empty((*self.origin).clone());
        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        let mut at = 0;
        for edit in edits {
            debug_assert!(at <= edit.range.start);
            output.append_range(self, at..edit.range.start);
            output.append_generated(&edit.text, self, edit.range.start);
            at = edit.range.end;
        }
        output.append_range(self, at..self.text.len());
        output
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token<'a> {
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
}

pub(super) fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || unicode_ident::is_xid_start(c))
        && chars.all(unicode_ident::is_xid_continue)
}

// Only split words for the HueSL extensions. Naga parses the complete WGSL grammar.
pub(super) fn lex(source: &Source) -> Result<Vec<Token<'_>>, ShaderError> {
    let text = source.text.as_str();
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let start = offset;
        let rest = &text[offset..];
        let first = rest.chars().next().unwrap();
        if first.is_whitespace() {
            offset += first.len_utf8();
            continue;
        }
        if rest.starts_with("//") {
            offset += rest.find(['\n', '\r']).unwrap_or(rest.len());
            continue;
        }
        if rest.starts_with("/*") {
            offset += 2;
            let mut depth = 1;
            while depth > 0 {
                match bytes.get(offset..offset + 2) {
                    Some(b"/*") => {
                        offset += 2;
                        depth += 1;
                    }
                    Some(b"*/") => {
                        offset += 2;
                        depth -= 1;
                    }
                    Some(_) => offset += 1,
                    None => return Err(source.error(start, "unterminated shader comment")),
                }
            }
            continue;
        }
        if first == '"' {
            let Some(end) = rest[1..].find(['"', '\n', '\r']) else {
                return Err(source.error(start, "unterminated shader import path"));
            };
            if bytes[start + end + 1] != b'"' {
                return Err(source.error(start, "unterminated shader import path"));
            }
            offset += end + 2;
        } else if first == '_' || unicode_ident::is_xid_start(first) {
            offset += first.len_utf8();
            for c in text[offset..]
                .chars()
                .take_while(|c| unicode_ident::is_xid_continue(*c))
            {
                offset += c.len_utf8();
            }
        } else if first.is_ascii_digit()
            || (first == '.' && bytes.get(offset + 1).is_some_and(u8::is_ascii_digit))
        {
            let hex = rest.starts_with("0x") || rest.starts_with("0X");
            offset += 1;
            while let Some(&b) = bytes.get(offset) {
                let exponent = match bytes[offset - 1] {
                    b'e' | b'E' => !hex,
                    b'p' | b'P' => hex,
                    _ => false,
                };
                if b.is_ascii_alphanumeric() || b == b'.' || (exponent && matches!(b, b'+' | b'-'))
                {
                    offset += 1;
                } else {
                    break;
                }
            }
        } else if rest.starts_with("::") || rest.starts_with("->") {
            offset += 2;
        } else {
            offset += first.len_utf8();
        }
        tokens.push(Token {
            text: &text[start..offset],
            start,
            end: offset,
        });
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokens_ignore_nested_comments_and_preserve_source_locations() {
        let file = Source::file("color.huesl".into(), "/* /* x */ y */ λ(2.3e-6f)".into());
        let tokens = lex(&file).unwrap();
        assert_eq!(
            tokens.iter().map(|t| t.text).collect::<Vec<_>>(),
            ["λ", "(", "2.3e-6f", ")"]
        );
        let changed = file.edit(vec![Edit {
            range: tokens[0].start..tokens[0].end,
            text: "renamed".into(),
        }]);
        let mut combined = Source::file("root.huesl".into(), "// header\n".into());
        combined.append(&changed);
        let error = combined.error(combined.text.find("2.3").unwrap(), "bad value");
        assert_eq!(error.path, PathBuf::from("color.huesl"));
        assert_eq!(error.offset, tokens[2].start);
    }
}
