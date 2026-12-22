# AIPK — a senior engineer's digital twin for coding agents

[![CI](https://github.com/ArchDuran/aipk/actions/workflows/ci.yml/badge.svg)](https://github.com/ArchDuran/aipk/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ArchDuran/aipk)](https://github.com/ArchDuran/aipk/releases)
[![License: BSL 1.1](https://img.shields.io/badge/License-BSL%201.1-blue.svg)](LICENSE)

**[aipk.dev](https://aipk.dev)** · user guide: [docs/user](docs/user/README.md) · [aipk.dev/docs.html](https://aipk.dev/docs.html)

Your senior SRE knows that restarting Kafka in prod during the day takes billing down for 20 minutes. Your coding
agent does not. AIPK turns the senior's chats, mail and an interview into a signed `.aipk` twin and plugs it into
Claude Code, Codex, Cursor, Gemini CLI, Hermes and VS Code:

- **Guard** — a hook checks every command the agent is about to run against the senior's rules and stops it, in the
  senior's words, with a link to the knowledge behind the decision;
- **Advisor** — when the task touches a topic the senior knows, the agent pulls their pitfalls on its own;
- **Colleague** — `/john how do I grow a postgres disk safely?` answers in the senior's manner, citing sources, and
  says "I don't know, ask Pete" when it doesn't.

```text
 senior (1–2 h, once)          team lead (2 min, once)          engineers (nothing to do)
 ingest → extract → review  →  aipk attach john.aipk       →    clone, open the agent:
 → interview → consent         git commit                       blocked rm -rf, cited answers
 → build john.aipk
```

## Quick start

```sh
curl -fsSL https://aipk.dev/install.sh | sh          # or: npx aipk …

# Try a base employee in your own agents, no exports needed
aipk templates list
aipk connect template:sre-senior

# Build a twin of yourself
aipk new john --from template:sre-senior && cd john
aipk ingest ~/exports/telegram/result.json ~/exports/slack.zip --me john@acme.example
aipk extract && aipk review && aipk interview
aipk consent sign && aipk build                       # → john.aipk, signed

# Give it to the team
aipk attach john.aipk --repo ~/work/infra --launcher   # engineers need nothing installed
```

Base employees shipped in the binary, every item quoting official documentation: `sre-senior`, `kubernetes`,
`postgres-dba`, `linux-network`, `security-baseline`.

## Guides

| | |
|---|---|
| [Engineer](docs/user/engineer.md) | asking the twin, what to do when a command is blocked |
| [Team lead](docs/user/teamlead.md) | attach, update, detach, status, knowledge gaps |
| [Senior](docs/user/senior.md) | exports, review, interview, consent and revocation |
| [Security & privacy](docs/user/security.md) | what is stored where, signatures, and why the local guard is *soft* |

Design and plan: [docs/v2](docs/v2/README.md). The v1 "trust layer for portable AI specialists" is frozen on the
`v1` branch and tag `archive/v1-final`; its docs are in [docs/v1](docs/v1/README.md).

## Honest limits

The guard runs as an agent-harness hook. It stops the agent, not a person; it can be switched off by editing the
harness config; harnesses without hooks only get an instruction to call `check_command`. A hard guarantee needs the
gateway planned for stage 2. Details: [Security & privacy](docs/user/security.md).

## Building from source

```sh
cargo build --release -p aipk-cli      # → target/release/aipk
cargo test --workspace
```

## License

[Business Source License 1.1](LICENSE) — free for evaluation, and for individuals or organizations with fewer than
10 employees and under $1M in annual revenue. Converts to Apache License 2.0 on 2030-07-29. See
[LICENSING.md](LICENSING.md). Contact: support@aipk.dev.
