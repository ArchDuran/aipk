//! `aipk consent sign|show|revoke` (E7-06).

use aipk_core::consent;
use anyhow::{bail, Result};
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: Cmd,
    /// Twin source directory
    #[arg(long, global = true, default_value = ".")]
    dir: PathBuf,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// Show the text and sign it with your key (the senior does this)
    Sign {
        /// Your name as it should appear in the consent (default: owner.name of aipk.toml)
        #[arg(long)]
        name: Option<String>,
        /// Days until the personal layer switches off (default: lifecycle.expires_after_days)
        #[arg(long)]
        days: Option<u32>,
        /// Signing key (default: your `default` key)
        #[arg(long)]
        key: Option<String>,
        /// Do not ask for confirmation (you have read the text: `aipk consent show --text`)
        #[arg(long)]
        yes: bool,
    },
    /// Is there valid consent, and until when
    Show {
        /// Print the full signed text
        #[arg(long)]
        text: bool,
    },
    /// Revoke the consent: nothing can be built any more; packages stop at their expiry
    Revoke {
        #[arg(long, default_value = "")]
        reason: String,
        #[arg(long)]
        key: Option<String>,
    },
}

pub fn run(a: Args) -> Result<()> {
    let src = aipk_core::twin::TwinSource::load(&a.dir).map_err(|e| anyhow::anyhow!("{e}"))?;
    let m = &src.manifest;
    if m.twin.kind != aipk_core::model::TwinKind::Person {
        bail!(
            "only a person twin needs consent; `{}` is {:?}",
            m.twin.id,
            m.twin.kind
        );
    }
    match a.cmd {
        Cmd::Sign {
            name,
            days,
            key,
            yes,
        } => {
            let name = name
                .or_else(|| m.owner.as_ref().map(|o| o.name.clone()))
                .unwrap_or_else(|| m.twin.display_name.clone());
            let days = days.unwrap_or(m.lifecycle.expires_after_days);
            println!("{}", consent::text(&name, &m.twin.id, days));
            if !yes {
                if !std::io::stdin().is_terminal() {
                    bail!("read the text above and run again with --yes, or run in a terminal");
                }
                print!("Подписать? Введите «да» / Sign? Type “yes”: ");
                std::io::stdout().flush().ok();
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                let l = line.trim().to_lowercase();
                if l != "да" && l != "yes" {
                    bail!("not signed");
                }
            }
            let key = crate::cmd::keys::signing_key(key.as_deref())?;
            let c = consent::sign(&a.dir, &m.twin.id, &name, days, &key)?;
            println!(
                "Signed: consent/{} — valid until {}. Commit it with the twin source.",
                consent::FILE,
                c.expires_at
            );
        }
        Cmd::Show { text } => {
            println!("{}: {}", m.twin.id, consent::status(&a.dir));
            if text {
                if let Some(c) = consent::read(&a.dir)? {
                    println!("\n{}", c.text);
                }
            }
        }
        Cmd::Revoke { reason, key } => {
            let key = crate::cmd::keys::signing_key(key.as_deref())?;
            consent::revoke(&a.dir, &key, &reason)?;
            println!(
                "Revoked. New packages of `{}` cannot be built. Packages already attached stop working at their consent's expiry; to stop them now, detach the twin from the repositories (aipk detach {}).",
                m.twin.id, m.twin.id
            );
        }
    }
    Ok(())
}
