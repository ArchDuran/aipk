//! Persona profile (docs/v2/ARCHITECTURE.md §5.3, §9.2 stage 7, E6-10).
//!
//! Deterministic style metrics over the senior's own messages (length, emoji, formality markers,
//! language, questions back, recurring phrases → `signature_phrases` candidates), plus an LLM
//! summary of priorities, risk, teaching and boundaries where every point must carry verbatim
//! quotes; points whose quotes are not found are dropped. The result is a draft:
//! `staging/persona.candidate.yaml` and `staging/persona.candidate.md`, applied in review.

use crate::candidate::{find_quote, norm};
use crate::llm::{self, LlmBackend, Meter, Req};
use crate::prompts;
use aipk_core::model::{
    Frequency, Level, Persona, PersonaBoundary, Priority, Risk, RiskAppetite, Style, Teaching,
    TeachingMode,
};
use aipk_ingest::StagedThread;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const PERSONA_YAML: &str = "persona.candidate.yaml";
pub const PERSONA_MD: &str = "persona.candidate.md";

/// One of the senior's messages with where it came from.
#[derive(Debug, Clone)]
pub struct Said {
    pub src: String,
    pub id: String,
    pub text: String,
}

pub fn senior_messages(threads: &[StagedThread]) -> Vec<Said> {
    let mut seen = BTreeSet::new();
    threads
        .iter()
        .flat_map(|t| {
            t.messages.iter().filter(|m| m.me).map(|m| Said {
                src: t.src.clone(),
                id: m.id.clone(),
                text: m.text.clone(),
            })
        })
        .filter(|s| seen.insert(s.id.clone()))
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub messages: usize,
    pub avg_words: f32,
    pub emoji_share: f32,
    pub formal_markers: usize,
    pub informal_markers: usize,
    pub cyrillic_share: f32,
    /// Share of messages that ask back (end with `?`).
    pub questions: f32,
    pub phrases: Vec<(String, usize)>,
}

fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0x1F000..=0x1F2FF) || c == '\u{FE0F}'
}

const FORMAL: &[&str] = &[
    "вы",
    "вас",
    "вам",
    "ваш",
    "пожалуйста",
    "коллеги",
    "уважаемые",
    "благодарю",
    "прошу",
    "please",
    "kindly",
    "regards",
    "colleagues",
    "sincerely",
];
const INFORMAL: &[&str] = &[
    "ты",
    "тебе",
    "тебя",
    "ок",
    "норм",
    "щас",
    "чё",
    "ща",
    "го",
    "збс",
    "ага",
    "давай",
    "hey",
    "yeah",
    "yep",
    "nope",
    "gonna",
    "wanna",
    "btw",
    "lol",
    "ok",
];

fn words(s: &str) -> Vec<String> {
    norm(s)
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Phrases of 3–7 words said in at least 3 different messages; a phrase inside a longer one
/// that is said as often is dropped.
fn phrases(msgs: &[Said]) -> Vec<(String, usize)> {
    let mut count: BTreeMap<Vec<String>, BTreeSet<usize>> = BTreeMap::new();
    for (i, m) in msgs.iter().enumerate() {
        // per sentence, so a phrase does not run over a full stop
        for sentence in m.text.split(['.', '!', '?', ';', '\n']) {
            let w = words(sentence);
            for n in 3..=7 {
                for g in w.windows(n) {
                    count.entry(g.to_vec()).or_default().insert(i);
                }
            }
        }
    }
    let stop = [
        "и", "в", "на", "не", "а", "что", "это", "по", "с", "к", "у", "то", "же", "из", "за",
        "the", "a", "an", "to", "of", "in", "on", "is", "it", "and", "for", "that", "this", "i",
        "you",
    ];
    let mut good: Vec<(Vec<String>, usize)> = count
        .into_iter()
        .map(|(g, s)| (g, s.len()))
        .filter(|(g, n)| *n >= 3 && g.iter().filter(|w| !stop.contains(&w.as_str())).count() >= 2)
        .collect();
    good.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.len().cmp(&a.0.len())));
    let mut out: Vec<(Vec<String>, usize)> = Vec::new();
    for (g, n) in good {
        let joined = g.join(" ");
        if out
            .iter()
            .any(|(o, m)| o.join(" ").contains(&joined) && *m >= n)
        {
            continue;
        }
        out.retain(|(o, m)| !(joined.contains(&o.join(" ")) && n >= *m));
        out.push((g, n));
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.len().cmp(&a.0.len())));
    out.into_iter()
        .take(10)
        .map(|(g, n)| (g.join(" "), n))
        .collect()
}

pub fn metrics(msgs: &[Said]) -> Metrics {
    let n = msgs.len().max(1) as f32;
    let all: Vec<Vec<String>> = msgs.iter().map(|m| words(&m.text)).collect();
    let letters: Vec<char> = msgs
        .iter()
        .flat_map(|m| m.text.chars())
        .filter(|c| c.is_alphabetic())
        .collect();
    let cyr = letters
        .iter()
        .filter(|c| ('\u{400}'..='\u{4FF}').contains(*c))
        .count();
    Metrics {
        messages: msgs.len(),
        avg_words: all.iter().map(Vec::len).sum::<usize>() as f32 / n,
        emoji_share: msgs.iter().filter(|m| m.text.chars().any(is_emoji)).count() as f32 / n,
        formal_markers: all
            .iter()
            .flatten()
            .filter(|w| FORMAL.contains(&w.as_str()))
            .count(),
        informal_markers: all
            .iter()
            .flatten()
            .filter(|w| INFORMAL.contains(&w.as_str()))
            .count(),
        cyrillic_share: cyr as f32 / letters.len().max(1) as f32,
        questions: msgs
            .iter()
            .filter(|m| m.text.trim_end().ends_with('?'))
            .count() as f32
            / n,
        phrases: phrases(msgs),
    }
}

pub fn style(m: &Metrics) -> Style {
    let formality = if m.formal_markers > m.informal_markers * 2 {
        Level::High
    } else if m.informal_markers > m.formal_markers * 2 {
        Level::Low
    } else {
        Level::Medium
    };
    Style {
        language: Some(if m.cyrillic_share >= 0.5 { "ru" } else { "en" }.into()),
        avg_message_len: Some(m.avg_words.round() as u32),
        formality: Some(formality),
        directness: Some(if m.avg_words < 15.0 {
            Level::High
        } else {
            Level::Medium
        }),
        humor: None,
        emoji: Some(if m.emoji_share < 0.01 {
            Frequency::Never
        } else if m.emoji_share < 0.1 {
            Frequency::Rare
        } else {
            Frequency::Often
        }),
        signature_phrases: m.phrases.iter().take(6).map(|(p, _)| p.clone()).collect(),
    }
}

fn evidence_schema() -> Value {
    json!({"type": "array", "items": {"type": "object", "additionalProperties": false,
        "required": ["msg", "quote"], "properties": {"msg": {"type": "integer"}, "quote": {"type": "string"}}}})
}

pub fn schema() -> Value {
    let point = json!({"type": "object", "additionalProperties": false, "required": ["text", "evidence"],
        "properties": {"text": {"type": "string"}, "evidence": evidence_schema()}});
    json!({
        "type": "object", "additionalProperties": false,
        "required": ["priorities", "risk", "teaching", "boundaries", "tone", "summary"],
        "properties": {
            "priorities": {"type": "array", "items": point},
            "risk": {"type": "object", "additionalProperties": false,
                "required": ["default", "says_no_when", "says_try_when"],
                "properties": {
                    "default": {"type": "string", "enum": ["conservative", "balanced", "bold"]},
                    "says_no_when": {"type": "array", "items": point},
                    "says_try_when": {"type": "array", "items": point}
                }},
            "teaching": {"type": "object", "additionalProperties": false,
                "required": ["mode", "with_juniors", "evidence"],
                "properties": {
                    "mode": {"type": "string", "enum": ["direct", "socratic", "mixed"]},
                    "with_juniors": {"type": "string"},
                    "evidence": evidence_schema()
                }},
            "boundaries": {"type": "array", "items": {"type": "object", "additionalProperties": false,
                "required": ["topic", "refer_to"],
                "properties": {"topic": {"type": "string"}, "refer_to": {"type": "string"}}}},
            "tone": {"type": "string"},
            "summary": {"type": "string"}
        }
    })
}

/// Up to `max` substantive messages, spread over the corpus.
fn sample(msgs: &[Said], max: usize) -> Vec<&Said> {
    let good: Vec<&Said> = msgs.iter().filter(|m| words(&m.text).len() >= 4).collect();
    if good.len() <= max {
        return good;
    }
    let step = good.len() as f32 / max as f32;
    (0..max).map(|i| good[(i as f32 * step) as usize]).collect()
}

pub fn request(sample: &[&Said]) -> Req {
    let mut p = String::from("The senior's messages:\n");
    for (i, m) in sample.iter().enumerate() {
        p.push_str(&format!("[{}] {}\n", i + 1, m.text.replace('\n', " ")));
    }
    Req::new(prompts::body(prompts::PERSONA), p, schema())
}

/// `src#msg:id` references for quotes that are really there.
fn verified(sample: &[&Said], ev: &Value, quotes: &mut Vec<(String, String)>) -> Vec<String> {
    let mut out = Vec::new();
    for e in ev.as_array().into_iter().flatten() {
        let q = e["quote"].as_str().unwrap_or("");
        let named = (e["msg"].as_u64().unwrap_or(0) as usize).checked_sub(1);
        let order = named.into_iter().chain(0..sample.len());
        if let Some((m, found)) = order
            .filter(|i| *i < sample.len())
            .find_map(|i| find_quote(&sample[i].text, q).map(|f| (sample[i], f.to_string())))
        {
            let r = format!("{}#msg:{}", m.src, m.id);
            if !out.contains(&r) {
                out.push(r);
                quotes.push((found, m.src.clone()));
            }
        }
    }
    out
}

#[derive(Debug, Default)]
pub struct Draft {
    pub persona: Persona,
    pub md: String,
    pub metrics: Metrics,
    pub dropped_points: usize,
}

pub fn draft(
    threads: &[StagedThread],
    backend: Option<&dyn LlmBackend>,
    meter: &Meter,
    name: &str,
) -> Result<Draft> {
    let msgs = senior_messages(threads);
    let m = metrics(&msgs);
    let mut persona = Persona {
        style: style(&m),
        disclosure: if m.cyrillic_share >= 0.5 {
            format!("Я — цифровой двойник {name}, а не {name}. Опираюсь на одобренные знания.")
        } else {
            format!(
                "I am the digital twin of {name}, not {name}. I rely on their approved knowledge."
            )
        },
        ..Default::default()
    };
    let mut md = format!("# {name}\n\n");
    let mut dropped = 0;
    let mut quotes: Vec<(String, String)> = Vec::new();
    if let Some(b) = backend {
        let s = sample(&msgs, 200);
        let a = llm::complete(b, &request(&s), meter)?;
        let mut points =
            |v: &Value, quotes: &mut Vec<(String, String)>| -> Vec<(String, Vec<String>)> {
                let mut out = Vec::new();
                for p in v.as_array().into_iter().flatten() {
                    let ev = verified(&s, &p["evidence"], quotes);
                    if ev.is_empty() {
                        dropped += 1;
                    } else {
                        out.push((p["text"].as_str().unwrap_or("").trim().to_string(), ev));
                    }
                }
                out
            };
        persona.priorities = points(&a["priorities"], &mut quotes)
            .into_iter()
            .map(|(text, evidence)| Priority { text, evidence })
            .collect();
        persona.risk = Risk {
            default: serde_json::from_value(a["risk"]["default"].clone())
                .unwrap_or(RiskAppetite::Conservative),
            says_no_when: points(&a["risk"]["says_no_when"], &mut quotes)
                .into_iter()
                .map(|p| p.0)
                .collect(),
            says_try_when: points(&a["risk"]["says_try_when"], &mut quotes)
                .into_iter()
                .map(|p| p.0)
                .collect(),
        };
        let teach_ev = verified(&s, &a["teaching"]["evidence"], &mut quotes);
        persona.teaching = Teaching {
            mode: serde_json::from_value(a["teaching"]["mode"].clone())
                .unwrap_or(TeachingMode::Direct),
            with_juniors: a["teaching"]["with_juniors"]
                .as_str()
                .filter(|_| !teach_ev.is_empty())
                .map(String::from),
        };
        if teach_ev.is_empty() {
            dropped += 1;
        }
        persona.boundaries = a["boundaries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| {
                Some(PersonaBoundary {
                    topic: b["topic"].as_str()?.trim().to_lowercase(),
                    refer_to: b["refer_to"].as_str()?.trim().to_string(),
                })
            })
            .collect();
        md.push_str(a["summary"].as_str().unwrap_or("").trim());
        md.push_str("\n\n## Style\n\n");
        md.push_str(a["tone"].as_str().unwrap_or("").trim());
        md.push('\n');
    } else {
        md.push_str("(No summary was made: run `aipk extract` with an LLM backend.)\n");
    }
    md.push_str(&format!(
        "\n## Message statistics\n\n- messages: {}\n- words per message on average: {:.0}\n- with emoji: {:.0} %\n- questions back: {:.0} %\n",
        m.messages,
        m.avg_words,
        m.emoji_share * 100.0,
        m.questions * 100.0
    ));
    if !m.phrases.is_empty() {
        md.push_str("\n## Frequent phrases\n\n");
        for (p, n) in &m.phrases {
            md.push_str(&format!("- \"{p}\", {n} times\n"));
        }
    }
    if !quotes.is_empty() {
        md.push_str("\n## Quotes the profile is built on\n\n");
        for (q, src) in &quotes {
            md.push_str(&format!("- \"{q}\" ({src})\n"));
        }
    }
    Ok(Draft {
        persona,
        md,
        metrics: m,
        dropped_points: dropped,
    })
}

pub fn write(root: &Path, d: &Draft) -> Result<()> {
    let dir = aipk_ingest::staging(root);
    std::fs::write(
        dir.join(PERSONA_YAML),
        format!(
            "# Draft profile from `aipk extract`. Checked in `aipk review` and moved into persona.yaml.\n{}",
            serde_yaml_ng::to_string(&d.persona)?
        ),
    )?;
    std::fs::write(dir.join(PERSONA_MD), &d.md)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(t: &str) -> Said {
        Said {
            src: "src_tg_x".into(),
            id: format!("{}", t.len()),
            text: t.into(),
        }
    }

    #[test]
    fn recurring_phrases_and_style() {
        let msgs: Vec<Said> = [
            "сначала бэкап, потом герой",
            "ок, но сначала бэкап, потом герой",
            "помни: сначала бэкап, потом герой. и не трогай прод в пятницу",
            "не трогай прод в пятницу",
            "а что ты уже проверил?",
            "не трогай прод в пятницу, серьёзно",
            "а что ты уже проверил? логи смотрел?",
            "а что ты уже проверил",
        ]
        .iter()
        .map(|s| said(s))
        .collect();
        let m = metrics(&msgs);
        let ph: Vec<&str> = m.phrases.iter().map(|(p, _)| p.as_str()).collect();
        assert!(ph.contains(&"сначала бэкап потом герой"), "{ph:?}");
        assert!(ph.contains(&"не трогай прод в пятницу"), "{ph:?}");
        assert!(ph.contains(&"а что ты уже проверил"), "{ph:?}");
        let s = style(&m);
        assert_eq!(s.language.as_deref(), Some("ru"));
        assert_eq!(s.emoji, Some(Frequency::Never));
        assert_eq!(s.formality, Some(Level::Low));
    }
}
