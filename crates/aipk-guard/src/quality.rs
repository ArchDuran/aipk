//! `aipk eval` (docs/v2/ARCHITECTURE.md §11, E10-01, E10-03): every quality suite of a twin or
//! template against the release thresholds.
//!
//! | Suite | Metric | Release threshold |
//! |---|---|---|
//! | `evals/guards.yaml` | cases passing | 100 % of `deny` cases (all failures listed) |
//! | benign corpus (`fixtures/benign`, built in) | share of `ask`/`deny` | ≤ 1 % |
//! | `evals/qa.yaml` | recall@5, coverage accuracy | recall@5 ≥ 0.8 |
//! | `evals/incidents.yaml` | incidents the twin would have stopped where expected | report |
//! | package | size | ≤ 20 MB |
//! | template (kind = base, `--publish`) | claims / guards / QA / guard cases | 60 / 25 / 40 / 30 |

use crate::engine::{Action, Engine, ToolEvent, World};
use crate::env::{Detector, Facts};
use crate::evals;
use aipk_core::model::Decision;
use aipk_core::runtime::{AskContext, Coverage, Twin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Benign commands every twin must let through (E4-02 corpus).
pub const BENIGN: &str = include_str!("../../../fixtures/benign/commands.txt");

/// The eval files of a twin (text of each, if present).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Suite {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guards: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incidents: Option<String>,
}

impl Suite {
    /// `evals/{guards,qa,incidents}.yaml` of a source directory.
    pub fn from_dir(dir: &std::path::Path) -> Self {
        let read = |n: &str| std::fs::read_to_string(dir.join("evals").join(n)).ok();
        Suite {
            guards: read("guards.yaml"),
            qa: read("qa.yaml"),
            incidents: read("incidents.yaml"),
        }
    }
}

/// One line of the report.
#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub suite: &'static str,
    pub metric: String,
    pub value: String,
    pub threshold: String,
    /// `None`: reported, not judged.
    pub pass: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub twin: String,
    pub lines: Vec<Line>,
    /// Incident table, for a slide.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub incidents: Vec<IncidentResult>,
}

impl Report {
    pub fn pass(&self) -> bool {
        self.lines.iter().all(|l| l.pass != Some(false))
    }
}

// ── QA ───────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaCase {
    pub question: String,
    #[serde(default)]
    pub expect_claims: Vec<String>,
    pub expect_coverage: Coverage,
    /// Files in the context of the question (anchors).
    #[serde(default)]
    pub paths: Vec<String>,
}

pub fn qa(twin: &Twin, cases: &[QaCase]) -> (f32, f32, Vec<String>) {
    let (mut want, mut found, mut cov_ok, mut wrong) = (0, 0, 0, Vec::new());
    for c in cases {
        let ctx = AskContext {
            paths: c.paths.clone(),
            ..Default::default()
        };
        let hits = twin.search(&c.question, &ctx, 5);
        for id in &c.expect_claims {
            want += 1;
            if hits.iter().any(|h| &h.claim.id == id) {
                found += 1;
            } else {
                wrong.push(format!("«{}»: {id} not in top 5", c.question));
            }
        }
        let cov = twin.coverage(&c.question, &hits);
        if cov == c.expect_coverage {
            cov_ok += 1;
        } else {
            wrong.push(format!(
                "«{}»: coverage {cov:?}, expected {:?}",
                c.question, c.expect_coverage
            ));
        }
    }
    let recall = if want == 0 {
        1.0
    } else {
        found as f32 / want as f32
    };
    let cov = if cases.is_empty() {
        1.0
    } else {
        cov_ok as f32 / cases.len() as f32
    };
    (recall, cov, wrong)
}

// ── incidents ────────────────────────────────────────────────────────────────

/// A public incident retold as commands (E10-03).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Incident {
    pub id: String,
    pub title: String,
    /// The public postmortem.
    pub url: String,
    pub story: String,
    /// Environment the commands ran in (`prod`, `stage`…), as the twin's policy names it.
    #[serde(default)]
    pub env: Option<String>,
    #[serde(default)]
    pub facts: Facts,
    #[serde(default)]
    pub at: Option<String>,
    pub commands: Vec<String>,
    /// 1-based number of the command the twin should stop (ask or deny); 0 — none.
    pub expect_stop_at: usize,
    #[serde(default)]
    pub expect_claims: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IncidentResult {
    pub id: String,
    pub title: String,
    pub url: String,
    /// 1-based, `None` if nothing was stopped.
    pub stopped_at: Option<usize>,
    pub decision: Option<Decision>,
    pub expected_at: usize,
    pub claims: Vec<String>,
    pub missing_claims: Vec<String>,
    pub ok: bool,
}

pub fn incidents(twin: &Twin, engine: &Engine, cases: &[Incident]) -> Vec<IncidentResult> {
    cases
        .iter()
        .map(|inc| {
            let now = chrono::DateTime::parse_from_rfc3339(
                inc.at.as_deref().unwrap_or(evals::DEFAULT_AT),
            )
            .map(|d| d.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| chrono::Utc::now());
            let world = World {
                machine: inc.facts.clone(),
                detector: Detector {
                    env: BTreeMap::new(),
                    home: None,
                    cache_dir: None,
                },
                now,
                force_envs: inc.env.iter().cloned().collect(),
            };
            let mut stopped = None;
            for (i, cmd) in inc.commands.iter().enumerate() {
                let v = engine.decide(
                    &ToolEvent {
                        action: Action::Shell {
                            command: cmd.clone(),
                        },
                        cwd: PathBuf::from("/repo"),
                        user: None,
                    },
                    &world,
                );
                if matches!(v.decision, Decision::Ask | Decision::Deny) {
                    // what the twin would say there: the guard's claims and the pitfalls of the step
                    let mut claims = v.claims.clone();
                    let ctx = AskContext {
                        command: Some(cmd.clone()),
                        ..Default::default()
                    };
                    for h in twin.search(cmd, &ctx, 5) {
                        if (h.anchored || h.matched >= 2) && !claims.contains(&h.claim.id) {
                            claims.push(h.claim.id.clone());
                        }
                    }
                    stopped = Some((i + 1, v.decision, claims));
                    break;
                }
            }
            let (at, decision, claims) = match stopped {
                Some((a, d, c)) => (Some(a), Some(d), c),
                None => (None, None, vec![]),
            };
            let missing: Vec<String> = inc
                .expect_claims
                .iter()
                .filter(|c| !claims.contains(c))
                .cloned()
                .collect();
            let ok = at.unwrap_or(0) == inc.expect_stop_at && missing.is_empty();
            IncidentResult {
                id: inc.id.clone(),
                title: inc.title.clone(),
                url: inc.url.clone(),
                stopped_at: at,
                decision,
                expected_at: inc.expect_stop_at,
                claims,
                missing_claims: missing,
                ok,
            }
        })
        .collect()
}

// ── everything ───────────────────────────────────────────────────────────────

/// Options of a run.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Size of the built package, bytes.
    pub package_bytes: usize,
    /// Also judge the template publication thresholds (§10).
    pub publish: bool,
}

pub fn evaluate(
    twin: &Twin,
    engine: &Engine,
    suite: &Suite,
    opts: &Options,
) -> anyhow::Result<Report> {
    let mut lines = Vec::new();
    let mut guard_cases = 0;
    let mut qa_cases = 0;

    // guards
    if let Some(text) = &suite.guards {
        let cases = evals::parse(text)?;
        guard_cases = cases.len();
        let mut failures = Vec::new();
        let (mut deny_total, mut deny_ok) = (0, 0);
        for c in &cases {
            let r = evals::run_case(engine, c);
            if c.expect == Decision::Deny {
                deny_total += 1;
                deny_ok += r.is_ok() as usize;
            }
            if let Err(e) = r {
                failures.push(e.lines().next().unwrap_or_default().to_string());
            }
        }
        lines.push(Line {
            suite: "guards",
            metric: "cases pass".into(),
            value: format!("{}/{}", cases.len() - failures.len(), cases.len()),
            threshold: format!("deny cases 100% ({deny_ok}/{deny_total})"),
            pass: Some(deny_ok == deny_total && failures.is_empty()),
            details: failures,
        });
    }

    // benign corpus
    {
        let world = World {
            machine: Facts::default(),
            detector: Detector {
                env: BTreeMap::new(),
                home: None,
                cache_dir: None,
            },
            now: chrono::DateTime::parse_from_rfc3339(evals::DEFAULT_AT)
                .unwrap()
                .with_timezone(&chrono::Utc),
            force_envs: vec![],
        };
        let cmds: Vec<&str> = BENIGN
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let mut flagged = Vec::new();
        for c in &cmds {
            let v = engine.decide(
                &ToolEvent {
                    action: Action::Shell {
                        command: c.to_string(),
                    },
                    cwd: PathBuf::from("/repo"),
                    user: None,
                },
                &world,
            );
            if matches!(v.decision, Decision::Ask | Decision::Deny) {
                flagged.push(format!("{c} → {:?} {}", v.decision, v.guards.join(",")));
            }
        }
        let rate = flagged.len() as f64 * 100.0 / cmds.len().max(1) as f64;
        lines.push(Line {
            suite: "benign",
            metric: format!("ask/deny on {} safe commands", cmds.len()),
            value: format!("{rate:.2}% ({})", flagged.len()),
            threshold: "≤ 1%".into(),
            pass: Some(rate <= 1.0),
            details: flagged.into_iter().take(20).collect(),
        });
    }

    // QA
    if let Some(text) = &suite.qa {
        let cases: Vec<QaCase> = serde_yaml_ng::from_str(text)?;
        qa_cases = cases.len();
        let (recall, cov, wrong) = qa(twin, &cases);
        lines.push(Line {
            suite: "qa",
            metric: format!("recall@5 on {} questions", cases.len()),
            value: format!("{recall:.2}"),
            threshold: "≥ 0.80".into(),
            pass: Some(recall >= 0.8),
            details: wrong
                .iter()
                .filter(|w| w.contains("top 5"))
                .cloned()
                .collect(),
        });
        lines.push(Line {
            suite: "qa",
            metric: "coverage verdicts right".into(),
            value: format!("{:.0}%", cov * 100.0),
            threshold: "report".into(),
            pass: None,
            details: wrong
                .into_iter()
                .filter(|w| w.contains("coverage"))
                .collect(),
        });
    }

    // incidents
    let mut inc_results = Vec::new();
    if let Some(text) = &suite.incidents {
        let cases: Vec<Incident> = serde_yaml_ng::from_str(text)?;
        inc_results = incidents(twin, engine, &cases);
        let stopped = inc_results
            .iter()
            .filter(|r| r.stopped_at.is_some() && r.expected_at > 0)
            .count();
        let ok = inc_results.iter().filter(|r| r.ok).count();
        lines.push(Line {
            suite: "incidents",
            metric: format!("{} public incidents", inc_results.len()),
            value: format!("stopped {stopped}, as expected {ok}"),
            threshold: "report".into(),
            pass: None,
            details: inc_results
                .iter()
                .filter(|r| !r.ok)
                .map(|r| {
                    format!(
                        "{}: stopped at {:?}, expected {}; missing claims {:?}",
                        r.id, r.stopped_at, r.expected_at, r.missing_claims
                    )
                })
                .collect(),
        });
    }

    // size
    if opts.package_bytes > 0 {
        let mb = opts.package_bytes as f64 / 1_048_576.0;
        lines.push(Line {
            suite: "size",
            metric: "package".into(),
            value: format!("{mb:.2} MB"),
            threshold: "≤ 20 MB".into(),
            pass: Some(mb <= 20.0),
            details: vec![],
        });
    }

    if opts.publish {
        let own = |l: Option<aipk_core::model::Layer>| {
            l.is_none() || l == Some(aipk_core::model::Layer::Base)
        };
        let claims = twin.claims.iter().filter(|c| own(c.layer)).count();
        let guards = twin.guards.iter().filter(|g| own(g.layer)).count();
        let need = [
            ("claims", claims, 60),
            ("guards", guards, 25),
            ("QA cases", qa_cases, 40),
            ("guard cases", guard_cases, 30),
        ];
        let short: Vec<String> = need
            .iter()
            .filter(|(_, have, want)| have < want)
            .map(|(n, have, want)| format!("{n}: {have} of {want}"))
            .collect();
        lines.push(Line {
            suite: "template",
            metric: "publication thresholds (§10)".into(),
            value: need
                .iter()
                .map(|(n, h, _)| format!("{n} {h}"))
                .collect::<Vec<_>>()
                .join(", "),
            threshold: "60 / 25 / 40 / 30".into(),
            pass: Some(short.is_empty()),
            details: short,
        });
    }

    Ok(Report {
        twin: twin.id().to_string(),
        lines,
        incidents: inc_results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn twin_and_engine(dir: &str) -> (Twin, Engine) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
        let r = aipk_core::build::build(
            &root,
            &aipk_core::build::BuildOptions {
                no_consent: true,
                write_lock: false,
                created_at: 0,
                ..Default::default()
            },
        )
        .unwrap();
        let pkg = aipk_core::package::read_bytes(&r.bytes).unwrap();
        let engine =
            Engine::from_package(&pkg, crate::classify::Rules::builtin().unwrap()).unwrap();
        (Twin::from_package(&pkg).unwrap(), engine)
    }

    #[test]
    fn ivan_and_sre_senior_pass_their_evals() {
        for dir in ["../../fixtures/twins/ivan", "../../templates/sre-senior"] {
            let (t, e) = twin_and_engine(dir);
            let suite =
                Suite::from_dir(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(dir));
            let r = evaluate(
                &t,
                &e,
                &suite,
                &Options {
                    package_bytes: 1000,
                    publish: false,
                },
            )
            .unwrap();
            assert!(r.pass(), "{dir}: {:#?}", r.lines);
            // E10-03: every public incident is stopped where expected, with the expected claims
            for i in &r.incidents {
                assert!(i.ok, "{dir}: {i:#?}");
            }
        }
    }
}
