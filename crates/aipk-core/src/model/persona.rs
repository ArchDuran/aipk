//! Personality (`persona.yaml`, §5.3). `persona.md` is free text and is not modelled.

use super::{Problems, Validate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Persona {
    #[serde(default)]
    pub style: Style,
    /// In order of importance, each with evidence (`src_id#loc`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub priorities: Vec<Priority>,
    #[serde(default)]
    pub risk: Risk,
    #[serde(default)]
    pub teaching: Teaching,
    /// Mirrored as `boundary` claims.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boundaries: Vec<PersonaBoundary>,
    /// Shown whenever the twin speaks: it is a twin, not the person.
    #[serde(default)]
    pub disclosure: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Style {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Words per message, computed from the exports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_message_len: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formality: Option<Level>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directness: Option<Level>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub humor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<Frequency>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signature_phrases: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Frequency {
    Never,
    Rare,
    Often,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Priority {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Risk {
    #[serde(default)]
    pub default: RiskAppetite,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub says_no_when: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub says_try_when: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RiskAppetite {
    #[default]
    Conservative,
    Balanced,
    Bold,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Teaching {
    #[serde(default)]
    pub mode: TeachingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with_juniors: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TeachingMode {
    #[default]
    Direct,
    Socratic,
    Mixed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PersonaBoundary {
    pub topic: String,
    /// Twin id or person handle to send the question to.
    pub refer_to: String,
}

impl Validate for Persona {
    fn validate_into(&self, p: &mut Problems) {
        for (i, pr) in self.priorities.iter().enumerate() {
            p.check(
                !pr.text.trim().is_empty(),
                &format!("priorities[{i}].text"),
                "must not be empty",
            );
            for (j, e) in pr.evidence.iter().enumerate() {
                p.check(
                    e.starts_with("src_"),
                    &format!("priorities[{i}].evidence[{j}]"),
                    format!("`{e}` must reference a source: `src_…#loc`"),
                );
            }
        }
        for (i, b) in self.boundaries.iter().enumerate() {
            p.check(
                !b.topic.trim().is_empty(),
                &format!("boundaries[{i}].topic"),
                "must not be empty",
            );
            p.check(
                !b.refer_to.trim().is_empty(),
                &format!("boundaries[{i}].refer_to"),
                "must not be empty",
            );
        }
        for (i, s) in self.style.signature_phrases.iter().enumerate() {
            p.check(
                !s.trim().is_empty(),
                &format!("style.signature_phrases[{i}]"),
                "must not be empty",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::from_yaml;

    const EXAMPLE: &str = r#"
style:
  language: ru
  avg_message_len: 38
  formality: low
  directness: high
  humor: dry
  emoji: rare
  signature_phrases: ["не трогай прод в пятницу", "сначала бэкап, потом герой"]
priorities:
  - { text: "Надёжность важнее скорости", evidence: ["src_tg_0042#msg:4512"] }
risk:
  default: conservative
  says_no_when: ["изменения в прод без бэкапа", "пятница после 16:00"]
  says_try_when: ["stage", "есть откат за 5 минут"]
teaching:
  mode: socratic
  with_juniors: "Сначала спрашивает, что уже проверили"
boundaries:
  - { topic: "billing internals", refer_to: "petr" }
disclosure: "Я — цифровой двойник Ивана, а не Иван. Опираюсь на его одобренные знания."
"#;

    #[test]
    fn round_trip() {
        let p: Persona = from_yaml(EXAMPLE, "persona.yaml").unwrap();
        assert_eq!(p.teaching.mode, TeachingMode::Socratic);
        let back: Persona =
            from_yaml(&serde_yaml_ng::to_string(&p).unwrap(), "persona.yaml").unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn empty_persona_is_valid() {
        let p: Persona = from_yaml("{}", "persona.yaml").unwrap();
        assert_eq!(p, Persona::default());
    }

    #[test]
    fn rejects_bad_values_with_lines() {
        let err = from_yaml::<Persona>(
            &EXAMPLE.replace("mode: socratic", "mode: shouting"),
            "persona.yaml",
        )
        .unwrap_err();
        assert_eq!(err.0[0].line, Some(17), "{err}");
        assert!(
            err.to_string().contains("unknown variant `shouting`"),
            "{err}"
        );
        let err = from_yaml::<Persona>(
            &EXAMPLE.replace("src_tg_0042#msg:4512", "чат с Димой"),
            "persona.yaml",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("priorities[0].evidence[0]"), "{err}");
    }
}
