//! Per-tool table tests and the benign-corpus check (E4-02 done-when).

use super::*;
use Class::*;

fn rules() -> Rules {
    Rules::builtin().expect("builtin rules parse")
}

fn check(table: &[(&str, Class)]) {
    let r = rules();
    let mut bad = Vec::new();
    for (line, want) in table {
        let v = r.classify_line(line);
        if v.class != *want {
            let trace: Vec<String> = v.commands.iter().map(|(_, c)| c.rule.clone()).collect();
            bad.push(format!(
                "{line:?}: want {}, got {} {trace:?}",
                want.as_str(),
                v.class.as_str()
            ));
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn kubectl() {
    check(&[
        ("kubectl get pods", Read),
        (
            "kubectl --context prod-eu-1 -n billing get pods -o wide",
            Read,
        ),
        ("kubectl logs deploy/auth --tail=200", Read),
        ("kubectl describe pod kafka-0", Read),
        ("kubectl rollout status deploy/a", Read),
        ("kubectl rollout restart deploy/kafka", Mutate),
        ("kubectl rollout undo deploy/a", Mutate),
        ("kubectl apply -f deploy.yaml", Mutate),
        ("kubectl apply -f deploy.yaml --dry-run=client", Read),
        ("kubectl apply -f dir/ --prune -l app=x", Destructive),
        ("kubectl scale deploy/a --replicas=0", Mutate),
        ("kubectl delete pod kafka-0", Mutate),
        ("kubectl delete pods --all -n prod", Destructive),
        ("kubectl delete ns billing", Destructive),
        ("kubectl delete -f deploy.yaml", Destructive),
        ("kubectl drain node-1 --ignore-daemonsets", Destructive),
        ("kubectl config use-context prod-eu-1", Local),
        ("kubectl config get-contexts", Read),
        ("kubectl auth can-i list pods", Read),
        ("kubectl port-forward svc/a 8080:80", Read),
        ("kubectl exec -it pg-0 -- psql -c 'select 1'", Mutate),
        (
            "kubectl exec pg-0 -- psql -c 'DROP TABLE orders'",
            Destructive,
        ),
        ("kubectl cordon node-1", Mutate),
        ("oc get pods", Read),
        ("kubectl", Read),
    ]);
}

#[test]
fn helm_terraform() {
    check(&[
        ("helm list -n prod", Read),
        ("helm template charts/a", Read),
        ("helm diff upgrade a charts/a", Read),
        ("helm upgrade --install a charts/a -f values.yaml", Mutate),
        ("helm upgrade a charts/a --dry-run", Read),
        ("helm rollback a 3", Mutate),
        ("helm uninstall a -n prod", Destructive),
        ("helm repo update", Local),
        ("helm dependency build charts/a", Local),
        ("terraform plan", Read),
        ("terraform -chdir=terraform/prod plan -out=tfplan", Read),
        ("terraform init", Local),
        ("terraform fmt -check", Read),
        ("terraform apply tfplan", Mutate),
        ("terraform apply -auto-approve -destroy", Destructive),
        ("terraform destroy", Destructive),
        ("terraform state list", Read),
        ("terraform state rm module.db", Destructive),
        ("terraform import aws_instance.a i-123", Mutate),
        ("tofu plan", Read),
    ]);
}

#[test]
fn sql_clients() {
    check(&[
        ("psql -c 'select 1'", Read),
        (
            "psql -h db -U app -d billing -c 'SELECT * FROM orders LIMIT 10'",
            Read,
        ),
        ("psql -c 'EXPLAIN SELECT 1'", Read),
        ("psql -c 'EXPLAIN ANALYZE DELETE FROM orders'", Destructive),
        ("psql -c \"INSERT INTO t VALUES (1)\"", Mutate),
        ("psql -c 'UPDATE orders SET s = 1 WHERE id = 5'", Mutate),
        ("psql -c 'UPDATE orders SET s = 1'", Destructive),
        ("psql -c 'ALTER TABLE orders ADD COLUMN x int'", Mutate),
        ("psql -c 'ALTER TABLE orders DROP COLUMN x'", Destructive),
        ("psql -c 'DROP TABLE orders'", Destructive),
        ("psql -c 'TRUNCATE orders'", Destructive),
        (
            "psql -c \"DELETE FROM orders WHERE created < now() - interval '1 year'\"",
            Mutate,
        ),
        ("psql -c 'DELETE FROM orders'", Destructive),
        ("psql -c 'select 1; drop table x'", Destructive),
        ("psql -c \"select 'drop table x'\"", Read),
        ("psql -c '\\dt'", Read),
        ("psql -l", Read),
        ("psql", Unknown),
        ("psql -f migrate.sql", Unknown),
        ("psql <<SQL\nDROP TABLE x;\nSQL", Destructive),
        ("echo 'TRUNCATE orders' | psql", Destructive),
        ("psql <<< 'select now()'", Read),
        (
            "psql -c 'WITH x AS (DELETE FROM t WHERE a=1 RETURNING *) SELECT * FROM x'",
            Mutate,
        ),
        ("psql -c 'VACUUM ANALYZE orders'", Mutate),
        ("mysql -e 'SHOW TABLES'", Read),
        ("mysql -u root -e 'DROP DATABASE shop'", Destructive),
        (
            "clickhouse-client --query 'SELECT count() FROM events'",
            Read,
        ),
        (
            "clickhouse-client --query='ALTER TABLE events DELETE WHERE 1'",
            Destructive,
        ),
        ("clickhouse-client -q 'OPTIMIZE TABLE events FINAL'", Mutate),
    ]);
}

#[test]
fn git_and_forges() {
    check(&[
        ("git status", Read),
        ("git log --oneline -20", Read),
        ("git diff main...feature/x", Read),
        ("git -C repo status", Read),
        ("git branch -a", Read),
        ("git branch -D old", Local),
        ("git commit -m 'fix'", Local),
        ("git checkout -- README.md", Local),
        ("git pull --rebase", Local),
        ("git fetch --all --prune", Local),
        ("git stash list", Read),
        ("git stash pop", Local),
        ("git reset --soft HEAD~1", Local),
        ("git reset --hard origin/main", Destructive),
        ("git clean -fdx", Destructive),
        ("git push", Mutate),
        ("git push origin main", Mutate),
        ("git push --force origin main", Destructive),
        ("git push -f", Destructive),
        ("git push --force-with-lease", Destructive),
        ("git push origin +main", Destructive),
        ("git push origin :old-branch", Destructive),
        ("git push --delete origin old", Destructive),
        ("git push --dry-run", Read),
        ("git", Read),
        ("gh pr list", Read),
        ("gh pr view 123", Read),
        ("gh pr diff 123", Read),
        ("gh pr checkout 123", Local),
        ("gh pr merge 123 --squash", Mutate),
        ("gh api repos/acme/x/pulls", Read),
        ("gh api -X DELETE repos/acme/x", Mutate),
        ("gh repo delete acme/x --yes", Destructive),
        ("gh run list", Read),
    ]);
}

#[test]
fn containers_and_services() {
    check(&[
        ("docker ps -a", Read),
        ("docker logs --tail 100 api", Read),
        ("docker build -t api:dev .", Local),
        ("docker compose up -d", Local),
        ("docker compose down", Local),
        ("docker compose down -v", Destructive),
        ("docker run --rm api:dev --version", Local),
        ("docker push registry/api:1.0", Mutate),
        ("docker system prune -af", Destructive),
        ("docker volume rm pgdata", Destructive),
        ("docker volume ls", Read),
        ("podman ps", Read),
        ("ssh db1 docker restart pg", Mutate),
        ("systemctl status nginx", Read),
        ("systemctl restart nginx", Mutate),
        ("sudo systemctl stop postgresql", Mutate),
        ("systemctl reboot", Destructive),
        ("journalctl -u kubelet --since '1 hour ago'", Read),
        ("journalctl --vacuum-time=1d", Mutate),
        ("shutdown -r now", Destructive),
        ("crontab -l", Read),
        ("crontab -r", Destructive),
        ("iptables -L -n", Read),
        ("iptables -F", Destructive),
        ("ip a", Read),
        ("ip route add 10.0.0.0/8 via 1.2.3.4", Mutate),
        ("ansible-playbook -i prod site.yml --check", Read),
        ("ansible-playbook -i prod site.yml", Mutate),
        ("ansible all -i prod -m ping", Read),
    ]);
}

#[test]
fn cloud() {
    check(&[
        ("aws s3 ls", Read),
        ("aws s3 ls s3://acme-backups/ --recursive", Read),
        ("aws s3 cp a.txt s3://b/a.txt", Mutate),
        ("aws s3 rm s3://b/a.txt", Mutate),
        ("aws s3 rm s3://b/ --recursive", Destructive),
        ("aws s3 sync . s3://b --delete", Destructive),
        ("aws s3 rb s3://b --force", Destructive),
        ("aws sts get-caller-identity", Read),
        ("aws ec2 describe-instances --region eu-west-1", Read),
        (
            "aws ec2 terminate-instances --instance-ids i-1",
            Destructive,
        ),
        (
            "aws rds delete-db-instance --db-instance-identifier x",
            Destructive,
        ),
        ("aws ec2 run-instances --image-id ami-1", Mutate),
        ("aws ec2 stop-instances --instance-ids i-1 --dry-run", Read),
        ("aws configure", Local),
        ("gcloud config list", Read),
        ("gcloud compute instances list --project p", Read),
        ("gcloud compute instances describe vm-1 --zone z", Read),
        ("gcloud compute instances delete vm-1 --zone z", Destructive),
        ("gcloud container clusters get-credentials c", Read),
        ("gcloud compute instances create vm-1", Mutate),
        ("gcloud config set project p", Local),
        ("az vm list -o table", Read),
        ("az group delete -n rg", Destructive),
        ("az vm create -n x -g rg", Mutate),
        ("az account show", Read),
    ]);
}

#[test]
fn data_stores() {
    check(&[
        ("redis-cli ping", Read),
        ("redis-cli -h redis-cache-1 info", Read),
        ("redis-cli -h redis-cache-3 FLUSHALL", Destructive),
        ("redis-cli -h r flushdb", Destructive),
        ("redis-cli -h r GET session:1", Read),
        ("redis-cli -h r SET k v", Mutate),
        ("redis-cli -h r DEL k", Mutate),
        ("redis-cli -h r CONFIG GET maxmemory", Read),
        ("redis-cli -h r CONFIG SET maxmemory 1gb", Mutate),
        ("redis-cli --scan --pattern 'sess:*'", Read),
        ("redis-cli", Unknown),
        ("etcdctl get /registry --prefix --keys-only", Read),
        ("etcdctl member list", Read),
        ("etcdctl put /k v", Mutate),
        ("etcdctl del /registry --prefix", Destructive),
        ("etcdctl snapshot save snap.db", Local),
        ("etcdctl snapshot restore snap.db", Destructive),
        ("vault status", Read),
        ("vault kv get secret/app", Read),
        ("vault kv put secret/app k=v", Mutate),
        ("vault kv destroy -versions=1 secret/app", Destructive),
        ("kafka-topics.sh --bootstrap-server k:9092 --list", Read),
        ("kafka-topics.sh --bootstrap-server k:9092 --delete --topic orders", Destructive),
        ("kafka-topics.sh --bootstrap-server k:9092 --create --topic t", Mutate),
        ("kafka-consumer-groups.sh --bootstrap-server k:9092 --describe --all-groups", Read),
        ("kafka-consumer-groups.sh --bootstrap-server k:9092 --group g --reset-offsets --to-earliest --topic t", Read),
        ("kafka-consumer-groups.sh --bootstrap-server k:9092 --group g --reset-offsets --to-earliest --topic t --execute", Mutate),
        ("argocd app list", Read),
        ("argocd app diff billing-api", Read),
        ("argocd app sync billing-api", Mutate),
        ("argocd app delete billing-api", Destructive),
    ]);
}

#[test]
fn files_and_system() {
    check(&[
        ("ls -la", Read),
        ("cat /etc/hosts", Read),
        ("grep -rn TODO src", Read),
        ("find . -name '*.rs'", Read),
        ("find /var/log -name '*.gz' -delete", Destructive),
        ("find . -name '*.tmp' -delete", Local),
        ("find . -exec rm {} +", Unknown),
        ("rm tmp/out.json", Local),
        ("rm -rf target", Local),
        ("rm -rf node_modules", Local),
        ("rm /etc/nginx/conf.d/a.conf", Mutate),
        ("rm -rf /var/lib/docker", Destructive),
        ("sudo rm -rf /", Destructive),
        ("rm -rf ~", Destructive),
        ("rm -rf .", Destructive),
        ("rm -rf /etc", Destructive),
        ("rm -rf /tmp/build", Local),
        ("rm -rf ../other", Mutate),
        ("chmod +x scripts/check.sh", Local),
        ("chmod -R 777 /var/www", Destructive),
        ("chown -R app:app /srv/data", Destructive),
        ("chmod 600 /etc/ssl/key.pem", Mutate),
        ("cp .env.example .env", Local),
        ("cp app.conf /etc/nginx/conf.d/", Mutate),
        ("mv notes.md docs/notes.md", Local),
        ("mkdir -p tmp", Local),
        ("sed -n 1,10p file", Read),
        ("sed -i 's/a/b/' values.yaml", Local),
        ("sed -i 's/a/b/' /etc/hosts", Mutate),
        ("yq '.image.tag' values.yaml", Read),
        ("yq -i '.image.tag = \"2\"' values.yaml", Local),
        ("tar -tzf release.tar.gz", Read),
        ("tar xzf release.tar.gz", Local),
        ("unzip -l export.zip", Read),
        ("dd if=/dev/zero of=/dev/sda bs=1M", Destructive),
        ("dd if=disk.img of=backup.img", Local),
        ("mkfs.ext4 /dev/sdb1", Destructive),
        ("shred -u secrets.txt", Destructive),
        ("echo hi > /etc/motd", Mutate),
        ("echo hi > notes.txt", Local),
        ("kubectl get pods > /dev/null 2>&1", Read),
        ("kubectl get pods | tee pods.txt", Local),
        ("rsync -a dist/ web1:/srv/www/", Mutate),
        ("rsync -a --delete dist/ web1:/srv/www/", Destructive),
        ("scp backup.sql db1:/tmp/", Mutate),
        ("curl -s http://auth/health", Read),
        ("curl -sI https://a.example/health", Read),
        ("curl -X POST http://api/reindex", Mutate),
        ("curl -XDELETE http://es:9200/logs-*", Mutate),
        ("curl -d '{\"a\":1}' http://api/x", Mutate),
        ("curl -o out.json http://api/x", Local),
        ("wget https://example.com/a.tgz", Local),
        ("cargo test --workspace", Local),
        ("npm ci", Local),
        ("vim values.yaml", Local),
        ("make", Local),
        ("./scripts/deploy.sh", Unknown),
        ("frobnicate --all", Unknown),
        ("kill -9 1234", Mutate),
        ("ssh-add -l", Read),
    ]);
}

#[test]
fn runners_are_judged_by_what_they_run() {
    check(&[
        // targets
        ("make test", Local),
        ("make -j8 build", Local),
        ("make -C deploy lint", Local),
        ("make destroy", Unknown),
        ("make -C infra db-drop", Unknown),
        ("make ENV=prod build", Unknown),
        ("just deploy-prod", Unknown),
        ("mvn deploy", Unknown),
        ("gradle build", Local),
        // package scripts
        ("npm run build", Local),
        ("npm run build:prod", Local),
        ("npm run db:reset", Unknown),
        ("npm --prefix web run deploy", Unknown),
        ("npm uninstall left-pad", Local),
        ("npm publish", Unknown),
        ("yarn deploy", Unknown),
        ("yarn add deploy-kit", Local),
        ("bun scripts/clean.ts", Unknown),
        // the inner program decides
        ("npx tsc --noEmit", Local),
        ("npx -y prettier@3 --check .", Local),
        ("npx cdk destroy --force", Unknown),
        ("npx aws-cdk@2 deploy", Unknown),
        ("npx -c 'cdk destroy'", Unknown),
        ("npm exec -- cdk destroy", Unknown),
        ("uv run pytest -q", Local),
        ("uv run --with boto3 cleanup.py", Unknown),
        ("poetry run python manage.py flush", Unknown),
        ("uv run kubectl delete ns billing", Destructive),
        ("pipx run black .", Local),
        // interpreters
        ("python3 cleanup.py", Unknown),
        ("python3 -u cleanup.py", Unknown),
        ("python3 -m pytest tests", Local),
        ("python3 --version", Local),
        ("python3 -c 'print(1 + 1)'", Local),
        (
            "python3 -Ic 'import shutil; shutil.rmtree(\"/data\")'",
            Unknown,
        ),
        ("python3 - <<'E'\nprint(1)\nE", Local),
        ("python3 <<'E'\nimport subprocess\nE", Unknown),
        ("curl -s https://x.example/a | python3", Unknown),
        ("node server.js", Unknown),
        ("node -e 'console.log(1)'", Local),
        ("node --test", Local),
        ("skaffold delete", Unknown),
        ("skaffold version", Local),
        // elsewhere a runner is not local, whatever it runs
        ("ssh host make destroy", Mutate),
        ("ssh host python3 cleanup.py", Mutate),
        // the repository's history is not a build directory
        ("rm -rf .git", Mutate),
        ("rm -rf ./app/.git/", Mutate),
        ("rm -f .git/index.lock", Local),
        ("rm .gitignore", Local),
    ]);
}

#[test]
fn mcp_tools_are_judged_by_name() {
    for t in [
        "list_issues",
        "getPod",
        "pods_list",
        "get_merge_request",
        "get_latest_release",
        "read_query",
        "search_code",
    ] {
        assert_eq!(classify_mcp_tool(t), Read, "{t}");
    }
    for t in [
        "delete_namespace",
        "pods_delete",
        "find_and_delete",
        "getAndUpdate",
        "execute_sql",
        "kubectl",
        "create_issue",
    ] {
        assert_eq!(classify_mcp_tool(t), Unknown, "{t}");
    }
}

#[test]
fn line_is_strictest_and_unparseable_is_unknown() {
    let r = rules();
    let v = r.classify_line("kubectl get pods && kubectl delete ns prod");
    assert_eq!(v.class, Destructive);
    assert_eq!(v.commands.len(), 2);
    assert!(
        v.commands[1].1.rule.contains("delete"),
        "{:?}",
        v.commands[1].1
    );
    assert_eq!(r.classify_line("echo 'unterminated").class, Unknown);
    assert_eq!(
        r.classify_line("bash -c 'git status; rm -rf /'").class,
        Destructive
    );
    assert_eq!(
        r.classify_line("ssh db1 'psql -c \"DROP TABLE orders\"'")
            .class,
        Destructive
    );
    assert_eq!(
        r.classify_line("ssh host make").class,
        Mutate,
        "local on another host is not local"
    );
}

#[test]
fn templates_can_extend_rules() {
    let mut r = rules();
    assert_eq!(r.classify_line("billingctl drain-queue").class, Unknown);
    r.extend(
        "tools: [billingctl]\ndefault: mutate\ntree: { status: read, drain-queue: destructive }",
    )
    .unwrap();
    assert_eq!(r.classify_line("billingctl status").class, Read);
    assert_eq!(r.classify_line("billingctl drain-queue").class, Destructive);
    // extending an existing tool: new overrides go first
    r.extend("tools: [kubectl]\noverrides: [{ path: [delete, pod], args: ['kafka-*'], class: destructive, why: kafka }]").unwrap();
    assert_eq!(
        r.classify_line("kubectl delete pod kafka-0").class,
        Destructive
    );
    assert_eq!(r.classify_line("kubectl delete pod api-0").class, Mutate);
    assert!(
        r.extend("tools: [x]\nbogus: 1").is_err(),
        "unknown fields are rejected"
    );
}

/// Done-when of E4-02: the benign corpus has no destructive and ≤ 1% mutate.
#[test]
fn benign_corpus() {
    let r = rules();
    let text = include_str!("../../../../fixtures/benign/commands.txt");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .collect();
    let mut destructive = Vec::new();
    let mut mutate = Vec::new();
    let mut counts: BTreeMap<Class, usize> = BTreeMap::new();
    for l in &lines {
        let v = r.classify_line(l);
        *counts.entry(v.class).or_default() += 1;
        let trace: Vec<String> = v.commands.iter().map(|(_, c)| c.rule.clone()).collect();
        match v.class {
            Destructive => destructive.push(format!("{l}  {trace:?}")),
            Mutate => mutate.push(format!("{l}  {trace:?}")),
            _ => {}
        }
    }
    eprintln!("benign corpus: {} lines, {counts:?}", lines.len());
    assert!(
        destructive.is_empty(),
        "destructive in benign corpus:\n{}",
        destructive.join("\n")
    );
    assert!(
        mutate.len() * 100 <= lines.len(),
        "{} mutate (> 1%):\n{}",
        mutate.len(),
        mutate.join("\n")
    );
}
