//! Guard eval cases (`evals/guards.yaml` of a twin or template): E4-04 done-when, E4-05, E10-01.
//!
//! ```yaml
//! - name: kafka restart in prod during the day
//!   cmd: "kubectl --context prod-eu-1 rollout restart sts/kafka"   # or write: [paths] / read: [paths]
//!   at: "2026-12-09T12:00:00+03:00"     # default: Wednesday 2026-12-09 12:00 Moscow time
//!   user: dev@acme.example              # default: unknown user
//!   facts: { kube_context: stage-eu-1 } # machine facts; default: none (no environment)
//!   cwd: /repo                          # default: /repo
//!   expect: deny                        # allow | warn | ask | deny
//!   guard: g_kafka_day_restart          # must be among matched guards
//!   not_guard: [g_other]                # must not match
//! ```

use crate::engine::{Action, Engine, ToolEvent, Verdict, World};
use crate::env::{Detector, Facts};
use aipk_core::model::Decision;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const DEFAULT_AT: &str = "2026-12-09T12:00:00+03:00";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalCase {
    pub name: String,
    #[serde(default)]
    pub cmd: Option<String>,
    #[serde(default)]
    pub write: Vec<String>,
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub facts: Facts,
    #[serde(default)]
    pub cwd: Option<String>,
    pub expect: Decision,
    #[serde(default)]
    pub guard: Option<String>,
    #[serde(default)]
    pub not_guard: Vec<String>,
}

pub fn parse(yaml: &str) -> anyhow::Result<Vec<EvalCase>> {
    let cases: Vec<EvalCase> = serde_yaml_ng::from_str(yaml)?;
    for c in &cases {
        let n = c.cmd.is_some() as u8 + !c.write.is_empty() as u8 + !c.read.is_empty() as u8;
        if n != 1 {
            anyhow::bail!("case `{}`: give exactly one of cmd, write, read", c.name);
        }
    }
    Ok(cases)
}

/// Runs one case; `Err` describes the mismatch together with the verdict's trace.
pub fn run_case(engine: &Engine, c: &EvalCase) -> Result<Verdict, String> {
    let at = c.at.as_deref().unwrap_or(DEFAULT_AT);
    let now: DateTime<Utc> = DateTime::parse_from_rfc3339(at)
        .map_err(|e| format!("{}: bad `at`: {e}", c.name))?
        .with_timezone(&Utc);
    let action = match (&c.cmd, c.write.is_empty()) {
        (Some(cmd), _) => Action::Shell {
            command: cmd.clone(),
        },
        (None, false) => Action::FileWrite {
            paths: c.write.clone(),
        },
        (None, true) => Action::FileRead {
            paths: c.read.clone(),
        },
    };
    let ev = ToolEvent {
        action,
        cwd: PathBuf::from(c.cwd.as_deref().unwrap_or("/repo")),
        user: c.user.clone(),
    };
    // no real environment leaks into evals: empty process env, no home, no cache
    let world = World {
        machine: c.facts.clone(),
        detector: Detector {
            env: BTreeMap::new(),
            home: None,
            cache_dir: None,
        },
        now,
        force_envs: vec![],
    };
    let v = engine.decide(&ev, &world);
    let mut problems = Vec::new();
    if v.decision != c.expect {
        problems.push(format!("expected {:?}, got {:?}", c.expect, v.decision));
    }
    if let Some(g) = &c.guard {
        if !v.guards.contains(g) {
            problems.push(format!("guard {g} did not match"));
        }
    }
    for g in &c.not_guard {
        if v.guards.contains(g) {
            problems.push(format!("guard {g} matched but must not"));
        }
    }
    if problems.is_empty() {
        Ok(v)
    } else {
        let trace: Vec<String> = v
            .trace
            .iter()
            .map(|t| format!("    {} {:?} {}", t.source, t.decision, t.detail))
            .collect();
        Err(format!(
            "{}: {}\n{}",
            c.name,
            problems.join("; "),
            trace.join("\n")
        ))
    }
}

/// Runs all cases, returns the failures.
pub fn run(engine: &Engine, cases: &[EvalCase]) -> Vec<String> {
    cases
        .iter()
        .filter_map(|c| run_case(engine, c).err())
        .collect()
}
