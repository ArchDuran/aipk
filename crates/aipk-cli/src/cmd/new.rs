//! `aipk new <id>` — create a twin source directory (E1-02).

use aipk_core::model::{Extends, TwinKind};
use aipk_core::{templates, twin};
use anyhow::{bail, Result};
use std::path::{Component, Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// Twin id: [a-z0-9-], e.g. `ivan`
    pub id: String,
    /// What the twin is
    #[arg(long, value_enum, default_value_t = Kind::Person)]
    pub kind: Kind,
    /// Start from a built-in template (`template:<id>`) or another twin source (`path:<dir>`)
    #[arg(long, value_name = "template:<id>|path:<dir>")]
    pub from: Vec<String>,
    /// Directory to create (default: ./<id>)
    #[arg(long)]
    pub dir: Option<PathBuf>,
    /// Display name
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Kind {
    Person,
    Company,
    Base,
}

pub fn run(args: Args) -> Result<()> {
    let id_ok = !args.id.is_empty()
        && !args.id.starts_with('-')
        && args
            .id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !id_ok {
        bail!(
            "twin id `{}` must be [a-z0-9-], e.g. `ivan` or `acme-platform`",
            args.id
        );
    }
    let kind = match args.kind {
        Kind::Person => TwinKind::Person,
        Kind::Company => TwinKind::Company,
        Kind::Base => TwinKind::Base,
    };
    let dir = args.dir.clone().unwrap_or_else(|| PathBuf::from(&args.id));
    let mut extends = Vec::new();
    for from in &args.from {
        match Extends::parse(from).map_err(anyhow::Error::msg)? {
            Extends::Template { id, .. } => {
                let Some(t) = templates::find(&id) else {
                    let known: Vec<_> = templates::builtin().into_iter().map(|t| t.id).collect();
                    if known.is_empty() {
                        bail!("unknown template `{id}`: this build has no built-in templates yet (docs/v2/TASKS.md E9-01, E9-07)");
                    }
                    bail!("unknown template `{id}`; built-in: {}", known.join(", "));
                };
                let major = t.version.split('.').next().unwrap_or("0");
                extends.push(format!("template:{}@^{major}", t.id));
            }
            Extends::Path(p) => {
                if kind == TwinKind::Base {
                    bail!("a base template can only extend other templates");
                }
                if !PathBuf::from(&p).join(twin::MANIFEST).exists() {
                    bail!("`{p}` is not a twin source (no {})", twin::MANIFEST);
                }
                // `path:` is resolved relative to the new twin's directory, not the shell's.
                extends.push(format!(
                    "path:{}",
                    relative_to(&dir, Path::new(&p))?.display()
                ));
            }
        }
    }
    twin::create(
        &dir,
        &twin::NewTwin {
            id: args.id.clone(),
            kind,
            display_name: args.name,
            extends,
        },
    )?;
    twin::TwinSource::load(&dir)
        .map_err(|e| anyhow::anyhow!("created source does not load (bug):\n{e}"))?;
    println!("Created twin source `{}` in {}", args.id, dir.display());
    if kind == TwinKind::Person {
        println!(
            "Next: aipk ingest <export> --twin {0}   then   aipk extract --twin {0}",
            dir.display()
        );
    }
    Ok(())
}

/// `target` expressed relative to directory `from` (which may not exist yet).
fn relative_to(from: &Path, target: &Path) -> Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    let abs = |p: &Path| -> PathBuf {
        let mut out = PathBuf::new();
        for c in cwd.join(p).components() {
            match c {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other),
            }
        }
        out
    };
    let (from, target) = (abs(from), abs(target));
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
    Ok(rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative_to(Path::new("acme"), Path::new("./ivan")).unwrap(),
            PathBuf::from("../ivan")
        );
        assert_eq!(
            relative_to(Path::new("a/b"), Path::new("a/c/d")).unwrap(),
            PathBuf::from("../c/d")
        );
        assert_eq!(
            relative_to(Path::new("x"), Path::new("x/base")).unwrap(),
            PathBuf::from("base")
        );
    }
}
