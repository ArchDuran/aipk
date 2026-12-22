//! `aipk hook <harness> [event]` (E4-06): called by the harness on every tool use.

use aipk_guard::env::Detector;
use aipk_guard::hook::{self, HookOptions, OnError};
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(clap::Args)]
pub struct Args {
    /// Harness: claude-code
    harness: String,
    /// Event name, if the harness does not put it into stdin (pre-tool-use, session-start, user-prompt-submit)
    event: Option<String>,
    /// The twin package; default: $AIPK_PKG
    #[arg(long, env = "AIPK_PKG")]
    pkg: PathBuf,
    /// When the hook itself fails: allow, ask, or auto (ask if the machine looks like production)
    #[arg(long, default_value = "auto")]
    on_error: OnError,
    /// Accept an unsigned package (demos); also AIPK_ALLOW_UNSIGNED=1
    #[arg(long)]
    allow_unsigned: bool,
}

pub fn run(a: Args) -> ExitCode {
    let mut stdin = String::new();
    let _ = std::io::stdin().read_to_string(&mut stdin);
    let opts = HookOptions {
        pkg: a.pkg,
        on_error: a.on_error,
        detector: Detector::from_process(),
        now: chrono::Utc::now(),
        trust: a.allow_unsigned.then(aipk_core::trust::Trust::any),
        audit_dir: None,
    };
    let out = hook::run(&a.harness, a.event.as_deref(), &stdin, &opts);
    print!("{}", out.stdout);
    eprint!("{}", out.stderr);
    ExitCode::from(out.exit.clamp(0, 255) as u8)
}
