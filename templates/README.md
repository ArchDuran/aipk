# Base employees (templates)

Every directory is the source of a twin with `kind = "base"` (docs/v2/ARCHITECTURE.md §5, §10). The templates are built
into the binary and are used through `extends = ["template:<id>@<version>"]` or `aipk new <id> --from template:<id>`.

| Template | What it sets |
|---|---|
| `grade-junior` | style: step by step, checks understanding; actions: level 1 (suggest only) |
| `grade-middle` | style: options with pros and cons; actions: up to 2 (read-only) |
| `grade-senior` | style: trade-offs, argues, stops you; actions: 2 by default, 3 at most (with approval) |
| `grade-lead` | style: "what for?", risks and cost; actions: 1, reviews plans |
| `sre-senior` | SRE on top of `grade-senior`: 66 claims, 31 guard rules |
| `kubernetes` | 65 claims, 25 guard rules |
| `linux-network` | 61 claims, 26 guard rules |
| `postgres-dba` | 60 claims, 25 guard rules |
| `security-baseline` | 70 claims, 26 guard rules |

Every claim carries a URL and a verbatim quote from official documentation. Each competence template also has guard cases
and questions in `evals/`; run them with `aipk eval template:<id>`.

A **grade** is a style (`persona.yaml` without personal traits) and limits on action levels (`policy.yaml`). Layers combine
numeric limits by taking the minimum, so the company and the person can only make a grade stricter.

A **competence** inherits a grade and adds knowledge (`claims.jsonl`), guard rules (`guards.yaml`), eval cases (`evals/`)
and `topics.yaml`, the topics with synonyms for search. How to fill one in: `docs/v2/TEMPLATE_GUIDE.md`.

`kubernetes`, `linux-network`, `postgres-dba` and `security-baseline` are generated: edit the spec in
`fixtures/gen/templates/`, not the files here.
