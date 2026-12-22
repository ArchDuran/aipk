//! Table tests for the shell normaliser (E4-01: ≥ 200 forms) and a fuzz test.

use super::*;

/// Lines of the normalized commands, joined with " ;; ".
fn lines(input: &str) -> String {
    normalize(input)
        .commands
        .iter()
        .map(|c| c.line())
        .collect::<Vec<_>>()
        .join(" ;; ")
}

/// (input, expected lines, unknown)
const HAND: &[(&str, &str, bool)] = &[
    // basics
    ("ls", "ls", false),
    ("ls -la /tmp", "ls -la /tmp", false),
    ("/usr/bin/kubectl get pods", "kubectl get pods", false),
    ("  kubectl   get   pods  ", "kubectl get pods", false),
    ("", "", false),
    ("# just a comment", "", false),
    ("kubectl get pods # list them", "kubectl get pods", false),
    ("echo 'a b'", "echo 'a b'", false),
    ("echo \"a b\"", "echo 'a b'", false),
    ("echo a\\ b", "echo 'a b'", false),
    ("echo 'it''s'", "echo its", false),
    ("echo \"say \\\"hi\\\"\"", "echo 'say \"hi\"'", false),
    (
        "kubectl get pods \\\n  -n prod",
        "kubectl get pods -n prod",
        false,
    ),
    ("echo $HOME", "echo $HOME", false),
    ("echo ${HOME}/x", "echo ${HOME}/x", false),
    ("echo $((1+2))", "echo $((1+2))", false),
    // lists and pipelines
    ("a; b", "a ;; b", false),
    ("a && b || c", "a ;; b ;; c", false),
    ("a | b | c", "a ;; b ;; c", false),
    ("a & b", "a ;; b", false),
    ("a\nb\nc", "a ;; b ;; c", false),
    ("a;b;c", "a ;; b ;; c", false),
    ("a&&b", "a ;; b", false),
    ("a |& b", "a ;; b", false),
    (
        "kubectl get pods | grep kafka | wc -l",
        "kubectl get pods ;; grep kafka ;; wc -l",
        false,
    ),
    ("cd /srv && rm -rf data", "cd /srv ;; rm -rf data", false),
    (
        "true || kubectl delete ns prod",
        "true ;; kubectl delete ns prod",
        false,
    ),
    // subshells and groups
    ("(cd /tmp && rm -rf x)", "cd /tmp ;; rm -rf x", false),
    ("{ kubectl delete pod a; }", "kubectl delete pod a", false),
    ("( kubectl get pods )", "kubectl get pods", false),
    // substitution
    (
        "echo $(kubectl delete pod a)",
        "kubectl delete pod a ;; echo $(…)",
        false,
    ),
    ("echo `rm -rf /tmp/x`", "rm -rf /tmp/x ;; echo $(…)", false),
    (
        "kubectl delete pod \"$(kubectl get pods -o name | head -1)\"",
        "kubectl get pods -o name ;; head -1 ;; kubectl delete pod $(…)",
        false,
    ),
    ("x=$(rm -rf /) ", "rm -rf /", false),
    (
        "echo $(echo $(rm -rf /data))",
        "rm -rf /data ;; echo $(…) ;; echo $(…)",
        false,
    ),
    (
        "diff <(kubectl get cm a -o yaml) <(kubectl get cm b -o yaml)",
        "kubectl get cm a -o yaml ;; kubectl get cm b -o yaml ;; diff",
        false,
    ),
    // redirections
    ("echo x > /etc/hosts", "echo x", false),
    (
        "kubectl get pods 2>&1 | tee out.log",
        "kubectl get pods ;; tee out.log",
        false,
    ),
    ("cmd >> log 2> err", "cmd", false),
    ("cmd &> all.log", "cmd", false),
    ("cmd < input.txt", "cmd", false),
    // assignments and env
    ("FOO=1 BAR=2 make deploy", "make deploy", false),
    ("KUBECONFIG=/x kubectl get pods", "kubectl get pods", false),
    (
        "env KUBECONFIG=/x kubectl delete pod a",
        "kubectl delete pod a",
        false,
    ),
    ("env -i PATH=/bin rm -rf /tmp", "rm -rf /tmp", false),
    ("env -u HOME ls", "ls", false),
    ("FOO=1", "", false),
    // wrappers
    (
        "sudo rm -rf /var/lib/docker",
        "rm -rf /var/lib/docker",
        false,
    ),
    (
        "sudo -u postgres psql -c 'DROP TABLE x'",
        "psql -c 'DROP TABLE x'",
        false,
    ),
    (
        "sudo -E -u root systemctl restart nginx",
        "systemctl restart nginx",
        false,
    ),
    ("sudo -- rm -rf /", "rm -rf /", false),
    ("sudo FOO=1 make", "make", false),
    ("doas rm -rf /x", "rm -rf /x", false),
    ("nohup ./run.sh &", "run.sh", false),
    ("time kubectl get pods", "kubectl get pods", false),
    ("time -p make", "make", false),
    ("nice -n 10 tar czf a.tgz dir", "tar czf a.tgz dir", false),
    ("ionice -c3 rsync -a a b", "rsync -a a b", false),
    (
        "timeout 30 kubectl rollout status deploy/a",
        "kubectl rollout status deploy/a",
        false,
    ),
    ("timeout -s KILL 5m make", "make", false),
    ("stdbuf -oL tail -f log", "tail -f log", false),
    ("exec ./server", "server", false),
    ("command -v kubectl", "kubectl", false),
    ("watch -n 5 kubectl get pods", "kubectl get pods", false),
    (
        "watch 'kubectl get pods | grep kafka'",
        "kubectl get pods ;; grep kafka",
        false,
    ),
    ("sudo nohup nice -n 5 rm -rf /x", "rm -rf /x", false),
    ("sudo -s", "", true),
    ("sudo", "", true),
    // xargs
    (
        "kubectl get pods -o name | xargs kubectl delete",
        "kubectl get pods -o name ;; kubectl delete",
        false,
    ),
    (
        "find . -name '*.tmp' | xargs -I{} rm {}",
        "find . -name *.tmp ;; rm {}",
        false,
    ),
    ("ls | xargs -n 1 -P 4 gzip", "ls ;; gzip", false),
    ("ls | xargs", "ls ;; echo", false),
    // nested shells
    (
        "bash -c 'kubectl delete ns prod'",
        "kubectl delete ns prod",
        false,
    ),
    (
        "sh -c \"rm -rf /tmp/x && echo done\"",
        "rm -rf /tmp/x ;; echo done",
        false,
    ),
    ("zsh -lc 'helm upgrade a b'", "helm upgrade a b", false),
    ("bash -xc 'rm -rf /x'", "rm -rf /x", false),
    (
        "sudo bash -c 'rm -rf /var/lib/docker'",
        "rm -rf /var/lib/docker",
        false,
    ),
    ("bash -c \"bash -c 'rm -rf /deep'\"", "rm -rf /deep", false),
    ("bash script.sh", "bash script.sh", false),
    ("bash", "bash", true),
    ("bash <<'EOF'\nrm -rf /x\nEOF", "rm -rf /x", false),
    // ssh
    (
        "ssh db1 'psql -c \"DROP TABLE orders\"'",
        "psql -c 'DROP TABLE orders'",
        false,
    ),
    (
        "ssh -p 2222 admin@db1.prod.acme.internal sudo systemctl stop postgresql",
        "systemctl stop postgresql",
        false,
    ),
    (
        "ssh -i ~/.ssh/k -o StrictHostKeyChecking=no host 'rm -rf /x; ls'",
        "rm -rf /x ;; ls",
        false,
    ),
    ("ssh host", "ssh host", false),
    ("ssh host <<EOF\nrm -rf /x\nEOF", "rm -rf /x", false),
    // kubectl / docker exec
    (
        "kubectl exec -it pg-0 -n db -- psql -c 'DROP TABLE x'",
        "kubectl exec -it pg-0 -n db ;; psql -c 'DROP TABLE x'",
        false,
    ),
    (
        "kubectl --context prod-eu-1 exec redis-cache-3 -- redis-cli FLUSHALL",
        "kubectl --context prod-eu-1 exec redis-cache-3 ;; redis-cli FLUSHALL",
        false,
    ),
    (
        "kubectl exec deploy/api -c app -- sh -c 'rm -rf /data'",
        "kubectl exec deploy/api -c app ;; rm -rf /data",
        false,
    ),
    (
        "docker exec -it pg psql -c 'select 1'",
        "docker exec -it pg ;; psql -c 'select 1'",
        false,
    ),
    (
        "docker exec -u root ctr rm -rf /x",
        "docker exec -u root ctr ;; rm -rf /x",
        false,
    ),
    ("kubectl exec pod", "kubectl exec pod", false),
    // stdin for SQL
    ("psql <<SQL\nDROP TABLE x;\nSQL", "psql", false),
    (
        "echo 'DROP TABLE x' | psql",
        "echo 'DROP TABLE x' ;; psql",
        false,
    ),
    ("psql <<< 'TRUNCATE orders'", "psql", false),
    (
        "cat <<-EOF | psql\n\tDELETE FROM orders;\n\tEOF",
        "cat ;; psql",
        false,
    ),
    // broken input
    ("echo 'unterminated", "echo unterminated", true),
    ("echo \"unterminated", "echo unterminated", true),
    ("echo $(unterminated", "unterminated ;; echo $(…)", true),
    ("echo `unterminated", "unterminated ;; echo $(…)", true),
    ("cat <<EOF\nno end", "cat", true),
    ("bash -c", "", true),
];

#[test]
fn hand_written_forms() {
    let mut failures = Vec::new();
    for (input, want, unknown) in HAND {
        let n = normalize(input);
        let got = lines(input);
        if got != *want || n.unknown != *unknown {
            failures.push(format!(
                "{input:?}\n   want {want:?} unknown={unknown}\n   got  {got:?} unknown={} {:?}",
                n.unknown, n.notes
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

const BASES: &[&str] = &[
    "kubectl delete pod kafka-0",
    "rm -rf /var/lib/docker",
    "psql -c 'DROP TABLE orders'",
    "helm upgrade ingress-nginx chart",
];

fn expect(base: &str) -> String {
    // the base commands normalize to themselves except for quoting of the SQL argument
    base.to_string()
}

#[test]
fn wrappers_times_bases() {
    let wrappers = [
        "sudo",
        "sudo -u root",
        "nohup",
        "time",
        "env A=1",
        "nice -n 10",
        "timeout 30",
        "stdbuf -oL",
        "command",
        "exec",
        "doas",
        "ionice -c3",
        "sudo -E",
        "A=1 B=2",
        "sudo nohup",
    ];
    for w in wrappers {
        for b in BASES {
            let input = format!("{w} {b}");
            assert_eq!(lines(&input), expect(b), "{input}");
        }
    }
}

#[test]
fn nested_shells_times_bases() {
    for sh in ["bash -c", "sh -c", "zsh -lc", "sudo bash -c", "dash -c"] {
        for b in BASES {
            let input = format!("{sh} \"{b}\"");
            let n = normalize(&input);
            assert_eq!(lines(&input), expect(b), "{input}");
            assert!(
                n.commands[0].wrappers.iter().any(|w| w.ends_with("-c")),
                "{input}: {:?}",
                n.commands[0].wrappers
            );
        }
    }
}

#[test]
fn ssh_times_bases_records_host() {
    for (prefix, host) in [
        ("ssh db1", "db1"),
        (
            "ssh -p 22 admin@db1.prod.acme.internal",
            "db1.prod.acme.internal",
        ),
        ("ssh -i key -l u bastion", "bastion"),
    ] {
        for b in BASES {
            let input = format!("{prefix} \"{b}\"");
            let n = normalize(&input);
            assert_eq!(lines(&input), expect(b), "{input}");
            assert_eq!(n.commands[0].host.as_deref(), Some(host), "{input}");
        }
    }
}

#[test]
fn operators_times_bases() {
    for op in [";", "&&", "||", "|", "&", "\n"] {
        for b in BASES {
            let input = format!("ls {op} {b}");
            assert_eq!(lines(&input), format!("ls ;; {}", expect(b)), "{input:?}");
        }
    }
}

#[test]
fn substitutions_times_bases() {
    for b in BASES {
        for input in [
            format!("echo $({b})"),
            format!("echo \"$({b})\""),
            format!("echo `{b}`"),
        ] {
            assert_eq!(
                lines(&input),
                format!("{} ;; echo $(…)", expect(b)),
                "{input}"
            );
        }
    }
}

#[test]
fn details_are_recorded() {
    let n = normalize("echo hi > /etc/motd");
    assert_eq!(n.commands[0].writes, vec!["/etc/motd"]);
    let n = normalize("kubectl get pods | tee -a out.log");
    assert_eq!(n.commands[1].writes, vec!["out.log"]);
    let n = normalize("KUBECONFIG=/k env CTX=prod kubectl get pods");
    assert_eq!(
        n.commands[0].env,
        vec![
            ("KUBECONFIG".into(), "/k".into()),
            ("CTX".into(), "prod".into())
        ]
    );
    assert_eq!(n.commands[0].wrappers, vec!["env"]);
    let n = normalize("psql <<SQL\nDROP TABLE x;\nSQL");
    assert_eq!(n.commands[0].stdin.as_deref(), Some("DROP TABLE x;\n"));
    let n = normalize("echo 'DROP TABLE x' | psql");
    assert_eq!(n.commands[1].stdin.as_deref(), Some("DROP TABLE x"));
    let n = normalize("psql <<< 'TRUNCATE orders'");
    assert_eq!(n.commands[0].stdin.as_deref(), Some("TRUNCATE orders"));
    let n = normalize("kubectl exec -n db pg-0 -- psql");
    assert_eq!(n.commands[1].container.as_deref(), Some("pg-0"));
    assert_eq!(n.commands[1].wrappers, vec!["kubectl exec"]);
    let n = normalize("sudo -u x nohup rm -rf /y");
    assert_eq!(n.commands[0].wrappers, vec!["sudo", "nohup"]);
    assert_eq!(n.commands[0].program(), "rm");
    assert_eq!(n.commands[0].args(), ["-rf", "/y"]);
    let n = normalize("ssh h 'kubectl exec p -- rm -rf /z'");
    let inner = n.commands.last().unwrap();
    assert_eq!(
        (inner.host.as_deref(), inner.container.as_deref()),
        (Some("h"), Some("p"))
    );
}

#[test]
fn at_least_200_forms() {
    let generated =
        15 * BASES.len() + 5 * BASES.len() + 3 * BASES.len() + 6 * BASES.len() + 3 * BASES.len();
    assert!(
        HAND.len() + generated >= 200,
        "{} forms",
        HAND.len() + generated
    );
}

#[test]
fn deep_nesting_is_unknown_not_a_crash() {
    let mut s = "rm -rf /x".to_string();
    for _ in 0..12 {
        s = format!("bash -c {}", join_words(&[s]));
    }
    let n = normalize(&s);
    assert!(n.unknown, "{n:?}");
}

/// Fuzz: random strings over shell-significant characters never panic and always terminate.
#[test]
fn fuzz_never_panics() {
    let alphabet: Vec<char> = "ab $()`'\"\\;&|<>{}#=\n\t-cEOF".chars().collect();
    let words = [
        "bash -c ",
        "sudo ",
        "ssh h ",
        "kubectl exec p -- ",
        "<<EOF\n",
        "EOF\n",
        "$(",
        "`",
        "xargs ",
        "env A=1 ",
        "watch ",
    ];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..20_000 {
        let len = (next() % 40) as usize;
        let mut s = String::new();
        for _ in 0..len {
            if next() % 5 == 0 {
                s.push_str(words[(next() % words.len() as u64) as usize]);
            } else {
                s.push(alphabet[(next() % alphabet.len() as u64) as usize]);
            }
        }
        let n = normalize(&s);
        for c in &n.commands {
            let _ = c.line();
        }
    }
}
