//! `.aipk` v2 container (docs/v2/ARCHITECTURE.md §6, E1-04).
//!
//! Same binary layout as v1: magic `AIPK`, a 96-byte header, then sections of
//! `tag(4) + flags(4) + size(8) + data`. Differences from v1:
//!
//! - `VERSION = 2`; a v1 file is rejected with a pointer to `aipk migrate`.
//! - No section directory: in v1 the tag `INDX` was the directory, in v2 it is the BM25 index.
//!   Readers walk the section headers instead, seeking over sections they do not need, so the
//!   guard hook reads `META + GRDS + PLCY` from a large package without loading it.
//! - Section flag `FLAG_GZIP`: the data is gzip-compressed (used for `CLMS` and `SRCS`).
//! - Output is deterministic: sections are written in a fixed order, gzip has no timestamp and
//!   the creation time is supplied by the caller.
//!
//! Header: `magic[0..4] version[4..8] name[8..72] created_at[72..80] section_count[80..84]
//! flags[84..88] reserved[88..96]` (all little-endian; `reserved` was v1's directory offset).

use anyhow::{bail, Context, Result};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const MAGIC: &[u8; 4] = b"AIPK";
pub const VERSION: u32 = 2;
pub const HEADER_SIZE: usize = 96;
pub const SECTION_HEADER_SIZE: usize = 16;
pub const NAME_LEN: usize = 64;

/// Section flag: data is gzip-compressed.
pub const FLAG_GZIP: u32 = 0x01;
/// Header flag: the package carries a `SIGN` section (same bit as v1).
pub const PKG_FLAG_SIGNED: u32 = 0x04;

pub const META: &str = "META";
pub const GRDS: &str = "GRDS";
pub const PLCY: &str = "PLCY";
pub const PRSN: &str = "PRSN";
pub const INDX: &str = "INDX";
pub const CLMS: &str = "CLMS";
pub const SRCS: &str = "SRCS";
pub const VECS: &str = "VECS";
pub const SKIL: &str = "SKIL";
pub const EVAL: &str = "EVAL";
pub const CNST: &str = "CNST";
pub const SIGN: &str = "SIGN";

/// Write order. What the hook needs comes first; `SIGN` is always last.
pub const ORDER: [&str; 12] = [
    META, GRDS, PLCY, CNST, PRSN, INDX, CLMS, SRCS, VECS, SKIL, EVAL, SIGN,
];
/// Sections compressed by default.
pub const GZIPPED: [&str; 2] = [CLMS, SRCS];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub tag: String,
    pub flags: u32,
    /// Stored bytes (still compressed if `flags & FLAG_GZIP`).
    pub data: Vec<u8>,
}

impl Section {
    /// The section content, decompressed when needed.
    pub fn content(&self) -> Result<Vec<u8>> {
        if self.flags & FLAG_GZIP == 0 {
            return Ok(self.data.clone());
        }
        let mut out = Vec::new();
        GzDecoder::new(&self.data[..])
            .read_to_end(&mut out)
            .with_context(|| format!("section {} is not valid gzip", self.tag))?;
        Ok(out)
    }
}

/// A read package (whole or partial).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub created_at: u64,
    pub flags: u32,
    /// Number of sections in the file, including ones a partial read skipped.
    pub section_count: u32,
    pub sections: Vec<Section>,
    /// The raw 96-byte header, as read (the signature covers it byte for byte).
    pub header: Vec<u8>,
}

impl Package {
    pub fn section(&self, tag: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.tag == tag)
    }

    /// Decompressed content of a section, `None` if absent (or skipped by a partial read).
    pub fn content(&self, tag: &str) -> Result<Option<Vec<u8>>> {
        self.section(tag).map(Section::content).transpose()
    }

    /// Content as UTF-8 text.
    pub fn text(&self, tag: &str) -> Result<Option<String>> {
        self.content(tag)?
            .map(|b| String::from_utf8(b).with_context(|| format!("section {tag} is not UTF-8")))
            .transpose()
    }
}

/// Builds a v2 package.
#[derive(Debug, Clone)]
pub struct PackageWriter {
    name: String,
    created_at: u64,
    sections: Vec<Section>,
}

impl PackageWriter {
    /// `created_at` is seconds since the Unix epoch; pass a fixed value for reproducible builds.
    pub fn new(name: &str, created_at: u64) -> Self {
        Self {
            name: name.to_string(),
            created_at,
            sections: Vec::new(),
        }
    }

    /// Adds a section, compressing it if the tag is in [`GZIPPED`]. Replaces a section with the same tag.
    pub fn add(&mut self, tag: &str, content: &[u8]) -> Result<&mut Self> {
        let gzip = GZIPPED.contains(&tag);
        self.add_with(tag, content, gzip)
    }

    pub fn add_with(&mut self, tag: &str, content: &[u8], gzip: bool) -> Result<&mut Self> {
        check_tag(tag)?;
        if tag == SIGN {
            bail!("SIGN is added by signing, not by the writer");
        }
        let (flags, data) = if gzip {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(content)?;
            (FLAG_GZIP, enc.finish()?)
        } else {
            (0, content.to_vec())
        };
        self.sections.retain(|s| s.tag != tag);
        self.sections.push(Section {
            tag: tag.to_string(),
            flags,
            data,
        });
        Ok(self)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.name.len() >= NAME_LEN {
            bail!("package name is longer than {} bytes", NAME_LEN - 1);
        }
        if !self.sections.iter().any(|s| s.tag == META) {
            bail!("a package needs a META section");
        }
        let rank = |t: &str| {
            ORDER
                .iter()
                .position(|o| *o == t)
                .unwrap_or(ORDER.len() - 1)
        };
        let mut sections: Vec<&Section> = self.sections.iter().collect();
        sections.sort_by(|a, b| rank(&a.tag).cmp(&rank(&b.tag)).then(a.tag.cmp(&b.tag)));

        let mut out = Vec::with_capacity(
            HEADER_SIZE
                + sections
                    .iter()
                    .map(|s| SECTION_HEADER_SIZE + s.data.len())
                    .sum::<usize>(),
        );
        out.extend_from_slice(&header_bytes(
            &self.name,
            self.created_at,
            sections.len() as u32,
            0,
        )?);
        for s in sections {
            out.extend_from_slice(s.tag.as_bytes());
            out.extend_from_slice(&s.flags.to_le_bytes());
            out.extend_from_slice(&(s.data.len() as u64).to_le_bytes());
            out.extend_from_slice(&s.data);
        }
        Ok(out)
    }
}

/// The 96-byte header for these values.
pub fn header_bytes(
    name: &str,
    created_at: u64,
    section_count: u32,
    flags: u32,
) -> Result<[u8; HEADER_SIZE]> {
    if name.len() >= NAME_LEN {
        bail!("package name is longer than {} bytes", NAME_LEN - 1);
    }
    let mut h = [0u8; HEADER_SIZE];
    h[..4].copy_from_slice(MAGIC);
    h[4..8].copy_from_slice(&VERSION.to_le_bytes());
    h[8..8 + name.len()].copy_from_slice(name.as_bytes());
    h[72..80].copy_from_slice(&created_at.to_le_bytes());
    h[80..84].copy_from_slice(&section_count.to_le_bytes());
    h[84..88].copy_from_slice(&flags.to_le_bytes());
    Ok(h)
}

fn check_tag(tag: &str) -> Result<()> {
    if tag.len() != 4 || !tag.bytes().all(|b| b.is_ascii_uppercase()) {
        bail!("section tag `{tag}` must be 4 ASCII uppercase letters");
    }
    Ok(())
}

struct Header {
    name: String,
    created_at: u64,
    section_count: u32,
    flags: u32,
}

fn parse_header(h: &[u8]) -> Result<Header> {
    if h.len() < HEADER_SIZE {
        bail!("not an .aipk package: file is shorter than the {HEADER_SIZE}-byte header");
    }
    if &h[..4] != MAGIC {
        bail!("not an .aipk package: bad magic");
    }
    let version = u32::from_le_bytes(h[4..8].try_into().unwrap());
    match version {
        2 => {}
        1 => bail!("this is an AIPK v1 package; convert it with `aipk migrate <file>` and rebuild"),
        v if v > VERSION => {
            bail!("package format v{v} is newer than this aipk supports (v{VERSION}); update aipk")
        }
        v => bail!("unsupported package format v{v}"),
    }
    let raw = &h[8..8 + NAME_LEN];
    let end = raw.iter().position(|&b| b == 0).unwrap_or(NAME_LEN);
    Ok(Header {
        name: String::from_utf8_lossy(&raw[..end]).into_owned(),
        created_at: u64::from_le_bytes(h[72..80].try_into().unwrap()),
        section_count: u32::from_le_bytes(h[80..84].try_into().unwrap()),
        flags: u32::from_le_bytes(h[84..88].try_into().unwrap()),
    })
}

fn parse_section_header(b: &[u8; SECTION_HEADER_SIZE]) -> Result<(String, u32, u64)> {
    let tag = std::str::from_utf8(&b[..4])
        .ok()
        .filter(|t| t.bytes().all(|c| c.is_ascii_uppercase()));
    let Some(tag) = tag else {
        bail!("corrupt package: bad section tag {:?}", &b[..4])
    };
    Ok((
        tag.to_string(),
        u32::from_le_bytes(b[4..8].try_into().unwrap()),
        u64::from_le_bytes(b[8..16].try_into().unwrap()),
    ))
}

/// Reads a whole package from memory.
pub fn read_bytes(bytes: &[u8]) -> Result<Package> {
    read_from(&mut std::io::Cursor::new(bytes), None, bytes.len() as u64)
}

/// Reads a whole package from disk.
pub fn read_file(path: &Path) -> Result<Package> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    read_bytes(&bytes).with_context(|| path.display().to_string())
}

/// Reads only the listed sections, seeking over the rest. For the hook: `&[META, GRDS, PLCY]`.
pub fn read_sections(path: &Path, wanted: &[&str]) -> Result<Package> {
    let mut f =
        std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let len = f.metadata()?.len();
    let mut r = std::io::BufReader::with_capacity(64 * 1024, &mut f);
    read_from(&mut r, Some(wanted), len).with_context(|| path.display().to_string())
}

fn read_from<R: Read + Seek>(r: &mut R, wanted: Option<&[&str]>, len: u64) -> Result<Package> {
    let mut h = [0u8; HEADER_SIZE];
    r.read_exact(&mut h).map_err(|_| {
        anyhow::anyhow!("not an .aipk package: file is shorter than the {HEADER_SIZE}-byte header")
    })?;
    let header = parse_header(&h)?;
    let mut pos = HEADER_SIZE as u64;
    let mut sections: Vec<Section> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut count = 0u32;
    while pos < len {
        if len - pos < SECTION_HEADER_SIZE as u64 {
            bail!(
                "corrupt package: {} trailing bytes after the last section",
                len - pos
            );
        }
        let mut sh = [0u8; SECTION_HEADER_SIZE];
        r.read_exact(&mut sh)?;
        let (tag, flags, size) = parse_section_header(&sh)?;
        pos += SECTION_HEADER_SIZE as u64;
        if size > len - pos {
            bail!("corrupt package: section {tag} ({size} bytes) runs past the end of the file");
        }
        if !seen.insert(tag.clone()) {
            bail!("corrupt package: section {tag} appears twice");
        }
        count += 1;
        if wanted.is_none_or(|w| w.contains(&tag.as_str())) {
            let mut data = vec![0u8; size as usize];
            r.read_exact(&mut data)?;
            sections.push(Section { tag, flags, data });
            if wanted.is_some_and(|w| sections.len() == w.len()) {
                break;
            }
        } else {
            r.seek(SeekFrom::Current(size as i64))?;
        }
        pos += size;
    }
    if wanted.is_none() && count != header.section_count {
        bail!(
            "corrupt package: header says {} sections, found {count}",
            header.section_count
        );
    }
    Ok(Package {
        name: header.name,
        created_at: header.created_at,
        flags: header.flags,
        section_count: header.section_count,
        sections,
        header: h.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PackageWriter {
        let mut w = PackageWriter::new("ivan", 1_765_000_000);
        w.add(CLMS, "{\"id\":\"clm_1\"}\n".repeat(200).as_bytes())
            .unwrap();
        w.add(PLCY, br#"{"actions":{"default_level":1}}"#).unwrap();
        w.add(META, b"[twin]\nid = \"ivan\"\n").unwrap();
        w.add(GRDS, b"[]").unwrap();
        w
    }

    #[test]
    fn round_trip_with_gzip_and_fixed_order() {
        let bytes = sample().to_bytes().unwrap();
        let p = read_bytes(&bytes).unwrap();
        assert_eq!(p.name, "ivan");
        assert_eq!(p.created_at, 1_765_000_000);
        let tags: Vec<_> = p.sections.iter().map(|s| s.tag.as_str()).collect();
        assert_eq!(tags, [META, GRDS, PLCY, CLMS]);
        let clms = p.section(CLMS).unwrap();
        assert_eq!(clms.flags, FLAG_GZIP);
        assert!(clms.data.len() < 200);
        assert_eq!(p.text(CLMS).unwrap().unwrap().lines().count(), 200);
        assert_eq!(p.text(META).unwrap().unwrap(), "[twin]\nid = \"ivan\"\n");
        assert_eq!(p.content(EVAL).unwrap(), None);
    }

    #[test]
    fn output_is_deterministic() {
        assert_eq!(sample().to_bytes().unwrap(), sample().to_bytes().unwrap());
    }

    #[test]
    fn partial_read_returns_only_wanted_sections() {
        let dir = std::env::temp_dir().join(format!("aipk-pkg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("partial.aipk");
        std::fs::write(&path, sample().to_bytes().unwrap()).unwrap();
        let p = read_sections(&path, &[GRDS, PLCY]).unwrap();
        let tags: Vec<_> = p.sections.iter().map(|s| s.tag.as_str()).collect();
        assert_eq!(tags, [GRDS, PLCY]);
        assert_eq!(p.section_count, 4);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn v1_package_points_to_migrate() {
        let v1 = crate::format::AipkBuilder::new("old").build();
        let err = read_bytes(&v1).unwrap_err().to_string();
        assert!(err.contains("aipk migrate"), "{err}");
    }

    #[test]
    fn rejects_corruption() {
        let good = sample().to_bytes().unwrap();
        assert!(read_bytes(&good[..50])
            .unwrap_err()
            .to_string()
            .contains("shorter"));
        assert!(read_bytes(&good[..good.len() - 3])
            .unwrap_err()
            .to_string()
            .contains("past the end"));
        let mut bad = good.clone();
        bad[0] = b'X';
        assert!(read_bytes(&bad)
            .unwrap_err()
            .to_string()
            .contains("bad magic"));
        let mut newer = good.clone();
        newer[4] = 9;
        assert!(read_bytes(&newer)
            .unwrap_err()
            .to_string()
            .contains("update aipk"));
        let mut dup = good.clone();
        dup.extend_from_slice(b"GRDS");
        dup.extend_from_slice(&0u32.to_le_bytes());
        dup.extend_from_slice(&0u64.to_le_bytes());
        assert!(read_bytes(&dup).unwrap_err().to_string().contains("twice"));
        let mut gz = good.clone();
        let clms_at = gz.windows(4).position(|w| w == b"CLMS").unwrap();
        gz[clms_at + SECTION_HEADER_SIZE + 2] ^= 0xff;
        assert!(read_bytes(&gz).unwrap().content(CLMS).is_err());
    }

    #[test]
    fn writer_rejects_bad_input() {
        let mut w = PackageWriter::new("x", 0);
        assert!(w.add("meta", b"").is_err());
        assert!(w.add(SIGN, b"").is_err());
        assert!(w.to_bytes().unwrap_err().to_string().contains("META"));
        assert!(PackageWriter::new(&"n".repeat(64), 0)
            .add(META, b"")
            .unwrap()
            .to_bytes()
            .is_err());
    }

    /// Done-when of E1-04: reading GRDS+PLCY+META from a 20 MB package takes < 5 ms.
    #[test]
    fn partial_read_of_20mb_package_under_5ms() {
        let dir = std::env::temp_dir().join(format!("aipk-pkg20-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.aipk");
        let mut w = sample();
        let big: Vec<u8> = (0..20 * 1024 * 1024u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        w.add_with(VECS, &big, false).unwrap();
        w.add_with(SKIL, &big[..1024 * 1024], false).unwrap();
        std::fs::write(&path, w.to_bytes().unwrap()).unwrap();
        read_sections(&path, &[META, GRDS, PLCY]).unwrap(); // warm the page cache
        let mut worst = std::time::Duration::ZERO;
        for _ in 0..10 {
            let t = std::time::Instant::now();
            let p = read_sections(&path, &[META, GRDS, PLCY]).unwrap();
            worst = worst.max(t.elapsed());
            assert_eq!(p.sections.len(), 3);
        }
        std::fs::remove_dir_all(dir).ok();
        assert!(worst.as_millis() < 5, "slowest partial read took {worst:?}");
    }
}
