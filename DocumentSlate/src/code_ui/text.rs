//! Code mode's file text: exact decoding and encoding (so an unchanged file saves byte for byte
//! the same), the file's indentation, and the line operations of the toolbar (indent, outdent,
//! comment, change case, find).

/// How the file's bytes are turned into text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Utf8,
    /// UTF-8 with a byte-order mark (EF BB BF).
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// Not valid UTF-8: the old Windows code page (every byte maps to one character and back).
    Windows1252,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Windows1252 => "Windows-1252",
        }
    }
    pub const ALL: [Encoding; 5] = [Encoding::Utf8, Encoding::Utf8Bom, Encoding::Utf16Le, Encoding::Utf16Be, Encoding::Windows1252];
}

/// Line endings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Eol {
    Lf,
    CrLf,
    Cr,
}

impl Eol {
    pub fn label(self) -> &'static str {
        match self {
            Eol::Lf => "LF",
            Eol::CrLf => "CRLF",
            Eol::Cr => "CR",
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::CrLf => "\r\n",
            Eol::Cr => "\r",
        }
    }
}

/// A file read for editing: the text with `\n` line ends, and how to write it back.
pub struct Decoded {
    pub text: String,
    pub encoding: Encoding,
    pub eol: Eol,
    /// The file mixes line endings (saving an edited copy writes `eol` everywhere).
    pub mixed_eol: bool,
    /// Some bytes weren't valid in the encoding (shown as U+FFFD; an edited save replaces them).
    pub lossy: bool,
}

/// Windows-1252 bytes 0x80..0x9F; the five unused codes map to the same-numbered control
/// characters so every byte round-trips.
const CP1252_HIGH: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’',
    '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
];

/// Does this look like text (no NUL bytes outside UTF-16, mostly printable)?
pub fn is_text(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    let sample = &bytes[..bytes.len().min(64 * 1024)];
    if sample.contains(&0) {
        return false;
    }
    let control = sample.iter().filter(|&&b| b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t' | 0x0C | 0x1B)).count();
    control * 100 <= sample.len().max(1)
}

pub fn decode(bytes: &[u8]) -> Decoded {
    let (raw, encoding) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (String::from_utf8_lossy(rest).into_owned(), Encoding::Utf8Bom)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (utf16(rest, u16::from_le_bytes), Encoding::Utf16Le)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (utf16(rest, u16::from_be_bytes), Encoding::Utf16Be)
    } else {
        match std::str::from_utf8(bytes) {
            Ok(s) => (s.to_owned(), Encoding::Utf8),
            Err(_) => (bytes.iter().map(|&b| cp1252_char(b)).collect(), Encoding::Windows1252),
        }
    };
    let crlf = raw.matches("\r\n").count();
    let cr = raw.matches('\r').count() - crlf;
    let lf = raw.matches('\n').count() - crlf;
    let kinds = (crlf > 0) as u8 + (cr > 0) as u8 + (lf > 0) as u8;
    let eol = if crlf >= lf && crlf >= cr && crlf > 0 {
        Eol::CrLf
    } else if cr > lf {
        Eol::Cr
    } else {
        Eol::Lf
    };
    let text = if crlf + cr == 0 { raw } else { raw.replace("\r\n", "\n").replace('\r', "\n") };
    // Anything that didn't decode cleanly (bad UTF-8 after a BOM, unpaired UTF-16 halves)?
    let lossy = kinds <= 1 && encode(&text, encoding, eol).0 != bytes;
    Decoded { text, encoding, eol, mixed_eol: kinds > 1, lossy }
}

fn utf16(b: &[u8], f: fn([u8; 2]) -> u16) -> String {
    let units = b.chunks_exact(2).map(|c| f([c[0], c[1]]));
    char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect()
}

fn cp1252_char(b: u8) -> char {
    match b {
        0x80..=0x9F => CP1252_HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

fn cp1252_byte(c: char) -> Option<u8> {
    let u = c as u32;
    if u < 0x80 || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    CP1252_HIGH.iter().position(|&h| h == c).map(|p| 0x80 + p as u8)
}

/// Write `text` (with `\n` line ends) in `encoding` with `eol` line ends. The second value is
/// how many characters the encoding can't hold (written as `?`).
pub fn encode(text: &str, encoding: Encoding, eol: Eol) -> (Vec<u8>, usize) {
    let owned;
    let text = if eol == Eol::Lf {
        text
    } else {
        owned = text.replace('\n', eol.as_str());
        owned.as_str()
    };
    let mut missing = 0;
    let bytes = match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let mut out = if encoding == Encoding::Utf16Le { vec![0xFF, 0xFE] } else { vec![0xFE, 0xFF] };
            for u in text.encode_utf16() {
                out.extend(if encoding == Encoding::Utf16Le { u.to_le_bytes() } else { u.to_be_bytes() });
            }
            out
        }
        Encoding::Windows1252 => text
            .chars()
            .map(|c| {
                cp1252_byte(c).unwrap_or_else(|| {
                    missing += 1;
                    b'?'
                })
            })
            .collect(),
    };
    (bytes, missing)
}

/// One indentation step: a tab or some spaces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Indent {
    Tab,
    Spaces(usize),
}

impl Indent {
    pub fn unit(self) -> String {
        match self {
            Indent::Tab => "\t".into(),
            Indent::Spaces(n) => " ".repeat(n),
        }
    }
    pub fn label(self) -> String {
        match self {
            Indent::Tab => "Tabs".into(),
            Indent::Spaces(n) => format!("{n} spaces"),
        }
    }
}

/// The file's own indentation: tabs if most indented lines start with one, otherwise the most
/// common step between space indents (2, 3, 4 or 8; 4 if nothing is indented).
pub fn detect_indent(text: &str) -> Indent {
    let (mut tabs, mut spaces) = (0, 0);
    let mut steps = [0usize; 9];
    let mut prev = 0usize;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let n = line.len() - line.trim_start_matches(' ').len();
        if n > 0 {
            spaces += 1;
        }
        let d = n.abs_diff(prev);
        if (2..=8).contains(&d) {
            steps[d] += 1;
        }
        prev = n;
    }
    if tabs > spaces {
        return Indent::Tab;
    }
    let best = [2, 4, 3, 8].into_iter().max_by_key(|&s| (steps[s], s == 4)).unwrap_or(4);
    Indent::Spaces(if steps[best] == 0 { 4 } else { best })
}

/// Byte offset of char index `c` in `s`.
pub fn byte_at(s: &str, c: usize) -> usize {
    s.char_indices().nth(c).map_or(s.len(), |(b, _)| b)
}

/// Char index of byte offset `b`.
pub fn char_at(s: &str, b: usize) -> usize {
    s[..b.min(s.len())].chars().count()
}

/// Byte range of the whole lines touched by the byte range `a..b` (a selection ending right at a
/// line start doesn't take that line).
pub fn line_span(s: &str, a: usize, b: usize) -> (usize, usize) {
    let start = s[..a].rfind('\n').map_or(0, |p| p + 1);
    let b = if b > a && s[..b].ends_with('\n') { b - 1 } else { b };
    let end = s[b..].find('\n').map_or(s.len(), |p| p + b);
    (start, end)
}

/// The result of a toolbar edit: the new text and the selection to show (byte offsets).
pub struct Edited {
    pub text: String,
    pub sel: (usize, usize),
}

/// Indent (or outdent) every line touched by the selection `a..b` (byte offsets).
pub fn indent_lines(s: &str, a: usize, b: usize, unit: Indent, out: bool) -> Edited {
    let (start, end) = line_span(s, a, b);
    let step = unit.unit();
    let mut body = String::new();
    for (i, line) in s[start..end].split('\n').enumerate() {
        if i > 0 {
            body.push('\n');
        }
        if out {
            let cut = if line.starts_with('\t') {
                1
            } else {
                let lead = line.len() - line.trim_start_matches(' ').len();
                let n = match unit {
                    Indent::Spaces(n) => n,
                    Indent::Tab => 4,
                };
                lead.min(n)
            };
            body.push_str(&line[cut..]);
        } else if line.is_empty() {
            // leave blank lines blank
        } else {
            body.push_str(&step);
            body.push_str(line);
        }
    }
    let text = format!("{}{}{}", &s[..start], body, &s[end..]);
    Edited { sel: (start, start + body.len()), text }
}

/// Comment or uncomment every line touched by the selection: if every non-blank line is already
/// commented, the comment marks come off; otherwise they go on, lined up at the smallest indent.
pub fn toggle_comment(s: &str, a: usize, b: usize, prefix: Option<&str>, wrap: Option<(&str, &str)>) -> Option<Edited> {
    let (start, end) = line_span(s, a, b);
    let lines: Vec<&str> = s[start..end].split('\n').collect();
    let (open, close) = match (prefix, wrap) {
        (Some(p), _) => (p, ""),
        (None, Some((o, c))) => (o, c),
        _ => return None,
    };
    let open_t = open.trim_end();
    let close_t = close.trim_start();
    let commented = |l: &str| {
        let t = l.trim();
        t.is_empty() || (t.to_ascii_lowercase().starts_with(&open_t.to_ascii_lowercase()) && t.ends_with(close_t))
    };
    let all = lines.iter().all(|l| commented(l)) && lines.iter().any(|l| !l.trim().is_empty());
    let min_indent = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
    let mut body = Vec::with_capacity(lines.len());
    for l in &lines {
        if l.trim().is_empty() {
            body.push((*l).to_owned());
            continue;
        }
        if all {
            let ind = l.len() - l.trim_start().len();
            let rest = &l[ind..];
            let mut rest = &rest[open_t.len()..];
            if open.ends_with(' ') && rest.starts_with(' ') {
                rest = &rest[1..];
            }
            if !close_t.is_empty() {
                rest = rest.strip_suffix(close_t).unwrap_or(rest);
                if close.starts_with(' ') {
                    rest = rest.strip_suffix(' ').unwrap_or(rest);
                }
            }
            body.push(format!("{}{}", &l[..ind], rest));
        } else {
            body.push(format!("{}{}{}{}", &l[..min_indent], open, &l[min_indent..], close));
        }
    }
    let body = body.join("\n");
    Some(Edited { text: format!("{}{}{}", &s[..start], body, &s[end..]), sel: (start, start + body.len()) })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Case {
    Upper,
    Lower,
    Title,
}

/// Change the case of the selection (or of the word at the cursor when nothing is selected).
pub fn change_case(s: &str, a: usize, b: usize, case: Case) -> Edited {
    let (a, b) = if a == b { word_at(s, a) } else { (a, b) };
    let part = &s[a..b];
    let changed = match case {
        Case::Upper => part.to_uppercase(),
        Case::Lower => part.to_lowercase(),
        Case::Title => {
            let mut out = String::with_capacity(part.len());
            let mut start = true;
            for c in part.chars() {
                if c.is_alphanumeric() {
                    if start {
                        out.extend(c.to_uppercase());
                    } else {
                        out.extend(c.to_lowercase());
                    }
                    start = false;
                } else {
                    out.push(c);
                    start = true;
                }
            }
            out
        }
    };
    Edited { text: format!("{}{}{}", &s[..a], changed, &s[b..]), sel: (a, a + changed.len()) }
}

/// Byte range of the word around byte offset `i`.
pub fn word_at(s: &str, i: usize) -> (usize, usize) {
    let w = |c: char| c.is_alphanumeric() || c == '_';
    let a = s[..i].char_indices().rev().take_while(|(_, c)| w(*c)).last().map_or(i, |(p, _)| p);
    let b = s[i..].char_indices().find(|(_, c)| !w(*c)).map_or(s.len(), |(p, _)| p + i);
    (a, b)
}

/// What Enter inserts at byte offset `at`: a newline, the current line's indent, one more step
/// after an opening bracket (or a `:` in Python/YAML). Between a bracket pair the closing one
/// moves to its own line. Returns (text to insert, cursor offset inside it).
pub fn newline_at(s: &str, at: usize, unit: Indent, colon_opens: bool) -> (String, usize) {
    let line_start = s[..at].rfind('\n').map_or(0, |p| p + 1);
    let line = &s[line_start..at];
    let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let before = line.trim_end().chars().last();
    let after = s[at..].chars().next();
    let opens = matches!(before, Some('{' | '[' | '(')) || colon_opens && before == Some(':');
    let mut out = format!("\n{indent}");
    if opens {
        out.push_str(&unit.unit());
        let pair = matches!((before, after), (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')')));
        if pair {
            let cursor = out.len();
            out.push('\n');
            out.push_str(&indent);
            return (out, cursor);
        }
    }
    let n = out.len();
    (out, n)
}

/// Typing a closing bracket on a line that holds only indentation: drop one indent step first.
/// Returns the byte range to remove.
pub fn dedent_for_close(s: &str, at: usize, unit: Indent) -> Option<(usize, usize)> {
    let line_start = s[..at].rfind('\n').map_or(0, |p| p + 1);
    let line = &s[line_start..at];
    if line.is_empty() || !line.chars().all(|c| c == ' ' || c == '\t') {
        return None;
    }
    let step = if line.ends_with('\t') {
        1
    } else {
        match unit {
            Indent::Spaces(n) => n.min(line.len()),
            Indent::Tab => line.len().min(4),
        }
    };
    Some((at - step, at))
}

/// Byte offset of the bracket matching the one at byte `at` (if `at` is a bracket), skipping
/// brackets inside strings and comments (`skip` says which bytes those are).
pub fn matching_bracket(s: &str, at: usize, skip: impl Fn(usize) -> bool) -> Option<usize> {
    let b = s.as_bytes();
    let c = *b.get(at)?;
    let (open, close, forward) = match c {
        b'(' => (b'(', b')', true),
        b'[' => (b'[', b']', true),
        b'{' => (b'{', b'}', true),
        b')' => (b'(', b')', false),
        b']' => (b'[', b']', false),
        b'}' => (b'{', b'}', false),
        _ => return None,
    };
    if skip(at) {
        return None;
    }
    let mut depth = 0i32;
    let mut i = at as isize;
    let step = if forward { 1 } else { -1 };
    // Look at most this far (keeps huge files quick).
    let limit = 200_000isize;
    while i >= 0 && (i as usize) < b.len() && (i - at as isize).abs() < limit {
        let x = b[i as usize];
        if (x == open || x == close) && !skip(i as usize) {
            if x == if forward { open } else { close } {
                depth += 1;
            } else {
                depth -= 1;
                if depth == 0 {
                    return Some(i as usize);
                }
            }
        }
        i += step;
    }
    None
}

/// All matches of `query` in `s` as byte ranges (plain text or a regular expression).
pub fn find_all(s: &str, query: &str, match_case: bool, regex: bool) -> Result<Vec<(usize, usize)>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    if regex {
        let re = regex::RegexBuilder::new(query).case_insensitive(!match_case).multi_line(true).size_limit(1 << 20).build().map_err(|e| short_regex_error(&e.to_string()))?;
        return Ok(re.find_iter(s).filter(|m| m.end() > m.start()).take(100_000).map(|m| (m.start(), m.end())).collect());
    }
    if match_case {
        return Ok(s.match_indices(query).map(|(p, m)| (p, p + m.len())).take(100_000).collect());
    }
    // Case-insensitive plain search: compare lower-cased chars, keep the original offsets.
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() && out.len() < 100_000 {
        let mut k = 0;
        let mut j = i;
        while k < q.len() && j < chars.len() {
            let mut lc = chars[j].1.to_lowercase();
            let one = lc.next();
            if one != Some(q[k]) || lc.next().is_some() {
                break;
            }
            k += 1;
            j += 1;
        }
        if k == q.len() {
            let end = chars.get(j).map_or(s.len(), |c| c.0);
            out.push((chars[i].0, end));
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    Ok(out)
}

/// The replacement text for one regex match (`$1` groups work).
pub fn regex_replacement(s: &str, m: (usize, usize), query: &str, with: &str, match_case: bool) -> String {
    match regex::RegexBuilder::new(query).case_insensitive(!match_case).multi_line(true).build() {
        Ok(re) => match re.captures(&s[m.0..m.1]) {
            Some(c) => {
                let mut out = String::new();
                c.expand(with, &mut out);
                out
            }
            None => with.to_owned(),
        },
        Err(_) => with.to_owned(),
    }
}

/// Replace every match; returns the new text and how many were replaced.
pub fn replace_all(s: &str, query: &str, with: &str, match_case: bool, regex: bool) -> Result<(String, usize), String> {
    if regex {
        let re = regex::RegexBuilder::new(query).case_insensitive(!match_case).multi_line(true).size_limit(1 << 20).build().map_err(|e| short_regex_error(&e.to_string()))?;
        let n = re.find_iter(s).count();
        return Ok((re.replace_all(s, with).into_owned(), n));
    }
    let hits = find_all(s, query, match_case, false)?;
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    for &(a, b) in &hits {
        out.push_str(&s[last..a]);
        out.push_str(with);
        last = b;
    }
    out.push_str(&s[last..]);
    Ok((out, hits.len()))
}

fn short_regex_error(e: &str) -> String {
    let last = e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(e);
    format!("Pattern: {}", last.trim().trim_start_matches("error: "))
}

/// 1-based line number of byte offset `b`, and the line count.
pub fn line_of(s: &str, b: usize) -> usize {
    s.as_bytes()[..b.min(s.len())].iter().filter(|&&c| c == b'\n').count() + 1
}

/// Byte offset where 1-based line `n` starts (clamped to the last line).
pub fn line_start(s: &str, n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    s.match_indices('\n').nth(n - 2).map_or_else(|| s.rfind('\n').map_or(0, |p| p + 1), |(p, _)| p + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(bytes: &[u8]) {
        let d = decode(bytes);
        assert!(!d.mixed_eol);
        let (back, missing) = encode(&d.text, d.encoding, d.eol);
        assert_eq!(missing, 0);
        assert_eq!(back, bytes, "{:?} {:?}", d.encoding, d.eol);
    }

    #[test]
    fn every_encoding_and_line_ending_round_trips_byte_for_byte() {
        round_trip(b"{\n  \"a\": 1\n}\n");
        round_trip(b"@echo off\r\nset X=1\r\n");
        round_trip(b"old mac\rline\r");
        round_trip(b"no newline at end");
        round_trip(b"");
        round_trip("\u{FEFF}caf\u{e9}\r\n".as_bytes()); // BOM
        round_trip(&[b"caf", &[0xE9][..], b" \x80 \x81 \x9D\r\n"].concat()); // Windows-1252 incl. unused codes
        let mut le = vec![0xFF, 0xFE];
        for u in "Write-Host 'hé'\r\n".encode_utf16() {
            le.extend(u.to_le_bytes());
        }
        round_trip(&le);
        let mut be = vec![0xFE, 0xFF];
        for u in "x = 1\n".encode_utf16() {
            be.extend(u.to_be_bytes());
        }
        round_trip(&be);
    }

    #[test]
    fn mixed_line_endings_are_reported() {
        let d = decode(b"a\r\nb\nc\r\n");
        assert!(d.mixed_eol);
        assert_eq!(d.eol, Eol::CrLf);
        assert_eq!(d.text, "a\nb\nc\n");
    }

    #[test]
    fn indentation_is_detected() {
        assert_eq!(detect_indent("a\n\tb\n\t\tc\n"), Indent::Tab);
        assert_eq!(detect_indent("a:\n  b:\n    c: 1\n  d: 2\n"), Indent::Spaces(2));
        assert_eq!(detect_indent("def f():\n    return 1\n"), Indent::Spaces(4));
        assert_eq!(detect_indent("flat\n"), Indent::Spaces(4));
    }

    #[test]
    fn indent_outdent_comment_case() {
        let s = "a\nb\n\nc";
        let e = indent_lines(s, 0, s.len(), Indent::Spaces(4), false);
        assert_eq!(e.text, "    a\n    b\n\n    c");
        let back = indent_lines(&e.text, 0, e.text.len(), Indent::Spaces(4), true);
        assert_eq!(back.text, s);
        let t = indent_lines("\tx", 0, 0, Indent::Tab, true);
        assert_eq!(t.text, "x");
        let c = toggle_comment("  x = 1\n  y = 2", 0, 5, Some("# "), None).unwrap();
        assert_eq!(c.text, "  # x = 1\n  y = 2");
        let u = toggle_comment(&c.text, 0, 0, Some("# "), None).unwrap();
        assert_eq!(u.text, "  x = 1\n  y = 2");
        let h = toggle_comment("<p>x</p>", 0, 0, None, Some(("<!-- ", " -->"))).unwrap();
        assert_eq!(h.text, "<!-- <p>x</p> -->");
        assert_eq!(toggle_comment(&h.text, 0, 0, None, Some(("<!-- ", " -->"))).unwrap().text, "<p>x</p>");
        assert_eq!(toggle_comment("rem x", 0, 0, Some("REM "), None).unwrap().text, "x");
        assert_eq!(change_case("hello world", 0, 0, Case::Upper).text, "HELLO world");
        assert_eq!(change_case("hello world", 0, 11, Case::Title).text, "Hello World");
    }

    #[test]
    fn enter_keeps_and_adds_indent() {
        let s = "fn f() {}";
        let at = s.find('}').unwrap();
        let (ins, cur) = newline_at(s, at, Indent::Spaces(4), false);
        assert_eq!(ins, "\n    \n");
        assert_eq!(cur, 5);
        let (ins, _) = newline_at("    x = 1", 9, Indent::Spaces(4), false);
        assert_eq!(ins, "\n    ");
        let (ins, _) = newline_at("if x:", 5, Indent::Spaces(4), true);
        assert_eq!(ins, "\n    ");
        assert_eq!(dedent_for_close("x\n        ", 10, Indent::Spaces(4)), Some((6, 10)));
    }

    #[test]
    fn brackets_and_find() {
        let s = "f(a[1], \"(\") { }";
        assert_eq!(matching_bracket(s, 1, |i| (8..11).contains(&i)), Some(11));
        assert_eq!(matching_bracket(s, 3, |_| false), Some(5));
        assert_eq!(find_all("Ab ab AB", "ab", false, false).unwrap().len(), 3);
        assert_eq!(find_all("Ab ab AB", "ab", true, false).unwrap(), vec![(3, 5)]);
        assert_eq!(find_all("x1 y22", r"\d+", true, true).unwrap(), vec![(1, 2), (4, 6)]);
        assert!(find_all("x", "(", true, true).is_err());
        assert_eq!(replace_all("a-b-c", "-", "+", true, false).unwrap(), ("a+b+c".into(), 2));
        assert_eq!(replace_all("k=1 j=2", r"(\w)=(\d)", "$2=$1", true, true).unwrap().0, "1=k 2=j");
        assert_eq!(line_start("a\nb\nc", 3), 4);
        assert_eq!(line_of("a\nb\nc", 4), 3);
    }
}
