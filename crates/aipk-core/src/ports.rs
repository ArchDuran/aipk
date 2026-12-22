//! Interfaces the runtime goes through, so that stage 2 (the team server, docs/v2/ARCHITECTURE.md
//! §13) plugs in without touching the hook or the MCP server (E8-01, E8-03).
//!
//! | Trait | Local implementation (this crate) | Stage 2 |
//! |---|---|---|
//! | [`IdentityProvider`] | [`LocalIdentity`]: `AIPK_USER`, `git config user.email`, OS user | SSO (OIDC) |
//! | [`AuditSink`] | [`crate::audit::LocalAudit`]: `~/.aipk/audit/<twin>/<YYYY-MM>.jsonl` | central audit |
//! | [`GapSink`] | [`crate::gaps::LocalGaps`]: `~/.aipk/gaps/<twin>.jsonl` | gap sync, senior's inbox |
//! | [`Approver`] | [`LocalApprover`]: the user confirms in the harness | approval by another person |

use crate::model::{Policy, Visibility};
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Who is asking, and what that lets them see.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Identity {
    /// E-mail (or `user@host` when there is no e-mail).
    pub user: Option<String>,
    /// Policy groups the user belongs to.
    pub groups: Vec<String>,
    /// Highest claim visibility the user may see (§5.5 `visibility`).
    pub max_visibility: Visibility,
}

pub trait IdentityProvider {
    /// The current user's id, before groups are applied.
    fn user(&self) -> Option<String>;

    /// The user with groups and visibility under `policy`.
    fn identity(&self, policy: &Policy) -> Identity {
        resolve(policy, self.user().as_deref())
    }
}

/// Local mode: an explicit user (`--as`, `AIPK_USER`), else `git config user.email`, else the OS
/// user as `name@host` (never matches an e-mail group, so it gets the default visibility).
#[derive(Debug, Clone, Default)]
pub struct LocalIdentity {
    pub explicit: Option<String>,
    /// Directory to run `git config` in (repository settings win over global ones).
    pub cwd: Option<std::path::PathBuf>,
}

impl IdentityProvider for LocalIdentity {
    fn user(&self) -> Option<String> {
        if let Some(u) = self.explicit.clone().filter(|u| !u.trim().is_empty()) {
            return Some(u);
        }
        if let Some(u) = std::env::var("AIPK_USER")
            .ok()
            .filter(|u| !u.trim().is_empty())
        {
            return Some(u);
        }
        let cwd = self
            .cwd
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        if let Some(e) = git_email_from_files(&cwd) {
            return Some(e);
        }
        let name = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok()?;
        let host = std::env::var("HOSTNAME")
            .ok()
            .or_else(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|h| h.trim().to_string())
            })
            .unwrap_or_else(|| "local".into());
        Some(format!("{name}@{host}"))
    }
}

/// `user.email` from the repository's `.git/config`, then `~/.gitconfig`, then
/// `$XDG_CONFIG_HOME/git/config` — read as files: the hook cannot afford to start git (E4-07).
/// `include`/`includeIf` are not followed; set `AIPK_USER` if the e-mail lives there.
pub fn git_email_from_files(cwd: &std::path::Path) -> Option<String> {
    let mut files = Vec::new();
    for dir in cwd.ancestors() {
        let dot = dir.join(".git");
        if dot.is_dir() {
            files.push(dot.join("config"));
            break;
        }
        if let Ok(t) = std::fs::read_to_string(&dot) {
            // a worktree: `gitdir: <repo>/.git/worktrees/<name>`; config is in the common dir
            if let Some(g) = t.trim().strip_prefix("gitdir:") {
                let g = dir.join(g.trim());
                files.push(g.join("config"));
                if let Some(common) = g.parent().and_then(|p| p.parent()) {
                    files.push(common.join("config"));
                }
            }
            break;
        }
    }
    if let Some(h) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        files.push(h.join(".gitconfig"));
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| h.join(".config"));
        files.push(xdg.join("git").join("config"));
    }
    files
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .find_map(|t| config_email(&t))
}

fn config_email(text: &str) -> Option<String> {
    let mut in_user = false;
    let mut found = None;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_user = l
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .eq_ignore_ascii_case("user");
            continue;
        }
        if in_user {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim().eq_ignore_ascii_case("email") {
                    let v = v.trim().trim_matches('"').to_string();
                    if !v.is_empty() {
                        found = Some(v); // the last one wins, as in git
                    }
                }
            }
        }
    }
    found
}

/// `git config user.email`, if git is there and the value is set.
pub fn git_email(cwd: Option<&std::path::Path>) -> Option<String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(["config", "user.email"]);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let out = cmd.output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// Groups by e-mail glob (case-insensitive), visibility: `default_max` raised by matching grants.
pub fn resolve(policy: &Policy, user: Option<&str>) -> Identity {
    let mut groups = Vec::new();
    if let Some(u) = user {
        for (name, patterns) in &policy.groups {
            let hit = patterns.iter().any(|p| {
                globset::GlobBuilder::new(p)
                    .case_insensitive(true)
                    .build()
                    .map(|g| g.compile_matcher().is_match(u))
                    .unwrap_or(false)
            });
            if hit {
                groups.push(name.clone());
            }
        }
    }
    let mut max = policy.visibility.default_max;
    for g in &policy.visibility.grants {
        if g.groups.iter().any(|x| groups.contains(x)) && g.max > max {
            max = g.max;
        }
    }
    // secret is never packaged; a grant cannot make it visible either
    if max == Visibility::Secret {
        max = Visibility::Restricted;
    }
    Identity {
        user: user.map(str::to_string),
        groups,
        max_visibility: max,
    }
}

// ── audit ────────────────────────────────────────────────────────────────────

/// One audit record before chaining (§8.3).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AuditEvent {
    /// RFC 3339.
    pub ts: String,
    pub twin: String,
    /// `guard` (hook decision), `check` (check_command/check_plan), `ask`, `gap`, `verify`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Which harness or entry point (`claude-code`, `codex`, `mcp`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// allow / warn / ask / deny, or the coverage for `ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// The command or the file paths (policy `audit.commands`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The question (policy `audit.questions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub envs: Vec<String>,
    /// Guard ids, claim ids, gap id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
}

pub trait AuditSink {
    fn record(&self, event: &AuditEvent) -> Result<()>;
}

/// Records nothing (audit switched off, tests).
pub struct NoAudit;

impl AuditSink for NoAudit {
    fn record(&self, _: &AuditEvent) -> Result<()> {
        Ok(())
    }
}

// ── gaps ─────────────────────────────────────────────────────────────────────

/// A question the twin could not answer (§7.1 `report_gap`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Gap {
    pub id: String,
    pub ts: String,
    pub twin: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Coverage the twin had for it (`uncovered`, `partial`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<String>,
    /// `open` → `answered` (claim written) or `dismissed`.
    #[serde(default = "open")]
    pub status: String,
}

fn open() -> String {
    "open".into()
}

pub trait GapSink {
    /// Stores the gap; returns its id.
    fn report(&self, gap: Gap) -> Result<String>;
}

// ── approvals ────────────────────────────────────────────────────────────────

/// A level-3 action that needs approval.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ApprovalRequest {
    pub twin: String,
    pub user: Option<String>,
    pub action: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    /// Local mode: the user confirms in the harness (the hook answers `ask`).
    AskUserInHarness,
    /// Stage 2: someone else approved / rejected.
    Approved {
        by: String,
    },
    Rejected {
        by: String,
        reason: String,
    },
}

pub trait Approver {
    fn approve(&self, req: &ApprovalRequest) -> Approval;
}

/// Local mode is honest about what it is (§5.5): the user approves their own action.
pub struct LocalApprover;

impl Approver for LocalApprover {
    fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::AskUserInHarness
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VisibilityGrant;

    fn policy() -> Policy {
        let mut p = Policy::default();
        p.groups
            .insert("platform".into(), vec!["*@acme.example".into()]);
        p.groups
            .insert("interns".into(), vec!["intern.*@acme.example".into()]);
        p.visibility.grants.push(VisibilityGrant {
            groups: vec!["platform".into()],
            max: Visibility::Restricted,
        });
        p
    }

    #[test]
    fn groups_and_visibility_follow_the_policy() {
        let p = policy();
        let i = resolve(&p, Some("Intern.Bob@ACME.example"));
        assert_eq!(i.groups, vec!["interns", "platform"]);
        assert_eq!(i.max_visibility, Visibility::Restricted);
        let o = resolve(&p, Some("someone@other.example"));
        assert!(o.groups.is_empty());
        assert_eq!(o.max_visibility, Visibility::Team);
        assert_eq!(resolve(&p, None).max_visibility, Visibility::Team);
    }

    #[test]
    fn explicit_user_wins() {
        let id = LocalIdentity {
            explicit: Some("a@acme.example".into()),
            cwd: None,
        };
        assert_eq!(id.user().as_deref(), Some("a@acme.example"));
        assert_eq!(id.identity(&policy()).groups, vec!["platform"]);
    }

    #[test]
    fn email_from_git_config_text() {
        let t = "[core]\n\tbare = false\n[user]\n\tname = A\n\temail = \"a@acme.example\"\n[alias]\n\temail = x\n";
        assert_eq!(config_email(t).as_deref(), Some("a@acme.example"));
        assert_eq!(config_email("[core]\nemail = x\n"), None);
    }

    #[test]
    fn local_approver_is_the_user() {
        assert_eq!(
            LocalApprover.approve(&ApprovalRequest::default()),
            Approval::AskUserInHarness
        );
    }
}
