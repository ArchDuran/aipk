//! `aipk.toml` (§5.1).

use super::{is_slug, Problems, Validate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub twin: Twin,
    /// Required for `kind = "person"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub answers: AnswersConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Twin {
    /// `[a-z0-9-]`, unique in the environment.
    pub id: String,
    pub display_name: String,
    pub kind: TwinKind,
    /// Semver.
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<Grade>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub competencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    /// From general to specific: `template:<id>@<semver-req>` or `path:<dir>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<String>,
}

/// The language aipk's own words are in when it speaks for a twin (guard reasons, memo, hints).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Ru,
    En,
}

impl Twin {
    /// The first of `languages`: Russian for `ru…` or when none is given, English otherwise.
    pub fn lang(&self) -> Lang {
        match self.languages.first() {
            Some(l) if !l.to_lowercase().starts_with("ru") => Lang::En,
            _ => Lang::Ru,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TwinKind {
    Base,
    Company,
    Person,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    Junior,
    Middle,
    Senior,
    Lead,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub name: String,
    /// Not published outside the company package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lifecycle {
    /// The person layer is switched off when consent is older than this.
    #[serde(default = "default_expiry")]
    pub expires_after_days: u32,
    #[serde(default)]
    pub status: LifecycleStatus,
}

fn default_expiry() -> u32 {
    90
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            expires_after_days: default_expiry(),
            status: LifecycleStatus::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStatus {
    #[default]
    Draft,
    Pilot,
    Active,
    Paused,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnswersConfig {
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,
    #[serde(default)]
    pub on_uncovered: OnUncovered,
}

pub(crate) fn default_min_confidence() -> f32 {
    0.55
}

impl Default for AnswersConfig {
    fn default() -> Self {
        Self {
            min_confidence: default_min_confidence(),
            on_uncovered: OnUncovered::default(),
        }
    }
}

/// What to do when the twin's knowledge does not cover a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OnUncovered {
    #[default]
    Escalate,
    Partial,
    Refuse,
}

/// A parsed `extends` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extends {
    Template { id: String, req: semver::VersionReq },
    Path(String),
}

impl Extends {
    pub fn parse(s: &str) -> Result<Self, String> {
        if let Some(rest) = s.strip_prefix("template:") {
            let (id, req) = rest.split_once('@').unwrap_or((rest, "*"));
            if !is_slug(id) {
                return Err(format!("template id `{id}` must be [a-z0-9-]"));
            }
            let req = semver::VersionReq::parse(req)
                .map_err(|e| format!("bad version requirement `{req}`: {e}"))?;
            Ok(Extends::Template {
                id: id.to_string(),
                req,
            })
        } else if let Some(p) = s.strip_prefix("path:") {
            if p.is_empty() {
                return Err("empty path".into());
            }
            Ok(Extends::Path(p.to_string()))
        } else {
            Err(format!("`{s}` must start with `template:` or `path:`"))
        }
    }
}

impl Validate for Manifest {
    fn validate_into(&self, p: &mut Problems) {
        let t = &self.twin;
        p.check(
            is_slug(&t.id) && !t.id.contains('_'),
            "twin.id",
            format!("`{}` must be [a-z0-9-]", t.id),
        );
        p.check(
            !t.display_name.trim().is_empty(),
            "twin.display_name",
            "must not be empty",
        );
        if let Err(e) = semver::Version::parse(&t.version) {
            p.add(
                "twin.version",
                format!("`{}` is not semver: {e}", t.version),
            );
        }
        for (i, e) in t.extends.iter().enumerate() {
            if let Err(msg) = Extends::parse(e) {
                p.add(&format!("twin.extends[{i}]"), msg);
            }
        }
        if t.kind == TwinKind::Base && t.extends.iter().any(|e| e.starts_with("path:")) {
            p.add(
                "twin.extends",
                "a base template can only extend other templates",
            );
        }
        match (&self.owner, t.kind) {
            (None, TwinKind::Person) => p.add("owner", "required for kind = \"person\""),
            (Some(o), _) => p.check(!o.name.trim().is_empty(), "owner.name", "must not be empty"),
            _ => {}
        }
        p.check(
            self.lifecycle.expires_after_days > 0,
            "lifecycle.expires_after_days",
            "must be > 0",
        );
        p.check(
            (0.0..=1.0).contains(&self.answers.min_confidence),
            "answers.min_confidence",
            "must be between 0 and 1",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::from_toml;

    pub const EXAMPLE: &str = r#"
[twin]
id            = "ivan"
display_name  = "Иван Петров (двойник)"
kind          = "person"
version       = "0.3.0"
grade         = "senior"
competencies  = ["sre", "kubernetes", "postgres"]
languages     = ["ru", "en"]
extends       = ["template:sre-senior@^1.4", "path:../acme-infra"]

[owner]
name          = "Иван Петров"
contact       = "ivan@acme.example"

[lifecycle]
expires_after_days = 90
status        = "pilot"

[answers]
min_confidence = 0.55
on_uncovered   = "escalate"
"#;

    #[test]
    fn round_trip() {
        let m: Manifest = from_toml(EXAMPLE, "aipk.toml").unwrap();
        assert_eq!(m.twin.grade, Some(Grade::Senior));
        assert_eq!(
            Extends::parse(&m.twin.extends[0]).unwrap(),
            Extends::Template {
                id: "sre-senior".into(),
                req: semver::VersionReq::parse("^1.4").unwrap()
            }
        );
        let back: Manifest = from_toml(&toml::to_string(&m).unwrap(), "aipk.toml").unwrap();
        assert_eq!(m, back);
    }

    #[test]
    fn defaults_for_a_minimal_base() {
        let m: Manifest = from_toml(
            "[twin]\nid = \"sre-senior\"\ndisplay_name = \"SRE senior\"\nkind = \"base\"\nversion = \"1.4.0\"\n",
            "aipk.toml",
        )
        .unwrap();
        assert_eq!(m.lifecycle.expires_after_days, 90);
        assert_eq!(m.answers.on_uncovered, OnUncovered::Escalate);
    }

    #[test]
    fn rejects_bad_values_with_field_paths() {
        let bad = EXAMPLE
            .replace("\"ivan\"", "\"Ivan Petrov\"")
            .replace("\"0.3.0\"", "\"0.3\"")
            .replace("template:sre-senior@^1.4", "sre-senior");
        let err = from_toml::<Manifest>(&bad, "aipk.toml")
            .unwrap_err()
            .to_string();
        assert!(err.contains("twin.id"), "{err}");
        assert!(err.contains("twin.version"), "{err}");
        assert!(err.contains("twin.extends[0]"), "{err}");
    }

    #[test]
    fn person_needs_owner() {
        let bad = EXAMPLE.replace(
            "[owner]\nname          = \"Иван Петров\"\ncontact       = \"ivan@acme.example\"\n",
            "",
        );
        let err = from_toml::<Manifest>(&bad, "aipk.toml")
            .unwrap_err()
            .to_string();
        assert!(err.contains("owner: required"), "{err}");
    }

    #[test]
    fn unknown_enum_and_field_have_line_numbers() {
        let err = from_toml::<Manifest>(&EXAMPLE.replace("\"pilot\"", "\"live\""), "aipk.toml")
            .unwrap_err();
        assert_eq!(err.0[0].line, Some(18), "{err}");
        assert!(err.to_string().contains("unknown variant `live`"), "{err}");
        let err =
            from_toml::<Manifest>(&EXAMPLE.replace("grade ", "grad "), "aipk.toml").unwrap_err();
        assert!(err.to_string().contains("unknown field `grad`"), "{err}");
    }
}
