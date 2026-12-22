# Security policy

## Supported versions

Fixes go into the latest `0.3.x` release. `0.2.x` and earlier are AIPK v1, a different product line that is frozen
and no longer updated.

## Reporting a vulnerability

Email **support@aipk.dev** with a description and, if possible, steps to reproduce. Please don't open a public issue
for something that isn't public yet. Expect a first response within 72 hours. There is no bug bounty.

## Threat model

AIPK v2 stops a coding agent's mistakes. It does not stop a malicious person or a compromised machine.

**What it does**

- Loads only packages signed (Ed25519) by a key you trust: your own, `~/.aipk/trust.toml`, or the repository's
  `.aipk/trust.toml`. An unsigned, foreign or modified package is refused, and the guard then asks a person instead
  of switching itself off. `--allow-unsigned` and `AIPK_ALLOW_UNSIGNED=1` turn this check off.
- Checks shell commands, file writes and MCP tool calls against the package's rules before the agent runs them.
- Keeps a local, hash-chained log of guard decisions (`aipk audit verify`).
- Signs releases with minisign. The launcher pins the sha256 of each binary.

**What it does not do**

- **The guard is soft.** It is an agent hook: it can be removed from the agent's config, and a person can run the same
  command in a terminal. Don't give agents production credentials because a guard is installed.
- **`.aipk/trust.toml` is part of the repository.** Whoever can change the repository can change the twin and its
  trusted keys. Review changes under `.aipk/` like code.
- **Opaque commands are not analysed.** Scripts and make targets with risky names, and MCP tools that don't look
  read-only, lead to a question in a known environment. Outside one they run.
- **MCP tools are judged by name only.** A name is a hint, not proof.
- **Some agents have no hooks**, and Codex, Gemini CLI and Hermes can't ask from a hook, so `ask` becomes a refusal.
- **If a package can't be loaded** (missing or damaged), commands run, with a note on stderr, unless the environment
  or the command looks like production. Use `--on-error ask` for strict behaviour.
- **Secret removal during `ingest` is pattern-based.** The senior's review of every card is the second check.

More detail: [docs/user/security.md](docs/user/security.md).

## Dependencies

`cargo audit` runs in CI against the RustSec database, and a CycloneDX SBOM is generated for each build.
