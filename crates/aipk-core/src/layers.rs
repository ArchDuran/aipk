//! Layers and inheritance (docs/v2/ARCHITECTURE.md §6, §6.1, E1-03).
//!
//! A twin source names its parents in `extends`, from general to specific. Resolution walks the
//! chain depth-first (parents of a parent come first), so the result is ordered
//! `base … → company … → person`. [`flatten`] then merges the layers by the table of §6.1:
//!
//! | What | Rule |
//! |---|---|
//! | facts, rules, pitfalls | union; same type and topic set in different layers is a conflict for review, the more specific layer wins |
//! | prohibitions, guards | union; a more specific layer cannot weaken a guard; only `company` may disable a base guard, with a reason |
//! | policy | numeric limits are the minimum (min_confidence: the maximum — the stricter value); lists of rules are united |
//! | persona | from the most specific layer that has one |
//!
//! Every claim and guard of the result carries its `layer`. [`Lock`] pins every layer's version
//! and content hash (`aipk.lock`).

#[cfg(test)]
use crate::model::Decision;
use crate::model::{
    Claim, ClaimType, DraftClaims, Extends, Guard, Layer, Manifest, ModelErrors, Persona, Policy,
    Source, TwinKind,
};
use crate::templates;
use crate::twin::TwinSource;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub const LOCK_FILE: &str = "aipk.lock";

/// One resolved layer.
#[derive(Debug, Clone)]
pub struct LoadedLayer {
    /// How it was referenced: `template:<id>`, `path:<dir>` (absolute) or `root`.
    pub reference: String,
    pub source: TwinSource,
    pub sha256: String,
}

impl LoadedLayer {
    pub fn layer(&self) -> Layer {
        layer_of(self.source.manifest.twin.kind)
    }
}

fn layer_of(kind: TwinKind) -> Layer {
    match kind {
        TwinKind::Base => Layer::Base,
        TwinKind::Company => Layer::Company,
        TwinKind::Person => Layer::Person,
    }
}

fn model_err(e: ModelErrors) -> anyhow::Error {
    anyhow!("{e}")
}

/// Resolves the `extends` chain of the twin source at `root`. The last element is the root itself.
pub fn resolve(root: &Path) -> Result<Vec<LoadedLayer>> {
    let src = TwinSource::load(root).map_err(model_err)?;
    resolve_source(src)
}

/// Same as [`resolve`] for an already-loaded source.
pub fn resolve_source(src: TwinSource) -> Result<Vec<LoadedLayer>> {
    let mut out = Vec::new();
    let mut stack = Vec::new();
    visit(src, "root".to_string(), &mut out, &mut stack)?;
    // the more specific layer may not come before a more general one
    for w in out.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if a.layer() > b.layer() {
            bail!(
                "layer order: {} ({:?}) cannot be extended by {} ({:?}); the order is base → company → person",
                a.source.manifest.twin.id,
                a.layer(),
                b.source.manifest.twin.id,
                b.layer()
            );
        }
    }
    Ok(out)
}

fn visit(
    src: TwinSource,
    reference: String,
    out: &mut Vec<LoadedLayer>,
    stack: &mut Vec<String>,
) -> Result<()> {
    let key = key_of(&reference, &src);
    if stack.contains(&key) {
        bail!("extends cycle: {} → {key}", stack.join(" → "));
    }
    if out.iter().any(|l| key_of(&l.reference, &l.source) == key) {
        return Ok(()); // diamond: already included by an earlier branch
    }
    stack.push(key);
    for e in src.manifest.twin.extends.clone() {
        let (parent, parent_ref) = match Extends::parse(&e).map_err(anyhow::Error::msg)? {
            Extends::Template { id, req } => {
                let info = templates::find(&id).ok_or_else(|| {
                    anyhow!(
                        "{}: unknown template `{id}` in extends",
                        src.manifest.twin.id
                    )
                })?;
                let v = semver::Version::parse(&info.version)?;
                if !req.matches(&v) {
                    bail!(
                        "{}: needs template:{id}@{req}, this aipk has {id}@{v}",
                        src.manifest.twin.id
                    );
                }
                (
                    templates::load(&id).map_err(model_err)?,
                    format!("template:{id}"),
                )
            }
            Extends::Path(p) => {
                let dir = if Path::new(&p).is_absolute() {
                    PathBuf::from(&p)
                } else {
                    src.root.join(&p)
                };
                let dir = dir
                    .canonicalize()
                    .with_context(|| format!("{}: extends path:{p}", src.manifest.twin.id))?;
                let parent = TwinSource::load(&dir)
                    .map_err(model_err)
                    .with_context(|| format!("path:{p}"))?;
                (parent, format!("path:{}", dir.display()))
            }
        };
        visit(parent, parent_ref, out, stack)?;
    }
    stack.pop();
    let sha256 = hash_source(&src);
    out.push(LoadedLayer {
        reference,
        source: src,
        sha256,
    });
    Ok(())
}

fn key_of(reference: &str, src: &TwinSource) -> String {
    if reference == "root" {
        format!("root:{}", src.manifest.twin.id)
    } else {
        reference.to_string()
    }
}

/// sha256 over a canonical serialization of everything that goes into a package.
pub fn hash_source(src: &TwinSource) -> String {
    let mut h = Sha256::new();
    let mut part = |name: &str, body: &str| {
        h.update(name.as_bytes());
        h.update([0]);
        h.update((body.len() as u64).to_le_bytes());
        h.update(body.as_bytes());
    };
    part(
        "manifest",
        &toml::to_string(&src.manifest).unwrap_or_default(),
    );
    part("persona.md", &src.persona_md);
    part(
        "persona",
        &serde_json::to_string(&src.persona).unwrap_or_default(),
    );
    part("claims", &crate::model::to_jsonl(&src.claims));
    part(
        "guards",
        &serde_json::to_string(&src.guards).unwrap_or_default(),
    );
    part(
        "policy",
        &serde_json::to_string(&src.policy).unwrap_or_default(),
    );
    part("sources", &crate::model::to_jsonl(&src.sources));
    part("topics", src.topics.as_deref().unwrap_or(""));
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// (claim type, sorted topics)
type TopicKey = (String, Vec<String>);

/// Same type and topic set in different layers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub kind: ClaimType,
    pub topics: Vec<String>,
    /// Claim ids from general to specific; the last one wins.
    pub claims: Vec<(Layer, String)>,
}

/// A base guard switched off by the company layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisabledGuard {
    pub id: String,
    pub reason: String,
    pub by: String,
}

/// The result of merging all layers.
#[derive(Debug, Clone)]
pub struct Flattened {
    /// Manifest of the root (most specific) layer.
    pub manifest: Manifest,
    pub layers: Vec<LayerInfo>,
    pub persona: Persona,
    pub persona_md: String,
    pub claims: Vec<Claim>,
    pub guards: Vec<Guard>,
    pub policy: Policy,
    pub sources: Vec<Source>,
    /// Synonym groups united over all layers (`topics.yaml`).
    pub topics: BTreeMap<String, Vec<String>>,
    pub conflicts: Vec<Conflict>,
    pub disabled_guards: Vec<DisabledGuard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerInfo {
    pub id: String,
    pub kind: Layer,
    pub version: String,
    pub source: String,
    pub sha256: String,
}

/// Merges resolved layers (general → specific) by §6.1.
pub fn flatten(layers: &[LoadedLayer]) -> Result<Flattened> {
    let root = layers.last().ok_or_else(|| anyhow!("no layers"))?;
    let mut errors: Vec<String> = Vec::new();

    // ── guards: union; specific may only tighten; only company may disable a base guard ──
    let mut guards: Vec<Guard> = Vec::new();
    let mut disabled: Vec<DisabledGuard> = Vec::new();
    for l in layers {
        let layer = l.layer();
        let id = &l.source.manifest.twin.id;
        for d in &l.source.policy.layers.disable_guards {
            if layer != Layer::Company {
                errors.push(format!(
                    "{id}: only the company layer may disable guards (`{}` is disabled from a {layer:?} layer)",
                    d.id
                ));
                continue;
            }
            match guards.iter().position(|g| g.id == d.id) {
                Some(i) if guards[i].layer == Some(Layer::Base) => {
                    guards.remove(i);
                    disabled.push(DisabledGuard {
                        id: d.id.clone(),
                        reason: d.reason.clone(),
                        by: id.clone(),
                    });
                }
                Some(_) => errors.push(format!(
                    "{id}: `{}` is not a base guard and cannot be disabled",
                    d.id
                )),
                None => errors.push(format!(
                    "{id}: disable_guards names `{}`, which no base layer defines",
                    d.id
                )),
            }
        }
        for g in &l.source.guards.0 {
            let mut g = g.clone();
            g.layer = Some(layer);
            match guards.iter().position(|x| x.id == g.id) {
                Some(i) => {
                    let prev = &guards[i];
                    if g.decision < prev.decision {
                        errors.push(format!(
                            "{id}: guard `{}` weakens {:?} from the {:?} layer to {:?}; a more specific layer can only tighten",
                            g.id,
                            prev.decision,
                            prev.layer.unwrap_or(Layer::Base),
                            g.decision
                        ));
                    } else if prev.when != g.when {
                        errors.push(format!(
                            "{id}: guard `{}` redefines `when` of the {:?} layer; give the stricter rule its own id",
                            g.id,
                            prev.layer.unwrap_or(Layer::Base)
                        ));
                    } else {
                        guards[i] = g;
                    }
                }
                None => guards.push(g),
            }
        }
    }

    // ── claims: union with layer tags; duplicate ids are errors; conflicts are reported ──
    let mut claims: Vec<Claim> = Vec::new();
    let mut origin: HashMap<String, String> = HashMap::new();
    for l in layers {
        for c in &l.source.claims {
            if let Some(first) = origin.get(&c.id) {
                errors.push(format!(
                    "claim `{}` is defined in both {first} and {}",
                    c.id, l.source.manifest.twin.id
                ));
                continue;
            }
            origin.insert(c.id.clone(), l.source.manifest.twin.id.clone());
            let mut c = c.clone();
            c.layer = Some(l.layer());
            claims.push(c);
        }
    }
    let mut groups: BTreeMap<TopicKey, Vec<(Layer, String)>> = BTreeMap::new();
    for c in &claims {
        if matches!(
            c.kind,
            ClaimType::Fact | ClaimType::Rule | ClaimType::Pitfall
        ) && !c.topics.is_empty()
        {
            let topics: BTreeSet<String> = c.topics.iter().cloned().collect();
            let kind = serde_json::to_string(&c.kind).unwrap_or_default();
            groups
                .entry((kind, topics.into_iter().collect()))
                .or_default()
                .push((c.layer.unwrap_or(Layer::Base), c.id.clone()));
        }
    }
    let conflicts: Vec<Conflict> = groups
        .into_iter()
        .filter(|(_, v)| v.iter().map(|(l, _)| *l).collect::<BTreeSet<_>>().len() > 1)
        .map(|((kind, topics), mut v)| {
            v.sort_by_key(|(l, _)| *l);
            Conflict {
                kind: serde_json::from_str(&kind).unwrap_or(ClaimType::Fact),
                topics,
                claims: v,
            }
        })
        .collect();

    // ── sources: union; the same id must mean the same source ──
    let mut sources: Vec<Source> = Vec::new();
    for l in layers {
        for s in &l.source.sources {
            match sources.iter().find(|x| x.id == s.id) {
                Some(x) if x == s => {}
                Some(_) => errors.push(format!("source `{}` differs between layers", s.id)),
                None => sources.push(s.clone()),
            }
        }
    }

    // ── policy ──
    let policy = merge_policies(layers, &mut errors);

    // ── persona: the most specific non-empty one ──
    let persona = layers
        .iter()
        .rev()
        .map(|l| &l.source.persona)
        .find(|p| **p != Persona::default())
        .cloned()
        .unwrap_or_default();
    let persona_md = layers
        .iter()
        .rev()
        .map(|l| &l.source.persona_md)
        .find(|m| {
            m.lines().any(|x| {
                !x.trim().is_empty()
                    && !x.trim_start().starts_with('#')
                    && !x.trim_start().starts_with("<!--")
            })
        })
        .cloned()
        .unwrap_or_default();

    // ── topics: union of synonym groups ──
    let mut topics: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for l in layers {
        if let Some(t) = &l.source.topics {
            let m: BTreeMap<String, Vec<String>> = serde_yaml_ng::from_str(t)
                .with_context(|| format!("{}: topics.yaml", l.source.manifest.twin.id))?;
            for (k, v) in m {
                let e = topics.entry(k).or_default();
                for s in v {
                    if !e.contains(&s) {
                        e.push(s);
                    }
                }
            }
        }
    }

    if !errors.is_empty() {
        bail!("layers cannot be merged:\n  {}", errors.join("\n  "));
    }
    Ok(Flattened {
        manifest: root.source.manifest.clone(),
        layers: layers
            .iter()
            .map(|l| LayerInfo {
                id: l.source.manifest.twin.id.clone(),
                kind: l.layer(),
                version: l.source.manifest.twin.version.clone(),
                source: l.reference.clone(),
                sha256: l.sha256.clone(),
            })
            .collect(),
        persona,
        persona_md,
        claims,
        guards,
        policy,
        sources,
        topics,
        conflicts,
        disabled_guards: disabled,
    })
}

fn merge_policies(layers: &[LoadedLayer], errors: &mut Vec<String>) -> Policy {
    let mut out = Policy::default();
    let policies: Vec<(Layer, &str, &Policy)> = layers
        .iter()
        .map(|l| {
            (
                l.layer(),
                l.source.manifest.twin.id.as_str(),
                &l.source.policy,
            )
        })
        .collect();
    // numeric limits: minimum (the stricter); min_confidence: maximum (the stricter)
    out.actions.default_level = policies
        .iter()
        .map(|(_, _, p)| p.actions.default_level)
        .min()
        .unwrap_or(1);
    out.answers.min_confidence = policies
        .iter()
        .map(|(_, _, p)| p.answers.min_confidence)
        .fold(0.0, f32::max);
    out.visibility.default_max = policies
        .iter()
        .map(|(_, _, p)| p.visibility.default_max)
        .min()
        .unwrap_or_default();
    out.answers.draft_claims = if policies
        .iter()
        .any(|(_, _, p)| p.answers.draft_claims == DraftClaims::Hide)
    {
        DraftClaims::Hide
    } else {
        DraftClaims::Mark
    };
    // lists: united (every rule applies; evaluation takes the minimum level)
    for (layer, id, p) in &policies {
        for r in &p.actions.rules {
            if !out.actions.rules.contains(r) {
                out.actions.rules.push(r.clone());
            }
        }
        for (name, globs) in &p.groups {
            out.groups.insert(name.clone(), globs.clone());
        }
        for (name, env) in &p.envs {
            out.envs.insert(name.clone(), env.clone());
        }
        if !p.visibility.grants.is_empty() {
            if *layer == Layer::Base {
                errors.push(format!("{id}: a base template cannot grant visibility"));
            }
            out.visibility
                .grants
                .extend(p.visibility.grants.iter().cloned());
        }
    }
    // single values: from the most specific layer that sets them
    for (_, _, p) in policies.iter().rev() {
        if !p.escalation.is_empty() {
            out.escalation = p.escalation.clone();
            break;
        }
    }
    let root = policies.last().map(|(_, _, p)| *p);
    if let Some(p) = root {
        out.identity = p.identity.clone();
        out.answers.on_uncovered = p.answers.on_uncovered;
        // a matter of taste, not of safety: the twin's own source decides
        out.hints = p.hints.clone();
        out.audit = p.audit.clone();
    }
    // what was disabled is recorded in Flattened::disabled_guards, not kept as policy
    out.layers.disable_guards.clear();
    out
}

// ── aipk.lock ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// Every parent layer, general → specific (the root itself is not pinned).
    #[serde(default, rename = "layer")]
    pub layers: Vec<LockEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockEntry {
    pub id: String,
    pub version: String,
    /// `template:<id>` or `path:<dir>` relative to the twin source.
    pub source: String,
    pub sha256: String,
}

impl Lock {
    pub fn from_layers(layers: &[LoadedLayer], root: &Path) -> Self {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        Lock {
            layers: layers[..layers.len().saturating_sub(1)]
                .iter()
                .map(|l| LockEntry {
                    id: l.source.manifest.twin.id.clone(),
                    version: l.source.manifest.twin.version.clone(),
                    source: match l.reference.strip_prefix("path:") {
                        Some(p) => {
                            // `/` on every system: aipk.lock is committed
                            let rel = relative(&root, Path::new(p)).display().to_string();
                            format!(
                                "path:{}",
                                if cfg!(windows) {
                                    rel.replace('\\', "/")
                                } else {
                                    rel
                                }
                            )
                        }
                        None => l.reference.clone(),
                    },
                    sha256: l.sha256.clone(),
                })
                .collect(),
        }
    }

    pub fn to_toml(&self) -> String {
        format!(
            "# Generated by aipk build. Pins every parent layer; an update shows up as a diff here.\n{}",
            toml::to_string(self).expect("lock serializes")
        )
    }

    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).context("aipk.lock")
    }

    /// Human-readable changes from `self` (old) to `new`.
    pub fn diff(&self, new: &Lock) -> Vec<String> {
        let mut out = Vec::new();
        for n in &new.layers {
            match self.layers.iter().find(|o| o.id == n.id) {
                None => out.push(format!("added {} {}", n.id, n.version)),
                Some(o) if o.version != n.version => {
                    out.push(format!("{}: {} → {}", n.id, o.version, n.version))
                }
                Some(o) if o.sha256 != n.sha256 => {
                    out.push(format!("{}: content changed at {}", n.id, n.version))
                }
                _ => {}
            }
        }
        for o in &self.layers {
            if !new.layers.iter().any(|n| n.id == o.id) {
                out.push(format!("removed {}", o.id));
            }
        }
        out
    }
}

fn relative(from: &Path, target: &Path) -> PathBuf {
    let common = from
        .components()
        .zip(target.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut rel = PathBuf::new();
    for _ in from.components().skip(common) {
        rel.push("..");
    }
    for c in target.components().skip(common) {
        rel.push(c);
    }
    rel
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::twin::{create, NewTwin, CLAIMS, GUARDS, POLICY};

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    fn tmp(name: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("aipk-layers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    fn twin(dir: &Path, id: &str, kind: TwinKind, extends: &[&str]) -> PathBuf {
        let p = dir.join(id);
        create(
            &p,
            &NewTwin {
                id: id.into(),
                kind,
                display_name: None,
                extends: extends.iter().map(|s| s.to_string()).collect(),
            },
        )
        .unwrap();
        p
    }

    const GUARD: &str = "- id: g_kafka\n  when: { tool: shell, command: 'kafka', env: [prod] }\n  decision: DECISION\n  message: \"не рестарти kafka днём\"\n";

    fn claim(id_tail: char, kind: &str, topics: &str) -> String {
        format!(
            "{{\"id\":\"clm_01JF3K9Q2VZ8N4T6W0XHB5RM7{id_tail}\",\"type\":\"{kind}\",\"text\":\"t\",\"why\":\"w\",\"condition\":\"c\",\"severity\":\"high\",\"topics\":{topics},\"status\":\"canonical\"}}\n"
        )
    }

    /// base (path) → company → person
    fn chain(t: &Tmp) -> (PathBuf, PathBuf, PathBuf) {
        let base = twin(&t.0, "base", TwinKind::Base, &[]);
        let company = twin(&t.0, "acme", TwinKind::Company, &["path:../base"]);
        let person = twin(&t.0, "ivan", TwinKind::Person, &["path:../acme"]);
        std::fs::write(base.join(GUARDS), GUARD.replace("DECISION", "deny")).unwrap();
        (base, company, person)
    }

    #[test]
    fn resolves_in_order_and_tags_layers() {
        let t = tmp("order");
        let (base, company, person) = chain(&t);
        std::fs::write(base.join(CLAIMS), claim('A', "fact", "[\"kafka\"]")).unwrap();
        std::fs::write(company.join(CLAIMS), claim('B', "rule", "[\"postgres\"]")).unwrap();
        std::fs::write(person.join(CLAIMS), claim('C', "pitfall", "[\"redis\"]")).unwrap();
        let layers = resolve(&person).unwrap();
        let ids: Vec<_> = layers
            .iter()
            .map(|l| l.source.manifest.twin.id.as_str())
            .collect();
        assert_eq!(ids, ["base", "acme", "ivan"]);
        let f = flatten(&layers).unwrap();
        let tags: Vec<_> = f.claims.iter().map(|c| c.layer).collect();
        assert_eq!(
            tags,
            [Some(Layer::Base), Some(Layer::Company), Some(Layer::Person)]
        );
        assert_eq!(f.guards[0].layer, Some(Layer::Base));
        assert_eq!(f.manifest.twin.id, "ivan");
    }

    #[test]
    fn base_prohibition_cannot_be_weakened_from_person() {
        let t = tmp("weaken");
        let (_, _, person) = chain(&t);
        std::fs::write(person.join(GUARDS), GUARD.replace("DECISION", "warn")).unwrap();
        let err = flatten(&resolve(&person).unwrap()).unwrap_err().to_string();
        assert!(
            err.contains("weakens Deny") && err.contains("only tighten"),
            "{err}"
        );
        // tightening is fine: ask → deny
        let t2 = tmp("tighten");
        let (base, _, person) = chain(&t2);
        std::fs::write(base.join(GUARDS), GUARD.replace("DECISION", "ask")).unwrap();
        std::fs::write(person.join(GUARDS), GUARD.replace("DECISION", "deny")).unwrap();
        let f = flatten(&resolve(&person).unwrap()).unwrap();
        assert_eq!(
            (f.guards[0].decision, f.guards[0].layer),
            (Decision::Deny, Some(Layer::Person))
        );
    }

    #[test]
    fn only_company_disables_base_guards_with_reason() {
        let t = tmp("disable");
        let (_, company, person) = chain(&t);
        std::fs::write(
            person.join(POLICY),
            "layers: { disable_guards: [{ id: g_kafka, reason: \"мешает\" }] }\n",
        )
        .unwrap();
        let err = flatten(&resolve(&person).unwrap()).unwrap_err().to_string();
        assert!(
            err.contains("only the company layer may disable guards"),
            "{err}"
        );

        std::fs::write(person.join(POLICY), "").unwrap();
        std::fs::write(
            company.join(POLICY),
            "layers: { disable_guards: [{ id: g_kafka, reason: \"\" }] }\n",
        )
        .unwrap();
        assert!(format!("{:#}", resolve(&person).unwrap_err()).contains("a reason is required"));

        std::fs::write(
            company.join(POLICY),
            "layers: { disable_guards: [{ id: g_kafka, reason: \"kafka у нас нет\" }] }\n",
        )
        .unwrap();
        let f = flatten(&resolve(&person).unwrap()).unwrap();
        assert!(f.guards.is_empty());
        assert_eq!(
            f.disabled_guards,
            vec![DisabledGuard {
                id: "g_kafka".into(),
                reason: "kafka у нас нет".into(),
                by: "acme".into()
            }]
        );
    }

    #[test]
    fn policy_limits_take_the_minimum() {
        let t = tmp("policy");
        let (base, company, person) = chain(&t);
        std::fs::write(base.join(POLICY), "actions: { default_level: 2, rules: [{ max_level: 3 }] }\nanswers: { min_confidence: 0.5 }\n").unwrap();
        std::fs::write(company.join(POLICY), "envs: { prod: { kube_context: [\"prod-*\"] } }\nactions: { default_level: 3, rules: [{ env: prod, max_level: 2 }] }\nanswers: { min_confidence: 0.7, draft_claims: hide }\n").unwrap();
        std::fs::write(
            person.join(POLICY),
            "actions: { default_level: 1 }\nescalation: [ivan]\n",
        )
        .unwrap();
        let p = flatten(&resolve(&person).unwrap()).unwrap().policy;
        assert_eq!(p.actions.default_level, 1);
        assert_eq!(p.actions.rules.len(), 2);
        assert_eq!(p.answers.min_confidence, 0.7);
        assert_eq!(p.answers.draft_claims, DraftClaims::Hide);
        assert_eq!(p.escalation, vec!["ivan"]);
        assert!(p.envs.contains_key("prod"));
    }

    #[test]
    fn conflicts_are_visible_and_duplicates_rejected() {
        let t = tmp("conflict");
        let (base, _, person) = chain(&t);
        std::fs::write(
            base.join(CLAIMS),
            claim('A', "fact", "[\"kafka\",\"restart\"]"),
        )
        .unwrap();
        std::fs::write(
            person.join(CLAIMS),
            claim('B', "fact", "[\"restart\",\"kafka\"]"),
        )
        .unwrap();
        let f = flatten(&resolve(&person).unwrap()).unwrap();
        assert_eq!(f.conflicts.len(), 1);
        assert_eq!(f.conflicts[0].topics, ["kafka", "restart"]);
        assert_eq!(f.conflicts[0].claims.last().unwrap().0, Layer::Person);

        std::fs::write(person.join(CLAIMS), claim('A', "fact", "[\"x\"]")).unwrap();
        let err = flatten(&resolve(&person).unwrap()).unwrap_err().to_string();
        assert!(err.contains("defined in both base and ivan"), "{err}");
    }

    #[test]
    fn wrong_order_and_cycles_fail() {
        let t = tmp("cycle");
        let person = twin(&t.0, "ivan", TwinKind::Person, &[]);
        let company = twin(&t.0, "acme", TwinKind::Company, &["path:../ivan"]);
        assert!(resolve(&company)
            .unwrap_err()
            .to_string()
            .contains("base → company → person"));
        let a = twin(&t.0, "a", TwinKind::Company, &["path:../b"]);
        twin(&t.0, "b", TwinKind::Company, &["path:../a"]);
        assert!(resolve(&a).unwrap_err().to_string().contains("cycle"));
        let _ = person;
    }

    #[test]
    fn templates_resolve_through_grades() {
        let t = tmp("tpl");
        let ivan = twin(&t.0, "ivan", TwinKind::Person, &["template:sre-senior@^1"]);
        let layers = resolve(&ivan).unwrap();
        let refs: Vec<_> = layers.iter().map(|l| l.reference.as_str()).collect();
        assert_eq!(
            refs,
            ["template:grade-senior", "template:sre-senior", "root"]
        );
        let f = flatten(&layers).unwrap();
        assert_eq!(f.policy.actions.default_level, 1); // the new twin's empty policy defaults to 1
        assert!(f.topics.contains_key("kafka"));
        assert!(f.persona.disclosure.contains("senior")); // falls back to the grade's manner
        let err = resolve(&twin(
            &t.0,
            "old",
            TwinKind::Person,
            &["template:sre-senior@^9"],
        ))
        .unwrap_err()
        .to_string();
        assert!(err.contains("needs template:sre-senior@^9"), "{err}");
    }

    #[test]
    fn lock_is_reproducible_and_diffs() {
        let t = tmp("lock");
        let (base, _, person) = chain(&t);
        let lock1 = Lock::from_layers(&resolve(&person).unwrap(), &person).to_toml();
        let lock2 = Lock::from_layers(&resolve(&person).unwrap(), &person).to_toml();
        assert_eq!(lock1, lock2);
        let parsed = Lock::parse(&lock1).unwrap();
        assert_eq!(
            parsed
                .layers
                .iter()
                .map(|e| e.source.as_str())
                .collect::<Vec<_>>(),
            ["path:../base", "path:../acme"]
        );
        std::fs::write(base.join(CLAIMS), claim('A', "fact", "[\"x\"]")).unwrap();
        let lock3 = Lock::from_layers(&resolve(&person).unwrap(), &person);
        assert_eq!(parsed.diff(&lock3), vec!["base: content changed at 0.1.0"]);
    }
}
