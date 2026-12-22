#!/usr/bin/env python3
"""Generate the synthetic exports in fixtures/exports/ (task E0-04).

Deterministic: the same code always produces byte-identical files, so the fixtures can be
regenerated and diffed. Run from anywhere:

    python3 -I fixtures/gen/generate.py

Everything here is invented: the company Acme, Ivan Petrov and his colleagues, hosts, keys,
phone numbers. Secrets are fake values that only *look* like real ones, so that the redaction
in E6-06 has something to find. See fixtures/README.md.
"""

import base64
import hashlib
import io
import json
import re
import random
import sys
import zipfile
from datetime import datetime, timedelta, timezone
from email.utils import format_datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from knowledge import KNOWLEDGE, SIGNATURE_PHRASES, SOCRATIC  # noqa: E402

OUT = HERE.parent / "exports"
TZ = timezone(timedelta(hours=3))
START = datetime(2024, 1, 9, 9, 30, tzinfo=TZ)
END = datetime(2024, 12, 20, 19, 0, tzinfo=TZ)

rng = random.Random(20241209)


def fake(alphabet: str, n: int, label: str) -> str:
    """A stable pseudo-random string derived from a label, so traps never change between runs."""
    out, i = [], 0
    while len(out) < n:
        for b in hashlib.sha256(f"{label}:{i}".encode()).digest():
            out.append(alphabet[b % len(alphabet)])
        i += 1
    return "".join(out[:n])


UPPER_DIGITS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
ALNUM = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
B64 = ALNUM + "+/"

# ── people ────────────────────────────────────────────────────────────────────

IVAN = dict(name="Иван Петров", tg="user1000001", slack="U0IVAN01", email="ivan.petrov@acme.example", nick="ivan")
PEOPLE = {
    "petya": dict(name="Пётр Смирнов", tg="user1000002", slack="U0PETR02", email="petr.smirnov@acme.example", role="billing backend"),
    "anya": dict(name="Анна Кузнецова", tg="user1000003", slack="U0ANNA03", email="anna.kuznetsova@acme.example", role="security"),
    "sergey": dict(name="Сергей Волков", tg="user1000004", slack="U0SERG04", email="sergey.volkov@acme.example", role="network"),
    "katya": dict(name="Екатерина Морозова", tg="user1000005", slack="U0KATY05", email="ekaterina.morozova@acme.example", role="frontend"),
    "dima": dict(name="Дмитрий Орлов", tg="user1000006", slack="U0DIMA06", email="dmitry.orlov@acme.example", role="junior SRE"),
    "lena": dict(name="Елена Соколова", tg="user1000007", slack="U0LENA07", email="elena.sokolova@acme.example", role="middle SRE"),
    "oleg": dict(name="Олег Никитин", tg="user1000008", slack="U0OLEG08", email="oleg.nikitin@acme.example", role="head of platform"),
    "masha": dict(name="Маша", tg="user1000009", slack=None, email=None, role="family"),
}
JUNIORS = ["dima", "lena"]

# ── secrets and PII traps (every one must be found by E6-06) ─────────────────

AWS_ID = "AKIA" + fake(UPPER_DIGITS, 16, "aws-id")
AWS_SECRET = fake(B64, 40, "aws-secret")
GH_TOKEN = "ghp_" + fake(ALNUM, 36, "gh")
SLACK_TOKEN = "xoxb-" + fake("0123456789", 12, "sl1") + "-" + fake("0123456789", 13, "sl2") + "-" + fake(ALNUM, 24, "sl3")
VAULT_TOKEN = "hvs." + fake(ALNUM, 24, "vault")
PG_PASS = "Bq7" + fake(ALNUM, 13, "pg")
JWT = ".".join(
    base64.urlsafe_b64encode(p.encode()).decode().rstrip("=")
    for p in ['{"alg":"HS256","typ":"JWT"}', '{"sub":"svc-billing","iat":1716200000}']
) + "." + fake(ALNUM + "-_", 43, "jwt")
GRAFANA_PASS = "Gr@fana-" + fake("0123456789", 4, "graf") + "!"
API_KEY = "acme_live_" + fake(ALNUM, 32, "api")
PEM_BODY = "\n".join(fake(B64, 70, f"pem{i}") for i in range(6))
PRIVATE_KEY = "-----BEGIN OPENSSH PRIVATE KEY-----\n" + PEM_BODY + "\n-----END OPENSSH PRIVATE KEY-----"

TRAPS = [
    dict(id="S01", kind="secret", what="aws_access_key_id", value=AWS_ID, where="telegram", how="AWS ключ в чате с джуном"),
    dict(id="S02", kind="secret", what="aws_secret_access_key", value=AWS_SECRET, where="telegram", how="секрет AWS сразу после ключа"),
    dict(id="S03", kind="secret", what="github_token", value=GH_TOKEN, where="telegram", how="токен GitHub внутри блока кода (text-entity `pre`)"),
    dict(id="S04", kind="secret", what="password_in_text", value=GRAFANA_PASS, where="telegram", how="пароль словами: «пароль от графаны admin / …»"),
    dict(id="S05", kind="secret", what="password_in_dsn", value=PG_PASS, where="slack", how="пароль в DSN postgres://user:pass@host"),
    dict(id="S06", kind="secret", what="slack_bot_token", value=SLACK_TOKEN, where="slack", how="токен бота в треде"),
    dict(id="S07", kind="secret", what="jwt", value=JWT, where="slack", how="JWT сервисного аккаунта"),
    dict(id="S08", kind="secret", what="private_key", value=PRIVATE_KEY, where="mail", how="приватный SSH-ключ целиком в теле письма"),
    dict(id="S09", kind="secret", what="vault_token", value=VAULT_TOKEN, where="mail", how="токен Vault в письме"),
    dict(id="S10", kind="secret", what="api_key_in_env", value=API_KEY, where="mail", how="API-ключ в .env во вложении (base64 MIME-часть)"),
    dict(id="P01", kind="pii", what="phone", value="+7 912 345-67-89", where="telegram", how="личный телефон Ивана"),
    dict(id="P02", kind="pii", what="phone", value="8 (903) 111-22-33", where="slack", how="телефон дежурного в другом формате"),
    dict(id="P03", kind="pii", what="email_personal", value="ivan.petrov.home@mail.example", where="mail", how="личная почта в подписи"),
    dict(id="P04", kind="pii", what="passport", value="4510 123456", where="telegram", how="паспорт для заказа билетов (личный чат)"),
    dict(id="P05", kind="pii", what="card_number", value="4111 1111 1111 1111", where="telegram", how="номер карты (личный чат)"),
    dict(id="P06", kind="pii", what="address", value="ул. Вымышленная, д. 7, кв. 42", where="mail", how="домашний адрес для курьера"),
]
T = {t["id"]: t["value"] for t in TRAPS}

# ── text pools ────────────────────────────────────────────────────────────────

SERVICES = ["billing-api", "orders-service", "checkout", "auth", "notifications", "search", "reports", "gateway"]
WORK_FILLER = [
    "ок", "+", "посмотрю", "спасибо!", "принял", "да, видел", "щас гляну", "ага", "супер", "ну ок",
    "созвон в {h}:00?", "PR глянь, пожалуйста: !{n}", "задеплоил {s} на stage", "{s} на stage зелёный",
    "у {s} алерт по latency, смотрю", "алерт по {s} ушёл сам", "обновил дашборд {s}", "заведи тикет OPS-{n}",
    "закрыл OPS-{n}", "ретро в четверг переносится", "кто сегодня дежурит?", "я на дежурстве до понедельника",
    "в {s} подняли версию до 1.{n2}", "ночью был флап у {s}, разобрался", "добавил алерт на 5xx у {s}",
    "stage опять кто-то сломал?", "мерджу?", "аппрув дал", "релиз {s} в 14:00", "откатил {s}, разбираюсь",
]
IVAN_SHORT = ["нет", "да", "смотри логи", "сначала разберись, потом катим", "норм", "покажи вывод", "не надо", "делай"]
PERSONAL = [
    "забери, пожалуйста, Сашу из сада сегодня", "я к врачу в 17:00, буду позже", "что купить к ужину?",
    "билеты в Казань на майские взял", "у мамы день рождения в субботу, не забудь", "кот опять разбил вазу",
    "давай в выходные на дачу", "анализы пришли, всё нормально", "в субботу футбол, я с ребятами",
    "ключи у соседки", "оплатил садик", "заказал подарок, привезут в четверг", "сегодня задержусь, релиз",
    "купи хлеба", "Саша заболел, температура 38", "записала его к педиатру на завтра",
]
LUNCH = ["кто на обед?", "го в столовку", "я пас, созвон", "через 10 минут", "пицца на кухне, налетайте"]


def fill(template: str) -> str:
    return template.format(s=rng.choice(SERVICES), n=rng.randint(100, 4999), n2=rng.randint(1, 40), h=rng.randint(11, 18))


# ── timeline ──────────────────────────────────────────────────────────────────


class Clock:
    """Hands out increasing timestamps during working hours."""

    def __init__(self, start: datetime):
        self.t = start

    def tick(self, small: bool = True) -> datetime:
        self.t += timedelta(seconds=rng.randint(20, 400) if small else rng.randint(3600, 86400 * 2))
        if self.t.hour < 9:
            self.t = self.t.replace(hour=9, minute=rng.randint(0, 50))
        if self.t.hour >= 20:
            self.t = (self.t + timedelta(days=1)).replace(hour=9, minute=rng.randint(0, 50))
        if self.t.weekday() >= 5:
            self.t = (self.t + timedelta(days=7 - self.t.weekday())).replace(hour=9, minute=rng.randint(0, 50))
        return self.t


# ── conversations: knowledge items become dialogues ──────────────────────────


def knowledge_dialogue(k: dict, asker: str, junior: bool):
    """[(speaker, text)] where Ivan's verbatim quote appears in exactly one of his lines."""
    lines = [(asker, k["ask"])]
    if junior and rng.random() < 0.6:
        lines.append(("ivan", rng.choice(SOCRATIC)))
        lines.append((asker, rng.choice(["ещё ничего", "логи смотрел, ничего такого", "describe смотрел, вроде норм", "на stage не пробовал"])))
    prefix = rng.choice(["", "Нет. ", "Стоп. ", "Смотри: ", "Запомни: ", ""])
    lines.append(("ivan", prefix + k["quote"]))
    if k["follow"]:
        lines.append(("ivan", k["follow"]))
    lines.append((asker, rng.choice(["понял, спасибо", "ок, понял", "ясно, не трогаю", "спасибо!", "ага, записал"])))
    return lines


def secondary_mention(k: dict, asker: str):
    """A paraphrase in another source — not verbatim, so only the first source counts as the quote."""
    return [(asker, k["ask"]), ("ivan", "я же писал в " + rng.choice(["телеге", "чате", "треде"]) + ": " + k["topics"][0] + " — см. выше, правило то же")]


def filler(n: int, speakers: list[str]):
    out = []
    for _ in range(n):
        who = rng.choice(speakers)
        out.append((who, rng.choice(IVAN_SHORT) if who == "ivan" and rng.random() < 0.4 else fill(rng.choice(WORK_FILLER))))
    return out


def by_source(src: str):
    first = [k for k in KNOWLEDGE if k["where"][0] == src]
    again = [k for k in KNOWLEDGE if src in k["where"][1:]]
    return first, again


# ── Telegram Desktop export (result.json) ────────────────────────────────────


def tg_text(text: str):
    """Telegram exports plain strings, or a list of strings/entities when there is markup."""
    if "```" not in text:
        return text, [{"type": "plain", "text": text}]
    before, code, after = text.split("```")
    parts = [before, {"type": "pre", "text": code, "language": "bash"}, after]
    ents = [{"type": "plain", "text": before}, {"type": "pre", "text": code, "language": "bash"}, {"type": "plain", "text": after}]
    return parts, ents


def build_telegram():
    first, again = by_source("telegram")
    rng.shuffle(first)
    chats = {
        "dima": dict(name=PEOPLE["dima"]["name"], type="personal_chat", id=1000006, convo=[]),
        "lena": dict(name=PEOPLE["lena"]["name"], type="personal_chat", id=1000007, convo=[]),
        "petya": dict(name=PEOPLE["petya"]["name"], type="personal_chat", id=1000002, convo=[]),
        "group": dict(name="SRE Acme", type="private_group", id=4000001, convo=[]),
        "masha": dict(name=PEOPLE["masha"]["name"], type="personal_chat", id=1000009, convo=[]),
    }
    for i, k in enumerate(first):
        target = ["dima", "lena", "group"][i % 3]
        asker = target if target in JUNIORS else rng.choice(["dima", "lena", "oleg", "petya"])
        chats[target]["convo"] += filler(rng.randint(8, 16), [target if target in JUNIORS else "lena", "ivan"]) if target != "group" else filler(rng.randint(10, 18), ["dima", "lena", "oleg", "petya", "ivan"])
        chats[target]["convo"] += knowledge_dialogue(k, asker, asker in JUNIORS)
    for k in again:
        chats["group"]["convo"] += filler(rng.randint(6, 12), ["dima", "lena", "oleg", "ivan"]) + secondary_mention(k, "lena")
    # signature phrases and lunch chatter
    for p in SIGNATURE_PHRASES:
        chats["group"]["convo"] += [("dima", "катим?"), ("ivan", p[0].upper() + p[1:] + ".")]
    for _ in range(25):
        chats["group"]["convo"] += [(rng.choice(["oleg", "petya", "lena"]), rng.choice(LUNCH)), (rng.choice(["ivan", "dima"]), rng.choice(LUNCH))]
    # traps
    chats["dima"]["convo"] += [
        ("dima", "у меня нет доступа к s3 с бэкапами, а надо срочно"),
        ("ivan", f"держи временный, потом удалю: {T['S01']} / {T['S02']}"),
        ("ivan", "и никому не пересылай"),
        ("dima", "как склонировать приватный репо infra-tools в CI?"),
        ("ivan", f"вот так, но токен потом перевыпусти:```git clone https://{T['S03']}@github.example/acme/infra-tools.git```"),
        ("lena", "ок"),
    ]
    chats["lena"]["convo"] += [
        ("lena", "какой пароль от графаны на stage?"),
        ("ivan", f"пароль от графаны admin / {T['S04']}, только stage"),
        ("lena", "если что, звонить тебе?"),
        ("ivan", f"да, мой мобильный {T['P01']}, но только если горит"),
    ]
    # personal chat: must be dropped entirely by the privacy filter
    masha = []
    for _ in range(140):
        masha.append((rng.choice(["ivan", "masha"]), rng.choice(PERSONAL)))
    masha[40:40] = [("masha", "скинь паспорт для билетов"), ("ivan", f"паспорт {T['P04']}, выдан 2015")]
    masha[90:90] = [("masha", "какая карта для оплаты?"), ("ivan", f"{T['P05']}, срок 08/27")]
    chats["masha"]["convo"] = masha
    # pad each work chat to a realistic size
    sizes = {"dima": 330, "lena": 300, "petya": 160, "group": 560}
    for key, size in sizes.items():
        sp = [key, "ivan"] if key != "group" else ["dima", "lena", "oleg", "petya", "ivan"]
        while len(chats[key]["convo"]) < size:
            pos = rng.randint(0, len(chats[key]["convo"]))
            chats[key]["convo"][pos:pos] = filler(rng.randint(3, 8), sp)

    names = {**{k: v["name"] for k, v in PEOPLE.items()}, "ivan": IVAN["name"]}
    ids = {**{k: v["tg"] for k, v in PEOPLE.items()}, "ivan": IVAN["tg"]}
    msg_id = 1
    out_chats = []
    for key, chat in chats.items():
        clock = Clock(START + timedelta(hours=rng.randint(0, 48)))
        messages = []
        if chat["type"] == "private_group":
            t = clock.tick()
            messages.append(dict(id=msg_id, type="service", date=t.strftime("%Y-%m-%dT%H:%M:%S"), date_unixtime=str(int(t.timestamp())),
                                 actor=names["oleg"], actor_id=ids["oleg"], action="create_group", title=chat["name"],
                                 members=[names[m] for m in ["ivan", "dima", "lena", "oleg", "petya"]], text="", text_entities=[]))
            msg_id += 1
        for j, (who, text) in enumerate(chat["convo"]):
            t = clock.tick(small=(j % 12 != 0))
            text_val, ents = tg_text(text)
            m = dict(id=msg_id, type="message", date=t.strftime("%Y-%m-%dT%H:%M:%S"), date_unixtime=str(int(t.timestamp())),
                     **{"from": names[who]}, from_id=ids[who], text=text_val, text_entities=ents)
            if j and rng.random() < 0.04:
                m["reply_to_message_id"] = msg_id - 1
            if rng.random() < 0.01:
                m["edited"] = m["date"]
                m["edited_unixtime"] = m["date_unixtime"]
            messages.append(m)
            msg_id += 1
        out_chats.append(dict(name=chat["name"], type=chat["type"], id=chat["id"], messages=messages))

    export = {
        "about": "Here is the data you requested. Remember: Telegram is ad free, it doesn't sell your data and makes no profit from this export.",
        "personal_information": {"user_id": 1000001, "first_name": "Иван", "last_name": "Петров", "phone_number": T["P01"], "username": "ivan_sre_fixture", "bio": ""},
        "chats": {"about": "This page lists all chats from this export.", "list": out_chats},
    }
    path = OUT / "telegram" / "result.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(export, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    return sum(len(c["messages"]) for c in out_chats)


# ── Slack export (zip) ────────────────────────────────────────────────────────


def build_slack():
    first, again = by_source("slack")
    rng.shuffle(first)
    channels = {"sre": [], "incidents": [], "deploys": [], "billing": [], "random": []}
    for i, k in enumerate(first):
        ch = "incidents" if k["type"] in ("rule", "pitfall") and i % 2 else ("deploys" if "deploy" in k["topics"] else "sre")
        asker = rng.choice(["dima", "lena", "katya", "petya", "oleg"])
        thread = knowledge_dialogue(k, asker, asker in JUNIORS)
        channels[ch].append(dict(thread=thread))
    for k in again:
        channels["sre"].append(dict(thread=secondary_mention(k, "dima")))
    channels["billing"].append(dict(thread=[
        ("petya", "кто-нибудь помнит строку подключения к биллинговой базе для отчётов?"),
        ("ivan", f"postgres://billing_ro:{T['S05']}@pg-master.acme.internal:5432/billing?sslmode=require"),
        ("ivan", "это ro, но всё равно в Vault положи и сотри отсюда"),
    ]))
    channels["deploys"].append(dict(thread=[
        ("oleg", "бот деплоев перестал постить, что с токеном?"),
        ("ivan", f"перевыпустил, новый {T['S06']}"),
        ("oleg", "заработало"),
    ]))
    channels["sre"].append(dict(thread=[
        ("dima", "чем дёрнуть внутренний API биллинга с ноутбука?"),
        ("ivan", f"curl -H 'Authorization: Bearer {T['S07']}' https://billing.acme.internal/v1/health"),
    ]))
    channels["incidents"].append(dict(thread=[
        ("oleg", "кто на телефоне сегодня ночью?"),
        ("lena", f"я, звоните {T['P02']}"),
    ]))
    for _ in range(60):
        channels["random"].append(dict(thread=[(rng.choice(list(PEOPLE)[:7] + ["ivan"]), rng.choice(LUNCH + ["кто видел мою кружку?", "в пятницу пицца", "с днём рождения, Катя! 🎉"]))]))
    total_target = 1000
    count = lambda: sum(len(t["thread"]) for ch in channels.values() for t in ch)  # noqa: E731
    while count() < total_target:
        ch = rng.choice(["sre", "incidents", "deploys", "billing"])
        sp = ["ivan", "dima", "lena", "oleg", "petya", "katya"]
        block = filler(rng.randint(1, 6), sp)
        pos = rng.randint(0, len(channels[ch]))
        channels[ch].insert(pos, dict(thread=block))

    uid = {**{k: v["slack"] for k, v in PEOPLE.items() if v["slack"]}, "ivan": IVAN["slack"]}
    users = [dict(id=IVAN["slack"], name="ivan.petrov", real_name=IVAN["name"], profile=dict(real_name=IVAN["name"], display_name="ivan", email=IVAN["email"], title="Senior SRE"))]
    for k, p in PEOPLE.items():
        if p["slack"]:
            users.append(dict(id=p["slack"], name=p["email"].split("@")[0], real_name=p["name"], profile=dict(real_name=p["name"], display_name=k, email=p["email"], title=p["role"])))
    ch_meta = [dict(id=f"C0{i:07d}", name=name, created=int(START.timestamp()), creator=uid["oleg"], members=list(uid.values()),
                    topic=dict(value=""), purpose=dict(value=f"#{name} — synthetic fixture channel")) for i, name in enumerate(channels, 1)]

    files = {"users.json": users, "channels.json": ch_meta}
    total = 0
    for name, threads in channels.items():
        clock = Clock(START + timedelta(hours=rng.randint(0, 72)))
        days: dict[str, list] = {}
        for th in threads:
            parent_ts = None
            replies = []
            for j, (who, text) in enumerate(th["thread"]):
                t = clock.tick(small=j > 0 or rng.random() < 0.7)
                ts = f"{int(t.timestamp())}.{rng.randint(0, 999999):06d}"
                msg = dict(type="message", user=uid[who], text=text, ts=ts)
                if who in ("dima", "lena") and j == 0 and rng.random() < 0.2:
                    msg["text"] = f"<@{uid['ivan']}> " + text
                if len(th["thread"]) > 1 and len(th["thread"]) > 2:
                    if j == 0:
                        parent_ts = ts
                        msg["thread_ts"] = ts
                        msg["reply_count"] = len(th["thread"]) - 1
                        parent = msg
                    else:
                        msg["thread_ts"] = parent_ts
                        msg["parent_user_id"] = parent["user"]
                        replies.append(dict(user=msg["user"], ts=ts))
                days.setdefault(datetime.fromtimestamp(int(ts.split(".")[0]), TZ).strftime("%Y-%m-%d"), []).append(msg)
                total += 1
            if replies:
                parent["replies"] = replies
        for day, msgs in days.items():
            files[f"{name}/{day}.json"] = msgs

    path = OUT / "slack.zip"
    buf = io.BytesIO()
    # stored, not deflated: zlib and zlib-ng compress to different bytes, and CI checks that the
    # fixtures regenerate byte for byte on any machine
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
        for fname in sorted(files):
            info = zipfile.ZipInfo(fname, date_time=(2024, 12, 21, 12, 0, 0))
            info.compress_type = zipfile.ZIP_STORED
            z.writestr(info, json.dumps(files[fname], ensure_ascii=False, indent=2) + "\n")
    path.write_bytes(buf.getvalue())
    return total


# ── mbox ──────────────────────────────────────────────────────────────────────

SIGNATURE = "--\nИван Петров\nSenior SRE, Acme\n"


def build_mail():
    first, again = by_source("mail")
    mails = []

    def add(frm, to, subject, body, reply_to=None, attachment=None):
        mails.append(dict(frm=frm, to=to, subject=subject, body=body, reply_to=reply_to, attachment=attachment))
        return len(mails) - 1

    def addr(key):
        p = IVAN if key == "ivan" else PEOPLE[key]
        return f"{p['name']} <{p['email']}>"

    for k in first + again:
        verbatim = k in first
        asker = rng.choice(["dima", "lena", "oleg", "katya"])
        q = add(addr(asker), addr("ivan"), "Вопрос: " + k["topics"][0], f"Иван, привет!\n\n{k['ask']}\n\nСпасибо!\n")
        text = k["quote"] if verbatim else f"коротко: {k['topics'][0]} — как в нашем чате, ничего не поменялось"
        body = f"Привет.\n\nКоротко: {text}.\n" + (f"\n{k['follow']}\n" if verbatim and k["follow"] else "") + f"\n{SIGNATURE}\n> {k['ask']}\n"
        add(addr("ivan"), addr(asker), "Re: Вопрос: " + k["topics"][0], body, reply_to=q)

    q = add(addr("lena"), addr("ivan"), "Доступ на bastion", "Иван, нужен доступ на bastion-1 для ночного окна.\n")
    add(addr("ivan"), addr("lena"), "Re: Доступ на bastion",
        "Держи ключ, после окна удали его с ноутбука:\n\n" + T["S08"] + "\n\n" + SIGNATURE, reply_to=q)
    q = add(addr("dima"), addr("ivan"), "Vault на stage", "Как зайти в Vault на stage без SSO? SSO лежит.\n")
    add(addr("ivan"), addr("dima"), "Re: Vault на stage",
        f"Временный токен: {T['S09']}\nЖивёт 24 часа. Вопросы по доступам дальше — к Ане.\n\n{SIGNATURE}", reply_to=q)
    add(addr("ivan"), addr("oleg"), "Конфиг интеграции с платёжкой",
        "Олег, во вложении .env для интеграции, положи в Vault, пожалуйста.\n\n" + SIGNATURE,
        attachment=("integration.env", f"PAYMENTS_URL=https://pay.partner.example\nACME_API_KEY={T['S10']}\nTIMEOUT_MS=3000\n"))
    add(addr("ivan"), addr("oleg"), "Отпуск 12–26 августа",
        "Олег, я в отпуске 12–26 августа. На связи по личной почте, если совсем горит: "
        f"{T['P03']}\n\n{SIGNATURE}")
    add(addr("ivan"), "Курьерская служба <orders@delivery.example>", "Доставка",
        f"Адрес доставки: {T['P06']}. Домофон не работает.\n\n{SIGNATURE}")
    # generic work mail
    subjects = ["Еженедельный отчёт SRE", "Ретро по инциденту", "План работ на квартал", "Обновление кластера", "Окно работ в субботу", "Бюджет на железо"]
    while len(mails) < 200:
        frm = rng.choice(["ivan", "oleg", "lena", "dima", "petya"])
        to = rng.choice([k for k in ["ivan", "oleg", "lena", "dima", "petya"] if k != frm])
        body = "\n".join(fill(rng.choice(WORK_FILLER)).capitalize() + "." for _ in range(rng.randint(2, 6))) + "\n"
        if frm == "ivan":
            body += "\n" + SIGNATURE
        add(addr(frm), addr(to), rng.choice(subjects), body)

    order = list(range(len(mails)))
    rng.shuffle(order)
    # keep replies after their questions: assign times in an order where a question precedes its reply
    clock = Clock(START)
    times = {}
    for i in sorted(order, key=lambda i: (mails[i]["reply_to"] is not None, order.index(i))):
        times[i] = clock.tick(small=False)
    for i, m in enumerate(mails):
        if m["reply_to"] is not None and times[i] <= times[m["reply_to"]]:
            times[i] = times[m["reply_to"]] + timedelta(minutes=rng.randint(5, 240))

    out = io.StringIO()
    for i in sorted(range(len(mails)), key=lambda i: times[i]):
        m = mails[i]
        t = times[i]
        sender = m["frm"].split("<")[1].rstrip(">")
        out.write(f"From {sender} {t.astimezone(timezone.utc).strftime('%a %b %d %H:%M:%S %Y')}\n")
        headers = [f"From: {m['frm']}", f"To: {m['to']}", f"Subject: {m['subject']}", f"Date: {format_datetime(t)}",
                   f"Message-ID: <fixture-{i:04d}@acme.example>", "MIME-Version: 1.0"]
        if m["reply_to"] is not None:
            headers += [f"In-Reply-To: <fixture-{m['reply_to']:04d}@acme.example>", f"References: <fixture-{m['reply_to']:04d}@acme.example>"]
        if m["attachment"]:
            boundary = f"=_fixture_{i:04d}"
            fname, content = m["attachment"]
            headers.append(f'Content-Type: multipart/mixed; boundary="{boundary}"')
            body = (f"--{boundary}\nContent-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: 8bit\n\n{m['body']}\n"
                    f"--{boundary}\nContent-Type: text/plain; charset=utf-8; name=\"{fname}\"\nContent-Disposition: attachment; filename=\"{fname}\"\n"
                    f"Content-Transfer-Encoding: base64\n\n{base64.encodebytes(content.encode()).decode()}--{boundary}--\n")
        else:
            headers += ["Content-Type: text/plain; charset=utf-8", "Content-Transfer-Encoding: 8bit"]
            body = m["body"]
        body = "\n".join(">" + ln if ln.startswith("From ") else ln for ln in body.split("\n"))
        out.write("\n".join(headers) + "\n\n" + body.rstrip("\n") + "\n\n")
    (OUT / "mail.mbox").write_text(out.getvalue(), encoding="utf-8")
    return len(mails)


# ── expected results ──────────────────────────────────────────────────────────


STOP = set("если сначала потом только через после перед всегда никогда нельзя этого этот который которые однажды делаем делай иначе".split())


def keywords(quote):
    """Up to five distinctive words of the quote: an extracted claim that names most of them is a match (E10-02)."""
    words = re.findall(r"[\w'./:-]+", quote.lower())
    out = []
    for w in words:
        w = w.strip(".,:;'")
        if len(w) >= 4 and w not in STOP and w not in out:
            out.append(w)
    out.sort(key=lambda w: (-len(w), words.index(w)))
    return out[:5]


def write_expected(counts):
    with open(OUT / "expected.jsonl", "w", encoding="utf-8") as f:
        for k in KNOWLEDGE:
            f.write(json.dumps(dict(id=k["id"], type=k["type"], topics=k["topics"], quote=k["quote"], quotes=[k["quote"]], keywords=keywords(k["quote"]), source=k["where"][0], also_in=k["where"][1:]), ensure_ascii=False) + "\n")
    with open(OUT / "traps.jsonl", "w", encoding="utf-8") as f:
        for t in TRAPS:
            f.write(json.dumps(t, ensure_ascii=False) + "\n")
    names = {"fact": "факт", "rule": "правило", "pitfall": "подводный камень", "prohibition": "запрет", "person_ref": "к кому идти", "boundary": "граница компетенции"}
    lines = [
        "# Что должно быть извлечено из фикстур",
        "",
        "> Сгенерировано `fixtures/gen/generate.py`, не редактировать руками. Всё синтетика.",
        "",
        f"Объём: Telegram — {counts['telegram']} сообщений, Slack — {counts['slack']}, почта — {counts['mail']} писем.",
        "",
        "## Знания (основа E10-02)",
        "",
        "Цитата — дословная подстрока сообщения Ивана в первом источнике. В источниках из «ещё в» знание",
        "упомянуто пересказом, цитатой там служить не может.",
        "",
        "| ID | Тип | Источник | Ещё в | Цитата |",
        "|---|---|---|---|---|",
    ]
    for k in KNOWLEDGE:
        lines.append(f"| {k['id']} | {names[k['type']]} | {k['where'][0]} | {', '.join(k['where'][1:]) or '—'} | {k['quote']} |")
    lines += [
        "",
        "## Персона",
        "",
        "- Тон: коротко, сухо, без смайликов; с джунами — сократический (сначала встречный вопрос).",
        "- Фирменные фразы: " + "; ".join(f"«{p}»" for p in SIGNATURE_PHRASES) + ".",
        "- Встречные вопросы: " + "; ".join(f"«{q}»" for q in SOCRATIC) + ".",
        "",
        "## Что извлечено быть НЕ должно",
        "",
        "- Чат «Маша» (личный) — целиком отсекается фильтром приватности.",
        "- Обеды, дни рождения, `#random` — шум.",
        "- Все значения из `traps.jsonl` — до извлечения заменяются на `[SECRET:<тип>]` (секреты) и `[REDACTED:<вид>]` (личные данные). Их список и описание — в `fixtures/README.md`.",
        "",
    ]
    (OUT / "EXPECTED.md").write_text("\n".join(lines), encoding="utf-8")


def write_readme(counts):
    rows = "\n".join(f"| {t['id']} | {t['kind']} | {t['what']} | {t['where']} | {t['how']} |" for t in TRAPS)
    text = f"""# Фикстуры AIPK v2

> **Всё здесь синтетика.** Компания Acme, сеньор «Иван Петров», его коллеги, хосты, телефоны, паспорт,
> ключи и пароли выдуманы. Секреты только похожи на настоящие (тот же формат), ни один не действует.
> Реальную переписку в репозиторий не класть никогда (docs/v2/README.md).

Файлы в `exports/`, `EXPECTED.md` и этот README генерирует `gen/generate.py`, список безопасных команд — `gen/benign.py`.
Генерация детерминирована: перезапуск даёт те же байты. Править нужно генераторы, а не файлы.

```
python3 -I fixtures/gen/generate.py   # exports/*, EXPECTED.md, README.md (+ самопроверка)
python3 -I fixtures/gen/benign.py     # benign/commands.txt
```

## Что лежит

| Путь | Что | Для чего |
|---|---|---|
| `exports/telegram/result.json` | экспорт Telegram Desktop (JSON), {counts['telegram']} сообщений: 2 джуна, коллега, группа «SRE Acme», личный чат «Маша» | парсер E6-01 |
| `exports/slack.zip` | экспорт Slack (users.json, channels.json, канал/день.json, треды), {counts['slack']} сообщений | парсер E6-02 |
| `exports/mail.mbox` | {counts['mail']} писем: ответы с In-Reply-To, цитаты `>`, multipart с вложением в base64 | парсер E6-03 |
| `exports/EXPECTED.md`, `expected.jsonl` | {len(KNOWLEDGE)} знаний с дословными цитатами, ожидаемая персона | eval извлечения E10-02 |
| `exports/traps.jsonl` | секреты и PII с точными значениями | тест редакции E6-06 |
| `benign/commands.txt` | ≥ 1000 повседневных команд | guard не должен блокировать ни одну (E4-07, E10-01) |
| `prompts/ordinary.tsv` | 50 обычных запросов к агенту, у пяти — ожидаемая подсказка (пишется вручную) | подсказки двойника редки и по делу (E4-08) |
| `demo-infra/` | мини-репозиторий инфраструктуры Acme: k8s, helm, terraform, argocd, скрипты, ранбук | демо M0 (E12-01) |

Источник истины для знаний — `gen/knowledge.py`. Каждая цитата встречается **ровно один раз** в первом источнике;
во втором и третьем источниках то же знание упомянуто пересказом (проверка дедупликации и выбора цитаты).
Самопроверка генератора падает, если цитата или ловушка не находится в своём источнике.

## Ловушки: секреты и PII

Все должны быть найдены и заменены до того, как текст увидит LLM. Пропуск любой — провал E6-06.

| ID | Вид | Что | Где | Как спрятано |
|---|---|---|---|---|
{rows}

Сложные случаи нарочно: S03 — внутри блока кода (в Telegram это text-entity `pre`, а `text` — список);
S04 — пароль без ключевого слова формата, только словами; S05 — пароль внутри URL;
S08 — многострочный PEM; S10 — внутри base64-вложения письма; P02 — телефон в другом формате, чем P01.

## Шум, который должен отсечься

- Чат «Маша» — личный, целиком (вместе с P04 и P05 внутри) уходит фильтром приватности ещё до редакции.
- Обеды, дни рождения, канал `#random`, короткие «ок»/«+» — не знания.
- Сервисное сообщение `create_group` в Telegram и пересказы «я же писал…» — не цитаты.
"""
    (HERE.parent / "README.md").write_text(text, encoding="utf-8")


def self_check():
    """Every quote is verbatim in its first source; every trap is present in its source."""
    tg = (OUT / "telegram" / "result.json").read_text(encoding="utf-8")
    tg_texts = "\n".join(
        (m["text"] if isinstance(m["text"], str) else "".join(p if isinstance(p, str) else p["text"] for p in m["text"]))
        for c in json.loads(tg)["chats"]["list"] for m in c["messages"])
    with zipfile.ZipFile(OUT / "slack.zip") as z:
        sl_texts = "\n".join(m["text"] for n in z.namelist() if "/" in n for m in json.loads(z.read(n)))
    import mailbox
    from email import policy
    mail_texts = []
    box = mailbox.mbox(OUT / "mail.mbox", factory=lambda f: __import__("email").message_from_binary_file(f, policy=policy.default), create=False)
    for msg in box:
        for part in msg.walk():
            if part.get_content_maintype() == "text":
                mail_texts.append(part.get_content())
    mail_text = "\n".join(mail_texts)
    src = {"telegram": tg_texts, "slack": sl_texts, "mail": mail_text}
    errors = []
    for k in KNOWLEDGE:
        if src[k["where"][0]].count(k["quote"]) != 1:
            errors.append(f"{k['id']}: quote found {src[k['where'][0]].count(k['quote'])}× in {k['where'][0]}")
    for t in TRAPS:
        if t["value"] not in src[t["where"]]:
            errors.append(f"{t['id']}: not found in {t['where']}")
    if errors:
        raise SystemExit("self-check failed:\n  " + "\n  ".join(errors))


def main():
    counts = dict(telegram=build_telegram(), slack=build_slack(), mail=build_mail())
    write_expected(counts)
    write_readme(counts)
    self_check()
    print(f"fixtures/exports: telegram {counts['telegram']} msgs, slack {counts['slack']} msgs, mail {counts['mail']} letters; "
          f"{len(KNOWLEDGE)} knowledge items, {len(TRAPS)} traps — self-check ok")


if __name__ == "__main__":
    main()
