use serde_json::Value;
use std::{
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    success(
        Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap(),
    )
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_diff-clarify"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

fn init(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Fixture"]);
    git(root, &["config", "user.email", "fixture@example.invalid"]);
    git(root, &["config", "diff.renames", "true"]);
}

fn compare(root: &Path, output: &Path, args: &[&str]) -> Value {
    let html = output.join("report.html");
    let json = output.join("report.json");
    let mut invocation = args.to_vec();
    invocation.extend([
        "-o",
        html.to_str().unwrap(),
        "--json",
        json.to_str().unwrap(),
    ]);
    success(run(root, &invocation));
    let actual: Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    let mut cli = vec!["diff", "--numstat", "-z"];
    cli.extend(args);
    let stats = git(root, &cli);
    let mut expected = std::collections::BTreeMap::new();
    let mut cols = stats.split(|&c| c == 0).filter(|column| !column.is_empty());
    while let Some(stat) = cols.next() {
        let mut parts = std::str::from_utf8(stat).unwrap().splitn(3, '\t');
        let number = |part: &str| {
            if part == "-" {
                0
            } else {
                part.parse::<u64>().unwrap()
            }
        };
        let added = number(parts.next().unwrap());
        let removed = number(parts.next().unwrap());
        let path = parts.next().unwrap();
        let (old, path) = if path.is_empty() {
            (
                Some(std::str::from_utf8(cols.next().unwrap()).unwrap()),
                std::str::from_utf8(cols.next().unwrap()).unwrap(),
            )
        } else {
            (None, path)
        };
        expected.insert(path, (added, removed, old));
    }
    let got: std::collections::BTreeMap<_, _> = actual["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap(),
                (
                    f["added"].as_u64().unwrap(),
                    f["removed"].as_u64().unwrap(),
                    f["old_path"].as_str(),
                ),
            )
        })
        .collect();
    assert_eq!(got, expected, "Range {args:?}");
    actual
}

#[test]
fn git_ranges_and_worktree() {
    let repo = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let root = repo.path();
    init(root);
    let write = |path, content| std::fs::write(root.join(path), content).unwrap();
    write("renamed.txt", "1\n2\n3\n4\n5\n");
    write("lines.txt", "a\nb\nc\nd\n");
    write("binary.bin", "\0abc");
    write("removed.txt", "remove");
    write("mode.txt", "mode");
    write(".gitattributes", "*.txt text eol=lf\nopaque.data -diff\n");
    write("opaque.data", "opaque before\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    git(root, &["branch", "feature"]);
    write("main.txt", "main\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "main"]);
    git(root, &["checkout", "-q", "feature"]);
    git(root, &["mv", "renamed.txt", "moved.txt"]);
    write("moved.txt", "1\n2\n3\n4\n5\n6\n");
    write("binary.bin", "\0def");
    write("opaque.data", "opaque after\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "feature"]);
    for args in [
        &["main..feature"][..],
        &["main...feature"],
        &["main", "feature"],
        &["main..."],
        &["..main"],
    ] {
        compare(root, out.path(), args);
    }

    git(root, &["config", "diff.renames", "false"]);
    compare(root, out.path(), &["main...feature"]);
    git(root, &["config", "diff.renames", "true"]);
    write("lines.txt", "a\r\nc\r\nd\r\ne\r\n");
    git(root, &["rm", "--cached", "removed.txt"]);
    write("intent.txt", "intent\n");
    git(root, &["add", "-N", "intent.txt"]);
    write("untracked.txt", "skip\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.join("mode.txt"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    let result = compare(root, out.path(), &["main"]);
    assert!(result["after"].is_null());

    let invalid = out.path().join("invalid.html");
    let result = run(root, &["missing", "-o", invalid.to_str().unwrap()]);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("missing"));
    assert!(!invalid.exists());
}

#[test]
fn language_confidence_and_reproducibility() {
    let repo = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let root = repo.path();
    init(root);
    let sources = [
        (
            "sample.rs",
            concat!(
                "struct Counter;\n",
                "impl Counter {\n",
                "    fn target(&self) -> i32 { 10 }\n",
                "}\n",
                "fn direct(counter: Counter) -> i32 {\n",
                "    counter.target()\n",
                "}\n",
                "fn second(counter: Counter) -> i32 {\n",
                "    direct(counter)\n",
                "}\n",
                "struct Other;\n",
                "impl Other { fn target(&self) -> i32 { 9 } }\n",
                "fn unrelated(other: Other) -> i32 { other.target() }\n",
                "macro_rules! receiver { () => { Counter }; }\n",
                "fn via_macro() -> i32 { receiver!().target() }\n",
            ),
            "target",
        ),
        (
            "sample.go",
            "package example\nfunc Target() int {\n    return 10\n}\nfunc Direct() int {\n    return Target()\n}\nfunc Second() int {\n    return Direct()\n}\nfunc Other() int {\n    Target := func() int { return 9 }\n    return Target()\n}\n",
            "Target",
        ),
        (
            "sample.py",
            "def target():\n    return 10\n\ndef direct():\n    return target()\n\ndef second():\n    return direct()\n\ndef other():\n    target = lambda: 9\n    return target()\n",
            "target",
        ),
        (
            "sample.ts",
            "export function target(): number {\n    return 10;\n}\nexport function direct(): number {\n    return target();\n}\n",
            "target",
        ),
        (
            "sample.php",
            "<?php\nfunction target(): int {\n    return 10;\n}\nfunction direct(): int {\n    return target();\n}\n",
            "target",
        ),
        (
            "Sample.java",
            "class Sample {\n    int target() {\n        return 10;\n    }\n    int direct() {\n        return target();\n    }\n}\n",
            "target",
        ),
        (
            "Sample.kt",
            "class Sample {\n    fun target(): Int {\n        return 10\n    }\n    fun direct(): Int {\n        return target()\n    }\n}\n",
            "target",
        ),
    ];
    for (path, source, _) in sources {
        std::fs::write(root.join(path), source).unwrap();
    }
    std::fs::write(root.join("odd.zig"), "before\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    for (path, source, _) in sources {
        std::fs::write(root.join(path), source.replace("10", "100")).unwrap();
    }
    std::fs::write(root.join("odd.zig"), "after\n").unwrap();
    let html = out.path().join("report.html");
    let json = out.path().join("report.json");
    let invocation = [
        "HEAD",
        "-o",
        html.to_str().unwrap(),
        "--json",
        json.to_str().unwrap(),
    ];
    let first = run(root, &invocation);
    assert!(String::from_utf8_lossy(&first.stderr).contains("Unsupported language in 1 file"));
    success(first);
    let first_html = std::fs::read(&html).unwrap();
    let first_json = std::fs::read(&json).unwrap();
    success(run(root, &invocation));
    assert_eq!(std::fs::read(html).unwrap(), first_html);
    assert_eq!(std::fs::read(json).unwrap(), first_json);
    assert!(String::from_utf8_lossy(&first_html).contains("Unsupported language in 1 file"));

    let report: Value = serde_json::from_slice(&first_json).unwrap();
    for (i, (path, _, name)) in sources.iter().enumerate() {
        let change = report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["path"] == *path && c["name"] == *name)
            .unwrap_or_else(|| panic!("{path}:{name}"));
        let sites = change["uses"].as_array().unwrap();
        let confirmed = sites
            .iter()
            .filter(|site| site["confidence"]["kind"] == "Resolved")
            .count();
        if i == 0 {
            let positions: Vec<_> = sites
                .iter()
                .map(|site| {
                    (
                        site["line"].as_u64().unwrap(),
                        site["confidence"]["kind"].as_str().unwrap(),
                    )
                })
                .collect();
            // The typed call is confirmed. The macro receiver leaves a possible usage.
            // The call to the unrelated method is excluded.
            assert_eq!(positions, [(6, "Resolved"), (15, "Candidate")]);
        }
        if i < 3 {
            assert_eq!(confirmed, 1, "{path}: {sites:?}");
            assert!(
                sites.iter().any(
                    |site| site["changed"] == false && site["confidence"]["kind"] == "Resolved"
                ),
                "{path}"
            );
            assert_eq!(change["indirect"].as_array().unwrap().len(), 1, "{path}");
        } else {
            assert_eq!(confirmed, 0, "{path}");
            assert!(!sites.is_empty(), "{path}: No possible usages");
        }
    }
}

#[test]
fn declaration_move_and_comments() {
    let repo = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let root = repo.path();
    init(root);
    let moved = "fn moved() -> i32 {\n    5\n}\n";
    let stayed = "fn stayed() -> i32 {\n    7\n}\n";
    std::fs::write(
        root.join("from.rs"),
        format!("{moved}\n/// Before\n{stayed}"),
    )
    .unwrap();
    std::fs::write(root.join("to.rs"), "fn kept() {}\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    std::fs::write(root.join("from.rs"), format!("/// After\n{stayed}")).unwrap();
    std::fs::write(root.join("to.rs"), format!("fn kept() {{}}\n\n{moved}")).unwrap();
    let report = compare(root, out.path(), &["HEAD"]);
    let changes = report["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    let moved = changes.iter().find(|c| c["name"] == "moved").unwrap();
    assert_eq!(moved["status"], "Moved");
    assert_eq!(moved["old_path"], "from.rs");
    assert_eq!(moved["path"], "to.rs");
    let stayed = changes.iter().find(|c| c["name"] == "stayed").unwrap();
    assert_eq!(stayed["status"], "Modified");
    assert_eq!(stayed["after"][0], 1);
}
