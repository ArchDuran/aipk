//! `aipk eval [pkg|dir] [--json] [--publish]` (E10-01): every quality suite against §11.

use aipk_guard::quality::{self, Options, Suite};
use anyhow::{Context, Result};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {
    /// Twin source directory, template id (`template:sre-senior`) or package
    #[arg(default_value = ".")]
    path: String,
    /// Machine-readable report (for CI)
    #[arg(long)]
    json: bool,
    /// Also check the template publication thresholds (§10)
    #[arg(long)]
    publish: bool,
}

pub fn run(a: Args) -> Result<()> {
    let (bytes, suite) = if let Some(id) = a.path.strip_prefix("template:") {
        let dir = std::env::temp_dir().join(format!("aipk-eval-{id}-{}", std::process::id()));
        aipk_core::templates::extract(id, &dir)?;
        let r = build(&dir)?;
        let suite = Suite::from_dir(&dir);
        std::fs::remove_dir_all(&dir).ok();
        (r, suite)
    } else {
        let path = PathBuf::from(&a.path);
        if path.is_dir() {
            (build(&path)?, Suite::from_dir(&path))
        } else {
            let (pkg, _) =
                aipk_core::trust::open(&path, None, &aipk_core::trust::Trust::for_package(&path))?;
            let suite = match pkg.text(aipk_core::package::EVAL)? {
                Some(t) => serde_json::from_str(&t).context("EVAL")?,
                None => Suite::default(),
            };
            (std::fs::read(&path)?, suite)
        }
    };
    let pkg = aipk_core::package::read_bytes(&bytes)?;
    let twin = aipk_core::runtime::Twin::from_package(&pkg)?;
    let engine =
        aipk_guard::engine::Engine::from_package(&pkg, aipk_guard::classify::Rules::builtin()?)?;
    let report = quality::evaluate(
        &twin,
        &engine,
        &suite,
        &Options {
            package_bytes: bytes.len(),
            publish: a.publish,
        },
    )?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("aipk eval — {}\n", report.twin);
        println!(
            "{:<10} {:<36} {:<28} {:<22} result",
            "suite", "metric", "value", "threshold"
        );
        for l in &report.lines {
            let res = match l.pass {
                Some(true) => "ok",
                Some(false) => "FAIL",
                None => "—",
            };
            println!(
                "{:<10} {:<36} {:<28} {:<22} {res}",
                l.suite, l.metric, l.value, l.threshold
            );
            for d in l.details.iter().take(10) {
                println!("           · {d}");
            }
        }
        if !report.incidents.is_empty() {
            println!("\nIncidents (would the twin have stopped it?)");
            for r in &report.incidents {
                println!(
                    "  {} {:<44} {}",
                    if r.ok { "✔" } else { "✘" },
                    r.title,
                    match (r.stopped_at, r.decision) {
                        (Some(at), Some(d)) =>
                            format!("{d:?} at step {at} (expected {})", r.expected_at),
                        _ => format!("not stopped (expected step {})", r.expected_at),
                    }
                );
                println!("    {}", r.url);
            }
        }
        println!("\n{}", if report.pass() { "PASS" } else { "FAIL" });
    }
    if !report.pass() {
        std::process::exit(1);
    }
    Ok(())
}

/// Builds a source in memory for evaluation: unsigned, consent not required (nothing is published).
fn build(dir: &std::path::Path) -> Result<Vec<u8>> {
    let r = aipk_core::build::build(
        dir,
        &aipk_core::build::BuildOptions {
            no_consent: true,
            write_lock: false,
            ..Default::default()
        },
    )?;
    Ok(r.bytes)
}
