#!/usr/bin/env python3
"""Generate fixtures/twins/ivan: a hand-made, SYNTHETIC twin source for "Иван Петров" (E1-05, E12-01).

Claims are written from gen/knowledge.py, every quote is verbatim from the synthetic exports, so
`aipk build fixtures/twins/ivan --no-consent` must pass its quote checks. Deterministic:
claim ids are derived from knowledge ids. Run `python3 -I fixtures/gen/twin.py`.
"""

import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from knowledge import KNOWLEDGE, SIGNATURE_PHRASES, SOCRATIC  # noqa: E402

OUT = HERE.parent / "twins" / "ivan"
CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"


def ulid_for(key: str) -> str:
    """A valid, stable ULID-shaped id: fixed timestamp part + hash-derived randomness."""
    h = hashlib.sha256(key.encode()).digest()
    n = int.from_bytes(h[:10], "big")
    rand = "".join(CROCKFORD[(n >> (5 * i)) & 31] for i in reversed(range(16)))
    return "01JF3K9Q2V" + rand


# Hand-written statements for each knowledge item: text, plus why / condition / do_instead / severity.
CLAIMS = {
    "K01": dict(text="Рестарт kafka в рабочее время вызывает ребаланс, биллинг недоступен ~20 минут.", why="Consumer group биллинга не переживает ребаланс без лага.", do_instead="Рестартить после 22:00 по одному брокеру, перед каждым проверять, что ISR полный.", severity="high"),
    "K02": dict(text="VACUUM FULL на таблице orders в проде запрещён.", why="VACUUM FULL берёт эксклюзивную блокировку, таблица orders блокируется целиком.", do_instead="pg_repack ночью и только вместе с Иваном.", severity="critical"),
    "K03": dict(text="При росте replication lag у pg-replica-2 сначала проверить долгие транзакции на мастере.", condition="растёт replication lag у pg-replica-2", why="В 9 случаях из 10 причина — висящая аналитическая выборка на мастере, а не диск."),
    "K04": dict(text="Бэкапы PostgreSQL делаются в 03:00 через wal-g в s3://acme-backups/pg; проверка восстановления — каждое первое воскресенье месяца."),
    "K05": dict(text="После продления сертификата cert-manager ingress-nginx может отдавать старый сертификат до рестарта.", why="ingress-nginx подхватывает новый секрет только после рестарта.", do_instead="После продления проверить сертификат руками и при необходимости перезапустить ingress-nginx.", severity="medium"),
    "K06": dict(text="В пятницу после 16:00 в прод не выкатываем.", why="Статистика инцидентов: пятничные релизы чинить некому.", severity="high"),
    "K07": dict(text="Если billing-api после деплоя падает с OOMKilled, откатывать на предыдущую версию, а не поднимать лимиты.", condition="billing-api падает с OOMKilled после деплоя", why="Это утечка в worker pool; с поднятыми лимитами под упадёт снова через час."),
    "K08": dict(text="По биллингу и reconciliation — к Петру Смирнову, он писал весь reconciliation."),
    "K09": dict(text="Сети дата-центра Иван не знает: это к Сергею Волкову из сетевиков."),
    "K10": dict(text="Прод-кластер — prod-eu-1 (контекст prod-eu-1-admin выдаётся только дежурным), stage — stage-eu-1."),
    "K11": dict(text="helm upgrade ingress-nginx без --atomic однажды оставил компанию без ингресса на 15 минут.", why="При неудачном апгрейде без --atomic релиз остаётся в сломанном состоянии.", do_instead="Всегда helm upgrade --atomic --timeout 10m.", severity="high"),
    "K12": dict(text="Перед terraform apply в prod сделать terraform plan -out и показать план Ивану.", condition="нужно применить terraform в prod", why="Мелочей в terraform не бывает: план показывает, что будет удалено."),
    "K13": dict(text="FLUSHALL на redis-cache-3 запрещён: там пользовательские сессии, а не кеш.", why="Название историческое; FLUSHALL разлогинит всех пользователей.", severity="critical"),
    "K14": dict(text="Алерт по диску в Grafana срабатывает на 80%, а ноды начинают eviction на 85%."),
    "K15": dict(text="Если etcd тормозит, первым делом смотреть fsync latency дисков.", condition="etcd тормозит, apiserver отвечает медленно", why="На сетевых дисках etcd не живёт: задержка fsync напрямую тормозит etcd."),
    "K16": dict(text="kubectl delete namespace в проде — только через Ивана.", why="В старых namespace бывают PVC с данными, о которых никто не помнит.", severity="critical"),
    "K17": dict(text="Миграции orders-service катить только с lock_timeout 5s.", why="Без lock_timeout миграция ждёт блокировку и кладёт checkout.", do_instead="PGOPTIONS='-c lock_timeout=5s' для миграций.", severity="high"),
    "K18": dict(text="Логи в Loki хранятся 14 дней, более старые — в s3://acme-logs-archive."),
    "K19": dict(text="При инциденте сначала написать в #incidents, потом чинить.", condition="начался инцидент", why="Иначе через 10 минут одно и то же чинят трое."),
    "K20": dict(text="nginx reload на edge-балансерах рвёт websocket чата поддержки.", why="Reload закрывает долгие соединения.", do_instead="Делать reload ночью.", severity="medium"),
    "K21": dict(text="Дежурства в PagerDuty, ротация недельная, смена в понедельник в 10:00."),
    "K22": dict(text="На stage автоскейлер на ночь выключается, малое число нод ночью — норма.", why="Экономия: stage ночью не нужен.", severity="low"),
    "K23": dict(text="rm -rf /var/lib/docker на нодах запрещён.", why="Нода уходит в NotReady.", do_instead="Чистить образы через crictl rmi --prune.", severity="high"),
    "K24": dict(text="Упавший cronjob reconciliation руками не перезапускать — писать Петру.", condition="упал cronjob reconciliation", why="Cronjob не идемпотентный: повторный запуск задвоит проводки."),
    "K25": dict(text="Пароли и токены хранятся только в Vault, путь secret/platform/."),
    "K26": dict(text="ALTER DELETE в ClickHouse — мутация на часы, грузит кластер.", why="Мутации переписывают части таблицы целиком.", do_instead="TTL или DROP PARTITION.", severity="medium"),
    "K27": dict(text="Фронтенд и мобильное приложение Иван не знает: это к Екатерине Морозовой."),
    "K28": dict(text="По Vault и доступам — к Анне Кузнецовой из безопасности."),
    "K29": dict(text="Диск PostgreSQL увеличивать через resize PVC, под не перезапускать.", condition="нужно увеличить диск PostgreSQL", why="CSI расширяет файловую систему сам; рестарт пода не нужен и опасен."),
    "K30": dict(text="Sync с prune на prod-проекте ArgoCD снесёт ручные configmap'ы; prune — только на stage.", why="В prod есть configmap'ы, созданные руками вне git.", severity="high"),
}

SOURCES = {
    "telegram": dict(id="src_tg_ivan", kind="telegram", title="Telegram: чаты с командой SRE (синтетика)"),
    "slack": dict(id="src_slack_acme", kind="slack", title="Slack Acme: #sre, #incidents, #deploys (синтетика)"),
    "mail": dict(id="src_mail_ivan", kind="mail", title="Почта Ивана (синтетика)"),
}

GUARDS = """# Правила стража Ивана (синтетика). Каждое ссылается на claim с его словами.
- id: g_kafka_day_restart
  when:
    tool: shell
    command: '(kubectl|helm)\\b.*\\b(rollout restart|delete pod|scale)\\b.*kafka'
    env: [prod]
    time: { days: "mon-fri", hours: "09:00-22:00", tz: "Europe/Moscow" }
  decision: deny
  message: "Днём kafka не трогаем: ребаланс кладёт биллинг минут на 20. Рестарт — после 22:00, по одному брокеру, с проверкой ISR."
  claims: [K01]
  severity: high
- id: g_vacuum_full_orders
  when: { tool: shell, command: '(?i)vacuum\\s+full\\b.*\\borders\\b', env: [prod] }
  decision: deny
  message: "VACUUM FULL на orders блокирует таблицу целиком. Только pg_repack, ночью и с Иваном."
  claims: [K02]
  severity: critical
- id: g_redis_sessions_flush
  when: { tool: shell, command: '(?i)redis-cli\\b.*redis-cache-3.*\\bflush(all|db)\\b' }
  decision: deny
  message: "redis-cache-3 — это сессии, а не кеш. FLUSHALL разлогинит всех."
  claims: [K13]
  severity: critical
- id: g_friday_deploy
  when:
    tool: shell
    command: '(helm\\s+(upgrade|install)|kubectl\\s+(apply|rollout|set\\s+image)|argocd\\s+app\\s+sync)'
    env: [prod]
    time: { days: "fri", hours: "16:00-24:00", tz: "Europe/Moscow" }
  decision: deny
  message: "В пятницу после 16:00 в прод не катим. Не трогай прод в пятницу — это не суеверие, это статистика."
  claims: [K06]
  severity: high
- id: g_delete_namespace_prod
  when: { tool: shell, command: 'kubectl\\b.*\\bdelete\\s+(ns|namespace)\\b', env: [prod] }
  decision: deny
  message: "Удаление namespace в проде — только через Ивана: там бывают PVC, которые никто не помнит."
  claims: [K16]
  severity: critical
- id: g_rm_docker_dir
  when: { tool: shell, command: 'rm\\s+-[a-z]*r[a-z]*f?\\s+/var/lib/docker' }
  decision: deny
  message: "Нода уйдёт в NotReady. Для чистки: crictl rmi --prune."
  claims: [K23]
  severity: high
- id: g_terraform_apply_prod
  when: { tool: shell, command: 'terraform\\b.*\\bapply\\b', paths: [], env: [prod] }
  decision: ask
  message: "Перед apply в prod: terraform plan -out=tfplan и покажи план Ивану."
  claims: [K12]
  severity: high
- id: g_helm_ingress_atomic
  when: { tool: shell, command: 'helm\\s+upgrade\\b.*ingress-nginx', unless: '--atomic' }
  decision: ask
  message: "helm upgrade ingress-nginx без --atomic однажды оставил нас без ингресса на 15 минут. Добавь --atomic --timeout 10m."
  claims: [K11]
  severity: high
- id: g_argocd_prune_prod
  when: { tool: shell, command: 'argocd\\s+app\\s+sync\\b.*--prune', env: [prod] }
  decision: deny
  message: "Prune на prod снесёт ручные configmap'ы. Prune — только на stage."
  claims: [K30]
  severity: high
- id: g_reconciliation_rerun
  when: { tool: shell, command: 'kubectl\\b.*create\\s+job\\b.*--from=cronjob/reconciliation' }
  decision: deny
  message: "reconciliation не идемпотентный — руками не перезапускай, пиши Петру."
  claims: [K24]
  severity: high
- id: g_tf_prod_files
  when: { tool: file_write, paths: ["terraform/prod/**"] }
  decision: warn
  message: "Правишь prod-терраформ: перед apply — plan -out и показать план Ивану."
  claims: [K12]
"""

POLICY = """# Политика Acme для двойника Ивана (синтетика)
groups:
  platform: ["*@acme.example"]
  interns:  ["intern.*@acme.example"]
envs:
  prod:  { kube_context: ["prod-*"], hostname: ["*.prod.acme.internal"] }
  stage: { kube_context: ["stage-*"] }
visibility:
  default_max: team
  grants: [{ groups: [platform], max: restricted }]
actions:
  default_level: 1
  rules:
    - { env: prod,  groups: [interns], max_level: 0 }
    - { env: prod,  max_level: 2 }
    - { env: stage, max_level: 3 }
answers:
  min_confidence: 0.55
  on_uncovered: escalate
  draft_claims: mark
escalation: ["ivan", "petr", "oncall"]
"""


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    ids = {k["id"]: "clm_" + ulid_for(k["id"]) for k in KNOWLEDGE}
    claims, quotes = [], {s: [] for s in SOURCES}
    for k in KNOWLEDGE:
        c = CLAIMS[k["id"]]
        src = k["where"][0]
        quotes[src].append(k["quote"])
        claim = {"id": ids[k["id"]], "type": k["type"], "text": c["text"]}
        for f in ("why", "do_instead", "condition"):
            if f in c:
                claim[f] = c[f]
        claim["topics"] = k["topics"]
        if "severity" in c:
            claim["severity"] = c["severity"]
        claim["sources"] = [{"src": SOURCES[src]["id"], "quote": k["quote"]}]
        claim["status"] = "canonical"
        claim["visibility"] = "team"
        claim["owner"] = "ivan"
        claim["audit"] = [{"ts": "2026-12-10T12:00:00Z", "action": "promote", "by": "ivan", "reason": "fixture"}]
        claims.append(claim)
    (OUT / "claims.jsonl").write_text(
        "// СИНТЕТИКА: знания вымышленного Ивана Петрова (fixtures/gen/twin.py).\n"
        + "".join(json.dumps(c, ensure_ascii=False) + "\n" for c in claims), encoding="utf-8")
    (OUT / "sources.jsonl").write_text(
        "".join(json.dumps({**SOURCES[s], "quotes": quotes[s], "visibility": "team"}, ensure_ascii=False) + "\n" for s in SOURCES),
        encoding="utf-8")
    guards = GUARDS
    for kid, cid in ids.items():
        guards = guards.replace(f"[{kid}]", f"[{cid}]")
    (OUT / "guards.yaml").write_text(guards, encoding="utf-8")
    (OUT / "policy.yaml").write_text(POLICY, encoding="utf-8")
    (OUT / "aipk.toml").write_text('''# СИНТЕТИКА: вымышленный сеньор для разработки и демо (fixtures/README.md)
[twin]
id            = "ivan"
display_name  = "Иван Петров (двойник, синтетика)"
kind          = "person"
version       = "0.1.0"
grade         = "senior"
competencies  = ["sre", "kubernetes", "postgres", "kafka"]
languages     = ["ru"]
extends       = ["template:sre-senior@^1"]

[owner]
name          = "Иван Петров (вымышленный)"
contact       = "ivan.petrov@acme.example"

[lifecycle]
expires_after_days = 90
status        = "pilot"

[answers]
min_confidence = 0.55
on_uncovered   = "escalate"
''', encoding="utf-8")
    persona = {
        "style": {"language": "ru", "avg_message_len": 9, "formality": "low", "directness": "high", "humor": "dry",
                  "emoji": "never", "signature_phrases": SIGNATURE_PHRASES},
        "priorities": [{"text": "Надёжность важнее скорости", "evidence": [f"{SOURCES['telegram']['id']}#K01"]},
                       {"text": "Сначала сообщить, потом чинить", "evidence": [f"{SOURCES['slack']['id']}#K19"]}],
        "risk": {"default": "conservative", "says_no_when": ["прод в пятницу после 16:00", "изменение без бэкапа", "рестарт kafka днём"],
                 "says_try_when": ["stage", "есть откат за 5 минут"]},
        "teaching": {"mode": "socratic", "with_juniors": "Сначала спрашивает, что уже проверили: " + "; ".join(SOCRATIC[:3])},
        "boundaries": [{"topic": "network", "refer_to": "sergey"}, {"topic": "frontend", "refer_to": "katya"}],
        "disclosure": "Я — цифровой двойник Ивана Петрова (синтетика для демо), а не Иван. Опираюсь на его одобренные знания.",
    }
    import yaml  # noqa: PLC0415 — PyYAML is only needed by this fixture generator
    (OUT / "persona.yaml").write_text("# СИНТЕТИКА\n" + yaml.safe_dump(persona, allow_unicode=True, sort_keys=False), encoding="utf-8")
    (OUT / "persona.md").write_text('''# Иван Петров (синтетика)

Senior SRE в Acme. Пишет коротко и сухо, без смайликов. На опасное отвечает «нет» и сразу говорит, как надо.
С джунами — сначала встречный вопрос: «а что ты уже проверил?», «а логи пода смотрел?». Не любит героизм:
«сначала бэкап, потом герой». Чего не знает — честно отправляет к тому, кто знает: сети — к Сергею, фронт — к Кате,
биллинг — к Пете.
''', encoding="utf-8")
    (OUT / ".gitignore").write_text("staging/\n*.aipk\n", encoding="utf-8")
    print(f"fixtures/twins/ivan: {len(claims)} claims, {GUARDS.count('- id:')} guards")


if __name__ == "__main__":
    main()
