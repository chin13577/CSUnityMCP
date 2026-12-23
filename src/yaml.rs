//! Reader for the YAML subset Unity writes in text assets.
//!
//! The parser is strict: a line it does not understand is an error with a line
//! number, never a silent skip. Every scalar keeps its byte range in the file.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Scalar(Scalar),
    Map(Vec<(String, Node)>),
    Seq(Vec<Node>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scalar {
    pub text: String,
    /// Bytes of the value in the file, quotes included. Empty for values that
    /// come from an override rather than from this file.
    pub span: Range<usize>,
}

impl Node {
    pub fn scalar(text: impl Into<String>) -> Node {
        Node::Scalar(Scalar { text: text.into(), span: 0..0 })
    }
    pub fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Node> {
        match self {
            Node::Map(m) => m.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<&str> {
        match self {
            Node::Scalar(s) => Some(&s.text),
            _ => None,
        }
    }
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key)?.text()
    }
    pub fn items(&self) -> &[Node] {
        match self {
            Node::Seq(v) => v,
            _ => &[],
        }
    }
    pub fn as_ref(&self) -> Option<Ref<'_>> {
        let Node::Map(m) = self else { return None };
        if m.first()?.0 != "fileID" {
            return None;
        }
        Some(Ref { file_id: self.str("fileID")?.parse().ok()?, guid: self.str("guid") })
    }
    /// Equal values, wherever they stand in the file.
    pub fn same(&self, other: &Node) -> bool {
        match (self, other) {
            (Node::Scalar(a), Node::Scalar(b)) => a.text == b.text,
            (Node::Map(a), Node::Map(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && a.1.same(&b.1)),
            (Node::Seq(a), Node::Seq(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b)),
            _ => false,
        }
    }
    pub fn local_id(&self, key: &str) -> i64 {
        self.get(key).and_then(Node::as_ref).map_or(0, |r| r.file_id)
    }
}

/// An object reference: `{fileID: .., guid: .., type: ..}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ref<'a> {
    pub file_id: i64,
    pub guid: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// One `--- !u!<class> &<id>` section, not yet parsed.
#[derive(Debug, Clone)]
pub struct Section {
    pub class: u32,
    pub id: i64,
    pub stripped: bool,
    pub body: Range<usize>,
}

pub fn is_text_asset(bytes: &[u8]) -> bool {
    let b = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    b.starts_with(b"%YAML")
}

fn line_number(src: &[u8], at: usize) -> usize {
    1 + memchr::memchr_iter(b'\n', &src[..at.min(src.len())]).count()
}

/// Splits a file into sections without parsing their contents.
pub fn sections(src: &[u8]) -> Result<Vec<Section>, ParseError> {
    let mut out: Vec<Section> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    if src.starts_with(b"--- ") {
        starts.push(0);
    }
    starts.extend(memchr::memmem::find_iter(src, b"\n--- ").map(|i| i + 1));
    for (n, &at) in starts.iter().enumerate() {
        let eol = memchr::memchr(b'\n', &src[at..]).map_or(src.len(), |i| at + i);
        let err = || ParseError {
            line: line_number(src, at),
            message: "unrecognised section header".into(),
        };
        let head = std::str::from_utf8(&src[at..eol]).map_err(|_| err())?.trim_end();
        let mut words = head[4..].split(' ');
        let class = words.next().and_then(|w| w.strip_prefix("!u!")).and_then(|w| w.parse().ok());
        let id = words.next().and_then(|w| w.strip_prefix('&')).and_then(|w| w.parse().ok());
        let stripped = match words.next() {
            None => false,
            Some("stripped") => true,
            Some(_) => return Err(err()),
        };
        let (Some(class), Some(id)) = (class, id) else { return Err(err()) };
        let end = starts.get(n + 1).copied().unwrap_or(src.len());
        out.push(Section { class, id, stripped, body: (eol + 1).min(end)..end });
    }
    Ok(out)
}

/// Parses a section body, returning its type name (`GameObject`) and fields.
pub fn parse_section(src: &[u8], s: &Section) -> Result<(String, Node), ParseError> {
    match parse_range(src, s.body.clone())? {
        Node::Map(mut m) if m.len() == 1 => {
            let (name, node) = m.remove(0);
            let node = match node {
                Node::Scalar(s) if s.text.is_empty() => Node::Map(vec![]),
                other => other,
            };
            Ok((name, node))
        }
        _ => Err(ParseError {
            line: line_number(src, s.body.start),
            message: "a section must hold exactly one object".into(),
        }),
    }
}

pub fn parse_range(src: &[u8], range: Range<usize>) -> Result<Node, ParseError> {
    let mut p = Parser { src, lines: Vec::new(), at: 0 };
    let mut pos = range.start;
    while pos < range.end {
        let eol = memchr::memchr(b'\n', &src[pos..range.end]).map_or(range.end, |i| pos + i);
        let mut end = eol;
        if end > pos && src[end - 1] == b'\r' {
            end -= 1;
        }
        let indent = src[pos..end].iter().take_while(|&&b| b == b' ').count();
        p.lines.push(Line { start: pos + indent, end, indent });
        pos = eol + 1;
    }
    p.skip_blank();
    if p.at == p.lines.len() {
        return Ok(Node::Map(vec![]));
    }
    let indent = p.lines[p.at].indent;
    let node = p.block(indent)?;
    p.skip_blank();
    if p.at < p.lines.len() {
        return Err(p.fail("unexpected indentation"));
    }
    Ok(node)
}

#[derive(Clone, Copy)]
struct Line {
    start: usize,
    end: usize,
    indent: usize,
}

struct Parser<'a> {
    src: &'a [u8],
    lines: Vec<Line>,
    at: usize,
}

impl<'a> Parser<'a> {
    fn fail(&self, message: &str) -> ParseError {
        let pos = self.lines.get(self.at).map_or(self.src.len(), |l| l.start);
        ParseError { line: line_number(self.src, pos), message: message.into() }
    }

    fn skip_blank(&mut self) {
        while self.lines.get(self.at).is_some_and(|l| l.start >= l.end) {
            self.at += 1;
        }
    }

    fn is_item(&self, l: Line) -> bool {
        self.src[l.start] == b'-' && (l.end - l.start == 1 || self.src[l.start + 1] == b' ')
    }

    fn block(&mut self, indent: usize) -> Result<Node, ParseError> {
        if self.is_item(self.lines[self.at]) { self.seq(indent) } else { self.map(indent) }
    }

    fn seq(&mut self, indent: usize) -> Result<Node, ParseError> {
        let mut out = Vec::new();
        loop {
            self.skip_blank();
            let Some(&l) = self.lines.get(self.at) else { break };
            if l.indent != indent || !self.is_item(l) {
                break;
            }
            if l.end - l.start == 1 {
                self.at += 1;
                out.push(at_end(self.nested(indent, false)?, l.end));
                continue;
            }
            // Treat what follows "- " as a line of its own, indented further.
            let gap = self.src[l.start + 1..l.end].iter().take_while(|&&b| b == b' ').count();
            let inner = Line { start: l.start + 1 + gap, end: l.end, indent: indent + 1 + gap };
            if inner.start >= inner.end {
                self.at += 1;
                out.push(at_end(self.nested(indent, false)?, l.end));
                continue;
            }
            self.lines[self.at] = inner;
            if self.is_item(inner) || self.key_end(inner)?.is_some() || self.is_complex_key(inner) {
                out.push(self.block(inner.indent)?);
            } else {
                out.push(self.value(inner.start, indent)?);
            }
        }
        Ok(Node::Seq(out))
    }

    fn is_complex_key(&self, l: Line) -> bool {
        self.src[l.start] == b'?' && l.end - l.start > 1 && self.src[l.start + 1] == b' '
    }

    fn map(&mut self, indent: usize) -> Result<Node, ParseError> {
        let mut out = Vec::new();
        loop {
            self.skip_blank();
            let Some(&l) = self.lines.get(self.at) else { break };
            if l.indent != indent || self.is_item(l) {
                break;
            }
            if self.is_complex_key(l) {
                // "? key" on one line, ": value" on the next.
                let Node::Scalar(key) = self.value(l.start + 2, indent)? else {
                    return Err(self.fail("unsupported key"));
                };
                self.skip_blank();
                let Some(&v) = self.lines.get(self.at) else {
                    return Err(self.fail("key without a value"));
                };
                if v.indent != indent || self.src[v.start] != b':' {
                    return Err(self.fail("key without a value"));
                }
                out.push((key.text, self.after_colon(v, v.start, indent)?));
                continue;
            }
            let Some((key, colon)) = self.key_end(l)? else {
                return Err(self.fail("expected `key: value`"));
            };
            out.push((key, self.after_colon(l, colon, indent)?));
        }
        Ok(Node::Map(out))
    }

    fn after_colon(&mut self, l: Line, colon: usize, indent: usize) -> Result<Node, ParseError> {
        let mut v = colon + 1;
        while v < l.end && self.src[v] == b' ' {
            v += 1;
        }
        if v < l.end {
            return self.value(v, indent);
        }
        self.at += 1;
        let empty = v.min(l.end);
        match self.nested(indent, true)? {
            Node::Scalar(s) if s.text.is_empty() => {
                Ok(Node::Scalar(Scalar { text: String::new(), span: empty..empty }))
            }
            n => Ok(n),
        }
    }

    /// The value on the lines below a bare `key:` or `-`.
    fn nested(&mut self, parent: usize, in_map: bool) -> Result<Node, ParseError> {
        self.skip_blank();
        let Some(&l) = self.lines.get(self.at) else { return Ok(Node::scalar("")) };
        if in_map && l.indent == parent && self.is_item(l) {
            return self.seq(parent);
        }
        if l.indent <= parent {
            return Ok(Node::scalar(""));
        }
        if self.is_item(l) || self.is_complex_key(l) || self.key_end(l)?.is_some() {
            return self.block(l.indent);
        }
        self.value(l.start, parent)
    }

    /// Finds `key:` at the start of a line. None when the line is a plain value.
    fn key_end(&self, l: Line) -> Result<Option<(String, usize)>, ParseError> {
        let s = &self.src[l.start..l.end];
        match s.first() {
            Some(b'{' | b'[') | None => return Ok(None),
            Some(&q @ (b'"' | b'\'')) => {
                let Some(close) = quote_end(s, 0, q) else { return Ok(None) };
                if s.get(close + 1) != Some(&b':') {
                    return Ok(None);
                }
                let key = unquote(&s[..=close]).map_err(|m| self.fail(&m))?;
                return Ok(Some((key, l.start + close + 1)));
            }
            _ => {}
        }
        for i in memchr::memchr_iter(b':', s) {
            if i + 1 == s.len() || s[i + 1] == b' ' {
                let key = std::str::from_utf8(&s[..i]).map_err(|_| self.fail("invalid UTF-8"))?;
                return Ok(Some((key.to_string(), l.start + i)));
            }
        }
        Ok(None)
    }

    /// Parses an inline value starting at `pos` on the current line and moves
    /// past it, following it onto later lines when it wraps.
    fn value(&mut self, pos: usize, parent: usize) -> Result<Node, ParseError> {
        match self.src[pos] {
            q @ (b'"' | b'\'') => {
                let limit = self.lines.last().unwrap().end;
                let Some(close) = quote_end(&self.src[..limit], pos, q) else {
                    return Err(self.fail("unterminated quoted text"));
                };
                self.finish(close + 1)?;
                let text = unquote(&self.src[pos..=close]).map_err(|m| self.fail(&m))?;
                Ok(Node::Scalar(Scalar { text, span: pos..close + 1 }))
            }
            b'{' | b'[' => {
                let mut f = Flow { src: self.src, pos, end: self.lines.last().unwrap().end };
                let node = f.value().map_err(|m| self.fail(&m))?;
                let end = f.pos;
                self.finish(end)?;
                Ok(node)
            }
            b'|' | b'>' if self.lines[self.at].end - pos <= 2 => {
                Err(self.fail("block text (| or >) is not supported"))
            }
            b'&' | b'*' | b'!' => Err(self.fail("anchors, aliases and tags are not supported")),
            _ => {
                let mut end = self.lines[self.at].end;
                let utf8 = |r: Range<usize>, p: &Self| {
                    std::str::from_utf8(&p.src[r]).map(str::to_string).map_err(|_| p.fail("invalid UTF-8"))
                };
                let mut text = utf8(pos..end, self)?.trim_end().to_string();
                self.at += 1;
                // Long plain text continues on deeper-indented lines.
                let mut breaks = 0;
                let mut look = self.at;
                while let Some(&l) = self.lines.get(look) {
                    if l.start >= l.end {
                        breaks += 1;
                        look += 1;
                        continue;
                    }
                    if l.indent <= parent {
                        break;
                    }
                    if breaks == 0 { text.push(' ') } else { (0..breaks).for_each(|_| text.push('\n')) }
                    breaks = 0;
                    text.push_str(utf8(l.start..l.end, self)?.trim_end());
                    end = l.end;
                    look += 1;
                    self.at = look;
                }
                Ok(Node::Scalar(Scalar { text, span: pos..end }))
            }
        }
    }

    /// Moves to the line after the one containing `end`.
    fn finish(&mut self, end: usize) -> Result<(), ParseError> {
        while self.lines[self.at].end < end {
            self.at += 1;
        }
        if self.src[end..self.lines[self.at].end].iter().any(|b| *b != b' ') {
            return Err(self.fail("unexpected text after a value"));
        }
        self.at += 1;
        Ok(())
    }
}

/// Gives an empty value its place in the file.
fn at_end(n: Node, end: usize) -> Node {
    match n {
        Node::Scalar(s) if s.text.is_empty() && s.span.end == 0 => Node::Scalar(Scalar { text: s.text, span: end..end }),
        n => n,
    }
}

/// Values written inline: `{x: 0, y: 1}` and `[1, 2]`.
struct Flow<'a> {
    src: &'a [u8],
    pos: usize,
    end: usize,
}

impl Flow<'_> {
    fn space(&mut self) {
        while self.pos < self.end && self.src[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Result<u8, String> {
        if self.pos < self.end { Ok(self.src[self.pos]) } else { Err("unterminated { or [".into()) }
    }

    fn scalar(&mut self, stop_at_colon: bool) -> Result<Scalar, String> {
        let start = self.pos;
        let c = self.peek()?;
        if c == b'"' || c == b'\'' {
            let close = quote_end(&self.src[..self.end], start, c).ok_or("unterminated quoted text")?;
            self.pos = close + 1;
            return Ok(Scalar { text: unquote(&self.src[start..=close])?, span: start..close + 1 });
        }
        loop {
            match self.peek()? {
                b',' | b'}' | b']' => break,
                b':' if stop_at_colon
                    && (self.pos + 1 >= self.end || self.src[self.pos + 1].is_ascii_whitespace()) =>
                {
                    break;
                }
                _ => self.pos += 1,
            }
        }
        let raw = std::str::from_utf8(&self.src[start..self.pos]).map_err(|_| "invalid UTF-8")?;
        let text = raw.trim_end();
        let span = start..start + text.len();
        let text = if text.contains('\n') {
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            text.to_string()
        };
        Ok(Scalar { text, span })
    }

    fn value(&mut self) -> Result<Node, String> {
        self.space();
        match self.peek()? {
            b'{' => {
                self.pos += 1;
                let mut out = Vec::new();
                loop {
                    self.space();
                    if self.peek()? == b'}' {
                        self.pos += 1;
                        return Ok(Node::Map(out));
                    }
                    let key = self.scalar(true)?.text;
                    self.space();
                    if self.peek()? != b':' {
                        return Err("expected `:` inside { }".into());
                    }
                    self.pos += 1;
                    out.push((key, self.value()?));
                    self.separator(b'}')?;
                }
            }
            b'[' => {
                self.pos += 1;
                let mut out = Vec::new();
                loop {
                    self.space();
                    if self.peek()? == b']' {
                        self.pos += 1;
                        return Ok(Node::Seq(out));
                    }
                    out.push(self.value()?);
                    self.separator(b']')?;
                }
            }
            _ => Ok(Node::Scalar(self.scalar(false)?)),
        }
    }

    fn separator(&mut self, close: u8) -> Result<(), String> {
        self.space();
        match self.peek()? {
            b',' => {
                self.pos += 1;
                Ok(())
            }
            c if c == close => Ok(()),
            _ => Err("expected `,`".into()),
        }
    }
}

/// Index of the closing quote for the quote at `open`.
fn quote_end(s: &[u8], open: usize, q: u8) -> Option<usize> {
    let mut i = open + 1;
    while i < s.len() {
        if q == b'"' && s[i] == b'\\' {
            i += 2;
        } else if s[i] == q {
            if q == b'\'' && s.get(i + 1) == Some(&q) {
                i += 2;
            } else {
                return Some(i);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Writes text the way Unity does: plain when possible, else quoted, and wrapped
/// at the first space from column 80 on. It never wraps inside a run of spaces,
/// where Unity does, because reading that back would lose spaces. `column` is where the value starts and
/// `indent` where wrapped lines continue. Lines end in `\n`.
pub fn encode(text: &str, column: usize, indent: usize) -> String {
    const WIDTH: usize = 80;
    let c: Vec<char> = text.chars().collect();
    let last = c.len().wrapping_sub(1);
    let gap = |i: usize| c.get(i).is_none_or(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
    // Which styles can hold this text.
    let (mut plain, mut single) = (true, true);
    for (i, &ch) in c.iter().enumerate() {
        let next = gap(i + 1);
        match ch {
            // Unity leaves ` #` in the middle unquoted.
            '#' | ',' | '[' | ']' | '{' | '}' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`' if i == 0 => plain = false,
            '-' | '?' if i == 0 && next => plain = false,
            ':' if next => plain = false,
            ']' if i == last => plain = false,
            ' ' => {
                if i == 0 || i == last {
                    plain = false;
                }
                if i > 0 && c[i - 1] == '\n' {
                    (plain, single) = (false, false);
                }
            }
            '\n' => {
                plain = false;
                if i > 0 && c[i - 1] == ' ' {
                    single = false;
                }
            }
            ' '..='~' => {}
            _ => (plain, single) = (false, false),
        }
    }
    let mut out = String::new();
    let mut col = column;
    let wrap = |out: &mut String, col: &mut usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', indent));
        *col = indent;
    };
    if plain || single {
        if !plain {
            out.push('\'');
            col += 1;
        }
        let mut breaks = false;
        for (i, &ch) in c.iter().enumerate() {
            if ch == ' ' {
                let inside = plain || (i > 0 && i < last);
                if col >= WIDTH && !(i > 0 && c[i - 1] == ' ') && inside && c.get(i + 1) != Some(&' ') {
                    wrap(&mut out, &mut col);
                } else {
                    out.push(' ');
                    col += 1;
                }
            } else if ch == '\n' {
                // Unity keeps counting columns across these line breaks.
                if !breaks {
                    out.push('\n');
                    col += 1;
                }
                out.push('\n');
                col += 1;
                breaks = true;
            } else {
                if breaks {
                    out.extend(std::iter::repeat_n(' ', indent));
                    col += indent;
                }
                if ch == '\'' && !plain {
                    out.push('\'');
                    col += 1;
                }
                out.push(ch);
                col += 1;
                breaks = false;
            }
        }
        if !plain {
            out.push('\'');
        }
        return out;
    }
    out.push('"');
    col += 1;
    for (i, &ch) in c.iter().enumerate() {
        if ch == ' ' {
            if col >= WIDTH && !(i > 0 && c[i - 1] == ' ') && i > 0 && i < last {
                wrap(&mut out, &mut col);
                if c.get(i + 1) == Some(&' ') {
                    out.push('\\');
                    col += 1;
                }
            } else {
                out.push(' ');
                col += 1;
            }
            continue;
        }
        let e = match ch {
            '\0' => "\\0".into(),
            '\x07' => "\\a".into(),
            '\x08' => "\\b".into(),
            '\t' => "\\t".into(),
            '\n' => "\\n".into(),
            '\x0B' => "\\v".into(),
            '\x0C' => "\\f".into(),
            '\r' => "\\r".into(),
            '\x1B' => "\\e".into(),
            '"' => "\\\"".into(),
            '\\' => "\\\\".into(),
            '\u{85}' => "\\N".into(),
            '\u{A0}' => "\\_".into(),
            '\u{2028}' => "\\L".into(),
            '\u{2029}' => "\\P".into(),
            '!'..='~' => ch.to_string(),
            _ if (ch as u32) < 0x100 => format!("\\x{:02X}", ch as u32),
            _ if (ch as u32) < 0x10000 => format!("\\u{:04X}", ch as u32),
            _ => format!("\\U{:08X}", ch as u32),
        };
        col += e.len();
        out.push_str(&e);
    }
    out.push('"');
    out
}

/// Decodes quoted text, including line folding.
fn unquote(raw: &[u8]) -> Result<String, String> {
    let s = std::str::from_utf8(raw).map_err(|_| "invalid UTF-8")?;
    let double = s.starts_with('"');
    let body = &s[1..s.len() - 1];
    if !body.contains(['\\', '\'', '\n']) {
        return Ok(body.to_string());
    }
    let folded = if body.contains('\n') { fold(body, double) } else { Cow::Borrowed(body) };
    if !double {
        return Ok(folded.replace("''", "'"));
    }
    let mut out = String::with_capacity(folded.len());
    let mut it = folded.chars();
    let mut high: Option<u32> = None;
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let e = it.next().ok_or("dangling backslash")?;
        let width = match e {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => 0,
        };
        if width > 0 {
            let hex: String = it.by_ref().take(width).collect();
            let mut code = u32::from_str_radix(&hex, 16).map_err(|_| "bad escape")?;
            if (0xD800..0xDC00).contains(&code) {
                high = Some(code);
                continue;
            }
            if let Some(h) = high.take() {
                if (0xDC00..0xE000).contains(&code) {
                    code = 0x10000 + ((h - 0xD800) << 10) + (code - 0xDC00);
                }
            }
            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
            continue;
        }
        out.push(match e {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '0' => '\0',
            'a' => '\x07',
            'b' => '\x08',
            'v' => '\x0B',
            'f' => '\x0C',
            'e' => '\x1B',
            'N' => '\u{85}',
            '_' => '\u{A0}',
            'L' => '\u{2028}',
            'P' => '\u{2029}',
            other => other,
        });
    }
    Ok(out)
}

/// One line break becomes a space, n+1 breaks become n newlines. In double
/// quotes a backslash at the end of a line joins the lines with nothing between.
fn fold(body: &str, double: bool) -> Cow<'_, str> {
    let lines: Vec<&str> = body.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut out = String::with_capacity(body.len());
    let mut blanks = 0;
    let mut joined = false;
    let last = lines.len() - 1;
    for (i, line) in lines.iter().enumerate() {
        let mut t = *line;
        if i > 0 {
            t = t.trim_start_matches([' ', '\t']);
        }
        if i > 0 && i < last && t.is_empty() {
            blanks += 1;
            continue;
        }
        if i > 0 {
            if blanks > 0 {
                (0..blanks).for_each(|_| out.push('\n'));
            } else if !joined {
                out.push(' ');
            }
            blanks = 0;
        }
        joined = false;
        if i < last {
            let slashes = t.bytes().rev().take_while(|b| *b == b'\\').count();
            if double && slashes % 2 == 1 {
                t = &t[..t.len() - 1];
                joined = true;
            } else {
                t = t.trim_end_matches([' ', '\t']);
            }
        }
        out.push_str(t);
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Node {
        parse_range(s.as_bytes(), 0..s.len()).unwrap()
    }

    #[test]
    fn nested_maps_and_sequences() {
        let n = parse("a: 1\nb:\n- x: 1\n  y: {p: 2, q: 'r, s'}\n- x: 3\nc: []\nd:\n  e: f\ng:\n");
        assert_eq!(n.get("b").unwrap().items().len(), 2);
        assert_eq!(n.get("b").unwrap().items()[0].get("y").unwrap().str("q"), Some("r, s"));
        assert_eq!(n.get("d").unwrap().str("e"), Some("f"));
        assert_eq!(n.str("g"), Some(""));
        assert!(n.get("c").unwrap().items().is_empty());
    }

    #[test]
    fn sequence_of_sequences() {
        let n = parse("a:\n- - {x: 1, y: 2}\n  - {x: 3, y: 4}\n- - 5\n");
        assert_eq!(n.get("a").unwrap().items()[0].items()[1].str("y"), Some("4"));
    }

    #[test]
    fn references_wrap_across_lines() {
        let s = "a: {fileID: -12, guid: 0123456789abcdef0123456789abcdef,\n    type: 3}\nb: 1\n";
        let n = parse(s);
        let r = n.get("a").unwrap().as_ref().unwrap();
        assert_eq!((r.file_id, r.guid), (-12, Some("0123456789abcdef0123456789abcdef")));
        assert_eq!(n.str("b"), Some("1"));
    }

    #[test]
    fn quoted_text_folds_and_unescapes() {
        let n = parse("a: 'it''s\n\n    two\n    lines'\nb: \"\\u0E44x\\\n    y\\n\"\nc: 1\n");
        assert_eq!(n.str("a"), Some("it's\ntwo lines"));
        assert_eq!(n.str("b"), Some("\u{0E44}xy\n"));
        assert_eq!(n.str("c"), Some("1"));
    }

    #[test]
    fn spans_point_at_the_value() {
        let s = "a:\r\n  b: hello\r\n  c: {x: 12, y: 3}\r\n";
        let n = parse(s);
        let Some(Node::Scalar(b)) = n.get("a").unwrap().get("b") else { panic!() };
        assert_eq!(&s[b.span.clone()], "hello");
        let Some(Node::Scalar(x)) = n.get("a").unwrap().get("c").unwrap().get("x") else { panic!() };
        assert_eq!(&s[x.span.clone()], "12");
    }

    #[test]
    fn unknown_syntax_is_an_error_with_a_line() {
        let s = "a: 1\nb: |\n  text\n";
        assert_eq!(parse_range(s.as_bytes(), 0..s.len()).unwrap_err().line, 2);
        assert!(parse_range(b"a: {x: 1", 0..8).is_err());
    }

    #[test]
    fn section_headers() {
        let s = b"%YAML 1.1\n--- !u!1 &-5 stripped\nGameObject:\n  a: 1\n--- !u!4 &7\nTransform:\n  b: 2\n";
        let v = sections(s).unwrap();
        assert_eq!((v[0].class, v[0].id, v[0].stripped), (1, -5, true));
        assert_eq!(parse_section(s, &v[1]).unwrap().0, "Transform");
        assert!(sections(b"%YAML 1.1\n--- nonsense\n").is_err());
    }

    /// Encodes every quoted, wrapped or long text in a project again and compares
    /// with what Unity wrote. CSUM_PROJECT=<project> cargo test encode_like_unity -- --ignored --nocapture
    #[test]
    #[ignore]
    fn encode_like_unity() {
        fn texts<'a>(n: &'a Node, out: &mut Vec<&'a Scalar>) {
            match n {
                Node::Scalar(s) => out.push(s),
                Node::Map(m) => m.iter().for_each(|(_, v)| texts(v, out)),
                Node::Seq(v) => v.iter().for_each(|v| texts(v, out)),
            }
        }
        let mut todo = vec![std::path::PathBuf::from(std::env::var("CSUM_PROJECT").unwrap()).join("Assets")];
        let (mut same, mut bad, mut quoted, mut wrapped) = (0, 0, 0, 0);
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                    continue;
                }
                if !p.extension().is_some_and(|e| ["prefab", "unity", "asset", "mat"].iter().any(|x| e == *x)) {
                    continue;
                }
                let src = std::fs::read(&p).unwrap();
                if !is_text_asset(&src) {
                    continue;
                }
                for s in sections(&src).unwrap() {
                    let (_, node) = parse_section(&src, &s).unwrap();
                    let mut all = vec![];
                    texts(&node, &mut all);
                    for t in all {
                        let start = src[..t.span.start].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                        let line = &src[start..t.span.start];
                        if t.text.is_empty() || t.text.contains("  ") || line.contains(&b'{') || line.contains(&b'[') {
                            continue;
                        }
                        let raw = std::str::from_utf8(&src[t.span.clone()]).unwrap().replace("\r\n", "\n");
                        let lead = line.iter().take_while(|b| **b == b' ').count();
                        let key = if line[lead..].starts_with(b"- ") && line.contains(&b':') { lead + 2 } else { lead };
                        let ours = encode(&t.text, line.len(), key + 2);
                        quoted += raw.starts_with(['"', '\'']) as usize;
                        wrapped += raw.contains('\n') as usize;
                        if ours == raw {
                            same += 1;
                        } else {
                            bad += 1;
                            if !raw.contains("Array.data[") {
                                println!("{}\n  unity {raw:?}\n  ours  {ours:?}", p.display());
                            }
                        }
                    }
                }
            }
        }
        println!("same {same} different {bad}; quoted {quoted}, wrapped {wrapped}");
    }

    #[test]
    fn encoded_text_reads_back() {
        for t in ["", "plain", " lead", "trail ", "a: b", "a #b", "#x", "- x", "-5", "it's", "'q'", "\"q\"", "a\nb", "a \nb\n\nc", "น้ำใจ", "tab\tx", "😀", "{0} x", "[a]", "a, b", "x:", "---", "back\\slash", "\u{A0}é", "a  b", "%", "@a", "\n", " ", "? a", "a\n b"]
            .into_iter()
            .map(String::from)
            .chain([format!("{}น", "word ".repeat(40)), "two  spaces ".repeat(20), "it's long ".repeat(20), "plain long text ".repeat(12).trim().to_string()])
        {
            let e = encode(&t, 5, 4);
            let src = format!("  k: {e}\n  z: 1\n");
            let n = parse_range(src.as_bytes(), 0..src.len()).unwrap_or_else(|e| panic!("{t:?}: {e}\n{src}"));
            assert_eq!((n.str("k"), n.str("z")), (Some(t.as_str()), Some("1")), "{src}");
        }
    }
}
