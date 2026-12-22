# Team leads

Attaching is one command and one commit. After that, engineers install nothing.

## Attach

```sh
aipk attach john.aipk --repo ~/work/infra --launcher
cd ~/work/infra && git add .aipk .mcp.json .claude .codex .agents AGENTS.md CLAUDE.md && git commit -m "Attach John's twin"
```

- `--launcher` adds `.aipk/bin/aipk` (sh, cmd, ps1) to the repo. On first use it downloads the same `aipk` version
  and checks the release signature and a pinned sha256. Without it, every engineer needs `aipk` on their `PATH`.
- `--targets` picks the agents to write configs for. By default: those the repo already uses (Claude Code and Codex
  if none); `all` for every supported agent.
- `--dry-run` shows the changes as a diff and writes nothing.
- Existing configs are not overwritten: aipk merges its own marked blocks into them, and `detach` removes exactly
  those.

The package must be signed. A package signed by a key you don't trust yet needs a one-time confirmation:
`aipk connect john.aipk --trust`, or an entry in `~/.aipk/trust.toml`.

## Update

When the senior rebuilds the package, attach the new version with the same command:

```sh
aipk attach john.aipk --repo ~/work/infra --launcher
git commit -am "John's twin: new version"
```

## Check

```sh
aipk status --repo ~/work/infra        # twins, agents, version, signature; is the persona layer off?
aipk info .aipk/john.aipk              # what is inside the package
aipk eval .aipk/john.aipk              # run the package's guard and question cases
```

A package lives as long as the senior's consent (90 days by default). When it expires, the twin's persona layer
turns off and `status` warns about it.

## Gaps: what the twin doesn't know

Every unanswered question is recorded on the engineer's machine in `~/.aipk/gaps`. Collect them for the senior:

```sh
aipk gaps list                            # on your machine
aipk gaps export john -o gaps-john.jsonl  # an engineer sends this file to you or the senior
aipk gaps import gaps-*.jsonl             # on the senior's machine; duplicates are skipped
```

## Detach

```sh
aipk detach john --repo ~/work/infra   # removes only aipk's entries; with the last twin, the launcher too
```

## Without a repo

An engineer can connect a twin to their own agents at user level: `npx aipk connect john.aipk`.
To remove it: `aipk disconnect john`.
