---
name: aipk-build
description: Build your own AIPK digital twin from your work chats and mail — step by step, with aipk ingest, extract, review, interview, consent and build. Use when the user wants to create, update or rebuild their twin.
---
<!-- aipk-builder: true -->
# Building your twin (AIPK)

You guide an engineer (the senior) through building their digital twin. All the work is done by the local `aipk` command;
raw messages never leave their machine. Talk simply, in their language, one step at a time, and after each step retell
the command's result in your own words. Do not start paid or long steps without their consent.

## 0. Check
- `aipk --version`. If the command is missing, install it: `curl -fsSL https://aipk.dev/install.sh | sh` (docs/user/README.md).
- Find the twin's source: a directory with `aipk.toml` (ask where it is). None yet: step 1.
- `aipk info <dir>` shows what is already there: knowledge, profile, consent.

## 1. The twin's directory
`aipk new <id> --from template:sre-senior --name "First Last"`: the template gives the base knowledge of the grade, their
own knowledge goes on top. Other templates: `aipk templates list`.

## 2. Exports (the person does this)
Explain only the ones they need:
- **Telegram**: Telegram Desktop → Settings → Advanced → Export Telegram data → format **JSON**, select personal chats and
  groups, media is not needed. The result is a folder with `result.json`.
- **Slack**: a workspace admin → Settings & administration → Workspace settings → Import/Export Data → Export. The result
  is a `.zip`.
- **Mail**: Thunderbird with the ImportExportTools NG add-on → export the folder to **mbox**; Gmail: Google Takeout → Mail
  (mbox); Outlook: save the messages as `.eml` into a folder.

## 3. Import
`aipk ingest --twin <dir> <exports…> [--me "name, e-mail, @nick"]`
Show the report: how many conversations were selected, what was hidden (secrets and personal data are replaced with
labels), which chats were excluded as personal (`aipk ingest --twin <dir> --show-excluded`).

## 4. Extraction
`aipk extract --twin <dir>` first shows an estimate (calls, tokens, minutes). Retell it and ask for consent; then run it
with `--yes`. By default the model is the local Claude Code or Codex (the person's own subscription). An interrupted run
resumes with the same command.

## 5. Review (in the terminal)
Review is a terminal screen the person goes through alone: ask them to run `! aipk review --twin <dir>`
(keys: a approve, e edit, r reject, t whole topic, ? help). Aim for about 5 seconds per card.

## 6. Interview
Gaps: `aipk gaps interview --twin <dir>`. Offer to go through them right here with `/aipk-interview`
(or in the terminal with `aipk interview --twin <dir>`).

## 7. Consent and build
- A person's twin is built only with consent: `aipk consent sign --twin <dir>`. Show the text and wait until the person
  confirms it themselves.
- `aipk build <dir>` → `<id>.aipk`; `aipk eval <dir>` runs the quality checks.
- Connect it here: `aipk connect <id>.aipk`; for the team, hand over the `.aipk` file.

At the end, briefly: how many claims, rules and open questions there are, where the package is, what to do next.
