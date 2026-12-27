use anyhow::{Context, Result, bail};
use gix::bstr::{BStr, BString, ByteSlice};
use gix::objs::tree::{EntryKind, EntryMode};

use crate::report::Status;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct InvalidRange(pub String);

pub struct Range<'repo> {
    pub label: String,
    pub before: gix::Tree<'repo>,
    pub after: gix::Tree<'repo>,
    pub before_commit: String,
    pub after_commit: Option<String>,
    pub notices: Vec<String>,
    pub filename: String,
}

pub struct Delta {
    pub path: String,
    pub old_path: Option<String>,
    pub status: Status,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
    pub binary: bool,
    pub source: bool,
    pub type_change: bool,
}

fn commit<'r>(repo: &'r gix::Repository, name: &str) -> Result<gix::Commit<'r>> {
    repo.rev_parse_single(name)
        .and_then(|id| id.object())
        .and_then(|obj| obj.peel_to_commit())
        .map_err(|err| {
            InvalidRange(format!("Could not resolve '{name}' to a commit: {err}")).into()
        })
}

fn head_if_empty(name: &str) -> &str {
    if name.is_empty() { "HEAD" } else { name }
}

pub fn resolve<'r>(repo: &'r gix::Repository, args: &[String]) -> Result<Range<'r>> {
    let (left, right, merge) = match args {
        [left, right] if !left.contains("..") && !right.contains("..") => {
            (left.as_str(), Some(right.as_str()), false)
        }
        [spec] if spec.contains("...") => {
            let (left, right) = spec.split_once("...").unwrap();
            (head_if_empty(left), Some(head_if_empty(right)), true)
        }
        [spec] if spec.contains("..") => {
            let (left, right) = spec.split_once("..").unwrap();
            (head_if_empty(left), Some(head_if_empty(right)), false)
        }
        [spec] => (spec.as_str(), None, false),
        _ => {
            return Err(InvalidRange("Specify a range as A, A..B, A...B, or A B".into()).into());
        }
    };
    let a = commit(repo, left)?;
    let b = right.map(|right| commit(repo, right)).transpose()?;
    let mut notices = Vec::new();
    let base = if merge {
        let id = repo
            .merge_base(a.id, b.as_ref().unwrap().id)?
            .ok_or_else(|| {
                InvalidRange(format!(
                    "No merge base between '{left}' and '{}'",
                    right.unwrap()
                ))
            })?;
        id.object()?.into_commit()
    } else {
        a
    };
    let before_commit = base.id.to_string();
    let before = base.tree()?;
    let after_commit = b.as_ref().map(|commit| commit.id.to_string());
    let after = if let Some(b) = b {
        b.tree()?
    } else {
        if repo.workdir().is_none() {
            return Err(InvalidRange(
                "A working tree is required when specifying one commit".into(),
            )
            .into());
        }
        if let Ok(head) = repo.head_commit()
            && head.id != base.id
            && repo
                .merge_base(base.id, head.id)?
                .is_some_and(|id| id.detach() != base.id)
        {
            notices.push(format!("Use '{left}...' to compare from the merge base."));
        }
        worktree(repo, &mut notices)?
    };
    let name = repo
        .workdir()
        .unwrap_or_else(|| repo.git_dir())
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("repo");
    let filename = format!(
        "{}-{}-{}.html",
        filename_part(name),
        filename_part(left),
        filename_part(right.unwrap_or("worktree"))
    );
    Ok(Range {
        label: args.join(" "),
        before,
        after,
        before_commit,
        after_commit,
        notices,
        filename,
    })
}

fn filename_part(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

fn worktree<'r>(repo: &'r gix::Repository, notices: &mut Vec<String>) -> Result<gix::Tree<'r>> {
    use gix::index::entry::{Flags, Mode, Stage};

    let (mut filters, index) = repo.filter_pipeline(None)?;
    let mut walk = repo.dirwalk_options()?;
    walk.set_emit_untracked(gix::dir::walk::EmissionMode::Matching);
    let mut untracked = 0;
    for result in repo.dirwalk_iter(
        index.clone(),
        std::iter::empty::<BString>(),
        Default::default(),
        walk,
    )? {
        if result?.entry.status == gix::dir::entry::Status::Untracked {
            untracked += 1;
        }
    }
    if untracked > 0 {
        notices.push(format!(
            "Excluded {untracked} untracked file{} from the diff.",
            crate::report::plural_suffix(untracked)
        ));
    }

    // The index selects tracked paths, while the filter pipeline supplies their current data.
    // The repository stores the synthetic objects in memory only.
    let mut editor = repo.edit_tree(repo.empty_tree().id)?;
    let trust_mode = repo
        .config_snapshot()
        .boolean("core.fileMode")
        .unwrap_or(true);
    let has_symlinks = repo
        .config_snapshot()
        .boolean("core.symlinks")
        .unwrap_or(true);
    for entry in index.entries() {
        let path = entry.path(&index);
        if entry.stage() != Stage::Unconflicted {
            bail!("Cannot compare the working tree while '{path}' has unresolved conflicts");
        }
        let indexed_kind = match entry.mode {
            Mode::FILE => EntryKind::Blob,
            Mode::FILE_EXECUTABLE => EntryKind::BlobExecutable,
            Mode::SYMLINK => EntryKind::Link,
            Mode::COMMIT => EntryKind::Commit,
            Mode::DIR => EntryKind::Tree,
            _ => bail!("Unsupported index mode for '{path}'"),
        };
        if entry.mode.is_sparse()
            || entry
                .flags
                .intersects(Flags::SKIP_WORKTREE | Flags::ASSUME_VALID)
        {
            editor.upsert(path, indexed_kind, entry.id)?;
            continue;
        }
        if let Some((id, mut kind, _)) = filters.worktree_file_to_object(path, &index)? {
            if !trust_mode
                && matches!(indexed_kind, EntryKind::Blob | EntryKind::BlobExecutable)
                && matches!(kind, EntryKind::Blob | EntryKind::BlobExecutable)
            {
                kind = indexed_kind;
            }
            if !has_symlinks && indexed_kind == EntryKind::Link && kind == EntryKind::Blob {
                kind = indexed_kind;
            }
            editor.upsert(path, kind, id)?;
        } else if indexed_kind == EntryKind::Commit {
            editor.upsert(path, indexed_kind, entry.id)?;
        }
    }
    Ok(editor.write()?.object()?.into_tree())
}

pub fn deltas(repo: &gix::Repository, range: &Range<'_>) -> Result<Vec<Delta>> {
    use gix::object::tree::diff::ChangeDetached::*;

    use gix::worktree::stack::state::attributes::Source;
    let index = repo.index_or_load_from_head_or_empty()?;
    let source = if repo.is_bare() {
        Source::IdMapping
    } else {
        Source::WorktreeThenIdMapping
    };
    let mut attributes = repo.attributes_only(&index, source)?;
    let mut attr_matches = gix::attrs::search::Outcome::default();
    let mut out = Vec::new();
    for change in repo.diff_tree_to_tree(&range.before, &range.after, None)? {
        let (path, old_path, status, old, new) = match change {
            Addition {
                location,
                entry_mode,
                id,
                ..
            } => (location, None, Status::Added, None, Some((entry_mode, id))),
            Deletion {
                location,
                entry_mode,
                id,
                ..
            } => (
                location,
                None,
                Status::Deleted,
                Some((entry_mode, id)),
                None,
            ),
            Modification {
                location,
                previous_entry_mode,
                previous_id,
                entry_mode,
                id,
            } => (
                location,
                None,
                Status::Modified,
                Some((previous_entry_mode, previous_id)),
                Some((entry_mode, id)),
            ),
            Rewrite {
                source_location,
                source_entry_mode,
                source_id,
                location,
                entry_mode,
                id,
                copy,
                ..
            } => (
                location,
                Some(source_location),
                if copy { Status::Added } else { Status::Renamed },
                Some((source_entry_mode, source_id)),
                Some((entry_mode, id)),
            ),
        };
        if [old, new]
            .into_iter()
            .flatten()
            .all(|(mode, _)| mode.is_tree())
        {
            continue;
        }
        let before = blob(repo, old)?;
        let after = blob(repo, new)?;
        let detected_binary = [&before, &after]
            .into_iter()
            .flatten()
            .any(|bytes| bytes.iter().take(8000).any(|b| *b == 0));
        let binary = if attributes
            .at_entry(path.as_bstr(), None)?
            .matching_attributes(&mut attr_matches)
        {
            attr_matches
                .iter()
                .find(|m| m.assignment.name.as_str() == "diff")
                .and_then(|m| match m.assignment.state {
                    gix::attrs::StateRef::Unset => Some(true),
                    gix::attrs::StateRef::Set => Some(false),
                    gix::attrs::StateRef::Value(driver) => {
                        let key = format!("diff.{}.binary", driver.as_bstr());
                        (key != "diff..binary")
                            .then(|| repo.config_snapshot().boolean(key.as_str()))
                            .flatten()
                    }
                    _ => None,
                })
                .unwrap_or(detected_binary)
        } else {
            detected_binary
        };
        let path = path_label(path.as_bstr());
        let old_path = old_path.as_ref().map(|path| path_label(path.as_bstr()));
        let type_change = old.zip(new).is_some_and(|((old, _), (new, _))| {
            old.kind() != new.kind() && !(old.is_blob() && new.is_blob())
        });
        let source = [&old, &new]
            .into_iter()
            .flatten()
            .all(|(mode, _)| mode.is_blob());
        out.push(Delta {
            path,
            old_path,
            status,
            before,
            after,
            binary,
            source,
            type_change,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn blob(
    repo: &gix::Repository,
    object: Option<(EntryMode, gix::ObjectId)>,
) -> Result<Option<Vec<u8>>> {
    let Some((mode, id)) = object else {
        return Ok(None);
    };
    Ok(match mode.kind() {
        EntryKind::Blob | EntryKind::BlobExecutable | EntryKind::Link => Some(
            repo.find_blob(id)
                .with_context(|| format!("Git object {id}"))?
                .take_data(),
        ),
        EntryKind::Commit => Some(format!("Subproject commit {id}\n").into_bytes()),
        EntryKind::Tree => None,
    })
}

fn path_label(path: &BStr) -> String {
    if let Ok(text) = path.to_str() {
        return text.into();
    }
    let mut label = String::new();
    for &byte in path.as_bytes() {
        if byte.is_ascii_graphic() && byte != b'\\' {
            label.push(char::from(byte));
        } else {
            label.push_str(&format!("\\x{byte:02x}"));
        }
    }
    label
}
