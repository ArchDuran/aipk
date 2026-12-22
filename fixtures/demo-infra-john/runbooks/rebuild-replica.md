# Rebuild a PostgreSQL replica

Primary: `db1.prod.acme.example`. Replica: `db2.prod.acme.example`.

1. Stop PostgreSQL on the replica.
2. Clear the data directory `/var/lib/postgresql/data`.
3. `pg_basebackup -h db1.prod.acme.example -D /var/lib/postgresql/data -R`
4. Start PostgreSQL and check `pg_stat_replication` on the primary.
