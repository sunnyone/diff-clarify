use std::{collections::BTreeMap, ops::Range};
use syntect::parsing::{ParseState, ScopeStack, SyntaxSet};

#[derive(Clone, Copy)]
pub struct Name<'a> {
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
    pub qualifier: Option<&'a str>,
    pub method: bool,
    pub call: bool,
    pub import: bool,
    pub declaration: bool,
    pub impl_header: bool,
}

pub struct Tokens<'a> {
    pub names: Vec<Name<'a>>,
    pub by_position: BTreeMap<usize, usize>,
    pub by_name: BTreeMap<&'a str, Vec<usize>>,
    pub lines: Vec<&'a str>,
}

impl<'a> Tokens<'a> {
    pub fn new(path: &str, source: &'a str, syntaxes: &SyntaxSet) -> Self {
        let ext = path.rsplit('.').next().unwrap_or("");
        let syntax = syntaxes
            .find_syntax_by_extension(ext)
            .or_else(|| {
                (ext == "kt" || ext == "kts")
                    .then(|| syntaxes.find_syntax_by_extension("java"))
                    .flatten()
            })
            .or_else(|| {
                matches!(ext, "tsx" | "ts" | "mts" | "cts")
                    .then(|| syntaxes.find_syntax_by_extension("js"))
                    .flatten()
            })
            .unwrap_or_else(|| syntaxes.find_syntax_plain_text());
        let mut state = ParseState::new(syntax);
        let mut scopes = ScopeStack::new();
        let mut out = Self {
            names: Vec::new(),
            by_name: BTreeMap::new(),
            by_position: BTreeMap::new(),
            lines: Vec::new(),
        };
        let mut base = 0;
        let mut import_continues = false;
        for (index, line) in source.split_inclusive('\n').enumerate() {
            let text = line.trim_end_matches(['\r', '\n']);
            out.lines.push(text);
            let excluded = exclude(line, &mut state, &mut scopes, syntaxes);
            let import = import_continues || is_import(text.trim_start(), ext);
            import_continues = import_continues && !text.contains(';')
                || import && text.contains('{') && !text.contains('}');
            for (start, end) in identifiers(text) {
                if excluded
                    .iter()
                    .any(|range| range.start <= start && start < range.end)
                {
                    continue;
                }
                let before = text[..start].trim_end();
                let after = text[end..].trim_start();
                let qualifier = before
                    .strip_suffix("::")
                    .or_else(|| before.strip_suffix('.'))
                    .map(str::trim_end)
                    .and_then(|prefix| prefix.rsplit(|ch| !is_identifier(ch)).next())
                    .filter(|s| !s.is_empty());
                let previous = before.rsplit(|ch| !is_identifier(ch)).next().unwrap_or("");
                let declaration = matches!(
                    previous,
                    "fn" | "func"
                        | "def"
                        | "function"
                        | "struct"
                        | "class"
                        | "interface"
                        | "enum"
                        | "trait"
                        | "mod"
                        | "const"
                        | "type"
                        | "static"
                        | "impl"
                        | "let"
                        | "var"
                        | "val"
                );
                let call = after.starts_with('(')
                    || after
                        .strip_prefix("::<")
                        .is_some_and(|rest| rest.contains('('));
                let name = Name {
                    text: &text[start..end],
                    start: base + start,
                    end: base + end,
                    line: index + 1,
                    column: text[..start].chars().count() + 1,
                    qualifier,
                    method: before.ends_with('.') && !before.ends_with(".."),
                    call,
                    import,
                    declaration,
                    impl_header: ext == "rs" && text.trim_start().starts_with("impl "),
                };
                out.by_position.insert(name.start, out.names.len());
                out.by_name
                    .entry(name.text)
                    .or_default()
                    .push(out.names.len());
                out.names.push(name);
            }
            base += line.len();
        }
        out
    }

    pub fn at(&self, offset: usize) -> Option<Name<'a>> {
        let (_, index) = self.by_position.range(..=offset).next_back()?;
        let name = self.names[*index];
        (offset < name.end).then_some(name)
    }

    pub fn named(&self, name: &str) -> impl Iterator<Item = Name<'a>> + '_ {
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .map(|i| self.names[*i])
    }

    pub fn variant(&self, name: Name<'a>) -> Option<Name<'a>> {
        let (_, next) = self.by_position.range(name.end..).next()?;
        let value = self.names[*next];
        let line_start = name.start
            - self.lines[name.line - 1]
                .char_indices()
                .nth(name.column - 1)?
                .0;
        let between =
            self.lines[name.line - 1].get(name.end - line_start..value.start - line_start)?;
        (value.line == name.line
            && between.trim() == "::"
            && value.text.starts_with(char::is_uppercase))
        .then_some(value)
    }

    pub fn context(&self, line: usize) -> Vec<String> {
        let start = line.saturating_sub(4);
        let end = (line + 3).min(self.lines.len());
        self.lines[start..end]
            .iter()
            .map(ToString::to_string)
            .collect()
    }
}

fn is_import(text: &str, ext: &str) -> bool {
    match ext {
        "rs" => text.starts_with("use ") || text.starts_with("pub use "),
        "py" | "pyi" => text.starts_with("import ") || text.starts_with("from "),
        "php" | "phtml" => text.starts_with("use "),
        _ => text.starts_with("import ") || text.starts_with("package "),
    }
}

fn is_identifier(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn identifiers(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let (start, _) = chars.find(|&(_, ch)| ch.is_alphabetic() || ch == '_')?;
        while chars.peek().is_some_and(|&(_, c)| is_identifier(c)) {
            chars.next();
        }
        Some((start, chars.peek().map_or(text.len(), |&(i, _)| i)))
    })
}

fn exclude(
    line: &str,
    parser: &mut ParseState,
    scopes: &mut ScopeStack,
    syntax: &SyntaxSet,
) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut from = 0;
    let ignored = |scopes: &ScopeStack| {
        scopes.scopes.iter().rev().any(|scope| {
            let scope = scope.to_string();
            scope.starts_with("comment") || scope.starts_with("string")
        })
    };
    if let Ok(ops) = parser.parse_line(line, syntax) {
        for (to, op) in ops {
            if to > from && ignored(scopes) {
                ranges.push(from..to);
            }
            let _ = scopes.apply(&op);
            from = to;
        }
    }
    if from < line.len() && ignored(scopes) {
        ranges.push(from..line.len());
    }
    ranges
}
