use gix::diff::blob::Algorithm as GitAlgorithm;
use imara_diff::{Algorithm, Diff, InternedInput};

use crate::{
    range::Delta,
    report::{File, Line},
};

pub fn file(delta: &Delta, algorithm: GitAlgorithm) -> File {
    let id = format!("file:{}", delta.path);
    let (lines, added, removed) = if delta.binary {
        (Vec::new(), 0, 0)
    } else if delta.type_change {
        let (mut lines, _, removed) = diff(
            &id,
            delta.before.as_deref().unwrap_or_default(),
            &[],
            algorithm,
        );
        let (added_lines, added, _) = diff(
            &id,
            &[],
            delta.after.as_deref().unwrap_or_default(),
            algorithm,
        );
        lines.extend(added_lines);
        (lines, added, removed)
    } else {
        diff(
            &id,
            delta.before.as_deref().unwrap_or_default(),
            delta.after.as_deref().unwrap_or_default(),
            algorithm,
        )
    };
    File {
        id,
        path: delta.path.clone(),
        old_path: delta.old_path.clone(),
        status: delta.status,
        added,
        removed,
        binary: delta.binary,
        lines,
    }
}

fn diff(id: &str, old: &[u8], new: &[u8], algorithm: GitAlgorithm) -> (Vec<Line>, usize, usize) {
    let old: Vec<_> = old.split_inclusive(|b| *b == b'\n').collect();
    let new: Vec<_> = new.split_inclusive(|b| *b == b'\n').collect();
    let mut input = InternedInput::default();
    input.update_before(old.iter().copied());
    input.update_after(new.iter().copied());
    let algorithm = match algorithm {
        GitAlgorithm::Histogram => Algorithm::Histogram,
        GitAlgorithm::Myers => Algorithm::Myers,
        GitAlgorithm::MyersMinimal => Algorithm::MyersMinimal,
    };
    let mut diff = Diff::compute(algorithm, &input);
    diff.postprocess_lines(&input);
    let mut lines = Vec::new();
    let mut previous_end = 0;
    let mut added = 0;
    let mut removed = 0;
    let mut hunks = diff.hunks().peekable();
    while let Some(hunk) = hunks.next() {
        let start_old = hunk.before.start as usize;
        let start_new = hunk.after.start as usize;
        let end_old = hunk.before.end as usize;
        let end_new = hunk.after.end as usize;
        let context = start_old.saturating_sub(previous_end).min(3);
        for offset in (1..=context).rev() {
            lines.push(line(
                id,
                Some(start_old - offset),
                Some(start_new - offset),
                old[start_old - offset],
            ));
        }
        let from = lines.len();
        for (pos, bytes) in old.iter().enumerate().take(end_old).skip(start_old) {
            lines.push(line(id, Some(pos), None, bytes));
        }
        for (pos, bytes) in new.iter().enumerate().take(end_new).skip(start_new) {
            lines.push(line(id, None, Some(pos), bytes));
        }
        let deleted = end_old - start_old;
        let inserted = end_new - start_new;
        for n in 0..deleted.min(inserted) {
            let (left, right) = lines[from..].split_at_mut(deleted);
            emphasize(&mut left[n], &mut right[n]);
        }
        removed += deleted;
        added += inserted;
        let next_start = hunks
            .peek()
            .map_or(old.len(), |hunk| hunk.before.start as usize);
        let trailing = (next_start - end_old).min(3);
        for offset in 0..trailing {
            lines.push(line(
                id,
                Some(end_old + offset),
                Some(end_new + offset),
                old[end_old + offset],
            ));
        }
        previous_end = end_old + trailing;
    }
    (lines, added, removed)
}

fn line(id: &str, old: Option<usize>, new: Option<usize>, bytes: &[u8]) -> Line {
    let old = old.map(|n| n + 1);
    let new = new.map(|n| n + 1);
    let suffix = new.map_or_else(|| format!("old-{}", old.unwrap()), |n| format!("new-{n}"));
    Line {
        id: format!("{id}:{suffix}"),
        old,
        new,
        text: String::from_utf8_lossy(bytes.strip_suffix(b"\n").unwrap_or(bytes)).into(),
        emphasis: Vec::new(),
        change: None,
    }
}

fn emphasize(old: &mut Line, new: &mut Line) {
    fn tokens(text: &str) -> (Vec<usize>, Vec<&str>) {
        let mut starts = vec![0];
        let mut word = None;
        for (pos, c) in text.char_indices() {
            let current = c.is_alphanumeric() || c == '_';
            if pos > 0 && (!current || word != Some(current)) {
                starts.push(pos);
            }
            word = Some(current);
        }
        if !text.is_empty() {
            starts.push(text.len());
        }
        let parts = starts
            .windows(2)
            .map(|pair| &text[pair[0]..pair[1]])
            .collect();
        (starts, parts)
    }
    let (a, old_tokens) = tokens(&old.text);
    let (b, new_tokens) = tokens(&new.text);
    let mut input = InternedInput::default();
    input.update_before(old_tokens.into_iter());
    input.update_after(new_tokens.into_iter());
    for hunk in Diff::compute(Algorithm::Myers, &input).hunks() {
        if !hunk.before.is_empty() {
            old.emphasis
                .push((a[hunk.before.start as usize], a[hunk.before.end as usize]));
        }
        if !hunk.after.is_empty() {
            new.emphasis
                .push((b[hunk.after.start as usize], b[hunk.after.end as usize]));
        }
    }
}
