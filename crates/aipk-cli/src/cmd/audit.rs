//! `aipk audit verify|export|tail` (E8-02) and `aipk gaps list|export|import|close` (E8-04).

use aipk_core::audit::{self, LocalAudit};
use aipk_core::gaps::{self, LocalGaps};
use anyhow::{bail, Result};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct AuditArgs {
    #[command(subcommand)]
    cmd: AuditCmd,
    /// Audit directory (default: ~/.aipk/audit)
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
}

#[derive(clap::Subcommand)]
enum AuditCmd {
    /// Check the hash chain: a deleted or changed line is reported (exit 1)
    Verify {
        /// Twin id (default: every twin with a log)
        twin: Option<String>,
    },
    /// Print the log as JSON lines (or CSV) for security review
    Export {
        twin: Option<String>,
        /// Only lines from this moment on (RFC 3339 prefix, e.g. 2026-12)
        #[arg(long)]
        since: Option<String>,
        #[arg(long, value_enum, default_value_t = Format::Jsonl)]
        format: Format,
    },
    /// The last decisions, readable
    Tail {
        twin: Option<String>,
        #[arg(short, default_value_t = 20)]
        n: usize,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Format {
    Jsonl,
    Csv,
}

fn twins(log: &LocalAudit, twin: Option<String>) -> Result<Vec<String>> {
    Ok(match twin {
        Some(t) => vec![t],
        None => {
            let t = log.twins();
            if t.is_empty() {
                bail!("no audit log in {} yet", log.dir.display());
            }
            t
        }
    })
}

pub fn audit(a: AuditArgs) -> Result<()> {
    let log = LocalAudit::new(a.dir.unwrap_or_else(audit::default_dir));
    match a.cmd {
        AuditCmd::Verify { twin } => {
            let mut bad = 0;
            for t in twins(&log, twin)? {
                match log.verify(&t) {
                    Ok((n, head)) => println!("{t}: ok, {n} lines, head {}", &head[..16]),
                    Err(e) => {
                        bad += 1;
                        println!("{t}: BROKEN — {e:#}");
                    }
                }
            }
            if bad > 0 {
                std::process::exit(1);
            }
        }
        AuditCmd::Export {
            twin,
            since,
            format,
        } => {
            if matches!(format, Format::Csv) {
                println!("ts,twin,kind,user,via,outcome,envs,refs,action,question,hash");
            }
            for t in twins(&log, twin)? {
                for l in log.read(&t)? {
                    if since.as_deref().is_some_and(|s| l.event.ts.as_str() < s) {
                        continue;
                    }
                    match format {
                        Format::Jsonl => println!("{}", serde_json::to_string(&l)?),
                        Format::Csv => {
                            let e = &l.event;
                            let f = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
                            println!(
                                "{},{},{},{},{},{},{},{},{},{},{}",
                                e.ts,
                                e.twin,
                                e.kind,
                                f(e.user.as_deref().unwrap_or("")),
                                e.via.as_deref().unwrap_or(""),
                                e.outcome.as_deref().unwrap_or(""),
                                f(&e.envs.join(" ")),
                                f(&e.refs.join(" ")),
                                f(e.action.as_deref().unwrap_or("")),
                                f(e.question.as_deref().unwrap_or("")),
                                l.hash
                            );
                        }
                    }
                }
            }
        }
        AuditCmd::Tail { twin, n } => {
            for t in twins(&log, twin)? {
                let lines = log.read(&t)?;
                for l in &lines[lines.len().saturating_sub(n)..] {
                    let e = &l.event;
                    println!(
                        "{}  {:<6} {:<7} {:<6} {}{}",
                        e.ts,
                        t,
                        e.kind,
                        e.outcome.as_deref().unwrap_or("-"),
                        e.action.as_deref().or(e.question.as_deref()).unwrap_or(""),
                        if e.envs.is_empty() {
                            String::new()
                        } else {
                            format!("  [{}]", e.envs.join(","))
                        }
                    );
                }
            }
        }
    }
    Ok(())
}

#[derive(clap::Args)]
pub struct GapsArgs {
    #[command(subcommand)]
    cmd: GapsCmd,
    /// Gaps directory (default: ~/.aipk/gaps)
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
}

#[derive(clap::Subcommand)]
enum GapsCmd {
    /// Questions the twin could not answer
    List {
        twin: Option<String>,
        /// Include answered and dismissed ones
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Write a twin's gaps to a file to send to the senior
    Export {
        twin: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Merge gaps exported by teammates (duplicates are skipped)
    Import { files: Vec<PathBuf> },
    /// Interview questions for a twin source: team gaps, contradictions, unsure candidates,
    /// template topics without the senior's own knowledge
    Interview {
        /// The twin source directory
        #[arg(long, default_value = ".")]
        twin: PathBuf,
        /// At most this many uncovered topics
        #[arg(long, default_value_t = 15)]
        topics: usize,
        #[arg(long)]
        json: bool,
    },
    /// Mark a gap answered (a claim was added) or dismissed
    Close {
        twin: String,
        id: String,
        #[arg(long)]
        dismiss: bool,
    },
}

pub fn gaps(a: GapsArgs) -> Result<()> {
    let store = LocalGaps::new(a.dir.unwrap_or_else(gaps::default_dir));
    match a.cmd {
        GapsCmd::List { twin, all, json } => {
            let twins = match twin {
                Some(t) => vec![t],
                None => store.twins(),
            };
            let mut n = 0;
            for t in twins {
                for g in store.list(&t)? {
                    if !all && g.status != "open" {
                        continue;
                    }
                    n += 1;
                    if json {
                        println!("{}", serde_json::to_string(&g)?);
                    } else {
                        println!(
                            "{}  {}  {:<9} {}{}",
                            g.id,
                            &g.ts[..g.ts.len().min(10)],
                            g.status,
                            g.question,
                            g.user.map(|u| format!("  — {u}")).unwrap_or_default()
                        );
                    }
                }
            }
            if n == 0 && !json {
                println!("No open gaps.");
            }
        }
        GapsCmd::Export { twin, out } => {
            let text = std::fs::read_to_string(store.file(&twin)).unwrap_or_default();
            match out {
                Some(p) => {
                    std::fs::write(&p, &text)?;
                    println!(
                        "Wrote {} gaps to {} — send it to the senior: aipk gaps import <file>",
                        text.lines().count(),
                        p.display()
                    );
                }
                None => print!("{text}"),
            }
        }
        GapsCmd::Import { files } => {
            if files.is_empty() {
                bail!("give one or more exported files");
            }
            for f in files {
                let n = store.import(&f)?;
                println!("{}: {n} new", f.display());
            }
        }
        GapsCmd::Interview { twin, topics, json } => {
            let qs = interview_questions(&store, &twin, topics)?;
            if json {
                for q in &qs {
                    println!("{}", serde_json::to_string(q)?);
                }
            } else if qs.is_empty() {
                println!("Вопросов нет: пробелов не видно.");
            } else {
                for (i, q) in qs.iter().enumerate() {
                    let kind = match q.kind {
                        aipk_review::questions::Kind::Gap => "команда спросила",
                        aipk_review::questions::Kind::Conflict => "противоречие",
                        aipk_review::questions::Kind::Unsure => "неуверенно",
                        aipk_review::questions::Kind::Topic => "тема не покрыта",
                    };
                    println!("{:>3}. [{kind}] {}", i + 1, q.text);
                }
                println!(
                    "\nОтветить: `aipk interview --twin {}` (или /aipk-interview в вашей среде).",
                    twin.display()
                );
            }
        }
        GapsCmd::Close { twin, id, dismiss } => {
            let status = if dismiss { "dismissed" } else { "answered" };
            if !store.set_status(&twin, &id, status)? {
                bail!("no gap {id} for {twin}");
            }
            println!("{id}: {status}");
        }
    }
    Ok(())
}

/// Questions for `aipk gaps interview` and `aipk interview`.
pub fn interview_questions(
    store: &LocalGaps,
    root: &std::path::Path,
    topics: usize,
) -> Result<Vec<aipk_review::questions::Question>> {
    let id = aipk_core::twin::TwinSource::load(root)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .manifest
        .twin
        .id;
    let open: Vec<_> = store
        .list(&id)
        .unwrap_or_default()
        .into_iter()
        .filter(|g| g.status == "open")
        .collect();
    aipk_review::questions::build(root, &open, topics)
}

pub fn gaps_store() -> LocalGaps {
    LocalGaps::new(gaps::default_dir())
}
