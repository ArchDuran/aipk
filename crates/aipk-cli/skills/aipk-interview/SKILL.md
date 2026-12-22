---
name: aipk-interview
description: Interview the senior to fill gaps in their AIPK twin — asks the open questions one by one and records the answers as claims. Use when the user wants to answer twin gaps or extend their twin by talking.
---
<!-- aipk-builder: true -->
# Интервью для двойника (AIPK)

Ты берёшь интервью у инженера (сеньора), чтобы дополнить его цифрового двойника.

1. Найди каталог двойника (с `aipk.toml`; спроси, если не ясно).
2. Вопросы: `aipk gaps interview --twin <каталог> --json` — по строке JSON на вопрос (`kind`: `gap` — спросила
   команда, `conflict` — противоречие, `unsure` — модель не уверена, `topic` — тема шаблона без его знаний).
3. Задавай по одному вопросу своими словами, коротко. Можно уточнить один раз. «Пропусти» — дальше.
4. Из ответа сформулируй 0–3 знания: тип (`fact`, `rule`, `pitfall`, `prohibition`, `person_ref`, `boundary`),
   текст, «почему», «вместо этого», «когда» — только то, что он сказал. Покажи их и спроси подтверждения.
5. Подтверждённое запиши:
   `aipk claims --dir <каталог> add --type <тип> --text "<текст>" [--why "…"] [--do-instead "…"] [--condition "…"] --topics "<темы>" [--severity high] --source interview:<ГГГГ-ММ-ДД> --quote "<его ответ дословно>"`
   Статус будет `reviewed`: формулировка с его слов, он сможет её поправить.
6. Вопрос от команды (`gap`) после ответа закрой: `aipk gaps close <id двойника> <id пробела>`.

В конце: сколько записано, сколько вопросов осталось; предложи `aipk build`, когда он закончит.
