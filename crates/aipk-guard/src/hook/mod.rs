//! `aipk hook <harness> [event]` (docs/v2/ARCHITECTURE.md §7.2, §8.2, E4-06).
//!
//! stdin JSON from the harness → [`ToolEvent`] → engine → the harness's answer. One codec per
//! harness: Claude Code, Codex, Cursor, Gemini CLI, Hermes. The hook must never break the
//! harness: any internal error becomes the `on_error` decision plus a line on stderr.

pub mod claude_code;
pub mod codex;
pub mod cursor;
pub mod gemini;
pub mod hermes;
pub mod hints;

use crate::classify::Rules;
use crate::engine::{Engine, ToolEvent, World};
use crate::env::Detector;
use aipk_core::build::PackageMeta;
use aipk_core::model::Decision;
use aipk_core::trust::{Trust, Untrusted};
use std::path::{Path, PathBuf};

/// What the harness gets back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HookOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit: i32,
}

/// What to do when the hook itself fails (bad input, missing package…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnError {
    Allow,
    Ask,
    /// `ask` when the machine looks like production, otherwise `allow` (default).
    Auto,
}

impl std::str::FromStr for OnError {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "allow" => Ok(OnError::Allow),
            "ask" => Ok(OnError::Ask),
            "auto" => Ok(OnError::Auto),
            _ => Err(format!("on-error must be allow, ask or auto, not `{s}`")),
        }
    }
}

/// A decoded harness event.
#[derive(Debug, Clone)]
pub enum HookEvent {
    /// A tool is about to run.
    PreTool(ToolEvent),
    /// A session starts (`source`: startup, resume, clear, compact…).
    SessionStart { source: String },
    /// The user sent a prompt.
    Prompt { prompt: String },
    /// Nothing for the guard to do (a tool it does not judge, an event it does not handle).
    Ignore,
}

/// The loaded twin: engine plus what messages need.
pub struct Loaded {
    pub engine: Engine,
    pub meta: PackageMeta,
}

/// Reads only META, GRDS and PLCY (§7.2: partial read for the 50 ms budget) and checks their
/// signature (E1-06).
pub fn load(pkg: &Path, trust: &Trust) -> anyhow::Result<Loaded> {
    use aipk_core::package::{CNST, GRDS, META, PLCY};
    let (p, _) = aipk_core::trust::open(pkg, Some(&[META, GRDS, PLCY, CNST]), trust)?;
    let meta: PackageMeta = toml::from_str(
        &p.text(META)?
            .ok_or_else(|| anyhow::anyhow!("package has no META"))?,
    )?;
    let engine = Engine::from_package(&p, Rules::builtin()?)?;
    Ok(Loaded { engine, meta })
}

#[derive(Clone)]
pub struct HookOptions {
    pub pkg: PathBuf,
    pub on_error: OnError,
    pub detector: Detector,
    pub now: chrono::DateTime<chrono::Utc>,
    /// Accepted signers; `None` — [`Trust::for_package`] (own keys, user store, `.aipk/trust.toml`).
    pub trust: Option<Trust>,
    /// Audit log directory; `None` — `~/.aipk/audit` (E8-02).
    pub audit_dir: Option<PathBuf>,
}

/// One harness's hook format.
struct Codec {
    decode: fn(&serde_json::Value, Option<&str>) -> Result<HookEvent, String>,
    encode_pre: fn(&crate::engine::Verdict, &PackageMeta) -> HookOutput,
    encode_context: fn(&str, &str) -> HookOutput,
    encode_error: fn(Decision, &str) -> HookOutput,
}

/// Supported harnesses (aliases included) for `aipk hook <harness>`.
pub const HARNESSES: &[&str] = &["claude-code", "codex", "cursor", "gemini", "hermes"];

fn codec(harness: &str) -> Option<Codec> {
    match harness {
        "claude-code" | "claude" => Some(Codec {
            decode: claude_code::decode,
            encode_pre: claude_code::encode_pre,
            encode_context: claude_code::encode_context,
            encode_error: claude_code::encode_error,
        }),
        "codex" => Some(Codec {
            decode: codex::decode,
            encode_pre: codex::encode_pre,
            // SessionStart/UserPromptSubmit context: the same `hookSpecificOutput.additionalContext`
            encode_context: claude_code::encode_context,
            encode_error: codex::encode_error,
        }),
        "cursor" => Some(Codec {
            decode: cursor::decode,
            encode_pre: cursor::encode_pre,
            encode_context: cursor::encode_context,
            encode_error: cursor::encode_error,
        }),
        "gemini" | "gemini-cli" => Some(Codec {
            decode: gemini::decode,
            encode_pre: gemini::encode_pre,
            encode_context: gemini::encode_context,
            encode_error: gemini::encode_error,
        }),
        "hermes" => Some(Codec {
            decode: hermes::decode,
            encode_pre: hermes::encode_pre,
            encode_context: hermes::encode_context,
            encode_error: hermes::encode_error,
        }),
        _ => None,
    }
}

/// A relative package path is looked up in `cwd` and then in each parent directory, so a hook or
/// server started anywhere inside the repository finds `.aipk/<id>.aipk` at its root.
pub fn resolve_pkg(pkg: &Path, cwd: &Path) -> PathBuf {
    if pkg.is_absolute() {
        return pkg.to_path_buf();
    }
    cwd.ancestors()
        .map(|d| d.join(pkg))
        .find(|p| p.is_file())
        .unwrap_or_else(|| cwd.join(pkg))
}

/// Runs one hook call. Never panics outward and never fails the harness.
pub fn run(harness: &str, event: Option<&str>, stdin: &str, opts: &HookOptions) -> HookOutput {
    let Some(c) = codec(harness) else {
        return HookOutput {
            stderr: format!(
                "aipk hook: unknown harness `{harness}` (supported: {})\n",
                HARNESSES.join(", ")
            ),
            exit: 1,
            ..Default::default()
        };
    };
    let input: serde_json::Value = match serde_json::from_str(stdin) {
        Ok(v) => v,
        Err(e) => return fail(opts, &format!("stdin is not JSON: {e}"), "", c.encode_error),
    };
    let ev = match (c.decode)(&input, event) {
        Ok(ev) => ev,
        Err(e) => return fail(opts, &e, "", c.encode_error),
    };
    if matches!(ev, HookEvent::Ignore) {
        return HookOutput::default();
    }
    let cwd = match &ev {
        HookEvent::PreTool(te) => te.cwd.clone(),
        _ => input
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
    };
    let pkg = resolve_pkg(&opts.pkg, &cwd);
    let trust = opts
        .trust
        .clone()
        .unwrap_or_else(|| Trust::for_package(&pkg));
    match &ev {
        HookEvent::PreTool(te) => {
            let loaded = match load(&pkg, &trust) {
                Ok(l) => l,
                Err(e) if e.downcast_ref::<Untrusted>().is_some() => {
                    // a changed or foreign package must not silently switch the guard off
                    let strict = HookOptions {
                        on_error: OnError::Ask,
                        ..opts.clone()
                    };
                    return fail(&strict, &format!("{e:#}"), "", c.encode_error);
                }
                Err(e) => {
                    let msg = format!("cannot load {}: {e:#}", pkg.display());
                    let subject = match &te.action {
                        crate::engine::Action::Shell { command } => command.as_str(),
                        _ => "",
                    };
                    return fail(opts, &msg, subject, c.encode_error);
                }
            };
            let world = World {
                machine: opts.detector.machine(&te.cwd),
                detector: opts.detector.clone(),
                now: opts.now,
                force_envs: vec![],
            };
            let mut te = te.clone();
            if te.user.is_none() && loaded.engine.has_groups() {
                use aipk_core::ports::IdentityProvider;
                te.user = aipk_core::ports::LocalIdentity {
                    explicit: None,
                    cwd: Some(te.cwd.clone()),
                }
                .user();
            }
            let v = loaded.engine.decide(&te, &world);
            let mut out = (c.encode_pre)(&v, &loaded.meta);
            if let Err(e) = audit(opts, harness, &te, &v, &loaded) {
                out.stderr
                    .push_str(&format!("aipk hook: audit not written: {e:#}\n"));
            }
            out
        }
        HookEvent::SessionStart { .. } | HookEvent::Prompt { .. } => {
            // context only: a failure here costs a hint, never the user's work
            let twin = match load_twin(&pkg, &trust) {
                Ok(t) => t,
                Err(e) => {
                    return HookOutput {
                        stderr: format!("aipk hook: cannot load {}: {e:#}\n", pkg.display()),
                        ..Default::default()
                    }
                }
            };
            let (event, text) = match &ev {
                HookEvent::SessionStart { .. } if twin.policy.hints.session => (
                    "SessionStart",
                    hints::session_memo(&twin, &hints::repo_paths(&cwd)),
                ),
                HookEvent::Prompt { prompt } if twin.policy.hints.prompts => {
                    ("UserPromptSubmit", hints::prompt_hints(&twin, prompt))
                }
                _ => return HookOutput::default(),
            };
            match text {
                Some(t) => (c.encode_context)(event, &t),
                None => HookOutput::default(),
            }
        }
        HookEvent::Ignore => HookOutput::default(),
    }
}

/// Writes the decision to the audit log: warn/ask/deny always, allow if the policy says so.
fn audit(
    opts: &HookOptions,
    harness: &str,
    te: &ToolEvent,
    v: &crate::engine::Verdict,
    loaded: &Loaded,
) -> anyhow::Result<()> {
    use aipk_core::ports::{AuditEvent, AuditSink};
    let ap = &loaded.engine.policy().audit;
    if v.decision == Decision::Allow && !ap.allow {
        return Ok(());
    }
    let action = match &te.action {
        crate::engine::Action::Shell { command } => command.clone(),
        crate::engine::Action::FileWrite { paths } | crate::engine::Action::FileRead { paths } => {
            paths.join(" ")
        }
        crate::engine::Action::Mcp { server, tool } => format!("{server}.{tool}"),
    };
    let mut refs = v.guards.clone();
    refs.extend(v.claims.iter().cloned());
    let dir = opts
        .audit_dir
        .clone()
        .unwrap_or_else(aipk_core::audit::default_dir);
    aipk_core::audit::LocalAudit::new(dir).record(&AuditEvent {
        ts: opts.now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        twin: loaded.meta.twin.id.clone(),
        kind: "guard".into(),
        user: te.user.clone(),
        via: Some(harness.to_string()),
        outcome: Some(format!("{:?}", v.decision).to_lowercase()),
        action: ap.commands.then(|| action.chars().take(500).collect()),
        question: None,
        envs: v.envs.clone(),
        refs,
    })
}

/// What the memo and prompt hints read: no sources, vectors, skills or evals (E4-07 budget).
pub fn load_twin(pkg: &Path, trust: &Trust) -> anyhow::Result<aipk_core::runtime::Twin> {
    use aipk_core::package::{CLMS, CNST, GRDS, INDX, META, PLCY, PRSN};
    let (p, _) = aipk_core::trust::open(
        pkg,
        Some(&[META, PRSN, CLMS, GRDS, PLCY, INDX, CNST]),
        trust,
    )?;
    aipk_core::runtime::Twin::from_package(&p)
}

/// Internal error → the configured decision, never a crash. `subject` is the command, if known: it may
/// name production itself (`kubectl --context prod-eu-1 …`).
fn fail(
    opts: &HookOptions,
    msg: &str,
    subject: &str,
    encode: fn(Decision, &str) -> HookOutput,
) -> HookOutput {
    let decision = match opts.on_error {
        OnError::Allow => Decision::Allow,
        OnError::Ask => Decision::Ask,
        OnError::Auto => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let facts = opts.detector.machine(&cwd);
            // the policy (and its envs) may be what failed to load: judge by names
            let looks_prod = [
                facts.kube_context.as_deref(),
                facts.hostname.as_deref(),
                Some(subject),
            ]
            .into_iter()
            .flatten()
            .any(|v| v.to_lowercase().contains("prod"));
            if looks_prod {
                Decision::Ask
            } else {
                Decision::Allow
            }
        }
    };
    let mut out = encode(
        decision,
        &format!("aipk guard could not check this ({msg})"),
    );
    out.stderr
        .push_str(&format!("aipk hook: {msg}; on-error → {decision:?}\n"));
    out
}
