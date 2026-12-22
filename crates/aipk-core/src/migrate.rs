//! `aipk migrate old.aipk` (docs/v2/ARCHITECTURE.md §6, E1-08): a v1 package → a v2 twin source.
//!
//! | v1 | v2 |
//! |---|---|
//! | `META` `[package]` | `aipk.toml` (id, version, display name) |
//! | `PERS` | `persona.md` |
//! | `CLMS` (not deprecated) | `claims.jsonl`, `type = fact`, same status; the v1 id is kept in `audit[]` |
//! | `CLMS.source` + `span` | `sources.jsonl` (`kind = document`), the span becomes the quote |
//! | `NKNW` `forbidden` | `prohibition` (severity high, the refusal as `why`) |
//! | `NKNW` `unknown`/`uncovered` | `boundary` (pattern words as topics) |
//! | `PLCY` | reported: v2 always cites; `forbidden` topics are added as prohibitions |
//! | `KNOW` chunks | sources (title, chunk count); the raw text is not carried over |
//!
//! `SKIL` skills go to `staging/v1-skills/*.md` (local raw material, never packed).
//! Everything else ( `TOOL`, vectors, `IDTY`, `ANSP`, `THKG`, `LICN`…) is listed in the
//! report as not migrated. v1 claims have no topics or why: the result is a starting point for
//! `aipk lint` and `aipk review`, not a finished twin.

use crate::format::{self, AipkPackage};
use crate::model::{
    AuditEntry, Claim, ClaimType, Severity, Source, SourceKind, SourceRef, Status, TwinKind,
    Visibility,
};
use crate::twin::{self, NewTwin};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Default)]
pub struct Report {
    pub id: String,
    pub facts: usize,
    pub prohibitions: usize,
    pub boundaries: usize,
    pub sources: usize,
    pub skipped_claims: usize,
    pub not_migrated: Vec<String>,
}

pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for ch in s.to_lowercase().chars() {
        let c = if ch.is_ascii_alphanumeric() { ch } else { '-' };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push(c);
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "migrated".into()
    } else {
        out
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn text(pkg: &AipkPackage, tag: &str) -> Option<String> {
    let s = pkg.section(tag)?;
    let data = pkg.section_data(s);
    // v1 gzip flag is per section; try plain first, then gzip
    if let Ok(t) = std::str::from_utf8(data) {
        return Some(t.to_string());
    }
    let mut out = String::new();
    use std::io::Read;
    flate2::read::GzDecoder::new(data)
        .read_to_string(&mut out)
        .ok()?;
    Some(out)
}

fn migrated(old: &str) -> AuditEntry {
    AuditEntry {
        ts: now(),
        action: format!("migrate: v1 {old}"),
        by: "aipk migrate".into(),
        reason: String::new(),
    }
}

/// Converts the v1 package bytes into a v2 source at `out` (must not exist or be empty).
pub fn migrate(bytes: Vec<u8>, out: &Path, id: Option<&str>, kind: TwinKind) -> Result<Report> {
    let pkg = format::parse_bytes(bytes).context("not a readable v1 package")?;
    if pkg.version != 1 {
        bail!("this is not a v1 package (format v{})", pkg.version);
    }
    if pkg.raw.len() > 88
        && format::header_flags(&pkg.raw) & (format::PKG_FLAG_ENCRYPTED | format::PKG_FLAG_SEALED)
            != 0
    {
        bail!("the package is encrypted or sealed: decrypt it with aipk v1 first");
    }
    let meta = pkg.meta().unwrap_or(toml::Value::Table(Default::default()));
    let name = meta
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or(&pkg.name)
        .to_string();
    let version = meta
        .get("package")
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .filter(|v| semver::Version::parse(v).is_ok())
        .unwrap_or("0.1.0")
        .to_string();
    let id = id.map(str::to_string).unwrap_or_else(|| slug(&name));
    let mut report = Report {
        id: id.clone(),
        ..Default::default()
    };

    twin::create(
        out,
        &NewTwin {
            id: id.clone(),
            kind,
            display_name: Some(name.clone()),
            extends: vec![],
        },
    )?;
    // keep the v1 version
    let manifest_path = out.join(twin::MANIFEST);
    let m = std::fs::read_to_string(&manifest_path)?.replace(
        "version       = \"0.1.0\"",
        &format!("version       = {version:?}"),
    );
    std::fs::write(&manifest_path, m)?;

    if let Some(p) = pkg.persona() {
        std::fs::write(
            out.join(twin::PERSONA_MD),
            format!(
                "<!-- migrated from the v1 package PERS section -->\n{}\n",
                p.trim()
            ),
        )?;
    }

    // sources from claim spans and KNOW chunks
    let mut sources: BTreeMap<String, Source> = BTreeMap::new();
    let source_for = |file: &str, sources: &mut BTreeMap<String, Source>| -> String {
        let sid = format!("src_{}", slug(file));
        sources.entry(sid.clone()).or_insert_with(|| Source {
            id: sid.clone(),
            kind: SourceKind::Document,
            title: Some(file.to_string()),
            from: None,
            to: None,
            sha256: None,
            quotes: vec![],
            url: None,
            license: None,
            visibility: Visibility::Team,
        });
        sid
    };

    let mut claims: Vec<Claim> = Vec::new();
    if let Some(t) = text(&pkg, "CLMS") {
        for line in t.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                report.skipped_claims += 1;
                continue;
            };
            let status = match v["status"].as_str().unwrap_or("extracted") {
                "canonical" => Status::Canonical,
                "reviewed" => Status::Reviewed,
                "deprecated" => {
                    report.skipped_claims += 1;
                    continue;
                }
                _ => Status::Extracted,
            };
            let text = v["text"].as_str().unwrap_or("").trim().to_string();
            if text.is_empty() {
                report.skipped_claims += 1;
                continue;
            }
            let mut refs = Vec::new();
            if let (Some(src), Some(span)) = (v["source"].as_str(), v["span"].as_str()) {
                if !src.is_empty() && !span.trim().is_empty() {
                    let sid = source_for(src, &mut sources);
                    let s = sources.get_mut(&sid).unwrap();
                    if !s.quotes.iter().any(|q| q == span) {
                        s.quotes.push(span.to_string());
                    }
                    refs.push(SourceRef {
                        src: sid,
                        quote: span.to_string(),
                        loc: None,
                    });
                }
            }
            claims.push(Claim {
                id: Claim::new_id(),
                kind: ClaimType::Fact,
                text,
                why: None,
                do_instead: None,
                condition: None,
                topics: vec![],
                severity: None,
                sources: refs,
                status,
                visibility: Visibility::Team,
                layer: None,
                owner: None,
                anchors: vec![],
                review_by: None,
                confidence: v["confidence"].as_f64().map(|c| c.clamp(0.0, 1.0) as f32),
                audit: vec![migrated(v["id"].as_str().unwrap_or("?"))],
            });
            report.facts += 1;
        }
    }

    let topics_of = |pattern: &str| -> Vec<String> {
        pattern
            .split('|')
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty())
            .collect()
    };
    let prohibition = |pattern: &str, message: &str, claims: &mut Vec<Claim>| {
        let topics = topics_of(pattern);
        claims.push(Claim {
            id: Claim::new_id(),
            kind: ClaimType::Prohibition,
            text: format!("Topic \"{}\" is off limits for answers.", topics.join(", ")),
            why: Some(if message.trim().is_empty() {
                "set this way in the v1 package (NKNW forbidden); add the reason".into()
            } else {
                message.trim().to_string()
            }),
            do_instead: None,
            condition: None,
            topics,
            severity: Some(Severity::High),
            sources: vec![],
            status: Status::Reviewed,
            visibility: Visibility::Team,
            layer: None,
            owner: None,
            anchors: vec![],
            review_by: None,
            confidence: None,
            audit: vec![migrated("NKNW forbidden")],
        });
    };
    if let Some(t) = text(&pkg, "NKNW") {
        for line in t.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let pattern = v["pattern"].as_str().or(v["topic"].as_str()).unwrap_or("");
            let message = v["message"]
                .as_str()
                .or(v["refusal"].as_str())
                .or(v["note"].as_str())
                .unwrap_or("");
            if pattern.trim().is_empty() {
                continue;
            }
            match v["type"].as_str().unwrap_or("unknown") {
                "forbidden" => {
                    prohibition(pattern, message, &mut claims);
                    report.prohibitions += 1;
                }
                _ => {
                    let topics = topics_of(pattern);
                    claims.push(Claim {
                        id: Claim::new_id(),
                        kind: ClaimType::Boundary,
                        text: if message.trim().is_empty() {
                            format!("The twin does not know about \"{}\".", topics.join(", "))
                        } else {
                            message.trim().to_string()
                        },
                        why: None,
                        do_instead: None,
                        condition: None,
                        topics,
                        severity: None,
                        sources: vec![],
                        status: Status::Reviewed,
                        visibility: Visibility::Team,
                        layer: None,
                        owner: None,
                        anchors: vec![],
                        review_by: None,
                        confidence: None,
                        audit: vec![migrated("NKNW unknown")],
                    });
                    report.boundaries += 1;
                }
            }
        }
    }
    if let Some(t) = text(&pkg, "PLCY") {
        if let Ok(v) = serde_json::from_str::<Value>(&t) {
            for f in v["forbidden"].as_array().into_iter().flatten() {
                if let Some(p) = f.as_str() {
                    prohibition(p, "", &mut claims);
                    report.prohibitions += 1;
                }
            }
            if v["partial_answer_allowed"].as_bool() == Some(false) {
                report.not_migrated.push(
                    "PLCY.partial_answer_allowed = false → set `answers.on_uncovered` in aipk.toml by hand".into(),
                );
            }
        }
    }
    if let Some(sec) = pkg.section("KNOW") {
        match format::parse_know_section(pkg.section_data(sec)) {
            Ok((chunks, _, _)) => {
                let mut per: BTreeMap<String, usize> = BTreeMap::new();
                for c in &chunks {
                    *per.entry(c.source.clone()).or_default() += 1;
                }
                for (file, n) in per {
                    if file.is_empty() {
                        continue;
                    }
                    source_for(&file, &mut sources);
                    report.not_migrated.push(format!(
                        "KNOW: {n} text chunks of {file} — raw text is not carried over; re-ingest the document if needed"
                    ));
                }
            }
            Err(e) => report.not_migrated.push(format!("KNOW: unreadable ({e})")),
        }
    }

    // v2 has no hand-written skills: keep their text in staging/ (never packed) for `aipk extract`
    let skills = pkg.skills();
    if !skills.is_empty() {
        let dir = out.join("staging").join("v1-skills");
        std::fs::create_dir_all(&dir)?;
        for s in &skills {
            std::fs::write(dir.join(format!("{}.md", slug(&s.name))), &s.content)?;
        }
        report.not_migrated.push(format!(
            "SKIL: {} skills saved to staging/v1-skills/ — turn them into claims with `aipk extract` or by hand",
            skills.len()
        ));
    }

    for s in &pkg.sections {
        if ![
            "META", "PERS", "CLMS", "NKNW", "PLCY", "KNOW", "SIGN", "SRCS", "SKIL", "INDX",
        ]
        .contains(&s.tag.as_str())
        {
            report
                .not_migrated
                .push(format!("{} ({} bytes): no v2 equivalent", s.tag, s.size));
        }
    }

    report.sources = sources.len();
    std::fs::write(out.join(twin::CLAIMS), crate::model::to_jsonl(&claims))?;
    let srcs: Vec<Source> = sources.into_values().collect();
    std::fs::write(out.join(twin::SOURCES), crate::model::to_jsonl(&srcs))?;
    // the result must load
    twin::TwinSource::load(out)
        .map_err(|e| anyhow::anyhow!("migrated source does not load:\n{e}"))?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A v1 package in the v1 layout (the same writer v1 used: header + sections, directory unused).
    fn v1_package() -> Vec<u8> {
        let sections: Vec<(&str, Vec<u8>)> = vec![
            ("META", b"[package]\nname = \"Rust Developer\"\nversion = \"1.2.0\"\n".to_vec()),
            ("PERS", "Опытный разработчик на Rust.".as_bytes().to_vec()),
            ("CLMS", concat!(
                r#"{"id":"rd_0001","text":"Clippy should run with -D warnings in CI.","source":"ci.md","span":"Run clippy with -D warnings","status":"canonical"}"#, "\n",
                r#"{"id":"rd_0002","text":"Old advice.","source":"ci.md","span":"x","status":"deprecated"}"#, "\n",
                r#"{"id":"rd_0003","text":"Prefer thiserror for libraries.","status":"extracted"}"#, "\n"
            ).as_bytes().to_vec()),
            ("NKNW", concat!(
                r#"{"type":"forbidden","pattern":"salary|зарплата","refusal":"О зарплатах не говорим."}"#, "\n",
                r#"{"type":"unknown","pattern":"frontend","note":"Фронтенд я не знаю."}"#, "\n"
            ).as_bytes().to_vec()),
            ("PLCY", br#"{"citation_required":true,"forbidden":["politics"],"partial_answer_allowed":true}"#.to_vec()),
            ("TOOL", b"[]".to_vec()),
        ];
        let mut out = Vec::new();
        out.extend_from_slice(b"AIPK");
        out.extend_from_slice(&1u32.to_le_bytes());
        let mut name = [0u8; 64];
        name[..14].copy_from_slice(b"rust_developer");
        out.extend_from_slice(&name);
        out.extend_from_slice(&1_700_000_000u64.to_le_bytes());
        out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        for (tag, data) in sections {
            out.extend_from_slice(tag.as_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(data.len() as u64).to_le_bytes());
            out.extend_from_slice(&data);
        }
        out
    }

    #[test]
    fn v1_package_becomes_a_loadable_v2_source() {
        let dir = std::env::temp_dir().join(format!("aipk-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = migrate(v1_package(), &dir, None, TwinKind::Company).unwrap();
        assert_eq!(r.id, "rust-developer");
        assert_eq!(
            (r.facts, r.prohibitions, r.boundaries, r.skipped_claims),
            (2, 2, 1, 1)
        );
        assert!(r.not_migrated.iter().any(|n| n.starts_with("TOOL")));
        let src = twin::TwinSource::load(&dir).unwrap();
        assert_eq!(src.manifest.twin.version, "1.2.0");
        assert!(src.persona_md.contains("Опытный разработчик"));
        let fact = src
            .claims
            .iter()
            .find(|c| c.text.starts_with("Clippy"))
            .unwrap();
        assert_eq!(fact.status, Status::Canonical);
        assert_eq!(fact.sources[0].quote, "Run clippy with -D warnings");
        assert!(fact.audit[0].action.contains("rd_0001"));
        assert_eq!(src.sources[0].quotes, vec!["Run clippy with -D warnings"]);
        // a company twin needs no consent: it builds
        crate::build::build(
            &dir,
            &crate::build::BuildOptions {
                write_lock: false,
                created_at: 0,
                ..Default::default()
            },
        )
        .unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }
}
