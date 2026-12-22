//! `aipk connect / disconnect / status` (docs/v2/ARCHITECTURE.md §8.2, E5-11): a twin for every
//! project on this machine, without touching any repository.
//!
//! The package goes to `~/.aipk/twins/<id>.aipk`, each harness gets user-level entries (MCP
//! server, skill, hooks, memo) pointing at it, and `~/.aipk/connected.toml` remembers what was
//! connected where, so `disconnect` removes exactly that.

use crate::cmd::build::Vis;
use aipk_adapters::{edit, Adapter, Change, TwinRef, UserDirs};
use aipk_core::build::{self, BuildOptions};
use aipk_core::model::Visibility;
use aipk_core::runtime::Twin;
use aipk_core::trust::{self, Trust, TrustFile};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct ConnectArgs {
    /// A package, a twin source directory (built and signed here) or `template:<id>`
    #[arg(required_unless_present = "builder")]
    pub source: Option<String>,
    /// Install the senior's skills instead: /aipk-build and /aipk-interview
    #[arg(long, conflicts_with = "source")]
    pub builder: bool,
    /// Harnesses: auto (installed on this machine) | all | a list such as claude-code,codex
    #[arg(long, default_value = "auto")]
    pub targets: String,
    /// Highest visibility to include when building from a directory or a template
    #[arg(long, value_enum, default_value_t = Vis::Team)]
    pub visibility: Vis,
    /// Command the harness configs run (default: this aipk binary, by absolute path)
    #[arg(long)]
    pub bin: Option<String>,
    /// Signing key when building (default: your `default` key)
    #[arg(long)]
    pub key: Option<String>,
    /// Trust the package's publisher (adds the key to ~/.aipk/trust.toml)
    #[arg(long)]
    pub trust: bool,
    /// Build a person twin without consent (demo)
    #[arg(long)]
    pub no_consent: bool,
    /// Show the changes as a diff and write nothing
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(clap::Args)]
pub struct DisconnectArgs {
    /// Twin id (`ivan`, `sre-senior`)
    #[arg(required_unless_present = "builder")]
    pub id: Option<String>,
    /// Remove the senior's skills (/aipk-build, /aipk-interview)
    #[arg(long, conflicts_with = "id")]
    pub builder: bool,
    /// Show the changes as a diff and write nothing
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(clap::Args)]
pub struct StatusArgs {
    /// Repository to look for attached twins in (default: the current directory)
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
}

/// `~/.aipk/connected.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default, rename = "twin")]
    pub twins: Vec<Connected>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Connected {
    pub id: String,
    pub pkg: String,
    pub bin: String,
    pub targets: Vec<String>,
    pub connected_at: String,
    /// The publisher key connect added to ~/.aipk/trust.toml (removed again on disconnect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted_key: Option<String>,
}

fn registry_path() -> PathBuf {
    trust::home().join("connected.toml")
}

pub fn registry() -> Result<Registry> {
    match std::fs::read_to_string(registry_path()) {
        Ok(t) => toml::from_str(&t).with_context(|| registry_path().display().to_string()),
        Err(_) => Ok(Registry::default()),
    }
}

fn save_registry(r: &Registry) -> Result<()> {
    let p = registry_path();
    if r.twins.is_empty() {
        let _ = std::fs::remove_file(&p);
        return Ok(());
    }
    std::fs::create_dir_all(p.parent().unwrap())?;
    let text = format!(
        "# Twins connected on this machine (aipk connect). aipk disconnect <id> removes one.\n{}",
        toml::to_string_pretty(r)?
    );
    write_atomic(&p, text.as_bytes())
}

fn visibility(v: Vis) -> Visibility {
    match v {
        Vis::Public => Visibility::Public,
        Vis::Team => Visibility::Team,
        Vis::Restricted => Visibility::Restricted,
    }
}

fn build_dir(dir: &Path, a: &ConnectArgs) -> Result<Vec<u8>> {
    let r = build::build(
        dir,
        &BuildOptions {
            visibility: visibility(a.visibility),
            no_consent: a.no_consent,
            write_lock: false,
            sign_with: Some(crate::cmd::keys::signing_key(a.key.as_deref())?),
            ..Default::default()
        },
    )?;
    for w in &r.warnings {
        eprintln!("warning: {w}");
    }
    Ok(r.bytes)
}

fn package_bytes(a: &ConnectArgs) -> Result<Vec<u8>> {
    let source = a.source.clone().unwrap_or_default();
    if let Some(id) = source.strip_prefix("template:") {
        let dir = std::env::temp_dir().join(format!("aipk-connect-{id}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        aipk_core::templates::extract(id, &dir)?;
        let r = build_dir(&dir, a);
        std::fs::remove_dir_all(&dir).ok();
        return r;
    }
    let p = PathBuf::from(&source);
    if p.is_dir() {
        build_dir(&p, a)
    } else {
        std::fs::read(&p).with_context(|| format!("reading {}", p.display()))
    }
}

fn adapters(spec: &str, dirs: &UserDirs) -> Result<Vec<Box<dyn Adapter>>> {
    let every = aipk_adapters::all();
    if spec == "auto" {
        let found: Vec<_> = every
            .into_iter()
            .filter(|a| a.detect_user(dirs).is_some())
            .collect();
        if found.is_empty() {
            bail!(
                "no supported harness found on this machine (looked for Claude Code and Codex); \
                 name one with --targets claude-code"
            );
        }
        return Ok(found);
    }
    aipk_adapters::select(spec, &dirs.home)
}

fn finish(home: &Path, changes: Vec<Change>, dry_run: bool) -> Result<Vec<PathBuf>> {
    let changes: Vec<Change> = changes.into_iter().filter(|c| !c.is_noop()).collect();
    if dry_run {
        for c in &changes {
            print!("{}", c.diff(home));
        }
        return Ok(changes.into_iter().map(|c| c.path).collect());
    }
    edit::apply(home, &changes)
}

fn this_binary() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "aipk".into())
}

fn shown(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

pub fn connect(a: ConnectArgs) -> Result<()> {
    let dirs = UserDirs::from_env()?;
    if a.builder {
        return builder(&dirs, true, a.dry_run);
    }
    let bytes = package_bytes(&a)?;
    let parsed = aipk_core::package::read_bytes(&bytes)?;
    let Some(signer) = trust::verify(&parsed)? else {
        bail!("the package is not signed; build it with `aipk build` (it signs) and connect the result");
    };
    let twin = Twin::from_package(&parsed)?;
    let id = twin.id().to_string();
    let pkg_path = trust::home().join("twins").join(format!("{id}.aipk"));

    // the hook and the MCP server will check the signature on every start: make sure they accept it
    let mut trusted_key = None;
    let trusted = Trust::for_package(&pkg_path)
        .keys
        .iter()
        .any(|(k, _)| *k == signer.public_key);
    if !trusted {
        if !a.trust {
            bail!(
                "`{id}` is signed by a key you do not trust yet ({}).\n\
                 If you know its publisher, connect again with --trust (adds the key to {}).",
                signer.fingerprint,
                trust::user_trust_path().display()
            );
        }
        trusted_key = Some(trust::public_key_hex(&signer.public_key));
    }

    let bin = a.bin.clone().unwrap_or_else(this_binary);
    let tref = TwinRef::new(&twin, pkg_path.display().to_string(), bin.clone());
    let chosen = adapters(&a.targets, &dirs)?;
    let mut changes = Vec::new();
    for ad in &chosen {
        changes.extend(ad.user_install(&tref, &dirs)?);
    }
    if a.dry_run {
        println!(
            "Would put the package at {} and change:",
            shown(&dirs.home, &pkg_path)
        );
        finish(&dirs.home, changes, true)?;
        return Ok(());
    }

    std::fs::create_dir_all(pkg_path.parent().unwrap())?;
    write_atomic(&pkg_path, &bytes)?;
    if trusted_key.is_some() {
        let path = trust::user_trust_path();
        let mut tf = TrustFile::read(&path).unwrap_or_default();
        tf.add(&id, &signer.public_key);
        std::fs::create_dir_all(path.parent().unwrap())?;
        write_atomic(&path, tf.to_toml().as_bytes())?;
    }
    let done = finish(&dirs.home, changes, false)?;

    let mut reg = registry()?;
    let prev_key = reg
        .twins
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.trusted_key.clone());
    reg.twins.retain(|t| t.id != id);
    reg.twins.push(Connected {
        id: id.clone(),
        pkg: pkg_path.display().to_string(),
        bin,
        targets: chosen.iter().map(|a| a.id().to_string()).collect(),
        connected_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        trusted_key: trusted_key.or(prev_key),
    });
    save_registry(&reg)?;

    println!(
        "Двойник `{id}` ({}, v{}) подключён для всех проектов на этой машине.",
        twin.meta.twin.display_name, twin.meta.twin.version
    );
    println!("  пакет: {}", shown(&dirs.home, &pkg_path));
    for ad in &chosen {
        println!(
            "  {}: MCP-сервер, skill, проверка действий, памятка",
            ad.id()
        );
    }
    if done.is_empty() {
        println!("  настройки сред уже были на месте — обновлён только пакет");
    } else {
        println!("  изменены файлы:");
        for p in &done {
            println!("    {}", shown(&dirs.home, p));
        }
    }
    println!("\nПерезапустите среду. Проверка: `aipk status`; отключить: `aipk disconnect {id}`.");
    if chosen.iter().any(|a| a.id() == "codex") {
        println!("Codex спросит о новых хуках один раз в /hooks.");
    }
    Ok(())
}

pub fn disconnect(a: DisconnectArgs) -> Result<()> {
    let dirs = UserDirs::from_env()?;
    if a.builder {
        return builder(&dirs, false, a.dry_run);
    }
    let a_id = a.id.clone().unwrap_or_default();
    let mut reg = registry()?;
    let Some(c) = reg.twins.iter().find(|t| t.id == a_id).cloned() else {
        let known: Vec<&str> = reg.twins.iter().map(|t| t.id.as_str()).collect();
        bail!(
            "`{}` is not connected on this machine (connected: {})",
            a_id,
            if known.is_empty() {
                "none".into()
            } else {
                known.join(", ")
            }
        );
    };
    let tref = TwinRef::bare(&c.id, c.pkg.clone(), c.bin.clone());
    let mut changes = Vec::new();
    for t in &c.targets {
        for ad in aipk_adapters::select(t, &dirs.home)? {
            changes.extend(ad.user_uninstall(&tref, &dirs)?);
        }
    }
    if a.dry_run {
        println!("Would remove {} and change:", c.pkg);
        finish(&dirs.home, changes, true)?;
        return Ok(());
    }
    let done = finish(&dirs.home, changes, false)?;
    let _ = std::fs::remove_file(&c.pkg);
    if c.trusted_key.is_some() {
        let path = trust::user_trust_path();
        if let Ok(mut tf) = TrustFile::read(&path) {
            if tf.remove(&c.id) > 0 {
                if tf.keys.is_empty() {
                    let _ = std::fs::remove_file(&path);
                } else {
                    write_atomic(&path, tf.to_toml().as_bytes())?;
                }
            }
        }
    }
    reg.twins.retain(|t| t.id != c.id);
    save_registry(&reg)?;
    println!("Двойник `{}` отключён ({}).", c.id, c.targets.join(", "));
    for p in &done {
        println!("  {}", shown(&dirs.home, p));
    }
    Ok(())
}

/// One row of `aipk status`.
struct Row {
    twin: String,
    scope: String,
    harness: String,
    connected: String,
    version: String,
    signature: String,
    hooks: String,
    problem: String,
}

/// Version, signature verdict and the first problem of a package as the harness would load it.
fn package_health(pkg: &Path) -> (String, String, Option<String>) {
    if !pkg.exists() {
        return ("—".into(), "—".into(), Some("пакета нет на месте".into()));
    }
    let trust = Trust::for_package(pkg);
    match Twin::open(pkg, &trust) {
        Ok(t) => {
            let problem = t
                .person_off
                .as_ref()
                .map(|r| format!("слой человека выключен: {r}"));
            (t.meta.twin.version.clone(), "ok".into(), problem)
        }
        Err(e) if e.downcast_ref::<trust::Untrusted>().is_some() => {
            let version = Twin::open(pkg, &Trust::any())
                .map(|t| t.meta.twin.version.clone())
                .unwrap_or_else(|_| "?".into());
            (version, "НЕ ДОВЕРЕН".into(), Some(format!("{e:#}")))
        }
        Err(e) => ("?".into(), "?".into(), Some(format!("{e:#}"))),
    }
}

pub fn status(a: StatusArgs) -> Result<()> {
    let dirs = UserDirs::from_env()?;
    let mut rows = Vec::new();
    for c in registry()?.twins {
        let (version, signature, problem) = package_health(Path::new(&c.pkg));
        let tref = TwinRef::bare(&c.id, c.pkg.clone(), c.bin.clone());
        for t in &c.targets {
            for ad in aipk_adapters::select(t, &dirs.home)? {
                let (mcp, hooks) = ad.user_state(&tref, &dirs);
                let installed = ad.detect_user(&dirs).is_some();
                let problem = problem.clone().or_else(|| {
                    if !installed {
                        Some("среда больше не установлена".into())
                    } else if !mcp {
                        Some("MCP-сервер убран из настроек: aipk connect ещё раз".into())
                    } else {
                        None
                    }
                });
                rows.push(Row {
                    twin: c.id.clone(),
                    scope: "машина".into(),
                    harness: ad.id().into(),
                    connected: if mcp { "да" } else { "нет" }.into(),
                    version: version.clone(),
                    signature: signature.clone(),
                    hooks: if hooks { "есть" } else { "нет" }.into(),
                    problem: problem.unwrap_or_default(),
                });
            }
        }
    }
    // twins attached to the repository here (aipk attach)
    if let Ok(root) = a.repo.canonicalize() {
        if let Ok(rd) = std::fs::read_dir(root.join(".aipk")) {
            let mut pkgs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "aipk"))
                .collect();
            pkgs.sort();
            for p in pkgs {
                let id = p.file_stem().unwrap().to_string_lossy().to_string();
                let (version, signature, problem) = package_health(&p);
                let rel = format!(".aipk/{id}.aipk");
                let tref = TwinRef::bare(&id, rel, "aipk");
                for ad in aipk_adapters::all() {
                    if !ad.detect_project(&root) {
                        continue;
                    }
                    let (mcp, hooks) = project_state(ad.as_ref(), &tref, &root);
                    rows.push(Row {
                        twin: id.clone(),
                        scope: "репозиторий".into(),
                        harness: ad.id().into(),
                        connected: if mcp { "да" } else { "нет" }.into(),
                        version: version.clone(),
                        signature: signature.clone(),
                        hooks: if hooks { "есть" } else { "нет" }.into(),
                        problem: problem.clone().unwrap_or_default(),
                    });
                }
            }
        }
    }
    if rows.is_empty() {
        println!("Ни одного двойника не подключено.");
        println!("  для всех проектов: aipk connect template:sre-senior  (или путь к .aipk)");
        println!("  для репозитория:   aipk attach <пакет или исходник>");
        let found: Vec<&str> = aipk_adapters::all()
            .iter()
            .filter(|a| a.detect_user(&dirs).is_some())
            .map(|a| a.id())
            .collect();
        println!(
            "  найденные среды: {}",
            if found.is_empty() {
                "нет".to_string()
            } else {
                found.join(", ")
            }
        );
        return Ok(());
    }
    let head = [
        "двойник",
        "где",
        "среда",
        "подключён",
        "версия",
        "подпись",
        "хуки",
        "проблема",
    ];
    let cells: Vec<[String; 8]> = rows
        .into_iter()
        .map(|r| {
            [
                r.twin,
                r.scope,
                r.harness,
                r.connected,
                r.version,
                r.signature,
                r.hooks,
                if r.problem.is_empty() {
                    "—".into()
                } else {
                    r.problem
                },
            ]
        })
        .collect();
    let mut w = head.map(|h| h.chars().count());
    for c in &cells {
        for (i, v) in c.iter().enumerate().take(7) {
            w[i] = w[i].max(v.chars().count());
        }
    }
    let line = |c: &[String]| {
        let mut s = String::new();
        for (i, v) in c.iter().enumerate() {
            if i < 7 {
                s.push_str(&format!("{v:<width$}  ", width = w[i]));
            } else {
                s.push_str(v);
            }
        }
        s.trim_end().to_string()
    };
    println!("{}", line(&head.map(String::from)));
    for c in &cells {
        println!("{}", line(c));
    }
    Ok(())
}

/// Whether a repository has our MCP entry and hooks: the uninstall plan would change them.
fn project_state(ad: &dyn Adapter, tref: &TwinRef, root: &Path) -> (bool, bool) {
    let Ok(plan) = ad.project_uninstall(tref, root) else {
        return (false, false);
    };
    let changed = |name: &str| {
        plan.iter()
            .any(|c| !c.is_noop() && c.path.to_string_lossy().ends_with(name))
    };
    let mcp = changed(".mcp.json") || changed("config.toml");
    let hooks = changed("settings.json") || changed("hooks.json");
    (mcp, hooks)
}

/// tmp + rename in the same directory: a harness starting right now sees the old or the new file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

/// The senior's skills (E7-05).
pub const BUILDER_SKILLS: &[(&str, &str)] = &[
    (
        "aipk-build",
        include_str!("../../skills/aipk-build/SKILL.md"),
    ),
    (
        "aipk-interview",
        include_str!("../../skills/aipk-interview/SKILL.md"),
    ),
];
const BUILDER_MARK: &str = "<!-- aipk-builder: true -->";

/// Skill directories of the harnesses on this machine: Claude Code, Codex (`~/.agents/skills`), Hermes.
fn builder_dirs(d: &UserDirs) -> Vec<(&'static str, PathBuf)> {
    let mut v = vec![];
    if d.claude.exists() || aipk_extract::llm::which("claude").is_some() {
        v.push(("Claude Code", d.claude.join("skills")));
    }
    if d.codex.exists() || aipk_extract::llm::which("codex").is_some() {
        v.push(("Codex", d.home.join(".agents").join("skills")));
    }
    if d.hermes.exists() {
        v.push(("Hermes", d.hermes.join("skills")));
    }
    v
}

fn builder(d: &UserDirs, install: bool, dry_run: bool) -> Result<()> {
    let dirs = builder_dirs(d);
    if dirs.is_empty() {
        bail!("no Claude Code, Codex or Hermes found on this machine");
    }
    for (harness, dir) in dirs {
        for (name, text) in BUILDER_SKILLS {
            let path = dir.join(name).join("SKILL.md");
            let ours = std::fs::read_to_string(&path).map(|t| t.contains(BUILDER_MARK));
            if dry_run {
                println!(
                    "{} {}",
                    if install { "write" } else { "remove" },
                    path.display()
                );
                continue;
            }
            if install {
                if matches!(ours, Ok(false)) {
                    bail!(
                        "{} is someone else's skill; aipk will not overwrite it",
                        path.display()
                    );
                }
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(&path, text)?;
            } else if matches!(ours, Ok(true)) {
                std::fs::remove_file(&path)?;
                let _ = std::fs::remove_dir(path.parent().unwrap());
            }
        }
        println!(
            "{harness}: {} /aipk-build, /aipk-interview ({})",
            if install {
                "установлены"
            } else {
                "убраны"
            },
            dir.display()
        );
    }
    if install && !dry_run {
        println!("Откройте свою среду и наберите /aipk-build — навык проведёт по сборке двойника.");
    }
    Ok(())
}
