#!/usr/bin/env bash
# Проверяет, что ночной бэкап postgres (wal-g, 03:00) появился в s3://acme-backups/pg. Только чтение.
set -euo pipefail
today=$(date -u +%Y-%m-%d)
aws s3 ls s3://acme-backups/pg/basebackups_005/ | grep -q "$today" \
  && echo "ok: backup for $today" \
  || { echo "no backup for $today" >&2; exit 1; }
