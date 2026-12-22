//! The senior's consent (docs/v2/ARCHITECTURE.md §9.5, E7-06).
//!
//! `aipk consent sign` shows the text, asks for an explicit yes and writes
//! `consent/consent.json`, signed with the senior's key. `aipk build` refuses a person twin
//! without valid consent (signature, twin id, not expired, not revoked) and copies it into the
//! `CNST` section. At load time a package whose consent has expired loses its person layer —
//! base and company knowledge keep working — and says so. `aipk consent revoke` writes
//! `consent/revoked.json`: nothing can be built after it; packages already handed out stop at
//! `expires_at` (stage 2 revokes instantly through the server).
//!
//! The text is a placeholder until the lawyer's version (E12-05).

use crate::trust::{self, SigningKey};
use anyhow::{bail, Context, Result};
use ed25519_dalek::{Signer, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE: &str = "consent.json";
pub const REVOKED: &str = "revoked.json";
/// Version of the consent text; a new text needs a new signature.
pub const TEXT_VERSION: &str = "draft-2026-12-en";

/// The text shown before signing. `{name}`, `{twin}`, `{days}` are filled in.
pub fn text(name: &str, twin: &str, days: u32) -> String {
    format!(
        "CONSENT TO BUILD A DIGITAL TWIN (draft {TEXT_VERSION}; the final text comes from the lawyer)\n\
         \n\
         I, {name}, allow the digital twin \"{twin}\" to be built from my work materials.\n\
         \n\
         1. What is collected: exports of work chats and mail that I chose and passed to aipk ingest myself.\n\
            Secrets and personal data are cut out automatically; I review every item before it is published.\n\
         2. What goes into the package: only knowledge I approved in review, with source quotes, and a\n\
            description of how I communicate (the personal layer). Raw messages never leave my computer.\n\
         3. Where it is used: in my team's agent tools (Claude Code, Codex and others); the twin always\n\
            says it is a twin and does not pass itself off as me.\n\
         4. Term: {days} days from signing. After that the personal layer switches itself off; the company's\n\
            base knowledge keeps working.\n\
         5. Withdrawal: `aipk consent revoke` at any time. After that no new packages are built, and the ones\n\
            already handed out stop working when they expire (with a team server, at once).\n"
    )
}

/// The signed consent (`consent/consent.json`, and `CNST` in a package).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Consent {
    pub twin: String,
    pub name: String,
    pub text_version: String,
    pub text: String,
    /// RFC 3339.
    pub signed_at: String,
    /// RFC 3339: the person layer switches off after this moment.
    pub expires_at: String,
    /// Hex Ed25519 public key of the signer.
    pub public_key: String,
    /// Hex signature over the JSON of every other field.
    #[serde(default)]
    pub signature: String,
}

impl Consent {
    fn payload(&self) -> Result<Vec<u8>> {
        let mut c = self.clone();
        c.signature.clear();
        Ok(serde_json::to_vec(&c)?)
    }

    pub fn sign(mut self, key: &SigningKey) -> Result<Self> {
        self.public_key = trust::public_key_hex(key.verifying_key().as_bytes());
        let sig = key.sign(&self.payload()?);
        self.signature = sig.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
        Ok(self)
    }

    /// Signature valid?
    pub fn check_signature(&self) -> Result<()> {
        let pk = trust::parse_public_key(&self.public_key).context("consent public key")?;
        let raw: Vec<u8> = (0..self.signature.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(self.signature.get(i..i + 2).unwrap_or("zz"), 16))
            .collect::<Result<_, _>>()
            .map_err(|_| anyhow::anyhow!("the consent signature is not hex"))?;
        let sig = ed25519_dalek::Signature::from_slice(&raw)
            .map_err(|_| anyhow::anyhow!("the consent signature is malformed"))?;
        VerifyingKey::from_bytes(&pk)?
            .verify(&self.payload()?, &sig)
            .map_err(|_| anyhow::anyhow!("the consent was changed after it was signed"))
    }

    pub fn expires(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        chrono::DateTime::parse_from_rfc3339(&self.expires_at)
            .ok()
            .map(|d| d.with_timezone(&chrono::Utc))
    }

    pub fn expired_at(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.expires().is_none_or(|e| e <= now)
    }
}

/// `consent/` of a twin source.
pub fn dir(root: &Path) -> PathBuf {
    root.join(crate::twin::CONSENT_DIR)
}

/// The consent of a source, if any (not checked).
pub fn read(root: &Path) -> Result<Option<Consent>> {
    match std::fs::read_to_string(dir(root).join(FILE)) {
        Ok(t) => Ok(Some(
            serde_json::from_str(&t).context("consent/consent.json")?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn revoked(root: &Path) -> bool {
    dir(root).join(REVOKED).exists()
}

/// The consent if it allows building `twin` now; otherwise why not.
pub fn valid(root: &Path, twin: &str, now: chrono::DateTime<chrono::Utc>) -> Result<Consent> {
    if revoked(root) {
        bail!("consent was revoked (consent/{REVOKED}); a new `aipk consent sign` is needed");
    }
    let c = read(root)?
        .ok_or_else(|| anyhow::anyhow!("no consent: the senior runs `aipk consent sign` first"))?;
    c.check_signature()?;
    if c.twin != twin {
        bail!("the consent is for `{}`, not `{twin}`", c.twin);
    }
    if c.expired_at(now) {
        bail!(
            "the consent expired at {}; sign it again (`aipk consent sign`)",
            c.expires_at
        );
    }
    Ok(c)
}

/// One line for `aipk info` / `aipk status`.
pub fn status(root: &Path) -> String {
    let now = chrono::Utc::now();
    if revoked(root) {
        return "REVOKED".into();
    }
    match read(root) {
        Ok(None) => "none — `aipk consent sign` (needed to build)".into(),
        Err(e) => format!("unreadable: {e:#}"),
        Ok(Some(c)) => match c.check_signature() {
            Err(e) => format!("INVALID: {e:#}"),
            Ok(()) if c.expired_at(now) => format!("EXPIRED at {}", c.expires_at),
            Ok(()) => format!("signed by {} until {}", c.name, c.expires_at),
        },
    }
}

/// Signs and writes `consent/consent.json`.
pub fn sign(root: &Path, twin: &str, name: &str, days: u32, key: &SigningKey) -> Result<Consent> {
    let now = chrono::Utc::now();
    let c = Consent {
        twin: twin.into(),
        name: name.into(),
        text_version: TEXT_VERSION.into(),
        text: text(name, twin, days),
        signed_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        expires_at: (now + chrono::Duration::days(days as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        public_key: String::new(),
        signature: String::new(),
    }
    .sign(key)?;
    std::fs::create_dir_all(dir(root))?;
    std::fs::write(
        dir(root).join(FILE),
        serde_json::to_string_pretty(&c)? + "\n",
    )?;
    let _ = std::fs::remove_file(dir(root).join(REVOKED));
    Ok(c)
}

/// Writes `consent/revoked.json`, signed like the consent.
pub fn revoke(root: &Path, key: &SigningKey, reason: &str) -> Result<()> {
    #[derive(Serialize)]
    struct Revoked<'a> {
        revoked_at: String,
        reason: &'a str,
        public_key: String,
        signature: String,
    }
    let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let sig = key.sign(format!("revoke {at} {reason}").as_bytes());
    std::fs::create_dir_all(dir(root))?;
    std::fs::write(
        dir(root).join(REVOKED),
        serde_json::to_string_pretty(&Revoked {
            revoked_at: at,
            reason,
            public_key: trust::public_key_hex(key.verifying_key().as_bytes()),
            signature: sig.to_bytes().iter().map(|b| format!("{b:02x}")).collect(),
        })? + "\n",
    )?;
    Ok(())
}

/// Whether the person layer of a package may be used at `now`: a package without `CNST`
/// (base, company, demo) has no person consent to expire.
pub fn person_layer_active(
    pkg: &crate::package::Package,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<std::result::Result<(), String>> {
    let Some(text) = pkg.text(crate::package::CNST)? else {
        return Ok(Ok(()));
    };
    let c: Consent = serde_json::from_str(&text).context("CNST")?;
    if c.expired_at(now) {
        return Ok(Err(format!(
            "the senior's consent expired at {}: the personal layer is off, only base and company knowledge answer",
            c.expires_at
        )));
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_check_tamper_expire_revoke() {
        let root = std::env::temp_dir().join(format!("aipk-consent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let key = SigningKey::from_bytes(&[5u8; 32]);
        let now = chrono::Utc::now();
        assert!(valid(&root, "ivan", now).is_err());
        let c = sign(&root, "ivan", "Иван Петров", 90, &key).unwrap();
        assert!(c.text.contains("Иван Петров") && c.text.contains("90 days"));
        valid(&root, "ivan", now).unwrap();
        assert!(valid(&root, "petr", now)
            .unwrap_err()
            .to_string()
            .contains("not `petr`"));
        assert!(valid(&root, "ivan", now + chrono::Duration::days(91))
            .unwrap_err()
            .to_string()
            .contains("expired"));

        let path = dir(&root).join(FILE);
        let orig = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            orig.replace("\"expires_at\": \"", "\"expires_at\": \"2"),
        )
        .unwrap();
        assert!(valid(&root, "ivan", now).is_err());
        std::fs::write(&path, &orig).unwrap();

        revoke(&root, &key, "ушёл из компании").unwrap();
        assert!(valid(&root, "ivan", now)
            .unwrap_err()
            .to_string()
            .contains("revoked"));
        assert_eq!(status(&root), "REVOKED");
        std::fs::remove_dir_all(&root).ok();
    }
}
