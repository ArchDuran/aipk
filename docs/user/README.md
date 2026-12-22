# AIPK user guide

AIPK builds a twin of a senior engineer: their knowledge, prohibitions and way of explaining. The twin plugs into
coding agents (Claude Code, Codex, Cursor, Gemini CLI, Hermes, VS Code) and does three things:

- **guard**: before an agent runs a risky command, checks it against the senior's rules and stops it with a link to
  the knowledge behind the decision;
- **advisor**: when a task touches a topic the senior knows, the agent pulls in their pitfalls on its own;
- **colleague**: `/john how do I grow a postgres disk safely?` answers in the senior's manner, citing sources.

The examples use a twin of a fictional senior named John (`john.aipk`).

| You are | Read |
|---|---|
| An engineer; the repo already has a twin | [Engineers](engineer.md) |
| A team lead attaching a twin for the team | [Team leads](teamlead.md) |
| A senior building your own twin | [Seniors](senior.md) |
| Security, or whoever decides whether this can be adopted | [Security and privacy](security.md) |

Installing, if you need `aipk` locally (engineers in a repo with an attached twin need nothing):

```sh
curl -fsSL https://aipk.dev/install.sh | sh     # Linux, macOS; checks the release signature if minisign is installed
npx aipk --version                              # or the npm wrapper
```

The same guide is on the website: [aipk.dev/docs.html](https://aipk.dev/docs.html).
