//! Tokens. Newlines separate statements, except inside `(...)` and `[...]`.

use crate::span::{Diagnostic, FileId, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    Kw(Kw),
    Op(&'static str),
    Newline,
    Eof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kw {
    Fn,
    Const,
    Record,
    Enum,
    Flow,
    View,
    Import,
    Export,
    As,
    Let,
    Var,
    If,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    Return,
    Match,
    With,
    State,
    Next,
    Output,
    True,
    False,
    Map,
}

const KEYWORDS: [(&str, Kw); 26] = [
    ("fn", Kw::Fn),
    ("const", Kw::Const),
    ("record", Kw::Record),
    ("enum", Kw::Enum),
    ("flow", Kw::Flow),
    ("view", Kw::View),
    ("import", Kw::Import),
    ("export", Kw::Export),
    ("as", Kw::As),
    ("let", Kw::Let),
    ("var", Kw::Var),
    ("if", Kw::If),
    ("else", Kw::Else),
    ("while", Kw::While),
    ("for", Kw::For),
    ("in", Kw::In),
    ("break", Kw::Break),
    ("continue", Kw::Continue),
    ("return", Kw::Return),
    ("match", Kw::Match),
    ("with", Kw::With),
    ("state", Kw::State),
    ("next", Kw::Next),
    ("output", Kw::Output),
    ("true", Kw::True),
    ("false", Kw::False),
];

/// Every reserved word, for diagnostics and documentation.
pub fn keywords() -> impl Iterator<Item = &'static str> {
    KEYWORDS.iter().map(|(s, _)| *s).chain(["map"])
}

// Longest first so that `==` wins over `=`.
const OPS: [&str; 33] = [
    "::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "+", "-",
    "*", "/", "%", "<", ">", "!", "=", ".", ",", ":", ";", "?", "(", ")", "[", "]", "{",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

pub fn lex(file: FileId, src: &str) -> Result<Vec<Token>, Diagnostic> {
    let bytes = src.as_bytes();
    let mut out: Vec<Token> = Vec::new();
    let mut depth: Vec<u8> = Vec::new(); // open delimiters: b'(', b'[', b'{'
    let mut i = 0;
    let err =
        |s: usize, e: usize, m: String| Diagnostic::new("syntax.token", Span::new(file, s, e), m);
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        if c == b'\n' {
            i += 1;
            let significant = depth.last().is_none_or(|&d| d == b'{');
            if significant && !matches!(out.last().map(|t| &t.tok), Some(Tok::Newline) | None) {
                out.push(Token {
                    tok: Tok::Newline,
                    span: Span::new(file, start, i),
                });
            }
            continue;
        }
        if c == b' ' || c == b'\t' || c == b'\r' {
            i += 1;
            continue;
        }
        if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let tok = if c.is_ascii_alphabetic() || c == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            if word == "map" {
                Tok::Kw(Kw::Map)
            } else {
                match KEYWORDS.iter().find(|(k, _)| *k == word) {
                    Some((_, kw)) => Tok::Kw(*kw),
                    None => Tok::Ident(word.to_string()),
                }
            }
        } else if c.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            let mut float = false;
            if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                float = true;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            if matches!(bytes.get(i), Some(b'e' | b'E')) {
                let mut j = i + 1;
                if matches!(bytes.get(j), Some(b'+' | b'-')) {
                    j += 1;
                }
                if bytes.get(j).is_some_and(u8::is_ascii_digit) {
                    float = true;
                    i = j;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = src[start..i].chars().filter(|&c| c != '_').collect();
            if float {
                match text.parse::<f64>() {
                    Ok(v) if v.is_finite() => Tok::Float(v),
                    _ => return Err(err(start, i, format!("{text} is not a finite float64"))),
                }
            } else {
                match text.parse::<i64>() {
                    Ok(v) => Tok::Int(v),
                    Err(_) => return Err(err(start, i, format!("{text} does not fit in int"))),
                }
            }
        } else if c == b'"' {
            i += 1;
            let mut s = String::new();
            loop {
                let Some(ch) = src[i..].chars().next() else {
                    return Err(err(start, i, "unterminated string".into()));
                };
                i += ch.len_utf8();
                match ch {
                    '"' => break,
                    '\n' => return Err(err(start, i, "strings cannot span lines; use \\n".into())),
                    '\\' => {
                        let Some(e) = src[i..].chars().next() else {
                            return Err(err(start, i, "unterminated string".into()));
                        };
                        i += e.len_utf8();
                        match e {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            '0' => s.push('\0'),
                            '\\' => s.push('\\'),
                            '"' => s.push('"'),
                            'u' => {
                                let close = src[i..].find('}');
                                let ok = src[i..].starts_with('{') && close.is_some();
                                let code = close
                                    .filter(|_| ok)
                                    .and_then(|c| u32::from_str_radix(&src[i + 1..i + c], 16).ok())
                                    .and_then(char::from_u32);
                                match code {
                                    Some(ch) => {
                                        s.push(ch);
                                        i += close.unwrap_or(0) + 1;
                                    }
                                    None => {
                                        return Err(err(
                                            i - 2,
                                            i,
                                            "expected \\u{hex} with a Unicode scalar".into(),
                                        ))
                                    }
                                }
                            }
                            other => {
                                return Err(err(i - 2, i, format!("unknown escape \\{other}")))
                            }
                        }
                    }
                    ch => s.push(ch),
                }
            }
            Tok::Str(s)
        } else if c == b'}' {
            i += 1;
            if depth.pop() != Some(b'{') {
                return Err(err(start, i, "unmatched }".into()));
            }
            Tok::Op("}")
        } else if let Some(op) = OPS.iter().find(|op| src[i..].starts_with(**op)) {
            i += op.len();
            match *op {
                "(" | "[" | "{" => depth.push(op.as_bytes()[0]),
                ")" | "]" => {
                    let want = if *op == ")" { b'(' } else { b'[' };
                    if depth.pop() != Some(want) {
                        return Err(err(start, i, format!("unmatched {op}")));
                    }
                }
                _ => {}
            }
            Tok::Op(op)
        } else {
            let ch = src[i..].chars().next().unwrap_or('?');
            return Err(err(
                start,
                start + ch.len_utf8(),
                format!("unexpected character {ch:?}"),
            ));
        };
        out.push(Token {
            tok,
            span: Span::new(file, start, i),
        });
    }
    if let Some(&open) = depth.last() {
        return Err(err(
            src.len(),
            src.len(),
            format!("unclosed {}", open as char),
        ));
    }
    out.push(Token {
        tok: Tok::Eof,
        span: Span::new(file, src.len(), src.len()),
    });
    Ok(out)
}
