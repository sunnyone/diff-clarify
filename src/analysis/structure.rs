use std::collections::{BTreeMap, BTreeSet};

use sem_core::{
    git::types::{FileChange, FileStatus},
    model::{
        change::{ChangeType, SemanticChange},
        entity::SemanticEntity,
    },
    parser::{differ::compute_semantic_diff, plugins::create_default_registry},
};

use super::{base_name, language};
use crate::{
    range::Delta,
    report::{Change, Limit, Report, Status},
};

struct Source<'a> {
    lines: Vec<&'a str>,
    entities: Vec<SemanticEntity>,
    parse_error: bool,
}

impl<'a> Source<'a> {
    fn new(
        path: &str,
        text: &'a str,
        registry: &sem_core::parser::registry::ParserRegistry,
    ) -> Self {
        let (entities, tree) = registry
            .extract_entities_with_tree(path, text)
            .unwrap_or_default();
        Self {
            lines: text.lines().collect(),
            entities,
            parse_error: tree.is_some_and(|tree| tree.root_node().has_error()),
        }
    }

    fn span(&self, start: usize, end: usize) -> (usize, usize) {
        let mut first = start;
        while first > 1
            && self.lines.get(first - 2).is_some_and(|line| {
                let line = line.trim_start();
                line.starts_with("//")
                    || line.starts_with('#') && !line.starts_with("#[")
                    || line.starts_with("/*")
                    || line.starts_with("* ")
                    || line.starts_with("*/")
            })
        {
            first -= 1;
        }
        (first, end)
    }

    fn owner(&self, line: usize) -> Option<&SemanticEntity> {
        self.entities
            .iter()
            .filter(|e| {
                let (first, end) = self.span(e.start_line, e.end_line);
                first <= line && line <= end
            })
            .min_by_key(|e| (e.end_line - e.start_line, std::cmp::Reverse(e.start_line)))
    }

    fn parent(&self, entity: &SemanticEntity) -> Option<String> {
        let parent = entity.parent_id.as_deref()?;
        self.entities
            .iter()
            .find(|e| e.id == parent)
            .map(|e| base_name(&e.name).to_string())
            .or_else(|| Some(base_name(parent.rsplit("::").next().unwrap_or(parent)).to_string()))
    }
}

pub fn structure(deltas: &[Delta], report: &mut Report) {
    let registry = create_default_registry();
    let mut inputs = Vec::new();
    for delta in deltas {
        let reason = if !delta.source || delta.binary {
            Some("This file cannot be analyzed as source code")
        } else if language(&delta.path).is_none()
            || registry.get_explicit_plugin(&delta.path).is_none()
        {
            Some(Limit::UNSUPPORTED_LANGUAGE)
        } else if [&delta.before, &delta.after]
            .into_iter()
            .flatten()
            .any(|bytes| std::str::from_utf8(bytes).is_err())
        {
            Some("This file is not valid UTF-8")
        } else {
            None
        };
        if let Some(reason) = reason {
            report.limits.push(Limit {
                subject: delta.path.clone(),
                reason: reason.into(),
                effect: "Only the available line diff is shown".into(),
            });
            continue;
        }
        inputs.push(FileChange {
            file_path: delta.path.clone(),
            status: match delta.status {
                Status::Added => FileStatus::Added,
                Status::Deleted => FileStatus::Deleted,
                Status::Renamed => FileStatus::Renamed,
                _ => FileStatus::Modified,
            },
            old_file_path: delta.old_path.clone(),
            before_content: delta
                .before
                .as_ref()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
            after_content: delta
                .after
                .as_ref()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
        });
    }
    let semantic = compute_semantic_diff(&inputs, &registry, None, None);
    let mut semantic_by_path: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for change in &semantic.changes {
        if change.entity_type != "orphan" {
            semantic_by_path
                .entry(change.file_path.as_str())
                .or_default()
                .push(change);
        }
    }
    let files: BTreeMap<_, _> = report
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.clone(), i))
        .collect();
    for input in &inputs {
        let old = Source::new(
            input.old_file_path.as_deref().unwrap_or(&input.file_path),
            input.before_content.as_deref().unwrap_or(""),
            &registry,
        );
        let new = Source::new(
            &input.file_path,
            input.after_content.as_deref().unwrap_or(""),
            &registry,
        );
        if old.parse_error || new.parse_error {
            report.limits.push(Limit {
                subject: input.file_path.clone(),
                reason: "The parser could not read some of the syntax".into(),
                effect: "Only the declarations and references that could be extracted are shown"
                    .into(),
            });
        }
        if input.after_content.is_some()
            && old.entities.len() >= 3
            && new.entities.len() * 2 < old.entities.len()
        {
            report.limits.push(Limit {
                subject: input.file_path.clone(),
                reason: format!(
                    "The number of extracted declarations dropped from {} to {}",
                    old.entities.len(),
                    new.entities.len()
                ),
                effect: "Some declarations may have been missed by the parser or deleted".into(),
            });
        }
        let file = &mut report.files[files[&input.file_path]];
        let mut owned = BTreeSet::new();
        for row in &file.lines {
            let source = match (row.old, row.new) {
                (Some(line), None) => Some((&old, line, false)),
                (None, Some(line)) => Some((&new, line, true)),
                _ => None,
            };
            if let Some((source, line, after)) = source
                && let Some(entity) = source.owner(line)
                && (entity.entity_type != "impl" || !row.text.trim().is_empty())
            {
                owned.insert((after, entity.start_line, entity.end_line));
            }
        }
        let mut changes = Vec::new();
        for c in semantic_by_path
            .get(input.file_path.as_str())
            .into_iter()
            .flatten()
        {
            let Some((before, after, status)) = spans(c, &old, &new, &owned) else {
                continue;
            };
            let from = before.map(|(a, b)| old.span(a, b));
            let to = after.map(|(a, b)| new.span(a, b));
            let current = after
                .and_then(|(a, b)| {
                    new.entities.iter().find(|e| {
                        e.start_line == a
                            && e.end_line == b
                            && base_name(&e.name) == base_name(&c.entity_name)
                    })
                })
                .or_else(|| {
                    before.and_then(|(a, b)| {
                        old.entities.iter().find(|e| {
                            e.start_line == a
                                && e.end_line == b
                                && base_name(&e.name) == base_name(&c.entity_name)
                        })
                    })
                });
            let original = if after.is_some() { &new } else { &old };
            let parent = current
                .and_then(|e| original.parent(e))
                .or_else(|| c.parent_name.as_deref().map(base_name).map(str::to_string));
            let parent_kind = current
                .and_then(|e| e.parent_id.as_deref())
                .and_then(|id| original.entities.iter().find(|e| e.id == id))
                .map(|e| e.entity_type.clone());
            let kind =
                current.map_or_else(|| c.entity_type.clone(), |e| declaration_kind(e, original));
            changes.push(change(
                &input.file_path,
                base_name(&c.entity_name),
                c.old_entity_name.clone(),
                parent,
                parent_kind,
                kind,
                status,
                from,
                to,
            ));
        }
        // Documentation immediately preceding an otherwise identical declaration is not part of sem-core's span.
        for entity in &new.entities {
            let after = new.span(entity.start_line, entity.end_line);
            if changes.iter().any(|c| c.after == Some(after)) {
                continue;
            }
            let matches: Vec<_> = old
                .entities
                .iter()
                .filter(|prior| {
                    base_name(&prior.name) == base_name(&entity.name)
                        && prior.entity_type == entity.entity_type
                        && old.parent(prior) == new.parent(entity)
                })
                .collect();
            if let [prior] = matches.as_slice() {
                let before = old.span(prior.start_line, prior.end_line);
                let old_docs = &old.lines[before.0 - 1..prior.start_line - 1];
                let new_docs = &new.lines[after.0 - 1..entity.start_line - 1];
                if old_docs != new_docs && !changes.iter().any(|c| c.before == Some(before)) {
                    changes.push(change(
                        &input.file_path,
                        base_name(&entity.name),
                        None,
                        new.parent(entity),
                        entity
                            .parent_id
                            .as_deref()
                            .and_then(|id| new.entities.iter().find(|e| e.id == id))
                            .map(|e| e.entity_type.clone()),
                        declaration_kind(entity, &new),
                        Status::Modified,
                        Some(before),
                        Some(after),
                    ));
                }
            }
        }
        suppress_reidentified_impls(&mut changes, &old, &new, &owned);
        changes.sort_by(|a, b| {
            (a.after.or(a.before), &a.name, &a.kind).cmp(&(b.after.or(b.before), &b.name, &b.kind))
        });
        report.changes.extend(changes);
    }
    reconcile_moves(deltas, report);
    assign_lines(report);
    group_members(report);
}

fn group_members(report: &mut Report) {
    let mut roots: Vec<Change> = Vec::new();
    let mut members = Vec::new();
    for change in std::mem::take(&mut report.changes) {
        if change.parent_kind.as_deref() == Some("impl") && change.status == Status::Added {
            members.push(change);
        } else {
            roots.push(change);
        }
    }
    for member in members {
        let parent = roots.iter_mut().find(|root| {
            root.path == member.path
                && root.kind == "impl"
                && root.status == Status::Added
                && Some(root.name.trim_start_matches("impl ")) == member.parent.as_deref()
                && root
                    .after
                    .zip(member.after)
                    .is_some_and(|((a, b), (c, d))| a <= c && d <= b)
        });
        if let Some(parent) = parent {
            parent.members.push(member);
        } else {
            roots.push(member);
        }
    }
    roots.sort_by(|a, b| {
        (&a.path, a.after.or(a.before), &a.id).cmp(&(&b.path, b.after.or(b.before), &b.id))
    });
    report.changes = roots;
}

fn suppress_reidentified_impls(
    changes: &mut Vec<Change>,
    old: &Source<'_>,
    new: &Source<'_>,
    owned: &BTreeSet<(bool, usize, usize)>,
) {
    let mut pairs = Vec::new();
    for (i, deleted) in changes.iter().enumerate() {
        if deleted.kind != "impl" || deleted.status != Status::Deleted {
            continue;
        }
        let matches: Vec<_> = changes
            .iter()
            .enumerate()
            .filter(|(_, added)| {
                added.kind == deleted.kind
                    && added.name == deleted.name
                    && added.parent == deleted.parent
                    && added.status == Status::Added
            })
            .collect();
        if let [(j, added)] = matches.as_slice() {
            let Some(prior) = old.entities.iter().find(|e| {
                e.entity_type == "impl"
                    && Some(old.span(e.start_line, e.end_line)) == deleted.before
            }) else {
                continue;
            };
            let Some(next) = new.entities.iter().find(|e| {
                e.entity_type == "impl" && Some(new.span(e.start_line, e.end_line)) == added.after
            }) else {
                continue;
            };
            let same_header =
                old.lines.get(prior.start_line - 1) == new.lines.get(next.start_line - 1);
            if same_header {
                let touched = owned.contains(&(false, prior.start_line, prior.end_line))
                    || owned.contains(&(true, next.start_line, next.end_line));
                pairs.push((i, *j, deleted.before, touched));
            }
        }
    }
    let mut remove = BTreeSet::new();
    for (i, j, before, touched) in pairs {
        remove.insert(i);
        if touched {
            changes[j].status = Status::Modified;
            changes[j].before = before;
        } else {
            remove.insert(j);
        }
    }
    let mut i = 0;
    changes.retain(|_| {
        let keep = !remove.contains(&i);
        i += 1;
        keep
    });
}

fn declaration_kind(entity: &SemanticEntity, source: &Source<'_>) -> String {
    if entity.file_path.ends_with(".rs")
        && matches!(entity.entity_type.as_str(), "function" | "method")
        && (entity.content.starts_with("#[test]")
            || source
                .lines
                .get(entity.start_line.saturating_sub(2))
                .is_some_and(|s| s.trim() == "#[test]"))
    {
        return "test".into();
    }
    if entity.entity_type == "function"
        && entity.parent_id.as_deref().is_some_and(|id| {
            source.entities.iter().any(|parent| {
                parent.id == id
                    && matches!(
                        parent.entity_type.as_str(),
                        "impl" | "trait" | "class" | "interface"
                    )
            })
        })
    {
        return "method".into();
    }
    entity.entity_type.clone()
}

type ChangeSpans = (Option<(usize, usize)>, Option<(usize, usize)>, Status);

fn spans(
    c: &SemanticChange,
    old: &Source<'_>,
    new: &Source<'_>,
    owned: &BTreeSet<(bool, usize, usize)>,
) -> Option<ChangeSpans> {
    let current = (c.start_line, c.end_line);
    let prior = c.old_start_line.zip(c.old_end_line);
    let is_owned = |after, (start, end)| owned.contains(&(after, start, end));
    let (before, after, status) = match c.change_type {
        ChangeType::Added => (None, Some(current), Status::Added),
        ChangeType::Deleted => (Some(prior.unwrap_or(current)), None, Status::Deleted),
        ChangeType::Moved | ChangeType::Reordered => {
            let changed = c.has_content_change();
            let touched =
                is_owned(true, current) || prior.is_some_and(|span| is_owned(false, span));
            let parent_shift = c
                .old_parent_id
                .as_deref()
                .is_some_and(|id| base_name(id) != id);
            if !touched && !changed {
                return None;
            }
            let status = if parent_shift && changed {
                Status::Modified
            } else {
                Status::Moved
            };
            (prior, Some(current), status)
        }
        ChangeType::Renamed => (prior, Some(current), Status::Renamed),
        ChangeType::Modified => {
            let current_has_owner =
                is_owned(true, current) || prior.is_some_and(|span| is_owned(false, span));
            if !current_has_owner
                && (old
                    .entities
                    .iter()
                    .any(|e| prior == Some((e.start_line, e.end_line)))
                    || new
                        .entities
                        .iter()
                        .any(|e| current == (e.start_line, e.end_line)))
            {
                return None;
            }
            (prior, Some(current), Status::Modified)
        }
    };
    Some((before, after, status))
}

#[allow(clippy::too_many_arguments)]
fn change(
    path: &str,
    name: &str,
    old_name: Option<String>,
    parent: Option<String>,
    parent_kind: Option<String>,
    kind: String,
    status: Status,
    before: Option<(usize, usize)>,
    after: Option<(usize, usize)>,
) -> Change {
    let name = if kind == "impl" {
        format!("impl {name}")
    } else {
        name.to_string()
    };
    Change {
        id: String::new(),
        path: path.into(),
        name,
        old_name,
        parent,
        parent_kind,
        members: Vec::new(),
        kind,
        status,
        before,
        after,
        old_path: None,
        uses: Vec::new(),
        indirect: Vec::new(),
        added_uses: Vec::new(),
        removed_uses: Vec::new(),
    }
}

// Match a unique, byte-identical declaration when it was removed from one file and added to another.
// Retain independently edited same-name declarations as a deletion and an addition.
fn reconcile_moves(deltas: &[Delta], report: &mut Report) {
    type Key<'a> = (&'a str, &'a str, String);
    let files: BTreeMap<_, _> = deltas
        .iter()
        .map(|delta| (delta.path.as_str(), delta))
        .collect();
    let mut deleted: BTreeMap<Key<'_>, Vec<usize>> = BTreeMap::new();
    let mut added: BTreeMap<Key<'_>, Vec<usize>> = BTreeMap::new();
    for (i, c) in report.changes.iter().enumerate() {
        let file = files[c.path.as_str()];
        let (list, content, span) = match c.status {
            Status::Added => (&mut added, file.after.as_deref(), c.after),
            Status::Deleted => (&mut deleted, file.before.as_deref(), c.before),
            _ => continue,
        };
        let (Some(content), Some((a, b))) = (content, span) else {
            continue;
        };
        let Ok(content) = std::str::from_utf8(content) else {
            continue;
        };
        let body = content
            .lines()
            .skip(a - 1)
            .take(b - a + 1)
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n");
        list.entry((&c.kind, &c.name, body)).or_default().push(i);
    }
    let mut merges = Vec::new();
    for (key, from) in deleted {
        if let [from] = from.as_slice()
            && let Some(to) = added.get(&key)
            && let [to] = to.as_slice()
            && report.changes[*from].path != report.changes[*to].path
        {
            merges.push((*from, *to));
        }
    }
    drop(added);
    let mut remove = BTreeSet::new();
    for (from, to) in merges {
        report.changes[to].old_path = Some(report.changes[from].path.clone());
        report.changes[to].before = report.changes[from].before;
        report.changes[to].status = Status::Moved;
        remove.insert(from);
    }
    let mut i = 0;
    report.changes.retain(|_| {
        let keep = !remove.contains(&i);
        i += 1;
        keep
    });
}

fn assign_lines(report: &mut Report) {
    let mut ids = BTreeSet::new();
    let old_paths: BTreeMap<_, _> = report
        .files
        .iter()
        .filter_map(|f| f.old_path.as_ref().map(|p| (&f.path, p)))
        .collect();
    for change in &mut report.changes {
        if change.old_path.is_none() {
            change.old_path = old_paths.get(&change.path).map(|p| (*p).clone());
        }
        let name = change.name.trim_start_matches("impl ");
        let base = match &change.parent {
            Some(parent) => format!("{}::{parent}::{name}", change.path),
            None => format!("{}::{name}", change.path),
        };
        let mut id = base.clone();
        let mut n = 2;
        while !ids.insert(id.clone()) {
            id = format!("{base}~{n}");
            n += 1;
        }
        change.id = id;
    }
    for file in &mut report.files {
        let mut preceding: Option<String> = None;
        let old_file = file.old_path.as_ref().unwrap_or(&file.path);
        let changes: Vec<_> = report
            .changes
            .iter()
            .filter(|c| c.path == file.path || c.old_path.as_ref() == Some(old_file))
            .collect();
        for row in &mut file.lines {
            let chosen = changes
                .iter()
                .filter_map(|c| {
                    let span = match (row.old, row.new) {
                        (Some(n), None) if c.old_path.as_ref().unwrap_or(&c.path) == old_file => {
                            (n, c.before)
                        }
                        (_, Some(n)) if c.path == file.path => (n, c.after),
                        _ => return None,
                    };
                    span.1
                        .filter(|(a, b)| *a <= span.0 && span.0 <= *b)
                        .map(|(a, b)| (b - a, c))
                })
                .min_by_key(|(width, _)| *width)
                .map(|(_, c)| c.id.clone());
            row.change = if row.old.is_some() && row.new.is_some() {
                chosen.or_else(|| preceding.clone())
            } else {
                preceding.clone_from(&chosen);
                chosen
            };
        }
    }
}
