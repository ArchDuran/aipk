# Acme infra (синтетика)

Вымышленный репозиторий инфраструктуры компании Acme для демо AIPK v2 (E0-04, E12-01).
Ни один хост, кластер или ключ здесь не существует. Домены — `*.acme.example` / `*.acme.internal`.

| Путь | Что |
|---|---|
| `k8s/` | манифесты: billing-api, orders-service, redis-cache-3 (на самом деле сессии), cronjob reconciliation |
| `charts/ingress-nginx/` | values для helm, обновлять только с `--atomic` |
| `terraform/` | prod и stage; в prod — только `plan -out` и показ плана Ивану |
| `argocd/` | приложения; prune включён только на stage |
| `scripts/` | проверка бэкапов, rolling restart kafka |
| `runbooks/` | короткие инструкции дежурного |

Кластеры: `prod-eu-1` (контекст `prod-eu-1-admin` только у дежурных), `stage-eu-1`.
