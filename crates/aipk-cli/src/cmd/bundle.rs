//! `aipk bundle mcpb|snippet <pkg>` (E5-09): Claude Desktop and any other MCP client.
//!
//! **mcpb** — checked on 2026-12-11 against github.com/modelcontextprotocol/mcpb MANIFEST.md: an
//! `.mcpb` is a zip with `manifest.json` at the root; `manifest_version` "0.3"; required `name`,
//! `version`, `description`, `author.name`, `server {type, entry_point, mcp_config {command,
//! args}}`; `type: "binary"` runs a bundled executable; `${__dirname}` is the unpacked extension
//! directory; `compatibility.platforms` lists `darwin`/`win32`/`linux`. The bundle carries this
//! aipk binary (so it is for this platform only), the package and a `trust.toml` with the
//! package's signer, so the server accepts it on any machine. Claude Desktop has no hooks: the
//! twin works through its MCP tools (`ask`, `check_command`…).
//!
//! **snippet** — for clients without an adapter: the MCP config to paste and the memo text.

use aipk_core::runtime::Twin;
use aipk_core::trust::{self, Trust, TrustFile};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(clap::Subcommand)]
pub enum Cmd {
    /// Claude Desktop extension (.mcpb) with this aipk binary and the package inside
    Mcpb {
        /// A signed package
        package: PathBuf,
        /// Output file (default: `<id>.mcpb`)
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// MCP config and memo for a client aipk has no adapter for
    Snippet {
        /// A package
        package: PathBuf,
        /// Command the client runs (default: this aipk binary, by absolute path)
        #[arg(long)]
        bin: Option<String>,
    },
}

pub fn run(a: Args) -> Result<()> {
    match a.cmd {
        Cmd::Mcpb { package, out } => mcpb(&package, out),
        Cmd::Snippet { package, bin } => snippet(&package, bin),
    }
}

fn open(package: &Path) -> Result<(Twin, Vec<u8>, Option<trust::Signer>)> {
    let bytes = std::fs::read(package).with_context(|| format!("reading {}", package.display()))?;
    let parsed = aipk_core::package::read_bytes(&bytes)?;
    let signer = Trust::for_package(package).check(&parsed)?;
    let twin = Twin::from_package(&parsed)?;
    Ok((twin, bytes, signer))
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        _ => "linux",
    }
}

fn mcpb(package: &Path, out: Option<PathBuf>) -> Result<()> {
    let (twin, bytes, signer) = open(package)?;
    let Some(signer) = signer else {
        bail!("the package is not signed; build it with `aipk build` first");
    };
    let id = twin.id().to_string();
    let exe = std::env::current_exe().context("locating this aipk binary")?;
    let exe_bytes = std::fs::read(&exe).with_context(|| format!("reading {}", exe.display()))?;
    let bin_name = if cfg!(windows) { "aipk.exe" } else { "aipk" };
    let pkg_name = format!("{id}.aipk");
    let mut tf = TrustFile::default();
    tf.add(&id, &signer.public_key);
    let manifest = json!({
        "manifest_version": "0.3",
        "name": format!("aipk-{id}"),
        "display_name": twin.meta.twin.display_name,
        "version": twin.meta.twin.version,
        "description": format!(
            "Digital twin «{}» (aipk): answers with sources, checks risky commands, says who to ask.",
            twin.meta.twin.display_name
        ),
        "author": { "name": "aipk" },
        "server": {
            "type": "binary",
            "entry_point": format!("server/{bin_name}"),
            "mcp_config": {
                "command": format!("${{__dirname}}/server/{bin_name}"),
                "args": ["mcp", format!("${{__dirname}}/twin/{pkg_name}")],
            }
        },
        "compatibility": { "platforms": [platform()] },
    });
    let out = out.unwrap_or_else(|| PathBuf::from(format!("{id}.mcpb")));
    let mut zip = Zip::default();
    zip.add(
        "manifest.json",
        serde_json::to_string_pretty(&manifest)?.as_bytes(),
        false,
    )?;
    zip.add(&format!("server/{bin_name}"), &exe_bytes, true)?;
    zip.add(&format!("twin/{pkg_name}"), &bytes, false)?;
    zip.add("twin/trust.toml", tf.to_toml().as_bytes(), false)?;
    std::fs::write(&out, zip.finish()?).with_context(|| format!("writing {}", out.display()))?;
    println!(
        "{} ({} MB, {}): open it in Claude Desktop → Settings → Extensions, or double-click.",
        out.display(),
        std::fs::metadata(&out)?.len().div_ceil(1 << 20),
        platform()
    );
    println!(
        "Inside: aipk {}, the package of `{id}`, its signer ({}).",
        env!("CARGO_PKG_VERSION"),
        signer.fingerprint
    );
    println!("Claude Desktop has no hooks: the twin checks commands when asked (check_command).");
    Ok(())
}

fn snippet(package: &Path, bin: Option<String>) -> Result<()> {
    let (twin, _, _) = open(package)?;
    let id = twin.id();
    let pkg = aipk_adapters::config_path(
        &package
            .canonicalize()
            .unwrap_or_else(|_| package.to_path_buf()),
    );
    let bin = bin.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .map(|p| aipk_adapters::config_path(&p))
            .unwrap_or_else(|| "aipk".into())
    });
    let cfg = json!({ "mcpServers": { id: { "command": bin, "args": ["mcp", pkg] } } });
    println!("1. MCP server (stdio) — add to your client's MCP config:\n");
    println!("{}\n", serde_json::to_string_pretty(&cfg)?);
    println!("   Some clients call the top-level key `servers` instead of `mcpServers`.");
    println!("   Tools: ask, pitfalls, check_command, check_plan, who_knows, topics, verify, report_gap.\n");
    println!("2. Instructions — put this into the file your client reads (AGENTS.md, rules, system prompt):\n");
    println!("{}", aipk_core::instructions::agents_block(&twin));
    println!("3. No hooks for this client: the twin sees a command only when the agent calls");
    println!("   check_command, so keep the line about it in the instructions.");
    Ok(())
}

/// A minimal zip writer (deflate; unix modes so the binary stays executable).
#[derive(Default)]
struct Zip {
    data: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

impl Zip {
    fn add(&mut self, name: &str, content: &[u8], exec: bool) -> Result<()> {
        let mut crc = flate2::Crc::new();
        crc.update(content);
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(content)?;
        let packed = enc.finish()?;
        let (method, body): (u16, &[u8]) = if packed.len() < content.len() {
            (8, &packed)
        } else {
            (0, content)
        };
        let size32 = |n: usize| -> Result<u32> {
            u32::try_from(n).map_err(|_| anyhow::anyhow!("{name} is over 4 GB"))
        };
        let offset = size32(self.data.len())?;
        let (crc, csize, usize_) = (crc.sum(), size32(body.len())?, size32(content.len())?);
        let le16 = |v: u16| v.to_le_bytes();
        let le32 = |v: u32| v.to_le_bytes();
        // local file header
        let mut h = Vec::new();
        h.extend(le32(0x0403_4b50));
        h.extend(le16(20)); // version needed
        h.extend(le16(0x0800)); // UTF-8 names
        h.extend(le16(method));
        h.extend(le16(0)); // time
        h.extend(le16(0x21)); // date 1980-01-01
        h.extend(le32(crc));
        h.extend(le32(csize));
        h.extend(le32(usize_));
        h.extend(le16(name.len() as u16));
        h.extend(le16(0));
        h.extend(name.as_bytes());
        self.data.extend(&h);
        self.data.extend(body);
        // central directory entry
        let mode: u32 = if exec { 0o100755 } else { 0o100644 };
        let mut c = Vec::new();
        c.extend(le32(0x0201_4b50));
        c.extend(le16((3 << 8) | 20)); // made by unix
        c.extend(le16(20));
        c.extend(le16(0x0800));
        c.extend(le16(method));
        c.extend(le16(0));
        c.extend(le16(0x21));
        c.extend(le32(crc));
        c.extend(le32(csize));
        c.extend(le32(usize_));
        c.extend(le16(name.len() as u16));
        c.extend(le16(0)); // extra
        c.extend(le16(0)); // comment
        c.extend(le16(0)); // disk
        c.extend(le16(0)); // internal attrs
        c.extend(le32(mode << 16));
        c.extend(le32(offset));
        c.extend(name.as_bytes());
        self.central.extend(c);
        self.count += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>> {
        let cd_offset = u32::try_from(self.data.len())?;
        let cd_size = u32::try_from(self.central.len())?;
        self.data.extend(&self.central);
        self.data.extend(0x0605_4b50u32.to_le_bytes());
        self.data.extend(0u16.to_le_bytes());
        self.data.extend(0u16.to_le_bytes());
        self.data.extend(self.count.to_le_bytes());
        self.data.extend(self.count.to_le_bytes());
        self.data.extend(cd_size.to_le_bytes());
        self.data.extend(cd_offset.to_le_bytes());
        self.data.extend(0u16.to_le_bytes());
        Ok(self.data)
    }
}
