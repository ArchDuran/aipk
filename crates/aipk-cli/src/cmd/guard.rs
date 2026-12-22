//! `aipk guard test` (E4-05) and `aipk guard eval`: run the guard without a harness.

use aipk_guard::classify::Rules;
use aipk_guard::engine::{Action, Engine, ToolEvent, Verdict, World};
use aipk_guard::env::Detector;
use aipk_guard::evals;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: Sub,
}

#[derive(clap::Subcommand)]
enum Sub {
    /// Decide on one command (or file write) and show the decision, message, claims and trace
    Test(TestArgs),
    /// Run the eval cases of a twin or template (evals/guards.yaml)
    Eval(EvalArgs),
}

#[derive(clap::Args)]
struct TestArgs {
    /// The shell command, as the agent would run it
    command: Option<String>,
    /// Check a file write instead of a command (repeatable)
    #[arg(long = "write", value_name = "PATH")]
    writes: Vec<String>,
    /// Assume this environment instead of detecting it (repeatable)
    #[arg(long = "env", value_name = "NAME")]
    envs: Vec<String>,
    /// Act as this user (e-mail); default: `git config user.email`
    #[arg(long = "as", value_name = "EMAIL")]
    user: Option<String>,
    /// Package (.aipk) or twin source directory; default: the current directory or the only *.aipk in it
    #[arg(long)]
    pkg: Option<PathBuf>,
    /// Pretend it is this moment (RFC 3339), for time-window guards
    #[arg(long)]
    at: Option<String>,
    /// Print the verdict as JSON
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
struct EvalArgs {
    /// Twin source directory or package; default: the current directory
    #[arg(long)]
    pkg: Option<PathBuf>,
    /// Cases file; default: <twin dir>/evals/guards.yaml
    file: Option<PathBuf>,
}

pub fn run(args: Args) -> Result<()> {
    match args.cmd {
        Sub::Test(a) => test(a),
        Sub::Eval(a) => eval(a),
    }
}

/// Finds what to load: an explicit path, the current twin directory, or the only package here.
fn locate(pkg: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = pkg {
        return Ok(p);
    }
    let cwd = std::env::current_dir()?;
    if cwd.join("aipk.toml").exists() {
        return Ok(cwd);
    }
    let pkgs: Vec<PathBuf> = std::fs::read_dir(&cwd)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "aipk"))
        .collect();
    match pkgs.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no twin here: pass --pkg <file.aipk|twin dir>"),
        _ => bail!("several packages here: pass --pkg"),
    }
}

/// A package file is read as built; a source directory is flattened directly (no build needed).
pub fn load_engine(path: &Path) -> Result<Engine> {
    let rules = Rules::builtin()?;
    if path.is_dir() {
        let layers = aipk_core::layers::resolve(path)?;
        let flat = aipk_core::layers::flatten(&layers)?;
        Engine::new(rules, flat.guards, flat.policy, flat.disabled_guards)
    } else {
        let (pkg, _) = aipk_core::trust::open(
            path,
            Some(&[
                aipk_core::package::META,
                aipk_core::package::GRDS,
                aipk_core::package::PLCY,
            ]),
            &aipk_core::trust::Trust::for_package(path),
        )
        .with_context(|| format!("reading {}", path.display()))?;
        Engine::from_package(&pkg, rules)
    }
}

pub fn git_email() -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["config", "user.email"])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn test(a: TestArgs) -> Result<()> {
    let action = match (&a.command, a.writes.is_empty()) {
        (Some(c), true) => Action::Shell { command: c.clone() },
        (None, false) => Action::FileWrite {
            paths: a.writes.clone(),
        },
        (Some(_), false) => bail!("give a command or --write, not both"),
        (None, true) => bail!("give a command (in quotes) or --write <path>"),
    };
    let path = locate(a.pkg)?;
    let engine = load_engine(&path)?;
    let cwd = std::env::current_dir()?;
    let detector = Detector::from_process();
    let now = match &a.at {
        Some(t) => chrono::DateTime::parse_from_rfc3339(t)
            .context("--at must be RFC 3339, e.g. 2026-12-11T17:00:00+03:00")?
            .with_timezone(&chrono::Utc),
        None => chrono::Utc::now(),
    };
    let machine = if a.envs.is_empty() {
        detector.machine(&cwd)
    } else {
        Default::default()
    };
    let world = World {
        machine,
        detector,
        now,
        force_envs: a.envs.clone(),
    };
    let user = a
        .user
        .or_else(|| std::env::var("AIPK_USER").ok())
        .or_else(git_email);
    let v = engine.decide(&ToolEvent { action, cwd, user }, &world);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        print_verdict(&v);
    }
    Ok(())
}

fn print_verdict(v: &Verdict) {
    let d = format!("{:?}", v.decision).to_uppercase();
    let class = v
        .class
        .map(|c| format!("  class: {}", c.as_str()))
        .unwrap_or_default();
    let envs = if v.envs.is_empty() {
        "  env: —".to_string()
    } else {
        format!("  env: {}", v.envs.join(", "))
    };
    println!("{d}{class}{envs}");
    if !v.message.is_empty() {
        println!();
        for l in v.message.lines() {
            println!("  {l}");
        }
    }
    if !v.claims.is_empty() {
        println!("\nclaims: {}", v.claims.join(", "));
    }
    println!("\ntrace:");
    for t in &v.trace {
        let d = t
            .decision
            .map(|d| format!(" → {}", format!("{d:?}").to_lowercase()))
            .unwrap_or_default();
        println!("  {:<22} {}{d}", t.source, t.detail);
    }
}

fn eval(a: EvalArgs) -> Result<()> {
    let path = locate(a.pkg)?;
    let file = match a.file {
        Some(f) => f,
        None if path.is_dir() => path.join("evals/guards.yaml"),
        None => bail!("for a package file, give the cases file explicitly"),
    };
    let cases = evals::parse(
        &std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?,
    )
    .with_context(|| format!("parsing {}", file.display()))?;
    let engine = load_engine(&path)?;
    let failures = evals::run(&engine, &cases);
    for f in &failures {
        println!("FAIL {f}\n");
    }
    println!(
        "{} of {} cases pass ({})",
        cases.len() - failures.len(),
        cases.len(),
        file.display()
    );
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{} guard cases fail", failures.len())
    }
}
