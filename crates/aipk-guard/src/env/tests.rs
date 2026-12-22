use super::*;
use crate::shell::normalize;
use std::time::Instant;

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Tmp {
        let p =
            std::env::temp_dir().join(format!("aipk-env-{tag}-{}-{}", std::process::id(), now()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const KUBECONFIG: &str = "apiVersion: v1\nclusters: []\ncontexts:\n- name: stage-eu-1\n- name: prod-eu-1\ncurrent-context: \"stage-eu-1\"\nkind: Config\n";

fn setup(tag: &str) -> (Tmp, Detector) {
    let t = Tmp::new(tag);
    let home = t.0.join("home");
    std::fs::create_dir_all(home.join(".kube")).unwrap();
    std::fs::write(home.join(".kube/config"), KUBECONFIG).unwrap();
    let repo = t.0.join("repo/sub/dir");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(t.0.join("repo/.git")).unwrap();
    std::fs::write(
        t.0.join("repo/.git/HEAD"),
        "ref: refs/heads/feature/OPS-1234\n",
    )
    .unwrap();
    let env = BTreeMap::from([("AIPK_HOSTNAME".to_string(), "dev-laptop".to_string())]);
    let d = Detector {
        env,
        home: Some(home),
        cache_dir: Some(t.0.join("cache")),
    };
    (t, d)
}

fn policy_envs() -> BTreeMap<String, EnvDetect> {
    let y = "prod: { kube_context: ['prod-*'], hostname: ['*.prod.acme.internal'], aws_profile: [prod] }\nstage: { kube_context: ['stage-*'] }\nrelease: { git_branch: ['release/*'], path: ['/srv/prod/**'] }\n";
    serde_yaml_ng::from_str(y).unwrap()
}

#[test]
fn machine_facts() {
    let (t, d) = setup("machine");
    let cwd = t.0.join("repo/sub/dir");
    let f = d.machine(&cwd);
    assert_eq!(f.kube_context.as_deref(), Some("stage-eu-1"));
    assert_eq!(f.hostname.as_deref(), Some("dev-laptop"));
    assert_eq!(f.git_branch.as_deref(), Some("feature/OPS-1234"));
    assert_eq!(f.path.as_deref(), Some(cwd.to_str().unwrap()));
    assert_eq!(f.aws_profile, None);
    // KUBECONFIG list: first file with a current-context wins
    let mut d2 = d.clone();
    std::fs::write(t.0.join("empty.yaml"), "kind: Config\n").unwrap();
    std::fs::write(t.0.join("prod.yaml"), "current-context: prod-eu-1\n").unwrap();
    d2.env.insert(
        "KUBECONFIG".into(),
        format!(
            "{}{}{}",
            t.0.join("empty.yaml").display(),
            if cfg!(windows) { ';' } else { ':' },
            t.0.join("prod.yaml").display()
        ),
    );
    d2.cache_dir = None;
    assert_eq!(d2.machine(&cwd).kube_context.as_deref(), Some("prod-eu-1"));
}

#[test]
fn git_worktree_file_and_detached_head() {
    let t = Tmp::new("git");
    std::fs::create_dir_all(t.0.join("main/.git/worktrees/wt")).unwrap();
    std::fs::write(
        t.0.join("main/.git/worktrees/wt/HEAD"),
        "ref: refs/heads/release/2.0\n",
    )
    .unwrap();
    std::fs::create_dir_all(t.0.join("wt")).unwrap();
    std::fs::write(
        t.0.join("wt/.git"),
        format!("gitdir: {}\n", t.0.join("main/.git/worktrees/wt").display()),
    )
    .unwrap();
    assert_eq!(git_branch(&t.0.join("wt")).as_deref(), Some("release/2.0"));
    std::fs::write(
        t.0.join("main/.git/HEAD"),
        "0123456789abcdef0123456789abcdef01234567\n",
    )
    .unwrap();
    assert_eq!(
        git_branch(&t.0.join("main")).as_deref(),
        Some("0123456789ab")
    );
    assert_eq!(git_branch(Path::new("/")), None);
}

#[test]
fn command_overrides_machine() {
    let (t, d) = setup("cmd");
    let m = d.machine(&t.0.join("repo"));
    let one = |line: &str| normalize(line).commands.last().unwrap().clone();
    // Done-when: --context in the command overrides the current context
    assert_eq!(
        d.for_command(&m, &one("kubectl --context prod-x delete pod a"))
            .kube_context
            .as_deref(),
        Some("prod-x")
    );
    assert_eq!(
        d.for_command(&m, &one("kubectl delete pod a --context=prod-y"))
            .kube_context
            .as_deref(),
        Some("prod-y")
    );
    assert_eq!(
        d.for_command(&m, &one("helm upgrade a b --kube-context prod-eu-1"))
            .kube_context
            .as_deref(),
        Some("prod-eu-1")
    );
    assert_eq!(
        d.for_command(&m, &one("kubectl get pods"))
            .kube_context
            .as_deref(),
        Some("stage-eu-1")
    );
    std::fs::write(t.0.join("prod.yaml"), "current-context: prod-eu-1\n").unwrap();
    // a Windows path in a bash command is written with `/`
    let kc = t.0.join("prod.yaml").display().to_string();
    let kc = if cfg!(windows) {
        kc.replace('\\', "/")
    } else {
        kc
    };
    assert_eq!(
        d.for_command(&m, &one(&format!("KUBECONFIG={kc} kubectl get pods")))
            .kube_context
            .as_deref(),
        Some("prod-eu-1")
    );
    assert_eq!(
        d.for_command(&m, &one(&format!("kubectl --kubeconfig {kc} get pods")))
            .kube_context
            .as_deref(),
        Some("prod-eu-1")
    );
    assert_eq!(
        d.for_command(&m, &one("aws --profile prod s3 ls"))
            .aws_profile
            .as_deref(),
        Some("prod")
    );
    assert_eq!(
        d.for_command(&m, &one("AWS_PROFILE=prod aws s3 ls"))
            .aws_profile
            .as_deref(),
        Some("prod")
    );
    let remote = d.for_command(
        &m,
        &one("ssh admin@db1.prod.acme.internal 'systemctl restart pg'"),
    );
    assert_eq!(remote.hostname.as_deref(), Some("db1.prod.acme.internal"));
    assert_eq!(
        (remote.kube_context, remote.git_branch, remote.path),
        (None, None, None)
    );
}

#[test]
fn policy_matching() {
    let m = EnvMatcher::new(&policy_envs()).unwrap();
    let f = |k: Option<&str>, h: Option<&str>, b: Option<&str>, p: Option<&str>| Facts {
        kube_context: k.map(String::from),
        hostname: h.map(String::from),
        git_branch: b.map(String::from),
        path: p.map(String::from),
        aws_profile: None,
    };
    assert_eq!(
        m.matches(&f(Some("prod-eu-1"), None, None, None)),
        vec![("prod".to_string(), "kube_context=prod-eu-1".to_string())]
    );
    assert_eq!(
        m.matches(&f(Some("stage-eu-1"), None, None, None))[0].0,
        "stage"
    );
    assert_eq!(
        m.matches(&f(None, Some("db1.prod.acme.internal"), None, None))[0].0,
        "prod"
    );
    assert_eq!(
        m.matches(&f(None, None, Some("release/2.0"), None))[0].0,
        "release"
    );
    assert_eq!(
        m.matches(&f(None, None, None, Some("/srv/prod/app/deploy")))[0].0,
        "release"
    );
    assert!(m
        .matches(&f(
            Some("kind-dev"),
            Some("dev-laptop"),
            Some("main"),
            Some("/home/u/x")
        ))
        .is_empty());
    let both = m.matches(&f(Some("prod-eu-1"), None, Some("release/1"), None));
    assert_eq!(
        both.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        ["prod", "release"]
    );
    let bad: BTreeMap<String, EnvDetect> =
        serde_yaml_ng::from_str("x: { kube_context: ['prod-[' ] }").unwrap();
    assert!(EnvMatcher::new(&bad).is_err());
}

#[test]
fn cache_hits_and_sees_context_switch() {
    let (t, d) = setup("cache");
    let cwd = t.0.join("repo");
    let first = d.machine(&cwd);
    assert!(t.0.join("cache/env.json").exists());
    // remove the repo marker: a cached answer still says the old branch
    std::fs::remove_dir_all(t.0.join("repo/.git")).unwrap();
    assert_eq!(d.machine(&cwd), first, "served from cache");
    // switching context rewrites the kubeconfig: mtime changes the key, the switch is seen at once
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        d.home.as_ref().unwrap().join(".kube/config"),
        KUBECONFIG.replace(
            "current-context: \"stage-eu-1\"",
            "current-context: prod-eu-1",
        ),
    )
    .unwrap();
    assert_eq!(d.machine(&cwd).kube_context.as_deref(), Some("prod-eu-1"));
    // a broken cache file is ignored
    std::fs::write(t.0.join("cache/env.json"), "{not json").unwrap();
    assert_eq!(d.machine(&cwd).kube_context.as_deref(), Some("prod-eu-1"));
}

/// Done-when of E4-03: < 5 ms from the cache.
#[test]
fn cached_detection_is_fast() {
    let (t, d) = setup("speed");
    let cwd = t.0.join("repo/sub/dir");
    d.machine(&cwd);
    let n = 200;
    let start = Instant::now();
    for _ in 0..n {
        d.machine(&cwd);
    }
    let per = start.elapsed() / n;
    assert!(per.as_micros() < 5000, "{per:?} per cached detection");
    eprintln!("cached detection: {per:?}");
}
