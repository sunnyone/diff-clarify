use anyhow::Result;
use askama::Template;
use base64::Engine;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use syntect::{
    parsing::{ParseState, ScopeStack, SyntaxSet},
    util::LinesWithEndings,
};

use crate::report::{Change, Confidence, Declaration, File, Limit, Line, Report, Status, Use};

const CSS: &str = include_str!("../web/dist/report.css");
const JS: &str = include_str!("../web/dist/report.iife.js");

#[derive(Template)]
#[template(path = "report.html")]
struct Page<'a> {
    report: &'a Report,
    files: Vec<FileView<'a>>,
    impacts: Vec<Impact<'a>>,
    policy: String,
    css: &'static str,
    js: &'static str,
    added: usize,
    removed: usize,
    resolved: usize,
    candidates: usize,
    breakdown: Vec<(Status, usize)>,
    limits: Vec<&'a Limit>,
    unsupported: Vec<&'a str>,
}

struct FileView<'a> {
    file: &'a File,
    href: String,
    groups: Vec<Group<'a>>,
    directory: &'a str,
    basename: &'a str,
    rows: Vec<Row<'a>>,
}

struct Group<'a> {
    name: &'a str,
    parts: Vec<&'a str>,
    kind: &'a str,
    glyph: &'static str,
    container: Option<Heading<'a>>,
    changes: Vec<Heading<'a>>,
}

struct Heading<'a> {
    change: &'a Change,
    glyph: &'static str,
    kind: &'static str,
    parts: Vec<&'a str>,
    display_name: &'a str,
    href: String,
    impact_id: String,
    impact_href: String,
    total: usize,
    confirmed: usize,
    unmodified: usize,
    modified: usize,
    candidates: usize,
}

enum Row<'a> {
    Heading(Heading<'a>),
    Line(DiffRow<'a>),
    Gap,
}

struct DiffRow<'a> {
    line: &'a Line,
    old: String,
    new: String,
    class: &'static str,
    mark: &'static str,
    band: &'static str,
    code: String,
}

struct Impact<'a> {
    heading: Heading<'a>,
    unmodified: Vec<UseGroup<'a>>,
    modified: Vec<UseGroup<'a>>,
    candidates: Vec<UseGroup<'a>>,
    levels: Vec<Level<'a>>,
    label: &'static str,
}

struct UseGroup<'a> {
    name: CallerName<'a>,
    path: &'a str,
    changed: bool,
    before: bool,
    unresolved: usize,
    sites: Vec<UseView<'a>>,
}

struct CallerName<'a> {
    parent: String,
    name: &'a str,
    glyph: &'static str,
    kind: &'static str,
}

struct UseView<'a> {
    site: &'a Use,
    link: Option<String>,
    reason: Option<&'a str>,
    near: Vec<(usize, &'a str)>,
    code: (&'a str, &'a str, &'a str),
}

struct Level<'a> {
    depth: usize,
    callers: BTreeMap<&'a str, Vec<Caller<'a>>>,
}

struct Caller<'a> {
    declaration: &'a Declaration,
    name: CallerName<'a>,
    via: &'a str,
    unresolved: usize,
}

pub fn render(report: &Report) -> Result<String> {
    let declarations: BTreeMap<_, _> = report
        .declarations
        .iter()
        .map(|d| (d.id.as_str(), d))
        .collect();
    let addresses: BTreeMap<_, _> = report
        .files
        .iter()
        .flat_map(|file| {
            file.lines.iter().filter_map(|line| {
                line.new
                    .map(|number| ((file.path.as_str(), number), &line.id))
            })
        })
        .collect();
    let syntax = SyntaxSet::load_defaults_newlines();
    let files = report
        .files
        .iter()
        .map(|file| {
            let changes: Vec<_> = report
                .changes
                .iter()
                .filter(|change| change.path == file.path)
                .collect();
            let from_here: Vec<_> = report
                .changes
                .iter()
                .filter(|change| {
                    change.path != file.path && change.old_path.as_deref() == Some(&file.path)
                })
                .collect();
            file_view(file, &changes, &from_here, &syntax)
        })
        .collect();
    let impacts: Vec<_> = report
        .changes
        .iter()
        .flat_map(|change| std::iter::once(change).chain(&change.members))
        .map(|change| impact(change, &declarations, &addresses))
        .collect();
    let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(JS));
    let policy = format!(
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'sha256-{hash}'; base-uri 'none'; form-action 'none'"
    );
    Ok(Page {
        report,
        files,
        policy,
        css: CSS,
        js: JS,
        added: report.files.iter().map(|file| file.added).sum(),
        removed: report.files.iter().map(|file| file.removed).sum(),
        resolved: impacts
            .iter()
            .map(|impact| impact.heading.modified + impact.heading.unmodified)
            .sum(),
        candidates: impacts.iter().map(|impact| impact.heading.candidates).sum(),
        impacts,
        breakdown: [
            Status::Added,
            Status::Modified,
            Status::Deleted,
            Status::Moved,
            Status::Renamed,
        ]
        .into_iter()
        .map(|status| {
            (
                status,
                report.changes.iter().filter(|c| c.status == status).count(),
            )
        })
        .filter(|(_, count)| *count > 0)
        .collect(),
        limits: report
            .limits
            .iter()
            .filter(|limit| !limit.unsupported())
            .collect(),
        unsupported: report
            .limits
            .iter()
            .filter(|limit| limit.unsupported())
            .map(|limit| limit.subject.as_str())
            .collect(),
    }
    .render()?)
}

fn heading(change: &Change) -> Heading<'_> {
    let unmodified = change
        .uses
        .iter()
        .filter(|site| !site.changed && matches!(site.confidence, Confidence::Resolved))
        .count();
    let modified = change
        .uses
        .iter()
        .filter(|site| site.changed && matches!(site.confidence, Confidence::Resolved))
        .count();
    Heading {
        change,
        glyph: glyph(&change.kind),
        kind: kind_label(&change.kind),
        parts: name_parts(&change.name),
        display_name: if change.kind == "impl" {
            change.name.trim_start_matches("impl ")
        } else {
            &change.name
        },
        href: href(&change.id),
        impact_id: format!("impact:{}", change.id),
        impact_href: href(&format!("impact:{}", change.id)),
        total: change.uses.len(),
        confirmed: unmodified + modified,
        unmodified,
        modified,
        candidates: change.uses.len() - unmodified - modified,
    }
}

fn name_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut from = 0;
    let mut chars = text.char_indices().peekable();
    let mut previous = None;
    while let Some((i, ch)) = chars.next() {
        let camel_boundary = ch.is_uppercase()
            && previous.is_some_and(|prev: char| {
                prev.is_lowercase()
                    || prev.is_ascii_digit()
                    || (prev.is_uppercase()
                        && chars.peek().is_some_and(|(_, next)| next.is_lowercase()))
            });
        if camel_boundary && from < i {
            parts.push(&text[from..i]);
            from = i;
        }
        if ch == '_' || (ch == ':' && previous == Some(':')) {
            parts.push(&text[from..i + 1]);
            from = i + 1;
        }
        previous = Some(ch);
    }
    if from < text.len() {
        parts.push(&text[from..]);
    }
    parts
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "function" => "function",
        "method" => "method",
        "test" => "test",
        "struct" => "struct",
        "class" => "class",
        "enum" => "enum",
        "trait" => "trait",
        "impl" => "impl",
        "interface" => "interface",
        "module" | "mod" => "mod",
        "constant" | "const" => "const",
        "type" => "type",
        "macro" => "macro",
        _ => "declaration",
    }
}

fn glyph(kind: &str) -> &'static str {
    match kind {
        "function" => "ƒ",
        "method" => "m",
        "test" => "✓",
        "struct" | "class" => "S",
        "enum" => "E",
        "trait" => "T",
        "impl" | "interface" => "I",
        "module" | "mod" => "{}",
        "constant" | "const" => "K",
        "type" => "τ",
        "macro" => "x",
        _ => "O",
    }
}

fn file_view<'a>(
    file: &'a File,
    changes: &[&'a Change],
    moved_from_here: &[&'a Change],
    syntaxes: &SyntaxSet,
) -> FileView<'a> {
    let mut groups: Vec<Group<'_>> = Vec::new();
    for change in changes {
        let parent = change.parent.as_deref().unwrap_or("");
        let parent_kind = change.parent_kind.as_deref().unwrap_or("");
        if !change.members.is_empty() {
            groups.push(Group {
                name: change.name.trim_start_matches("impl "),
                parts: Vec::new(),
                kind: &change.kind,
                glyph: glyph(&change.kind),
                container: Some(heading(change)),
                changes: change.members.iter().map(heading).collect(),
            });
        } else if !parent.is_empty()
            && let Some(group) = groups
                .iter_mut()
                .find(|group| group.name == parent && group.kind == parent_kind)
        {
            group.changes.push(heading(change));
        } else {
            groups.push(Group {
                name: parent,
                parts: name_parts(parent),
                kind: parent_kind,
                glyph: glyph(parent_kind),
                container: None,
                changes: vec![heading(change)],
            });
        }
    }
    let mut rows = Vec::new();
    let mut shown = BTreeSet::new();
    let ordered: Vec<_> = changes
        .iter()
        .flat_map(|change| std::iter::once(*change).chain(&change.members))
        .collect();
    let lookup: BTreeMap<_, _> = ordered
        .iter()
        .map(|change| (change.id.as_str(), *change))
        .collect();
    let moved: BTreeMap<_, _> = moved_from_here
        .iter()
        .map(|change| (change.id.as_str(), *change))
        .collect();
    let extension = file.path.rsplit('.').next().unwrap_or("");
    let syntax = syntaxes
        .find_syntax_by_extension(extension)
        .unwrap_or_else(|| syntaxes.find_syntax_plain_text());
    let mut old_syntax = ParseState::new(syntax);
    let mut new_syntax = ParseState::new(syntax);
    let mut old_scopes = ScopeStack::new();
    let mut new_scopes = ScopeStack::new();
    let (mut last_old, mut last_new) = (0, 0);
    for line in &file.lines {
        if line.old.is_some_and(|n| last_old > 0 && n > last_old + 1)
            || line.new.is_some_and(|n| last_new > 0 && n > last_new + 1)
        {
            rows.push(Row::Gap);
            old_syntax = ParseState::new(syntax);
            new_syntax = ParseState::new(syntax);
            old_scopes = ScopeStack::new();
            new_scopes = ScopeStack::new();
        }
        if let Some(id) = line.change.as_deref()
            && shown.insert(id)
            && let Some(change) = lookup.get(id)
        {
            rows.push(Row::Heading(heading(change)));
        }
        let src = format!("{}\n", line.text);
        let src = LinesWithEndings::from(&src).next().unwrap_or(&src);
        let mut code = String::new();
        if let Some(n) = line.old {
            last_old = n;
            code = format_line(line, src, &mut old_syntax, &mut old_scopes, syntaxes);
        }
        if let Some(n) = line.new {
            last_new = n;
            code = format_line(line, src, &mut new_syntax, &mut new_scopes, syntaxes);
        }
        let (class, mark) = match (line.old, line.new) {
            (None, _) => ("a", "+"),
            (_, None) => ("d", "−"),
            _ => ("", " "),
        };
        rows.push(Row::Line(DiffRow {
            line,
            old: line.old.map(|n| n.to_string()).unwrap_or_default(),
            new: line.new.map(|n| n.to_string()).unwrap_or_default(),
            code,
            class,
            mark,
            band: line
                .change
                .as_deref()
                .and_then(|id| lookup.get(id).or_else(|| moved.get(id)))
                .filter(|change| {
                    let at = line
                        .new
                        .zip(change.after)
                        .or_else(|| line.old.zip(change.before));
                    at.is_some_and(|(n, (a, b))| a <= n && n <= b)
                })
                .map_or("", |change| change.status.class()),
        }));
    }
    for change in ordered {
        if !shown.contains(change.id.as_str()) {
            rows.push(Row::Heading(heading(change)));
        }
    }
    let (directory, basename) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
    FileView {
        file,
        href: href(&file.id),
        directory,
        basename,
        groups,
        rows,
    }
}

fn impact<'a>(
    change: &'a Change,
    declarations: &BTreeMap<&str, &'a Declaration>,
    addresses: &BTreeMap<(&str, usize), &String>,
) -> Impact<'a> {
    let mut impact = Impact {
        heading: heading(change),
        unmodified: Vec::new(),
        modified: Vec::new(),
        candidates: Vec::new(),
        levels: Vec::new(),
        label: if matches!(change.kind.as_str(), "function" | "method" | "test") {
            "Callers"
        } else {
            "Usages"
        },
    };
    let mut groups = BTreeMap::new();
    for site in &change.uses {
        let declaration = site
            .declaration
            .as_deref()
            .and_then(|id| declarations.get(id).copied());
        let reason = match &site.confidence {
            Confidence::Resolved => None,
            Confidence::Candidate { reason } => Some(reason.as_str()),
        };
        let at = site.line.min(4) - 1;
        let near = site
            .context
            .iter()
            .enumerate()
            .map(|(i, text)| (site.line - at + i, text.trim_start()))
            .collect();
        let view = UseView {
            site,
            reason,
            near,
            link: (!site.before)
                .then(|| addresses.get(&(site.path.as_str(), site.line)))
                .flatten()
                .map(|id| href(id)),
            code: use_code(site.context.get(at).map_or("", String::as_str), site.column),
        };
        let list = if reason.is_some() {
            &mut impact.candidates
        } else if site.changed {
            &mut impact.modified
        } else {
            &mut impact.unmodified
        };
        let key = (
            site.path.as_str(),
            site.declaration.as_deref(),
            site.changed,
            site.before,
            reason.is_some(),
        );
        let index = *groups.entry(key).or_insert_with(|| {
            let index = list.len();
            list.push(UseGroup {
                name: caller_name(declaration),
                path: &site.path,
                changed: site.changed,
                before: site.before,
                unresolved: site.unresolved_callers,
                sites: Vec::new(),
            });
            index
        });
        list[index].sites.push(view);
    }
    for (depth, entries) in change.indirect.iter().enumerate() {
        let mut callers: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for entry in entries {
            if let Some(declaration) = declarations.get(entry.declaration.as_str()) {
                let via = declarations
                    .get(entry.via.as_str())
                    .map_or(change.name.as_str(), |d| d.name.as_str());
                callers.entry(&declaration.path).or_default().push(Caller {
                    declaration,
                    name: caller_name(Some(declaration)),
                    via,
                    unresolved: entry.unresolved,
                });
            }
        }
        impact.levels.push(Level {
            depth: depth + 2,
            callers,
        });
    }
    impact
}

fn caller_name(declaration: Option<&Declaration>) -> CallerName<'_> {
    let Some(d) = declaration else {
        return CallerName {
            parent: String::new(),
            name: "File scope",
            glyph: "◇",
            kind: "File",
        };
    };
    // Declaration IDs include the ancestry already recorded by the analysis.
    let parent =
        d.id.split_once(':')
            .and_then(|(_, id)| id.strip_prefix(&d.path)?.strip_prefix("::"))
            .and_then(|id| id.strip_prefix(&d.kind)?.strip_prefix("::"))
            .and_then(|id| id.rsplit_once('~'))
            .and_then(|(name, _)| name.strip_suffix(&d.name)?.strip_suffix("::"))
            .unwrap_or("");
    let kind = if d.kind == "function"
        && matches!(
            d.parent_kind.as_deref(),
            Some("impl" | "trait" | "class" | "interface" | "struct")
        ) {
        "method"
    } else {
        &d.kind
    };
    CallerName {
        parent: parent.replace("::", " › "),
        name: &d.name,
        glyph: glyph(kind),
        kind: kind_label(kind),
    }
}

fn use_code(line: &str, column: usize) -> (&str, &str, &str) {
    let trimmed = line.trim_start();
    let Some((start, _)) = line.char_indices().nth(column.saturating_sub(1)) else {
        return (trimmed, "", "");
    };
    if start < line.len() - trimmed.len() {
        return (trimmed, "", "");
    }
    let token = &line[start..];
    let length = token
        .find(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .unwrap_or(token.len());
    (
        line[line.len() - trimmed.len()..start].trim_start(),
        &token[..length],
        &token[length..],
    )
}

fn href(id: &str) -> String {
    use std::fmt::Write;
    let mut fragment = String::from("#");
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b':' | b'/') {
            fragment.push(char::from(byte));
        } else {
            write!(fragment, "%{byte:02X}").unwrap();
        }
    }
    fragment
}

// This is the only user-content path rendered with Askama's safe filter.
// Both the tag names and classes are fixed here, and every source character is escaped.
fn format_line(
    line: &Line,
    src: &str,
    parse: &mut ParseState,
    scopes: &mut ScopeStack,
    syntax: &SyntaxSet,
) -> String {
    let mut out = String::new();
    let mut offset = 0;
    if let Ok(ops) = parse.parse_line(src, syntax) {
        for (position, op) in ops {
            let end = position.min(line.text.len());
            if end >= offset {
                format_segment(line, offset, end, scope_class(scopes), &mut out);
                offset = end;
            }
            let _ = scopes.apply(&op);
        }
    }
    format_segment(line, offset, line.text.len(), scope_class(scopes), &mut out);
    out
}

fn scope_class(scopes: &ScopeStack) -> &'static str {
    for scope in scopes.scopes.iter().rev() {
        let scope = scope.to_string();
        if scope.starts_with("comment") {
            return "c";
        }
        if scope.starts_with("string") {
            return "s";
        }
        if scope.starts_with("keyword") || scope.starts_with("storage") {
            return "k";
        }
        if scope.starts_with("entity.name.type") || scope.starts_with("support.type") {
            return "t";
        }
        if scope.starts_with("entity.name.function") || scope.starts_with("support.function") {
            return "f";
        }
        if scope.starts_with("constant") {
            return "n";
        }
    }
    ""
}

fn format_segment(line: &Line, start: usize, end: usize, class: &str, out: &mut String) {
    if start == end {
        return;
    }
    if !class.is_empty() {
        out.push_str("<span class=\"");
        out.push_str(class);
        out.push_str("\">");
    }
    let mut at = start;
    for &(a, b) in &line.emphasis {
        let (a, b) = (a.max(start), b.min(end));
        if a < b {
            escape(&line.text[at..a], out);
            out.push_str("<mark>");
            escape(&line.text[a..b], out);
            out.push_str("</mark>");
            at = b;
        }
    }
    escape(&line.text[at..end], out);
    if !class.is_empty() {
        out.push_str("</span>");
    }
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}
