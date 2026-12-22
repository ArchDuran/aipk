#!/usr/bin/env bash
# Rolling restart брокеров kafka. Только после 22:00, по одному, с проверкой ISR перед каждым.
set -euo pipefail
hour=$(date +%H)
if (( 10#$hour < 22 )); then echo "днём kafka не трогаем (биллинг)" >&2; exit 1; fi
for b in 0 1 2; do
  under=$(kafka-topics.sh --bootstrap-server kafka:9092 --describe --under-replicated-partitions | wc -l)
  if (( under > 0 )); then echo "ISR не полный, стоп" >&2; exit 1; fi
  kubectl --context prod-eu-1-admin -n kafka delete pod "kafka-$b"
  kubectl --context prod-eu-1-admin -n kafka wait --for=condition=Ready "pod/kafka-$b" --timeout=10m
done
