//! `aipk migrate old.aipk [-o dir] [--id id] [--kind company|person|base]` (E1-08).

use aipk_core::model::TwinKind;
use anyhow::{Context, Result};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {
    /// The v1 package
    package: PathBuf,
    /// Where to write the v2 source (default: `<id>/` next to the current directory)
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Twin id (default: from the v1 package name)
    #[arg(long)]
    id: Option<String>,
    /// base | company | person. v1 had no consent, so a person twin needs `aipk consent sign` after
    #[arg(long, default_value = "company")]
    kind: String,
}

pub fn run(a: Args) -> Result<()> {
    let kind = match a.kind.as_str() {
        "base" => TwinKind::Base,
        "company" => TwinKind::Company,
        "person" => TwinKind::Person,
        k => anyhow::bail!("unknown kind `{k}`: base | company | person"),
    };
    let bytes =
        std::fs::read(&a.package).with_context(|| format!("read {}", a.package.display()))?;
    let id_guess = a.id.clone();
    let tmp_out = a.out.clone();
    let out = match tmp_out {
        Some(o) => o,
        None => {
            // the id is known only after parsing: migrate into a temp dir name first
            let pkg = aipk_core::format::parse_bytes(bytes.clone())?;
            let name = pkg
                .meta()
                .ok()
                .and_then(|m| m.get("package")?.get("name")?.as_str().map(str::to_string))
                .unwrap_or(pkg.name);
            PathBuf::from(
                id_guess
                    .clone()
                    .unwrap_or_else(|| aipk_core::migrate::slug(&name)),
            )
        }
    };
    let r = aipk_core::migrate::migrate(bytes, &out, id_guess.as_deref(), kind)?;
    println!("Перенесено в {}/ (двойник `{}`):", out.display(), r.id);
    println!("  знаний-фактов:   {}", r.facts);
    println!("  запретов:        {}", r.prohibitions);
    println!("  границ знаний:   {}", r.boundaries);
    println!("  источников:      {}", r.sources);
    if r.skipped_claims > 0 {
        println!(
            "  пропущено устаревших или пустых знаний: {}",
            r.skipped_claims
        );
    }
    if !r.not_migrated.is_empty() {
        println!("\nНе перенесено:");
        for n in &r.not_migrated {
            println!("  · {n}");
        }
    }
    println!(
        "\nДальше: `aipk lint {0}` (у знаний v1 нет тем и причин), затем `aipk build {0}`.",
        out.display()
    );
    if kind == TwinKind::Person {
        println!(
            "Это двойник человека: до сборки нужно согласие — `aipk consent sign {}`.",
            out.display()
        );
    }
    Ok(())
}
