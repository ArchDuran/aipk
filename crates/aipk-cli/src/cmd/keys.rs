//! `aipk keys …` — signing keys and trusted publishers (E1-06).

use aipk_core::trust::{self, SigningKey, TrustFile};
use anyhow::{bail, Context, Result};
use std::path::Path;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// Create a signing key in ~/.aipk/keys
    Gen {
        #[arg(default_value = trust::DEFAULT_KEY)]
        name: String,
        /// Replace an existing key (packages signed with the old one stop being yours)
        #[arg(long)]
        force: bool,
    },
    /// Your keys and the publishers you trust
    List,
    /// Print a public key to give to the people who load your packages
    ExportPub {
        #[arg(default_value = trust::DEFAULT_KEY)]
        name: String,
    },
    /// Trust a publisher: a hex public key, a .pub file, or the signer of an .aipk package
    Trust {
        key: String,
        /// A name to remember the publisher by
        #[arg(long)]
        name: Option<String>,
    },
    /// Stop trusting a publisher (by name, fingerprint or hex key)
    Untrust { what: String },
}

/// The key to sign with: `--key` (name or .pem path) or the default key, created on first use.
pub fn signing_key(name: Option<&str>) -> Result<SigningKey> {
    match name {
        Some(n) => trust::load_key(n).with_context(|| format!("signing key `{n}`")),
        None => {
            let (key, created) = trust::default_key()?;
            if created {
                eprintln!(
                    "Created your signing key {} ({}).\nPackages you build are signed with it; give \
                     `aipk keys export-pub` to those who load them outside your repositories.",
                    trust::keys_dir().join("default.pem").display(),
                    trust::fingerprint(key.verifying_key().as_bytes())
                );
            }
            Ok(key)
        }
    }
}

pub fn run(a: Args) -> Result<()> {
    match a.cmd {
        Cmd::Gen { name, force } => {
            let k = trust::generate_key(&name, force)?;
            println!(
                "Created key `{}` {} in {}",
                k.name,
                trust::fingerprint(&k.public_key),
                trust::keys_dir().display()
            );
        }
        Cmd::List => {
            let keys = trust::list_keys()?;
            if keys.is_empty() {
                println!("No keys yet (the first `aipk build` creates one, or `aipk keys gen`).");
            }
            for k in keys {
                println!(
                    "own      {:<12} {}{}",
                    k.name,
                    trust::fingerprint(&k.public_key),
                    if k.has_private { "" } else { "  (public only)" }
                );
            }
            let tf = TrustFile::read(&trust::user_trust_path())?;
            for k in tf.keys {
                let fp = trust::parse_public_key(&k.public_key)
                    .map(|b| trust::fingerprint(&b))
                    .unwrap_or_else(|_| "invalid key".into());
                println!("trusted  {:<12} {fp}", k.name);
            }
        }
        Cmd::ExportPub { name } => {
            let k = trust::list_keys()?
                .into_iter()
                .find(|k| k.name == name)
                .with_context(|| format!("no key `{name}` (aipk keys list)"))?;
            print!("{}", trust::public_pem(&k.public_key));
        }
        Cmd::Trust { key, name } => {
            let p = Path::new(&key);
            let (pk, default_name) = if p.extension().is_some_and(|e| e == "aipk") {
                let pkg = aipk_core::package::read_file(p)?;
                let Some(s) = trust::verify(&pkg)? else {
                    bail!(
                        "{} is not signed: there is no publisher to trust",
                        p.display()
                    )
                };
                (s.public_key, pkg.name)
            } else if p.is_file() {
                let pk = trust::parse_public_key(&std::fs::read_to_string(p)?)?;
                let stem = p
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                (pk, stem)
            } else {
                (trust::parse_public_key(&key)?, "publisher".into())
            };
            let path = trust::user_trust_path();
            let mut tf = TrustFile::read(&path)?;
            let name = name.unwrap_or(default_name);
            if tf.add(&name, &pk) {
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(&path, tf.to_toml())?;
                println!("Trusted `{name}` {}", trust::fingerprint(&pk));
            } else {
                println!("Already trusted: {}", trust::fingerprint(&pk));
            }
        }
        Cmd::Untrust { what } => {
            let path = trust::user_trust_path();
            let mut tf = TrustFile::read(&path)?;
            match tf.remove(&what) {
                0 => bail!("`{what}` is not in {}", path.display()),
                n => {
                    std::fs::write(&path, tf.to_toml())?;
                    println!("Removed {n} key(s) from {}", path.display());
                }
            }
        }
    }
    Ok(())
}
