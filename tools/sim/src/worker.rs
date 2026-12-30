use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::ChildStdin;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;

use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use serde_json::Value;
use serde_json::json;

use pz::api;
use pz::events::connection::ConnectionState;
use pz::platform::CallEvent;
use pz::platform::CoreError;
use pz::platform::CoreEvents;
use pz::platform::MediaAlert;
use pz::platform::MessageEvent;
use pz::platform::Presence;
use pz::platform::SecureStore;

// ponytail: plain secure store for synthetic headless accounts; use a real sealed store once devices hold real keys.
struct Plain;

impl SecureStore for Plain {
    fn seal(&self, plaintext: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        Ok(plaintext)
    }
    fn open(&self, ciphertext: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        Ok(ciphertext)
    }
}

#[derive(Default)]
struct Events {
    connection: Mutex<Option<String>>,
    link: Mutex<String>,
    link_continue: AtomicBool,
    link_cancel: AtomicBool,
    link_gen: AtomicU64,
}

impl CoreEvents for Events {
    fn on_connection(&self, state: ConnectionState) {
        let new = format!("{state:?}");
        let mut guard = self.connection.lock().unwrap();
        if guard.as_deref() != Some(new.as_str()) {
            eprintln!("connection: {new}");
            *guard = Some(new);
        }
    }
    fn on_message(&self, _: MessageEvent) {}
    fn on_activity(&self, _: Vec<u8>, _: Vec<u8>, _: u16) {}
    fn on_presence(&self, _: Vec<u8>, _: Presence) {}
    fn on_reaction(&self, _: Vec<u8>, _: Vec<u8>, _: Vec<u8>, _: String, _: bool) {}
    fn on_db_changed(&self, _: Vec<String>) {}
    fn on_call(&self, _: CallEvent) {}
    fn on_call_video(&self, _: Vec<u8>, _: bool) {}
    fn on_call_video_keyframe(&self) {}
    fn on_call_video_bitrate(&self, _: u32) {}
    fn on_media_alert(&self, _: MediaAlert) {}
}

pub struct Process {
    label: String,
    log: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    next_id: u64,
    abort: Arc<AtomicBool>,
    watch_stop: bool,
    stopped: bool,
}

impl Process {
    pub fn spawn(label: &str, dir: &Path, log: &Path, seeds: &str) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        if let Some(parent) = log.parent() {
            std::fs::create_dir_all(parent)?;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
        let err = OpenOptions::new().create(true).append(true).mode(0o600).open(log)?;
        std::fs::set_permissions(log, std::fs::Permissions::from_mode(0o600))?;
        let exe = std::env::current_exe()?;
        let mut child = Command::new(exe)
            .arg("__worker")
            .env("PROMTUZ_DATA_DIR", dir)
            .env("PROMTUZ_SIM_SEEDS", seeds)
            .env("PROMTUZ_SIM_PARENT_PID", std::process::id().to_string())
            .env_remove("PROMTUZ_SIM_LLM_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(err)
            .spawn()
            .with_context(|| format!("spawn worker {label}"))?;
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            label: label.to_owned(),
            log: log.to_path_buf(),
            child,
            stdin: Some(stdin),
            lines,
            next_id: 0,
            abort: Arc::new(AtomicBool::new(false)),
            watch_stop: false,
            stopped: false,
        })
    }

    pub fn set_abort(&mut self, abort: Arc<AtomicBool>) {
        self.abort = abort;
        self.watch_stop = true;
    }

    pub fn set_watch_stop(&mut self) {
        self.watch_stop = true;
    }

    pub fn is_alive(&self) -> bool {
        !self.stopped
    }

    fn abort_requested(&self) -> bool {
        self.abort.load(Ordering::SeqCst) || (self.watch_stop && crate::stop_requested())
    }

    pub fn call(&mut self, cmd: Value) -> Result<Value> {
        let timeout = match cmd["cmd"].as_str() {
            Some("link_scan" | "link_decide" | "link_offer") => Duration::from_secs(300),
            Some(
                "snapshot" | "messages" | "me" | "kp_ready" | "connection" | "link_state" | "ping"
                | "own_devices" | "profile_name" | "read" | "pin" | "mute" | "leave_account",
            ) => Duration::from_secs(10),
            _ => Duration::from_secs(60),
        };
        self.call_with_timeout(cmd, timeout)
    }

    pub fn call_with_timeout(&mut self, cmd: Value, timeout: Duration) -> Result<Value> {
        let link_decide = cmd["cmd"].as_str() == Some("link_decide");
        // let an in-flight approval finish so the device list and grant stay consistent
        if self.abort_requested() && !link_decide {
            bail!("{}: shutting down", self.label);
        }
        self.next_id += 1;
        let id = self.next_id;
        let stdin = self.stdin.as_mut().ok_or_else(|| anyhow!("{}: worker stopped", self.label))?;
        if let Err(e) =
            writeln!(stdin, "{}", json!({ "id": id, "cmd": cmd })).and_then(|_| stdin.flush())
        {
            self.stop();
            bail!("{}: could not send {cmd}: {e}", self.label);
        }
        let deadline = Instant::now() + timeout;
        loop {
            if self.abort_requested() && !link_decide {
                self.stop();
                bail!("{}: shutting down", self.label);
            }
            if Instant::now() >= deadline {
                self.stop();
                bail!("{}: timed out waiting for {cmd}; see {}", self.label, self.log.display());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok(line) => line,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(e) => {
                    self.stop();
                    bail!("{}: no reply to {cmd} ({e}); see {}", self.label, self.log.display());
                },
            };
            let mut reply: Value = match serde_json::from_str(&line) {
                Ok(reply) => reply,
                Err(e) => {
                    self.stop();
                    bail!("{}: bad reply to {cmd}: {e}", self.label);
                },
            };
            if reply.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = reply.get("err") {
                bail!("{}: {cmd} failed: {err}", self.label);
            }
            return Ok(reply["ok"].take());
        }
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    pub fn snapshot(&mut self) -> Result<Value> {
        self.call(json!({ "cmd": "snapshot" }))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.stopped {
            return;
        }
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn serve_worker(seeds: String) -> Result<()> {
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            libc::signal(sig, libc::SIG_IGN);
        }
    }
    let data_dir = std::env::var("PROMTUZ_DATA_DIR")?;
    std::fs::create_dir_all(&data_dir)?;
    std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700))?;
    let lock_path = Path::new(&data_dir).join(".lock");
    let lock =
        OpenOptions::new().create(true).read(true).write(true).mode(0o600).open(&lock_path)?;
    std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))?;
    let lock_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            break;
        }
        if Instant::now() >= lock_deadline {
            bail!("account directory is already in use: {data_dir}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _lock = lock;
    let parent = std::env::var("PROMTUZ_SIM_PARENT_PID")
        .ok()
        .and_then(|s| s.parse::<libc::pid_t>().ok())
        .unwrap_or_else(|| unsafe { libc::getppid() });
    let busy_link = Arc::new(AtomicBool::new(false));
    let watchdog_busy = busy_link.clone();
    std::thread::spawn(move || {
        loop {
            if unsafe { libc::getppid() } != parent {
                while watchdog_busy.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(250));
                }
                unsafe { libc::_exit(0) };
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    let events = Arc::new(Events::default());
    let runtime = tokio::runtime::Runtime::new()?;
    api::init::init(Arc::new(Plain), events.clone(), seeds)?;
    api::link::set_app_info("Promtuz Sim".into(), "Headless".into());
    if api::profile::profile_identity().len() == 32 {
        api::init::on_foreground();
        api::messaging::set_presence(false);
    }
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let (id, cmd) = match serde_json::from_str::<Value>(&line) {
            Ok(req) => {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let cmd = req.get("cmd").cloned().unwrap_or_else(|| req.clone());
                (id, Ok(cmd))
            },
            Err(e) => (Value::Null, Err(anyhow!("bad command: {e}"))),
        };
        let link_decide = cmd.as_ref().is_ok_and(|c| c["cmd"].as_str() == Some("link_decide"));
        if link_decide {
            busy_link.store(true, Ordering::SeqCst);
        }
        let reply = match cmd {
            Ok(cmd) => match runtime.block_on(run_cmd(&events, &cmd)) {
                Ok(v) => json!({ "id": id, "ok": v }),
                Err(e) => json!({ "id": id, "err": format!("{e:#}") }),
            },
            Err(e) => json!({ "id": id, "err": format!("{e:#}") }),
        };
        if link_decide {
            busy_link.store(false, Ordering::SeqCst);
        }
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    }
    Ok(())
}

fn arg<'a>(cmd: &'a Value, key: &str) -> Result<&'a str> {
    cmd[key].as_str().ok_or_else(|| anyhow!("missing {key}"))
}

fn bytes(cmd: &Value, key: &str) -> Result<Vec<u8>> {
    hex::decode(arg(cmd, key)?).with_context(|| format!("{key} is not hex"))
}

fn hex_list(cmd: &Value, key: &str) -> Result<Vec<Vec<u8>>> {
    cmd[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| -> Result<Vec<u8>> {
            let s = v.as_str().ok_or_else(|| anyhow!("{key} entry is not a string"))?;
            Ok(hex::decode(s)?)
        })
        .collect::<Result<Vec<_>>>()
        .with_context(|| format!("{key} is not a hex list"))
}

async fn run_cmd(events: &Arc<Events>, cmd: &Value) -> Result<Value> {
    Ok(match arg(cmd, "cmd")? {
        "ping" => Value::Null,
        "enroll" => {
            api::identity::enroll(arg(cmd, "name")?.to_owned())?;
            api::init::on_foreground();
            api::messaging::set_presence(false);
            Value::Null
        },
        "me" => {
            let ipk = api::profile::profile_identity();
            if ipk.len() != 32 {
                bail!("no identity");
            }
            json!(hex::encode(ipk))
        },
        "profile_name" => json!(api::profile::profile_name()),
        "kp_ready" => json!(api::identity::kp_publish_ready()),
        "connection" => json!(*events.connection.lock().unwrap()),
        "invite" => json!(hex::encode(api::identity::make_invite_qr()?)),
        "pair" => {
            api::identity::pair_from_qr(bytes(cmd, "invite")?)?;
            Value::Null
        },
        "snapshot" => {
            let ipk = api::profile::profile_identity();
            if ipk.len() != 32 {
                bail!("no identity");
            }
            let unread: HashMap<Vec<u8>, u32> = api::messaging::unread_counts()
                .into_iter()
                .map(|u| (u.conversation_id, u.count))
                .collect();
            let chats: Vec<Value> = api::messaging::list_conversations()
                .into_iter()
                .map(|c| {
                    let group = <[u8; 16]>::try_from(c.id.as_slice())
                        .ok()
                        .and_then(|id| pz::chats::conversation::Conversation::group_of(&id))
                        .map(hex::encode);
                    json!({
                        "id": hex::encode(&c.id),
                        "group": group,
                        "kind": c.kind,
                        "name": c.display_name,
                        "title": c.title,
                        "peer": c.peer.as_ref().map(hex::encode),
                        "members": c.members.iter().map(hex::encode).collect::<Vec<_>>(),
                        "others": c.others.iter().map(hex::encode).collect::<Vec<_>>(),
                        "request": c.request,
                        "unread": unread.get(&c.id).copied().unwrap_or(0),
                        "pinned": c.pinned,
                        "muted": c.muted,
                        "locked": c.locked,
                        "hidden": c.hidden,
                        "am_member": c.am_member,
                        "can_send": c.can_send,
                        "can_manage": c.can_manage,
                        "can_add": c.can_add,
                        "can_edit": c.can_edit,
                        "can_leave": c.can_leave,
                        "owner_is_stuck": c.owner_is_stuck,
                        "role": c.role,
                        "has_group": c.has_group,
                        "created_at": c.created_at,
                    })
                })
                .collect();
            let contacts: Vec<Value> = api::messaging::get_contacts()
                .into_iter()
                .map(|c| {
                    json!({
                        "ipk": hex::encode(&c.ipk),
                        "name": c.name,
                        "status": c.status,
                        "reject_reason": c.reject_reason,
                    })
                })
                .collect();
            let blocked: Vec<String> =
                pz::people::requests::blocked_people().into_iter().map(|p| hex::encode(p.ipk)).collect();
            json!({
                "ipk": hex::encode(ipk),
                "name": api::profile::profile_name(),
                "bio": api::profile::profile_bio(),
                "connection": *events.connection.lock().unwrap(),
                "chats": chats,
                "contacts": contacts,
                "blocked": blocked,
            })
        },
        "messages" => {
            let conv = bytes(cmd, "conversation")?;
            let limit = cmd["limit"].as_u64().unwrap_or(20).clamp(1, 100) as u32;
            let me = pz::account::identity::Identity::local_ipk().map(hex::encode).unwrap_or_default();
            let messages: Vec<Value> = api::messaging::get_messages(
                conv.clone(),
                limit,
                String::new(),
            )?
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "dispatch": hex::encode(&m.dispatch_id),
                    "from": m.sender_ipk.as_deref().map(hex::encode).unwrap_or_else(|| me.clone()),
                    "outgoing": m.outgoing,
                    "content": m.content,
                    "status": m.status,
                    "system": m.system,
                    "edited": m.edited,
                    "deleted": m.deleted,
                    "timestamp": m.timestamp,
                    "reply_to": m.reply_to.as_ref().map(hex::encode),
                })
            })
            .collect();
            let reactions: Vec<Value> = api::messaging::reactions_for(conv)?
                .into_iter()
                .map(|r| {
                    json!({
                        "dispatch": hex::encode(&r.dispatch_id),
                        "reactor": hex::encode(&r.reactor),
                        "emoji": r.emoji,
                        "mine": r.mine,
                    })
                })
                .collect();
            json!({ "messages": messages, "reactions": reactions })
        },
        "send" => {
            let conv = if let Some(c) = cmd.get("conversation").and_then(Value::as_str) {
                hex::decode(c).context("conversation is not hex")?
            } else {
                api::messaging::conversation_with(bytes(cmd, "peer")?)?
            };
            let reply = match cmd.get("reply") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(hex::decode(s).context("reply is not hex")?),
                Some(_) => bail!("reply is not a string"),
            };
            api::messaging::send_message(conv.clone(), arg(cmd, "text")?.to_owned(), reply)?;
            json!(hex::encode(conv))
        },
        "read" => {
            api::messaging::mark_conversation_read(bytes(cmd, "conversation")?)?;
            Value::Null
        },
        "react" => {
            let add = cmd["add"].as_bool().unwrap_or(true);
            api::messaging::react_message(
                bytes(cmd, "conversation")?,
                bytes(cmd, "dispatch")?,
                arg(cmd, "emoji")?.to_owned(),
                add,
            )?;
            Value::Null
        },
        "edit" => {
            api::messaging::edit_message(
                bytes(cmd, "conversation")?,
                bytes(cmd, "dispatch")?,
                arg(cmd, "text")?.to_owned(),
            )?;
            Value::Null
        },
        "delete" => {
            let everyone = cmd["everyone"].as_bool().unwrap_or(false);
            api::messaging::delete_message(
                bytes(cmd, "conversation")?,
                bytes(cmd, "dispatch")?,
                everyone,
            )?;
            Value::Null
        },
        "profile" => {
            let name = match cmd.get("name") {
                None | Some(Value::Null) => api::profile::profile_name(),
                Some(Value::String(n)) => n.to_owned(),
                Some(_) => bail!("name is not a string"),
            };
            let bio = match cmd.get("bio") {
                None | Some(Value::Null) => api::profile::profile_bio(),
                Some(Value::String(b)) => b.to_owned(),
                Some(_) => bail!("bio is not a string"),
            };
            api::profile::set_profile_details(name, bio)?;
            json!({
                "name": api::profile::profile_name(),
                "bio": api::profile::profile_bio(),
            })
        },
        "pin" => {
            api::messaging::set_conversation_pinned(
                bytes(cmd, "conversation")?,
                cmd["on"].as_bool().unwrap_or(true),
            )?;
            Value::Null
        },
        "mute" => {
            api::messaging::set_conversation_muted(
                bytes(cmd, "conversation")?,
                cmd["on"].as_bool().unwrap_or(true),
            )?;
            Value::Null
        },
        "create_group" => {
            let id = api::messaging::create_group(
                arg(cmd, "title")?.to_owned(),
                hex_list(cmd, "members")?,
            )
            .await?;
            json!(hex::encode(id))
        },
        "add_members" => {
            json!(
                api::messaging::add_group_members(
                    bytes(cmd, "conversation")?,
                    hex_list(cmd, "members")?
                )
                .await?
            )
        },
        "remove_member" => {
            json!(
                api::messaging::remove_group_member(
                    bytes(cmd, "conversation")?,
                    bytes(cmd, "member")?
                )
                .await?
            )
        },
        "leave" => {
            api::messaging::leave_group(bytes(cmd, "conversation")?).await?;
            Value::Null
        },
        "rename" => {
            api::messaging::set_conversation_title(
                bytes(cmd, "conversation")?,
                arg(cmd, "title")?.to_owned(),
            )?;
            Value::Null
        },
        "accept_request" => {
            pz::people::requests::accept_message_request(bytes(cmd, "peer")?)?;
            Value::Null
        },
        "delete_request" => {
            pz::people::requests::delete_message_request(bytes(cmd, "peer")?).await?;
            Value::Null
        },
        "block_request" => {
            pz::people::requests::block_message_request(bytes(cmd, "peer")?).await?;
            Value::Null
        },
        "unblock" => {
            pz::people::requests::unblock(bytes(cmd, "peer")?)?;
            Value::Null
        },
        "forget" => {
            api::messaging::forget_contact(bytes(cmd, "peer")?).await?;
            Value::Null
        },
        "link_scan" => {
            let cand = api::link::link_scan(arg(cmd, "code")?.to_owned()).await?;
            json!({ "name": cand.name, "kind": cand.kind })
        },
        "link_decide" => {
            api::link::link_decide(cmd["approve"].as_bool().unwrap_or(false)).await?;
            Value::Null
        },
        "link_offer" => {
            let auto = cmd.get("auto_continue").and_then(Value::as_bool).unwrap_or(true);
            events.link_continue.store(false, Ordering::SeqCst);
            events.link_cancel.store(false, Ordering::SeqCst);
            let generation = events.link_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let code = api::link::link_offer(
                cmd.get("name").and_then(Value::as_str).unwrap_or("Headless").to_owned(),
                cmd["kind"].as_u64().unwrap_or(2) as u8,
            )
            .await?;
            *events.link.lock().unwrap() = "offered".into();
            let events = events.clone();
            tokio::spawn(async move {
                let current =
                    |events: &Events| events.link_gen.load(Ordering::SeqCst) == generation;
                let main = match api::link::link_await_main().await {
                    Ok(main) => main,
                    Err(e) => {
                        if current(&events) {
                            *events.link.lock().unwrap() =
                                if events.link_cancel.load(Ordering::SeqCst) {
                                    "cancelled".into()
                                } else {
                                    format!("failed {e:?}")
                                };
                        }
                        return;
                    },
                };
                if !current(&events) {
                    return;
                }
                let ipk = hex::encode(&main.ipk);
                *events.link.lock().unwrap() = format!("waiting {} {ipk}", main.name);
                if !auto {
                    loop {
                        if !current(&events) || events.link_cancel.load(Ordering::SeqCst) {
                            if current(&events) {
                                *events.link.lock().unwrap() = "cancelled".into();
                            }
                            return;
                        }
                        if events.link_continue.swap(false, Ordering::SeqCst) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
                let state = api::link::link_await_grant().await;
                if !current(&events) {
                    return;
                }
                if state.is_ok() {
                    api::init::on_foreground();
                    api::messaging::set_presence(false);
                }
                *events.link.lock().unwrap() = match state {
                    Ok(()) => "granted".into(),
                    Err(e) => {
                        if events.link_cancel.load(Ordering::SeqCst) {
                            "cancelled".into()
                        } else {
                            format!("failed {e:?}")
                        }
                    },
                };
            });
            json!(code)
        },
        "link_continue" => {
            events.link_continue.store(true, Ordering::SeqCst);
            Value::Null
        },
        "link_cancel" => {
            events.link_cancel.store(true, Ordering::SeqCst);
            api::link::link_cancel();
            Value::Null
        },
        "link_state" => json!(*events.link.lock().unwrap()),
        "leave_account" => {
            api::link::leave_account().await?;
            Value::Null
        },
        "remove_device" => {
            let id = cmd["id"].as_u64().context("id is missing")?;
            api::link::remove_device(id.try_into()?).await?;
            Value::Null
        },
        "own_devices" => json!(
            api::link::own_devices()
                .iter()
                .map(|d| json!({
                    "id": d.id,
                    "name": d.name,
                    "this": d.this,
                    "main": d.main,
                    "link": d.link,
                    "platform": d.platform,
                    "app": d.app,
                    "system": d.system,
                    "last_seen_ms": d.last_seen_ms,
                    "active": d.active,
                }))
                .collect::<Vec<_>>()
        ),
        other => bail!("unknown command {other}"),
    })
}
