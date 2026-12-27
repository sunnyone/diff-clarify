mod analysis;
mod html;
mod lines;
mod range;
mod report;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result};
use clap::Parser;
use report::{Report, plural_suffix};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Comparison range (A, A..B, A...B, or A B)
    #[arg(value_name = "RANGE", num_args = 1..=2)]
    range: Vec<String>,

    /// Write the HTML report to this file
    #[arg(short = 'o', value_name = "FILE")]
    output: Option<PathBuf>,

    /// Write the JSON report to this file
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,

    /// Open the HTML report in a browser
    #[arg(long)]
    open: bool,
}

fn run(args: Args) -> Result<()> {
    let repo = gix::discover(".")
        .context("Could not open a Git repository")?
        .with_object_memory();
    let range = range::resolve(&repo, &args.range)?;
    for notice in &range.notices {
        eprintln!("{notice}");
    }
    let deltas = range::deltas(&repo, &range)?;
    if deltas.is_empty() {
        println!("No differences found.");
        return Ok(());
    }
    let algorithm = repo.diff_algorithm()?;
    let mut report = Report {
        version: 1,
        range: range.label.clone(),
        before: range.before_commit.clone(),
        after: range.after_commit.clone(),
        sem_core: Some(analysis::VERSION),
        files: deltas
            .iter()
            .map(|delta| lines::file(delta, algorithm))
            .collect(),
        changes: Vec::new(),
        declarations: Vec::new(),
        limits: Vec::new(),
    };
    analysis::structure(&deltas, &mut report);
    analysis::impacts(&repo, &range, &mut report)?;
    let unsupported: Vec<_> = report
        .limits
        .iter()
        .filter(|limit| limit.unsupported())
        .collect();
    if !unsupported.is_empty() {
        let examples = unsupported
            .iter()
            .take(3)
            .map(|limit| limit.subject.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let more = if unsupported.len() > 3 { ", …" } else { "" };
        let count = unsupported.len();
        eprintln!(
            "Unsupported language in {count} file{} ({examples}{more})",
            plural_suffix(count)
        );
    }
    for limit in report.limits.iter().filter(|limit| !limit.unsupported()) {
        eprintln!("{limit}");
    }
    let output = args.output.unwrap_or_else(|| PathBuf::from(range.filename));
    if let Some(json) = &args.json
        && output_path(&output)? == output_path(json)?
    {
        anyhow::bail!("Choose different output files for HTML and JSON");
    }
    let body = html::render(&report)?;
    let json = args
        .json
        .map(|path| serde_json::to_vec_pretty(&report).map(|body| (path, body)))
        .transpose()?;
    if let Some((path, body)) = json {
        write(&path, &body)?;
    }
    write(&output, body.as_bytes())?;
    println!("Wrote HTML report to {}", output.display());
    if args.open {
        open(&output)?;
    }
    Ok(())
}

fn output_path(path: &Path) -> Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let filename = path
        .file_name()
        .context("An output file name is required")?;
    Ok(parent
        .canonicalize()
        .with_context(|| format!("Output directory '{}'", parent.display()))?
        .join(filename))
}

fn write(path: &Path, body: &[u8]) -> Result<()> {
    use std::io::Write;

    let dest = output_path(path)?;
    let mut file = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
    file.write_all(body)?;
    file.persist(&dest)
        .with_context(|| format!("Could not write to '{}'", path.display()))?;
    Ok(())
}

fn open(path: &Path) -> Result<()> {
    let path = path.canonicalize()?;
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = std::process::Command::new("explorer");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    command
        .arg(path)
        .spawn()
        .context("Could not open the browser")?;
    Ok(())
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err:#}");
            ExitCode::from(if err.is::<range::InvalidRange>() {
                2
            } else {
                1
            })
        }
    }
}
