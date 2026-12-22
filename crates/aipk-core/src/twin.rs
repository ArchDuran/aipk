//! A twin source directory (docs/v2/ARCHITECTURE.md §5, E1-02): loading with every error
//! collected, and creating a fresh skeleton for `aipk new`.

use crate::model::{
    from_jsonl, from_toml, from_yaml, Claim, Guards, Manifest, ModelError, ModelErrors, Persona,
    Policy, Source, TwinKind,
};
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "aipk.toml";
pub const PERSONA_MD: &str = "persona.md";
pub const PERSONA_YAML: &str = "persona.yaml";
pub const CLAIMS: &str = "claims.jsonl";
pub const GUARDS: &str = "guards.yaml";
pub const POLICY: &str = "policy.yaml";
pub const SOURCES: &str = "sources.jsonl";
pub const TOPICS: &str = "topics.yaml";
pub const EVALS_DIR: &str = "evals";
pub const CONSENT_DIR: &str = "consent";
pub const STAGING_DIR: &str = "staging";

/// Everything in a twin source directory except `staging/`, which never leaves the senior's machine.
#[derive(Debug, Clone, PartialEq)]
pub struct TwinSource {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub persona_md: String,
    pub persona: Persona,
    pub claims: Vec<Claim>,
    pub guards: Guards,
    pub policy: Policy,
    pub sources: Vec<Source>,
    /// `topics.yaml` as text (synonym groups for retrieval), if present.
    pub topics: Option<String>,
}

impl TwinSource {
    /// Loads and validates every file. Only `aipk.toml` is required; missing optional files are
    /// empty. Returns all problems at once, each prefixed with its file.
    pub fn load(root: &Path) -> Result<Self, ModelErrors> {
        let reader = |name: &str| -> std::io::Result<Option<String>> {
            match std::fs::read_to_string(root.join(name)) {
                Ok(t) => Ok(Some(t)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        };
        let staging = root.join(STAGING_DIR).exists();
        Self::load_with(root, &root.display().to_string(), staging, reader)
    }

    /// Loads from any file provider (disk, embedded templates). `read(name)` returns
    /// `Ok(None)` for a missing file; `label` names the source in errors.
    pub fn load_with(
        root: &Path,
        label: &str,
        has_staging: bool,
        reader: impl Fn(&str) -> std::io::Result<Option<String>>,
    ) -> Result<Self, ModelErrors> {
        let mut errors = Vec::new();
        let read = |name: &str, errors: &mut Vec<ModelError>| -> Option<String> {
            match reader(name) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(err(name, format!("cannot read: {e}")));
                    None
                }
            }
        };
        let manifest_text = read(MANIFEST, &mut errors);
        if manifest_text.is_none() && errors.is_empty() {
            errors.push(err(
                MANIFEST,
                format!("not found in {label} — is this a twin source? (`aipk new` creates one)"),
            ));
        }
        let manifest =
            manifest_text.and_then(|t| collect(from_toml::<Manifest>(&t, MANIFEST), &mut errors));
        let persona = match read(PERSONA_YAML, &mut errors) {
            Some(t) if !t.trim().is_empty() && !only_comments(&t) => {
                collect(from_yaml::<Persona>(&t, PERSONA_YAML), &mut errors)
            }
            _ => Some(Persona::default()),
        };
        let guards = match read(GUARDS, &mut errors) {
            Some(t) if !only_comments(&t) => collect(from_yaml::<Guards>(&t, GUARDS), &mut errors),
            _ => Some(Guards::default()),
        };
        let policy = match read(POLICY, &mut errors) {
            Some(t) if !only_comments(&t) => collect(from_yaml::<Policy>(&t, POLICY), &mut errors),
            _ => Some(Policy::default()),
        };
        let claims = collect(
            from_jsonl::<Claim>(&read(CLAIMS, &mut errors).unwrap_or_default(), CLAIMS),
            &mut errors,
        );
        let sources = collect(
            from_jsonl::<Source>(&read(SOURCES, &mut errors).unwrap_or_default(), SOURCES),
            &mut errors,
        );
        let persona_md = read(PERSONA_MD, &mut errors).unwrap_or_default();
        let topics = read(TOPICS, &mut errors);

        if let Some(claims) = &claims {
            let mut seen = std::collections::HashSet::new();
            for c in claims {
                if !seen.insert(c.id.as_str()) {
                    errors.push(err(CLAIMS, format!("duplicate claim id `{}`", c.id)));
                }
            }
        }
        if let Some(sources) = &sources {
            let mut seen = std::collections::HashSet::new();
            for s in sources {
                if !seen.insert(s.id.as_str()) {
                    errors.push(err(SOURCES, format!("duplicate source id `{}`", s.id)));
                }
            }
        }
        if let Some(m) = &manifest {
            if m.twin.kind == TwinKind::Person
                && has_staging
                && !staging_ignored(&read(".gitignore", &mut errors).unwrap_or_default())
            {
                errors.push(err(
                    ".gitignore",
                    "staging/ holds raw exports and must be listed in .gitignore",
                ));
            }
        }
        match (manifest, persona, guards, policy, claims, sources) {
            (
                Some(manifest),
                Some(persona),
                Some(guards),
                Some(policy),
                Some(claims),
                Some(sources),
            ) if errors.is_empty() => Ok(TwinSource {
                root: root.to_path_buf(),
                manifest,
                persona_md,
                persona,
                claims,
                guards,
                policy,
                sources,
                topics,
            }),
            _ => Err(ModelErrors(errors)),
        }
    }
}

fn err(file: &str, message: impl Into<String>) -> ModelError {
    ModelError {
        file: file.to_string(),
        line: None,
        field: String::new(),
        message: message.into(),
    }
}

fn collect<T>(r: Result<T, ModelErrors>, errors: &mut Vec<ModelError>) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(ModelErrors(es)) => {
            errors.extend(es);
            None
        }
    }
}

fn only_comments(text: &str) -> bool {
    text.lines()
        .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
}

fn staging_ignored(gitignore: &str) -> bool {
    gitignore
        .lines()
        .any(|l| matches!(l.trim(), "staging/" | "staging" | "/staging/" | "/staging"))
}

/// Options for [`create`].
#[derive(Debug, Clone)]
pub struct NewTwin {
    pub id: String,
    pub kind: TwinKind,
    pub display_name: Option<String>,
    /// Already-resolved `extends` entries, e.g. `template:sre-senior@^1.0`.
    pub extends: Vec<String>,
}

/// Creates a twin source skeleton in `dir`, which must not exist or be empty.
/// The result loads with [`TwinSource::load`] without errors.
pub fn create(dir: &Path, opts: &NewTwin) -> anyhow::Result<()> {
    if dir.exists() && std::fs::read_dir(dir)?.next().is_some() {
        anyhow::bail!("{} already exists and is not empty", dir.display());
    }
    let id = &opts.id;
    let kind = match opts.kind {
        TwinKind::Base => "base",
        TwinKind::Company => "company",
        TwinKind::Person => "person",
    };
    let display = opts
        .display_name
        .clone()
        .unwrap_or_else(|| match opts.kind {
            TwinKind::Person => format!("{id} (twin)"),
            _ => id.clone(),
        });
    let extends = if opts.extends.is_empty() {
        "# extends     = [\"template:sre-senior@^1\"]   # from general to specific: template:<id>@<version> or path:<directory>".to_string()
    } else {
        format!(
            "extends       = [{}]",
            opts.extends
                .iter()
                .map(|e| format!("{e:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let owner = if opts.kind == TwinKind::Person {
        format!("\n[owner]                        # whose twin this is; the contact is not published outside the company package\nname          = {id:?}\n# contact     = \"name@company.example\"\n")
    } else {
        String::new()
    };
    let manifest = format!(
        r#"# Twin manifest (docs/v2/ARCHITECTURE.md §5.1)
[twin]
id            = {id:?}
display_name  = {display:?}
kind          = "{kind}"                 # base | company | person
version       = "0.1.0"
# grade       = "senior"                 # junior | middle | senior | lead
# competencies = ["sre", "kubernetes"]
languages     = ["en"]                   # the first one is the language of the twin's messages: en or ru
{extends}
{owner}
[lifecycle]
expires_after_days = 90                 # the person layer switches off unless consent is signed again
status        = "draft"                 # draft | pilot | active | paused | revoked

[answers]
min_confidence = 0.55
on_uncovered   = "escalate"             # escalate | partial | refuse
"#
    );
    let files: Vec<(&str, String)> = vec![
        (MANIFEST, manifest),
        (
            PERSONA_MD,
            format!("# {display}\n\n<!-- How this person thinks and talks: a couple of paragraphs in your own words.\n     The twin's skill is built from this text and persona.yaml. -->\n"),
        ),
        (
            PERSONA_YAML,
            "# Persona (§5.3). Filled in by `aipk extract` and edited by hand.\n# style:\n#   formality: low          # low | medium | high\n#   signature_phrases: [\"backup first, hero second\"]\n# teaching:\n#   mode: socratic          # direct | socratic | mixed\n# disclosure: \"I am a digital twin, not a person.\"\n".into(),
        ),
        (CLAIMS, "// Knowledge: one JSON object per line (§5.2). Lines starting with // are comments.\n".into()),
        (
            GUARDS,
            "# Guard rules (§5.4): a list; an empty file means no rules.\n# - id: g_example\n#   when: { tool: shell, command: 'kubectl .* delete namespace', env: [prod] }\n#   decision: deny        # allow | warn | ask | deny\n#   message: \"Why not, and what to do instead\"\n".into(),
        ),
        (
            POLICY,
            "# Policy (§5.5): who sees what, what the agent may do and where. An empty file means safe defaults.\n# envs:\n#   prod:  { kube_context: [\"prod-*\"] }\n# actions:\n#   default_level: 1      # 0 answer, 1 suggest, 2 read-only, 3 with approval, 4 forbidden\n#   rules:\n#     - { env: prod, max_level: 2 }\n".into(),
        ),
        (SOURCES, "// Source registry: metadata and quotes the claims refer to. Raw data stays in staging/ only.\n".into()),
        (".gitignore", "# Raw exports and candidates never go into git (D-014)\nstaging/\n*.aipk\n".into()),
        ("evals/qa.yaml", "# Questions and expected answers for `aipk eval` (§11)\n".into()),
        ("evals/guards.yaml", "# Commands and expected guard decisions for `aipk eval` (§11)\n".into()),
        ("evals/incidents.yaml", "# Incident reviews: what the twin should have said (§11)\n".into()),
    ];
    std::fs::create_dir_all(dir.join(EVALS_DIR))?;
    std::fs::create_dir_all(dir.join(STAGING_DIR))?;
    if opts.kind == TwinKind::Person {
        std::fs::create_dir_all(dir.join(CONSENT_DIR))?;
    }
    for (name, content) in files {
        std::fs::write(dir.join(name), content)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aipk-twin-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn new_skeleton_loads_cleanly() {
        for kind in [TwinKind::Person, TwinKind::Company, TwinKind::Base] {
            let d = tmp(&format!("{kind:?}"));
            let opts = NewTwin {
                id: "ivan".into(),
                kind,
                display_name: None,
                extends: if kind == TwinKind::Base {
                    vec![]
                } else {
                    vec!["template:sre-senior@^1".into()]
                },
            };
            create(&d, &opts).unwrap();
            let t = TwinSource::load(&d).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
            assert_eq!(t.manifest.twin.kind, kind);
            assert!(t.claims.is_empty() && t.guards.0.is_empty());
            assert_eq!(t.manifest.owner.is_some(), kind == TwinKind::Person);
            assert_eq!(d.join(CONSENT_DIR).exists(), kind == TwinKind::Person);
            assert!(std::fs::read_to_string(d.join(".gitignore"))
                .unwrap()
                .contains("staging/"));
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn refuses_non_empty_dir() {
        let d = tmp("nonempty");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("x"), "").unwrap();
        let opts = NewTwin {
            id: "x".into(),
            kind: TwinKind::Company,
            display_name: None,
            extends: vec![],
        };
        assert!(create(&d, &opts)
            .unwrap_err()
            .to_string()
            .contains("not empty"));
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn load_collects_errors_from_every_file() {
        let d = tmp("errors");
        create(
            &d,
            &NewTwin {
                id: "ivan".into(),
                kind: TwinKind::Person,
                display_name: None,
                extends: vec![],
            },
        )
        .unwrap();
        std::fs::write(
            d.join(CLAIMS),
            "{\"id\":\"bad\",\"type\":\"fact\",\"text\":\"x\",\"status\":\"draft\"}\n",
        )
        .unwrap();
        std::fs::write(d.join(POLICY), "actions: { default_level: 9 }\n").unwrap();
        std::fs::write(
            d.join(GUARDS),
            "- { id: g, when: { tool: shell }, decision: nope, message: m }\n",
        )
        .unwrap();
        std::fs::write(d.join(".gitignore"), "*.aipk\n").unwrap();
        let err = TwinSource::load(&d).unwrap_err().to_string();
        for want in [
            "claims.jsonl:1: id:",
            "policy.yaml: actions.default_level",
            "guards.yaml:1: ",
            "staging/ holds raw exports",
        ] {
            assert!(err.contains(want), "missing {want}:\n{err}");
        }
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn missing_manifest_is_explained() {
        let d = tmp("empty");
        std::fs::create_dir_all(&d).unwrap();
        let err = TwinSource::load(&d).unwrap_err().to_string();
        assert!(
            err.contains("aipk.toml: not found") && err.contains("aipk new"),
            "{err}"
        );
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn duplicate_ids_are_errors() {
        let d = tmp("dups");
        create(
            &d,
            &NewTwin {
                id: "acme".into(),
                kind: TwinKind::Company,
                display_name: None,
                extends: vec![],
            },
        )
        .unwrap();
        let line = "{\"id\":\"clm_01JF3K9Q2VZ8N4T6W0XHB5RM7C\",\"type\":\"fact\",\"text\":\"x\",\"status\":\"draft\"}\n";
        std::fs::write(d.join(CLAIMS), line.repeat(2)).unwrap();
        let err = TwinSource::load(&d).unwrap_err().to_string();
        assert!(err.contains("duplicate claim id"), "{err}");
        std::fs::remove_dir_all(d).ok();
    }
}

// ── editing claims.jsonl in place (E1-09) ────────────────────────────────────

/// Reads `claims.jsonl`, lets `f` change the claim `id`, validates it and writes the line back.
/// Every other line (comments, blank lines, other claims) stays byte for byte.
pub fn update_claim(
    root: &Path,
    id: &str,
    f: impl FnOnce(&mut Claim) -> anyhow::Result<()>,
) -> anyhow::Result<Claim> {
    use crate::model::Validate;
    use anyhow::Context;
    let path = root.join(CLAIMS);
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let mut f = Some(f);
    let mut found = None;
    let mut out = String::with_capacity(text.len() + 256);
    for raw in text.split_inclusive('\n') {
        let line = raw.trim();
        let parsed = (!line.is_empty() && !line.starts_with("//"))
            .then(|| serde_json::from_str::<Claim>(line).ok())
            .flatten();
        match parsed {
            Some(mut c) if c.id == id => {
                (f.take().expect("one claim per id"))(&mut c)?;
                c.validate()
                    .map_err(|e| anyhow::anyhow!("claim {id} would be invalid:\n{e}"))?;
                out.push_str(&serde_json::to_string(&c)?);
                out.push('\n');
                found = Some(c);
            }
            _ => out.push_str(raw),
        }
    }
    let c = found.ok_or_else(|| anyhow::anyhow!("no claim `{id}` in {}", path.display()))?;
    write_atomic(&path, &out)?;
    Ok(c)
}

/// Appends a validated claim to `claims.jsonl`.
pub fn append_claim(root: &Path, c: &Claim) -> anyhow::Result<()> {
    use crate::model::Validate;
    c.validate()
        .map_err(|e| anyhow::anyhow!("the claim is invalid:\n{e}"))?;
    let path = root.join(CLAIMS);
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    let exists = text.lines().any(|l| {
        serde_json::from_str::<Claim>(l.trim())
            .map(|x| x.id == c.id)
            .unwrap_or(false)
    });
    if exists {
        anyhow::bail!("claim `{}` already exists", c.id);
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&serde_json::to_string(c)?);
    text.push('\n');
    write_atomic(&path, &text)
}

fn write_atomic(path: &Path, text: &str) -> anyhow::Result<()> {
    let tmp = path.with_extension("jsonl.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod edit_tests {
    use super::*;
    use crate::model::Status;

    #[test]
    fn update_keeps_other_lines_and_append_validates() {
        let dir = std::env::temp_dir().join(format!("aipk-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan/claims.jsonl");
        let orig = std::fs::read_to_string(&src).unwrap();
        let text = format!("// header comment\n{orig}");
        std::fs::write(dir.join(CLAIMS), &text).unwrap();
        let first: Claim =
            serde_json::from_str(orig.lines().find(|l| l.starts_with('{')).unwrap()).unwrap();
        let c = update_claim(&dir, &first.id, |c| {
            c.status = Status::Deprecated;
            Ok(())
        })
        .unwrap();
        assert_eq!(c.status, Status::Deprecated);
        let after = std::fs::read_to_string(dir.join(CLAIMS)).unwrap();
        assert_eq!(after.lines().count(), text.lines().count());
        assert!(after.starts_with("// header comment\n"));
        let changed: Vec<_> = text
            .lines()
            .zip(after.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(changed.len(), 1);

        // invalid change is refused and nothing is written
        let e = update_claim(&dir, &first.id, |c| {
            c.text = " ".into();
            Ok(())
        });
        assert!(e.is_err());
        assert_eq!(std::fs::read_to_string(dir.join(CLAIMS)).unwrap(), after);
        let mut dup = first.clone();
        assert!(append_claim(&dir, &dup).is_err(), "duplicate id");
        dup.id = Claim::new_id();
        append_claim(&dir, &dup).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Removes claim `id` from `claims.jsonl` (undo in review). Other lines stay byte for byte.
/// Returns whether it was there.
pub fn remove_claim(root: &Path, id: &str) -> anyhow::Result<bool> {
    let path = root.join(CLAIMS);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut out = String::with_capacity(text.len());
    let mut found = false;
    for raw in text.split_inclusive('\n') {
        let hit = serde_json::from_str::<Claim>(raw.trim()).is_ok_and(|c| c.id == id);
        if hit {
            found = true;
        } else {
            out.push_str(raw);
        }
    }
    if found {
        write_atomic(&path, &out)?;
    }
    Ok(found)
}

/// Records `quote` for source `src` in `sources.jsonl`, so the build can check a claim's quote
/// on a machine without `staging/`. Nothing happens when the source is missing or has it.
pub fn add_source_quote(root: &Path, src: &str, quote: &str) -> anyhow::Result<()> {
    let path = root.join(SOURCES);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let mut out = String::with_capacity(text.len() + quote.len() + 8);
    let mut changed = false;
    for raw in text.split_inclusive('\n') {
        match serde_json::from_str::<crate::model::Source>(raw.trim()) {
            Ok(mut s) if s.id == src && !s.quotes.iter().any(|q| q.contains(quote)) => {
                s.quotes.push(quote.to_string());
                out.push_str(&serde_json::to_string(&s)?);
                out.push('\n');
                changed = true;
            }
            _ => out.push_str(raw),
        }
    }
    if changed {
        write_atomic(&path, &out)?;
    }
    Ok(())
}
