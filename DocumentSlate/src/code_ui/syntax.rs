//! A small, dependency-free syntax highlighter for Word Slate's code mode.
//!
//! One pass over the text turns it into colored spans: a C-like lexer (comments, strings,
//! numbers, keywords, types, function calls, variables) configured per language, plus small
//! line-based lexers for markup (HTML/XML), Markdown, YAML and INI/TOML. It is deliberately
//! simple: colors help reading, they are not a compiler. Anything it doesn't recognise stays
//! plain text, so a wrong guess never hides or changes characters.

use std::ops::Range;

/// What a piece of text is, for its color.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tok {
    Comment,
    String,
    Number,
    Keyword,
    Type,
    Function,
    Variable,
    /// HTML/XML tag names and brackets.
    Tag,
    /// HTML/XML attribute names.
    Attr,
    /// JSON / YAML / INI / CSS keys.
    Key,
    /// INI/TOML [sections], batch :labels.
    Section,
    /// Markdown headings.
    Heading,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Plain,
    CLike,
    Markup,
    Markdown,
    Yaml,
    Ini,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Vars {
    None,
    /// `$name`, `${name}` (shell, PowerShell, PHP-like).
    Dollar,
    /// `%name%`, `%%i`, `%1`, `!name!` (Windows batch).
    Percent,
}

/// One language: how its comments, strings and words look.
pub struct Lang {
    pub name: &'static str,
    /// File extensions (lower case, no dot) and whole file names ("makefile").
    pub exts: &'static [&'static str],
    kind: Kind,
    line_comments: &'static [&'static str],
    block_comments: &'static [(&'static str, &'static str)],
    quotes: &'static [u8],
    /// Python-style `"""` / `'''` strings.
    triple: bool,
    /// Strings may run over several lines.
    multiline_strings: bool,
    /// String escape character (`\` in most languages, a backtick in PowerShell, none in batch).
    escape: Option<u8>,
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    /// Keywords match in any letter case (SQL, PowerShell, batch).
    nocase: bool,
    vars: Vars,
    /// Words starting with a capital letter are types (Rust, Java, C#, Kotlin, TypeScript…).
    caps_are_types: bool,
    /// `"key":` strings are keys (JSON), `name:` words are keys (CSS).
    keys: bool,
    /// Rust: `'a` lifetimes and `name!` macros.
    rust: bool,
    /// PowerShell: `Verb-Noun` commands and `-Parameter` words.
    powershell: bool,
    /// `@decorator` / `@annotation`.
    decorators: bool,
    /// What Comment/Uncomment puts at the start of a line.
    pub comment_prefix: Option<&'static str>,
    /// What Comment wraps a line in when the language has no line comment (HTML, CSS).
    pub comment_wrap: Option<(&'static str, &'static str)>,
    /// A line ending in `:` opens a block (Python, YAML): Enter indents the next line.
    pub colon_opens: bool,
}

const fn base(name: &'static str, exts: &'static [&'static str], kind: Kind) -> Lang {
    Lang {
        name,
        exts,
        kind,
        line_comments: &[],
        block_comments: &[],
        quotes: b"\"'",
        triple: false,
        multiline_strings: false,
        escape: Some(b'\\'),
        keywords: &[],
        types: &[],
        nocase: false,
        vars: Vars::None,
        caps_are_types: false,
        keys: false,
        rust: false,
        powershell: false,
        decorators: false,
        comment_prefix: None,
        comment_wrap: None,
        colon_opens: false,
    }
}

const C_COMMENTS: &[(&str, &str)] = &[("/*", "*/")];

const C_KEYWORDS: &[&str] = &[
    "auto", "break", "case", "const", "continue", "default", "do", "else", "enum", "extern", "for", "goto", "if",
    "inline", "register", "restrict", "return", "sizeof", "static", "struct", "switch", "typedef", "union",
    "volatile", "while", "class", "namespace", "template", "typename", "public", "private", "protected", "virtual",
    "override", "final", "new", "delete", "this", "throw", "try", "catch", "using", "operator", "friend",
    "constexpr", "consteval", "noexcept", "nullptr", "true", "false", "static_cast", "dynamic_cast",
    "reinterpret_cast", "const_cast", "explicit", "mutable", "decltype", "co_await", "co_return", "co_yield",
    "#include", "#define", "#if", "#ifdef", "#ifndef", "#else", "#elif", "#endif", "#pragma", "#undef", "NULL",
];
const C_TYPES: &[&str] = &[
    "void", "char", "short", "int", "long", "float", "double", "signed", "unsigned", "bool", "size_t", "ssize_t",
    "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "wchar_t", "auto",
    "string", "std", "vector", "map",
];
const CS_KEYWORDS: &[&str] = &[
    "abstract", "as", "base", "break", "case", "catch", "checked", "class", "const", "continue", "default",
    "delegate", "do", "else", "enum", "event", "explicit", "extern", "false", "finally", "fixed", "for", "foreach",
    "goto", "if", "implicit", "in", "interface", "internal", "is", "lock", "namespace", "new", "null", "operator",
    "out", "override", "params", "private", "protected", "public", "readonly", "record", "ref", "return", "sealed",
    "sizeof", "stackalloc", "static", "struct", "switch", "this", "throw", "true", "try", "typeof", "unchecked",
    "unsafe", "using", "virtual", "volatile", "while", "async", "await", "var", "get", "set", "init", "where",
    "yield", "partial", "when", "with", "nameof", "required", "global",
];
const CS_TYPES: &[&str] = &[
    "bool", "byte", "sbyte", "char", "decimal", "double", "float", "int", "uint", "long", "ulong", "short",
    "ushort", "object", "string", "void", "dynamic", "nint", "nuint",
];
const JAVA_KEYWORDS: &[&str] = &[
    "abstract", "assert", "break", "case", "catch", "class", "const", "continue", "default", "do", "else", "enum",
    "extends", "final", "finally", "for", "goto", "if", "implements", "import", "instanceof", "interface",
    "native", "new", "package", "private", "protected", "public", "return", "static", "strictfp", "super",
    "switch", "synchronized", "this", "throw", "throws", "transient", "try", "volatile", "while", "true", "false",
    "null", "var", "record", "sealed", "permits", "yield",
];
const JAVA_TYPES: &[&str] = &["boolean", "byte", "char", "double", "float", "int", "long", "short", "void"];
const KOTLIN_KEYWORDS: &[&str] = &[
    "as", "break", "class", "continue", "do", "else", "false", "for", "fun", "if", "in", "interface", "is", "null",
    "object", "package", "return", "super", "this", "throw", "true", "try", "typealias", "typeof", "val", "var",
    "when", "while", "by", "catch", "constructor", "finally", "get", "import", "init", "set", "where", "abstract",
    "annotation", "companion", "const", "data", "enum", "external", "final", "infix", "inline", "inner",
    "internal", "lateinit", "open", "operator", "out", "override", "private", "protected", "public", "sealed",
    "suspend", "tailrec", "vararg", "it",
];
const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
    "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while", "yield",
];
const RUST_TYPES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "bool",
    "char", "str",
];
const GO_KEYWORDS: &[&str] = &[
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "for", "func", "go",
    "goto", "if", "import", "interface", "map", "package", "range", "return", "select", "struct", "switch", "type",
    "var", "true", "false", "nil", "iota",
];
const GO_TYPES: &[&str] = &[
    "bool", "byte", "complex64", "complex128", "error", "float32", "float64", "int", "int8", "int16", "int32",
    "int64", "rune", "string", "uint", "uint8", "uint16", "uint32", "uint64", "uintptr", "any",
];
const JS_KEYWORDS: &[&str] = &[
    "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do",
    "else", "export", "extends", "false", "finally", "for", "from", "function", "if", "import", "in", "instanceof",
    "let", "new", "null", "of", "return", "static", "super", "switch", "this", "throw", "true", "try", "typeof",
    "undefined", "var", "void", "while", "with", "yield", "get", "set", "as",
];
const TS_KEYWORDS: &[&str] = &[
    "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do",
    "else", "export", "extends", "false", "finally", "for", "from", "function", "if", "import", "in", "instanceof",
    "let", "new", "null", "of", "return", "static", "super", "switch", "this", "throw", "true", "try", "typeof",
    "undefined", "var", "void", "while", "with", "yield", "get", "set", "as", "interface", "type", "enum",
    "implements", "namespace", "declare", "abstract", "private", "protected", "public", "readonly", "keyof",
    "satisfies", "is", "infer",
];
const TS_TYPES: &[&str] = &["string", "number", "boolean", "any", "unknown", "never", "object", "symbol", "bigint"];
const PY_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
    "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal",
    "not", "or", "pass", "raise", "return", "try", "while", "with", "yield", "match", "case", "self",
];
const PY_TYPES: &[&str] = &[
    "int", "float", "str", "bool", "list", "dict", "set", "tuple", "bytes", "object", "type", "len", "print",
    "range", "open", "super", "isinstance", "enumerate", "zip", "map", "filter", "sorted", "Exception",
];
const SH_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "case", "esac", "for", "while", "until", "do", "done", "in", "function",
    "return", "exit", "break", "continue", "local", "export", "readonly", "declare", "set", "unset", "shift",
    "source", "echo", "cd", "test", "true", "false", "trap", "eval", "exec", "printf", "read",
];
const PS_KEYWORDS: &[&str] = &[
    "begin", "break", "catch", "class", "continue", "data", "do", "dynamicparam", "else", "elseif", "end", "enum",
    "exit", "filter", "finally", "for", "foreach", "from", "function", "if", "in", "param", "process", "return",
    "switch", "throw", "trap", "try", "until", "using", "while", "$true", "$false", "$null", "$_", "$this",
];
const BAT_KEYWORDS: &[&str] = &[
    "echo", "set", "if", "else", "goto", "call", "exit", "for", "in", "do", "not", "exist", "defined",
    "errorlevel", "setlocal", "endlocal", "enabledelayedexpansion", "enableextensions", "pause", "cd", "chdir",
    "shift", "start", "title", "cls", "pushd", "popd", "copy", "xcopy", "robocopy", "move", "del", "erase", "ren",
    "rename", "mkdir", "md", "rmdir", "rd", "type", "choice", "timeout", "equ", "neq", "lss", "leq", "gtr", "geq",
    "nul", "con", "@echo", "off", "on", "/b", "/a", "/p", "/i", "/f", "/d", "/l", "/r",
];
const SQL_KEYWORDS: &[&str] = &[
    "select", "from", "where", "and", "or", "not", "insert", "into", "values", "update", "set", "delete", "create",
    "table", "drop", "alter", "add", "column", "index", "view", "join", "inner", "left", "right", "outer", "full",
    "cross", "on", "as", "group", "by", "order", "having", "limit", "offset", "union", "all", "distinct", "case",
    "when", "then", "else", "end", "null", "is", "in", "between", "like", "exists", "primary", "key", "foreign",
    "references", "default", "unique", "check", "constraint", "asc", "desc", "begin", "commit", "rollback",
    "transaction", "with", "returning", "if", "true", "false", "trigger", "procedure", "function", "return",
    "declare", "cascade", "replace", "top", "count", "sum", "avg", "min", "max",
];
const SQL_TYPES: &[&str] = &[
    "int", "integer", "bigint", "smallint", "tinyint", "decimal", "numeric", "float", "real", "double", "char",
    "varchar", "nvarchar", "text", "date", "time", "datetime", "timestamp", "boolean", "bool", "blob", "serial",
    "uuid", "json", "jsonb",
];
const CSS_KEYWORDS: &[&str] = &[
    "@media", "@import", "@font-face", "@keyframes", "@supports", "@charset", "@page", "@layer", "@container",
    "!important", "inherit", "initial", "unset", "none", "auto",
];
const JSON_KEYWORDS: &[&str] = &["true", "false", "null"];

/// Every language code mode knows, in the order the language picker lists them.
pub static LANGS: &[Lang] = &[
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: C_KEYWORDS, types: C_TYPES, comment_prefix: Some("// "), ..base("C / C++", &["c", "h", "cpp", "cc", "cxx", "hpp", "hh", "hxx", "ino", "m", "mm"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: CS_KEYWORDS, types: CS_TYPES, caps_are_types: true, comment_prefix: Some("// "), ..base("C#", &["cs", "csx"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: CSS_KEYWORDS, types: &[], keys: true, comment_wrap: Some(("/* ", " */")), ..base("CSS", &["css", "scss", "less", "sass"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: GO_KEYWORDS, types: GO_TYPES, quotes: b"\"'`", multiline_strings: true, caps_are_types: false, comment_prefix: Some("// "), ..base("Go", &["go"], Kind::CLike) },
    Lang { comment_wrap: Some(("<!-- ", " -->")), ..base("HTML", &["html", "htm", "xhtml", "vue", "svelte", "php", "jsp", "asp", "aspx", "cshtml", "razor"], Kind::Markup) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: JAVA_KEYWORDS, types: JAVA_TYPES, caps_are_types: true, decorators: true, comment_prefix: Some("// "), ..base("Java", &["java", "groovy", "gradle"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: JS_KEYWORDS, quotes: b"\"'`", caps_are_types: true, decorators: true, comment_prefix: Some("// "), ..base("JavaScript", &["js", "mjs", "cjs", "jsx"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: JSON_KEYWORDS, quotes: b"\"", keys: true, comment_prefix: Some("// "), ..base("JSON", &["json", "jsonc", "json5", "geojson", "webmanifest", "ipynb", "har"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: KOTLIN_KEYWORDS, quotes: b"\"'", multiline_strings: true, caps_are_types: true, decorators: true, comment_prefix: Some("// "), ..base("Kotlin", &["kt", "kts"], Kind::CLike) },
    Lang { ..base("Markdown", &["md", "markdown", "mdown", "mkd"], Kind::Markdown) },
    Lang { line_comments: &["#"], block_comments: &[("<#", "#>")], keywords: PS_KEYWORDS, nocase: true, vars: Vars::Dollar, escape: Some(b'`'), multiline_strings: true, powershell: true, comment_prefix: Some("# "), ..base("PowerShell", &["ps1", "psm1", "psd1", "ps1xml"], Kind::CLike) },
    Lang { line_comments: &["#"], keywords: PY_KEYWORDS, types: PY_TYPES, triple: true, decorators: true, comment_prefix: Some("# "), colon_opens: true, ..base("Python", &["py", "pyw", "pyi", "pyx", "gyp", "bzl", "sconstruct"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: RUST_KEYWORDS, types: RUST_TYPES, quotes: b"\"", multiline_strings: true, caps_are_types: true, rust: true, comment_prefix: Some("// "), ..base("Rust", &["rs", "ron"], Kind::CLike) },
    Lang { line_comments: &["#"], keywords: SH_KEYWORDS, vars: Vars::Dollar, multiline_strings: true, comment_prefix: Some("# "), ..base("Shell", &["sh", "bash", "zsh", "ksh", "fish", "command", "bashrc", "zshrc", "profile", "env", "gitignore", "gitattributes", "dockerignore", "makefile", "dockerfile", "mk", "cmake"], Kind::CLike) },
    Lang { line_comments: &["--"], block_comments: C_COMMENTS, keywords: SQL_KEYWORDS, types: SQL_TYPES, nocase: true, escape: None, comment_prefix: Some("-- "), ..base("SQL", &["sql", "psql", "mysql", "sqlite"], Kind::CLike) },
    Lang { line_comments: &["//"], block_comments: C_COMMENTS, keywords: TS_KEYWORDS, types: TS_TYPES, quotes: b"\"'`", caps_are_types: true, decorators: true, comment_prefix: Some("// "), ..base("TypeScript", &["ts", "tsx", "mts", "cts"], Kind::CLike) },
    Lang { line_comments: &["#", ";"], quotes: b"\"'", triple: true, comment_prefix: Some("# "), ..base("TOML / INI", &["toml", "ini", "cfg", "conf", "properties", "editorconfig", "gitconfig", "inf", "reg", "desktop", "service", "lock"], Kind::Ini) },
    Lang { line_comments: &["REM", "::"], keywords: BAT_KEYWORDS, nocase: true, vars: Vars::Percent, escape: None, quotes: b"\"", comment_prefix: Some("REM "), ..base("Windows batch", &["bat", "cmd", "btm"], Kind::CLike) },
    Lang { comment_wrap: Some(("<!-- ", " -->")), ..base("XML", &["xml", "svg", "xsd", "xsl", "xslt", "plist", "csproj", "vbproj", "fsproj", "props", "targets", "config", "resx", "xaml", "nuspec", "manifest", "rss", "atom", "kml", "gpx", "wsdl"], Kind::Markup) },
    Lang { line_comments: &["#"], comment_prefix: Some("# "), colon_opens: true, ..base("YAML", &["yml", "yaml"], Kind::Yaml) },
    Lang { quotes: b"", escape: None, ..base("Plain text", &["txt", "text", "log", "out", "diff", "patch", "csv", "tsv"], Kind::Plain) },
];

/// The plain-text language (no colors).
pub fn plain() -> &'static Lang {
    LANGS.last().expect("plain text is listed")
}

/// The language for a file name ("build.ps1" → PowerShell, "Makefile" → Shell); None if unknown.
pub fn for_name(name: &str) -> Option<&'static Lang> {
    let lower = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
    let ext = match lower.rsplit_once('.') {
        Some((_, e)) => e.to_owned(),
        None => lower.clone(), // "makefile", "dockerfile"
    };
    LANGS.iter().find(|l| l.exts.contains(&ext.as_str()))
}

/// By name (the language picker remembers names).
pub fn by_name(name: &str) -> Option<&'static Lang> {
    LANGS.iter().find(|l| l.name == name)
}

/// Text longer than this is shown without colors (keeps typing fast in huge files).
pub const MAX_COLORED: usize = 2_000_000;

/// Colored spans of `text` (byte ranges, in order, not overlapping). Gaps are plain text.
pub fn highlight(lang: &Lang, text: &str) -> Vec<(Range<usize>, Tok)> {
    let mut out = Vec::new();
    if text.len() > MAX_COLORED {
        return out;
    }
    match lang.kind {
        Kind::Plain => {}
        Kind::CLike => clike(lang, text, 0, text.len(), &mut out),
        Kind::Markup => markup(text, &mut out),
        Kind::Markdown => markdown(text, &mut out),
        Kind::Yaml => yaml(text, &mut out),
        Kind::Ini => ini(lang, text, &mut out),
    }
    out
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn starts_with_at(s: &[u8], i: usize, pat: &str, nocase: bool) -> bool {
    let p = pat.as_bytes();
    s.len() >= i + p.len() && if nocase { s[i..i + p.len()].eq_ignore_ascii_case(p) } else { &s[i..i + p.len()] == p }
}

fn find_from(s: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    s.get(from..)?.windows(pat.len()).position(|w| w == pat).map(|p| p + from)
}

fn line_end(s: &[u8], from: usize) -> usize {
    s[from..].iter().position(|&b| b == b'\n').map_or(s.len(), |p| p + from)
}

/// Only whitespace between the line start and `i`?
fn at_line_start(s: &[u8], i: usize) -> bool {
    s[..i].iter().rev().take_while(|&&b| b != b'\n').all(|b| *b == b' ' || *b == b'\t')
}

/// End of a quoted string that starts at `i` (the quote), honoring escapes; stops at a newline
/// unless strings may span lines.
fn string_end(lang: &Lang, s: &[u8], i: usize, end: usize) -> usize {
    let q = s[i];
    let mut j = i + 1;
    while j < end {
        let b = s[j];
        if Some(b) == lang.escape && j + 1 < end {
            j += 2;
            continue;
        }
        if b == q {
            return j + 1;
        }
        if b == b'\n' && !lang.multiline_strings && q != b'`' {
            return j;
        }
        j += 1;
    }
    end
}

/// The C-like lexer over `s[start..end]` (also used for `<script>`/`<style>` and fenced blocks).
fn clike(lang: &Lang, text: &str, start: usize, end: usize, out: &mut Vec<(Range<usize>, Tok)>) {
    let s = text.as_bytes();
    let mut i = start;
    // JSON/CSS keys: a string or word followed by ':'.
    let followed_by_colon = |j: usize| {
        let mut k = j;
        while k < end && (s[k] == b' ' || s[k] == b'\t') {
            k += 1;
        }
        k < end && s[k] == b':' && !(k + 1 < end && s[k + 1] == b':')
    };
    'outer: while i < end {
        let b = s[i];
        // Line comments ("REM" only as a whole word; "::" only at a line start).
        for &lc in lang.line_comments {
            if starts_with_at(s, i, lc, lang.nocase) {
                let word_like = lc.as_bytes()[0].is_ascii_alphabetic();
                let ok = if word_like {
                    (i == 0 || !is_word(s[i - 1]) && s[i - 1] != b'%') && s.get(i + lc.len()).is_none_or(|c| !is_word(*c))
                } else if lc == "::" {
                    at_line_start(s, i)
                } else if lc == "#" && lang.vars == Vars::Dollar {
                    i == 0 || !is_word(s[i - 1]) && s[i - 1] != b'$' && s[i - 1] != b'{'
                } else {
                    true
                };
                if ok {
                    let e = line_end(s, i).min(end);
                    out.push((i..e, Tok::Comment));
                    i = e;
                    continue 'outer;
                }
            }
        }
        for &(open, close) in lang.block_comments {
            if starts_with_at(s, i, open, false) {
                let e = find_from(s, i + open.len(), close.as_bytes()).map_or(end, |p| p + close.len()).min(end);
                out.push((i..e, Tok::Comment));
                i = e;
                continue 'outer;
            }
        }
        // Batch labels (":name" at a line start).
        if lang.vars == Vars::Percent && b == b':' && at_line_start(s, i) {
            let e = line_end(s, i).min(end);
            out.push((i..e, Tok::Section));
            i = e;
            continue;
        }
        // Strings.
        if lang.triple && (starts_with_at(s, i, "\"\"\"", false) || starts_with_at(s, i, "'''", false)) {
            let q = &s[i..i + 3];
            let e = find_from(s, i + 3, q).map_or(end, |p| p + 3).min(end);
            out.push((i..e, Tok::String));
            i = e;
            continue;
        }
        if lang.rust && b == b'\'' {
            // 'x' or '\n' is a character; 'a (no closing quote right after) is a lifetime.
            let close = if s.get(i + 1) == Some(&b'\\') {
                find_from(s, i + 2, b"'").filter(|&p| p < i + 12)
            } else {
                let ch_len = text[i + 1..].chars().next().map_or(1, char::len_utf8);
                (s.get(i + 1 + ch_len) == Some(&b'\'')).then_some(i + 1 + ch_len)
            };
            if let Some(c) = close {
                out.push((i..c + 1, Tok::String));
                i = c + 1;
            } else {
                let mut e = i + 1;
                while e < end && is_word(s[e]) {
                    e += 1;
                }
                out.push((i..e, Tok::Type));
                i = e;
            }
            continue;
        }
        if lang.rust && b == b'r' && (s.get(i + 1) == Some(&b'"') || s.get(i + 1) == Some(&b'#')) && (i == 0 || !is_word(s[i - 1])) {
            // Raw strings r"…", r#"…"#.
            let hashes = s[i + 1..end].iter().take_while(|&&c| c == b'#').count();
            if s.get(i + 1 + hashes) == Some(&b'"') {
                let mut close = vec![b'"'];
                close.extend(std::iter::repeat_n(b'#', hashes));
                let e = find_from(s, i + 2 + hashes, &close).map_or(end, |p| p + close.len()).min(end);
                out.push((i..e, Tok::String));
                i = e;
                continue;
            }
        }
        if lang.quotes.contains(&b) {
            let e = string_end(lang, s, i, end);
            let tok = if lang.keys && followed_by_colon(e) { Tok::Key } else { Tok::String };
            out.push((i..e, tok));
            i = e;
            continue;
        }
        // Variables.
        match lang.vars {
            Vars::Dollar if b == b'$' && i + 1 < end => {
                let mut e = i + 1;
                if s[e] == b'{' {
                    e = s[e..end].iter().position(|&c| c == b'}' || c == b'\n').map_or(end, |p| p + e + 1);
                } else if is_word(s[e]) || s[e] == b':' {
                    while e < end && (is_word(s[e]) || s[e] == b':' && lang.powershell) {
                        e += 1;
                    }
                } else if b"?@#*!$_0123456789-".contains(&s[e]) {
                    e += 1;
                }
                if e > i + 1 {
                    let word = &text[i..e];
                    let tok = if lang.keywords.iter().any(|k| k.eq_ignore_ascii_case(word)) { Tok::Keyword } else { Tok::Variable };
                    out.push((i..e, tok));
                    i = e;
                    continue;
                }
            }
            Vars::Percent if (b == b'%' || b == b'!') && i + 1 < end => {
                let e = if b == b'%' && s[i + 1] == b'%' {
                    // %%i loop variable
                    (i + 3).min(end)
                } else if b == b'%' && (s[i + 1].is_ascii_digit() || s[i + 1] == b'~' || s[i + 1] == b'*') {
                    let mut e = i + 2;
                    while e < end && (s[e].is_ascii_alphanumeric()) && s[i + 1] == b'~' {
                        e += 1;
                    }
                    e
                } else {
                    s[i + 1..end].iter().position(|&c| c == b || c == b'\n' || c == b' ').filter(|&p| s[i + 1 + p] == b).map_or(i + 1, |p| i + p + 2)
                };
                if e > i + 1 {
                    out.push((i..e, Tok::Variable));
                    i = e;
                    continue;
                }
            }
            _ => {}
        }
        // Numbers (not the digits inside a word like "utf8").
        if (b.is_ascii_digit() || b == b'.' && s.get(i + 1).is_some_and(u8::is_ascii_digit)) && (i == 0 || !is_word(s[i - 1])) {
            let mut e = i + 1;
            while e < end && (s[e].is_ascii_alphanumeric() || s[e] == b'_' || s[e] == b'.' || (s[e] == b'-' || s[e] == b'+') && matches!(s[e - 1], b'e' | b'E') && !text[i..e].starts_with("0x")) {
                e += 1;
            }
            if lang.keys && e < end && s[e] == b'%' {
                e += 1;
            }
            out.push((i..e, Tok::Number));
            i = e;
            continue;
        }
        // CSS #hex colors and .class / #id selectors stay simple: #hex is a number.
        if lang.keys && b == b'#' && lang.name == "CSS" && s.get(i + 1).is_some_and(u8::is_ascii_hexdigit) {
            let mut e = i + 1;
            while e < end && s[e].is_ascii_alphanumeric() {
                e += 1;
            }
            out.push((i..e, Tok::Number));
            i = e;
            continue;
        }
        // Decorators / annotations / CSS at-rules.
        if (lang.decorators || lang.name == "CSS") && b == b'@' && s.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic()) {
            let mut e = i + 1;
            while e < end && (is_word(s[e]) || s[e] == b'.' || s[e] == b'-') {
                e += 1;
            }
            out.push((i..e, if lang.name == "CSS" { Tok::Keyword } else { Tok::Variable }));
            i = e;
            continue;
        }
        // PowerShell -Parameter / -eq operators.
        if lang.powershell && b == b'-' && s.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic()) && (i == 0 || !is_word(s[i - 1])) {
            let mut e = i + 1;
            while e < end && is_word(s[e]) {
                e += 1;
            }
            out.push((i..e, Tok::Type));
            i = e;
            continue;
        }
        // Words: keywords, types, calls.
        let word_start = is_word(b) || (b == b'#' && lang.name == "C / C++" && at_line_start(s, i)) || (b == b'@' && lang.vars == Vars::Percent);
        if word_start {
            let mut e = i + 1;
            let dash_words = lang.powershell || lang.name == "CSS" || lang.vars == Vars::Percent;
            while e < end && (is_word(s[e]) || dash_words && s[e] == b'-' && s.get(e + 1).is_some_and(|c| is_word(*c))) {
                e += 1;
            }
            // Batch switches like /b stay plain unless listed.
            let word = &text[i..e];
            let listed = |list: &[&str]| if lang.nocase { list.iter().any(|k| k.eq_ignore_ascii_case(word)) } else { list.contains(&word) };
            let tok = if listed(lang.keywords) {
                Some(Tok::Keyword)
            } else if listed(lang.types) {
                Some(Tok::Type)
            } else if lang.keys && followed_by_colon(e) {
                Some(Tok::Key)
            } else if lang.rust && s.get(e) == Some(&b'!') && s.get(e + 1) != Some(&b'=') {
                out.push((i..e + 1, Tok::Function));
                i = e + 1;
                continue;
            } else if lang.powershell && word.contains('-') && word.as_bytes()[0].is_ascii_uppercase() {
                Some(Tok::Function)
            } else if s.get(e) == Some(&b'(') && !b.is_ascii_digit() {
                Some(Tok::Function)
            } else if lang.caps_are_types && b.is_ascii_uppercase() && word.bytes().any(|c| c.is_ascii_lowercase()) {
                Some(Tok::Type)
            } else {
                None
            };
            if let Some(t) = tok {
                out.push((i..e, t));
            }
            i = e;
            continue;
        }
        i += 1;
    }
}

/// HTML / XML: tags, attributes, values, comments, entities; `<script>` and `<style>` contents
/// get JavaScript and CSS colors.
fn markup(text: &str, out: &mut Vec<(Range<usize>, Tok)>) {
    let s = text.as_bytes();
    let end = s.len();
    let mut i = 0;
    while i < end {
        let b = s[i];
        if b == b'<' {
            if starts_with_at(s, i, "<!--", false) {
                let e = find_from(s, i + 4, b"-->").map_or(end, |p| p + 3);
                out.push((i..e, Tok::Comment));
                i = e;
                continue;
            }
            if starts_with_at(s, i, "<![CDATA[", false) {
                let e = find_from(s, i + 9, b"]]>").map_or(end, |p| p + 3);
                out.push((i..e, Tok::String));
                i = e;
                continue;
            }
            if s.get(i + 1).is_some_and(|c| *c == b'!' || *c == b'?') {
                let e = find_from(s, i + 2, b">").map_or(end, |p| p + 1);
                out.push((i..e, Tok::Keyword));
                i = e;
                continue;
            }
            let closing = s.get(i + 1) == Some(&b'/');
            let name_start = i + 1 + closing as usize;
            if !s.get(name_start).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_' || *c >= 0x80) {
                i += 1;
                continue;
            }
            let mut e = name_start;
            while e < end && (is_word(s[e]) || matches!(s[e], b'-' | b':' | b'.')) {
                e += 1;
            }
            let tag = text[name_start..e].to_ascii_lowercase();
            out.push((i..e, Tok::Tag));
            // Attributes up to '>'.
            let mut j = e;
            while j < end && s[j] != b'>' && !(s[j] == b'<') {
                let c = s[j];
                if c == b'"' || c == b'\'' {
                    let q = find_from(s, j + 1, &[c]).map_or(end, |p| p + 1);
                    out.push((j..q, Tok::String));
                    j = q;
                } else if is_word(c) {
                    let mut k = j;
                    while k < end && (is_word(s[k]) || matches!(s[k], b'-' | b':' | b'.')) {
                        k += 1;
                    }
                    out.push((j..k, Tok::Attr));
                    j = k;
                } else if c == b'/' && s.get(j + 1) == Some(&b'>') {
                    out.push((j..j + 1, Tok::Tag));
                    j += 1;
                } else {
                    j += 1;
                }
            }
            if j < end && s[j] == b'>' {
                out.push((j..j + 1, Tok::Tag));
                j += 1;
            }
            i = j;
            // Embedded script / style.
            if !closing && (tag == "script" || tag == "style") && s[i.saturating_sub(2)..i] != *b"/>" {
                let close = format!("</{tag}");
                let lower = text[i..].to_ascii_lowercase();
                let stop = lower.find(&close).map_or(end, |p| p + i);
                let lang = by_name(if tag == "script" { "JavaScript" } else { "CSS" }).expect("listed");
                clike(lang, text, i, stop, out);
                i = stop;
            }
            continue;
        }
        if b == b'&' {
            if let Some(p) = s[i + 1..end.min(i + 12)].iter().position(|&c| c == b';') {
                if s[i + 1..i + 1 + p].iter().all(|c| c.is_ascii_alphanumeric() || *c == b'#') && p > 0 {
                    out.push((i..i + p + 2, Tok::Number));
                    i += p + 2;
                    continue;
                }
            }
        }
        i += 1;
    }
}

/// Markdown: headings, quotes, list markers, `code`, fenced code blocks (colored in their
/// language when it is named), links and **emphasis**.
fn markdown(text: &str, out: &mut Vec<(Range<usize>, Tok)>) {
    let s = text.as_bytes();
    let mut i = 0;
    while i < s.len() {
        let le = line_end(s, i);
        let line = &text[i..le];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fence = &trimmed[..3];
            let info = trimmed[3..].trim().split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            out.push((i..le, Tok::Keyword));
            let body = (le + 1).min(s.len());
            // Closing fence.
            let mut j = body;
            let mut close = s.len();
            while j < s.len() {
                let je = line_end(s, j);
                if text[j..je].trim_start().starts_with(fence) {
                    close = j;
                    break;
                }
                j = je + 1;
            }
            match LANGS.iter().find(|l| l.exts.contains(&info.as_str()) || l.name.eq_ignore_ascii_case(&info)).filter(|l| l.kind == Kind::CLike) {
                Some(lang) => clike(lang, text, body, close, out),
                None if close > body => out.push((body..close, Tok::String)),
                None => {}
            }
            if close < s.len() {
                let ce = line_end(s, close);
                out.push((close..ce, Tok::Keyword));
                i = ce + 1;
            } else {
                i = s.len();
            }
            continue;
        }
        if trimmed.starts_with('#') {
            out.push((i..le, Tok::Heading));
            i = le + 1;
            continue;
        }
        if trimmed.starts_with('>') {
            out.push((i..le, Tok::Comment));
            i = le + 1;
            continue;
        }
        let mut k = i + indent;
        // List markers.
        let t = trimmed.as_bytes();
        if t.len() >= 2 && matches!(t[0], b'-' | b'*' | b'+') && t[1] == b' ' {
            out.push((k..k + 1, Tok::Keyword));
            k += 2;
        } else {
            let digits = t.iter().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 && t.get(digits).is_some_and(|c| *c == b'.' || *c == b')') && t.get(digits + 1) == Some(&b' ') {
                out.push((k..k + digits + 1, Tok::Keyword));
                k += digits + 2;
            }
        }
        // Inline: `code`, **strong**, [link](url).
        while k < le {
            let c = s[k];
            if c == b'`' {
                if let Some(p) = find_from(&s[..le], k + 1, b"`") {
                    out.push((k..p + 1, Tok::String));
                    k = p + 1;
                    continue;
                }
            }
            if (c == b'*' || c == b'_') && s.get(k + 1) == Some(&c) {
                if let Some(p) = find_from(&s[..le], k + 2, &[c, c]) {
                    out.push((k..p + 2, Tok::Type));
                    k = p + 2;
                    continue;
                }
            }
            if c == b'[' {
                if let Some(p) = find_from(&s[..le], k + 1, b"](") {
                    if let Some(q) = find_from(&s[..le], p + 2, b")") {
                        out.push((k..p + 1, Tok::Attr));
                        out.push((p + 1..q + 1, Tok::Variable));
                        k = q + 1;
                        continue;
                    }
                }
            }
            k += 1;
        }
        i = le + 1;
    }
}

/// YAML: comments, keys, list dashes, strings, numbers and true/false/null, anchors.
fn yaml(text: &str, out: &mut Vec<(Range<usize>, Tok)>) {
    let s = text.as_bytes();
    let mut i = 0;
    while i < s.len() {
        let le = line_end(s, i);
        let line = &text[i..le];
        let mut k = i + (line.len() - line.trim_start().len());
        if text[k..le].starts_with("---") || text[k..le].starts_with("...") {
            out.push((k..le, Tok::Keyword));
            i = le + 1;
            continue;
        }
        while k + 1 < le && s[k] == b'-' && s[k + 1] == b' ' {
            out.push((k..k + 1, Tok::Keyword));
            k += 2;
            while k < le && s[k] == b' ' {
                k += 1;
            }
        }
        // key:
        let mut j = k;
        let mut quoted = false;
        if j < le && (s[j] == b'"' || s[j] == b'\'') {
            let q = s[j];
            j = find_from(&s[..le], j + 1, &[q]).map_or(le, |p| p + 1);
            quoted = true;
        } else {
            while j < le && s[j] != b':' && s[j] != b'#' {
                j += 1;
            }
        }
        if j < le && s[j] == b':' && (j + 1 == le || s[j + 1] == b' ' || s[j + 1] == b'\r') && j > k && s[k] != b'#' {
            out.push((k..j, Tok::Key));
            k = j + 1;
        } else if quoted {
            // a quoted list item, handled below as a value
        }
        // value
        while k < le {
            let c = s[k];
            if c == b'#' && (k == i || s[k - 1] == b' ' || s[k - 1] == b'\t') {
                out.push((k..le, Tok::Comment));
                break;
            }
            if c == b'"' || c == b'\'' {
                let e = find_from(&s[..le], k + 1, &[c]).map_or(le, |p| p + 1);
                out.push((k..e, Tok::String));
                k = e;
                continue;
            }
            if (c == b'&' || c == b'*' || c == b'!') && s.get(k + 1).is_some_and(|c| is_word(*c)) && (k == i || s[k - 1] == b' ') {
                let mut e = k + 1;
                while e < le && !matches!(s[e], b' ' | b'\r') {
                    e += 1;
                }
                out.push((k..e, Tok::Variable));
                k = e;
                continue;
            }
            if c != b' ' && c != b'\t' {
                // A bare scalar up to a comment.
                let mut e = k;
                while e < le && !(s[e] == b'#' && (s[e - 1] == b' ' || s[e - 1] == b'\t')) {
                    e += 1;
                }
                let word = text[k..e].trim_end();
                let lower = word.to_ascii_lowercase();
                let tok = if matches!(lower.as_str(), "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "~") {
                    Some(Tok::Keyword)
                } else if word.parse::<f64>().is_ok() || word.starts_with("0x") {
                    Some(Tok::Number)
                } else if word == "|" || word == ">" || word == "|-" || word == ">-" {
                    Some(Tok::Keyword)
                } else {
                    None
                };
                if let Some(t) = tok {
                    out.push((k..k + word.len(), t));
                }
                k = e;
                continue;
            }
            k += 1;
        }
        i = le + 1;
    }
}

/// INI / TOML / .properties: [sections], key = value, comments, strings, numbers.
fn ini(lang: &Lang, text: &str, out: &mut Vec<(Range<usize>, Tok)>) {
    let s = text.as_bytes();
    let mut i = 0;
    while i < s.len() {
        let le = line_end(s, i);
        let line = &text[i..le];
        let k = i + (line.len() - line.trim_start().len());
        let first = s.get(k).copied().unwrap_or(b'\n');
        if first == b';' || first == b'#' {
            out.push((k..le, Tok::Comment));
            i = le + 1;
            continue;
        }
        if first == b'[' {
            let e = text[k..le].rfind(']').map_or(le, |p| k + p + 1);
            out.push((k..e, Tok::Section));
            i = le + 1;
            continue;
        }
        // key = value / key: value
        let sep = text[k..le].find(['=', ':']).map(|p| k + p);
        let mut v = k;
        if let Some(p) = sep {
            let key_end = text[k..p].trim_end().len() + k;
            if key_end > k {
                out.push((k..key_end, Tok::Key));
            }
            v = p + 1;
        }
        while v < le {
            let c = s[v];
            if c == b'#' && (s[v - 1] == b' ' || s[v - 1] == b'\t') {
                out.push((v..le, Tok::Comment));
                break;
            }
            if lang.triple && (starts_with_at(s, v, "\"\"\"", false) || starts_with_at(s, v, "'''", false)) {
                let q = &s[v..v + 3];
                let e = find_from(s, v + 3, q).map_or(s.len(), |p| p + 3);
                out.push((v..e, Tok::String));
                // A multi-line string may end on a later line.
                if e > le {
                    i = e;
                    v = usize::MAX;
                    break;
                }
                v = e;
                continue;
            }
            if c == b'"' || c == b'\'' {
                let e = string_end(lang, s, v, le);
                out.push((v..e, Tok::String));
                v = e;
                continue;
            }
            if (c.is_ascii_digit() || c == b'-' || c == b'+') && !is_word(s[v - 1]) {
                let mut e = v + 1;
                while e < le && (s[e].is_ascii_alphanumeric() || matches!(s[e], b'.' | b'_' | b':' | b'-')) {
                    e += 1;
                }
                if text[v..e].bytes().any(|c| c.is_ascii_digit()) {
                    out.push((v..e, Tok::Number));
                }
                v = e;
                continue;
            }
            if is_word(c) {
                let mut e = v;
                while e < le && is_word(s[e]) {
                    e += 1;
                }
                if matches!(&text[v..e], "true" | "false") && sep.is_some() {
                    out.push((v..e, Tok::Keyword));
                }
                v = e;
                continue;
            }
            v += 1;
        }
        if v == usize::MAX {
            continue;
        }
        i = le + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lang: &str, text: &str) -> Vec<(String, Tok)> {
        let l = by_name(lang).unwrap();
        highlight(l, text).into_iter().map(|(r, t)| (text[r].to_owned(), t)).collect()
    }

    #[test]
    fn languages_are_found_by_name() {
        assert_eq!(for_name("a/b/build.ps1").unwrap().name, "PowerShell");
        assert_eq!(for_name("Makefile").unwrap().name, "Shell");
        assert_eq!(for_name("x.JSON").unwrap().name, "JSON");
        assert_eq!(for_name("run.cmd").unwrap().name, "Windows batch");
        assert!(for_name("letter.docx").is_none());
    }

    #[test]
    fn json_keys_strings_numbers() {
        let k = kinds("JSON", r#"{"name": "Slate", "n": -1.5e3, "ok": true}"#);
        assert!(k.contains(&("\"name\"".into(), Tok::Key)));
        assert!(k.contains(&("\"Slate\"".into(), Tok::String)));
        assert!(k.contains(&("1.5e3".into(), Tok::Number)));
        assert!(k.contains(&("true".into(), Tok::Keyword)));
    }

    #[test]
    fn python_comments_triple_strings_decorators() {
        let k = kinds("Python", "@dataclass\ndef f(x):  # hi\n    \"\"\"doc\nmore\"\"\"\n    return len(x)\n");
        assert!(k.contains(&("@dataclass".into(), Tok::Variable)));
        assert!(k.contains(&("def".into(), Tok::Keyword)));
        assert!(k.contains(&("# hi".into(), Tok::Comment)));
        assert!(k.contains(&("\"\"\"doc\nmore\"\"\"".into(), Tok::String)));
        assert!(k.contains(&("len".into(), Tok::Type)));
    }

    #[test]
    fn batch_comments_labels_variables() {
        let k = kinds("Windows batch", "@echo off\nREM note\n:: also\n:loop\nset X=%PATH%\nfor %%i in (*) do echo %%i\n");
        assert!(k.contains(&("REM note".into(), Tok::Comment)));
        assert!(k.contains(&(":: also".into(), Tok::Comment)));
        assert!(k.contains(&(":loop".into(), Tok::Section)));
        assert!(k.contains(&("%PATH%".into(), Tok::Variable)));
        assert!(k.contains(&("%%i".into(), Tok::Variable)));
        assert!(k.contains(&("@echo".into(), Tok::Keyword)));
    }

    #[test]
    fn powershell_variables_commands_parameters() {
        let k = kinds("PowerShell", "<# block #>\n$files = Get-ChildItem -Path $env:TEMP # c\nif ($files.Count -gt 0) { }\n");
        assert!(k.contains(&("<# block #>".into(), Tok::Comment)));
        assert!(k.contains(&("$files".into(), Tok::Variable)));
        assert!(k.contains(&("Get-ChildItem".into(), Tok::Function)));
        assert!(k.contains(&("-Path".into(), Tok::Type)));
        assert!(k.contains(&("$env:TEMP".into(), Tok::Variable)));
        assert!(k.contains(&("if".into(), Tok::Keyword)));
    }

    #[test]
    fn rust_lifetimes_chars_macros() {
        let k = kinds("Rust", "fn f<'a>(s: &'a str) -> char { println!(\"x\"); 'z' }");
        assert!(k.contains(&("'a".into(), Tok::Type)));
        assert!(k.contains(&("'z'".into(), Tok::String)));
        assert!(k.contains(&("println!".into(), Tok::Function)));
    }

    #[test]
    fn html_tags_attributes_and_script() {
        let k = kinds("HTML", "<!-- c --><a href=\"x\">t &amp; u</a><script>let n = 1;</script>");
        assert!(k.contains(&("<!-- c -->".into(), Tok::Comment)));
        assert!(k.contains(&("<a".into(), Tok::Tag)));
        assert!(k.contains(&("href".into(), Tok::Attr)));
        assert!(k.contains(&("\"x\"".into(), Tok::String)));
        assert!(k.contains(&("&amp;".into(), Tok::Number)));
        assert!(k.contains(&("let".into(), Tok::Keyword)));
    }

    #[test]
    fn yaml_ini_markdown() {
        let y = kinds("YAML", "name: app # c\nlist:\n  - 3\n  - \"s\"\n");
        assert!(y.contains(&("name".into(), Tok::Key)));
        assert!(y.contains(&("# c".into(), Tok::Comment)));
        assert!(y.contains(&("3".into(), Tok::Number)));
        let i = kinds("TOML / INI", "[server]\nport = 8080\n; c\nname = \"x\"\n");
        assert!(i.contains(&("[server]".into(), Tok::Section)));
        assert!(i.contains(&("port".into(), Tok::Key)));
        assert!(i.contains(&("8080".into(), Tok::Number)));
        let m = kinds("Markdown", "# Title\n- item `code`\n```json\n{\"a\": 1}\n```\n");
        assert!(m.contains(&("# Title".into(), Tok::Heading)));
        assert!(m.contains(&("`code`".into(), Tok::String)));
        assert!(m.contains(&("\"a\"".into(), Tok::Key)));
    }

    #[test]
    fn spans_are_ordered_and_on_char_boundaries() {
        let text = "// héllo\nlet s = \"ünï\"; /* ✓ */ x = 'é';\n";
        for lang in LANGS {
            let spans = highlight(lang, text);
            let mut last = 0;
            for (r, _) in spans {
                assert!(r.start >= last, "{}: overlap", lang.name);
                assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end), "{}: split char", lang.name);
                last = r.end;
            }
        }
    }
}
