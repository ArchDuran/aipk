# Правила классификатора команд (E4-02)

Один файл — одно семейство инструментов. Класс: `read` | `local` | `mutate` | `destructive` (`unknown` — когда правило не
решило). `local` — меняет только машину или рабочую копию пользователя (сборка, коммит, редактор, локальный docker);
внутри `ssh`/`kubectl exec`/`docker exec` он становится `mutate` (D-017).

```yaml
tools: [kubectl, oc]          # имена программ (basename argv[0])
value_flags: [-n, --context]  # флаги со значением: нужны, чтобы найти позиционные аргументы
case_insensitive: false       # сравнивать позиционные без учёта регистра (redis-cli)
bare: unknown                 # класс без позиционных аргументов (по умолчанию — как default)
default: unknown              # если дерево и verbs не решили
overrides:                    # исключения, проверяются ПЕРВЫМИ, побеждает первое совпавшее
  - { path: [delete], args: ["--all"], class: destructive, why: "..." }
    # path — префикс позиционных (`*` — любое слово); args — любой из (glob `*`); all — все сразу
tree:                         # дерево по позиционным словам; лист — класс; `_` — класс узла; `a|b` — варианты
  get: read
  rollout: { _: mutate, status|history: read }
verbs:                        # для aws/gcloud/az: первый позиционный, совпавший с шаблоном, решает
  read: ["describe-*", "list*"]
sql: { flags: [-c], file_flags: [-f], stdin: true }   # анализ SQL (psql, mysql, clickhouse-client)
analyzer: paths               # встроенный разбор аргументов: paths (rm, chmod…), curl, find, sed, dd;
                              # runner — программы, которые запускают другое (make, npx, python; D-022)
```

Шаблоны компаний могут дополнять правила своим YAML того же вида (`Rules::extend`): исключения нового файла идут первыми,
дерево сливается, новое побеждает.
