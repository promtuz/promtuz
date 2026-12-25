use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::net::SocketAddr;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::process::ChildStdin;
use std::process::ChildStdout;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;
use serde_json::json;

static RUN_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    RUN_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

struct MockModel {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<Value>>>,
    responses: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockModel {
    fn push(&self, response: String) {
        self.responses.lock().unwrap().push(response);
    }

    fn start(responses: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responses = Arc::new(Mutex::new(responses));
        let stop = Arc::new(AtomicBool::new(false));
        let (reqs, resps, st) = (requests.clone(), responses.clone(), stop.clone());
        let handle = std::thread::spawn(move || {
            let mut next = 0usize;
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let mut header_end = None;
                        let mut content_len = 0usize;
                        loop {
                            let n = match stream.read(&mut tmp) {
                                Ok(0) => break,
                                Ok(n) => n,
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => break,
                            };
                            buf.extend_from_slice(&tmp[..n]);
                            if header_end.is_none() {
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    header_end = Some(pos + 4);
                                    let headers = String::from_utf8_lossy(&buf[..pos]);
                                    for line in headers.lines() {
                                        if let Some((k, v)) = line.split_once(':')
                                            && k.eq_ignore_ascii_case("content-length")
                                        {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                            if let Some(h) = header_end
                                && buf.len() >= h + content_len
                            {
                                break;
                            }
                        }
                        let Some(h) = header_end else { continue };
                        let body = &buf[h..buf.len().min(h + content_len)];
                        let Ok(req) = serde_json::from_slice::<Value>(body) else {
                            let _ = stream.write_all(
                                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
                            );
                            continue;
                        };
                        reqs.lock().unwrap().push(req);
                        let content = resps
                            .lock()
                            .unwrap()
                            .get(next)
                            .cloned()
                            .unwrap_or_else(|| "{\"actions\":[]}".into());
                        next += 1;
                        let body = json!({
                            "choices": [{ "message": { "content": content } }],
                            "usage": { "prompt_tokens": 100, "completion_tokens": 20 }
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    },
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Self { addr, requests, responses, stop, handle: Some(handle) }
    }
}

impl Drop for MockModel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct ChildGuard(Option<std::process::Child>);

impl ChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self(Some(child))
    }
    fn child(&mut self) -> &mut std::process::Child {
        self.0.as_mut().expect("child")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn sim_base(net: &tests::Network, dir: &std::path::Path, llm: SocketAddr) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sim"));
    command
        .env("PROMTUZ_SIM_DIR", dir)
        .env("PROMTUZ_ROOT_CA", net.root_ca_path())
        .env("PROMTUZ_SIM_SEEDS", net.seeds())
        .env("PROMTUZ_SIM_LLM_URL", format!("http://{llm}/v1"))
        .env("PROMTUZ_SIM_LLM_MODEL", "mock")
        .env("PROMTUZ_SIM_LLM_KEY", "test");
    command
}

fn sim_cmd(net: &tests::Network, dir: &std::path::Path, llm: SocketAddr, args: &[&str]) -> Output {
    sim_base(net, dir, llm).args(args).output().unwrap()
}

fn must(out: Output, what: &str) -> Value {
    assert!(
        out.status.success(),
        "{what} failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

fn mint(
    net: &tests::Network, dir: &std::path::Path, llm: SocketAddr, name: &str, id: &str,
    persona: &str,
) -> String {
    let mut out = sim_cmd(net, dir, llm, &["mint", name, "--id", id, "--persona", persona]);
    if !out.status.success()
        && String::from_utf8_lossy(&out.stderr).contains("timed out waiting for KeyPackage")
    {
        out = sim_cmd(net, dir, llm, &["mint", name, "--id", id, "--persona", persona]);
    }
    if !out.status.success() {
        let logs = std::fs::read_dir(dir.join("logs"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.path(), std::fs::read_to_string(e.path()).ok()?)))
            .map(|(p, s)| format!("=== {}\n{}", p.display(), s))
            .collect::<Vec<_>>()
            .join("\n");
        panic!(
            "mint {id} failed\nstdout: {}\nstderr: {}\n{logs}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let fields: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(fields[0], id);
    assert_eq!(fields[1].len(), 64);
    fields[1].to_owned()
}

#[test]
fn real_accounts_pair_and_run_a_model_driven_tick_cycle() {
    let _serial = serial();
    let net = tests::Network::start().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = MockModel::start(vec![
        json!({
            "actions": [{ "who": "mira", "do": "say", "to": "ben", "text": "hey ben, still on for tonight?" }],
            "remember": [{ "who": "mira", "text": "Ben owes me a coffee", "importance": 4 }],
            "summary": "Mira texted Ben."
        })
        .to_string(),
        json!({
            "actions": [
                { "who": "mira", "do": "create_group", "title": "tonight", "members": ["ben"], "why": "plan with Ben" }
            ],
            "summary": "Mira made a group."
        })
        .to_string(),
        json!({
            "actions": [
                { "who": "ben", "do": "say", "to": "mira", "text": "yes, 8pm" }
            ],
            "summary": "Ben agreed."
        })
        .to_string(),
        json!({ "actions": [], "summary": "Quiet." }).to_string(),
    ]);

    let mira_ipk = mint(
        &net,
        dir.path(),
        model.addr,
        "Mira",
        "mira",
        "Mira, 27, blunt but warm. Close with Ben.",
    );
    let ben_ipk = mint(&net, dir.path(), model.addr, "Ben", "ben", "Ben, 28, quiet, dry humor.");
    let out = sim_cmd(
        &net,
        dir.path(),
        model.addr,
        &["profile", "mira", "--bio", "  Film photos and slow Sundays.  "],
    );
    must(out, "profile");

    let out = sim_cmd(&net, dir.path(), model.addr, &["pair", "mira", "ben"]);
    must(out, "pair");

    let out = sim_cmd(
        &net,
        dir.path(),
        model.addr,
        &["run", "--accounts", "mira,ben", "--cast", "2", "--tick", "1.0", "--ticks", "4"],
    );
    assert!(
        out.status.success(),
        "run failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    {
        let reqs = model.requests.lock().unwrap();
        assert_eq!(
            reqs.len(),
            4,
            "exactly one model call per tick; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let prompt =
            |i: usize| reqs[i]["messages"][1]["content"].as_str().unwrap_or_default().to_owned();
        let p1 = prompt(0);
        assert!(p1.contains("mira") && p1.contains("ben"), "{p1}");
        assert!(p1.contains("blunt but warm"), "{p1}");
        assert!(p1.contains("bio: Film photos and slow Sundays."), "{p1}");
        let p2 = prompt(1);
        assert!(p2.contains("hey ben, still on for tonight?"), "{p2}");
        assert!(p2.contains("unread=1"), "{p2}");
        assert!(p2.contains("t1: quiet"), "{p2}");
        assert!(!p2.contains("Mira texted Ben."), "{p2}");
        let p3 = prompt(2);
        assert!(p3.contains("mira:create_group"), "{p3}");
        let p4 = prompt(3);
        assert!(p4.contains("yes, 8pm"), "{p4}");
        assert!(p4.contains("Ben owes me a coffee"), "{p4}");
        assert!(p4.contains("t3: quiet"), "{p4}");
    }

    let snap = must(sim_cmd(&net, dir.path(), model.addr, &["snapshot", "mira"]), "snapshot mira");
    let chats = snap["chats"].as_array().unwrap();
    let direct_id = chats
        .iter()
        .find(|c| c["kind"] == 0 && c["peer"] == mira_ipk.as_str())
        .or_else(|| chats.iter().find(|c| c["kind"] == 0 && c["peer"] == ben_ipk.as_str()))
        .and_then(|c| c["id"].as_str())
        .expect("direct chat")
        .to_owned();
    let group = chats
        .iter()
        .find(|c| c["kind"] == 1 && (c["title"] == "tonight" || c["name"] == "tonight"))
        .expect("group chat");
    let group_members = group["members"].as_array().unwrap();
    assert!(group_members.iter().any(|m| m == mira_ipk.as_str()));
    assert!(group_members.iter().any(|m| m == ben_ipk.as_str()));

    let page: Value = must(
        sim_cmd(&net, dir.path(), model.addr, &["messages", "mira", &direct_id]),
        "messages mira",
    );
    let msgs = page["messages"].as_array().unwrap();
    assert!(msgs.iter().any(|m| m["content"] == "yes, 8pm" && m["outgoing"] == false), "{page}");
    let out = sim_cmd(&net, dir.path(), model.addr, &["log", "--json"]);
    let logs = must(out, "log");
    let ticks = logs.as_array().unwrap();
    assert_eq!(ticks.len(), 4);
    assert_eq!(ticks.iter().map(|t| t["tick"].as_i64().unwrap()).collect::<Vec<_>>(), [4, 3, 2, 1]);
    assert!(ticks.iter().all(|t| t["error"].is_null()));
    for t in ticks {
        assert!(t["actions"].as_array().unwrap().iter().all(|a| a["ok"] == true), "{t}");
    }
    assert!(ticks[0]["actions"].as_array().unwrap().is_empty());
    assert_eq!(ticks[1]["actions"].as_array().unwrap().len(), 1);
    assert_eq!(ticks[2]["actions"].as_array().unwrap().len(), 1);
    assert_eq!(ticks[3]["actions"].as_array().unwrap().len(), 1);
    assert!(ticks[3]["actions"][0]["action"]["do"] == "say");
    assert!(ticks.iter().any(|t| t["raw"].as_str().unwrap_or("").contains("Mira made a group.")));

    let log_path = dir.path().join("actions.log");
    let log = std::fs::read_to_string(&log_path).unwrap();
    assert_eq!(log.lines().count(), 3, "{log}");
    assert!(log.lines().all(|l| l.contains("ok=true")), "{log}");
    assert!(log.contains("text=\"hey ben, still on for tonight?\""), "{log}");
    assert!(log.contains("title=\"tonight\""), "{log}");
    assert_eq!(std::fs::metadata(&log_path).unwrap().permissions().mode() & 0o777, 0o600);

    let accounts = must(sim_cmd(&net, dir.path(), model.addr, &["accounts", "--json"]), "accounts");
    let mira = accounts.as_array().unwrap().iter().find(|a| a["id"] == "mira").unwrap();
    assert_eq!(mira["bio"], "Film photos and slow Sundays.");

    let target = msgs
        .iter()
        .find(|m| m["content"] == "hey ben, still on for tonight?")
        .expect("sent message");
    let dispatch = target["dispatch"].as_str().unwrap().to_owned();
    let short = &dispatch[dispatch.len() - 8..];
    model.push(
        json!({
            "actions": [
                { "who": "mira", "do": "set_profile", "bio": "  Film photos and slow Sundays.  " },
                { "who": "mira", "do": "say", "to": "ben", "text": "Still on, see you at 8.", "reply": short }
            ],
            "summary": "Mira replied."
        })
        .to_string(),
    );
    let out = sim_cmd(
        &net,
        dir.path(),
        model.addr,
        &["run", "--accounts", "mira,ben", "--cast", "2", "--tick", "1.0", "--ticks", "2"],
    );
    assert!(
        out.status.success(),
        "reply run failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    {
        let reqs = model.requests.lock().unwrap();
        assert_eq!(reqs.len(), 6);
        let p6 = reqs[5]["messages"][1]["content"].as_str().unwrap_or_default();
        assert!(p6.contains("bio: Film photos and slow Sundays."), "{p6}");
        assert!(p6.contains("Still on, see you at 8."), "{p6}");
    }
    let page: Value = must(
        sim_cmd(&net, dir.path(), model.addr, &["messages", "mira", &direct_id]),
        "messages mira after reply",
    );
    let reply = page["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["content"] == "Still on, see you at 8.")
        .expect("reply message");
    assert_eq!(reply["reply_to"], dispatch.as_str(), "{page}");
    let accounts = must(sim_cmd(&net, dir.path(), model.addr, &["accounts", "--json"]), "accounts");
    let mira = accounts.as_array().unwrap().iter().find(|a| a["id"] == "mira").unwrap();
    assert_eq!(mira["bio"], "Film photos and slow Sundays.");
    let snap = must(sim_cmd(&net, dir.path(), model.addr, &["snapshot", "mira"]), "snapshot mira");
    assert_eq!(snap["bio"], "Film photos and slow Sundays.");
    let log = std::fs::read_to_string(&log_path).unwrap();
    assert_eq!(log.lines().count(), 5, "{log}");
    assert!(log.contains(&format!("reply=\"{short}\"")), "{log}");
}

fn spawn_raw_worker(
    net: &tests::Network, dir: &std::path::Path,
) -> (std::process::Child, ChildStdin, BufReader<ChildStdout>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sim"))
        .arg("__worker")
        .env("PROMTUZ_DATA_DIR", dir)
        .env("PROMTUZ_SIM_PARENT_PID", std::process::id().to_string())
        .env("PROMTUZ_ROOT_CA", net.root_ca_path())
        .env("PROMTUZ_SIM_SEEDS", net.seeds())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    (child, stdin, stdout)
}

fn wait_child(child: &mut std::process::Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) => {},
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {},
            Err(e) => panic!("try_wait: {e}"),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child timed out");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn rpc_try(
    stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>, id: &mut u64, cmd: Value,
) -> Value {
    *id += 1;
    writeln!(stdin, "{}", json!({ "id": *id, "cmd": cmd })).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(!line.trim().is_empty(), "worker closed before replying");
    serde_json::from_str(&line).unwrap()
}

fn rpc(
    stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>, id: &mut u64, cmd: Value,
) -> Value {
    let reply = rpc_try(stdin, stdout, id, cmd);
    assert!(reply.get("err").is_none(), "worker error: {reply}");
    reply["ok"].clone()
}

#[test]
fn a_bot_approves_a_new_device_and_links_it_via_link_scan() {
    let _serial = serial();
    let net = tests::Network::start().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = MockModel::start(vec![]);
    let _mira = mint(&net, dir.path(), model.addr, "Mira", "mira", "Mira, 27.");
    let _daemon = ChildGuard::new(
        sim_base(&net, dir.path(), model.addr)
            .args(["run", "--accounts", "mira", "--no-brain"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let out = sim_cmd(&net, dir.path(), model.addr, &["cmd", "mira", "ping"]);
        if out.status.success() {
            break;
        }
        if Instant::now() >= deadline {
            panic!("sim run never became ready: {}", String::from_utf8_lossy(&out.stderr));
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let mut worker = ChildGuard::new(
        Command::new(env!("CARGO_BIN_EXE_sim"))
            .arg("__worker")
            .env("PROMTUZ_DATA_DIR", dir.path().join("phone"))
            .env("PROMTUZ_SIM_PARENT_PID", std::process::id().to_string())
            .env("PROMTUZ_ROOT_CA", net.root_ca_path())
            .env("PROMTUZ_SIM_SEEDS", net.seeds())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut stdin = worker.child().stdin.take().unwrap();
    let mut stdout = BufReader::new(worker.child().stdout.take().unwrap());
    let mut id = 0;
    let mut attempts = 0;
    let code = loop {
        let reply = rpc_try(
            &mut stdin,
            &mut stdout,
            &mut id,
            json!({ "cmd": "link_offer", "name": "Phone", "kind": 0 }),
        );
        if let Some(err) = reply.get("err") {
            let text = err.as_str().unwrap_or("");
            if attempts < 3
                && (text.contains("timed out")
                    || text.contains("failed to connect")
                    || text.contains("dialer error"))
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            panic!("worker error: {reply}");
        }
        break reply["ok"].as_str().expect("link code").to_owned();
    };

    let out = sim_cmd(&net, dir.path(), model.addr, &["link-scan", "mira", &code]);
    assert!(
        out.status.success(),
        "link-scan failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("approved Phone"));

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = rpc(&mut stdin, &mut stdout, &mut id, json!({ "cmd": "link_state" }));
        if state == "granted" {
            break;
        }
        if Instant::now() >= deadline {
            panic!("new device did not finish linking: {state}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let out = sim_cmd(&net, dir.path(), model.addr, &["cmd", "mira", "own_devices"]);
        if out.status.success() {
            let listed: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
            if listed.as_array().is_some_and(|devices| {
                devices.len() >= 2 && devices.iter().any(|d| d["name"] == "Phone")
            }) {
                break;
            }
        }
        if Instant::now() >= deadline {
            panic!("main did not list the linked Phone");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let own = |args: &[&str]| must(sim_cmd(&net, dir.path(), model.addr, args), "own devices");
    let listed = own(&["cmd", "mira", "own_devices"]);
    let phone = listed.as_array().unwrap().iter().find(|d| d["name"] == "Phone").unwrap()["id"].clone();
    own(&["cmd", "mira", &json!({ "cmd": "remove_device", "id": phone }).to_string()]);
    assert_eq!(own(&["cmd", "mira", "own_devices"]).as_array().unwrap().len(), 1);
}

#[test]
fn link_offer_links_a_headless_device_to_a_main_device() {
    let _serial = serial();
    let net = tests::Network::start().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = MockModel::start(vec![]);
    let (main, mut main_in, mut main_out) = spawn_raw_worker(&net, &dir.path().join("raw-main"));
    let _main = ChildGuard::new(main);
    let mut mid = 0;
    rpc(&mut main_in, &mut main_out, &mut mid, json!({ "cmd": "enroll", "name": "Raw Main" }));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snap = rpc(&mut main_in, &mut main_out, &mut mid, json!({ "cmd": "snapshot" }));
        if snap["connection"] == "Connected" {
            break;
        }
        if Instant::now() >= deadline {
            panic!("raw main did not connect");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let main_ipk = rpc(&mut main_in, &mut main_out, &mut mid, json!({ "cmd": "me" }))
        .as_str()
        .expect("main ipk")
        .to_owned();

    let mut offer = ChildGuard::new(
        sim_base(&net, dir.path(), model.addr)
            .args(["link-offer", "--name", "Phone", "--kind", "0", "--id", "phone"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut offer_err = BufReader::new(offer.child().stderr.take().unwrap());
    let mut offer_out = offer.child().stdout.take().unwrap();
    let code = loop {
        let mut line = String::new();
        let n = offer_err.read_line(&mut line).unwrap();
        assert!(n > 0, "link-offer exited before printing its code");
        if let Some(code) = line.trim().strip_prefix("link code (QR content): ") {
            break code.to_owned();
        }
    };
    let found =
        rpc(&mut main_in, &mut main_out, &mut mid, json!({ "cmd": "link_scan", "code": code }));
    assert_eq!(found["name"], "Phone");
    rpc(&mut main_in, &mut main_out, &mut mid, json!({ "cmd": "link_decide", "approve": true }));
    let status = wait_child(offer.child(), Duration::from_secs(20));
    if !status.success() {
        let mut rest = String::new();
        let _ = offer_err.read_to_string(&mut rest);
        panic!("link-offer failed: {rest}");
    }
    let mut offered = String::new();
    offer_out.read_to_string(&mut offered).unwrap();
    let fields: Vec<&str> = offered.split_whitespace().collect();
    assert_eq!(fields.first().copied(), Some("phone"), "{offered}");
    assert_eq!(fields.get(1).copied(), Some(main_ipk.as_str()), "{offered}");

    let out = sim_cmd(&net, dir.path(), model.addr, &["accounts", "--json"]);
    let accounts = must(out, "accounts");
    let row = accounts
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "phone")
        .expect("linked account row");
    assert_eq!(row["name"], "Raw Main");
    assert_eq!(row["ipk"], main_ipk);
}

#[test]
fn link_offer_refuses_an_identity_already_in_the_store() {
    let _serial = serial();
    let net = tests::Network::start().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = MockModel::start(vec![]);
    let _mira = mint(&net, dir.path(), model.addr, "Mira", "mira", "Mira, 27.");
    let _daemon = ChildGuard::new(
        sim_base(&net, dir.path(), model.addr)
            .args(["run", "--accounts", "mira", "--no-brain"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let out = sim_cmd(&net, dir.path(), model.addr, &["cmd", "mira", "ping"]);
        if out.status.success() {
            break;
        }
        if Instant::now() >= deadline {
            panic!("sim run never became ready: {}", String::from_utf8_lossy(&out.stderr));
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let mut offer = ChildGuard::new(
        sim_base(&net, dir.path(), model.addr)
            .args(["link-offer", "--name", "Phone", "--kind", "0", "--id", "phone"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut offer_err = BufReader::new(offer.child().stderr.take().unwrap());
    let code = loop {
        let mut line = String::new();
        let n = offer_err.read_line(&mut line).unwrap();
        assert!(n > 0, "link-offer exited before printing its code");
        if let Some(code) = line.trim().strip_prefix("link code (QR content): ") {
            break code.to_owned();
        }
    };
    let scan = json!({ "cmd": "link_scan", "code": code }).to_string();
    let out = sim_cmd(&net, dir.path(), model.addr, &["cmd", "mira", &scan]);
    let found = must(out, "link_scan");
    assert_eq!(found["name"], "Phone");

    let status = wait_child(offer.child(), Duration::from_secs(20));
    let mut rest = String::new();
    let _ = offer_err.read_to_string(&mut rest);
    assert!(!status.success(), "duplicate link unexpectedly succeeded");
    assert!(rest.contains("already exists"), "{rest}");

    let accounts = must(sim_cmd(&net, dir.path(), model.addr, &["accounts", "--json"]), "accounts");
    assert_eq!(accounts.as_array().unwrap().len(), 1, "{accounts}");
    let devices =
        must(sim_cmd(&net, dir.path(), model.addr, &["cmd", "mira", "own_devices"]), "own_devices");
    assert_eq!(devices.as_array().unwrap().len(), 1, "{devices}");
}
