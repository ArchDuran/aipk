//! `aipk ingest <exports…> [--twin dir] [--me …] [--work-domain …] [--show-excluded]`
//! (E6-01…E6-06): exports → staging/ of the twin source.

use aipk_core::model::Extends;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// Telegram `result.json` (or its folder), Slack export `.zip`, `.mbox`, `.eml` or a folder of `.eml`
    exports: Vec<PathBuf>,
    /// The twin source directory
    #[arg(long, default_value = ".")]
    twin: PathBuf,
    /// Who you are in the exports: names, e-mails, @username, Slack id (comma-separated)
    #[arg(long, value_delimiter = ',')]
    me: Vec<String>,
    /// Work e-mail domains that stay unmasked (default: the domains of your own e-mails)
    #[arg(long = "work-domain", value_delimiter = ',')]
    work_domains: Vec<String>,
    /// Minutes of silence that end a conversation without explicit replies
    #[arg(long, default_value_t = 30)]
    window: i64,
    /// Messages of context kept before your first answer in a thread
    #[arg(long, default_value_t = 8)]
    context: usize,
    /// A message of yours counts from this many words
    #[arg(long, default_value_t = 4)]
    min_words: usize,
    /// Show what was excluded last time (and why) instead of importing
    #[arg(long)]
    show_excluded: bool,
    /// Accept a guessed identity without asking
    #[arg(long, short)]
    yes: bool,
}

/// Own `topics.yaml` plus the templates it extends: the work vocabulary for the privacy filter
/// and the taxonomy extract folds topics into.
pub fn topics(root: &Path) -> Option<String> {
    let mut out = String::new();
    if let Ok(t) = std::fs::read_to_string(root.join(aipk_core::twin::TOPICS)) {
        out.push_str(&t);
        out.push('\n');
    }
    if let Ok(src) = aipk_core::twin::TwinSource::load(root) {
        for e in &src.manifest.twin.extends {
            if let Ok(Extends::Template { id, .. }) = Extends::parse(e) {
                if let Some(t) = aipk_core::templates::file(&id, "topics.yaml") {
                    out.push_str(t);
                    out.push('\n');
                }
            }
        }
    }
    (!out.trim().is_empty()).then_some(out)
}

pub fn run(a: Args) -> Result<()> {
    let root = &a.twin;
    if !root.join("aipk.toml").is_file() {
        anyhow::bail!(
            "{}: not a twin source (no aipk.toml); create one with `aipk new`",
            root.display()
        );
    }
    if a.show_excluded {
        let ex = aipk_ingest::read_excluded(root)?;
        if ex.is_empty() {
            println!("Nothing is excluded (or `aipk ingest` has not been run yet).");
        }
        for e in ex {
            println!("{:<30} {:>6} msgs  {}", e.chat, e.messages, e.reason);
        }
        return Ok(());
    }
    if a.exports.is_empty() {
        anyhow::bail!("name the exports: aipk ingest result.json slack.zip mail.mbox");
    }
    let o = aipk_ingest::Options {
        me: a.me.clone(),
        work_domains: a.work_domains.clone(),
        topics: topics(root),
        threads: aipk_ingest::threads::Options {
            window: chrono::Duration::minutes(a.window),
            min_words: a.min_words,
            context: a.context,
            ..Default::default()
        },
        min_work_share: None,
    };
    let r = aipk_ingest::ingest(root, &a.exports, &o).context("ingest")?;
    if r.me_guessed && !a.yes {
        eprintln!(
            "You did not give --me, so the most frequent author is taken as the senior: {}.\n\
             If that is not you, run it again with --me <name or e-mail>.",
            r.me.join(", ")
        );
    }
    let staging = aipk_ingest::staging(root);
    println!("Imported into {}:", staging.display());
    println!("  senior: {}", r.me.join(", "));
    for (ch, s) in &r.per_channel {
        println!(
            "  {:<9} messages {:>6}, chats {:>4}, conversations {:>5}, with your replies {:>5}",
            ch, s.messages, s.chats, s.threads, s.kept_threads
        );
    }
    println!(
        "  conversations selected: {} ({} messages, {} yours)",
        r.kept_threads, r.kept_messages, r.senior_messages
    );
    println!(
        "  chats excluded: {} ({} messages); details: aipk ingest --show-excluded",
        r.excluded_chats, r.excluded_messages
    );
    if r.redacted.is_empty() {
        println!("  no secrets or personal data found");
    } else {
        let (sec, pii): (Vec<_>, Vec<_>) = r
            .redacted
            .iter()
            .partition(|(k, _)| !aipk_ingest::redact::is_pii(k));
        let fmt = |v: &[(&String, &usize)]| {
            v.iter()
                .map(|(k, n)| format!("{k} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !sec.is_empty() {
            println!("  secrets hidden: {}", fmt(&sec));
        }
        if !pii.is_empty() {
            println!("  personal data hidden: {}", fmt(&pii));
        }
    }
    println!("\nRaw texts stay only in staging/ on this computer. Next: `aipk extract`.");
    Ok(())
}
