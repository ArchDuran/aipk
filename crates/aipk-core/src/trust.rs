//! Package signatures, signing keys and trust (docs/v2/ARCHITECTURE.md §6, §9.5, E1-06).
//!
//! **Signature.** The `SIGN` section (always last) holds the publisher's Ed25519 public key, a
//! table `tag → sha256(tag ‖ flags ‖ stored bytes)` of every other section, and a signature over
//! `DOMAIN ‖ header ‖ table`. The header is signed too (name, time, section count, flags).
//! A reader checks the signature over the table and then the digest of each section it actually
//! read: the hook reads `META + GRDS + PLCY` from a 20 MB package and still verifies everything
//! it uses, without hashing the vectors (E4-07 budget, D-020). A changed byte anywhere is caught
//! by whoever reads that section.
//!
//! **Trust.** A valid signature proves the bytes are what some key signed; trust says whose key
//! is acceptable. Trusted keys: the user's own keys (`~/.aipk/keys/*.pub`), the user's store
//! `~/.aipk/trust.toml`, and the repository's `.aipk/trust.toml` next to the package (written by
//! `aipk attach`, committed with the package). An unsigned package is refused unless
//! `AIPK_ALLOW_UNSIGNED=1` or `--allow-unsigned` (demos, tests).

use crate::package::{self, Package, Section, SIGN};
use anyhow::{bail, Context, Result};
pub use ed25519_dalek::SigningKey;
use ed25519_dalek::{Signer as _, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Signature format marker: "AIPK signature v2, Ed25519".
const MAGIC: &[u8; 4] = b"AS2E";
const DOMAIN: &[u8] = b"aipk-package-signature-v2\0";
const ENTRY: usize = 4 + 32;
const FIXED: usize = 4 + 32 + 64 + 4;
/// Name of the trust file (user store and repository).
pub const TRUST_FILE: &str = "trust.toml";
/// Name of the key used when none is given.
pub const DEFAULT_KEY: &str = "default";

/// `~/.aipk` (or `$AIPK_HOME`).
pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("AIPK_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    let base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(".aipk")
}

pub fn keys_dir() -> PathBuf {
    home().join("keys")
}

/// Short form for people: `SHA256:ab12:…` (same as v1).
pub fn fingerprint(public_key: &[u8; 32]) -> String {
    format!("SHA256:{}", crate::sign::fingerprint(public_key))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Result<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        bail!("odd number of hex digits");
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).context("not hex"))
        .collect()
}

fn digest(s: &Section) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(s.tag.as_bytes());
    h.update(s.flags.to_le_bytes());
    h.update(&s.data);
    h.finalize().into()
}

fn message(header: &[u8], table: &[u8]) -> Vec<u8> {
    [DOMAIN, header, table].concat()
}

/// Who signed a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signer {
    pub public_key: [u8; 32],
    pub fingerprint: String,
}

/// Signs package bytes (an existing signature is replaced).
pub fn sign(bytes: &[u8], key: &SigningKey) -> Result<Vec<u8>> {
    let pkg = package::read_bytes(bytes)?;
    let sections: Vec<&Section> = pkg.sections.iter().filter(|s| s.tag != SIGN).collect();
    let flags = pkg.flags | package::PKG_FLAG_SIGNED;
    let header =
        package::header_bytes(&pkg.name, pkg.created_at, sections.len() as u32 + 1, flags)?;
    let mut table = Vec::with_capacity(sections.len() * ENTRY);
    for s in &sections {
        table.extend_from_slice(s.tag.as_bytes());
        table.extend_from_slice(&digest(s));
    }
    let sig = key.sign(&message(&header, &table));
    let mut data = Vec::with_capacity(FIXED + table.len());
    data.extend_from_slice(MAGIC);
    data.extend_from_slice(key.verifying_key().as_bytes());
    data.extend_from_slice(&sig.to_bytes());
    data.extend_from_slice(&(sections.len() as u32).to_le_bytes());
    data.extend_from_slice(&table);

    let mut out = header.to_vec();
    for s in sections.iter().copied().chain(std::iter::once(&Section {
        tag: SIGN.into(),
        flags: 0,
        data,
    })) {
        out.extend_from_slice(s.tag.as_bytes());
        out.extend_from_slice(&s.flags.to_le_bytes());
        out.extend_from_slice(&(s.data.len() as u64).to_le_bytes());
        out.extend_from_slice(&s.data);
    }
    Ok(out)
}

/// Checks the signature of a whole or partially read package (the read must include `SIGN`).
/// `Ok(None)`: the package is not signed.
pub fn verify(pkg: &Package) -> Result<Option<Signer>> {
    let Some(sign) = pkg.section(SIGN) else {
        if pkg.flags & package::PKG_FLAG_SIGNED != 0 {
            bail!("the package says it is signed, but its signature is missing: it was cut or changed");
        }
        return Ok(None);
    };
    let d = &sign.data;
    if d.len() < FIXED || &d[..4] != MAGIC {
        bail!("the package signature is not in the aipk v2 format");
    }
    let public_key: [u8; 32] = d[4..36].try_into().unwrap();
    let sig = ed25519_dalek::Signature::from_bytes(&d[36..100].try_into().unwrap());
    let n = u32::from_le_bytes(d[100..104].try_into().unwrap()) as usize;
    let table = &d[FIXED..];
    if table.len() != n * ENTRY || n + 1 != pkg.section_count as usize {
        bail!("the package was changed after signing: the list of sections does not match");
    }
    let header = &pkg.header;
    let vk = VerifyingKey::from_bytes(&public_key)
        .map_err(|e| anyhow::anyhow!("bad public key in the signature: {e}"))?;
    vk.verify(&message(header, table), &sig).map_err(|_| {
        anyhow::anyhow!("the package was changed after signing: the signature does not match")
    })?;
    for s in pkg.sections.iter().filter(|s| s.tag != SIGN) {
        let entry = table
            .chunks(ENTRY)
            .find(|e| &e[..4] == s.tag.as_bytes())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "the package was changed after signing: section {} was added",
                    s.tag
                )
            })?;
        if entry[4..] != digest(s) {
            bail!(
                "the package was changed after signing: section {} does not match its signature",
                s.tag
            );
        }
    }
    Ok(Some(Signer {
        public_key,
        fingerprint: fingerprint(&public_key),
    }))
}

// ── keys ─────────────────────────────────────────────────────────────────────

/// A key in the user's key directory.
#[derive(Debug, Clone)]
pub struct KeyInfo {
    pub name: String,
    pub public_key: [u8; 32],
    pub has_private: bool,
}

fn pem(label: &str, data: &[u8]) -> String {
    use std::fmt::Write;
    let b = b64(data);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b.as_bytes().chunks(64) {
        let _ = writeln!(out, "{}", std::str::from_utf8(chunk).unwrap());
    }
    let _ = writeln!(out, "-----END {label}-----");
    out
}

fn b64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i <= c.len() {
                T[((n >> shift) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

fn check_key_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("key name `{name}` must be letters, digits, `-` or `_`");
    }
    Ok(())
}

/// Creates a key pair `~/.aipk/keys/<name>.pem|.pub`.
pub fn generate_key(name: &str, force: bool) -> Result<KeyInfo> {
    check_key_name(name)?;
    let dir = keys_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let private = dir.join(format!("{name}.pem"));
    if private.exists() && !force {
        bail!(
            "key `{name}` already exists ({}); use --force to replace it",
            private.display()
        );
    }
    let key = SigningKey::generate(&mut rand::rngs::OsRng);
    write_private(&private, &pem("AIPK PRIVATE KEY", key.as_bytes()))?;
    std::fs::write(
        dir.join(format!("{name}.pub")),
        pem("AIPK PUBLIC KEY", key.verifying_key().as_bytes()),
    )?;
    Ok(KeyInfo {
        name: name.into(),
        public_key: *key.verifying_key().as_bytes(),
        has_private: true,
    })
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("write {}", path.display()))?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("write {}", path.display()))
}

/// A key by name (in the key directory) or by path to a `.pem` file.
pub fn load_key(name_or_path: &str) -> Result<SigningKey> {
    let p = Path::new(name_or_path);
    let path = if p.extension().is_some_and(|e| e == "pem") || p.components().count() > 1 {
        p.to_path_buf()
    } else {
        keys_dir().join(format!("{name_or_path}.pem"))
    };
    crate::sign::load_signing_key(&path)
}

/// The default signing key, created on first use (the senior should not have to think about
/// keys before the first build). Returns whether it was just created.
pub fn default_key() -> Result<(SigningKey, bool)> {
    let path = keys_dir().join(format!("{DEFAULT_KEY}.pem"));
    if path.exists() {
        return Ok((crate::sign::load_signing_key(&path)?, false));
    }
    generate_key(DEFAULT_KEY, false)?;
    Ok((crate::sign::load_signing_key(&path)?, true))
}

/// Parses a public key: 64 hex digits or the contents of a `.pub` file.
pub fn parse_public_key(text: &str) -> Result<[u8; 32]> {
    let t = text.trim();
    let raw = if t.starts_with("-----BEGIN") {
        let body: String = t
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect::<Vec<_>>()
            .join("");
        unb64(&body)?
    } else {
        unhex(t)?
    };
    raw.try_into()
        .map_err(|_| anyhow::anyhow!("a public key is 32 bytes"))
}

fn unb64(s: &str) -> Result<Vec<u8>> {
    let val = |c: u8| -> Result<u32> {
        Ok(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => bail!("not base64"),
        } as u32)
    };
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    for c in bytes.chunks(4) {
        let pad = c.iter().filter(|&&b| b == b'=').count();
        let mut n = 0u32;
        for &b in c {
            n = n << 6 | if b == b'=' { 0 } else { val(b)? };
        }
        n <<= 6 * (4 - c.len() as u32);
        let got = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&got[..3 - pad]);
    }
    Ok(out)
}

/// The user's keys.
pub fn list_keys() -> Result<Vec<KeyInfo>> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(keys_dir()) else {
        return Ok(out);
    };
    let mut entries: Vec<PathBuf> = dir.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.extension().is_none_or(|e| e != "pub") {
            continue;
        }
        let name = p.file_stem().unwrap().to_string_lossy().into_owned();
        let public_key = parse_public_key(&std::fs::read_to_string(&p)?)
            .with_context(|| p.display().to_string())?;
        out.push(KeyInfo {
            has_private: p.with_extension("pem").exists(),
            name,
            public_key,
        });
    }
    Ok(out)
}

/// `.pub` text of a key, for `aipk keys export-pub`.
pub fn public_pem(public_key: &[u8; 32]) -> String {
    pem("AIPK PUBLIC KEY", public_key)
}

// ── trust ────────────────────────────────────────────────────────────────────

/// One trusted key in a `trust.toml`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrustedKey {
    pub name: String,
    /// 64 hex digits.
    pub public_key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrustFile {
    #[serde(default, rename = "key")]
    pub keys: Vec<TrustedKey>,
}

impl TrustFile {
    pub fn read(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(t) => toml::from_str(&t).with_context(|| path.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| path.display().to_string()),
        }
    }

    pub fn to_toml(&self) -> String {
        format!(
            "# Publishers whose aipk packages are trusted here (aipk keys trust / aipk attach).\n{}",
            toml::to_string(self).unwrap_or_default()
        )
    }

    /// Adds a key; `false` if it was already there.
    pub fn add(&mut self, name: &str, public_key: &[u8; 32]) -> bool {
        let h = hex(public_key);
        if self.keys.iter().any(|k| k.public_key == h) {
            return false;
        }
        self.keys.push(TrustedKey {
            name: name.into(),
            public_key: h,
        });
        true
    }

    /// Removes keys by name, hex key or fingerprint; returns how many were removed.
    pub fn remove(&mut self, what: &str) -> usize {
        let before = self.keys.len();
        self.keys.retain(|k| {
            let fp = parse_public_key(&k.public_key)
                .map(|b| fingerprint(&b))
                .unwrap_or_default();
            k.name != what && k.public_key != what && fp != what
        });
        before - self.keys.len()
    }
}

/// The user's trust store.
pub fn user_trust_path() -> PathBuf {
    home().join(TRUST_FILE)
}

/// What a loader accepts.
#[derive(Debug, Clone, Default)]
pub struct Trust {
    pub allow_unsigned: bool,
    /// (public key, where the trust comes from)
    pub keys: Vec<([u8; 32], String)>,
}

impl Trust {
    /// Accept anything, signed or not (tests, `--allow-unsigned`).
    pub fn any() -> Self {
        Self {
            allow_unsigned: true,
            keys: Vec::new(),
        }
    }

    /// Trust for loading the package at `pkg`: own keys, the user's store, the `trust.toml`
    /// next to the package, and `AIPK_ALLOW_UNSIGNED`.
    pub fn for_package(pkg: &Path) -> Self {
        let mut t = Trust {
            allow_unsigned: std::env::var("AIPK_ALLOW_UNSIGNED").is_ok_and(|v| v == "1"),
            keys: Vec::new(),
        };
        for k in list_keys().unwrap_or_default() {
            t.keys
                .push((k.public_key, format!("your key `{}`", k.name)));
        }
        let mut files = vec![user_trust_path()];
        if let Some(dir) = pkg.parent() {
            files.push(dir.join(TRUST_FILE));
        }
        for f in files {
            if let Ok(tf) = TrustFile::read(&f) {
                for k in tf.keys {
                    if let Ok(pk) = parse_public_key(&k.public_key) {
                        t.keys.push((pk, format!("{} in {}", k.name, f.display())));
                    }
                }
            }
        }
        t
    }

    /// Signature, then trust. `Ok(None)`: unsigned and allowed.
    pub fn check(&self, pkg: &Package) -> Result<Option<Signer>> {
        let Some(signer) = verify(pkg)? else {
            if self.allow_unsigned {
                return Ok(None);
            }
            bail!(
                "package `{}` is not signed; rebuild it with `aipk build` (it signs), or run with \
                 --allow-unsigned / AIPK_ALLOW_UNSIGNED=1 for a demo",
                pkg.name
            );
        };
        if self.allow_unsigned || self.keys.iter().any(|(k, _)| *k == signer.public_key) {
            return Ok(Some(signer));
        }
        bail!(
            "package `{}` is signed by an unknown key {}; if you trust its publisher: \
             aipk keys trust {}",
            pkg.name,
            signer.fingerprint,
            hex(&signer.public_key)
        );
    }
}

/// A package that failed the signature or trust check (as opposed to a missing or broken file).
#[derive(Debug)]
pub struct Untrusted(pub String);

impl std::fmt::Display for Untrusted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Untrusted {}

/// Reads a package (or only `wanted` sections, plus `SIGN`) and checks it against `trust`.
/// A failed check is an [`Untrusted`] error.
pub fn open(
    path: &Path,
    wanted: Option<&[&str]>,
    trust: &Trust,
) -> Result<(Package, Option<Signer>)> {
    let pkg = match wanted {
        None => package::read_file(path)?,
        Some(w) => {
            let mut w = w.to_vec();
            if !w.contains(&SIGN) {
                w.push(SIGN);
            }
            package::read_sections(path, &w)?
        }
    };
    let signer = trust.check(&pkg).map_err(|e| {
        anyhow::Error::new(Untrusted(format!(
            "refusing to load {}: {e:#}",
            path.display()
        )))
    })?;
    Ok((pkg, signer))
}

pub fn public_key_hex(public_key: &[u8; 32]) -> String {
    hex(public_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{PackageWriter, CLMS, GRDS, META, PLCY, VECS};

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn sample() -> Vec<u8> {
        let mut w = PackageWriter::new("ivan", 1_765_000_000);
        w.add(META, b"[twin]\nid = \"ivan\"\n").unwrap();
        w.add(GRDS, b"[]").unwrap();
        w.add(PLCY, b"{}").unwrap();
        w.add(CLMS, "{\"id\":\"clm_1\"}\n".repeat(50).as_bytes())
            .unwrap();
        w.add(VECS, &[9u8; 4096]).unwrap();
        w.to_bytes().unwrap()
    }

    fn trusting(k: &SigningKey) -> Trust {
        Trust {
            allow_unsigned: false,
            keys: vec![(*k.verifying_key().as_bytes(), "test".into())],
        }
    }

    #[test]
    fn signed_package_verifies_whole_and_partial() {
        let signed = sign(&sample(), &key()).unwrap();
        let pkg = package::read_bytes(&signed).unwrap();
        assert_eq!(pkg.sections.last().unwrap().tag, SIGN);
        let s = verify(&pkg).unwrap().unwrap();
        assert!(s.fingerprint.starts_with("SHA256:"));

        let dir = std::env::temp_dir().join(format!("aipk-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ivan.aipk");
        std::fs::write(&path, &signed).unwrap();
        let (p, signer) = open(&path, Some(&[META, GRDS, PLCY]), &trusting(&key())).unwrap();
        assert_eq!(signer.unwrap().public_key, s.public_key);
        assert!(p.section(CLMS).is_none());
        // re-signing replaces the old signature
        let again = sign(&signed, &key()).unwrap();
        assert_eq!(again, signed);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn any_changed_byte_is_refused() {
        let signed = sign(&sample(), &key()).unwrap();
        let t = trusting(&key());
        // every byte except the signature's own reserved space: flip and expect a refusal
        let mut refused = 0;
        for i in (0..signed.len()).step_by(37) {
            let mut b = signed.clone();
            b[i] ^= 0x20;
            let ok = package::read_bytes(&b)
                .ok()
                .is_some_and(|p| t.check(&p).is_ok());
            assert!(!ok, "byte {i} changed but the package still loads");
            refused += 1;
        }
        assert!(refused > 100);
        let mut b = signed.clone();
        let at = b.len() - (16 + 104 + 5 * 36) - 100; // inside VECS, before SIGN
        b[at] ^= 1;
        let err = t.check(&package::read_bytes(&b).unwrap()).unwrap_err();
        assert!(err.to_string().contains("VECS"), "{err}");
    }

    #[test]
    fn unsigned_and_unknown_keys_are_refused_with_advice() {
        let pkg = package::read_bytes(&sample()).unwrap();
        let err = trusting(&key()).check(&pkg).unwrap_err().to_string();
        assert!(
            err.contains("not signed") && err.contains("--allow-unsigned"),
            "{err}"
        );
        assert!(Trust::any().check(&pkg).unwrap().is_none());

        let other = SigningKey::from_bytes(&[8u8; 32]);
        let signed = package::read_bytes(&sign(&sample(), &other).unwrap()).unwrap();
        let err = trusting(&key()).check(&signed).unwrap_err().to_string();
        assert!(
            err.contains("unknown key") && err.contains("aipk keys trust"),
            "{err}"
        );
    }

    #[test]
    fn cut_signature_is_noticed() {
        let signed = sign(&sample(), &key()).unwrap();
        let pkg = package::read_bytes(&signed).unwrap();
        let mut w = PackageWriter::new(&pkg.name, pkg.created_at);
        for s in pkg.sections.iter().filter(|s| s.tag != SIGN) {
            w.add_with(
                &s.tag,
                &s.content().unwrap(),
                s.flags & package::FLAG_GZIP != 0,
            )
            .unwrap();
        }
        let mut bytes = w.to_bytes().unwrap();
        bytes[84..88].copy_from_slice(&package::PKG_FLAG_SIGNED.to_le_bytes());
        let err = Trust::any()
            .check(&package::read_bytes(&bytes).unwrap())
            .unwrap_err();
        assert!(err.to_string().contains("signature is missing"));
    }

    #[test]
    fn trust_file_round_trip_and_keys() {
        let mut tf = TrustFile::default();
        let pk = *key().verifying_key().as_bytes();
        assert!(tf.add("ivan", &pk));
        assert!(!tf.add("again", &pk));
        let back: TrustFile = toml::from_str(&tf.to_toml()).unwrap();
        assert_eq!(back, tf);
        assert_eq!(parse_public_key(&public_pem(&pk)).unwrap(), pk);
        assert_eq!(parse_public_key(&hex(&pk)).unwrap(), pk);
        assert_eq!(tf.remove(&fingerprint(&pk)), 1);
    }
}
