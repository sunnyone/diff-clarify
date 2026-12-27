use anyhow::{Context, Result};
use gix::bstr::ByteSlice;
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path},
};

use super::language;
use crate::report::Limit;

pub struct Snapshot {
    directory: tempfile::TempDir,
    pub sources: BTreeMap<String, String>,
}

impl Snapshot {
    pub fn root(&self) -> &Path {
        self.directory.path()
    }

    pub fn new(
        repo: &gix::Repository,
        tree: &gix::Tree<'_>,
        limits: &mut Vec<Limit>,
    ) -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let mut sources = BTreeMap::new();
        for entry in tree.traverse().breadthfirst.files()? {
            let label = entry.filepath.to_str_lossy();
            let name = label.rsplit('/').next().unwrap_or(&label);
            let manifest = matches!(
                name,
                "Cargo.toml"
                    | "go.mod"
                    | "go.work"
                    | "pyproject.toml"
                    | "package.json"
                    | "tsconfig.json"
                    | "composer.json"
            );
            if !manifest && language(&label).is_none() {
                continue;
            }
            let path = Path::new(label.as_ref());
            if !entry.mode.is_blob()
                || entry.filepath.to_str().is_err()
                || !path
                    .components()
                    .all(|c| matches!(c, Component::Normal(n) if !n.eq_ignore_ascii_case(".git")))
            {
                limits.push(Limit {
                    subject: label.into_owned(),
                    reason: "This file could not be extracted as a regular source file".into(),
                    effect: "This file was excluded from impact analysis".into(),
                });
                continue;
            }
            let data = repo.find_blob(entry.oid)?.take_data();
            if data.contains(&0) {
                continue;
            }
            let Ok(text) = String::from_utf8(data) else {
                limits.push(Limit {
                    subject: label.into_owned(),
                    reason: "This file is not valid UTF-8".into(),
                    effect: "This file was excluded from impact analysis".into(),
                });
                continue;
            };
            let dest = directory.path().join(path);
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::write(&dest, &text)
                .with_context(|| format!("Could not save '{label}' for analysis"))?;
            if !manifest {
                sources.insert(label.into_owned(), text);
            }
        }
        Ok(Self { directory, sources })
    }
}
