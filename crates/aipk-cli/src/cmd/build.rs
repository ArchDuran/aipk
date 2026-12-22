//! `aipk build [dir]` — build a twin source into a `.aipk` package (E1-05).

use aipk_core::build::{self, BuildOptions};
use aipk_core::model::Visibility;
use anyhow::{Context, Result};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {
    /// Twin source directory
    #[arg(default_value = ".")]
    pub dir: PathBuf,
    /// Output file (default: ./<id>.aipk)
    #[arg(long, short)]
    pub out: Option<PathBuf>,
    /// Highest visibility to include: public | team | restricted
    #[arg(long, value_enum, default_value_t = Vis::Team)]
    pub visibility: Vis,
    /// Build a person twin without consent; the package is marked as a demo
    #[arg(long)]
    pub no_consent: bool,
    /// Do not write aipk.lock
    #[arg(long)]
    pub no_lock: bool,
    /// Signing key: a name in ~/.aipk/keys or a .pem path (default: `default`, created on first use)
    #[arg(long)]
    pub key: Option<String>,
    /// Do not sign (harnesses refuse unsigned packages unless told otherwise)
    #[arg(long, conflicts_with = "key")]
    pub unsigned: bool,
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Vis {
    Public,
    Team,
    Restricted,
}

pub fn run(args: Args) -> Result<()> {
    let visibility = match args.visibility {
        Vis::Public => Visibility::Public,
        Vis::Team => Visibility::Team,
        Vis::Restricted => Visibility::Restricted,
    };
    let opts = BuildOptions {
        visibility,
        no_consent: args.no_consent,
        write_lock: !args.no_lock,
        sign_with: if args.unsigned {
            None
        } else {
            Some(crate::cmd::keys::signing_key(args.key.as_deref())?)
        },
        ..Default::default()
    };
    let report = build::build(&args.dir, &opts)?;
    let pkg = aipk_core::package::read_bytes(&report.bytes)?;
    let out = args.out.unwrap_or_else(|| build::default_output(&pkg.name));
    std::fs::write(&out, &report.bytes).with_context(|| format!("write {}", out.display()))?;

    let total: usize = report.claims_by_type.values().sum();
    println!(
        "Built {} ({} KiB)",
        out.display(),
        report.bytes.len().div_ceil(1024)
    );
    let list = |m: &std::collections::BTreeMap<String, usize>| {
        m.iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!("  claims   {total}  ({})", list(&report.claims_by_type));
    println!("  layers   {}", list(&report.claims_by_layer));
    println!("  guards   {}", report.guards);
    println!("  sources  {}", report.sources);
    if let Some(s) = aipk_core::trust::verify(&pkg)? {
        println!("  signed   {}", s.fingerprint);
    }
    if report.excluded_status + report.excluded_visibility > 0 {
        println!(
            "  left out {} not approved, {} above visibility `{}`",
            report.excluded_status,
            report.excluded_visibility,
            format!("{:?}", visibility).to_lowercase()
        );
    }
    if !report.lock_changes.is_empty() {
        println!("Parent layers changed since the last build (review before shipping):");
        for c in &report.lock_changes {
            println!("  {c}");
        }
    }
    for w in &report.warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}
