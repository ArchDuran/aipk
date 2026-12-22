//! `aipk attach` / `aipk detach` (docs/v2/ARCHITECTURE.md §3.2, §8, E5-10).
//!
//! The harness configs call `aipk` from PATH (or `--bin`), or, with `--launcher`, the launcher
//! `.aipk/bin/aipk` that downloads the pinned release on first use (E5-02).

use crate::cmd::build::Vis;
use aipk_adapters::{edit, Change, TwinRef};
use aipk_core::build::{self, BuildOptions};
use aipk_core::model::Visibility;
use aipk_core::runtime::Twin;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct AttachArgs {
    /// Twin source directory (built here) or a ready .aipk package
    pub source: PathBuf,
    /// Repository to attach to
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// Harnesses: auto (those the repository already uses; Claude Code and Codex when none) | all |
    /// a list such as claude-code,cursor,gemini,hermes,vscode
    #[arg(long, default_value = "auto")]
    pub targets: String,
    /// Highest visibility to include when building from a directory
    #[arg(long, value_enum, default_value_t = Vis::Team)]
    pub visibility: Vis,
    /// Build a person twin without consent (demo package)
    #[arg(long)]
    pub no_consent: bool,
    /// Command the harness configs run (default: `aipk` from PATH)
    #[arg(long, default_value = "aipk")]
    pub bin: String,
    /// Store the package with Git LFS
    #[arg(long)]
    pub lfs: bool,
    /// Show the changes as a diff and write nothing
    #[arg(long)]
    pub dry_run: bool,
    /// Signing key when building from a directory (default: your `default` key)
    #[arg(long)]
    pub key: Option<String>,
    /// Attach an unsigned package (it will only load with --allow-unsigned)
    #[arg(long)]
    pub allow_unsigned: bool,
    /// Write the launcher `.aipk/bin/aipk`: engineers need nothing installed, the harnesses download
    /// this aipk version on first use (release checked by signature, binary by pinned sha256)
    #[arg(long, conflicts_with = "bin")]
    pub launcher: bool,
}

/// The command harness configs run when the launcher is attached.
pub const LAUNCHER_BIN: &str = ".aipk/bin/aipk";

#[derive(clap::Args)]
pub struct DetachArgs {
    /// Twin id (`ivan`)
    pub id: String,
    /// Repository to detach from
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// Harnesses to clean up (default: all)
    #[arg(long, default_value = "all")]
    pub targets: String,
    /// Command the harness configs run, as given to attach
    #[arg(long, default_value = "aipk")]
    pub bin: String,
    /// Show the changes as a diff and write nothing
    #[arg(long)]
    pub dry_run: bool,
}

fn package_bytes(a: &AttachArgs) -> Result<Vec<u8>> {
    if a.source.is_dir() {
        let visibility = match a.visibility {
            Vis::Public => Visibility::Public,
            Vis::Team => Visibility::Team,
            Vis::Restricted => Visibility::Restricted,
        };
        let r = build::build(
            &a.source,
            &BuildOptions {
                visibility,
                no_consent: a.no_consent,
                write_lock: !a.dry_run,
                sign_with: Some(crate::cmd::keys::signing_key(a.key.as_deref())?),
                ..Default::default()
            },
        )?;
        for w in &r.warnings {
            eprintln!("warning: {w}");
        }
        Ok(r.bytes)
    } else {
        std::fs::read(&a.source).with_context(|| format!("reading {}", a.source.display()))
    }
}

fn repo_root(repo: &Path) -> Result<PathBuf> {
    let root = repo
        .canonicalize()
        .with_context(|| format!("repository {} not found", repo.display()))?;
    if !root.is_dir() {
        bail!("{} is not a directory", root.display());
    }
    Ok(root)
}

fn rel(root: &Path, p: &Path) -> String {
    aipk_adapters::config_path(p.strip_prefix(root).unwrap_or(p))
}

/// Prints diffs (dry run) or applies; returns the changed paths relative to the root.
fn finish(root: &Path, changes: Vec<Change>, dry_run: bool) -> Result<Vec<String>> {
    let changes: Vec<Change> = changes.into_iter().filter(|c| !c.is_noop()).collect();
    if dry_run {
        for c in &changes {
            print!("{}", c.diff(root));
        }
        return Ok(changes.iter().map(|c| rel(root, &c.path)).collect());
    }
    Ok(edit::apply(root, &changes)?
        .iter()
        .map(|p| rel(root, p))
        .collect())
}

pub fn attach(a: AttachArgs) -> Result<()> {
    let root = repo_root(&a.repo)?;
    let bytes = package_bytes(&a)?;
    let parsed = aipk_core::package::read_bytes(&bytes)?;
    let signer = aipk_core::trust::verify(&parsed)?;
    if signer.is_none() && !a.allow_unsigned {
        bail!("the package is not signed; build it with `aipk build` (signs) or pass --allow-unsigned for a demo");
    }
    let twin = Twin::from_package(&parsed)?;
    let id = twin.id().to_string();
    let pkg_rel = format!(".aipk/{id}.aipk");
    // an earlier attach with the launcher keeps it, so all twins of the repository run the same way
    let launcher = a.launcher || crate::cmd::launcher::ours(&root.join(LAUNCHER_BIN));
    let bin = if launcher {
        LAUNCHER_BIN
    } else {
        a.bin.as_str()
    };
    let tref = TwinRef::new(&twin, &pkg_rel, bin);
    let adapters = aipk_adapters::select(&a.targets, &root)?;
    if adapters.is_empty() {
        bail!("no harness selected");
    }

    let mut changes = vec![
        aipk_adapters::agents_md(&tref, &root, true)?,
        aipk_adapters::gitattributes(&tref, &root, true, a.lfs)?,
    ];
    if let Some(s) = &signer {
        changes.push(trust_change(&root, &id, Some(&s.public_key))?);
    }
    if launcher {
        use crate::cmd::launcher as l;
        let version = env!("CARGO_PKG_VERSION");
        let base = l::base();
        let hashes = l::fetch(version, &base, None)?;
        for (rel_path, text) in l::files(version, &base, &hashes) {
            let path = root.join(rel_path);
            changes.push(edit::plan(&path, edit::Format::Text, |b| {
                if b.is_some_and(|t| !t.contains(l::MARK)) {
                    bail!(
                        "{} is not an aipk launcher; aipk will not overwrite it",
                        path.display()
                    );
                }
                Ok(Some(text))
            })?);
        }
    }
    for ad in &adapters {
        changes.extend(
            ad.project_files(&tref, &root)
                .with_context(|| format!("planning {}", ad.id()))?,
        );
    }

    let pkg_path = root.join(&pkg_rel);
    let pkg_changed = std::fs::read(&pkg_path).ok().as_deref() != Some(bytes.as_slice());
    if a.dry_run && pkg_changed {
        println!("would write {pkg_rel} ({} KiB)", bytes.len().div_ceil(1024));
    }
    // the package goes first: the configs written next point at it
    if !a.dry_run && pkg_changed {
        std::fs::create_dir_all(pkg_path.parent().expect("has parent"))?;
        let tmp = pkg_path.with_extension("aipk-tmp");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &pkg_path)?;
    }
    let mut changed = finish(&root, changes, a.dry_run)?;
    if pkg_changed {
        changed.insert(0, pkg_rel.clone());
    }
    #[cfg(unix)]
    if launcher && !a.dry_run {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.join(LAUNCHER_BIN),
            std::fs::Permissions::from_mode(0o755),
        )?;
    }

    let targets: Vec<&str> = adapters.iter().map(|a| a.id()).collect();
    let display = &twin.meta.twin.display_name;
    if a.dry_run {
        println!("\n(dry run: nothing written)");
        return Ok(());
    }
    if changed.is_empty() {
        println!(
            "{display} is already attached to {} for {}; nothing changed.",
            root.display(),
            targets.join(", ")
        );
        return Ok(());
    }
    println!(
        "Attached {display} to {} for {}.",
        root.display(),
        targets.join(", ")
    );
    println!("\nAdd to git:\n  git add {}", changed.join(" "));
    println!(
        "  git commit -m \"Attach digital twin {id} (aipk {})\"",
        twin.meta.twin.version
    );
    if launcher {
        println!("\nWhat an engineer gets after pulling (nothing to install: the harness downloads aipk {} on first use):", env!("CARGO_PKG_VERSION"));
    } else {
        println!("\nWhat an engineer gets after pulling (nothing to install but `aipk` in PATH):");
    }
    println!("  - MCP server `{id}`: ask, pitfalls, check_command, check_plan, who_knows, topics;");
    println!(
        "  - skill `{0}` (/{0} in Claude Code, ${0} in Codex) — answers in {display}'s voice with sources;",
        tref.skill_name
    );
    if targets.contains(&"claude-code") {
        println!(
            "  - Claude Code: risky commands are checked by the twin's guard before they run;"
        );
        println!("    the first session asks to approve the project MCP server `{id}`.");
    }
    if targets.contains(&"codex") {
        println!("  - Codex: the same checks (a command that needs confirmation is stopped: Codex hooks cannot ask);");
        println!("    Codex reads .codex/ only in a trusted project, and each hook is approved once in /hooks.");
    }
    if targets.contains(&"cursor") {
        println!("  - Cursor: shell commands are checked before they run (.cursor/hooks.json);");
    }
    if targets.contains(&"gemini") {
        println!("  - Gemini CLI: shell commands and file writes are checked (a command that needs confirmation is stopped);");
    }
    if targets.contains(&"hermes") {
        println!("  - Hermes: the skill only; the MCP server and the checks need `aipk connect` (Hermes has no project config);");
    }
    if targets.contains(&"vscode") {
        println!(
            "  - VS Code: the MCP server; no hooks — the twin is asked through check_command;"
        );
    }
    if twin.meta.build.demo {
        println!("\nNote: this is a DEMO package built without the senior's consent.");
    }
    if !launcher && a.bin == "aipk" && which("aipk").is_none() {
        eprintln!("\nwarning: `aipk` is not in PATH here; harnesses will not start it (use --launcher, --bin or install aipk)");
    }
    Ok(())
}

pub fn detach(a: DetachArgs) -> Result<()> {
    let root = repo_root(&a.repo)?;
    let pkg_rel = format!(".aipk/{}.aipk", a.id);
    let pkg_path = root.join(&pkg_rel);
    let launcher = crate::cmd::launcher::ours(&root.join(LAUNCHER_BIN));
    let bin = if launcher && a.bin == "aipk" {
        LAUNCHER_BIN
    } else {
        a.bin.as_str()
    };
    let tref = match Twin::open(&pkg_path, &aipk_core::trust::Trust::any()) {
        Ok(t) => TwinRef::new(&t, &pkg_rel, bin),
        Err(_) => TwinRef::bare(&a.id, &pkg_rel, bin),
    };
    let adapters = aipk_adapters::select(&a.targets, &root)?;
    let mut changes = vec![
        aipk_adapters::agents_md(&tref, &root, false)?,
        aipk_adapters::gitattributes(&tref, &root, false, false)?,
        trust_change(&root, &a.id, None)?,
    ];
    for ad in &adapters {
        changes.extend(
            ad.project_uninstall(&tref, &root)
                .with_context(|| format!("planning {}", ad.id()))?,
        );
    }
    let mut changed = finish(&root, changes, a.dry_run)?;
    if pkg_path.exists() {
        if a.dry_run {
            println!("would remove {pkg_rel}");
        } else {
            std::fs::remove_file(&pkg_path)?;
        }
        changed.insert(0, pkg_rel);
    }
    // the launcher goes with the last twin
    let others = std::fs::read_dir(root.join(".aipk"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path() != pkg_path && e.path().extension().is_some_and(|x| x == "aipk"));
    if launcher && !others {
        for f in ["aipk", "aipk.cmd", "aipk.ps1"] {
            let p = root.join(".aipk/bin").join(f);
            if crate::cmd::launcher::ours(&p) {
                if a.dry_run {
                    println!("would remove .aipk/bin/{f}");
                } else {
                    std::fs::remove_file(&p)?;
                }
                changed.push(format!(".aipk/bin/{f}"));
            }
        }
        if !a.dry_run {
            let _ = std::fs::remove_dir(root.join(".aipk/bin"));
        }
    }
    if !a.dry_run {
        let _ = std::fs::remove_dir(root.join(".aipk")); // only if empty
    }
    if a.dry_run {
        println!("\n(dry run: nothing written)");
    } else if changed.is_empty() {
        println!("`{}` is not attached to {}.", a.id, root.display());
    } else {
        println!("Detached `{}` from {}.\n\nCommit the removal:\n  git add -A {}\n  git commit -m \"Detach digital twin {}\"", a.id, root.display(), changed.join(" "), a.id);
    }
    Ok(())
}

/// `.aipk/trust.toml`: the publisher of each attached twin, so the hook and the MCP server of
/// every engineer accept the committed package (E1-06). `None` removes the twin's entry.
fn trust_change(root: &Path, id: &str, key: Option<&[u8; 32]>) -> Result<Change> {
    use aipk_core::trust::{TrustFile, TRUST_FILE};
    let path = root.join(".aipk").join(TRUST_FILE);
    let before = std::fs::read_to_string(&path).ok();
    let mut tf = match &before {
        Some(t) => toml::from_str::<TrustFile>(t).with_context(|| path.display().to_string())?,
        None => TrustFile::default(),
    };
    tf.keys.retain(|k| k.name != id);
    if let Some(k) = key {
        tf.add(id, k);
    }
    let after = (!tf.keys.is_empty()).then(|| tf.to_toml());
    Ok(Change {
        path,
        before,
        after,
    })
}

fn which(bin: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(bin))
            .find(|p| p.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("aipk-attach-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join(".git")).unwrap();
        p
    }

    fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(d: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.file_name().is_some_and(|n| n == ".git") {
                    continue;
                }
                if p.is_dir() {
                    walk(&p, root, out);
                } else {
                    out.push((rel(root, &p), std::fs::read(&p).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn attach_then_detach_leaves_the_repository_as_it_was() {
        let repo = tmp("rt");
        std::fs::write(repo.join("AGENTS.md"), "# Agents\n\nRun make lint.\n").unwrap();
        std::fs::write(repo.join("CLAUDE.md"), "# Project\n").unwrap();
        let before = snapshot(&repo);

        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan");
        let r = build::build(
            &src,
            &BuildOptions {
                no_consent: true,
                write_lock: false,
                created_at: 0,
                sign_with: Some(aipk_core::trust::SigningKey::from_bytes(&[3u8; 32])),
                ..Default::default()
            },
        )
        .unwrap();
        let pkg = repo.with_extension("aipk");
        std::fs::write(&pkg, &r.bytes).unwrap();
        let args = || AttachArgs {
            source: pkg.clone(),
            repo: repo.clone(),
            targets: "all".into(),
            visibility: Vis::Team,
            no_consent: false,
            bin: "aipk".into(),
            lfs: false,
            dry_run: false,
            key: None,
            allow_unsigned: false,
            launcher: false,
        };
        attach(args()).unwrap();
        let attached = snapshot(&repo);
        let names: Vec<&str> = attached.iter().map(|(n, _)| n.as_str()).collect();
        for want in [
            ".aipk/ivan.aipk",
            ".mcp.json",
            ".claude/settings.json",
            ".claude/skills/ivan/SKILL.md",
            ".gitattributes",
            ".aipk/trust.toml",
        ] {
            assert!(names.contains(&want), "{want} missing: {names:?}");
        }
        attach(args()).unwrap();
        assert_eq!(snapshot(&repo), attached, "second attach changes nothing");

        detach(DetachArgs {
            id: "ivan".into(),
            repo: repo.clone(),
            targets: "all".into(),
            bin: "aipk".into(),
            dry_run: false,
        })
        .unwrap();
        assert_eq!(snapshot(&repo), before, "byte for byte");
        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_file(&pkg);
    }
}
