//! Contract tests: each backend sends what its API expects and reads what it returns
//! (mock servers and fake CLIs; live runs are manual).

use super::*;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::sync::atomic::AtomicUsize;

fn schema() -> Value {
    json!({"type":"object","properties":{"n":{"type":"integer"},"why":{"type":["string","null"]}},
           "required":["n","why"],"additionalProperties":false})
}

/// One HTTP exchange: returns the base URL and a handle giving (request line + headers, body).
fn serve_once(
    status: u16,
    body: &'static str,
) -> (String, std::thread::JoinHandle<(String, String)>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut head = String::new();
        let mut len = 0;
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            if line.to_lowercase().starts_with("content-length:") {
                len = line[15..].trim().parse().unwrap();
            }
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let mut b = vec![0; len];
        r.read_exact(&mut b).unwrap();
        let mut w = s;
        write!(
            w,
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        (head.to_lowercase(), String::from_utf8(b).unwrap())
    });
    (url, h)
}

#[test]
fn schema_check() {
    assert!(check(&json!({"n":1,"why":null}), &schema()).is_empty());
    let p = check(&json!({"n":"1","extra":true}), &schema());
    assert_eq!(p.len(), 3, "{p:?}"); // missing why, n not integer, unknown extra
    assert!(check(&json!("x"), &json!({"enum":["a","b"]}))[0].contains("one of"));
    assert_eq!(
        parse_json_text("Вот:\n```json\n{\"n\": 2}\n```").unwrap(),
        json!({"n":2})
    );
}

#[test]
fn invalid_answer_is_asked_again() {
    let calls = AtomicUsize::new(0);
    let m = Mock(|r: &Req| {
        let i = calls.fetch_add(1, Ordering::SeqCst);
        if i == 0 {
            Ok(json!({"n":"seven"}))
        } else {
            assert!(r.prompt.contains("не прошёл проверку схемы"));
            Ok(json!({"n":7,"why":null}))
        }
    });
    let meter = Meter::default();
    let v = complete(&m, &Req::new("s", "p", schema()), &meter).unwrap();
    assert_eq!(v["n"], 7);
    assert_eq!(meter.retries.load(Ordering::SeqCst), 1);
}

#[test]
fn anthropic_contract() {
    let (url, h) = serve_once(
        200,
        r#"{"content":[{"type":"text","text":"{\"n\":7,\"why\":\"ok\"}"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":3}}"#,
    );
    let b = Anthropic {
        base: url,
        key: Some("k-test".into()),
        token: None,
        model: "claude-opus-5-5".into(),
        timeout: Duration::from_secs(5),
    };
    let r = b.call(&Req::new("sys", "prompt", schema())).unwrap();
    assert_eq!(r.value["n"], 7);
    assert_eq!(
        r.usage,
        Usage {
            input: 15,
            output: 3
        }
    );
    let (head, body) = h.join().unwrap();
    assert!(head.starts_with("post /v1/messages "));
    assert!(head.contains("x-api-key: k-test") && head.contains("anthropic-version: 2026-10-21"));
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["output_config"]["format"]["type"], "json_schema");
    assert_eq!(body["system"], "sys");
    assert_eq!(body["model"], "claude-opus-5-5");
}

#[test]
fn bad_key_is_fatal_and_not_retried() {
    let (url, h) = serve_once(401, r#"{"error":{"type":"authentication_error"}}"#);
    let b = Anthropic {
        base: url,
        key: Some("bad".into()),
        token: None,
        model: "m".into(),
        timeout: Duration::from_secs(5),
    };
    let meter = Meter::default();
    let e = complete(&b, &Req::new("s", "p", schema()), &meter).unwrap_err();
    assert!(e.downcast_ref::<Fatal>().is_some(), "{e:#}");
    assert_eq!(meter.calls.load(Ordering::SeqCst), 1);
    h.join().unwrap();
}

#[test]
fn openai_contract() {
    let (url, h) = serve_once(
        200,
        r#"{"choices":[{"message":{"content":"{\"n\":1,\"why\":null}"}}],"usage":{"prompt_tokens":4,"completion_tokens":2}}"#,
    );
    let b = OpenAi {
        base: format!("{url}/v1"),
        key: Some("sk".into()),
        model: "local".into(),
        timeout: Duration::from_secs(5),
    };
    let r = b.call(&Req::new("s", "p", schema())).unwrap();
    assert_eq!(r.value["n"], 1);
    let (head, body) = h.join().unwrap();
    assert!(
        head.starts_with("post /v1/chat/completions ") && head.contains("authorization: bearer sk")
    );
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["response_format"]["json_schema"]["strict"], true);
    assert_eq!(body["messages"][0]["role"], "system");
}

#[test]
fn ollama_contract() {
    let (url, h) = serve_once(
        200,
        r#"{"message":{"content":"{\"n\":3,\"why\":null}"},"prompt_eval_count":9,"eval_count":4}"#,
    );
    let b = Ollama {
        base: url,
        model: "qwen3:14b".into(),
        timeout: Duration::from_secs(5),
    };
    let r = b.call(&Req::new("s", "p", schema())).unwrap();
    assert_eq!((r.value["n"].as_i64(), r.usage.input), (Some(3), 9));
    let (head, body) = h.join().unwrap();
    assert!(head.starts_with("post /api/chat "));
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["format"]["type"], "object");
    assert_eq!(body["stream"], false);
}

#[cfg(unix)]
fn fake_bin(name: &str, script: &str) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let d = std::env::temp_dir().join(format!(
        "aipk-fake-{name}-{}-{}",
        std::process::id(),
        ulid::Ulid::new()
    ));
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(name);
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    (p, d)
}

#[cfg(unix)]
#[test]
fn claude_cli_contract() {
    let log = std::env::temp_dir().join(format!("aipk-claude-args-{}", ulid::Ulid::new()));
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > {log}\ncat > {log}.stdin\necho '{{\"type\":\"result\",\"is_error\":false,\"result\":\"x\",\"structured_output\":{{\"n\":5,\"why\":null}},\"usage\":{{\"input_tokens\":2,\"cache_read_input_tokens\":8,\"output_tokens\":1}}}}'\n",
        log = log.display()
    );
    let (bin, dir) = fake_bin("claude", &script);
    let b = ClaudeCli {
        bin,
        model: Some("haiku".into()),
        timeout: Duration::from_secs(10),
    };
    let r = b.call(&Req::new("системный", "вопрос", schema())).unwrap();
    assert_eq!(r.value["n"], 5);
    assert_eq!(
        r.usage,
        Usage {
            input: 10,
            output: 1
        }
    );
    let args = std::fs::read_to_string(&log).unwrap();
    for a in [
        "-p",
        "--output-format",
        "--json-schema",
        "--no-session-persistence",
        "--setting-sources",
        "--system-prompt",
        "системный",
        "haiku",
    ] {
        assert!(args.lines().any(|l| l == a), "{a} missing in {args}");
    }
    assert_eq!(
        std::fs::read_to_string(format!("{}.stdin", log.display())).unwrap(),
        "вопрос"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[cfg(unix)]
#[test]
fn codex_cli_contract() {
    // writes the answer to the file after -o, like codex exec does
    let script = "#!/bin/sh\nout=''\nprev=''\nfor a in \"$@\"; do [ \"$prev\" = '-o' ] && out=$a; prev=$a; done\ncat > /dev/null\n[ -f schema.json ] || exit 3\necho '{\"n\":4,\"why\":\"c\"}' > \"$out\"\necho '{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":20,\"output_tokens\":2}}'\n";
    let (bin, dir) = fake_bin("codex", script);
    let b = CodexCli {
        bin,
        model: None,
        timeout: Duration::from_secs(10),
    };
    let r = b.call(&Req::new("s", "p", schema())).unwrap();
    assert_eq!(r.value["n"], 4);
    assert_eq!(
        r.usage,
        Usage {
            input: 20,
            output: 2
        }
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn record_then_replay() {
    let dir = std::env::temp_dir().join(format!("aipk-replay-{}", ulid::Ulid::new()));
    let rec = Record {
        inner: Box::new(Mock(|_: &Req| Ok(json!({"n":9,"why":null})))),
        dir: dir.clone(),
    };
    let req = Req::new("s", "p", schema());
    rec.call(&req).unwrap();
    let rp = select(Some(&format!("replay:{}", dir.display())), None).unwrap();
    assert_eq!(rp.call(&req).unwrap().value["n"], 9);
    assert!(rp
        .call(&Req::new("s", "other", schema()))
        .unwrap_err()
        .downcast_ref::<Fatal>()
        .is_some());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn par_map_keeps_order() {
    let v = par_map((0..50).collect(), 8, |i: i32| i * 2);
    assert_eq!(v, (0..50).map(|i| i * 2).collect::<Vec<_>>());
}
