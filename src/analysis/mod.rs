mod impact;
mod snapshot;
mod tokens;
pub use impact::impacts;
mod structure;

pub use structure::structure;

pub const VERSION: &str = "0.30.1";

fn base_name(name: &str) -> &str {
    name.rsplit_once("@L")
        .filter(|(_, suffix)| {
            suffix
                .split('#')
                .next()
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        })
        .map_or(name, |(base, _)| base)
}

fn language(path: &str) -> Option<&'static str> {
    match path.rsplit_once('.')?.1 {
        "rs" => Some("Rust"),
        "ts" | "tsx" | "mts" | "cts" => Some("TypeScript"),
        "go" => Some("Go"),
        "php" | "phtml" => Some("PHP"),
        "py" | "pyi" => Some("Python"),
        "java" => Some("Java"),
        "kt" | "kts" => Some("Kotlin"),
        _ => None,
    }
}
