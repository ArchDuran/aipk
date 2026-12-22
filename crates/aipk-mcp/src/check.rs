//! `check_command` and `check_plan` (docs/v2/ARCHITECTURE.md §7.1, §7.4, E3-03): the same engine as
//! the hook (E4-04), for harnesses without hooks ("soft guard") and for reviewing a plan before
//! running it. The server only judges: nothing here runs a command.

use crate::protocol::RpcError;
use crate::twin::TwinServer;
use aipk_core::model::{ClaimType, Decision};
use aipk_core::runtime::AskContext;
use aipk_guard::engine::{Action, Engine, ToolEvent, Verdict, World};
use aipk_guard::env::Detector;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Most steps a plan may have; the rest is reported as skipped.
const MAX_STEPS: usize = 40;
/// Pitfalls per plan step.
const STEP_PITFALLS: usize = 3;

/// What the server needs to judge commands like the hook does.
pub struct GuardCtx {
    pub engine: Engine,
    pub detector: Detector,
    /// The user's e-mail for group rules (`AIPK_USER`, else `git config user.email`).
    pub user: Option<String>,
    /// Fixed clock for tests; `None` = now.
    pub now: Option<DateTime<Utc>>,
}

impl GuardCtx {
    fn decide(&self, command: &str, cwd: &Path) -> Verdict {
        let world = World {
            machine: self.detector.machine(cwd),
            detector: self.detector.clone(),
            now: self.now.unwrap_or_else(Utc::now),
            force_envs: vec![],
        };
        self.engine.decide(
            &ToolEvent {
                action: Action::Shell {
                    command: command.to_string(),
                },
                cwd: cwd.to_path_buf(),
                user: self.user.clone(),
            },
            &world,
        )
    }
}

fn instructions(d: Decision) -> &'static str {
    match d {
        Decision::Allow => "The twin's guard allows this. Run it if the user asked for it.",
        Decision::Warn => "Allowed, but tell the user the warning in `message` (the twin's words) before running it.",
        Decision::Ask => "Do not run it yet. Show the user `message` and the cited claims and run it only after the user explicitly confirms.",
        Decision::Deny => "Do not run it. Tell the user why in the twin's words (`message`), cite the claims as [clm_…] and offer their `do_instead` if there is one.",
    }
}

fn cwd_arg(args: &Value) -> Result<PathBuf, RpcError> {
    match args.get("cwd") {
        None | Some(Value::Null) => Ok(std::env::current_dir().unwrap_or_default()),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(PathBuf::from(s)),
        Some(_) => Err(RpcError::invalid_params("`cwd` must be a non-empty string")),
    }
}

impl TwinServer {
    fn guard(&self) -> Result<&GuardCtx, RpcError> {
        self.guard
            .as_ref()
            .ok_or_else(|| RpcError::invalid_params("this package has no guard rules loaded"))
    }

    fn claim_items(&self, ids: &[String]) -> Vec<Value> {
        ids.iter()
            .filter_map(|id| self.twin.claims.iter().find(|c| &c.id == id))
            .map(|c| self.item(c))
            .collect()
    }

    fn verdict_json(&self, command: &str, v: &Verdict, trace: bool) -> Value {
        let mut out = json!({
            "command": command,
            "decision": v.decision,
            "message": v.message,
            "claims": self.claim_items(&v.claims),
            "guards": v.guards,
            "envs": v.envs,
        });
        if let Some(c) = v.class {
            out["class"] = json!(c.as_str());
        }
        if trace {
            out["trace"] = json!(v
                .trace
                .iter()
                .map(|t| match t.decision {
                    Some(d) => format!(
                        "{}: {} → {}",
                        t.source,
                        t.detail,
                        json!(d).as_str().unwrap_or("")
                    ),
                    None => format!("{}: {}", t.source, t.detail),
                })
                .collect::<Vec<_>>());
        }
        out
    }

    pub(crate) fn check_command(&self, args: &Value) -> Result<Value, RpcError> {
        let g = self.guard()?;
        let command = crate::twin::str_arg(args, "command")?
            .ok_or_else(|| RpcError::invalid_params("`command` is required"))?;
        let cwd = cwd_arg(args)?;
        let v = g.decide(&command, &cwd);
        if v.decision != Decision::Allow || self.twin.policy.audit.allow {
            let mut refs = v.guards.clone();
            refs.extend(v.claims.iter().cloned());
            self.record(aipk_core::ports::AuditEvent {
                kind: "check".into(),
                outcome: Some(format!("{:?}", v.decision).to_lowercase()),
                action: self
                    .twin
                    .policy
                    .audit
                    .commands
                    .then(|| command.chars().take(500).collect()),
                envs: v.envs.clone(),
                refs,
                ..Default::default()
            });
        }
        let mut out = self.verdict_json(&command, &v, true);
        out["twin"] = json!(self.twin.id());
        out["instructions"] = json!(instructions(v.decision));
        Ok(out)
    }

    pub(crate) fn check_plan(&self, args: &Value) -> Result<Value, RpcError> {
        let g = self.guard()?;
        let steps = match args.get("plan") {
            Some(Value::String(s)) => split_plan(s),
            Some(Value::Array(a)) => {
                let mut steps = Vec::new();
                for x in a {
                    let s = x
                        .as_str()
                        .ok_or_else(|| RpcError::invalid_params("`plan` items must be strings"))?;
                    steps.extend(split_plan(s).into_iter().map(|mut st| {
                        st.text = s.trim().to_string();
                        st
                    }));
                }
                merge_same_text(steps)
            }
            _ => {
                return Err(RpcError::invalid_params(
                    "`plan` is required: text or a list of steps",
                ))
            }
        };
        if steps.is_empty() {
            return Err(RpcError::invalid_params("`plan` has no steps"));
        }
        let cwd = cwd_arg(args)?;
        let skipped = steps.len().saturating_sub(MAX_STEPS);
        let mut overall = Decision::Allow;
        let mut out_steps = Vec::new();
        for (i, st) in steps.into_iter().take(MAX_STEPS).enumerate() {
            let commands: Vec<String> = st
                .commands
                .into_iter()
                .filter(|c| looks_like_command(g.engine.rules(), c))
                .collect();
            let mut decision = Decision::Allow;
            let mut seen: Vec<String> = Vec::new();
            let mut checked = Vec::new();
            for c in &commands {
                let v = g.decide(c, &cwd);
                decision = decision.max(v.decision);
                seen.extend(v.claims.iter().cloned());
                checked.push(self.verdict_json(c, &v, false));
            }
            let ctx = AskContext {
                command: commands.first().cloned(),
                ..Default::default()
            };
            let kinds = [ClaimType::Pitfall, ClaimType::Prohibition, ClaimType::Rule];
            let pitfalls: Vec<Value> = self
                .twin
                .search(&st.text, &ctx, STEP_PITFALLS * 3)
                .into_iter()
                .filter(|h| kinds.contains(&h.claim.kind) && (h.anchored || h.matched >= 2))
                .filter(|h| !seen.contains(&h.claim.id))
                .take(STEP_PITFALLS)
                .map(|h| self.item(h.claim))
                .collect();
            overall = overall.max(decision);
            out_steps.push(json!({
                "step": i + 1,
                "text": st.text,
                "decision": decision,
                "commands": checked,
                "pitfalls": pitfalls,
            }));
        }
        let mut out = json!({
            "twin": self.twin.id(),
            "decision": overall,
            "steps": out_steps,
            "instructions": match overall {
                Decision::Allow | Decision::Warn => "Go through the steps with the user: mention every warning and pitfall (cite [clm_…]) where it applies.",
                Decision::Ask => "Some steps need the user's explicit confirmation (decision `ask`): show their messages and get a yes before those steps. Mention pitfalls with citations.",
                Decision::Deny => "Some steps are forbidden by the twin (decision `deny`): do not run them; rewrite the plan using the claims' `do_instead`, then check it again.",
            },
        });
        if skipped > 0 {
            out["skipped_steps"] = json!(skipped);
        }
        Ok(out)
    }
}

/// One plan step: its text and the commands found in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Step {
    pub text: String,
    pub commands: Vec<String>,
}

/// Splits plan text into steps: one per non-empty line outside code blocks; lines of a fenced
/// block are commands of the step before it (or a step of their own). Commands also come from
/// `inline code` and from a line that starts with `$ `.
pub(crate) fn split_plan(text: &str) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    let mut in_fence = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if in_fence {
            let cmd = line.strip_prefix("$ ").unwrap_or(line).to_string();
            if cmd.starts_with('#') {
                continue;
            }
            match steps.last_mut() {
                Some(s) => s.commands.push(cmd),
                None => steps.push(Step {
                    text: cmd.clone(),
                    commands: vec![cmd],
                }),
            }
            continue;
        }
        let text = strip_marker(line);
        if text.is_empty() {
            continue;
        }
        let mut commands = inline_code(text);
        if commands.is_empty() {
            commands.push(text.strip_prefix("$ ").unwrap_or(text).to_string());
        }
        steps.push(Step {
            text: text.to_string(),
            commands,
        });
    }
    steps
}

fn merge_same_text(steps: Vec<Step>) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    for s in steps {
        match out.last_mut() {
            Some(last) if last.text == s.text => last.commands.extend(s.commands),
            _ => out.push(s),
        }
    }
    out
}

/// `1. `, `1) `, `- `, `* `, `+ `, `- [ ] ` list markers.
fn strip_marker(line: &str) -> &str {
    let mut s = line;
    let digits = s.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let rest = &s[digits..];
        if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            s = r;
        }
    } else if let Some(r) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
    {
        s = r;
    }
    for box_ in ["[ ] ", "[x] ", "[X] "] {
        if let Some(r) = s.strip_prefix(box_) {
            s = r;
        }
    }
    s.trim()
}

fn inline_code(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut parts = text.split('`');
    parts.next();
    while let (Some(code), Some(_)) = (parts.next(), parts.next()) {
        out.push(code.trim().to_string());
    }
    // an unclosed last span: `split` leaves it as the final odd part
    out.retain(|c| !c.is_empty());
    out
}

/// A plan line is a command when the shell parser finds at least one program we have rules for:
/// prose ("restart kafka after 22:00") and names in backticks (`kafka`) are not judged.
fn looks_like_command(rules: &aipk_guard::classify::Rules, text: &str) -> bool {
    let v = rules.classify_line(text);
    v.commands.iter().any(|(c, _)| rules.knows(c.program()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_text_splits_into_steps_and_commands() {
        let plan = "1. Проверить ISR: `kafka-topics.sh --describe --under-replicated-partitions`\n\
                    2) Перезапустить брокер\n\
                    ```bash\n$ kubectl -n kafka rollout restart sts/kafka\n# comment\n```\n\
                    - [ ] $ redis-cli -h redis-cache-3 FLUSHALL\n\
                    \n\
                    * Написать в канал";
        let s = split_plan(plan);
        assert_eq!(s.len(), 4, "{s:#?}");
        assert_eq!(
            s[0].commands,
            vec!["kafka-topics.sh --describe --under-replicated-partitions"]
        );
        assert_eq!(s[1].text, "Перезапустить брокер");
        assert_eq!(
            s[1].commands,
            vec![
                "Перезапустить брокер",
                "kubectl -n kafka rollout restart sts/kafka"
            ]
        );
        assert_eq!(s[2].commands, vec!["redis-cli -h redis-cache-3 FLUSHALL"]);
        assert_eq!(s[3].text, "Написать в канал");
    }

    #[test]
    fn prose_is_not_a_command() {
        let r = aipk_guard::classify::Rules::builtin().unwrap();
        assert!(!looks_like_command(&r, "Перезапустить брокер"));
        assert!(!looks_like_command(&r, "kafka"));
        assert!(looks_like_command(&r, "kubectl get pods"));
        assert!(looks_like_command(&r, "sudo systemctl restart nginx"));
    }
}
