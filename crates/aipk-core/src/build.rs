//! `aipk build` (docs/v2/ARCHITECTURE.md §5.2, §6, E1-05): resolve layers, check, filter by
//! audience, index and write a `.aipk` v2 package.
//!
//! Checks (each fails the build):
//! - every claim quote is a verbatim substring of its source: of the thread text in
//!   `staging/threads.jsonl` when the source is there, otherwise of one of the quotes recorded
//!   for that source in `sources.jsonl`;
//! - every source a packaged claim cites exists;
//! - every claim a guard cites exists;
//! - regexes compile (model validation), layers merge (§6.1);
//! - a `person` twin has consent, unless built as a demo with `no_consent`.
//!
//! Only `canonical` and `draft` claims at or below the requested visibility go into the package;
//! `secret` never does. Sources are cut down to the quotes the packaged claims use.

use crate::layers::{self, Flattened, Lock, LOCK_FILE};
use crate::model::{Claim, Layer, Source, TwinKind, Visibility};
use crate::package::{self, PackageWriter};
use crate::retrieval::{Analyzer, Index, Synonyms};
use crate::twin::STAGING_DIR;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Staging file with normalized threads (written by `aipk ingest`, E6-05): `{"id": "src_…", "text": "…"}` per line.
pub const THREADS: &str = "threads.jsonl";

#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// Highest visibility to include (`team` by default). `secret` is rejected.
    pub visibility: Visibility,
    /// Build a person twin without consent: the package is marked as a demo.
    pub no_consent: bool,
    /// Seconds since the epoch written into the header and META (reproducible builds).
    pub created_at: u64,
    /// Write `aipk.lock` next to the source.
    pub write_lock: bool,
    /// Sign the package with this key (E1-06); `None` leaves it unsigned, with a warning.
    pub sign_with: Option<crate::trust::SigningKey>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            visibility: Visibility::Team,
            no_consent: false,
            created_at: now(),
            write_lock: true,
            sign_with: None,
        }
    }
}

/// Current time, or `SOURCE_DATE_EPOCH` if set.
pub fn now() -> u64 {
    std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        })
}

/// META section: what the package is and how it was built.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageMeta {
    pub format: u32,
    pub twin: crate::model::Twin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<crate::model::Owner>,
    pub lifecycle: crate::model::Lifecycle,
    pub answers: crate::model::AnswersConfig,
    pub build: BuildInfo,
    #[serde(default, rename = "layer")]
    pub layers: Vec<layers::LayerInfo>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        rename = "disabled_guard"
    )]
    pub disabled_guards: Vec<layers::DisabledGuard>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub created_at: u64,
    pub aipk: String,
    pub visibility: Visibility,
    /// Built without consent (demo only).
    pub demo: bool,
}

/// PRSN section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonaSection {
    pub persona: crate::model::Persona,
    pub persona_md: String,
}

/// What a build produced, for the report.
#[derive(Clone, Default)]
pub struct BuildReport {
    pub bytes: Vec<u8>,
    pub claims_by_type: BTreeMap<String, usize>,
    pub claims_by_layer: BTreeMap<String, usize>,
    pub guards: usize,
    pub sources: usize,
    pub excluded_status: usize,
    pub excluded_visibility: usize,
    pub conflicts: Vec<layers::Conflict>,
    pub lock_changes: Vec<String>,
    pub warnings: Vec<String>,
}

impl std::fmt::Debug for BuildReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuildReport")
            .field("bytes", &self.bytes.len())
            .field("claims_by_type", &self.claims_by_type)
            .field("guards", &self.guards)
            .field("warnings", &self.warnings)
            .finish_non_exhaustive()
    }
}

fn name(t: impl Serialize) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Builds the twin source at `root` into package bytes.
pub fn build(root: &Path, opts: &BuildOptions) -> Result<BuildReport> {
    if opts.visibility == Visibility::Secret {
        bail!("--visibility secret is not allowed: secret claims are never packaged");
    }
    let resolved = layers::resolve(root)?;
    let flat = layers::flatten(&resolved)?;
    let mut report = BuildReport {
        conflicts: flat.conflicts.clone(),
        ..Default::default()
    };

    // consent
    let person = flat.manifest.twin.kind == TwinKind::Person;
    let demo = person && opts.no_consent;
    let consent = if person && !opts.no_consent {
        let now = chrono::DateTime::from_timestamp(opts.created_at as i64, 0)
            .unwrap_or_else(chrono::Utc::now);
        Some(
            crate::consent::valid(root, &flat.manifest.twin.id, now).map_err(|e| {
                anyhow::anyhow!(
                    "{}: a person twin needs the senior's valid consent: {e:#} (for a demo use --no-consent)",
                    flat.manifest.twin.id
                )
            })?,
        )
    } else {
        None
    };
    if let (Some(c), Some(k)) = (&consent, &opts.sign_with) {
        if c.public_key != crate::trust::public_key_hex(k.verifying_key().as_bytes()) {
            report.warnings.push(
                "the consent was signed with another key than the package: fine if the senior's key changed, check otherwise".into(),
            );
        }
    }
    if opts.no_consent && !person {
        report
            .warnings
            .push("--no-consent has no effect: only person twins need consent".into());
    }
    if demo {
        report
            .warnings
            .push("built WITHOUT consent: the package is marked as a demo".into());
    }

    // lock
    let lock = Lock::from_layers(&resolved, root);
    if let Ok(old) = std::fs::read_to_string(root.join(LOCK_FILE)) {
        report.lock_changes = Lock::parse(&old)?.diff(&lock);
    }
    if opts.write_lock {
        std::fs::write(root.join(LOCK_FILE), lock.to_toml())
            .with_context(|| format!("write {LOCK_FILE}"))?;
    }

    let (claims, sources) = select(&flat, root, opts.visibility, &mut report)?;
    let guards = check_guards(&flat, &claims, &mut report)?;

    for c in &claims {
        *report.claims_by_type.entry(name(c.kind)).or_default() += 1;
        *report
            .claims_by_layer
            .entry(name(c.layer.unwrap_or(Layer::Base)))
            .or_default() += 1;
    }
    report.guards = guards.len();
    report.sources = sources.len();
    for c in &report.conflicts {
        let ids: Vec<String> = c
            .claims
            .iter()
            .map(|(l, id)| format!("{} ({})", id, name(l)))
            .collect();
        report.warnings.push(format!(
            "conflict on topics [{}]: {} — the last one wins; review it",
            c.topics.join(", "),
            ids.join(" vs ")
        ));
    }

    // sections
    let meta = PackageMeta {
        format: package::VERSION,
        twin: flat.manifest.twin.clone(),
        owner: flat.manifest.owner.clone(),
        lifecycle: flat.manifest.lifecycle.clone(),
        answers: flat.manifest.answers.clone(),
        build: BuildInfo {
            created_at: opts.created_at,
            aipk: env!("CARGO_PKG_VERSION").into(),
            visibility: opts.visibility,
            demo,
        },
        layers: flat.layers.clone(),
        disabled_guards: flat.disabled_guards.clone(),
    };
    let analyzer = Analyzer::default();
    let mut synonyms = Synonyms::default();
    for (canon, syns) in &flat.topics {
        synonyms.add_group(canon, syns, &analyzer);
    }
    let index = Index::build(&claims, synonyms, &analyzer);

    let mut w = PackageWriter::new(&flat.manifest.twin.id, opts.created_at);
    w.add(package::META, toml::to_string(&meta)?.as_bytes())?;
    w.add(
        package::PRSN,
        &serde_json::to_vec(&PersonaSection {
            persona: flat.persona.clone(),
            persona_md: flat.persona_md.clone(),
        })?,
    )?;
    w.add(package::CLMS, crate::model::to_jsonl(&claims).as_bytes())?;
    w.add(package::SRCS, crate::model::to_jsonl(&sources).as_bytes())?;
    w.add(package::GRDS, &serde_json::to_vec(&guards)?)?;
    w.add(package::PLCY, &serde_json::to_vec(&flat.policy)?)?;
    w.add(package::INDX, &index.to_bytes())?;
    if let Some(c) = &consent {
        w.add(package::CNST, &serde_json::to_vec(c)?)?;
    }
    // the twin's own eval cases travel with it: `aipk eval <pkg>` at the recipient (§11)
    let mut evals = BTreeMap::new();
    for name in ["guards", "qa", "incidents"] {
        if let Ok(t) = std::fs::read_to_string(root.join("evals").join(format!("{name}.yaml"))) {
            evals.insert(name, t);
        }
    }
    if !evals.is_empty() {
        w.add_with(package::EVAL, &serde_json::to_vec(&evals)?, true)?;
    }
    report.bytes = w.to_bytes()?;
    match &opts.sign_with {
        Some(key) => report.bytes = crate::trust::sign(&report.bytes, key)?,
        None => report.warnings.push(
            "the package is NOT signed: harnesses will refuse it without --allow-unsigned".into(),
        ),
    }
    Ok(report)
}

/// Source id → its staged text. Two line formats: `{id, text}` (one text per source) and the
/// ingest format `{src, messages: [{text}]}` (threads of a chat; texts are joined per source).
fn load_threads(root: &Path) -> Result<HashMap<String, String>> {
    let path = root.join(STAGING_DIR).join(THREADS);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(HashMap::new());
    };
    let mut out: HashMap<String, String> = HashMap::new();
    for (i, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let v: serde_json::Value =
            serde_json::from_str(line).with_context(|| format!("{}:{}", path.display(), i + 1))?;
        let (id, body) = match (v.get("src").and_then(|x| x.as_str()), v.get("messages")) {
            (Some(src), Some(msgs)) => (
                src.to_string(),
                msgs.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => match (
                v.get("id").and_then(|x| x.as_str()),
                v.get("text").and_then(|x| x.as_str()),
            ) {
                (Some(id), Some(t)) => (id.to_string(), t.to_string()),
                _ => anyhow::bail!(
                    "{}:{}: neither {{id, text}} nor {{src, messages}}",
                    path.display(),
                    i + 1
                ),
            },
        };
        let e = out.entry(id).or_default();
        if !e.is_empty() {
            e.push('\n');
        }
        e.push_str(&body);
    }
    Ok(out)
}

/// Picks the claims and sources that go into the package and checks their quotes.
fn select(
    flat: &Flattened,
    root: &Path,
    max: Visibility,
    report: &mut BuildReport,
) -> Result<(Vec<Claim>, Vec<Source>)> {
    let threads = load_threads(root)?;
    let sources: HashMap<&str, &Source> = flat.sources.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut errors = Vec::new();
    let mut claims = Vec::new();
    for c in &flat.claims {
        if !c.status.goes_into_package() {
            report.excluded_status += 1;
            continue;
        }
        if c.visibility > max {
            report.excluded_visibility += 1;
            continue;
        }
        for s in &c.sources {
            let ok = match (threads.get(&s.src), sources.get(s.src.as_str())) {
                (Some(text), _) => text.contains(&s.quote),
                (None, Some(src)) => src.quotes.iter().any(|q| q.contains(&s.quote)),
                (None, None) => {
                    errors.push(format!(
                        "claim {}: source `{}` is not in sources.jsonl",
                        c.id, s.src
                    ));
                    continue;
                }
            };
            if !ok {
                errors.push(format!(
                    "claim {}: quote is not a verbatim part of {}: «{}»",
                    c.id, s.src, s.quote
                ));
            }
            if let Some(src) = sources.get(s.src.as_str()) {
                if src.visibility > max {
                    errors.push(format!(
                        "claim {} ({}) cites source {} which is {}; raise the claim's visibility or drop the source",
                        c.id,
                        name(c.visibility),
                        s.src,
                        name(src.visibility)
                    ));
                }
            }
        }
        claims.push(c.clone());
    }
    if !errors.is_empty() {
        bail!("build checks failed:\n  {}", errors.join("\n  "));
    }
    // sources: only the cited ones, only with the quotes the packaged claims use
    let mut used: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in &claims {
        for s in &c.sources {
            let q = used.entry(s.src.clone()).or_default();
            if !q.contains(&s.quote) {
                q.push(s.quote.clone());
            }
        }
    }
    let out = flat
        .sources
        .iter()
        .filter_map(|s| {
            used.get(&s.id).map(|q| Source {
                quotes: q.clone(),
                ..s.clone()
            })
        })
        .collect();
    Ok((claims, out))
}

fn check_guards(
    flat: &Flattened,
    packaged: &[Claim],
    report: &mut BuildReport,
) -> Result<Vec<crate::model::Guard>> {
    let all: HashSet<&str> = flat.claims.iter().map(|c| c.id.as_str()).collect();
    let inside: HashSet<&str> = packaged.iter().map(|c| c.id.as_str()).collect();
    let mut errors = Vec::new();
    let mut out = Vec::new();
    for g in &flat.guards {
        let mut g = g.clone();
        for id in &g.claims {
            if !all.contains(id.as_str()) {
                errors.push(format!(
                    "guard {} cites claim {id}, which does not exist",
                    g.id
                ));
            } else if !inside.contains(id.as_str()) {
                report.warnings.push(format!("guard {} cites claim {id}, which is not packaged (status or visibility); the guard still applies", g.id));
            }
        }
        g.claims.retain(|id| inside.contains(id.as_str()));
        out.push(g);
    }
    if !errors.is_empty() {
        bail!("build checks failed:\n  {}", errors.join("\n  "));
    }
    Ok(out)
}

/// Default output path: `<id>.aipk` in the current directory.
pub fn default_output(id: &str) -> PathBuf {
    PathBuf::from(format!("{id}.aipk"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::from_jsonl;
    use crate::twin::{create, NewTwin, CLAIMS, GUARDS, SOURCES};
    use crate::twin::{TwinSource, CONSENT_DIR};

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    const QUOTE: &str = "днём кафку не трогаем, биллинг ляжет минут на 20";

    fn claim(tail: char, status: &str, visibility: &str, quote: &str) -> String {
        format!(
            "{{\"id\":\"clm_01JF3K9Q2VZ8N4T6W0XHB5RM7{tail}\",\"type\":\"pitfall\",\"text\":\"Рестарт kafka днём кладёт биллинг\",\"why\":\"ребаланс\",\"topics\":[\"kafka\"],\"sources\":[{{\"src\":\"src_tg_1\",\"quote\":\"{quote}\"}}],\"status\":\"{status}\",\"visibility\":\"{visibility}\"}}\n"
        )
    }

    fn setup(kind: TwinKind) -> (Tmp, PathBuf) {
        let t = Tmp(std::env::temp_dir().join(format!(
            "aipk-build-{}-{}",
            std::process::id(),
            ulid::Ulid::new()
        )));
        let root = t.0.join("acme");
        create(
            &root,
            &NewTwin {
                id: "acme".into(),
                kind,
                display_name: None,
                extends: vec![],
            },
        )
        .unwrap();
        std::fs::write(
            root.join(SOURCES),
            format!("{{\"id\":\"src_tg_1\",\"kind\":\"telegram\",\"visibility\":\"public\",\"quotes\":[\"Иван: {QUOTE}. Рестартим ночью.\", \"лишняя цитата\"]}}\n"),
        )
        .unwrap();
        std::fs::write(root.join(CLAIMS), claim('A', "canonical", "team", QUOTE)).unwrap();
        (t, root)
    }

    fn opts() -> BuildOptions {
        BuildOptions {
            created_at: 1_765_000_000,
            write_lock: false,
            ..Default::default()
        }
    }

    #[test]
    fn builds_a_readable_package() {
        let (_t, root) = setup(TwinKind::Company);
        std::fs::write(root.join(GUARDS), "- id: g_kafka\n  when: { tool: shell, command: 'kafka' }\n  decision: deny\n  message: m\n  claims: [clm_01JF3K9Q2VZ8N4T6W0XHB5RM7A]\n").unwrap();
        let r = build(&root, &opts()).unwrap();
        assert_eq!(r.claims_by_type["pitfall"], 1);
        assert_eq!(r.guards, 1);
        let p = package::read_bytes(&r.bytes).unwrap();
        let meta: PackageMeta = toml::from_str(&p.text(package::META).unwrap().unwrap()).unwrap();
        assert_eq!(meta.twin.id, "acme");
        assert!(!meta.build.demo);
        let claims: Vec<Claim> =
            from_jsonl(&p.text(package::CLMS).unwrap().unwrap(), "CLMS").unwrap();
        assert_eq!(claims[0].layer, Some(Layer::Company));
        let srcs: Vec<Source> =
            from_jsonl(&p.text(package::SRCS).unwrap().unwrap(), "SRCS").unwrap();
        assert_eq!(
            srcs[0].quotes,
            vec![QUOTE],
            "unused quotes must not leak into the package"
        );
        let idx = Index::from_bytes(&p.content(package::INDX).unwrap().unwrap()).unwrap();
        assert_eq!(
            idx.search("кафка днём", 1, &Analyzer::default())[0].id,
            claims[0].id
        );
        // reproducible
        assert!(
            build(&root, &opts()).unwrap().bytes == r.bytes,
            "build is not reproducible"
        );
    }

    #[test]
    fn quote_must_be_verbatim() {
        let (_t, root) = setup(TwinKind::Company);
        std::fs::write(
            root.join(CLAIMS),
            claim('A', "canonical", "team", "днём кафку трогать нельзя"),
        )
        .unwrap();
        let err = build(&root, &opts()).unwrap_err().to_string();
        assert!(err.contains("not a verbatim part of src_tg_1"), "{err}");
    }

    #[test]
    fn staging_threads_take_precedence() {
        let (_t, root) = setup(TwinKind::Company);
        std::fs::write(
            root.join(CLAIMS),
            claim('A', "canonical", "team", "только в треде"),
        )
        .unwrap();
        assert!(build(&root, &opts()).is_err());
        std::fs::write(
            root.join(STAGING_DIR).join(THREADS),
            "{\"id\":\"src_tg_1\",\"text\":\"это есть только в треде\"}\n",
        )
        .unwrap();
        build(&root, &opts()).unwrap();
    }

    #[test]
    fn unknown_source_and_guard_claim_fail() {
        let (_t, root) = setup(TwinKind::Company);
        std::fs::write(
            root.join(CLAIMS),
            claim('A', "canonical", "team", QUOTE).replace("src_tg_1", "src_nope"),
        )
        .unwrap();
        assert!(build(&root, &opts())
            .unwrap_err()
            .to_string()
            .contains("`src_nope` is not in sources.jsonl"));
        let (_t2, root) = setup(TwinKind::Company);
        std::fs::write(root.join(GUARDS), "- id: g\n  when: { tool: shell, command: 'x' }\n  decision: deny\n  message: m\n  claims: [clm_01JF3K9Q2VZ8N4T6W0XHB5RM7Z]\n").unwrap();
        assert!(build(&root, &opts())
            .unwrap_err()
            .to_string()
            .contains("does not exist"));
    }

    #[test]
    fn status_and_visibility_filter() {
        let (_t, root) = setup(TwinKind::Company);
        let lines = [
            claim('A', "canonical", "team", QUOTE),
            claim('B', "draft", "public", QUOTE),
            claim('C', "extracted", "team", QUOTE),
            claim('D', "deprecated", "team", QUOTE),
            claim('E', "canonical", "restricted", QUOTE),
            claim('F', "canonical", "secret", QUOTE),
        ];
        std::fs::write(root.join(CLAIMS), lines.concat()).unwrap();
        let r = build(&root, &opts()).unwrap();
        assert_eq!(
            (
                r.claims_by_type["pitfall"],
                r.excluded_status,
                r.excluded_visibility
            ),
            (2, 2, 2)
        );
        let r = build(
            &root,
            &BuildOptions {
                visibility: Visibility::Restricted,
                ..opts()
            },
        )
        .unwrap();
        assert_eq!(r.claims_by_type["pitfall"], 3, "secret never goes in");
        let r = build(
            &root,
            &BuildOptions {
                visibility: Visibility::Public,
                ..opts()
            },
        )
        .unwrap();
        assert_eq!(r.claims_by_type["pitfall"], 1);
        assert!(build(
            &root,
            &BuildOptions {
                visibility: Visibility::Secret,
                ..opts()
            }
        )
        .is_err());
    }

    #[test]
    fn public_claim_cannot_cite_team_source() {
        let (_t, root) = setup(TwinKind::Company);
        let src = std::fs::read_to_string(root.join(SOURCES))
            .unwrap()
            .replace("\"visibility\":\"public\",", "");
        std::fs::write(root.join(SOURCES), src).unwrap();
        std::fs::write(root.join(CLAIMS), claim('B', "canonical", "public", QUOTE)).unwrap();
        build(&root, &opts()).unwrap(); // a team package may carry the team source
        let public = BuildOptions {
            visibility: Visibility::Public,
            ..opts()
        };
        let err = build(&root, &public).map(|_| ()).unwrap_err().to_string();
        assert!(err.contains("cites source src_tg_1 which is team"), "{err}");
    }

    #[test]
    fn person_needs_consent_or_demo_flag() {
        let (_t, root) = setup(TwinKind::Person);
        assert!(build(&root, &opts())
            .unwrap_err()
            .to_string()
            .contains("needs the senior's valid consent"));
        let r = build(
            &root,
            &BuildOptions {
                no_consent: true,
                ..opts()
            },
        )
        .unwrap();
        let meta: PackageMeta = toml::from_str(
            &package::read_bytes(&r.bytes)
                .unwrap()
                .text(package::META)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(meta.build.demo);
        // a fake consent file is not consent
        std::fs::create_dir_all(root.join(CONSENT_DIR)).unwrap();
        std::fs::write(root.join(CONSENT_DIR).join("consent.json"), "{}").unwrap();
        assert!(build(&root, &opts()).is_err());
        let id = TwinSource::load(&root).unwrap().manifest.twin.id;
        let key = crate::trust::SigningKey::from_bytes(&[9u8; 32]);
        crate::consent::sign(&root, &id, "Тест Тестов", 90, &key).unwrap();
        let r = build(
            &root,
            &BuildOptions {
                created_at: chrono::Utc::now().timestamp() as u64,
                ..opts()
            },
        )
        .unwrap();
        let p = package::read_bytes(&r.bytes).unwrap();
        assert!(p
            .text(package::CNST)
            .unwrap()
            .unwrap()
            .contains("Тест Тестов"));
        assert!(crate::consent::person_layer_active(&p, chrono::Utc::now())
            .unwrap()
            .is_ok());
        assert!(crate::consent::person_layer_active(
            &p,
            chrono::Utc::now() + chrono::Duration::days(100)
        )
        .unwrap()
        .is_err());
    }

    /// Done-when of E1-05: the fixture twin builds (as a demo, it has no consent).
    #[test]
    fn fixture_twin_builds() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan");
        let r = build(
            &root,
            &BuildOptions {
                no_consent: true,
                ..opts()
            },
        )
        .unwrap();
        // Ivan's own plus the sre-senior template's (E9-02)
        assert_eq!(r.claims_by_type.values().sum::<usize>(), 30 + 66);
        assert_eq!(r.guards, 11 + 31);
        assert!(
            r.warnings.iter().all(|w| !w.contains("not packaged")),
            "{:?}",
            r.warnings
        );
    }

    #[test]
    fn writes_lock_and_reports_changes() {
        let (_t, root) = setup(TwinKind::Company);
        std::fs::write(
            root.join("aipk.toml"),
            std::fs::read_to_string(root.join("aipk.toml"))
                .unwrap()
                .replace("# extends ", "extends = [\"template:sre-senior@^1\"]\n# "),
        )
        .unwrap();
        let o = BuildOptions {
            write_lock: true,
            ..opts()
        };
        let r = build(&root, &o).unwrap();
        assert!(r.lock_changes.is_empty());
        let lock = std::fs::read_to_string(root.join(LOCK_FILE)).unwrap();
        assert!(
            lock.contains("template:grade-senior") && lock.contains("template:sre-senior"),
            "{lock}"
        );
        assert!(build(&root, &o).unwrap().lock_changes.is_empty());
    }
}
