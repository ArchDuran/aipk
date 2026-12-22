//! Policy (`policy.yaml`, §5.5): who sees what, what the agent may do where, escalation.

use super::manifest::{default_min_confidence, OnUncovered};
use super::{is_slug, Problems, Validate, Visibility};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)]
    pub identity: Identity,
    /// Group name → email globs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, Vec<String>>,
    /// Environment name → how to recognise it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub envs: BTreeMap<String, EnvDetect>,
    #[serde(default)]
    pub visibility: VisibilityPolicy,
    #[serde(default)]
    pub actions: Actions,
    #[serde(default)]
    pub answers: AnswersPolicy,
    /// Who to send uncovered questions to, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub escalation: Vec<String>,
    #[serde(default)]
    pub layers: LayersPolicy,
    /// What the twin adds to the agent's context on its own (E4-08).
    #[serde(default)]
    pub hints: HintsPolicy,
    /// What goes into the local audit log (§8.3, E8-02).
    #[serde(default)]
    pub audit: AuditPolicy,
}

/// Privacy settings of the audit log. warn/ask/deny decisions and gaps are always written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditPolicy {
    /// Also write `allow` decisions (a lot of lines).
    #[serde(default)]
    pub allow: bool,
    /// Write the text of questions to `ask` (otherwise only the fact and the coverage).
    #[serde(default)]
    pub questions: bool,
    /// Write the command text and file paths of guard decisions.
    #[serde(default = "yes")]
    pub commands: bool,
}

impl Default for AuditPolicy {
    fn default() -> Self {
        Self {
            allow: false,
            questions: false,
            commands: true,
        }
    }
}

/// Unprompted context from the hook: both are on unless switched off here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HintsPolicy {
    /// SessionStart memo: who the twin is, the repository's top prohibitions, how to ask.
    #[serde(default = "yes")]
    pub session: bool,
    /// UserPromptSubmit: up to 3 pitfalls when a prompt clearly hits one (severity ≥ medium).
    #[serde(default = "yes")]
    pub prompts: bool,
}

fn yes() -> bool {
    true
}

impl Default for HintsPolicy {
    fn default() -> Self {
        Self {
            session: true,
            prompts: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    #[serde(default)]
    pub source: IdentitySource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IdentitySource {
    /// Local mode: `git config user.email`.
    #[default]
    GitEmail,
    /// Stage 2: the server's SSO.
    Sso,
}

/// Every list is a set of globs; an environment matches when any detector matches.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnvDetect {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kube_context: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hostname: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub git_branch: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aws_profile: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VisibilityPolicy {
    /// What an unknown user sees.
    #[serde(default)]
    pub default_max: Visibility,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<VisibilityGrant>,
}

impl Default for VisibilityPolicy {
    fn default() -> Self {
        Self {
            default_max: Visibility::Team,
            grants: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VisibilityGrant {
    pub groups: Vec<String>,
    pub max: Visibility,
}

/// Action levels: 0 answer only, 1 suggest, 2 read-only, 3 with approval, 4 forbidden.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Actions {
    #[serde(default = "default_level")]
    pub default_level: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<ActionRule>,
}

fn default_level() -> u8 {
    1
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            default_level: default_level(),
            rules: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActionRule {
    /// Environment name; absent means any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// Groups the rule applies to; empty means everyone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    pub max_level: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnswersPolicy {
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,
    #[serde(default)]
    pub on_uncovered: OnUncovered,
    #[serde(default)]
    pub draft_claims: DraftClaims,
}

impl Default for AnswersPolicy {
    fn default() -> Self {
        Self {
            min_confidence: default_min_confidence(),
            on_uncovered: OnUncovered::default(),
            draft_claims: DraftClaims::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftClaims {
    /// Served with a "not confirmed" mark.
    #[default]
    Mark,
    Hide,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayersPolicy {
    /// Only the company layer may switch off a base guard, and must say why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disable_guards: Vec<DisableGuard>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DisableGuard {
    pub id: String,
    pub reason: String,
}

pub const MAX_LEVEL: u8 = 4;

impl Validate for Policy {
    fn validate_into(&self, p: &mut Problems) {
        for (name, globs) in &self.groups {
            p.check(
                is_slug(name),
                &format!("groups.{name}"),
                "group name must be [a-z0-9_-]",
            );
            p.check(
                !globs.is_empty(),
                &format!("groups.{name}"),
                "must list at least one email glob",
            );
        }
        for name in self.envs.keys() {
            p.check(
                is_slug(name),
                &format!("envs.{name}"),
                "environment name must be [a-z0-9_-]",
            );
        }
        let group_known = |g: &str| self.groups.contains_key(g);
        for (i, gr) in self.visibility.grants.iter().enumerate() {
            for g in &gr.groups {
                p.check(
                    group_known(g),
                    &format!("visibility.grants[{i}].groups"),
                    format!("unknown group `{g}`"),
                );
            }
            p.check(
                gr.max != Visibility::Secret,
                &format!("visibility.grants[{i}].max"),
                "secret is never served",
            );
        }
        p.check(
            self.visibility.default_max != Visibility::Secret,
            "visibility.default_max",
            "secret is never served",
        );
        p.check(
            self.actions.default_level <= MAX_LEVEL,
            "actions.default_level",
            "must be 0–4",
        );
        for (i, r) in self.actions.rules.iter().enumerate() {
            p.nested(format!("actions.rules[{i}]"), |p| {
                p.check(r.max_level <= MAX_LEVEL, "max_level", "must be 0–4");
                if let Some(e) = &r.env {
                    p.check(
                        self.envs.contains_key(e),
                        "env",
                        format!("unknown environment `{e}` (define it in envs)"),
                    );
                }
                for g in &r.groups {
                    p.check(group_known(g), "groups", format!("unknown group `{g}`"));
                }
            });
        }
        p.check(
            (0.0..=1.0).contains(&self.answers.min_confidence),
            "answers.min_confidence",
            "must be between 0 and 1",
        );
        for (i, d) in self.layers.disable_guards.iter().enumerate() {
            p.check(
                !d.id.trim().is_empty(),
                &format!("layers.disable_guards[{i}].id"),
                "must not be empty",
            );
            p.check(
                !d.reason.trim().is_empty(),
                &format!("layers.disable_guards[{i}].reason"),
                "a reason is required",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::from_yaml;

    const EXAMPLE: &str = r#"
identity:
  source: git_email
groups:
  platform: ["*@acme.example"]
  interns:  ["intern.*@acme.example"]
envs:
  prod:  { kube_context: ["prod-*"], hostname: ["*.prod.acme.internal"], git_branch: [] , path: [] }
  stage: { kube_context: ["stage-*"] }
visibility:
  default_max: team
  grants: [{ groups: [platform], max: restricted }]
actions:
  default_level: 1
  rules:
    - { env: prod,  groups: [interns], max_level: 0 }
    - { env: prod,  max_level: 2 }
    - { env: stage, max_level: 3 }
answers:
  min_confidence: 0.55
  on_uncovered: escalate
  draft_claims: mark
escalation: ["ivan", "petr", "oncall"]
layers:
  disable_guards: []
"#;

    #[test]
    fn round_trip() {
        let p: Policy = from_yaml(EXAMPLE, "policy.yaml").unwrap();
        assert_eq!(p.actions.rules.len(), 3);
        assert_eq!(p.envs["prod"].kube_context, vec!["prod-*"]);
        let back: Policy =
            from_yaml(&serde_yaml_ng::to_string(&p).unwrap(), "policy.yaml").unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn empty_policy_has_safe_defaults() {
        let p: Policy = from_yaml("{}", "policy.yaml").unwrap();
        assert_eq!(p.actions.default_level, 1);
        assert_eq!(p.visibility.default_max, Visibility::Team);
        assert_eq!(p.answers.on_uncovered, OnUncovered::Escalate);
    }

    #[test]
    fn rejects_dangling_references_and_levels() {
        let bad = EXAMPLE
            .replace(
                "{ env: stage, max_level: 3 }",
                "{ env: staging, max_level: 7 }",
            )
            .replace(
                "groups: [platform], max: restricted",
                "groups: [admins], max: secret",
            )
            .replace(
                "disable_guards: []",
                "disable_guards: [{ id: g_x, reason: \"\" }]",
            );
        let err = from_yaml::<Policy>(&bad, "policy.yaml")
            .unwrap_err()
            .to_string();
        for want in [
            "actions.rules[2].max_level: must be 0–4",
            "actions.rules[2].env: unknown environment `staging`",
            "visibility.grants[0].groups: unknown group `admins`",
            "visibility.grants[0].max: secret is never served",
            "layers.disable_guards[0].reason: a reason is required",
        ] {
            assert!(err.contains(want), "missing {want}: {err}");
        }
    }

    #[test]
    fn typo_in_key_is_an_error_with_line() {
        let err = from_yaml::<Policy>(&EXAMPLE.replace("escalation:", "escalaton:"), "policy.yaml")
            .unwrap_err();
        assert!(
            err.to_string().contains("unknown field `escalaton`"),
            "{err}"
        );
        assert_eq!(err.0[0].line, Some(23), "{err}");
    }
}
