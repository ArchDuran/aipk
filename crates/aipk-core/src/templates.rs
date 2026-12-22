//! Built-in base employees (docs/v2/ARCHITECTURE.md §10, VISION §3.6).
//!
//! The repository's `templates/` directory is embedded into the binary: every subdirectory is a
//! twin source with `kind = "base"`. Grades (`grade-*`) set manner and action limits;
//! competencies (e.g. `sre-senior`) extend a grade and add knowledge. Packaging the templates as
//! signed `.aipk` at build time comes with E9-07.

use crate::model::{Grade, ModelErrors};
use crate::twin::{TwinSource, MANIFEST};
use include_dir::{include_dir, Dir};
use std::path::PathBuf;

static TEMPLATES: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../templates");

/// A built-in template.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateInfo {
    pub id: String,
    pub version: String,
    pub display_name: String,
    pub grade: Option<Grade>,
    pub competencies: Vec<String>,
    pub extends: Vec<String>,
}

/// Templates shipped with this binary, sorted by id. A template whose manifest does not parse
/// is skipped here; [`load`] reports its errors (and a test keeps every template valid).
pub fn builtin() -> Vec<TemplateInfo> {
    let mut out: Vec<TemplateInfo> = TEMPLATES
        .dirs()
        .filter_map(|d| {
            let text = d.get_file(d.path().join(MANIFEST))?.contents_utf8()?;
            let m: crate::model::Manifest = toml::from_str(text).ok()?;
            Some(TemplateInfo {
                id: m.twin.id,
                version: m.twin.version,
                display_name: m.twin.display_name,
                grade: m.twin.grade,
                competencies: m.twin.competencies,
                extends: m.twin.extends,
            })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn find(id: &str) -> Option<TemplateInfo> {
    builtin().into_iter().find(|t| t.id == id)
}

/// A file of a built-in template, e.g. `file("sre-senior", "topics.yaml")`.
pub fn file(id: &str, name: &str) -> Option<&'static str> {
    TEMPLATES
        .get_file(PathBuf::from(id).join(name))?
        .contents_utf8()
}

/// Loads a built-in template as a twin source. Its `root` is the pseudo-path `template:<id>`.
pub fn load(id: &str) -> Result<TwinSource, ModelErrors> {
    let root = PathBuf::from(format!("template:{id}"));
    TwinSource::load_with(&root, &format!("built-in template `{id}`"), false, |name| {
        Ok(file(id, name).map(str::to_string))
    })
}

/// Writes a built-in template's files into `dest` (for `aipk eval template:<id>`, `connect`).
pub fn extract(id: &str, dest: &std::path::Path) -> anyhow::Result<()> {
    fn walk(d: &Dir, strip: &std::path::Path, dest: &std::path::Path) -> anyhow::Result<()> {
        for f in d.files() {
            let rel = f.path().strip_prefix(strip).unwrap_or(f.path());
            let out = dest.join(rel);
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(out, f.contents())?;
        }
        for sub in d.dirs() {
            walk(sub, strip, dest)?;
        }
        Ok(())
    }
    let d = TEMPLATES
        .get_dir(id)
        .ok_or_else(|| anyhow::anyhow!("no built-in template `{id}` (aipk templates list)"))?;
    std::fs::create_dir_all(dest)?;
    walk(d, std::path::Path::new(id), dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Extends, TwinKind};

    #[test]
    fn every_builtin_template_is_a_valid_base_twin() {
        let all = builtin();
        assert!(all.len() >= 5, "{all:?}");
        assert_eq!(
            all.len(),
            TEMPLATES.dirs().count(),
            "a template manifest does not parse"
        );
        for t in &all {
            let src = load(&t.id).unwrap_or_else(|e| panic!("template {}: {e}", t.id));
            assert_eq!(src.manifest.twin.kind, TwinKind::Base, "{}", t.id);
            for e in &t.extends {
                match Extends::parse(e).unwrap() {
                    Extends::Template { id, req } => {
                        let parent =
                            find(&id).unwrap_or_else(|| panic!("{} extends unknown {id}", t.id));
                        assert!(
                            req.matches(&semver::Version::parse(&parent.version).unwrap()),
                            "{} → {e}",
                            t.id
                        );
                    }
                    Extends::Path(_) => panic!("{}: templates may only extend templates", t.id),
                }
            }
        }
    }

    #[test]
    fn grades_set_manner_and_limits() {
        // (grade, default level, max level) from VISION §3.6
        for (id, default, max) in [
            ("grade-junior", 1, 1),
            ("grade-middle", 2, 2),
            ("grade-senior", 2, 3),
            ("grade-lead", 1, 1),
        ] {
            let src = load(id).unwrap();
            assert_eq!(src.policy.actions.default_level, default, "{id}");
            let ceiling = src
                .policy
                .actions
                .rules
                .iter()
                .filter(|r| r.env.is_none() && r.groups.is_empty())
                .map(|r| r.max_level)
                .min();
            assert_eq!(ceiling, Some(max), "{id}");
            assert!(
                !src.persona.disclosure.is_empty(),
                "{id} needs a disclosure"
            );
            assert!(!src.persona_md.trim().is_empty(), "{id} needs persona.md");
        }
    }

    /// Competency templates (E9-02…06); each is checked against the publication thresholds of §10.
    pub(crate) const COMPETENCIES: &[&str] = &[
        "sre-senior",
        "kubernetes",
        "postgres-dba",
        "linux-network",
        "security-baseline",
    ];

    fn competencies() -> impl Iterator<Item = &'static str> {
        COMPETENCIES.iter().copied().filter(|id| find(id).is_some())
    }

    #[test]
    fn competencies_extend_the_senior_grade_and_have_topics() {
        assert!(competencies().count() >= 1);
        for id in competencies() {
            let t = find(id).unwrap();
            assert_eq!(t.extends, vec!["template:grade-senior@^1"], "{id}");
            let a = crate::retrieval::Analyzer::default();
            let topics = file(id, "topics.yaml").unwrap();
            crate::retrieval::Synonyms::from_yaml(topics, &a).unwrap();
            assert_eq!(load(id).unwrap().topics.as_deref(), Some(topics), "{id}");
        }
    }

    /// E9-02 (M0 mini version): every claim quotes a source with a URL and a license; the
    /// build checks that each quote is verbatim.
    #[test]
    fn competencies_knowledge_is_sourced() {
        for id in competencies() {
            knowledge_is_sourced(id);
        }
    }

    fn knowledge_is_sourced(id: &str) {
        let src = load(id).unwrap();
        // §10 publication thresholds
        assert!(src.claims.len() >= 60, "{id}: {} claims", src.claims.len());
        assert!(
            src.guards.0.len() >= 25,
            "{id}: {} guards",
            src.guards.0.len()
        );
        let ids: std::collections::HashSet<_> = src.claims.iter().map(|c| &c.id).collect();
        assert_eq!(ids.len(), src.claims.len(), "{id}: duplicate claim ids");
        for g in &src.guards.0 {
            for c in &g.claims {
                assert!(ids.contains(c), "{id}: guard {} cites unknown {c}", g.id);
            }
        }
        for s in &src.sources {
            assert!(
                s.url.is_some() && s.license.is_some(),
                "{}: url and license",
                s.id
            );
        }
        for c in &src.claims {
            assert!(!c.sources.is_empty(), "{} has no source", c.id);
            for r in &c.sources {
                assert!(
                    src.sources.iter().any(|s| s.id == r.src),
                    "{}: unknown {}",
                    c.id,
                    r.src
                );
            }
        }
    }

    /// §11 for the template: recall@5 ≥ 0.8 on `evals/qa.yaml` and the coverage verdicts match.
    #[test]
    fn competencies_answer_their_questions() {
        for id in competencies() {
            answers_its_questions(id);
        }
    }

    fn answers_its_questions(id: &str) {
        #[derive(serde::Deserialize)]
        struct Qa {
            question: String,
            expect_claims: Vec<String>,
            expect_coverage: crate::runtime::Coverage,
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../templates")
            .join(id);
        let opts = crate::build::BuildOptions {
            write_lock: false,
            created_at: 0,
            ..Default::default()
        };
        let r = crate::build::build(&root, &opts).unwrap();
        let t = crate::runtime::Twin::from_package(&crate::package::read_bytes(&r.bytes).unwrap())
            .unwrap();
        let cases: Vec<Qa> = serde_yaml_ng::from_str(file(id, "evals/qa.yaml").unwrap()).unwrap();
        assert!(cases.len() >= 40, "{id}: {} QA cases", cases.len());
        let (mut want, mut found, mut wrong) = (0, 0, Vec::new());
        for c in &cases {
            let hits = t.search(&c.question, &Default::default(), 5);
            for id in &c.expect_claims {
                want += 1;
                if hits.iter().any(|h| &h.claim.id == id) {
                    found += 1;
                } else {
                    wrong.push(format!("{}: {id} not in top 5", c.question));
                }
            }
            let cov = t.coverage(&c.question, &hits);
            if cov != c.expect_coverage {
                wrong.push(format!("{}: coverage {cov:?}", c.question));
            }
        }
        let recall = found as f32 / want.max(1) as f32;
        // coverage is a heuristic: at most 10% of verdicts may differ from the hand labels
        let off = wrong.iter().filter(|w| w.contains("coverage")).count();
        assert!(
            recall >= 0.95 && off * 10 <= cases.len(),
            "{id}: recall@5 {recall}, {off} coverage misses: {wrong:#?}"
        );
    }

    #[test]
    fn unknown_template() {
        assert!(find("nope").is_none());
        assert!(load("nope")
            .unwrap_err()
            .to_string()
            .contains("built-in template `nope`"));
    }
}
