//! A streaming, line-oriented index of declarations. Only names leave the scanner.
use super::{
    NativeToolContext, NativeToolError as Error, NativeToolKind, NativeToolResult, NativeTools,
    OperationClass, PermissionAction, PermissionOperation, lock_parent, read_line_limited,
};
use std::{
    collections::VecDeque,
    io::{BufReader, Read},
    path::Path,
};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LINE: usize = 16 * 1024;
const MAX_NAME: usize = 160;
const MAX_SYMBOLS: u64 = 500;

impl NativeTools {
    pub fn symbol_outline(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        max_symbols: u64,
    ) -> Result<NativeToolResult, Error> {
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        if !(1..=MAX_SYMBOLS).contains(&max_symbols) {
            return Err(Error::InvalidInput("max_symbols must be between 1 and 500"));
        }
        let path = self.inspection_path(path, false)?;
        let language = Language::for_path(&path)?;
        let _parent = lock_parent(&path)?;
        if !path.is_file() {
            return Err(Error::InvalidInput(
                "symbol_outline requires a regular file",
            ));
        }
        let kind = NativeToolKind::SymbolOutline;
        let operation = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![path.to_owned()],
            false,
            context.bind(kind, &max_symbols.to_le_bytes()),
        );
        let decision = self.evaluate(context, &operation)?;
        if decision.action != PermissionAction::Allow {
            return self.handle_decision(
                context,
                decision,
                kind,
                &path,
                &[format!("max_symbols={max_symbols}")],
            );
        }
        let file = self.open_verified_read(&path)?;
        if self.evaluate(context, &operation)? != decision {
            return Err(Error::TargetChanged);
        }
        self.consume_approval_if_required(context, decision.operation_fingerprint)?;
        let mut input = BufReader::new(file.take(MAX_BYTES + 1));
        let mut scanner = Scanner::new(language);
        let mut line = Vec::new();
        let mut output = String::from("line\tkind\tname\tlevel\n");
        let mut count = 0;
        let mut truncated = false;
        for number in 1.. {
            context.check_active()?;
            line.clear();
            let (read, oversized) = read_line_limited(&mut input, &mut line, MAX_LINE)?;
            if read == 0 {
                break;
            }
            if input.get_ref().limit() == 0 && input.buffer().is_empty() {
                truncated = true;
                break;
            }
            if oversized {
                // We cannot infer the following lexical state across a missing line.
                truncated = true;
                break;
            }
            let text = std::str::from_utf8(&line)
                .ok()
                .filter(|s| !s.contains('\0'))
                .ok_or(Error::InvalidInput("symbol_outline requires UTF-8 text"))?;
            let text = text
                .trim_end_matches(['\r', '\n'])
                .trim_start_matches('\u{feff}');
            let Some(symbol) = scanner.scan(number, text) else {
                continue;
            };
            if count == max_symbols {
                truncated = true;
                break;
            }
            let Symbol {
                line,
                kind,
                name,
                level,
            } = symbol;
            let name = crate::stop_hook::redact_line(&name);
            let end = name.floor_char_boundary(MAX_NAME);
            truncated |= end < name.len();
            let name = name[..end].replace(char::is_control, " ");
            output.push_str(&format!("{line}\t{kind}\t{name}\t{level}\n"));
            count += 1;
        }
        context.check_active()?;
        output.push_str(&format!(
            "[symbol_outline symbols={count} truncated={truncated}]"
        ));
        Ok(NativeToolResult::Completed {
            output,
            snapshot_id: None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Rust,
    Dart,
    Script,
    Python,
    Cpp,
    Go,
    Java,
    Kotlin,
    CSharp,
    Swift,
    Shell,
    Markdown,
}

impl Language {
    fn for_path(path: &Path) -> Result<Self, Error> {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        Ok(match ext.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "dart" => Self::Dart,
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => Self::Script,
            "py" | "pyi" => Self::Python,
            "c" | "h" | "cc" | "cpp" | "hpp" | "cxx" | "hxx" => Self::Cpp,
            "go" => Self::Go,
            "java" => Self::Java,
            "kt" | "kts" => Self::Kotlin,
            "cs" => Self::CSharp,
            "swift" => Self::Swift,
            "sh" | "bash" | "zsh" => Self::Shell,
            "md" | "markdown" => Self::Markdown,
            _ => return Err(Error::InvalidInput("unsupported symbol_outline file type")),
        })
    }
}

struct Symbol {
    line: usize,
    kind: &'static str,
    name: String,
    level: usize,
}

#[derive(Clone, Copy)]
enum Literal {
    Escaped(&'static str),
    Raw(&'static str),
    Hashed(&'static str, usize),
    Quotes(usize),
}

impl Literal {
    fn open(language: Language, text: &str) -> Option<(Self, usize)> {
        const TRIPLE: &str = "\"\"\"";
        Some(match language {
            Language::Rust if text.starts_with('r') => {
                let rest = text[1..].trim_start_matches('#');
                rest.strip_prefix('"')?;
                let hashes = text.len() - rest.len() - 1;
                (Self::Hashed("\"", hashes), hashes + 2)
            }
            Language::Swift if text.starts_with('#') => {
                let rest = text.trim_start_matches('#');
                rest.strip_prefix('"')?;
                let hashes = text.len() - rest.len();
                let end = if rest.starts_with(TRIPLE) {
                    TRIPLE
                } else {
                    "\""
                };
                (Self::Hashed(end, hashes), hashes + end.len())
            }
            Language::CSharp if text.starts_with("@\"") => (Self::Raw("\""), 2),
            Language::CSharp if text.starts_with("@$\"") => (Self::Raw("\""), 3),
            Language::CSharp if text.starts_with(TRIPLE) => {
                let n = text.len() - text.trim_start_matches('"').len();
                (Self::Quotes(n), n)
            }
            Language::Dart | Language::Python | Language::Java | Language::Swift
                if text.starts_with(TRIPLE) =>
            {
                (Self::Escaped(TRIPLE), 3)
            }
            Language::Dart | Language::Python if text.starts_with("'''") => {
                (Self::Escaped("'''"), 3)
            }
            Language::Kotlin if text.starts_with(TRIPLE) => (Self::Raw(TRIPLE), 3),
            Language::Rust if text.starts_with('"') => (Self::Escaped("\""), 1),
            Language::Go if text.starts_with('`') => (Self::Raw("`"), 1),
            Language::Script if text.starts_with('`') => (Self::Escaped("`"), 1),
            _ => return None,
        })
    }

    fn closing_len(self, text: &str) -> Option<usize> {
        match self {
            Self::Escaped(end) | Self::Raw(end) => text.starts_with(end).then_some(end.len()),
            Self::Hashed(end, hashes) => text
                .strip_prefix(end)?
                .as_bytes()
                .get(..hashes)?
                .iter()
                .all(|&byte| byte == b'#')
                .then_some(hashes + end.len()),
            Self::Quotes(n) => text
                .as_bytes()
                .get(..n)?
                .iter()
                .all(|&b| b == b'"')
                .then_some(n),
        }
    }
}

struct Scanner {
    language: Language,
    comments: usize,
    multiline: Option<Literal>,
    fence: Option<(char, usize)>,
    braces: usize,
    indents: Vec<usize>,
    pending: Option<Symbol>,
    go_group: Option<(&'static str, usize)>,
    owners: Vec<(usize, String)>,
    pending_owner: Option<String>,
    heredocs: VecDeque<(String, bool)>,
    arithmetic_depth: usize,
}

impl Scanner {
    fn new(language: Language) -> Self {
        Self {
            language,
            comments: 0,
            multiline: None,
            fence: None,
            braces: 0,
            indents: Vec::new(),
            pending: None,
            go_group: None,
            owners: Vec::new(),
            pending_owner: None,
            heredocs: VecDeque::new(),
            arithmetic_depth: 0,
        }
    }

    fn scan(&mut self, line: usize, raw: &str) -> Option<Symbol> {
        if self.language == Language::Markdown {
            return self.heading(line, raw);
        }
        let code = self.code(raw);
        let text = code.trim();
        if text.is_empty() {
            return None;
        }
        let mut level = self.braces;
        if self.language == Language::Python {
            let indent = raw
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .fold(0, |n, b| if b == b'\t' { n + 8 - n % 8 } else { n + 1 });
            while self
                .indents
                .last()
                .is_some_and(|&previous| previous >= indent)
            {
                self.indents.pop();
            }
            level = self.indents.len();
            self.indents.push(indent);
        } else {
            for byte in text.bytes() {
                match byte {
                    b'{' => self.braces += 1,
                    b'}' => self.braces = self.braces.saturating_sub(1),
                    _ => (),
                }
            }
        }
        // A function or property body may start on the next line.
        if let Some(pending) = self.pending.take()
            && (text.starts_with('{')
                || text.starts_with("=>")
                || (matches!(self.language, Language::Cpp | Language::Dart)
                    && text.starts_with('=')))
        {
            return Some(pending);
        }
        let (kind, name) = match self.language {
            Language::Rust => rust(text),
            Language::Python => match after(text, "async") {
                Some(rest) => Some(("async def", identifier(after(rest, "def")?)?)),
                None => named(text, &["class", "def"]),
            },
            Language::Script => script(text),
            Language::Dart => dart(text),
            Language::Cpp => cpp(text),
            Language::Go => self.go(text, level),
            Language::Java | Language::CSharp => self.managed(text, level),
            Language::Kotlin => kotlin(text),
            Language::Swift => swift(text),
            Language::Shell => shell(text),
            Language::Markdown => unreachable!(),
        }?;
        let symbol = Symbol {
            line,
            kind,
            name: name.to_owned(),
            level,
        };
        let needs_body = match self.language {
            Language::Cpp | Language::Dart => kind == "function",
            Language::Shell => after(text, "function").is_none(),
            Language::CSharp => kind == "property",
            _ => false,
        };
        if needs_body && !text.contains('{') && !text.contains("=>") {
            self.pending = Some(symbol);
            return None;
        }
        Some(symbol)
    }

    fn heredoc<'a>(&mut self, s: &'a str) -> &'a str {
        let tabs = s.starts_with('-');
        let word = s.strip_prefix('-').unwrap_or(s).trim_start();
        let mut chars = word.chars();
        let mut quote = None;
        let mut delimiter = String::new();
        while let Some(c) = chars.as_str().chars().next() {
            if quote.is_none() && (shell_separator(c) || matches!(c, '<' | '>')) {
                break;
            }
            chars.next();
            if quote == Some(c) {
                quote = None;
            } else if quote.is_none() && matches!(c, '"' | '\'') {
                quote = Some(c);
            } else if c == '\\' && quote != Some('\'') {
                if quote == Some('"') && !chars.as_str().starts_with(['$', '"', '\\', '\u{60}']) {
                    delimiter.push(c);
                } else {
                    delimiter.extend(chars.next());
                }
            } else {
                delimiter.push(c);
            }
        }
        if chars.as_str().len() < word.len() {
            self.heredocs.push_back((delimiter, tabs));
        }
        chars.as_str()
    }

    fn go<'a>(&mut self, s: &'a str, level: usize) -> Option<Declaration<'a>> {
        let (kind, rest, depth) = if let Some((kind, depth)) = self.go_group {
            (kind, s, depth)
        } else {
            if level != 0 {
                return None;
            }
            if let Some(rest) = after(s, "func") {
                let rest = skip_group(rest, '(', ')')?;
                return Some(("func", identifier(rest)?));
            }
            let kind = ["package", "const", "var", "type"]
                .into_iter()
                .find(|kind| after(s, kind).is_some())?;
            let rest = after(s, kind)?;
            if let Some(body) = rest.strip_prefix('(') {
                (kind, body.trim_start(), 1)
            } else {
                (kind, rest, 0)
            }
        };
        if depth > 0 {
            // A multiline initializer inside a group may have its own
            // parentheses. Its arguments are not new declarations.
            let next = rest.bytes().fold(depth, |n, b| match b {
                b'(' => n + 1,
                b')' => n.saturating_sub(1),
                _ => n,
            });
            self.go_group = (next > 0).then_some((kind, next));
            if depth > 1 || level > 0 {
                return None;
            }
        }
        let name = identifier(rest)?;
        if kind == "type" {
            let tail = skip_group(rest[name.len()..].trim_start(), '[', ']')?;
            for form in ["struct", "interface"] {
                if after(tail, form).is_some() {
                    return Some((form, name));
                }
            }
        }
        Some((kind, name))
    }

    // Java and C# constructors have no return type. Match them against
    // the enclosing type, and ignore calls inside method/property bodies.
    fn managed<'a>(&mut self, text: &'a str, level: usize) -> Option<Declaration<'a>> {
        while self.owners.last().is_some_and(|(depth, _)| *depth > level) {
            self.owners.pop();
        }
        if let Some(name) = self.pending_owner.take() {
            if self.braces > level {
                self.owners.push((level + 1, name));
            } else if !text.contains([';', '{']) {
                self.pending_owner = Some(name);
            }
            return None;
        }
        let cs = self.language == Language::CSharp;
        // Java annotations can occur between modifiers and type parameters.
        let mut s = text;
        let mut can_be_constructor = true;
        loop {
            let rest = skip(
                decorated(s, cs)?,
                &[
                    "public",
                    "private",
                    "protected",
                    "internal",
                    "static",
                    "final",
                    "abstract",
                    "sealed",
                    "non-sealed",
                    "strictfp",
                    "synchronized",
                    "native",
                    "default",
                    "partial",
                    "virtual",
                    "override",
                    "readonly",
                    "async",
                    "unsafe",
                    "extern",
                    "file",
                ],
            );
            let rest = if cs {
                // None of these may modify a constructor. In particular,
                // a wrapped field initializer can begin with "new Owner()".
                let next = skip(rest, &["new", "ref", "required"]);
                if next.len() != rest.len() {
                    can_be_constructor = false;
                }
                next
            } else {
                rest
            };
            if rest.len() == s.len() {
                break;
            }
            s = rest;
        }
        if cs && let Some(namespace) = after(s, "namespace") {
            return Some(("namespace", qualified(namespace)?));
        }
        let declaration = if let Some(rest) = after(s, "record") {
            Some(("record", identifier(skip(rest, &["class", "struct"]))?))
        } else {
            named(s, &["class", "struct", "interface", "enum"])
        };
        if let Some((kind, name)) = declaration {
            if self.braces > level {
                self.owners.push((level + 1, name.to_owned()));
            } else if !s.contains([';', '{']) {
                self.pending_owner = Some(name.to_owned());
            }
            return Some((kind, name));
        }
        let owner = self.owners.last();
        if owner.is_some_and(|(depth, _)| *depth != level) {
            return None;
        }
        let constructor = owner
            .filter(|_| can_be_constructor)
            .map(|(_, name)| name.as_str());
        member(s, constructor, cs)
    }

    fn heading(&mut self, line: usize, raw: &str) -> Option<Symbol> {
        let text = raw.trim_start_matches(' ');
        if raw.len() - text.len() > 3 {
            return None;
        }
        if let Some((marker, length)) = self.fence {
            let rest = text.trim_start_matches(marker);
            if text.len() - rest.len() >= length && rest.trim().is_empty() {
                self.fence = None;
            }
            return None;
        }
        let first = text.chars().next()?;
        if matches!(first, '~' | '`') {
            let length = text.len() - text.trim_start_matches(first).len();
            if length >= 3 {
                self.fence = Some((first, length));
            }
            return None;
        }
        let rest = text.trim_start_matches('#');
        let depth = text.len() - rest.len();
        if !(1..=4).contains(&depth) || !rest.starts_with([' ', '\t']) {
            return None;
        }
        let title = rest.trim();
        let bare = title.trim_end_matches('#');
        let name = if bare.ends_with([' ', '\t']) {
            bare.trim_end()
        } else {
            title
        };
        (!name.is_empty()).then(|| Symbol {
            line,
            kind: "heading",
            name: name.to_owned(),
            level: depth - 1,
        })
    }

    fn skip_literal<'a>(&mut self, mut text: &'a str) -> Option<&'a str> {
        let literal = self.multiline?;
        if self.language == Language::CSharp
            && matches!(literal, Literal::Raw("\""))
            && text.starts_with("\"\"")
        {
            text = &text[2..];
        } else if let Some(len) = literal.closing_len(text) {
            self.multiline = None;
            text = &text[len..];
        } else if matches!(literal, Literal::Escaped(_)) && text.starts_with('\\') {
            text = skip_char(&text[1..]);
        } else if matches!(literal, Literal::Quotes(_)) && text.starts_with('"') {
            text = text.trim_start_matches('"');
        } else {
            text = skip_char(text);
        }
        Some(text)
    }

    fn shell_code(&mut self, mut text: &str) -> String {
        if let Some((delimiter, tabs)) = self.heredocs.front() {
            if *tabs {
                text = text.trim_start_matches('\t');
            }
            if text == delimiter {
                self.heredocs.pop_front();
            }
            return String::new();
        }
        let mut out = String::with_capacity(text.len());
        while !text.is_empty() {
            if let Some(rest) = self.skip_literal(text) {
                text = rest;
                continue;
            }
            let boundary = out.is_empty() || out.ends_with(shell_separator);
            if boundary && text.starts_with('#') {
                break;
            }
            if let Some(rest) = text.strip_prefix("$'") {
                // ANSI-C quoting allows an escaped apostrophe.
                self.multiline = Some(Literal::Escaped("'"));
                out.push('_');
                text = rest;
            } else if text.starts_with("<<<") {
                text = &text[3..];
                out.push(' ');
            } else if self.arithmetic_depth == 0
                && let Some(rest) = text.strip_prefix("<<")
            {
                text = self.heredoc(rest);
                out.push('_');
            } else if self.arithmetic_depth == 0 && text.starts_with("((") {
                // A shift in a multiline arithmetic expression is not a heredoc.
                self.arithmetic_depth = 2;
                out.push('_');
                text = &text[2..];
            } else if let Some(c) = text.chars().next() {
                text = &text[c.len_utf8()..];
                match c {
                    '\'' | '"' | '`' => {
                        self.multiline = Some(match c {
                            '\'' => Literal::Raw("'"),
                            '"' => Literal::Escaped("\""),
                            _ => Literal::Escaped("`"),
                        });
                        out.push('_');
                    }
                    '\\' => {
                        text = skip_char(text);
                        out.push('_');
                    }
                    _ if self.arithmetic_depth > 0 => {
                        match c {
                            '(' => self.arithmetic_depth += 1,
                            ')' => self.arithmetic_depth -= 1,
                            _ => (),
                        }
                        out.push('_');
                    }
                    // Only standalone braces are shell group delimiters.
                    '{' | '}'
                        if !boundary
                            || (!text.is_empty() && !text.starts_with(shell_separator)) =>
                    {
                        out.push('_')
                    }
                    _ => out.push(c),
                }
            }
        }
        out
    }

    // Mask strings and comments before counting braces or matching keywords.
    fn code(&mut self, mut text: &str) -> String {
        if self.language == Language::Shell {
            return self.shell_code(text);
        }
        let mut out = String::with_capacity(text.len());
        let python = self.language == Language::Python;
        while !text.is_empty() {
            if let Some(rest) = self.skip_literal(text) {
                text = rest;
            } else if self.comments > 0 {
                if let Some(rest) = text.strip_prefix("*/") {
                    self.comments -= 1;
                    text = rest;
                } else if matches!(
                    self.language,
                    Language::Rust | Language::Dart | Language::Kotlin | Language::Swift
                ) && let Some(rest) = text.strip_prefix("/*")
                {
                    self.comments += 1;
                    text = rest;
                } else {
                    text = skip_char(text);
                }
            } else if (python && text.starts_with('#')) || (!python && text.starts_with("//")) {
                break;
            } else if !python && text.starts_with("/*") {
                self.comments = 1;
                out.push(' ');
                text = &text[2..];
            } else if let Some((literal, len)) = Literal::open(self.language, text) {
                self.multiline = Some(literal);
                text = &text[len..];
                out.push(' ');
            } else if self.language == Language::Swift && text.starts_with('#') {
                // A directive, not the start of a raw string.
                out.push('#');
                text = text.trim_start_matches('#');
            } else {
                let mut chars = text.chars();
                let Some(c) = chars.next() else { break };
                text = chars.as_str();
                if c == '\''
                    && self.language == Language::Rust
                    && text.starts_with(ident_char)
                    && !skip_char(text).starts_with('\'')
                {
                    out.push(c); // lifetime
                } else if matches!(c, '\'' | '"') {
                    while let Some(next) = chars.next() {
                        if next == c {
                            break;
                        }
                        if next == '\\' {
                            chars.next();
                        }
                    }
                    text = chars.as_str();
                    out.push(' ');
                } else {
                    out.push(c);
                }
            }
        }
        out
    }
}

fn skip_char(s: &str) -> &str {
    let mut chars = s.chars();
    chars.next();
    chars.as_str()
}

type Declaration<'a> = (&'static str, &'a str);

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

fn identifier(s: &str) -> Option<&str> {
    let end = s.find(|c| !ident_char(c)).unwrap_or(s.len());
    (end > 0 && !s.as_bytes()[0].is_ascii_digit()).then_some(&s[..end])
}

fn after<'a>(s: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(keyword)?;
    (!rest.starts_with(ident_char)).then(|| rest.trim_start())
}

fn skip<'a>(mut s: &'a str, modifiers: &[&str]) -> &'a str {
    while let Some(rest) = modifiers.iter().find_map(|word| after(s, word)) {
        s = rest;
    }
    s
}

fn named<'a>(s: &'a str, kinds: &[&'static str]) -> Option<Declaration<'a>> {
    kinds.iter().find_map(|kind| {
        let rest = after(s, kind)?;
        Some((*kind, identifier(rest.strip_prefix("r#").unwrap_or(rest))?))
    })
}

fn skip_group(s: &str, open: char, close: char) -> Option<&str> {
    if !s.starts_with(open) {
        return Some(s);
    }
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(s[i + c.len_utf8()..].trim_start());
            }
        }
    }
    None
}

fn qualified(s: &str) -> Option<&str> {
    let mut end = identifier(s)?.len();
    while let Some(next) = s[end..].strip_prefix('.').and_then(identifier) {
        end += next.len() + 1;
    }
    Some(&s[..end])
}

// Skip inline annotations/attributes, including arguments with nested calls.
fn decorated(mut s: &str, cs: bool) -> Option<&str> {
    loop {
        if cs && s.starts_with('[') {
            s = skip_group(s, '[', ']')?;
        } else if !cs && let Some(rest) = s.strip_prefix('@') {
            if after(rest, "interface").is_some() {
                return Some(rest);
            }
            let tail = rest[qualified(rest)?.len()..].trim_start();
            s = skip_group(tail, '(', ')')?;
        } else {
            return Some(s);
        }
    }
}

fn member<'a>(s: &'a str, owner: Option<&str>, cs: bool) -> Option<Declaration<'a>> {
    let s = skip_group(s, '<', '>')?;
    if [
        "return", "throw", "new", "using", "import", "package", "case", "yield", "await", "where",
    ]
    .iter()
    .any(|word| after(s, word).is_some())
    {
        return None;
    }
    // Parentheses in a C# tuple return type (including Task<(T, U)>) do
    // not introduce the method's parameter list.
    let mut tail = if cs { skip_group(s, '(', ')')? } else { s };
    loop {
        let end = tail
            .find(['<', '(', '{', '=', ';', '}'])
            .unwrap_or(tail.len());
        tail = &tail[end..];
        if !tail.starts_with('<') {
            break;
        }
        tail = skip_group(tail, '<', '>')?;
    }
    let mut head = s[..s.len() - tail.len()].trim_end();
    if tail.starts_with('(') && head.ends_with('>') {
        head = head.rsplit_once('<')?.0.trim_end();
    }
    if owner == Some(head) && (tail.starts_with('(') || (!cs && tail.starts_with('{'))) {
        return Some(("constructor", head));
    }
    let (ty, name) = head.rsplit_once(char::is_whitespace)?;
    if ty.contains(['+', '-', '/', '!', '|', '&']) || identifier(name)? != name {
        return None;
    }
    if tail.starts_with('(') {
        Some(("method", name))
    } else if cs && (tail.is_empty() || tail.starts_with('{') || tail.starts_with("=>")) {
        Some(("property", name))
    } else {
        None
    }
}

fn kotlin(s: &str) -> Option<Declaration<'_>> {
    let s = skip(
        decorated(s, false)?,
        &[
            "public",
            "private",
            "protected",
            "internal",
            "actual",
            "expect",
            "open",
            "abstract",
            "final",
            "override",
            "inline",
            "suspend",
            "operator",
            "infix",
            "tailrec",
            "external",
            "inner",
            "annotation",
            "data",
            "sealed",
            "enum",
            "value",
        ],
    );
    if let Some(rest) = after(s, "companion") {
        let rest = after(rest, "object")?;
        return Some(("object", identifier(rest).unwrap_or("Companion")));
    }
    if let Some(rest) = after(s, "fun") {
        if let Some(interface) = named(rest, &["interface"]) {
            return Some(interface);
        }
        let rest = skip_group(rest, '<', '>')?;
        let head = rest.split('(').next()?.trim_end();
        let name = head.rsplit('.').next()?;
        return Some(("fun", identifier(name)?));
    }
    named(s, &["class", "interface", "object"])
}

fn swift(s: &str) -> Option<Declaration<'_>> {
    let s = skip(
        decorated(s, false)?,
        &[
            "public",
            "private",
            "fileprivate",
            "internal",
            "open",
            "package",
            "final",
            "static",
            "override",
            "mutating",
            "nonmutating",
            "nonisolated",
            "indirect",
            "distributed",
            "dynamic",
        ],
    );
    if let Some(rest) = after(s, "extension") {
        return Some(("extension", qualified(rest)?));
    }
    if let Some(rest) = after(s, "class")
        && ["func", "var", "subscript"]
            .iter()
            .any(|word| after(rest, word).is_some())
    {
        return named(rest, &["func"]);
    }
    named(s, &["class", "struct", "enum", "protocol", "actor", "func"])
}

fn shell_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')')
}

fn shell(s: &str) -> Option<Declaration<'_>> {
    let keyword = after(s, "function");
    let s = keyword.unwrap_or(s);
    let end = s
        .find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | ':'))
        .unwrap_or(s.len());
    let (name, rest) = s.split_at(end);
    if name.is_empty() || name.starts_with(['-', '.']) {
        return None;
    }
    let mut rest = rest.trim_start();
    if rest.starts_with('(') {
        rest = rest
            .strip_prefix('(')?
            .trim_start()
            .strip_prefix(')')?
            .trim_start();
    } else if keyword.is_none() {
        return None;
    }
    (rest.is_empty() || rest.starts_with('{')).then_some(("function", name))
}

fn rust(s: &str) -> Option<Declaration<'_>> {
    let mut s = after(s, "pub").unwrap_or(s);
    if s.starts_with('(') {
        s = s.split_once(')')?.1.trim_start();
    }
    s = skip(s, &["async", "unsafe", "extern", "default"]);
    if let Some(rest) = after(s, "const") {
        let rest = skip(rest, &["unsafe", "extern"]);
        if after(rest, "fn").is_some() {
            s = rest;
        }
    }
    if let Some(mut rest) = after(s, "impl") {
        if rest.starts_with('<') {
            let mut depth = 0;
            for (i, c) in rest.char_indices() {
                if c == '<' {
                    depth += 1;
                }
                if c == '>' {
                    depth -= 1;
                    if depth == 0 {
                        rest = rest[i + 1..].trim_start();
                        break;
                    }
                }
            }
        }
        let target = rest
            .split(['{', ';'])
            .next()?
            .split(" where ")
            .next()?
            .trim();
        return (!target.is_empty()).then_some(("impl", target));
    }
    if let Some(rest) = s.strip_prefix("macro_rules!") {
        return Some(("macro_rules!", identifier(rest.trim_start())?));
    }
    named(
        s,
        &[
            "mod", "struct", "enum", "trait", "fn", "const", "type", "union", "static",
        ],
    )
}

fn script(s: &str) -> Option<Declaration<'_>> {
    let exported = after(s, "export");
    let s = skip(
        exported.unwrap_or(s),
        &["default", "declare", "abstract", "async"],
    );
    if let Some(rest) = after(s, "function") {
        return Some((
            "function",
            identifier(rest.trim_start_matches('*').trim_start())?,
        ));
    }
    if let Some(rest) = after(s, "const")
        && let Some(declaration) = named(rest, &["enum"])
    {
        return Some(declaration);
    }
    if exported.is_some()
        && let Some(declaration) = named(s, &["const"])
    {
        return Some(declaration);
    }
    named(s, &["class", "interface", "type", "enum"])
}

fn dart(s: &str) -> Option<Declaration<'_>> {
    let s = skip(
        s,
        &[
            "abstract",
            "base",
            "final",
            "interface",
            "sealed",
            "static",
            "external",
        ],
    );
    if let Some(rest) = s.strip_prefix("mixin class ") {
        return Some(("class", identifier(rest.trim_start())?));
    }
    if let Some(rest) = s.strip_prefix("extension type ") {
        return Some(("extension", identifier(rest.trim_start())?));
    }
    if let Some(declaration) = named(s, &["class", "mixin", "extension", "enum", "typedef"]) {
        return Some(declaration);
    }
    if let Some((_, rest)) = s.split_once(" get ") {
        return Some(("get", identifier(rest.trim_start())?));
    }
    function(s, true)
}

fn cpp(mut s: &str) -> Option<Declaration<'_>> {
    if s.starts_with("template")
        && let Some((_, tail)) = s.split_once('>')
    {
        s = tail.trim_start();
    }
    let s = skip(s, &["inline", "typedef"]);
    if let Some(rest) = after(s, "enum") {
        return Some(("enum", identifier(skip(rest, &["class", "struct"]))?));
    }
    named(s, &["namespace", "class", "struct", "union"]).or_else(|| function(s, false))
}

fn function(s: &str, dart: bool) -> Option<Declaration<'_>> {
    let (head, body) = s.split_once('(')?;
    let mut head = head.trim_end();
    if head.contains(['=', ';', '{', '}', '#', '.'])
        || head.starts_with('[')
        || [
            "return", "throw", "new", "await", "else", "case", "if", "for", "while", "switch",
            "catch", "do", "assert",
        ]
        .iter()
        .any(|word| after(head, word).is_some())
    {
        return None;
    }
    if body.contains(';') && !body.contains('{') && (!dart || !body.contains("=>")) {
        return None;
    }
    if head.ends_with('>') {
        head = head.rsplit_once('<')?.0.trim_end();
    }
    let name = head.rsplit(|c| !ident_char(c)).next()?;
    Some(("function", identifier(name)?))
}
