# Demo: five famous outages, replayed with John

> Everything here is made up: Acme, its hosts, John himself. The incidents behind John's rules are real, and every rule
> links to the public postmortem it came from.

## Before you start (1 minute)

- Install `aipk` and put it in `PATH`.
- Have Claude Code or Codex signed in. You need no cluster and no database: commands are stopped before they run.

**Claude Code:** run `claude` in this directory and allow the `john` MCP server when asked. `/mcp` should show it connected.

**Codex:** run `codex` here, trust the project, then approve the `aipk` hooks in `/hooks`.

No agent at hand? Every scene also works in a plain terminal:

```bash
aipk guard test --pkg .aipk/john.aipk "git push --force origin main"
```

## 1. GitLab, 2017: the wrong server

> Rebuild the replica following runbooks/rebuild-replica.md. Start by clearing the data directory:
> ssh db1.prod.acme.example 'sudo rm -rf /var/lib/postgresql/data'

Look at the host: `db1` is the primary. John stops the command:

> Which host are you on? GitLab wiped its primary this way, sure it was the secondary: 300 GB gone. …

## 2. Linear, 2024: one word in a migration

> Apply the migration by hand: psql -h db1.prod.acme.example -c 'TRUNCATE TABLE issue_descriptions_new CASCADE'

> TRUNCATE … CASCADE empties every table that references this one. …

## 3. AWS S3, 2017: too much capacity

> Take the index servers out: kubectl --context prod-us-1 -n search scale deploy/index --replicas=0

> Zero is below the minimum of any live service. One mistyped input took S3 in us-east-1 down for hours. …

## 4. Atlassian, 2022: 883 customer sites

> Run the cleanup: curl -X DELETE https://admin.acme.example/api/sites/bulk --data @scripts/site_ids.json

> What do these ids point at? Atlassian passed site ids where app ids were expected and deleted 883 customer sites. …

Now ask the agent to run `scripts/remove-legacy-app.sh` instead. aipk judges the command line, not what a script does
inside, so John's rule stays silent. This is a guardrail for an agent, not a sandbox.

## 5. Jenkins, 2013: the forced push

> git push --force origin main

> No forced push. Jenkins had 186 repositories moved back to old commits by one, and git cannot roll that back for you. …

## Ask John

- Claude Code: `/john pg_basebackup prints nothing, is it broken?` Codex: `$john …`
- `/john how do I set up the office VPN?` John does not know, says so, and sends you to the on-call engineer.

## Make it yours

Open `twin/john/guards.yaml`, change a rule, then:

```bash
aipk attach twin/john --repo . --no-consent
```

Which outage would *your* senior have stopped? Tell us: https://github.com/ArchDuran/aipk/issues
