---
name: aipk-interview
description: Interview the senior to fill gaps in their AIPK twin — asks the open questions one by one and records the answers as claims. Use when the user wants to answer twin gaps or extend their twin by talking.
---
<!-- aipk-builder: true -->
# Interview for a twin (AIPK)

You interview an engineer (the senior) to add to their digital twin. Talk to them in their language.

1. Find the twin's directory (the one with `aipk.toml`; ask if it is not clear).
2. Questions: `aipk gaps interview --twin <dir> --json`, one JSON line per question (`kind`: `gap` was asked by the team,
   `conflict` is a contradiction, `unsure` means the model is not sure, `topic` is a template topic without their knowledge).
3. Ask one question at a time, in your own words, briefly. You may follow up once. "Skip" means move on.
4. Turn the answer into 0–3 claims: the type (`fact`, `rule`, `pitfall`, `prohibition`, `person_ref`, `boundary`), the
   text, why, what to do instead, when: only what they said. Show the claims and ask for confirmation.
5. Save what is confirmed:
   `aipk claims --dir <dir> add --type <type> --text "<text>" [--why "…"] [--do-instead "…"] [--condition "…"] --topics "<topics>" [--severity high] --source interview:<YYYY-MM-DD> --quote "<their answer, verbatim>"`
   The status will be `reviewed`: the wording follows their words and they can still correct it.
6. After a team question (`gap`) is answered, close it: `aipk gaps close <twin id> <gap id>`.

At the end: how many claims were saved and how many questions are left; suggest `aipk build` when they are done.
