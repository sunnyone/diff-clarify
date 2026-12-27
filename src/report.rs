use serde::Serialize;

#[derive(Serialize)]
pub struct Report {
    pub version: u32,
    pub range: String,
    pub before: String,
    pub after: Option<String>,
    pub sem_core: Option<&'static str>,
    pub files: Vec<File>,
    pub changes: Vec<Change>,
    pub declarations: Vec<Declaration>,
    pub limits: Vec<Limit>,
}

#[derive(Serialize)]
pub struct File {
    pub id: String,
    pub path: String,
    pub old_path: Option<String>,
    pub status: Status,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Status {
    Added,
    Deleted,
    Modified,
    Moved,
    Renamed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "Added",
            Self::Deleted => "Deleted",
            Self::Modified => "Modified",
            Self::Moved => "Moved",
            Self::Renamed => "Renamed",
        }
    }

    pub fn mark(self) -> &'static str {
        match self {
            Self::Added => "+",
            Self::Deleted => "−",
            Self::Modified => "~",
            Self::Moved => "↗",
            Self::Renamed => "→",
        }
    }

    pub fn class(self) -> &'static str {
        match self {
            Self::Added => "Added",
            Self::Deleted => "Deleted",
            Self::Modified => "Modified",
            Self::Moved => "Moved",
            Self::Renamed => "Renamed",
        }
    }
}

#[derive(Serialize)]
pub struct Line {
    pub id: String,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
    pub emphasis: Vec<(usize, usize)>,
    pub change: Option<String>,
}

#[derive(Serialize)]
pub struct Change {
    pub id: String,
    pub path: String,
    pub old_path: Option<String>,
    pub name: String,
    pub old_name: Option<String>,
    pub parent: Option<String>,
    pub parent_kind: Option<String>,
    pub members: Vec<Change>,
    pub kind: String,
    pub status: Status,
    pub before: Option<(usize, usize)>,
    pub after: Option<(usize, usize)>,
    pub uses: Vec<Use>,
    pub indirect: Vec<Vec<Indirect>>,
    pub added_uses: Vec<Use>,
    pub removed_uses: Vec<Use>,
}

#[derive(Clone, Serialize)]
pub struct Use {
    pub declaration: Option<String>,
    pub path: String,
    pub line: usize,
    pub column: usize,
    pub changed: bool,
    pub unresolved_callers: usize,
    pub confidence: Confidence,
    pub before: bool,
    pub context: Vec<String>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind")]
pub enum Confidence {
    Resolved,
    Candidate { reason: String },
}

#[derive(Serialize)]
pub struct Indirect {
    pub declaration: String,
    pub via: String,
    pub unresolved: usize,
}

#[derive(Clone, Serialize)]
pub struct Declaration {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: String,
    #[serde(skip)]
    pub parent_kind: Option<String>,
    pub start: usize,
    pub end: usize,
    pub changed: bool,
}

#[derive(Serialize)]
pub struct Limit {
    pub subject: String,
    pub reason: String,
    pub effect: String,
}

pub fn plural_suffix(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

impl Limit {
    pub const UNSUPPORTED_LANGUAGE: &str = "Unsupported language";

    pub fn unsupported(&self) -> bool {
        self.reason == Self::UNSUPPORTED_LANGUAGE
    }
}

impl std::fmt::Display for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}. {}.", self.subject, self.reason, self.effect)
    }
}
