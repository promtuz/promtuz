//! A whole Promtuz network on loopback: a resolver, relays and headless devices, each its own
//! process running the real binaries.

use std::fs;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::ChildStdin;
use std::process::Command;
use std::process::Stdio;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use serde_json::Value;
use serde_json::json;

/// `target/debug`, which holds the test binary somewhere under `deps/` or, since cargo 1.98, `build/`.
fn bin_dir() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe");
    let inside = exe.ancestors().find(|p| p.ends_with("deps") || p.ends_with("build"));
    inside.and_then(Path::parent).expect("target dir").to_path_buf()
}

fn bin(name: &str) -> PathBuf {
    bin_dir().join(name)
}

/// The servers are other packages, so cargo doesn't build them for this crate's tests.
fn build_servers() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        // Same profile as this test run, so the binaries land next to it.
        let release = bin_dir().ends_with("release");
        for args in [
            &["build", "-p", "relay", "-p", "resolver", "-p", "gateway"][..],
            &["build", "-p", "common", "--bin", "certgen", "--all-features"][..],
        ] {
            let ok = Command::new(&cargo)
                .args(args)
                .args(release.then_some("--release"))
                .status()
                .expect("run cargo")
                .success();
            assert!(ok, "cargo {args:?} failed");
        }
    });
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn spawn_logged(
    program: &Path, args: &[&str], dir: &Path, log: &Path, env: &[(&str, &Path)],
) -> Result<Child> {
    let out = fs::File::create(log)?;
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(dir).stdout(out.try_clone()?).stderr(out).stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.spawn().with_context(|| format!("spawn {}", program.display()))
}

/// Polls `check` until it returns `Some`, or fails after `within`.
pub fn eventually<T>(
    within: Duration, what: &str, mut check: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    let start = Instant::now();
    let mut last = None;
    loop {
        match check() {
            Ok(Some(v)) => return Ok(v),
            Ok(None) => {},
            Err(e) => last = Some(e),
        }
        if start.elapsed() > within {
            bail!("timed out after {within:?} waiting for {what}; last error: {last:?}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn wait_for_log(log: &Path, needle: &str, within: Duration) -> Result<()> {
    eventually(within, needle, || {
        Ok(fs::read_to_string(log).unwrap_or_default().contains(needle).then_some(()))
    })
    .with_context(|| format!("see {}", log.display()))
}

pub struct Network {
    dir: tempfile::TempDir,
    root_ca: PathBuf,
    seeds: String,
    servers: Vec<Child>,
    next_dev: usize,
    store_port: u16,
    resolver: (String, u16),
    /// Each relay's identity key.
    pub relays: Vec<[u8; 32]>,
}

impl Network {
    /// One resolver and one relay.
    pub fn start() -> Result<Self> {
        Self::start_with(1)
    }

    /// One resolver and `relays` relays.
    pub fn start_with(relays: usize) -> Result<Self> {
        build_servers();
        let dir = tempfile::Builder::new().prefix("pz-net-").tempdir()?;
        let ca = dir.path().join("ca");
        fs::create_dir_all(&ca)?;
        let certgen = |args: &[&str]| -> Result<()> {
            let ok = Command::new(bin("certgen"))
                .args(args)
                .current_dir(&ca)
                .stdout(Stdio::null())
                .status()?
                .success();
            if !ok {
                bail!("certgen {args:?} failed");
            }
            Ok(())
        };
        certgen(&["init"])?;
        certgen(&["gen", "resolver"])?;
        certgen(&["gen", "gateway", "--cap", "push-gateway", "--cap", "sticker-store"])?;
        for i in 0..relays {
            certgen(&["gen", &format!("relay-{i}"), "--cap", "relay"])?;
        }
        let root_ca = ca.join("RootCA.pem");
        let out = ca.join("out");

        use ed25519_dalek::pkcs8::DecodePrivateKey;
        let resolver_key = ed25519_dalek::SigningKey::from_pkcs8_pem(&fs::read_to_string(
            out.join("resolver.key"),
        )?)
        .map_err(|e| anyhow!("resolver key: {e}"))?;
        let resolver_hex = hex::encode(resolver_key.verifying_key().to_bytes());
        let resolver_port = free_port();
        let seeds = format!("{resolver_hex}::127.0.0.1:{resolver_port}");

        // Owned before the first spawn, so a failed start still kills what it began.
        // The store is plain HTTP, so its port must be free over TCP.
        let store_port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let mut net = Self {
            dir, root_ca, seeds, servers: Vec::new(), next_dev: 0, store_port, relays: Vec::new(),
            resolver: (resolver_hex.clone(), resolver_port),
        };
        let (dir, root_ca) = (net.dir.path().to_path_buf(), net.root_ca.clone());
        let rdir = dir.join("resolver");
        fs::create_dir_all(&rdir)?;
        fs::write(
            rdir.join("config.toml"),
            format!(
                "[network]\naddress = \"127.0.0.1:{resolver_port}\"\ncert_path = {:?}\nkey_path = {:?}\nroot_ca_path = {:?}\n\
                 [[store]]\nid = 1\nbase_url = \"http://127.0.0.1:{store_port}\"\n",
                out.join("resolver.crt"),
                out.join("resolver.key"),
                root_ca
            ),
        )?;
        let rlog = rdir.join("log.txt");
        net.servers.push(spawn_logged(
            &bin("resolver"),
            &["--config", "config.toml"],
            &rdir,
            &rlog,
            &[],
        )?);

        for i in 0..relays {
            let key = ed25519_dalek::SigningKey::from_pkcs8_pem(&fs::read_to_string(out.join(format!("relay-{i}.key")))?)
                .map_err(|e| anyhow!("relay key: {e}"))?;
            net.relays.push(key.verifying_key().to_bytes());
        }
        let mut logs = Vec::new();
        for i in 0..relays {
            let relay_dir = dir.join(format!("relay-{i}"));
            fs::create_dir_all(&relay_dir)?;
            fs::write(
                relay_dir.join("config.toml"),
                format!(
                    "control_socket = {:?}\n[network]\naddress = \"127.0.0.1:{}\"\ncert_path = {:?}\nkey_path = {:?}\nroot_ca_path = {:?}\ntcp_fallback = true\n\
                     [assist]\ntcp_enabled = true\n[log]\nlevel = \"info\"\ndht = true\n[[resolver.seed]]\nkey = \"{resolver_hex}\"\naddr = \"127.0.0.1:{resolver_port}\"\n\
                     [dht]\nenabled = true\nallow_local_peer_addrs = true\n",
                    relay_dir.join("control.sock"),
                    free_port(),
                    out.join(format!("relay-{i}.crt")),
                    out.join(format!("relay-{i}.key")),
                    root_ca
                ),
            )?;
            let relay_log = relay_dir.join("log.txt");
            net.servers.push(spawn_logged(&bin("relay"), &["--config", "config.toml"], &relay_dir, &relay_log, &[])?);
            logs.push(relay_log);
        }
        for log in &logs {
            wait_for_log(log, "registered with resolver", Duration::from_secs(20))?;
        }
        // Each relay's walk adds it to every earlier one, so once all have walked, all know all.
        if relays > 1 {
            for log in &logs {
                wait_for_log(log, "DHT bootstrap: complete", Duration::from_secs(30))?;
            }
        }
        Ok(net)
    }

    /// Adds the sticker store: a gateway writing to a directory, served over HTTP as the bucket.
    pub fn with_store(mut self) -> Result<Self> {
        let dir = self.dir.path().join("gateway");
        let bucket = dir.join("bucket");
        fs::create_dir_all(&bucket)?;
        let out = self.dir.path().join("ca").join("out");
        let (key, port) = self.resolver.clone();
        fs::write(
            dir.join("config.toml"),
            format!(
                "[network]\naddress = \"127.0.0.1:{}\"\ncert_path = {:?}\nkey_path = {:?}\nroot_ca_path = {:?}\n\
                 [log]\nlevel = \"info\"\n[[resolver.seed]]\nkey = \"{key}\"\naddr = \"127.0.0.1:{port}\"\n\
                 [push]\ndb = {:?}\n[store]\nid = 1\ndb = {:?}\nbackend = \"fs\"\ndir = {:?}\n",
                free_port(),
                out.join("gateway.crt"),
                out.join("gateway.key"),
                self.root_ca,
                dir.join("push.db"),
                dir.join("stickers.db"),
                bucket,
            ),
        )?;
        let log = dir.join("log.txt");
        self.servers.push(spawn_logged(&bin("gateway"), &["--config", "config.toml"], &dir, &log, &[])?);
        let http_log = dir.join("http.txt");
        let port = self.store_port.to_string();
        let args = ["-u", "-m", "http.server", port.as_str(), "--bind", "127.0.0.1", "--directory", bucket.to_str().unwrap_or_default()];
        self.servers.push(spawn_logged(Path::new("python3"), &args, &dir, &http_log, &[])?);
        wait_for_log(&log, "registered with resolver", Duration::from_secs(20))?;
        wait_for_log(&http_log, "Serving HTTP", Duration::from_secs(20))?;
        Ok(self)
    }

    /// Runs a scenario; a failure panics while the network is still up, so its logs are kept.
    pub fn run(mut self, scenario: impl FnOnce(&mut Self) -> Result<()>) {
        if let Err(e) = scenario(&mut self) {
            panic!("{e:#}");
        }
    }

    pub fn root_ca_path(&self) -> &Path {
        &self.root_ca
    }

    pub fn seeds(&self) -> &str {
        &self.seeds
    }

    /// A fresh device process with its own data dir, connected to this network.
    pub fn device(&mut self, label: &str) -> Result<Device> {
        let dir = self.dir.path().join(format!("device-{}-{label}", self.next_dev));
        self.next_dev += 1;
        fs::create_dir_all(&dir)?;
        Device::spawn(label, dir, self.root_ca.clone(), self.seeds.clone())
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        for s in &mut self.servers {
            let _ = s.kill();
            let _ = s.wait();
        }
        // A failed test leaves its logs behind.
        if std::thread::panicking() || std::env::var_os("PZ_KEEP").is_some() {
            let kept = std::mem::replace(&mut self.dir, tempfile::tempdir().unwrap()).keep();
            eprintln!("network logs kept in {}", kept.display());
        }
    }
}

/// One reply per command; a core that stops answering fails the test instead of hanging it.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Device {
    pub label: String,
    pub dir: PathBuf,
    root_ca: PathBuf,
    seeds: String,
    child: Child,
    stdin: ChildStdin,
    replies: mpsc::Receiver<String>,
}

impl Device {
    fn spawn(label: &str, dir: PathBuf, root_ca: PathBuf, seeds: String) -> Result<Self> {
        let log = fs::OpenOptions::new().create(true).append(true).open(dir.join("log.txt"))?;
        let mut child = Command::new(bin("device"))
            .env("PROMTUZ_DATA_DIR", &dir)
            .env("PROMTUZ_ROOT_CA", &root_ca)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .context("spawn device")?;
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut device = Self { label: label.into(), dir, root_ca, seeds, child, stdin, replies };
        let seeds = device.seeds.clone();
        device.call(json!({ "cmd": "init", "seeds": seeds }))?;
        Ok(device)
    }

    pub fn call(&mut self, cmd: Value) -> Result<Value> {
        self.call_within(cmd, CALL_TIMEOUT)
    }

    fn call_within(&mut self, cmd: Value, within: Duration) -> Result<Value> {
        writeln!(self.stdin, "{cmd}")?;
        let line = self.replies.recv_timeout(within).map_err(|e| {
            anyhow!(
                "{}: no reply to {cmd} ({e}); see {}",
                self.label,
                self.dir.join("log.txt").display()
            )
        })?;
        let mut reply: Value = serde_json::from_str(&line)?;
        if let Some(err) = reply.get("err") {
            bail!("{}: {cmd} failed: {err}", self.label);
        }
        Ok(reply["ok"].take())
    }

    /// Frozen like a backgrounded phone: its sockets stay open but nothing answers.
    pub fn suspend(&mut self) -> Result<()> {
        self.signal("-STOP")
    }

    pub fn resume(&mut self) -> Result<()> {
        self.signal("-CONT")
    }

    fn signal(&mut self, sig: &str) -> Result<()> {
        let ok = Command::new("kill").arg(sig).arg(self.child.id().to_string()).status()?.success();
        if !ok {
            bail!("kill {sig} {} failed", self.label);
        }
        Ok(())
    }

    /// Killed, like an app the OS closed. `start` brings it back on the same data.
    pub fn stop(&mut self) -> Result<()> {
        let _ = self.resume();
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }

    pub fn start(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            self.stop()?;
        }
        let fresh =
            Self::spawn(&self.label, self.dir.clone(), self.root_ca.clone(), self.seeds.clone())?;
        // The old handle's Drop would report on and kill the new process.
        std::mem::forget(std::mem::replace(self, fresh));
        Ok(())
    }

    pub fn restart(&mut self) -> Result<()> {
        self.stop()?;
        self.start()
    }

    /// The direct chat with `peer`, if one exists; unlike `chat_with` it never makes one.
    pub fn find_chat(&mut self, peer: &str) -> Result<Option<String>> {
        let report = self.report()?;
        Ok(report["chats"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["peer"] == peer)
            .and_then(|c| c["id"].as_str().map(str::to_owned)))
    }

    /// A new account named `name`, connected and with its KeyPackage published.
    pub fn enroll(&mut self, name: &str) -> Result<()> {
        self.call(json!({ "cmd": "enroll", "name": name }))?;
        eventually(Duration::from_secs(30), "KeyPackage published", || {
            Ok(self.call(json!({ "cmd": "kp_ready" }))?.as_bool().unwrap_or(false).then_some(()))
        })
    }

    pub fn ipk(&mut self) -> Result<String> {
        self.call(json!({ "cmd": "me" }))?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("no identity"))
    }

    pub fn invite(&mut self) -> Result<String> {
        Ok(self.call(json!({ "cmd": "invite" }))?.as_str().unwrap_or_default().to_owned())
    }

    pub fn pair(&mut self, invite: &str) -> Result<()> {
        self.call(json!({ "cmd": "pair", "invite": invite })).map(drop)
    }

    pub fn chat_with(&mut self, peer: &str) -> Result<String> {
        Ok(self
            .call(json!({ "cmd": "conversation_with", "peer": peer }))?
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    pub fn send(&mut self, conversation: &str, text: &str) -> Result<()> {
        self.call(json!({ "cmd": "send", "conversation": conversation, "text": text })).map(drop)
    }

    pub fn report(&mut self) -> Result<Value> {
        self.call(json!({ "cmd": "report" }))
    }

    /// Links this fresh device to `main`'s account, as scanning its code and approving would.
    pub fn link_to(&mut self, main: &mut Device, name: &str) -> Result<()> {
        let code = self.call(json!({ "cmd": "link_offer", "name": name }))?;
        let seen = main.call(json!({ "cmd": "link_scan", "code": code }))?;
        ensure!(seen == name, "main saw {seen}, not {name}");
        main.call(json!({ "cmd": "link_decide", "approve": true }))?;
        eventually(Duration::from_secs(30), "the link granted", || {
            let state = self.call(json!({ "cmd": "link_state" }))?;
            let state = state.as_str().unwrap_or_default();
            ensure!(!state.starts_with("failed"), "linking {state}");
            Ok((state == "granted").then_some(()))
        })?;
        eventually(Duration::from_secs(30), "the linked device connected", || {
            Ok((self.call(json!({ "cmd": "connection" }))? == "Connected").then_some(()))
        })
    }

    pub fn devices(&mut self) -> Result<Vec<Value>> {
        Ok(self.call(json!({ "cmd": "own_devices" }))?.as_array().cloned().unwrap_or_default())
    }

    /// The MLS group a chat is bound to.
    pub fn group_of(&mut self, conversation: &str) -> Result<Option<String>> {
        let report = self.report()?;
        Ok(report["chats"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["id"] == conversation)
            .and_then(|c| c["group"].as_str().map(str::to_owned)))
    }

    /// Ordinary messages (not membership notes), oldest first.
    pub fn texts(&mut self, conversation: &str) -> Result<Vec<Value>> {
        let rows = self.call(json!({ "cmd": "messages", "conversation": conversation }))?;
        Ok(rows
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m["system"] == 0)
            .collect())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // Read by hand after a failure, next to the device's log. A frozen device doesn't answer.
        let _ = self.resume();
        if let Ok(report) = self.call_within(json!({ "cmd": "report" }), Duration::from_secs(5)) {
            let _ = fs::write(
                self.dir.join("report.json"),
                serde_json::to_string_pretty(&report).unwrap_or_default(),
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub const WAIT: Duration = Duration::from_secs(30);

pub fn statuses(device: &mut Device, chat: &str, texts: &[String]) -> Result<Vec<u64>> {
    let rows = device.texts(chat)?;
    Ok(texts
        .iter()
        .map(|t| {
            rows.iter()
                .find(|m| m["content"] == t.as_str())
                .and_then(|m| m["status"].as_u64())
                .unwrap_or(0)
        })
        .collect())
}

/// Each text appears exactly once among `device`'s incoming messages from `peer`.
/// `texts` in the order they were sent, which is the order they must show in.
pub fn arrive_once(device: &mut Device, peer: &str, texts: &[String]) -> Result<()> {
    let chat = eventually(WAIT, "a chat with the sender", || device.find_chat(peer))?;
    eventually(WAIT, "every message", || {
        let rows = device.texts(&chat)?;
        Ok(texts
            .iter()
            .all(|t| rows.iter().any(|m| m["content"] == t.as_str() && m["outgoing"] == false))
            .then_some(()))
    })?;
    let rows = device.texts(&chat)?;
    for t in texts {
        assert_eq!(
            rows.iter().filter(|m| m["content"] == t.as_str()).count(),
            1,
            "{t} not exactly once"
        );
    }
    let shown: Vec<&str> = rows
        .iter()
        .filter_map(|m| m["content"].as_str())
        .filter(|c| texts.iter().any(|t| t == c))
        .collect();
    assert_eq!(shown, texts, "shown out of send order");
    Ok(())
}
