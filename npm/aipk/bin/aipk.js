#!/usr/bin/env node
// npx aipk (E11-03): downloads the aipk release binary for this platform once, checks the sha256
// pinned in checksums.json, caches it and runs it with the same arguments. No dependencies.
'use strict';
const fs = require('fs');
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const { spawnSync } = require('child_process');

const pkg = require('../package.json');
const VERSION = pkg.version;
const BASE = (process.env.AIPK_RELEASE_URL || 'https://github.com/ArchDuran/aipk/releases/download').replace(/\/+$/, '');

function die(msg) {
  process.stderr.write(`aipk: ${msg}\n`);
  process.exit(1);
}

function platform() {
  const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
  const sys = { linux: 'linux', darwin: 'macos', win32: 'windows' }[process.platform];
  if (!arch || !sys || (sys === 'windows' && arch !== 'x86_64')) {
    die(`no release build for ${process.platform}/${process.arch}; install aipk yourself and set AIPK_BIN`);
  }
  return `${sys}-${arch}`;
}

function run(bin) {
  const r = spawnSync(bin, process.argv.slice(2), { stdio: 'inherit' });
  if (r.error) die(String(r.error.message || r.error));
  process.exit(r.status === null ? 1 : r.status);
}

async function download(url) {
  if (url.startsWith('file://')) return fs.readFileSync(new URL(url));
  const res = await fetch(url, { redirect: 'follow' });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return Buffer.from(await res.arrayBuffer());
}

function sleep(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

async function main() {
  if (process.env.AIPK_BIN) run(process.env.AIPK_BIN);
  const p = platform();
  const exe = p.startsWith('windows') ? 'aipk.exe' : 'aipk';
  const cacheRoot = process.env.AIPK_CACHE ||
    (process.platform === 'win32'
      ? path.join(process.env.LOCALAPPDATA || os.homedir(), 'aipk')
      : path.join(process.env.XDG_CACHE_HOME || path.join(os.homedir(), '.cache'), 'aipk'));
  const dir = path.join(cacheRoot, VERSION);
  const bin = path.join(dir, exe);
  if (fs.existsSync(bin)) run(bin);

  const sums = JSON.parse(fs.readFileSync(path.join(__dirname, '..', 'checksums.json'), 'utf8'));
  const asset = p.startsWith('windows') ? `aipk-${p}.zip` : `aipk-${p}.tar.gz`;
  const want = sums[asset];
  if (!want) die(`this package has no checksum for ${asset}`);
  fs.mkdirSync(dir, { recursive: true });

  // one download at a time
  const lock = `${dir}.lock`;
  for (let n = 0; ; n++) {
    try { fs.mkdirSync(lock); break; } catch (_) { /* held */ }
    if (fs.existsSync(bin)) run(bin);
    if (n > 600) { fs.rmSync(lock, { recursive: true, force: true }); n = 0; }
    sleep(100);
  }
  const tmp = path.join(dir, `.tmp.${process.pid}`);
  try {
    const url = `${BASE}/v${VERSION}/${asset}`;
    let data;
    try { data = await download(url); } catch (e) {
      throw new Error(`cannot download ${url} (${e.message}).\n  Without network: download it elsewhere, check sha256 = ${want},\n  unpack and put the binary at ${bin} (or set AIPK_BIN).`);
    }
    const got = crypto.createHash('sha256').update(data).digest('hex');
    if (got !== want) throw new Error(`${asset} does not match the pinned sha256 (got ${got}); refusing to run it`);
    fs.mkdirSync(tmp, { recursive: true });
    const archive = path.join(tmp, asset);
    fs.writeFileSync(archive, data);
    // tar unpacks .tar.gz everywhere and .zip on Windows 10+
    const t = spawnSync('tar', [p.startsWith('windows') ? '-xf' : '-xzf', archive, '-C', tmp], { stdio: 'inherit' });
    if (t.status !== 0) throw new Error(`cannot unpack ${asset} (is tar installed?)`);
    fs.chmodSync(path.join(tmp, exe), 0o755);
    fs.renameSync(path.join(tmp, exe), bin);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
    fs.rmSync(lock, { recursive: true, force: true });
  }
  run(bin);
}

main().catch((e) => die(e && e.message ? e.message : String(e)));
