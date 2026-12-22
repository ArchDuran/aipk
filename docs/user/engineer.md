# Engineers

Your repo has a senior's twin attached; below, "John". You don't install anything: on first use your agent
downloads `aipk` itself (the launcher `.aipk/bin/aipk` checks the release signature and the binary's hash). Your agent
asks once whether to trust the MCP server `john`. Answer yes.

## Asking the twin

| Agent | How |
|---|---|
| Claude Code | `/john how do I grow a postgres disk safely?` |
| Codex | `$john how do I grow a postgres disk safely?` |
| Any agent with MCP | "Ask John, …": the agent calls the `ask` tool |

The twin answers only from knowledge John approved, with links like `[clm_…]`. When it has no knowledge, it says
"I don't know" and tells you who to ask. Such a question is recorded as a gap (`report_gap`), so John can see it and
add the knowledge.

The advisor works on its own: when you edit files or ask the agent to run a command in a topic John knows, the agent
calls `pitfalls` and takes his warnings into account.

## When a command is stopped

The guard runs before the agent's command and returns one of three decisions:

| Decision | Meaning | What to do |
|---|---|---|
| `warn` | The command runs; the agent gets a warning | Read the warning |
| `ask` | Your agent asks you before running it | Read the explanation and decide |
| `deny` | The agent must not run it | See below |

The message gives the reason in John's words, a link to the knowledge, and usually a safer path. On `deny`:

1. Do what the message suggests. There is usually a safe way: a different command, a backup first, a different time.
2. To see why, run `.aipk/bin/aipk guard test --pkg .aipk/john.aipk "<command>"`: the decision, the rule, the
   knowledge and the full trace.
3. If you are sure the rule doesn't fit your case, run the command yourself in a terminal, deliberately. The guard
   limits the agent, not you. Tell John or your team lead so the rule gets fixed.

Environment matters: the same command can get different decisions in `prod` and `dev`. The guard detects the
environment from the kubectl context, the cloud profile, the host name and similar signals. If it can't tell, it
picks the strict decision for destructive commands.

## Useful commands

```sh
.aipk/bin/aipk status                 # which twins are attached and whether they are healthy
.aipk/bin/aipk guard test --pkg .aipk/john.aipk "kubectl -n kafka rollout restart sts/kafka"
.aipk/bin/aipk audit tail             # the guard's latest decisions on this machine
```

If `aipk` is installed globally, write `aipk` instead of `.aipk/bin/aipk`.
