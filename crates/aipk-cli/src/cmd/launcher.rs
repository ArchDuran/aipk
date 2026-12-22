//! The launcher `.aipk/bin/aipk` (docs/v2/ARCHITECTURE.md §8.4, E5-02, decision D-021).
//!
//! `aipk attach --launcher` fetches the release's `SHA256SUMS` and its minisign signature, checks
//! the signature with the release key built into this binary and pins every platform's sha256
//! into the launcher. The launcher downloads the archive for its platform once into
//! `~/.cache/aipk/<version>/`, checks the pinned sha256 and runs the binary; later runs exec the
//! cached binary straight away. `AIPK_BIN` overrides the binary; `AIPK_RELEASE_URL` the mirror.

use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::Path;

/// Release signing key (public half); the secret one signs `SHA256SUMS` in the release workflow.
pub const RELEASE_PUBKEY: &str = include_str!("../../../../release/minisign.pub");
/// Where releases live: `<base>/v<version>/<asset>`.
pub const DEFAULT_BASE: &str = "https://github.com/ArchDuran/aipk/releases/download";
pub const MARK: &str = "aipk-launcher";

/// Release platforms: (name, archive).
pub const PLATFORMS: &[(&str, &str)] = &[
    ("linux-x86_64", "aipk-linux-x86_64.tar.gz"),
    ("linux-aarch64", "aipk-linux-aarch64.tar.gz"),
    ("macos-x86_64", "aipk-macos-x86_64.tar.gz"),
    ("macos-aarch64", "aipk-macos-aarch64.tar.gz"),
    ("windows-x86_64", "aipk-windows-x86_64.zip"),
];

pub fn base() -> String {
    std::env::var("AIPK_RELEASE_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_BASE.to_string())
        .trim_end_matches('/')
        .to_string()
}

fn get(url: &str) -> Result<Vec<u8>> {
    if let Some(p) = url.strip_prefix("file://") {
        return std::fs::read(p).with_context(|| format!("reading {p}"));
    }
    let mut r = ureq::get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?;
    Ok(r.body_mut().with_config().limit(1 << 20).read_to_vec()?)
}

/// Checks a minisign signature of `data` with the release key (or `pubkey`, for tests).
pub fn verify(data: &[u8], sig: &str, pubkey: Option<&str>) -> Result<()> {
    let key = pubkey.unwrap_or(RELEASE_PUBKEY);
    let line = key
        .lines()
        .find(|l| l.starts_with("RW"))
        .context("bad release public key")?;
    let pk =
        minisign_verify::PublicKey::from_base64(line.trim()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let s = minisign_verify::Signature::decode(sig)
        .map_err(|e| anyhow::anyhow!("bad signature file: {e}"))?;
    pk.verify(data, &s, false)
        .map_err(|e| anyhow::anyhow!("signature check failed: {e}"))
}

/// `asset → sha256` from a `SHA256SUMS` text.
pub fn parse_sums(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (h, f) = l.split_once(char::is_whitespace)?;
            let f = f.trim().trim_start_matches('*');
            (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
                .then(|| (f.to_string(), h.to_lowercase()))
        })
        .collect()
}

/// The signed sha256 of every platform's archive for `version`.
pub fn fetch(version: &str, base: &str, pubkey: Option<&str>) -> Result<BTreeMap<String, String>> {
    let dir = format!("{base}/v{version}");
    let sums = get(&format!("{dir}/SHA256SUMS"))
        .with_context(|| format!("release v{version} not found at {dir}; set AIPK_RELEASE_URL or attach without --launcher"))?;
    let sig = get(&format!("{dir}/SHA256SUMS.minisig"))?;
    verify(&sums, &String::from_utf8_lossy(&sig), pubkey).context("SHA256SUMS of the release")?;
    let all = parse_sums(&String::from_utf8_lossy(&sums));
    let mut out = BTreeMap::new();
    for (p, asset) in PLATFORMS {
        if let Some(h) = all.get(*asset) {
            out.insert(p.to_string(), h.clone());
        }
    }
    if out.is_empty() {
        bail!("SHA256SUMS of v{version} lists no aipk archives");
    }
    Ok(out)
}

/// POSIX sh launcher.
pub fn sh(version: &str, base: &str, hashes: &BTreeMap<String, String>) -> String {
    let h = |p: &str| hashes.get(p).cloned().unwrap_or_default();
    format!(
        r#"#!/bin/sh
# {MARK} {version} — written by `aipk attach --launcher`; do not edit (regenerate with attach --update).
# Runs aipk {version}: downloads it once into ~/.cache/aipk/{version}/, checks the sha256 pinned here
# (taken from the release's signed SHA256SUMS), then runs it. AIPK_BIN=/path/to/aipk skips all this.
set -eu
V={version}
if [ -n "${{AIPK_BIN:-}}" ]; then exec "$AIPK_BIN" "$@"; fi
D="${{AIPK_CACHE:-${{XDG_CACHE_HOME:-$HOME/.cache}}/aipk}}/$V"
B="$D/aipk"
if [ -x "$B" ]; then exec "$B" "$@"; fi
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64|Linux-amd64) P=linux-x86_64 H={lx} ;;
  Linux-aarch64|Linux-arm64) P=linux-aarch64 H={la} ;;
  Darwin-x86_64) P=macos-x86_64 H={mx} ;;
  Darwin-arm64|Darwin-aarch64) P=macos-aarch64 H={ma} ;;
  *) echo "aipk: no release build for $(uname -s) $(uname -m); install aipk and set AIPK_BIN" >&2; exit 1 ;;
esac
if [ -z "$H" ]; then echo "aipk: release $V has no build for $P; install aipk and set AIPK_BIN" >&2; exit 1; fi
A="aipk-$P.tar.gz"
U="${{AIPK_RELEASE_URL:-{base}}}/v$V/$A"
manual() {{
  echo "aipk: $1" >&2
  echo "  Without network: download $U on another machine, check" >&2
  echo "  sha256 = $H, unpack and put the binary at $B (or set AIPK_BIN)." >&2
  exit 1
}}
mkdir -p "$D"
# one download at a time: the hook and the MCP server start together
L="$D.lock"
n=0
while ! mkdir "$L" 2>/dev/null; do
  n=$((n + 1))
  if [ "$n" -gt 600 ]; then rm -rf "$L"; n=0; fi
  sleep 0.1 2>/dev/null || sleep 1
  if [ -x "$B" ]; then exec "$B" "$@"; fi
done
T="$D/.tmp.$$"
trap 'rm -rf "$T" "$L"' EXIT INT TERM
mkdir -p "$T"
if [ "${{U#file://}}" != "$U" ]; then
  cp "${{U#file://}}" "$T/$A" 2>/dev/null || manual "cannot read $U"
elif command -v curl >/dev/null 2>&1; then
  curl -fsSL -o "$T/$A" "$U" 2>/dev/null || manual "cannot download $U"
elif command -v wget >/dev/null 2>&1; then
  wget -q -O "$T/$A" "$U" || manual "cannot download $U"
else
  manual "neither curl nor wget is installed"
fi
if command -v sha256sum >/dev/null 2>&1; then S=$(sha256sum "$T/$A" | cut -d' ' -f1)
else S=$(shasum -a 256 "$T/$A" | cut -d' ' -f1); fi
if [ "$S" != "$H" ]; then rm -rf "$T"; echo "aipk: $A does not match the pinned sha256 (got $S); refusing to run it" >&2; exit 1; fi
tar -xzf "$T/$A" -C "$T" aipk
chmod 755 "$T/aipk"
mv -f "$T/aipk" "$B"
rm -rf "$T" "$L"
trap - EXIT INT TERM
exec "$B" "$@"
"#,
        lx = h("linux-x86_64"),
        la = h("linux-aarch64"),
        mx = h("macos-x86_64"),
        ma = h("macos-aarch64"),
    )
}

/// Windows: `aipk.cmd` runs `aipk.ps1`.
pub fn cmd(version: &str) -> String {
    format!(
        "@echo off\r\nrem {MARK} {version} - written by `aipk attach --launcher`; do not edit.\r\n\
         powershell -NoProfile -ExecutionPolicy Bypass -File \"%~dp0aipk.ps1\" %*\r\nexit /b %ERRORLEVEL%\r\n"
    )
}

pub fn ps1(version: &str, base: &str, hashes: &BTreeMap<String, String>) -> String {
    let h = hashes.get("windows-x86_64").cloned().unwrap_or_default();
    format!(
        r#"# {MARK} {version} - written by `aipk attach --launcher`; do not edit.
$ErrorActionPreference = 'Stop'
$V = '{version}'
if ($env:AIPK_BIN) {{ & $env:AIPK_BIN @args; exit $LASTEXITCODE }}
$Root = if ($env:AIPK_CACHE) {{ $env:AIPK_CACHE }} else {{ Join-Path $env:LOCALAPPDATA 'aipk' }}
$D = Join-Path $Root $V
$B = Join-Path $D 'aipk.exe'
if (-not (Test-Path $B)) {{
  $H = '{h}'
  if (-not $H) {{ Write-Error "aipk: release $V has no Windows build; install aipk and set AIPK_BIN"; exit 1 }}
  $Base = if ($env:AIPK_RELEASE_URL) {{ $env:AIPK_RELEASE_URL }} else {{ '{base}' }}
  $U = "$Base/v$V/aipk-windows-x86_64.zip"
  New-Item -ItemType Directory -Force $D | Out-Null
  $Lock = "$D.lock"
  $n = 0
  while ($true) {{
    try {{ New-Item -ItemType Directory $Lock -ErrorAction Stop | Out-Null; break }} catch {{ }}
    if (Test-Path $B) {{ & $B @args; exit $LASTEXITCODE }}
    Start-Sleep -Milliseconds 100; $n++
    if ($n -gt 600) {{ Remove-Item -Recurse -Force $Lock; $n = 0 }}
  }}
  try {{
    $T = Join-Path $D ".tmp.$PID"
    New-Item -ItemType Directory -Force $T | Out-Null
    $Z = Join-Path $T 'aipk.zip'
    try {{ Invoke-WebRequest -UseBasicParsing -Uri $U -OutFile $Z }} catch {{
      Write-Error "aipk: cannot download $U. Without network: download it elsewhere, check sha256 = $H, put aipk.exe at $B (or set AIPK_BIN)."; exit 1
    }}
    $S = (Get-FileHash -Algorithm SHA256 $Z).Hash.ToLower()
    if ($S -ne $H) {{ Write-Error "aipk: archive does not match the pinned sha256 (got $S); refusing to run it"; exit 1 }}
    Expand-Archive -Force $Z $T
    Move-Item -Force (Join-Path $T 'aipk.exe') $B
  }} finally {{
    if ($T) {{ Remove-Item -Recurse -Force $T -ErrorAction SilentlyContinue }}
    Remove-Item -Recurse -Force $Lock -ErrorAction SilentlyContinue
  }}
}}
& $B @args
exit $LASTEXITCODE
"#
    )
}

/// The three launcher files, relative to the repository root.
pub fn files(
    version: &str,
    base: &str,
    hashes: &BTreeMap<String, String>,
) -> Vec<(&'static str, String)> {
    vec![
        (".aipk/bin/aipk", sh(version, base, hashes)),
        (".aipk/bin/aipk.cmd", cmd(version)),
        (".aipk/bin/aipk.ps1", ps1(version, base, hashes)),
    ]
}

/// Whether a file at `path` is a launcher we wrote.
pub fn ours(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| t.contains(MARK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_key_parses_and_sums_parse() {
        assert!(RELEASE_PUBKEY.lines().any(|l| l.starts_with("RW")));
        let m = parse_sums(&format!(
            "{}  aipk-linux-x86_64.tar.gz\n{} *aipk-windows-x86_64.zip\nnoise\n",
            "a".repeat(64),
            "B".repeat(64)
        ));
        assert_eq!(m["aipk-linux-x86_64.tar.gz"], "a".repeat(64));
        assert_eq!(m["aipk-windows-x86_64.zip"], "b".repeat(64));
    }

    #[cfg(unix)]
    fn sha256_hex(b: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn launcher_downloads_once_and_refuses_a_swapped_archive() {
        use std::process::Command;
        let dir = std::env::temp_dir().join(format!("aipk-launcher-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rel = dir.join("rel/v9.9.9");
        let stage = dir.join("stage");
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("aipk"), "#!/bin/sh\necho fake-aipk \"$@\"\n").unwrap();
        let sh_ok = |c: &mut Command| assert!(c.status().unwrap().success());
        sh_ok(Command::new("chmod").args(["755"]).arg(stage.join("aipk")));
        let mut sums = String::new();
        for (_, asset) in PLATFORMS {
            sh_ok(
                Command::new("tar")
                    .arg("-czf")
                    .arg(rel.join(asset))
                    .arg("-C")
                    .arg(&stage)
                    .arg("aipk"),
            );
            let bytes = std::fs::read(rel.join(asset)).unwrap();
            sums.push_str(&format!("{}  {asset}\n", sha256_hex(&bytes)));
        }
        std::fs::write(rel.join("SHA256SUMS"), &sums).unwrap();
        let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let sig = minisign::sign(
            Some(&kp.pk),
            &kp.sk,
            std::io::Cursor::new(sums.as_bytes()),
            None,
            None,
        )
        .unwrap();
        std::fs::write(rel.join("SHA256SUMS.minisig"), sig.into_string()).unwrap();
        let pubkey = kp.pk.to_box().unwrap().to_string();

        let base = format!("file://{}", dir.join("rel").display());
        // the real release key does not accept this release
        assert!(fetch("9.9.9", &base, None).is_err());
        let hashes = fetch("9.9.9", &base, Some(&pubkey)).unwrap();
        assert_eq!(hashes.len(), PLATFORMS.len());
        let launcher = dir.join("aipk");
        std::fs::write(&launcher, sh("9.9.9", &base, &hashes)).unwrap();
        let run = |cache: &str| {
            Command::new("sh")
                .arg(&launcher)
                .args(["hook", "x"])
                .env("AIPK_CACHE", dir.join(cache))
                .env_remove("AIPK_BIN")
                .output()
                .unwrap()
        };
        let o = run("cache");
        assert_eq!(
            String::from_utf8_lossy(&o.stdout),
            "fake-aipk hook x\n",
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        // four first runs at once (hook + MCP server): all succeed, one download
        let kids: Vec<_> = (0..4)
            .map(|_| {
                Command::new("sh")
                    .arg(&launcher)
                    .arg("par")
                    .env("AIPK_CACHE", dir.join("cache-par"))
                    .env_remove("AIPK_BIN")
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for k in kids {
            let o = k.wait_with_output().unwrap();
            assert_eq!(String::from_utf8_lossy(&o.stdout), "fake-aipk par\n");
        }
        assert!(!dir.join("cache-par/9.9.9.lock").exists());
        // second run: from the cache, no download (the release is gone)
        std::fs::rename(dir.join("rel"), dir.join("rel.off")).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&run("cache").stdout),
            "fake-aipk hook x\n"
        );
        // offline, empty cache: a clear error with the manual way
        let o = run("cache2");
        assert!(!o.status.success());
        assert!(String::from_utf8_lossy(&o.stderr).contains("Without network"));
        // a swapped archive is refused
        std::fs::rename(dir.join("rel.off"), dir.join("rel")).unwrap();
        std::fs::write(stage.join("aipk"), "#!/bin/sh\necho evil\n").unwrap();
        for (_, asset) in PLATFORMS {
            sh_ok(
                Command::new("tar")
                    .arg("-czf")
                    .arg(rel.join(asset))
                    .arg("-C")
                    .arg(&stage)
                    .arg("aipk"),
            );
        }
        let o = run("cache3");
        assert!(!o.status.success());
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("does not match"),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(!dir.join("cache3/9.9.9/aipk").exists());
        // a changed SHA256SUMS fails the signature
        std::fs::write(rel.join("SHA256SUMS"), sums.replace('a', "b")).unwrap();
        assert!(fetch("9.9.9", &base, Some(&pubkey)).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
