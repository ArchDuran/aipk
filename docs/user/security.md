# Security and privacy

In short: everything is local, packages are signed, and the guard is **soft**. It catches most agent mistakes, but
it is not a barrier that can't be bypassed.

## What is stored where

| What | Where | Who sees it |
|---|---|---|
| The senior's raw exports | Wherever the senior saved them; `aipk` only reads them | The senior |
| Selected threads and candidates | `<twin>/staging/` (git-ignored) | The senior |
| Twin source | `<twin>/`: `claims.jsonl`, `guards.yaml`, `persona.*`, `consent/` | The senior, and whoever they share it with |
| Package | `john.aipk`; in a repo, `.aipk/john.aipk` | Everyone with repo access |
| Signing keys | `~/.aipk/keys/` | The machine's owner |
| Trusted publishers | `~/.aipk/trust.toml` | The machine's owner |
| Guard decision log | `~/.aipk/audit/<twin>/<YYYY-MM>.jsonl` | The machine's owner |
| Unanswered questions | `~/.aipk/gaps/` | The machine's owner, until exported |
| Launcher binary cache | `~/.cache/aipk/<version>/` | The machine's owner |

**Network.** The runtime (MCP server, guard, knowledge search) works without a network and without an LLM. Only two
things go online:

- `aipk extract` and `aipk interview` call the LLM the senior chose. By default that is their local Claude Code or
  Codex, so the chats go to the same provider they already work with. For a fully local setup, use `--llm ollama`.
  Before anything is sent, secrets are removed and third parties' personal data is masked;
- the launcher, on first use, downloads the release binary.

## What goes into a package

Only knowledge the senior approved, guard rules, the senior's manner and the consent. No raw messages and no
threads. Every item has a visibility, `public` / `team` / `restricted`; `aipk build --visibility team` (the default)
leaves out `restricted`.

Secrets are removed deterministically during `ingest` (private keys, AWS, GitHub and Slack tokens, JWTs, passwords
in connection strings). These are patterns, not a guarantee: the senior sees every card in review before the build.

## Signatures and integrity

- Packages are signed with the senior's key (Ed25519). Agents load only signed packages from trusted publishers; an
  unsigned one loads only with an explicit `--allow-unsigned`.
- `aipk` releases are signed with minisign (Ed25519); the public key is built into the binary and published as
  `release/minisign.pub`. The launcher checks the `SHA256SUMS` signature when it is generated and the archive's
  sha256 when it downloads. `install.sh` checks the signature when `minisign` is installed.
- The guard log is a hash chain: `aipk audit verify` finds a deleted or changed line. This protects against quiet
  edits, not against the machine's owner deleting the whole log.

## A soft guard, not a lock

The guard runs as an agent hook before a tool call. Its honest limits:

- **It limits the agent, not the person.** An engineer can run the same command in a terminal.
- **It can be switched off.** Hooks live in agent configs (`.claude/settings.json`, `.codex/…`); they can be
  deleted, or the agent started without them.
- **Not every agent supports hooks.** Where there are none, the guard is an instruction to call `check_command`, and
  the model may not follow it.
- **It sees the command, not the intent.** It can't look inside `./deploy.sh`, `make destroy` or `python cleanup.py`.
  In a known environment it asks before running them; elsewhere they run. MCP tools are judged by name: the ones that
  don't look read-only are treated the same way.
- **When the environment is unknown,** a destructive command gets `deny`: erring on the side of caution is cheaper.

Only a gateway gives a hard guarantee (stage 2): the agent reaches infrastructure through a server that applies
policy, approvals and audit. Until then, treat the guard as a seat belt, not a lock: it catches most mistakes, not
malice.

## Senior's consent

A personal twin can't be built without signed consent (`aipk consent sign`). Consent has an expiry (90 days by
default) and is revoked with `aipk consent revoke`. Locally, revocation means no new builds, and packages already
handed out stop at their expiry. Instant revocation comes with the gateway (stage 2).
