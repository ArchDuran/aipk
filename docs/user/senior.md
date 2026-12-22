# Seniors

You build your twin once, in one to two hours. Everything runs on your machine: exports go nowhere except to the LLM
you choose for extraction (by default, your own Claude Code or Codex).

## The path

```sh
aipk new john --from template:sre-senior --name "John"     # twin source based on a template
cd john
aipk ingest ~/exports/telegram/result.json ~/exports/slack.zip ~/mail.mbox --me john@acme.example,@john_s
aipk extract                 # candidates: facts, rules, prohibitions, pitfalls, manner
aipk review                  # cards in the terminal
aipk interview               # fill the gaps by answering questions
aipk consent sign            # your consent
aipk build                   # → john.aipk, signed with your key
```

You can go through the whole path inside your own agent: `aipk connect --builder` installs the `/aipk-build` and
`/aipk-interview` skills in Claude Code, Codex and Hermes, and the agent walks you through each step.

You don't have to start with your chat history. You can skip `ingest` and `extract`: `aipk interview` works from the
template's topics alone, and `aipk claims add` records knowledge from a postmortem by hand.

## Templates

Your twin inherits a base employee: its knowledge, guard rules and topic taxonomy. Your own words take precedence
over the template.

| Template | Covers |
|---|---|
| `sre-senior` | Kubernetes, PostgreSQL, Redis, Helm, Git, Argo CD, OpenTofu, SRE practice |
| `kubernetes` | Kubernetes in depth: rollouts, resources, etcd, RBAC, networking |
| `postgres-dba` | PostgreSQL: VACUUM, locks, replication, backups, migrations |
| `linux-network` | Linux and networking: disks, systemd, memory, sysctl, firewall, DNS, sshd |
| `security-baseline` | Secrets, containers, RBAC, TLS, web apps, CI/CD |

`aipk templates list` shows every template; `aipk templates show <id>` shows one in detail. Every item in a template
quotes official documentation.

## Exports

- **Telegram Desktop**: Export chat history → JSON → `result.json`.
- **Slack**: a workspace export (`.zip`).
- **Mail**: `.mbox`, `.eml`, or a folder of `.eml` files.

`ingest` keeps only threads where you wrote something substantial. Secrets (keys, tokens, passwords) are always
replaced with `[SECRET]`; third parties' phone numbers, personal addresses and card numbers are masked; personal
chats are excluded. To see what was excluded and why: `aipk ingest --show-excluded`. To bring a chat back, add it to
`staging/include.json`.

The `staging/` directory never goes into git: it is already in `.gitignore`.

## Review

`aipk review` shows one card at a time: the text, the reasoning, a verbatim quote and the source.

| Key | Action |
|---|---|
| `a` | approve |
| `e` | edit in `$EDITOR` |
| `r` | reject |
| `v` | visibility: public / team / restricted |
| `s` | skip |
| `u` | undo the last action |
| `/` | filter by topic |
| `?` | help |

Whole-topic mode: once five cards in a topic are right, you can approve the rest of it in one go. Progress is saved
after every action.

## Interview

`aipk interview` asks about template topics where you have no knowledge of your own, about contradictions, unsure
candidates, and questions the twin couldn't answer for your team (`aipk gaps import`). An LLM turns each answer into
knowledge; without an LLM the answer is stored as is (`--llm none`). Answers go to review, where you confirm the
wording.

## Consent and revocation

- `aipk consent sign` shows what was collected, where it will be used and how to revoke it, then signs your consent
  with your key. A personal twin can't be built without it.
- Consent lasts `expires_after_days` (90 days by default, in `aipk.toml`). After that the persona layer in the
  package stops working until you sign again and rebuild.
- `aipk consent revoke`: nothing can be built any more, and packages already handed out stop at their expiry.
  Instant revocation comes with the team server (stage 2).

## After the build

```sh
aipk eval john.aipk          # guard cases, questions, safe commands: quality thresholds
aipk claims list             # knowledge; claims edit / deprecate to fix or retire items
aipk lint                    # quality problems in the source
```

Hand `john.aipk` to your team lead ([Team leads](teamlead.md)). Keeping the twin source in git (without `staging/`)
works well.
