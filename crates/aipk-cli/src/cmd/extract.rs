//! `aipk extract [--twin dir] [--llm auto|claude-cli|codex-cli|anthropic|openai|ollama|replay:<dir>]`
//! (E6-07…E6-11): staging/threads.jsonl → candidates, persona and guard drafts for review.

use aipk_extract::llm::{self, Meter};
use aipk_extract::{guards, persona, pipeline, post, score};
use anyhow::{bail, Context, Result};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {
    /// The twin source directory
    #[arg(long, default_value = ".")]
    twin: PathBuf,
    /// LLM backend; `auto` takes the first of: claude, codex, ANTHROPIC_API_KEY, OPENAI_API_KEY, ollama
    #[arg(long, env = "AIPK_LLM", default_value = "auto")]
    llm: String,
    /// Model name for the backend (e.g. haiku, claude-opus-5-5, qwen3:14b)
    #[arg(long, env = "AIPK_MODEL")]
    model: Option<String>,
    /// Calls in parallel
    #[arg(long, default_value_t = 4)]
    workers: usize,
    /// Characters of conversation per call
    #[arg(long, default_value_t = 12_000)]
    batch_chars: usize,
    /// Do not ask before spending tokens
    #[arg(long, short)]
    yes: bool,
    /// Start over instead of continuing the last run
    #[arg(long)]
    restart: bool,
    /// Only this many calls (a trial run on a part of the exports)
    #[arg(long)]
    limit: Option<usize>,
    /// Save every answer to this directory (for `--llm replay:<dir>` and golden tests)
    #[arg(long)]
    record: Option<PathBuf>,
    /// No LLM calls: rebuild candidates, persona metrics and guard drafts from what is there
    #[arg(long)]
    offline: bool,
    /// Do not draft the persona profile
    #[arg(long)]
    skip_persona: bool,
    /// Compare the candidates with labels (`expected.jsonl`): precision and recall
    #[arg(long)]
    score: Option<PathBuf>,
}

fn name_of(root: &std::path::Path) -> String {
    aipk_core::twin::TwinSource::load(root)
        .map(|s| s.manifest.twin.display_name)
        .unwrap_or_else(|_| "the senior".into())
}

pub fn run(a: Args) -> Result<()> {
    let root = &a.twin;
    let threads = aipk_ingest::read_threads(root)?;
    if threads.is_empty() {
        bail!("no conversations in staging/: run `aipk ingest` first");
    }
    let tax =
        post::Taxonomy::from_yaml(&super::ingest::topics(root).into_iter().collect::<Vec<_>>());
    let meter = Meter::default();
    let backend: Option<Box<dyn llm::LlmBackend>> = if a.offline {
        None
    } else {
        let b = llm::select(Some(&a.llm), a.model.clone())?;
        Some(match &a.record {
            Some(dir) => Box::new(llm::Record {
                inner: b,
                dir: dir.clone(),
            }),
            None => b,
        })
    };
    if let Some(b) = backend.as_deref() {
        let o = pipeline::Options {
            batch_chars: a.batch_chars,
            workers: a.workers,
            topics: tax.names(),
            restart: a.restart,
            limit: a.limit,
        };
        let e = pipeline::estimate(root, &o, a.workers)?;
        println!(
            "Conversations: {}, to process: {}. {} calls through {}, about {}k input tokens, ~{:.0} min.",
            e.threads,
            e.remaining,
            e.batches,
            b.name(),
            e.input_tokens / 1000,
            e.minutes.max(1.0)
        );
        if e.batches > 0 && !a.yes {
            if !std::io::stdin().is_terminal() {
                bail!("confirmation needed: add --yes");
            }
            print!("Continue? [y/N] ");
            std::io::stdout().flush()?;
            let mut s = String::new();
            std::io::stdin().read_line(&mut s)?;
            if !matches!(s.trim().to_lowercase().as_str(), "y" | "yes") {
                println!("Cancelled.");
                return Ok(());
            }
        }
        if e.batches > 0 {
            let r = pipeline::run(root, b, &meter, &o, &|done, total| {
                eprint!("\r  processed {done}/{total}");
            })
            .context("extract")?;
            eprintln!();
            println!(
                "New claims: {}, dropped because the quote is not in the messages: {}, personal conversations: {}.",
                r.new_items, r.bad_quotes, r.personal
            );
            for f in r.failed.iter().take(5) {
                println!("  not processed: {f}");
            }
            if !r.failed.is_empty() {
                println!(
                    "  ({} batches not processed: run `aipk extract` again, it will resume)",
                    r.failed.len()
                );
            }
        }
    }
    let cands = post::rebuild(root, &tax)?;
    let state = pipeline::load_state(root);
    let mut by_type = std::collections::BTreeMap::new();
    for c in &cands {
        *by_type
            .entry(
                serde_json::to_value(c.kind)?
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            )
            .or_insert(0) += 1;
    }
    println!(
        "\nCandidates for review: {} ({}).",
        cands.len(),
        by_type
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let conflicts = cands.iter().filter(|c| !c.conflicts.is_empty()).count();
    if conflicts > 0 {
        println!("  with a possible conflict: {conflicts}");
    }
    let newt: std::collections::BTreeSet<&String> =
        cands.iter().flat_map(|c| &c.new_topics).collect();
    if !newt.is_empty() {
        println!(
            "  new topics (not in the template's taxonomy): {}",
            newt.into_iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!(
        "  made-up quotes dropped in total: {}, personal conversations: {}",
        state.bad_quotes,
        state.personal.len()
    );
    let ps = guards::propose(&cands);
    guards::write(root, &ps)?;
    let noisy = ps.iter().filter(|p| p.false_positives > 0).count();
    println!(
        "Draft guard rules: {}{}.",
        ps.len(),
        if noisy > 0 {
            format!(" ({noisy} fire on everyday commands, look at them closely)")
        } else {
            String::new()
        }
    );
    if !a.skip_persona {
        let d = persona::draft(&threads, backend.as_deref(), &meter, &name_of(root))?;
        persona::write(root, &d)?;
        println!(
            "Draft profile: {} priorities, {} phrases{}.",
            d.persona.priorities.len(),
            d.persona.style.signature_phrases.len(),
            if d.dropped_points > 0 {
                format!(", points without quotes dropped: {}", d.dropped_points)
            } else {
                String::new()
            }
        );
    }
    if backend.is_some() {
        println!("Model: {}", meter.summary());
    }
    if let Some(p) = &a.score {
        let labels = score::read_labels(
            &std::fs::read_to_string(p).with_context(|| p.display().to_string())?,
        )?;
        let s = score::score(&cands, &labels);
        println!(
            "\nAgainst the labels in {}: found {}/{} (recall {:.0} %), type matches for {}, precision {:.0} % ({} of {} candidates).",
            p.display(),
            s.found,
            s.labels,
            s.recall * 100.0,
            s.same_type,
            s.precision * 100.0,
            s.matched_candidates,
            s.candidates
        );
        for m in &s.missed {
            println!("  missed: {m}");
        }
    }
    println!("\nNext: `aipk review` to go through the candidates, the profile and the rules.");
    Ok(())
}
