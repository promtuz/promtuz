mod brain;
mod store;
mod tick;
mod worker;

use std::collections::HashMap;
use std::fs;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use clap::Parser;
use clap::Subcommand;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;

use crate::brain::Llm;
use crate::store::Account;
use crate::store::Store;
use crate::store::now_secs;
use crate::worker::Process;

#[derive(Parser)]
#[command(name = "sim", about = "Headless Promtuz population runner")]
struct Cli {
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    Setup {
        #[arg(long)]
        seeds: Option<String>,
        #[arg(long)]
        llm_url: Option<String>,
        #[arg(long)]
        llm_model: Option<String>,
    },
    Mint {
        name: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        persona: Option<String>,
        #[arg(long)]
        bio: Option<String>,
    },
    Profile {
        account: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        bio: Option<String>,
    },
    Accounts {
        #[arg(long)]
        json: bool,
    },
    Pair {
        a: String,
        b: String,
    },
    Run {
        #[arg(long)]
        accounts: Option<String>,
        #[arg(long)]
        online: Option<usize>,
        #[arg(long, default_value_t = 3)]
        cast: usize,
        #[arg(long, default_value_t = 15.0)]
        tick: f64,
        #[arg(long)]
        ticks: Option<u64>,
        #[arg(long)]
        no_brain: bool,
    },
    Cmd {
        account: String,
        command: String,
    },
    Snapshot {
        account: String,
    },
    Messages {
        account: String,
        conversation: String,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Log {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    LinkScan {
        account: String,
        code: String,
        #[arg(long)]
        reject: bool,
    },
    LinkOffer {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        persona: Option<String>,
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(0..=2))]
        kind: u8,
    },
    #[command(name = "__worker", hide = true)]
    Worker {
        #[arg(long)]
        seeds: Option<String>,
    },
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct Config {
    #[serde(default)]
    seeds: String,
    #[serde(default)]
    llm_url: String,
    #[serde(default)]
    llm_model: String,
}

fn sim_dir(cli_dir: Option<PathBuf>) -> PathBuf {
    if let Some(d) = cli_dir {
        return d;
    }
    if let Ok(d) = std::env::var("PROMTUZ_SIM_DIR")
        && !d.trim().is_empty()
    {
        return PathBuf::from(d);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".promtuz-sim")
}

fn config_file(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

fn file_config(dir: &Path) -> Result<Config> {
    let path = config_file(dir);
    if !path.exists() {
        return Ok(Config::default());
    }
    Ok(serde_json::from_str(&fs::read_to_string(&path)?)
        .with_context(|| format!("read {}", path.display()))?)
}

fn runtime_config(dir: &Path) -> Result<Config> {
    let mut cfg = file_config(dir)?;
    for (key, field) in
        [("PROMTUZ_SIM_SEEDS", 0), ("PROMTUZ_SIM_LLM_URL", 1), ("PROMTUZ_SIM_LLM_MODEL", 2)]
    {
        if let Ok(v) = std::env::var(key)
            && !v.trim().is_empty()
        {
            match field {
                0 => cfg.seeds = v,
                1 => cfg.llm_url = v,
                _ => cfg.llm_model = v,
            }
        }
    }
    Ok(cfg)
}

fn require_seeds(cfg: &Config) -> Result<&str> {
    let seeds = cfg.seeds.trim();
    ensure!(
        !seeds.is_empty(),
        "resolver seeds not set; run `sim setup --seeds ...` or set PROMTUZ_SIM_SEEDS"
    );
    Ok(seeds)
}

fn sock_path(dir: &Path) -> PathBuf {
    dir.join("sim.sock")
}

type WorkerMap = HashMap<String, Arc<Mutex<Process>>>;
type SharedWorkers = Arc<RwLock<Option<Arc<WorkerMap>>>>;

fn spawn_worker(dir: &Path, account: &str, seeds: &str) -> Result<Process> {
    let store = Store::open(dir)?;
    Process::spawn(account, &store.account_dir(account), &store.log_path(account), seeds)
}

fn daemon_request(dir: &Path, req: &Value) -> Result<Option<Value>> {
    let path = sock_path(dir);
    if !path.exists() {
        return Ok(None);
    }
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        },
        Err(e) => return Err(e).with_context(|| format!("connect {}", path.display())),
    };
    stream.set_read_timeout(Some(Duration::from_secs(320)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    writeln!(stream, "{req}")?;
    stream.flush()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.trim().is_empty() {
        bail!("sim run closed the control connection");
    }
    let mut reply: Value = serde_json::from_str(&line)?;
    if let Some(err) = reply.get("err") {
        bail!("{err}");
    }
    Ok(Some(reply["ok"].take()))
}

fn daemon_cmd(dir: &Path, account: &str, cmd: Value) -> Result<Value> {
    daemon_request(dir, &json!({ "op": "cmd", "account": account, "cmd": cmd }))?
        .ok_or_else(|| anyhow!("sim run is not running in {}", dir.display()))
}

fn daemon_cmd_opt(dir: &Path, account: &str, cmd: Value) -> Result<Option<Value>> {
    daemon_request(dir, &json!({ "op": "cmd", "account": account, "cmd": cmd }))
}

fn handle_admin(
    mut stream: UnixStream, workers: SharedWorkers, stop: Arc<AtomicBool>,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut pending = Vec::new();
    let mut buf = [0u8; 4096];
    'conn: loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let n = match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            },
            Err(e) => return Err(e.into()),
        };
        pending.extend_from_slice(&buf[..n]);
        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw[..raw.len() - 1]).trim().to_owned();
            if line.is_empty() {
                continue;
            }
            let req: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(e) => {
                    writeln!(stream, "{}", json!({ "err": format!("bad request: {e}") }))?;
                    stream.flush()?;
                    continue;
                },
            };
            let reply = match req["op"].as_str().unwrap_or("") {
                "ping" => json!({ "ok": "pong" }),
                "cmd" => {
                    let account = req["account"].as_str().unwrap_or("");
                    let map = workers
                        .read()
                        .map_err(|_| anyhow!("workers lock poisoned"))?
                        .as_ref()
                        .cloned();
                    match map {
                        None => json!({ "err": "sim run is starting" }),
                        Some(map) => match map.get(account).cloned() {
                            None => json!({ "err": format!("{account} is not online") }),
                            Some(w) => {
                                let cmd = req["cmd"].clone();
                                let res = match w.lock() {
                                    Ok(mut p) => p.call(cmd),
                                    Err(_) => Err(anyhow!("worker lock poisoned")),
                                };
                                match res {
                                    Ok(v) => json!({ "ok": v }),
                                    Err(e) => json!({ "err": format!("{e:#}") }),
                                }
                            },
                        },
                    }
                },
                _ => json!({ "err": "unknown op" }),
            };
            writeln!(stream, "{reply}")?;
            stream.flush()?;
            if stop.load(Ordering::SeqCst) {
                break 'conn;
            }
        }
    }
    Ok(())
}

struct DaemonGuard {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    accept_stop: Arc<AtomicBool>,
    handles: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
    thread: Option<std::thread::JoinHandle<()>>,
    workers: SharedWorkers,
    _lock: fs::File,
}

impl DaemonGuard {
    fn quiet(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.shutdown.store(true, Ordering::SeqCst);
        let handles = match self.handles.lock() {
            Ok(mut h) => std::mem::take(&mut *h),
            Err(e) => std::mem::take(&mut *e.into_inner()),
        };
        for handle in handles {
            let _ = handle.join();
        }
        if let Ok(mut workers) = self.workers.write() {
            workers.take();
        }
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        self.quiet();
        self.accept_stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

fn start_daemon(
    dir: &Path, workers: SharedWorkers, shutdown: Arc<AtomicBool>,
) -> Result<DaemonGuard> {
    let lock_path = dir.join("sim.lock");
    let lock =
        fs::OpenOptions::new().create(true).read(true).write(true).mode(0o600).open(&lock_path)?;
    fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("another sim run is already using {}", dir.display());
    }
    let path = sock_path(dir);
    if path.exists() {
        match UnixStream::connect(&path) {
            Ok(_) => bail!("another sim run is already using {}", path.display()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                let _ = fs::remove_file(&path);
            },
            Err(e) => return Err(e).with_context(|| format!("connect {}", path.display())),
        }
    }
    let listener = UnixListener::bind(&path)?;
    if let Err(e) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&path);
        return Err(e.into());
    }
    if let Err(e) = listener.set_nonblocking(true) {
        let _ = fs::remove_file(&path);
        return Err(e.into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let accept_stop = Arc::new(AtomicBool::new(false));
    let handles: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
    let thread_stop = stop.clone();
    let thread_accept_stop = accept_stop.clone();
    let thread_handles = handles.clone();
    let thread_workers = workers.clone();
    let thread = std::thread::spawn(move || {
        while !thread_accept_stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut list = match thread_handles.lock() {
                        Ok(l) => l,
                        Err(e) => e.into_inner(),
                    };
                    list.retain(|h| !h.is_finished());
                    if thread_stop.load(Ordering::SeqCst) {
                        drop(stream);
                        continue;
                    }
                    let workers = thread_workers.clone();
                    let stop = thread_stop.clone();
                    list.push(std::thread::spawn(move || {
                        let _ = handle_admin(stream, workers, stop);
                    }));
                },
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                },
                Err(_) => break,
            }
        }
    });
    Ok(DaemonGuard {
        path,
        stop,
        shutdown,
        accept_stop,
        handles,
        thread: Some(thread),
        workers,
        _lock: lock,
    })
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_owned();
    let out = if out.is_empty() { "user".to_owned() } else { out };
    out.chars().take(32).collect()
}

fn clean_id(input: &str) -> Result<String> {
    let id = input.trim().to_ascii_lowercase();
    ensure!(
        !id.is_empty()
            && id.len() <= 32
            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "account id must be 1-32 lowercase letters, digits, '-' or '_'"
    );
    Ok(id)
}

fn choose_id(store: &Store, name: &str, id_arg: Option<String>) -> Result<String> {
    let existing = store.accounts()?;
    let taken = |id: &str| existing.iter().any(|a| a.id == id) || store.account_dir(id).exists();
    if let Some(id) = id_arg {
        let id = clean_id(&id)?;
        ensure!(!taken(&id), "account {id} already exists");
        return Ok(id);
    }
    let base = slugify(name);
    if !taken(&base) {
        return Ok(base);
    }
    let mut n = 2;
    loop {
        let suffix = format!("-{n}");
        let keep = 32 - suffix.len();
        let candidate = format!("{}{suffix}", &base[..base.len().min(keep)]);
        if !taken(&candidate) {
            return Ok(candidate);
        }
        n += 1;
    }
}

fn tmp_account_dir(store: &Store, id: &str) -> Result<PathBuf> {
    let root = store.tmp_dir();
    fs::create_dir_all(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    for _ in 0..20 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let path = root.join(format!("{id}-{}-{nanos}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                return Ok(path);
            },
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("could not create a temporary account directory")
}

fn spawn_tmp_worker(store: &Store, id: &str, seeds: &str) -> Result<(Process, PathBuf)> {
    let tmp = tmp_account_dir(store, id)?;
    let log = store.log_path(id);
    match Process::spawn(id, &tmp, &log, seeds) {
        Ok(proc) => Ok((proc, tmp)),
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp);
            Err(e)
        },
    }
}

fn mint(
    dir: &Path, cfg: &Config, name: &str, id_arg: Option<String>, persona: Option<String>,
    bio: Option<String>,
) -> Result<()> {
    let seeds = require_seeds(cfg)?;
    let store = Store::open(dir)?;
    let id = choose_id(&store, name, id_arg)?;
    install_signals();
    ensure!(!stop_requested(), "interrupted");
    let (mut proc, tmp_dir) =
        spawn_tmp_worker(&store, &id, seeds).with_context(|| format!("mint {id}"))?;
    proc.set_watch_stop();
    let outcome: Result<(String, String)> = (|| {
        ensure!(!stop_requested(), "interrupted");
        proc.call(json!({ "cmd": "ping" }))?;
        proc.call(json!({ "cmd": "enroll", "name": name }))?;
        let saved = match bio.as_deref().map(str::trim) {
            Some(bio) => proc.call(json!({ "cmd": "profile", "bio": bio }))?,
            None => proc.call(json!({ "cmd": "profile" }))?,
        };
        let stored_name = saved["name"].as_str().unwrap_or(name).to_owned();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            ensure!(!stop_requested(), "interrupted");
            if proc.call(json!({ "cmd": "kp_ready" }))?.as_bool() == Some(true) {
                break;
            }
            if Instant::now() >= deadline {
                let connection = proc.call(json!({ "cmd": "connection" })).unwrap_or(Value::Null);
                bail!(
                    "timed out waiting for KeyPackage publish (connection={connection}); see {}",
                    store.log_path(&id).display()
                );
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let ipk = proc.call(json!({ "cmd": "me" }))?.as_str().unwrap_or_default().to_owned();
        ensure!(ipk.len() == 64, "core returned a bad ipk");
        Ok((ipk, stored_name))
    })();
    drop(proc);
    match outcome {
        Ok((ipk, stored_name)) => {
            if stop_requested() {
                let _ = fs::remove_dir_all(&tmp_dir);
                bail!("mint {id}: interrupted");
            }
            let account_dir = store.account_dir(&id);
            if account_dir.exists() {
                let _ = fs::remove_dir_all(&tmp_dir);
                bail!("account directory already exists: {}", account_dir.display());
            }
            if let Err(e) = fs::rename(&tmp_dir, &account_dir) {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(e).with_context(|| format!("move minted account {id}"));
            }
            if let Err(e) = store.add_account(
                &id,
                &stored_name,
                &ipk,
                persona.as_deref().unwrap_or(""),
                bio.as_deref().map(str::trim).unwrap_or(""),
                now_secs(),
            ) {
                let _ = fs::remove_dir_all(&account_dir);
                return Err(e).with_context(|| format!("store minted account {id}"));
            }
            println!("{id} {ipk}");
            Ok(())
        },
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp_dir);
            Err(e).with_context(|| format!("mint {id}"))
        },
    }
}

fn wait_pair_contacts(
    ipk_a: &str, ipk_b: &str, mut snapshot_a: impl FnMut() -> Result<Value>,
    mut snapshot_b: impl FnMut() -> Result<Value>,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let sa = snapshot_a()?;
        let sb = snapshot_b()?;
        let has = |snap: &Value, ipk: &str| {
            snap["contacts"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|c| c["ipk"].as_str() == Some(ipk) && c["status"].as_u64() == Some(1))
        };
        if has(&sa, ipk_b) && has(&sb, ipk_a) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for pairing to settle; check connection and logs");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_connected_snap(mut snapshot: impl FnMut() -> Result<Value>, who: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snap = snapshot()?;
        if snap["connection"].as_str() == Some("Connected") {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("{who} did not connect; check resolver seeds and network");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn daemon_online(dir: &Path, account: &str) -> Result<bool> {
    match daemon_cmd_opt(dir, account, json!({ "cmd": "snapshot" })) {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Ok(false),
        Err(e) if e.to_string().contains("is not online") => Ok(false),
        Err(e) => Err(e),
    }
}

fn pair_cmd(dir: &Path, cfg: &Config, a: &str, b: &str) -> Result<()> {
    ensure!(a != b, "pair two different accounts");
    let store = Store::open(dir)?;
    let aa = store.account(a)?;
    let bb = store.account(b)?;
    if daemon_request(dir, &json!({ "op": "ping" }))?.is_some() {
        let a_on = daemon_online(dir, a)?;
        let b_on = daemon_online(dir, b)?;
        if a_on && b_on {
            wait_connected_snap(|| daemon_cmd(dir, a, json!({ "cmd": "snapshot" })), a)?;
            wait_connected_snap(|| daemon_cmd(dir, b, json!({ "cmd": "snapshot" })), b)?;
            let invite = daemon_cmd(dir, b, json!({ "cmd": "invite" }))?;
            daemon_cmd(dir, a, json!({ "cmd": "pair", "invite": invite }))?;
            wait_pair_contacts(
                &aa.ipk,
                &bb.ipk,
                || daemon_cmd(dir, a, json!({ "cmd": "snapshot" })),
                || daemon_cmd(dir, b, json!({ "cmd": "snapshot" })),
            )?;
            println!("paired {a} <-> {b}");
            return Ok(());
        }
        if a_on || b_on {
            let online = if a_on { a } else { b };
            let offline = if a_on { b } else { a };
            bail!(
                "{online} is online in sim run but {offline} is not; include both in --accounts or stop sim run"
            );
        }
    }
    let seeds = require_seeds(cfg)?;
    let mut wa = spawn_worker(dir, a, seeds)?;
    let mut wb = spawn_worker(dir, b, seeds)?;
    wa.call(json!({ "cmd": "ping" }))?;
    wb.call(json!({ "cmd": "ping" }))?;
    wait_connected_snap(|| wa.snapshot(), a)?;
    wait_connected_snap(|| wb.snapshot(), b)?;
    let invite = wb.call(json!({ "cmd": "invite" }))?;
    wa.call(json!({ "cmd": "pair", "invite": invite }))?;
    wait_pair_contacts(&aa.ipk, &bb.ipk, || wa.snapshot(), || wb.snapshot())?;
    println!("paired {a} <-> {b}");
    Ok(())
}

fn account_cmd_auto(dir: &Path, cfg: &Config, account: &str, cmd: Value) -> Result<Value> {
    let store = Store::open(dir)?;
    store.account(account)?;
    match daemon_cmd_opt(dir, account, cmd.clone()) {
        Ok(Some(v)) => return Ok(v),
        Ok(None) => {},
        Err(e) if e.to_string().contains("is not online") => {},
        Err(e) => return Err(e),
    }
    let seeds = require_seeds(cfg)?;
    let mut proc = spawn_worker(dir, account, seeds)?;
    proc.call(json!({ "cmd": "ping" }))?;
    proc.call(cmd)
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

pub(crate) fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

fn install_signals() {
    STOP.store(false, Ordering::SeqCst);
    let handler = stop_signal as *const () as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGHUP, handler);
    }
}

fn sleep_until(deadline: Instant) {
    while Instant::now() < deadline && !STOP.load(Ordering::SeqCst) {
        let left = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

fn wait_connected(
    workers: &HashMap<String, Arc<Mutex<Process>>>, ids: &[String], timeout: Duration,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        if STOP.load(Ordering::SeqCst) {
            bail!("interrupted");
        }
        let mut pending = Vec::new();
        for id in ids {
            let connected = workers
                .get(id)
                .and_then(|w| w.lock().ok())
                .and_then(|mut p| p.snapshot().ok())
                .and_then(|s| s["connection"].as_str().map(|c| c == "Connected"))
                .unwrap_or(false);
            if !connected {
                pending.push(id.clone());
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("not connected after {}s: {}", timeout.as_secs(), pending.join(", "));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct RunOpts {
    accounts: Option<String>,
    online: Option<usize>,
    cast: usize,
    tick: f64,
    ticks: Option<u64>,
    no_brain: bool,
}

fn run_cmd(dir: &Path, cfg: &Config, opts: RunOpts) -> Result<()> {
    ensure!(
        opts.tick > 0.0 && opts.tick.is_finite() && opts.tick <= 86_400.0,
        "tick must be a finite number of seconds between 0 and 86400"
    );
    ensure!(opts.cast >= 1 && opts.cast <= 16, "cast must be between 1 and 16");
    ensure!(!(opts.no_brain && opts.ticks.is_some()), "--ticks cannot be combined with --no-brain");
    ensure!(
        opts.accounts.is_none() || opts.online.is_none(),
        "--online cannot be combined with --accounts"
    );
    ensure!(opts.ticks != Some(0), "--ticks must be at least 1");
    let seeds = require_seeds(cfg)?;
    let store = Store::open(dir)?;
    let all = store.accounts()?;
    let online: Vec<String> = if let Some(list) = opts.accounts {
        let mut ids = Vec::new();
        for raw in list.split(',') {
            let id = raw.trim();
            if id.is_empty() {
                continue;
            }
            store.account(id)?;
            if !ids.iter().any(|x| x == id) {
                ids.push(id.to_owned());
            }
        }
        ids
    } else {
        let n = opts.online.unwrap_or(3);
        ensure!(n > 0, "--online must be at least 1");
        all.iter().take(n).map(|a| a.id.clone()).collect()
    };
    ensure!(!online.is_empty(), "no accounts selected; mint accounts first");
    let brain = if opts.no_brain {
        None
    } else {
        let key = std::env::var("PROMTUZ_SIM_LLM_KEY").unwrap_or_default();
        let max_tokens = std::env::var("PROMTUZ_SIM_LLM_MAX_TOKENS")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(32768);
        Some(Llm::new(&cfg.llm_url, &key, &cfg.llm_model, max_tokens)?)
    };
    STOP.store(false, Ordering::SeqCst);
    install_signals();
    let workers_slot: SharedWorkers = Arc::new(RwLock::new(None));
    let shutdown = Arc::new(AtomicBool::new(false));
    let mut daemon = start_daemon(dir, workers_slot.clone(), shutdown.clone())?;
    let mut map = HashMap::new();
    for id in &online {
        let mut proc = Process::spawn(id, &store.account_dir(id), &store.log_path(id), seeds)?;
        proc.set_abort(shutdown.clone());
        proc.call(json!({ "cmd": "ping" }))
            .with_context(|| format!("worker {id} failed to start"))?;
        map.insert(id.clone(), Arc::new(Mutex::new(proc)));
    }
    let workers = Arc::new(map);
    wait_connected(workers.as_ref(), &online, Duration::from_secs(20))?;
    *workers_slot.write().map_err(|_| anyhow!("workers lock poisoned"))? = Some(workers.clone());
    if let Some(brain) = brain {
        let mut done = 0u64;
        loop {
            if STOP.load(Ordering::SeqCst) || opts.ticks.is_some_and(|n| done >= n) {
                break;
            }
            let started = Instant::now();
            let tick_no = store.start_tick(now_secs())?;
            match tick::run_cycle(
                &store,
                workers.as_ref(),
                &online,
                opts.cast,
                tick_no,
                &brain,
                opts.tick,
            ) {
                Ok(summary) => println!("[tick {tick_no}] {summary}"),
                Err(e) => {
                    let msg = format!("{e:#}");
                    eprintln!("[tick {tick_no}] failed: {msg}");
                    let _ = store.finish_tick(tick_no, "", "", 0, 0, 0, Some(&msg));
                },
            }
            done += 1;
            if opts.ticks.is_some_and(|n| done >= n) || STOP.load(Ordering::SeqCst) {
                break;
            }
            sleep_until(started + Duration::from_secs_f64(opts.tick));
        }
    } else {
        while !STOP.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    daemon.quiet();
    drop(workers);
    drop(daemon);
    if STOP.load(Ordering::SeqCst) {
        bail!("interrupted");
    }
    Ok(())
}

fn leave_linked(
    store: &Store, id: &str, seeds: &str, data_dir: &Path, proc: &mut Process,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut last_err = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(last_err.unwrap_or_else(|| anyhow!("timed out removing the new device")));
        }
        match proc
            .call_with_timeout(json!({ "cmd": "leave_account" }), left.min(Duration::from_secs(10)))
        {
            Ok(_) => return Ok(()),
            Err(e) => last_err = Some(e),
        }
        if Instant::now() >= deadline {
            return Err(last_err.unwrap_or_else(|| anyhow!("timed out removing the new device")));
        }
        if !proc.is_alive() {
            *proc =
                Process::spawn(id, data_dir, &store.log_path(id), seeds).with_context(|| {
                    format!("reopen {} to remove the new device", data_dir.display())
                })?;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn rollback_new_device(store: &Store, id: &str, seeds: &str, data_dir: &Path) -> Result<()> {
    let mut proc = Process::spawn(id, data_dir, &store.log_path(id), seeds)
        .with_context(|| format!("reopen {} to check linking", data_dir.display()))?;
    let me = proc.call(json!({ "cmd": "me" }));
    let result = match me {
        Err(e) if format!("{e:#}").contains("no identity") => Ok(()),
        Err(e) => Err(e).context("check whether the new device was linked"),
        Ok(v) => match v.as_str() {
            Some(ipk) if ipk.len() == 64 => (|| {
                proc.call(json!({ "cmd": "ping" }))?;
                leave_linked(store, id, seeds, data_dir, &mut proc)
            })()
            .context("remove new device from main"),
            _ => Err(anyhow!("unexpected identity reply: {v}")),
        },
    };
    drop(proc);
    result
}

fn link_offer_cmd(
    dir: &Path, cfg: &Config, name: Option<String>, id_arg: Option<String>,
    persona: Option<String>, kind: u8,
) -> Result<()> {
    let seeds = require_seeds(cfg)?;
    let store = Store::open(dir)?;
    let name = name.unwrap_or_else(|| "Headless".into());
    let id = choose_id(&store, &name, id_arg)?;
    install_signals();
    ensure!(!stop_requested(), "interrupted");
    let (mut proc, tmp_dir) =
        spawn_tmp_worker(&store, &id, seeds).with_context(|| format!("link-offer {id}"))?;
    proc.set_watch_stop();
    let mut granted = false;
    let outcome: Result<(String, String, String)> = (|| {
        ensure!(!stop_requested(), "interrupted");
        proc.call(json!({ "cmd": "ping" }))?;
        let code = proc
            .call(json!({
                "cmd": "link_offer", "name": name, "kind": kind, "auto_continue": false
            }))?
            .as_str()
            .unwrap_or_default()
            .to_owned();
        ensure!(!code.is_empty(), "core returned an empty link code");
        eprintln!("link code (QR content): {code}");
        eprintln!("scan or show it as a QR on the main device; waiting for approval...");
        let deadline = Instant::now() + Duration::from_secs(600);
        let mut continued = false;
        loop {
            ensure!(!stop_requested(), "interrupted");
            let state =
                proc.call(json!({ "cmd": "link_state" }))?.as_str().unwrap_or_default().to_owned();
            if state == "granted" {
                granted = true;
                break;
            }
            if state == "cancelled" || state.starts_with("failed") {
                bail!("linking failed: {state}");
            }
            if state.starts_with("waiting ")
                && let Some((_, main_ipk)) = state.rsplit_once(' ')
                && let Some(existing) = store.accounts()?.into_iter().find(|a| a.ipk == main_ipk)
            {
                let _ = proc.call(json!({ "cmd": "link_cancel" }));
                bail!(
                    "account {} already exists with this identity; refusing to link a second bot to it",
                    existing.id
                );
            }
            if Instant::now() >= deadline {
                bail!("timed out waiting for the main device to approve the link");
            }
            if state.starts_with("waiting ") && !continued {
                proc.call(json!({ "cmd": "link_continue" }))?;
                continued = true;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let ipk = proc.call(json!({ "cmd": "me" }))?.as_str().unwrap_or_default().to_owned();
        ensure!(ipk.len() == 64, "core returned a bad ipk after linking");
        let snap = proc.call(json!({ "cmd": "snapshot" }))?;
        let profile = snap["name"].as_str().unwrap_or_default().trim();
        let display = if profile.is_empty() { name.clone() } else { profile.to_owned() };
        let bio = snap["bio"].as_str().unwrap_or_default().trim().to_owned();
        Ok((ipk, display, bio))
    })();
    let (ipk, display, bio) = match outcome {
        Ok(pair) => pair,
        Err(e) => {
            if !granted {
                let _ = proc.call(json!({ "cmd": "link_cancel" }));
            }
            drop(proc);
            return match rollback_new_device(&store, &id, seeds, &tmp_dir) {
                Ok(()) => {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    Err(e).with_context(|| format!("link-offer {id}"))
                },
                Err(rollback_err) => Err(anyhow!(
                    "{e:#}; {rollback_err:#}; kept credentials in {}",
                    tmp_dir.display()
                )),
            };
        },
    };
    drop(proc);
    let account_dir = store.account_dir(&id);
    let mut moved = false;
    let commit: Result<()> = (|| {
        ensure!(!stop_requested(), "interrupted");
        ensure!(
            !account_dir.exists(),
            "account directory already exists: {}",
            account_dir.display()
        );
        fs::rename(&tmp_dir, &account_dir).with_context(|| format!("move linked account {id}"))?;
        moved = true;
        if let Some(existing) = store.accounts()?.into_iter().find(|a| a.ipk == ipk) {
            bail!(
                "account {} already exists with this identity; not adding a second bot row",
                existing.id
            );
        }
        store.add_account(
            &id,
            &display,
            &ipk,
            persona.as_deref().unwrap_or(""),
            &bio,
            now_secs(),
        )?;
        Ok(())
    })();
    if let Err(e) = commit {
        let data_dir = if moved { &account_dir } else { &tmp_dir };
        return match rollback_new_device(&store, &id, seeds, data_dir) {
            Ok(()) => {
                let _ = fs::remove_dir_all(&tmp_dir);
                if moved {
                    let _ = fs::remove_dir_all(&account_dir);
                }
                Err(e).with_context(|| format!("link-offer {id}"))
            },
            Err(rollback_err) => {
                Err(anyhow!("{e:#}; {rollback_err:#}; kept credentials in {}", data_dir.display()))
            },
        };
    }
    println!("{id} {ipk}");
    Ok(())
}

fn print_link_result(name: &str, reject: bool) {
    if reject {
        println!("rejected {name}");
    } else {
        println!("approved {name}");
    }
}

fn link_scan_cmd(dir: &Path, account: &str, code: &str, reject: bool) -> Result<()> {
    Store::open(dir)?.account(account)?;
    ensure!(
        daemon_request(dir, &json!({ "op": "ping" }))?.is_some(),
        "sim run is not running; start `sim run --accounts {account} --no-brain` first so the main device can finish syncing after approval"
    );
    ensure!(daemon_online(dir, account)?, "{account} is not online in sim run");
    wait_connected_snap(|| daemon_cmd(dir, account, json!({ "cmd": "snapshot" })), account)?;
    let found = daemon_cmd(dir, account, json!({ "cmd": "link_scan", "code": code }))?;
    let name = found["name"].as_str().unwrap_or("device").to_owned();
    daemon_cmd(dir, account, json!({ "cmd": "link_decide", "approve": !reject }))?;
    print_link_result(&name, reject);
    Ok(())
}

fn log_cmd(dir: &Path, limit: usize, json_out: bool) -> Result<()> {
    let store = Store::open(dir)?;
    let lines = store.log_lines(limit)?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&lines)?);
        return Ok(());
    }
    for tick in lines.iter().rev() {
        println!(
            "tick {} ({} in / {} out / {} cached){}: {}",
            tick["tick"],
            tick["tokens_in"],
            tick["tokens_out"],
            tick["tokens_cached"],
            tick["error"]
                .as_str()
                .map(|e| format!("  ERROR: {}", crate::store::one_line(e)))
                .unwrap_or_default(),
            crate::store::one_line(tick["summary"].as_str().unwrap_or(""))
        );
        for a in tick["actions"].as_array().into_iter().flatten() {
            println!(
                "  {} {} {} -> {}",
                if a["ok"] == true { "ok" } else { "ERR" },
                crate::store::one_line(a["account"].as_str().unwrap_or("?")),
                crate::store::describe_action(&a["action"]),
                crate::store::one_line(a["result"].as_str().unwrap_or(""))
            );
        }
    }
    Ok(())
}

fn profile_cmd(
    dir: &Path, cfg: &Config, account: &str, name: Option<String>, bio: Option<String>,
) -> Result<()> {
    let name = name.as_deref().map(str::trim);
    let bio = bio.as_deref().map(str::trim);
    ensure!(name.is_some() || bio.is_some(), "profile needs --name or --bio");
    let store = Store::open(dir)?;
    store.account(account)?;
    let mut cmd = json!({ "cmd": "profile" });
    if let Some(name) = name {
        ensure!(!name.is_empty(), "empty profile name");
        cmd["name"] = json!(name);
    }
    if let Some(bio) = bio {
        cmd["bio"] = json!(bio);
    }
    let saved = account_cmd_auto(dir, cfg, account, cmd)?;
    let saved_name = saved["name"].as_str().map(str::to_owned).or_else(|| name.map(str::to_owned));
    let saved_bio = saved["bio"].as_str().map(str::to_owned).or_else(|| bio.map(str::to_owned));
    if let Some(name) = saved_name {
        store.set_account_name(account, &name)?;
    }
    if let Some(bio) = saved_bio {
        store.set_account_bio(account, &bio)?;
    }
    println!("profile updated {account}");
    Ok(())
}

fn print_accounts(accounts: &[Account], json_out: bool) -> Result<()> {
    if json_out {
        let rows: Vec<Value> = accounts
            .iter()
            .map(|a| json!({
                "id": a.id, "name": a.name, "ipk": a.ipk, "persona": a.persona, "bio": a.bio, "created_at": a.created_at
            }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        for a in accounts {
            println!("{:<12} {:<20} {}", a.id, a.name, a.ipk);
        }
    }
    Ok(())
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let dir = sim_dir(cli.dir);
    match cli.cmd {
        Cmd::Worker { seeds } => {
            let seeds = seeds
                .or_else(|| std::env::var("PROMTUZ_SIM_SEEDS").ok())
                .ok_or_else(|| anyhow!("missing --seeds or PROMTUZ_SIM_SEEDS"))?;
            return worker::serve_worker(seeds);
        },
        Cmd::Setup { seeds, llm_url, llm_model } => {
            fs::create_dir_all(&dir)?;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
            let mut cfg = file_config(&dir)?;
            if seeds.is_none() && llm_url.is_none() && llm_model.is_none() {
                println!("dir: {}", dir.display());
                println!("seeds: {}", if cfg.seeds.is_empty() { "(unset)" } else { &cfg.seeds });
                println!(
                    "llm_url: {}",
                    if cfg.llm_url.is_empty() { "(unset)" } else { &cfg.llm_url }
                );
                println!(
                    "llm_model: {}",
                    if cfg.llm_model.is_empty() { "(unset)" } else { &cfg.llm_model }
                );
                return Ok(());
            }
            if let Some(v) = seeds {
                cfg.seeds = v;
            }
            if let Some(v) = llm_url {
                cfg.llm_url = v;
            }
            if let Some(v) = llm_model {
                cfg.llm_model = v;
            }
            let path = config_file(&dir);
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            file.write_all(serde_json::to_string_pretty(&cfg)?.as_bytes())?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            println!("wrote {}", path.display());
        },
        Cmd::Mint { name, id, persona, bio } => {
            let cfg = runtime_config(&dir)?;
            mint(&dir, &cfg, &name, id, persona, bio)?;
        },
        Cmd::Profile { account, name, bio } => {
            let cfg = runtime_config(&dir)?;
            profile_cmd(&dir, &cfg, &account, name, bio)?;
        },
        Cmd::Accounts { json } => {
            let store = Store::open(&dir)?;
            print_accounts(&store.accounts()?, json)?;
        },
        Cmd::Pair { a, b } => {
            let cfg = runtime_config(&dir)?;
            pair_cmd(&dir, &cfg, &a, &b)?;
        },
        Cmd::Run { accounts, online, cast, tick, ticks, no_brain } => {
            let cfg = runtime_config(&dir)?;
            run_cmd(&dir, &cfg, RunOpts { accounts, online, cast, tick, ticks, no_brain })?;
        },
        Cmd::Cmd { account, command } => {
            let command = command.trim();
            let cmd: Value = if command.starts_with('{') {
                serde_json::from_str(command).context("command must be a JSON object")?
            } else {
                json!({ "cmd": command })
            };
            ensure!(cmd.is_object(), "command must be a JSON object");
            let response = daemon_cmd(&dir, &account, cmd)?;
            println!("{}", serde_json::to_string_pretty(&response)?);
        },
        Cmd::Snapshot { account } => {
            let cfg = runtime_config(&dir)?;
            let snap = account_cmd_auto(&dir, &cfg, &account, json!({ "cmd": "snapshot" }))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        },
        Cmd::Messages { account, conversation, limit } => {
            let cfg = runtime_config(&dir)?;
            let page = account_cmd_auto(
                &dir,
                &cfg,
                &account,
                json!({ "cmd": "messages", "conversation": conversation.trim(), "limit": limit }),
            )?;
            println!("{}", serde_json::to_string_pretty(&page)?);
        },
        Cmd::Log { limit, json } => log_cmd(&dir, limit, json)?,
        Cmd::LinkScan { account, code, reject } => {
            link_scan_cmd(&dir, &account, &code, reject)?;
        },
        Cmd::LinkOffer { name, id, persona, kind } => {
            let cfg = runtime_config(&dir)?;
            link_offer_cmd(&dir, &cfg, name, id, persona, kind)?;
        },
    }
    Ok(())
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("sim: {e:#}");
        std::process::exit(1);
    }
}
