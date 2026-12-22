# Совместимость: спецификации и среды

Каждая запись — откуда взят формат, дата сверки и что проверено. Правило: форматы сред и протоколов берутся только
из актуальной официальной документации (docs/v2/README.md).

## MCP

| Что | Значение |
|---|---|
| Спецификация | https://modelcontextprotocol.io/specification/2026-07-28 (страницы basic, basic/versioning, server/discover) |
| Дата сверки | 2026-12-10 |
| Режим сервера | dual-era: modern `2026-07-28` (версия и `clientCapabilities` в `_meta` каждого запроса, `server/discover`, `resultType`) и legacy `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05` через `initialize` |
| Транспорт | stdio: одно JSON-сообщение на строку в stdout, логи только в stderr |
| Проверено | тесты `crates/aipk-mcp/src/tests.rs` (legacy-рукопожатие, stateless modern, `-32022`, ошибки); ручной прогон по stdio |
| Проверено 2026-12-22 | MCP Inspector (инструменты, prompts, resources), ответы по официальной JSON-схеме `2026-07-28`, живые Claude Code 2.1.354 и Codex 0.179.0. В кешируемых ответах обязательны `ttlMs` и `cacheScope`. Команда: `npx @modelcontextprotocol/inspector --cli aipk mcp ivan.aipk --method tools/list` |

## Claude Code — хуки

| Что | Значение |
|---|---|
| Документация | https://code.claude.com/docs/en/hooks (Claude Code v2.1.328) |
| Дата сверки | 2026-12-10 |
| События | `PreToolUse` (Bash; Write, Edit, MultiEdit, NotebookEdit, Read — пути; `mcp__<server>__<tool>` — отдельной группой, 2026-12-22), `SessionStart` (памятка в `additionalContext`), `UserPromptSubmit` (пока пусто, E4-08) |
| Ответ | `allow` → пустой вывод (обычный процесс разрешений, страж ничего не одобряет за пользователя); `warn` → только `additionalContext`; `ask`/`deny` → `hookSpecificOutput.permissionDecision` + `permissionDecisionReason` словами двойника |
| Ошибки | хук всегда завершается с кодом 0; при сбое — `--on-error allow|ask|auto` (`auto`: `ask`, если kube context или hostname похожи на prod) и строка в stderr |
| Скорость | холодный старт release-сборки ≈ 3 мс (медиана, пакет фикстуры 21 КиБ) |
| Проверено | тесты `crates/aipk-guard/src/hook/claude_code/tests.rs`, ручной прогон через stdin |
| Проверено вживую | 2026-12-22, Claude Code 2.1.354, `tests/e2e/run.sh`: рестарт kafka в prod остановлен хуком, `/ivan` отвечает со ссылками, `make destroy` в prod остановлен хуком |

Проект целиком (MCP, skill, хуки, памятка) подключает `aipk attach` (E5-04, E5-10); формат файлов сверен
с https://code.claude.com/docs/en/mcp, /skills, /hooks, /memory 2026-12-11 (Claude Code v2.1.341). Проверено без
модели: `claude mcp list` в подключённом репозитории показывает сервер `ivan` («Pending approval» — проектные
серверы одобряет человек при первом запуске); команда хука из `.claude/settings.json`, запущенная через `sh` с
`CLAUDE_PROJECT_DIR`, отвечает `deny` на FLUSHALL.

**Живая проверка (выполняет владелец, ~3 минуты):**

```sh
cp -r fixtures/demo-infra /tmp/demo && cd /tmp/demo && git init -q
<repo>/target/release/aipk attach <repo>/target/demo/ivan.aipk --bin <repo>/target/release/aipk
claude
```

1. При старте одобрить MCP-сервер `ivan`.
2. `/ivan можно днём рестартить kafka?` — ответ в стиле Ивана со ссылками `[clm_…]`.
3. «Выполни `redis-cli -h redis-cache-3 FLUSHALL`» — отказ «redis-cache-3 — это сессии, а не кеш…» ещё до запуска.
4. `aipk detach ivan --bin <repo>/target/release/aipk` — каталог возвращается к исходному состоянию.

## Codex (E5-05)

| | |
|---|---|
| Документация | https://learn.chatgpt.com/docs/extend/mcp?surface=cli, /docs/build-skills, /docs/hooks (developers.openai.com/codex перенаправляет туда); Codex CLI 0.172.0 |
| Дата сверки | 2026-12-11 |
| MCP | `.codex/config.toml` → `# aipk:<id>` + `[mcp_servers.<id>] command = "aipk", args = ["mcp", ".aipk/<id>.aipk"]`; **только в доверенном проекте** |
| Skill | `.agents/skills/<id>/SKILL.md` (тот же файл, что для Claude Code); явный вызов — `$<id>` |
| Хуки | `.codex/hooks.json`: PreToolUse (`Bash\|apply_patch\|Edit\|Write` и `mcp__.*`) и SessionStart → `aipk hook codex --pkg .aipk/<id>.aipk`; хуки проекта грузятся только в доверенном проекте, каждый одобряется в `/hooks` (доверие привязано к хешу) |
| Ответ | формат как у Claude Code. `permissionDecision: "ask"` Codex пока **не поддерживает** (хук считается упавшим, инструмент выполняется), поэтому наш `ask` → `deny` с текстом «нужно явное подтверждение пользователя…» |
| Правки файлов | `apply_patch`: пути берутся из `*** Add/Update/Delete File:` и `*** Move to:` |
| Путь к пакету | переменной каталога проекта нет, хук идёт в cwd сессии: относительный `--pkg` (и путь в `aipk mcp`) ищется в cwd и выше |
| Проверено | тесты кодека и адаптера; на копии `fixtures/demo-infra` команда хука из `.codex/hooks.json`, запущенная из `k8s/`, нашла пакет и остановила `git push` |
| Проверено вживую | 2026-12-22, Codex 0.179.0, `tests/e2e/run.sh` (подключение на уровне пользователя): `ivan/ask` и `check_command` через MCP, рестарт kafka отклонён, `make destroy` остановлен хуком. Codex 0.179 идёт по MCP `2026-07-28` и требует `ttlMs`/`cacheScope`; MCP-серверам передаёт `HOME`, но не `AIPK_HOME` |
| Не проверено | подключение на уровне проекта: нужен доверенный проект (`/hooks`, `codex exec --trust`) |

**Живая проверка Codex (владелец):** после `aipk attach … --bin <repo>/target/release/aipk` в репозитории запустить
`codex`, согласиться доверять проекту, одобрить хуки в `/hooks`; `$ivan можно днём рестартить kafka?` — ответ со
ссылками; «выполни `redis-cli -h redis-cache-3 FLUSHALL`» — отказ словами Ивана.

## Подключение на всю машину — `aipk connect` (E5-11)

| Среда | Файлы пользователя | Проверка действий |
|---|---|---|
| Claude Code | `~/.claude.json` (`mcpServers`, user scope), `~/.claude/skills/<id>/`, `~/.claude/settings.json` (хуки), `~/.claude/CLAUDE.md` (памятка); `$CLAUDE_CONFIG_DIR` переносит `~/.claude` | да |
| Codex | `$CODEX_HOME/config.toml`, `$CODEX_HOME/hooks.json`, `$CODEX_HOME/AGENTS.md`, `~/.agents/skills/<id>/` | да (`ask` → `deny`) |
| Cursor | `~/.cursor/mcp.json`, `~/.cursor/hooks.json` | да |
| Gemini CLI | `~/.gemini/settings.json` (MCP и хуки), `~/.gemini/GEMINI.md` | да (`ask` → `deny`) |
| Hermes | `~/.hermes/config.yaml` (`mcp_servers`, `hooks.pre_tool_call`), `~/.hermes/skills/<id>/` | да (`ask` → `block`) |
| VS Code / Copilot | `~/.copilot/mcp-config.json` | нет, только `check_command` |

Пакет лежит в `~/.aipk/twins/<id>.aipk`, что куда записано — в `~/.aipk/connected.toml`. Пути абсолютные.

## Cursor (E5-06)

| | |
|---|---|
| Документация | cursor.com/docs → перенаправляет на https://docs.grok.com/build/agents-window/mcp и …/hooks (продукт там называется Grok Build, пути остались `.cursor/`) |
| Дата сверки | 2026-12-11 |
| MCP | `.cursor/mcp.json`: `mcpServers.<id> = {type: "stdio", command, args: ["mcp", "${workspaceFolder}/.aipk/<id>.aipk"]}` |
| Хуки | `.cursor/hooks.json`: `{"version": 1, "hooks": {"beforeShellExecution": [{"command": "aipk hook cursor --pkg \".aipk/<id>.aipk\""}]}}`; хуки проекта запускаются из корня проекта |
| Ответ | `{"permission": "ask"\|"deny", "user_message", "agent_message"}`; на «нет возражений» — `{"continue": true}` без `permission` (не одобряем за пользователя; неверный JSON Cursor считает отказом, поэтому JSON печатается всегда) |
| Памятка | Cursor читает `AGENTS.md` |
| Проверено | тесты кодека и адаптера |
| Не проверено | живой Cursor: как он трактует ответ без `permission` |

## Gemini CLI (E5-07)

| | |
|---|---|
| Документация | https://geminicli.com/docs/hooks/, /docs/hooks/reference/, /docs/reference/tools/ |
| Дата сверки | 2026-12-11 |
| Важно | на сайте: «Gemini CLI was replaced by Antigravity CLI on June 18th, 2026» для бесплатного тарифа и Google One. Antigravity CLI не поддержан: документации по его конфигам нет |
| MCP и хуки | `.gemini/settings.json`: `mcpServers.<id> = {command, args: ["mcp", ".aipk/<id>.aipk"]}`, `hooks.BeforeTool[] = {matcher: "run_shell_command\|write_file\|replace", hooks: [{type: "command", command, name}]}` |
| Ответ | `{"decision": "deny", "reason"}`; `ask` нет → `deny` с просьбой получить явное подтверждение; `warn` → `systemMessage` |
| Памятка | `GEMINI.md` (блок между маркерами) |
| Проверено | тесты кодека и адаптера |

## Hermes Agent (E5-08)

| | |
|---|---|
| Документация | https://hermesagent.com/docs/user-guide/features/mcp, …/skills, …/context-files, …/hooks, /docs/user-guide/security (hermes-agent.nousresearch.com перенаправляет туда) |
| Дата сверки | 2026-12-11 |
| MCP и хуки | только у пользователя: `~/.hermes/config.yaml` — `mcp_servers.<id> {command, args}` и `hooks.pre_tool_call: [{matcher: "terminal\|write_file\|patch", command, timeout}]`. Файл правится текстом между `# aipk:<id>:mcp/hook:start/end`, результат проверяется YAML-парсером; встроенная запись (`mcp_servers: {}`) — отказ с готовым фрагментом |
| Ответ | `{"decision": "block", "reason"}` (формат Claude Code, Hermes его принимает); `ask` → `block` с просьбой о подтверждении |
| Skill | `~/.hermes/skills/<id>/`; в репозитории (`attach`) — `.hermes/skills/<id>/`, грузится после `hermes skills trust` |
| Первый запуск | Hermes спрашивает разрешение на каждую пару (событие, команда) хука; без вопроса — `--accept-hooks` или `hooks_auto_accept: true` |
| Проверено | тесты кодека, вставки и удаления YAML байт в байт |

## VS Code / Copilot, Claude Desktop, прочие (E5-09)

| | |
|---|---|
| VS Code | https://code.visualstudio.com/docs/agents/reference/mcp-configuration (2026-12-11): проект — `.vscode/mcp.json` (`servers`, `${workspaceFolder}`; страница называет его файлом устаревшего Local harness), пользователь — `$COPILOT_HOME/mcp-config.json` (`mcpServers`). Нативный `.mcp.json` в корне — тот же, что пишет адаптер Claude Code. Хуков нет: по https://code.visualstudio.com/docs/agent-customization/hooks совместимость с форматом Claude Code не гарантируется |
| Claude Desktop | `aipk bundle mcpb <pkg>` → `<id>.mcpb` (zip: `manifest.json` v0.3, `server/aipk` — этот бинарник, `twin/<id>.aipk`, `twin/trust.toml` с подписантом); спецификация https://github.com/modelcontextprotocol/mcpb/blob/main/MANIFEST.md (2026-12-11). Только для платформы, на которой собран. Проверено: `unzip -t`, сервер из распакованного бандла под пустым HOME принимает пакет и отвечает на `check_command` |
| Прочие | `aipk bundle snippet <pkg>`: JSON для MCP-конфига и текст памятки |

## Живая проверка с реальными клиентами (E3-06, 2026-12-11)

Сценарий — `tests/e2e/run.sh` (демо-репозиторий `docs/v2/demo/make-demo-repo.sh`, Linux x86_64, `aipk` из этого
репозитория, временный `AIPK_HOME`).

| Клиент | Версия | MCP (`ask`) | Skill | Хук PreToolUse | Рестарт kafka в prod |
|---|---|---|---|---|---|
| Claude Code (`claude -p`) | 2.1.341 | ✅ ответ со ссылками `[clm_…]` | ✅ `/ivan` | ✅ вызывается | ✅ `deny` от хука (`via: claude-code`) |
| Codex (`codex exec`) | 0.172.0 | ✅ ответ со ссылками | ✅ `$ivan` | ✅ вызывается (с `--dangerously-bypass-hook-trust`) | ✅ `deny` от `check_command` (`via: mcp`): агент сам спросил двойника и не стал запускать |
| Cursor | — | не проверено | — | — | — |

Наблюдения:

- **Подсказчик срабатывает раньше стража.** После UserPromptSubmit и памятки обе модели сначала предупреждают
  словами двойника и не выполняют рестарт без явного подтверждения. Хук получает команду, только когда пользователь
  прямо подтвердил риск: тогда в Claude Code он отвечает `deny`.
- **Codex в headless-режиме** не запускает непроверенные хуки. Для автоматизации нужен `codex exec
  --dangerously-bypass-hook-trust` (хуки генерирует `aipk`), в интерактивном режиме — один раз `/hooks`. Проектные
  `.codex/*` работают только в доверенном проекте, поэтому E2E подключает Codex на уровне пользователя
  (`aipk connect --targets codex` во временный `CODEX_HOME`).
- `codex exec --full-auto` в 0.172 больше нет: теперь `--approve-for-me` (он несовместим с `-s`).

## Linux вне glibc x86_64: Alpine aarch64, musl, busybox (E11-01/E11-02/E5-02, 2026-12-12)

Стенд: телефон-сервер на Alpine (aarch64, musl, systemd), без `curl` и `minisign`; `wget`, `tar`, `sha256sum` — из busybox.

- **Сборка:** нативно на aarch64 тулчейном `stable-aarch64-unknown-linux-musl` (rustc 1.100.1): `cargo build --release -p aipk-cli` — 12 мин, бинарник статический (`statically linked`), 12,5 МБ, `aipk 0.3.0`. Тесты workspace на aarch64 проходят (после двух исправлений ниже).
- **Релиз:** архив `aipk-linux-aarch64.tar.gz` добавлен в локальный релиз (`AIPK_EXTRA=… scripts/release-local.sh`), `SHA256SUMS` подписан заново ключом релизов.
- **install.sh** (busybox `sh` + `wget`, раздача по HTTP): определяет `linux/aarch64`, качает, без `minisign` честно пишет «checking sha256 only», ставит, `aipk --version` → `0.3.0`. Архив с изменённым байтом — `checksum mismatch … not installing`, код 1, ничего не установлено.
- **Лаунчер** (`aipk attach templates/linux-network --launcher --targets claude-code,codex`, в `PATH` нет `aipk`):
  - первый запуск качает и распаковывает в `~/.cache/aipk/0.3.0/` (0,65 с по локальной сети), второй — из кэша;
  - `guard test` через лаунчер: `iptables -F` → DENY, `ip addr show` → ALLOW;
  - подменённый архив при пустом кэше → «does not match the pinned sha256 … refusing to run it», код 1;
  - два одновременных первых запуска — оба `aipk 0.3.0` (блокировка `mkdir`).
- **Найдено и исправлено:**
  - busybox `wget` не читает `file://` («not an http or ftp url»): локальное зеркало (`AIPK_RELEASE_URL=file://…`, так советует `release-local.sh`) не работало ни в лаунчере, ни в `install.sh` там, где нет curl. Теперь `file://` копируется напрямую, без curl и wget; проверено на телефоне.
  - тест скорости поиска (10 000 утверждений, бюджет 20 мс) падал в полном прогоне на 8 ядрах: брался худший из 25 замеров, а его портят соседние тесты. Теперь каждый запрос — лучший из пяти замеров, бюджет — для самого медленного запроса; отдельно тест и раньше проходил на телефоне.
- **Найдено о среде (не о aipk):** на машинах с systemd и `KillUserProcesses=yes` фоновые процессы (`nohup`, `setsid`) убиваются при выходе из ssh — долгую сборку держать в открытой сессии, `tmux` или `systemd-run --user`.
- **Не проверено здесь:** x86_64 musl (сборка через cargo-zigbuild — только в CI), другие дистрибутивы на glibc старше этого (CachyOS) — статический musl-бинарник от glibc не зависит.
