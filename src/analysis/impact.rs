use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use sem_core::{
    model::entity::SemanticEntity,
    parser::{
        calls::{self, SiteAnswer},
        graph::{EntityGraph, RefType},
        plugins::create_default_registry,
    },
};
use syntect::parsing::SyntaxSet;

use super::{
    base_name, language,
    snapshot::Snapshot,
    tokens::{Name, Tokens},
};
use crate::{
    range::Range,
    report::{Change, Confidence, Declaration, Indirect, Limit, Report, Status, Use},
};

type Positions = BTreeMap<usize, (bool, SiteAnswer)>;

struct ResolvedIndex<'a> {
    entities: Vec<SemanticEntity>,
    by_id: BTreeMap<String, usize>,
    by_path: BTreeMap<String, Vec<usize>>,
    edges: BTreeMap<String, BTreeSet<(String, &'static str)>>,
    sites: BTreeMap<&'a str, Positions>,
    tokens: BTreeMap<&'a str, Tokens<'a>>,
    reverse_calls: BTreeMap<String, BTreeSet<String>>,
    declarations: Vec<Declaration>,
    by_declaration: BTreeMap<String, usize>,
}

pub fn impacts(repo: &gix::Repository, range: &Range<'_>, report: &mut Report) -> Result<()> {
    if report.changes.is_empty() {
        return Ok(());
    }
    let old = Snapshot::new(repo, &range.before, &mut report.limits)?;
    let new = Snapshot::new(repo, &range.after, &mut report.limits)?;
    let syntax = SyntaxSet::load_defaults_newlines();
    let old = ResolvedIndex::build(&old, &syntax, &report.changes, true, &mut report.limits);
    let new = ResolvedIndex::build(&new, &syntax, &report.changes, false, &mut report.limits);
    let mut candidate_counts = BTreeMap::new();
    let mut included = BTreeSet::new();
    let mut unresolved = BTreeMap::new();

    for change in &mut report.changes {
        analyze_change(
            change,
            &old,
            &new,
            &mut included,
            &mut candidate_counts,
            &mut unresolved,
        );
        for member in &mut change.members {
            analyze_change(
                member,
                &old,
                &new,
                &mut included,
                &mut candidate_counts,
                &mut unresolved,
            );
        }
    }

    report.declarations = old
        .declarations
        .into_iter()
        .chain(new.declarations)
        .filter(|declaration| included.contains(&declaration.id))
        .collect();
    report.declarations.sort_by(|a, b| a.id.cmp(&b.id));
    for (language, count) in candidate_counts {
        report.limits.push(Limit {
            subject: format!(
                "{language} ({count} usage{})",
                crate::report::plural_suffix(count)
            ),
            reason: "Could not identify a unique target for each usage".into(),
            effect: "Shown as possible usages".into(),
        });
    }
    report.limits.sort_by(|a, b| {
        (&a.subject, &a.reason, &a.effect).cmp(&(&b.subject, &b.reason, &b.effect))
    });
    report
        .limits
        .dedup_by(|a, b| a.subject == b.subject && a.reason == b.reason && a.effect == b.effect);
    Ok(())
}

fn analyze_change(
    change: &mut Change,
    old: &ResolvedIndex<'_>,
    new: &ResolvedIndex<'_>,
    included: &mut BTreeSet<String>,
    candidate_counts: &mut BTreeMap<&'static str, usize>,
    unresolved: &mut BTreeMap<usize, usize>,
) {
    let prior = old.target(change, true);
    let current = new.target(change, false);
    let before = prior.map_or_else(Vec::new, |i| old.uses(i, true));
    let after = current.map_or_else(Vec::new, |i| new.uses(i, false));
    let old_keys = use_counts(&before);
    let new_keys = use_counts(&after);
    change.added_uses = subtract(&after, &old_keys);
    change.removed_uses = subtract(&before, &new_keys);
    change.uses = after;
    if is_callable(&change.kind) {
        for site in &mut change.uses {
            if matches!(site.confidence, Confidence::Resolved)
                && let Some(i) = site
                    .declaration
                    .as_deref()
                    .and_then(|id| new.by_declaration.get(id))
            {
                site.unresolved_callers =
                    *unresolved.entry(*i).or_insert_with(|| new.unresolved(*i));
            }
        }
    }
    if matches!(change.status, Status::Deleted | Status::Renamed)
        && let Some(id) = prior
    {
        change.uses.extend(new.remaining(old, id, &before));
    }
    if is_callable(&change.kind)
        && let Some(target) = current
    {
        change.indirect = new.indirect(target, &change.uses, unresolved);
    }
    for site in change
        .uses
        .iter()
        .chain(&change.added_uses)
        .chain(&change.removed_uses)
    {
        included.extend(site.declaration.iter().cloned());
    }
    for level in &change.indirect {
        for entry in level {
            included.extend([entry.declaration.clone(), entry.via.clone()]);
        }
    }
    for site in &change.uses {
        if matches!(site.confidence, Confidence::Candidate { .. }) {
            *candidate_counts
                .entry(language(&site.path).unwrap_or("Unknown"))
                .or_default() += 1;
        }
    }
}

impl<'a> ResolvedIndex<'a> {
    fn build(
        snapshot: &'a Snapshot,
        syntax: &SyntaxSet,
        changes: &[Change],
        before: bool,
        limits: &mut Vec<Limit>,
    ) -> Self {
        let registry = create_default_registry();
        let files: Vec<_> = snapshot.sources.keys().cloned().collect();
        let (graph, entities) = EntityGraph::build(snapshot.root(), &files, &registry);
        let mut edges: BTreeMap<String, BTreeSet<(String, &'static str)>> = BTreeMap::new();
        let mut add_edges = |graph: EntityGraph| {
            for edge in graph.edges {
                if edge.ref_type != RefType::Imports {
                    edges
                        .entry(edge.to_entity.to_string())
                        .or_default()
                        .insert((edge.from_entity.to_string(), edge.ref_type.as_str()));
                }
            }
        };
        add_edges(graph);

        let mut by_id = BTreeMap::new();
        let mut by_path: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, entity) in entities.iter().enumerate() {
            by_id.insert(entity.id.clone(), i);
            by_path.entry(entity.file_path.clone()).or_default().push(i);
        }
        let mut declaration_keys: BTreeMap<String, usize> = BTreeMap::new();
        let mut declarations = Vec::new();
        for entity in &entities {
            let base = entity_key(entity, &by_id, &entities);
            let seen = declaration_keys.entry(base.clone()).or_default();
            *seen += 1;
            let changed = changes
                .iter()
                .flat_map(|change| std::iter::once(change).chain(&change.members))
                .any(|change| matches_entity(change, entity, before));
            declarations.push(Declaration {
                id: format!(
                    "{}{}~{}",
                    if before { "before:" } else { "after:" },
                    base,
                    seen
                ),
                path: entity.file_path.clone(),
                name: base_name(&entity.name).into(),
                kind: entity.entity_type.clone(),
                parent_kind: entity
                    .parent_id
                    .as_ref()
                    .and_then(|id| by_id.get(id))
                    .map(|&i| entities[i].entity_type.clone()),
                start: entity.start_line,
                end: entity.end_line,
                changed,
            });
        }

        let tokens = snapshot
            .sources
            .iter()
            .map(|(p, source)| (p.as_str(), Tokens::new(p, source, syntax)))
            .collect();
        let mut sites: BTreeMap<&str, Positions> = BTreeMap::new();
        for (lang, ext) in [("Rust", "rs"), ("Go", "go"), ("Python", "py")] {
            let Some(resolver) = calls::language_for(&format!("source.{ext}")) else {
                continue;
            };
            let facts: Vec<_> = snapshot
                .sources
                .iter()
                .filter(|(path, _)| path.ends_with(&format!(".{ext}")))
                .filter_map(|(path, source)| {
                    if let Some(fact) = calls::lower_source(path, source) {
                        Some((path.as_str(), fact))
                    } else {
                        limits.push(Limit {
                            subject: path.clone(),
                            reason: format!("Could not extract {lang} references"),
                            effect: "Matching names are shown as possible usages".into(),
                        });
                        None
                    }
                })
                .collect();
            let refs: Vec<_> = facts.iter().map(|(path, fact)| (*path, fact)).collect();
            let answers = calls::site_answers(snapshot.root(), resolver, &refs, &entities);
            for ((path, _), answers) in refs.iter().zip(answers) {
                sites.insert(
                    path,
                    answers
                        .into_iter()
                        .map(|(offset, call, answer)| (offset as usize, (call, answer)))
                        .collect(),
                );
            }
            if ext == "rs" {
                // In Cargo, each top-level integration test is a distinct crate. Analyze tests
                // declaring shared modules in isolation so identical `mod` names don't collide.
                let integration: Vec<_> = refs
                    .iter()
                    .copied()
                    .filter(|(path, _)| {
                        is_integration_test(path)
                            && snapshot.sources[*path].lines().any(|line| {
                                line.trim_start().starts_with("mod ")
                                    && line.trim_end().ends_with(';')
                            })
                    })
                    .collect();
                for (test, _) in integration {
                    let related: Vec<_> = refs
                        .iter()
                        .copied()
                        .filter(|(p, _)| *p == test || !is_integration_test(p))
                        .collect();
                    let paths: Vec<_> = files
                        .iter()
                        .filter(|path| path.as_str() == test || !is_integration_test(path))
                        .cloned()
                        .collect();
                    let (test_graph, _) = EntityGraph::build(snapshot.root(), &paths, &registry);
                    add_edges(test_graph);
                    let answers =
                        calls::site_answers(snapshot.root(), resolver, &related, &entities);
                    for ((path, _), answers) in related
                        .into_iter()
                        .zip(answers)
                        .filter(|((p, _), _)| *p == test)
                    {
                        let originals = sites.entry(path).or_default();
                        for (offset, call, answer) in answers {
                            let original = originals
                                .entry(offset as usize)
                                .or_insert((call, answer.clone()));
                            if matches!(
                                original.1,
                                SiteAnswer::External(_) | SiteAnswer::Unknown(_)
                            ) {
                                *original = (call, answer);
                            }
                        }
                    }
                }
            }
        }

        if !before {
            for lang in ["TypeScript", "PHP", "Java", "Kotlin", "Python"] {
                let count = files
                    .iter()
                    .filter(|p| language(p) == Some(lang) && calls::language_for(p).is_none())
                    .count();
                if count > 0 {
                    limits.push(Limit {
                        subject: format!(
                            "{lang} ({count} file{})",
                            crate::report::plural_suffix(count)
                        ),
                        reason: "Individual usages could not be confirmed".into(),
                        effect: "All inferred references are shown as possible usages".into(),
                    });
                }
            }
        }

        let by_declaration = declarations
            .iter()
            .enumerate()
            .map(|(i, d)| (d.id.clone(), i))
            .collect();
        let mut index = Self {
            entities,
            by_id,
            by_path,
            edges,
            sites,
            tokens,
            reverse_calls: BTreeMap::new(),
            declarations,
            by_declaration,
        };
        index.index_calls();
        index
    }

    fn index_calls(&mut self) {
        let mut reverse: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (&path, sites) in &self.sites {
            for (&offset, (call, answer)) in sites {
                if !call {
                    continue;
                }
                let SiteAnswer::Defs(targets) = answer else {
                    continue;
                };
                let [target] = targets.as_slice() else {
                    continue;
                };
                let Some(&target_idx) = self.by_id.get(target) else {
                    continue;
                };
                if !is_callable(&self.entities[target_idx].entity_type) {
                    continue;
                }
                let Some(name) = self.tokens[path].at(offset) else {
                    continue;
                };
                if name.import || name.declaration {
                    continue;
                }
                if let Some(source) = self.owner(path, name) {
                    reverse
                        .entry(target.clone())
                        .or_default()
                        .insert(self.entities[source].id.clone());
                }
            }
        }
        self.reverse_calls = reverse;
    }

    fn target(&self, change: &Change, before: bool) -> Option<usize> {
        let path = if before {
            change.old_path.as_deref().unwrap_or(&change.path)
        } else {
            &change.path
        };
        self.by_path
            .get(path)?
            .iter()
            .copied()
            .filter(|&i| matches_entity(change, &self.entities[i], before))
            .min_by_key(|&i| {
                let entity = &self.entities[i];
                let (_, end) =
                    (if before { change.before } else { change.after }).unwrap_or_default();
                entity.end_line.abs_diff(end)
            })
    }

    fn owner(&self, path: &str, name: Name<'_>) -> Option<usize> {
        self.by_path
            .get(path)?
            .iter()
            .copied()
            .filter(|&i| {
                let e = &self.entities[i];
                e.start_line <= name.line
                    && name.line <= e.end_line
                    && e.start_byte.is_none_or(|start| start <= name.start)
                    && e.end_byte.is_none_or(|end| name.start < end)
            })
            .min_by_key(|&i| {
                let e = &self.entities[i];
                (
                    e.end_line - e.start_line,
                    e.end_byte
                        .zip(e.start_byte)
                        .map_or(usize::MAX, |(a, b)| a - b),
                )
            })
    }

    fn make_use(&self, path: &str, name: Name<'_>, confidence: Confidence, before: bool) -> Use {
        let owner = self
            .owner(path, name)
            .map(|owner| &self.declarations[owner]);
        Use {
            declaration: owner.map(|d| d.id.clone()),
            path: path.into(),
            line: name.line,
            column: name.column,
            changed: owner.is_some_and(|d| d.changed),
            unresolved_callers: 0,
            confidence,
            before,
            context: self.tokens[path].context(name.line),
        }
    }

    fn uses(&self, target: usize, before: bool) -> Vec<Use> {
        let entity = &self.entities[target];
        if entity.entity_type == "impl" {
            return Vec::new();
        }
        let mut results = BTreeMap::new();
        let name = base_name(&entity.name);
        let callable = is_callable(&entity.entity_type);
        let targets_dispatch: BTreeSet<_> = self
            .edges
            .get(&entity.id)
            .into_iter()
            .flatten()
            .filter(|(_, kind)| *kind == "dispatch")
            .map(|(id, _)| id.as_str())
            .collect();
        let definite = calls::language_for(&entity.file_path).is_some();

        if definite {
            for (&path, tokens) in &self.tokens {
                if language(path) != language(&entity.file_path) {
                    continue;
                }
                let sites = self.sites.get(path);
                for (&offset, (call, answer)) in sites.into_iter().flatten() {
                    let Some(token) = tokens.at(offset) else {
                        continue;
                    };
                    if !eligible(&self.entities, self.owner(path, token), target, token) {
                        continue;
                    }
                    let confidence = match answer {
                        SiteAnswer::Defs(ids)
                            if (!callable || *call) && ids.contains(&entity.id) =>
                        {
                            if ids.len() == 1 {
                                Confidence::Resolved
                            } else {
                                candidate("More than one target is possible")
                            }
                        }
                        SiteAnswer::Defs(ids)
                            if *call
                                && ids.iter().any(|id| targets_dispatch.contains(id.as_str())) =>
                        {
                            candidate("Call through a trait or interface")
                        }
                        SiteAnswer::Value(file, value)
                            if !callable && file == &entity.file_path && value == name =>
                        {
                            Confidence::Resolved
                        }
                        _ => continue,
                    };
                    results.insert(
                        (path, token.start),
                        self.make_use(path, token, confidence, before),
                    );
                }
                for token in tokens.named(name) {
                    if results.contains_key(&(path, token.start))
                        || !eligible(&self.entities, self.owner(path, token), target, token)
                        || !matching_shape(entity, token)
                        || !allowed_qualifier(entity, token)
                    {
                        continue;
                    }
                    let answer = sites.and_then(|s| s.get(&token.start));
                    let reason = match answer {
                        Some((_, SiteAnswer::Unknown("calls a value"))) => continue,
                        Some((_, SiteAnswer::Unknown(reason))) => unknown_reason(reason),
                        Some((_, SiteAnswer::External(receiver))) => {
                            if receiver
                                .as_deref()
                                .is_some_and(|typ| !qualifier_fits(entity, typ))
                            {
                                continue;
                            }
                            "The reference resolved outside the repository"
                        }
                        None => "This location could not be resolved",
                        _ => continue,
                    };
                    let place = if entity.entity_type == "enum" {
                        tokens.variant(token).unwrap_or(token)
                    } else {
                        token
                    };
                    results
                        .entry((path, place.start))
                        .or_insert_with(|| self.make_use(path, place, candidate(reason), before));
                }
            }
        } else {
            for (source, edge) in self.edges.get(&entity.id).into_iter().flatten() {
                let Some(&i) = self.by_id.get(source) else {
                    continue;
                };
                let caller = &self.entities[i];
                let path = caller.file_path.as_str();
                let Some(tokens) = self.tokens.get(path) else {
                    continue;
                };
                for token in tokens.named(name).filter(|token| {
                    caller.start_line <= token.line
                        && token.line <= caller.end_line
                        && eligible(&self.entities, self.owner(path, *token), target, *token)
                        && (!callable || token.call || *edge == "refs")
                }) {
                    results.insert(
                        (path, token.start),
                        self.make_use(
                            path,
                            token,
                            candidate("Reference inferred from the dependency graph"),
                            before,
                        ),
                    );
                }
            }
        }
        results.into_values().collect()
    }

    fn remaining(&self, old: &ResolvedIndex<'_>, target: usize, before: &[Use]) -> Vec<Use> {
        let entity = &old.entities[target];
        let name = base_name(&entity.name);
        let former: BTreeSet<_> = before
            .iter()
            .map(|site| legacy_key(site.declaration.as_deref(), &site.path))
            .collect();
        let mut out = Vec::new();
        for (&path, tokens) in &self.tokens {
            if language(path) != language(&entity.file_path) {
                continue;
            }
            for token in tokens.named(name).filter(|t| {
                !t.import
                    && !t.declaration
                    && matching_shape(entity, *t)
                    && allowed_qualifier(entity, *t)
            }) {
                let declaration = self.owner(path, token).map(|i| &self.declarations[i]);
                let key = legacy_key(declaration.map(|d| d.id.as_str()), path);
                if !former.contains(&key) || declaration.is_some_and(|d| d.changed) {
                    continue;
                }
                if self
                    .sites
                    .get(path)
                    .and_then(|sites| sites.get(&token.start))
                    .is_some_and(|(_, answer)| {
                        matches!(
                            answer,
                            SiteAnswer::Defs(_)
                                | SiteAnswer::Value(_, _)
                                | SiteAnswer::Unknown("calls a value")
                        )
                    })
                {
                    continue;
                }
                out.push(self.make_use(
                    path,
                    token,
                    candidate("Unchanged usage of the previous name"),
                    false,
                ));
            }
        }
        out
    }

    fn indirect(
        &self,
        target: usize,
        direct: &[Use],
        unresolved: &mut BTreeMap<usize, usize>,
    ) -> Vec<Vec<Indirect>> {
        let mut seen = BTreeSet::from([target]);
        let mut frontier = BTreeSet::new();
        for site in direct {
            if matches!(site.confidence, Confidence::Resolved)
                && let Some(&i) = site
                    .declaration
                    .as_deref()
                    .and_then(|id| self.by_declaration.get(id))
                && seen.insert(i)
            {
                frontier.insert(i);
            }
        }
        let mut levels = Vec::new();
        while !frontier.is_empty() {
            let mut layer = Vec::new();
            let mut next = BTreeSet::new();
            for parent in frontier {
                let entity = &self.entities[parent];
                for id in self.reverse_calls.get(&entity.id).into_iter().flatten() {
                    let &i = &self.by_id[id];
                    if seen.insert(i) {
                        next.insert(i);
                        layer.push(Indirect {
                            declaration: self.declarations[i].id.clone(),
                            via: self.declarations[parent].id.clone(),
                            unresolved: *unresolved.entry(i).or_insert_with(|| self.unresolved(i)),
                        });
                    }
                }
            }
            if !layer.is_empty() {
                layer.sort_by(|a, b| a.declaration.cmp(&b.declaration));
                levels.push(layer);
            }
            frontier = next;
        }
        levels
    }

    fn unresolved(&self, i: usize) -> usize {
        let entity = &self.entities[i];
        let word = base_name(&entity.name);
        self.tokens
            .iter()
            .filter(|(path, _)| language(path) == language(&entity.file_path))
            .map(|(path, tokens)| {
                tokens
                    .named(word)
                    .filter(|t| {
                        !t.import
                            && !t.declaration
                            && matching_shape(entity, *t)
                            && allowed_qualifier(entity, *t)
                            && !matches!(
                                self.sites
                                    .get(path)
                                    .and_then(|p| p.get(&t.start))
                                    .map(|s| &s.1),
                                Some(
                                    SiteAnswer::Defs(_)
                                        | SiteAnswer::Value(_, _)
                                        | SiteAnswer::Unknown("calls a value")
                                )
                            )
                    })
                    .count()
            })
            .sum()
    }
}

fn eligible(
    entities: &[SemanticEntity],
    owner: Option<usize>,
    target: usize,
    name: Name<'_>,
) -> bool {
    !name.import
        && !name.declaration
        && !name.impl_header
        && owner != Some(target)
        && !owner.is_some_and(|i| {
            let source = &entities[i];
            (source.entity_type == "impl" && name.line == source.start_line)
                || (source.file_path == entities[target].file_path
                    && source.parent_id.as_deref() == Some(&entities[target].id))
        })
}

fn matches_entity(change: &Change, entity: &SemanticEntity, before: bool) -> bool {
    let (path, name, span) = if before {
        (
            change.old_path.as_deref().unwrap_or(&change.path),
            change.old_name.as_deref().unwrap_or(&change.name),
            change.before,
        )
    } else {
        (change.path.as_str(), change.name.as_str(), change.after)
    };
    entity.file_path == path
        && base_name(&entity.name) == name.trim_start_matches("impl ")
        && (entity.entity_type == "impl") == (change.kind == "impl")
        && span.is_some_and(|(start, end)| start <= entity.start_line && entity.end_line <= end)
}

fn is_callable(kind: &str) -> bool {
    matches!(kind, "function" | "method" | "test" | "constructor")
}

fn matching_shape(entity: &SemanticEntity, token: Name<'_>) -> bool {
    !is_callable(&entity.entity_type) || token.call
}

fn allowed_qualifier(entity: &SemanticEntity, token: Name<'_>) -> bool {
    token.method || token.qualifier.is_none_or(|q| qualifier_fits(entity, q))
}

fn qualifier_fits(entity: &SemanticEntity, qualifier: &str) -> bool {
    matches!(qualifier, "Self" | "self" | "super" | "crate")
        || entity
            .file_path
            .split(['/', '.'])
            .any(|part| part == qualifier)
        || entity
            .parent_id
            .as_deref()
            .is_some_and(|id| id.split([':', '@', ' ']).any(|part| part == qualifier))
}

fn entity_key(
    entity: &SemanticEntity,
    ids: &BTreeMap<String, usize>,
    entities: &[SemanticEntity],
) -> String {
    let mut names = vec![base_name(&entity.name)];
    let mut parent = entity.parent_id.as_ref();
    while let Some(&i) = parent.and_then(|id| ids.get(id)) {
        let e = &entities[i];
        let name = base_name(&e.name);
        if names.len() >= 64 {
            break;
        }
        names.push(name);
        parent = e.parent_id.as_ref();
    }
    names.reverse();
    format!(
        "{}::{}::{}",
        entity.file_path,
        entity.entity_type,
        names.join("::")
    )
}

fn is_integration_test(path: &str) -> bool {
    path.rsplit_once("tests/").is_some_and(|(prefix, rest)| {
        (prefix.is_empty() || prefix.ends_with('/')) && !rest.contains('/') && rest.ends_with(".rs")
    })
}

fn candidate(reason: &str) -> Confidence {
    Confidence::Candidate {
        reason: reason.into(),
    }
}

fn unknown_reason(reason: &str) -> &'static str {
    match reason {
        "unknown receiver type" => "The receiver type could not be determined",
        "repo definition without an entity" => "The declaration location could not be determined",
        _ => "The reference target could not be determined",
    }
}

fn legacy_key<'a>(declaration: Option<&'a str>, path: &'a str) -> &'a str {
    declaration
        .and_then(|d| d.split_once(':').map(|(_, rest)| rest))
        .unwrap_or(path)
}

fn use_counts(uses: &[Use]) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for site in uses {
        *counts
            .entry(legacy_key(site.declaration.as_deref(), &site.path))
            .or_default() += 1;
    }
    counts
}

fn subtract(uses: &[Use], counts: &BTreeMap<&str, usize>) -> Vec<Use> {
    let mut counts = counts.clone();
    uses.iter()
        .filter(|site| {
            let key = legacy_key(site.declaration.as_deref(), &site.path);
            let count = counts.entry(key).or_default();
            if *count == 0 {
                true
            } else {
                *count -= 1;
                false
            }
        })
        .cloned()
        .collect()
}
