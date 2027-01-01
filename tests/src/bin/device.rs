//! One headless device: the real core, driven by JSON commands on stdin, one reply per line on
//! stdout. Core's logs go to stderr.

use std::io::BufRead;
use std::io::Write;
use std::sync::Arc;
use std::sync::Mutex;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use pz::api;
use pz::events::connection::ConnectionState;
use call::CallEvent;
use pz::platform::CoreError;
use pz::platform::CoreEvents;
use media::MediaAlert;
use pz::platform::MessageEvent;
use pz::platform::Presence;
use pz::platform::SecureStore;
use serde_json::Value;
use serde_json::json;

// Keys stay in the device's temp dir, which is all a test device has.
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
    connection: Mutex<Option<ConnectionState>>,
    link:       Mutex<String>,
    request:    Mutex<Option<pz::devices::link::Pending>>,
}

impl CoreEvents for Events {
    fn on_connection(&self, state: ConnectionState) {
        *self.connection.lock().unwrap() = Some(state);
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

fn main() {
    if std::env::var_os("PROMTUZ_DATA_DIR").is_some_and(|d| std::path::Path::new(&d).join("ignore-removal").exists()) {
        // SAFETY: before any thread starts.
        unsafe { std::env::set_var("PROMTUZ_IGNORE_REMOVAL", "1") };
    }
    if let Some(dir) = std::env::var_os("PROMTUZ_DATA_DIR")
        && let Ok(pk) = std::fs::read_to_string(std::path::Path::new(&dir).join("relay"))
    {
        // SAFETY: before any thread starts.
        unsafe { std::env::set_var("PROMTUZ_RELAY_PUBKEY", pk.trim()) };
    }
    let events = Arc::new(Events::default());
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(cmd) => match runtime.block_on(run(&events, &cmd)) {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "err": format!("{e:#}") }),
            },
            Err(e) => json!({ "err": format!("bad command: {e}") }),
        };
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    }
}

/// A plain square PNG, served the way a platform picker would.
struct Square(Vec<u8>);
impl Square {
    fn new() -> Self {
        let img = image::RgbaImage::from_fn(256, 256, |x, y| image::Rgba([x as u8, y as u8, 200, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).expect("png");
        Self(png.into_inner())
    }
}
impl api::media::MediaSourceAdapter for Square {
    fn length(&self) -> Result<Option<u64>, CoreError> { Ok(Some(self.0.len() as u64)) }
    fn read(&self, offset: u64, max: u32) -> Result<Vec<u8>, CoreError> {
        let start = (offset as usize).min(self.0.len());
        Ok(self.0[start..(start + max as usize).min(self.0.len())].to_vec())
    }
    fn duplicate_fd(&self) -> Option<i32> { None }
    fn inspect_image(&self) -> Result<api::media::ImageProbeRecord, CoreError> { Err(CoreError::Refused { msg: "core decodes PNG".into() }) }
    fn decode_image(&self, _: api::media::ImageFrameRequestRecord) -> Result<api::media::DecodedImageFrameRecord, CoreError> {
        Err(CoreError::Refused { msg: "core decodes PNG".into() })
    }
    fn inspect_video(&self) -> Result<api::media::VideoProbeRecord, CoreError> { Err(CoreError::Refused { msg: "not a video".into() }) }
    fn open_video_frame(&self, _: api::media::VideoFrameRequestRecord) -> Result<api::media::DecodedImageFrameRecord, CoreError> {
        Err(CoreError::Refused { msg: "not a video".into() })
    }
    fn render_video(&self, _: api::media::VideoRenderRequestRecord) -> Result<api::media::VideoRenderReportRecord, CoreError> {
        Err(CoreError::Refused { msg: "not a video".into() })
    }
    fn cancel(&self) {}
    fn release(&self) {}
}

fn arg<'a>(cmd: &'a Value, key: &str) -> Result<&'a str> {
    cmd[key].as_str().ok_or_else(|| anyhow!("missing {key}"))
}

fn bytes(cmd: &Value, key: &str) -> Result<Vec<u8>> {
    hex::decode(arg(cmd, key)?).with_context(|| format!("{key} is not hex"))
}

async fn run(events: &Arc<Events>, cmd: &Value) -> Result<Value> {
    Ok(match arg(cmd, "cmd")? {
        "init" => {
            api::init::init(Arc::new(Plain), events.clone(), arg(cmd, "seeds")?.to_owned())?;
            api::link::set_app_info("Promtuz test".into(), "Linux test".into());
            Value::Null
        },
        "enroll" => {
            api::identity::enroll(arg(cmd, "name")?.to_owned())?;
            Value::Null
        },
        "phrase" => json!(api::recovery::export_recovery_phrase()?),
        "restore" => {
            api::recovery::restore_from_phrase(serde_json::from_value(cmd["words"].clone())?, arg(cmd, "name")?.to_owned())?;
            Value::Null
        },
        "me" => json!(pz::account::identity::Identity::local_ipk().map(hex::encode)),
        "connection" => json!(events.connection.lock().unwrap().as_ref().map(|s| format!("{s:?}"))),
        "kp_ready" => json!(api::identity::kp_publish_ready()),
        "invite" => json!(hex::encode(api::identity::make_invite_qr()?)),
        "pair" => {
            api::identity::pair_from_qr(bytes(cmd, "invite")?)?;
            Value::Null
        },
        "saved" => json!(api::messaging::saved_messages_id().map(hex::encode)),
        "conversation_with" => {
            json!(hex::encode(api::messaging::conversation_with(bytes(cmd, "peer")?)?))
        },
        "send" => {
            api::messaging::send_message(
                bytes(cmd, "conversation")?,
                arg(cmd, "text")?.to_owned(),
                None,
            )?;
            Value::Null
        },
        "messages" => {
            let rows =
                api::messaging::get_messages(bytes(cmd, "conversation")?, 500, String::new())?;
            json!(
                rows.iter()
                    .map(|m| json!({
                        "content": m.content,
                        "outgoing": m.outgoing,
                        "status": m.status,
                        "dispatch": hex::encode(&m.dispatch_id),
                        "system": m.system,
                        "edited": m.edited,
                        "deleted": m.deleted,
                        "sender": m.sender_ipk.as_ref().map(hex::encode),
                    }))
                    .collect::<Vec<_>>()
            )
        },
        // Everything a failed test needs to see about this device.
        "report" => {
            let chats = api::messaging::list_conversations()
                .into_iter()
                .map(|c| {
                    let rows = api::messaging::get_messages(c.id.clone(), 50, String::new()).unwrap_or_default();
                    let group = <[u8; 16]>::try_from(c.id.as_slice()).ok().and_then(|id| pz::chats::conversation::Conversation::group_of(&id));
                    json!({
                        "id": hex::encode(&c.id),
                        "kind": c.kind,
                        "name": c.display_name,
                        "peer": c.peer.as_ref().map(hex::encode),
                        "group": group.map(hex::encode),
                        "request": c.request,
                        "pinned": c.pinned,
                        "muted": c.muted,
                        "locked": c.locked,
                        "hidden": c.hidden,
                        "am_member": c.am_member,
                        "committer": <[u8; 16]>::try_from(c.id.as_slice()).ok().and_then(|id| pz::chats::conversation::Conversation::state(&id)).map(|s| hex::encode(s.committer)),
                        "members": c.members.iter().map(hex::encode).collect::<Vec<_>>(),
                        "leaves": group.and_then(|g| mls::MlsGroupHandle::load(&mls::PromtuzMlsProvider::shared(), &g).ok().flatten()).map(|g| g.members().count()),
                        "messages": rows.iter().map(|m| json!([m.outgoing, m.status, m.system, m.content])).collect::<Vec<_>>(),
                    })
                })
                .collect::<Vec<_>>();
            json!({
                "ipk": pz::account::identity::Identity::local_ipk().map(hex::encode),
                "connection": events.connection.lock().unwrap().as_ref().map(|s| format!("{s:?}")),
                "chats": chats,
            })
        },
        // The new device's side runs on its own, since it waits on main.
        "link_offer" => {
            let code = api::link::link_offer(arg(cmd, "name")?.to_owned(), 0).await?;
            *events.link.lock().unwrap() = "offered".into();
            let events = events.clone();
            tokio::spawn(async move {
                let state = async {
                    let main = api::link::link_await_main().await?;
                    *events.link.lock().unwrap() = format!("main {}", main.name);
                    api::link::link_await_grant().await
                }
                .await;
                *events.link.lock().unwrap() = match state {
                    Ok(()) => "granted".into(),
                    Err(e) => format!("failed {e:?}"),
                };
            });
            json!(code)
        },
        "link_state" => json!(*events.link.lock().unwrap()),
        "link_prepare" => {
            let (device, request) = pz::devices::link::prepare(arg(cmd, "code")?).await?;
            *events.request.lock().unwrap() = Some(request);
            json!(device.name)
        },
        "link_answer" => {
            let pending = events.request.lock().unwrap().take().context("no link request")?;
            pz::devices::link::decide_request(pending, cmd["approve"].as_bool().unwrap_or(false)).await?;
            Value::Null
        },
        "link_scan" => json!(api::link::link_scan(arg(cmd, "code")?.to_owned()).await?.name),
        "link_decide" => {
            api::link::link_decide(cmd["approve"].as_bool().unwrap_or(false)).await?;
            Value::Null
        },
        "own_devices" => json!(
            api::link::own_devices()
                .iter()
                .map(|d| json!({ "id": d.id, "name": d.name, "this": d.this, "main": d.main, "link": d.link, "platform": d.platform, "app": d.app, "system": d.system, "last_seen_ms": d.last_seen_ms, "active": d.active }))
                .collect::<Vec<_>>()
        ),
        "open" => {
            api::messaging::set_presence(false);
            json!(null)
        },
        "idle" => {
            api::messaging::set_presence(true);
            json!(null)
        },
        "remove_device" => {
            let id = cmd["id"].as_u64().ok_or_else(|| anyhow!("missing id"))? as u32;
            api::link::remove_device(id).await?;
            Value::Null
        },
        "removed" => json!(api::link::device_removal().is_some()),
        "stage_file" => json!(api::staging::stage_raw_attachment(arg(cmd, "path")?.to_owned(), arg(cmd, "name")?.to_owned(), arg(cmd, "mime")?.to_owned())?),
        "staged" => json!(api::staging::staged_items().iter().map(|s| json!({ "id": s.id, "state": s.state, "error": s.error })).collect::<Vec<_>>()),
        "send_staged" => {
            let ids = cmd["ids"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
            api::staging::commit_staged(bytes(cmd, "conversation")?, ids, String::new(), None).await?;
            Value::Null
        },
        "media" => json!(api::media::get_message_media(bytes(cmd, "conversation")?, bytes(cmd, "dispatch")?)?.map(|m| json!({
            "name": m.name,
            "size": m.size,
            "file_id": m.file_id.as_ref().map(hex::encode),
            "state": m.transfer_state,
            "have": m.transfer_have,
            "total": m.transfer_total,
            "path": m.local_path,
        }))),
        "download" => {
            api::media::download_attachment(bytes(cmd, "file_id")?)?;
            Value::Null
        },
        "edit" => {
            api::messaging::edit_message(bytes(cmd, "conversation")?, bytes(cmd, "dispatch")?, arg(cmd, "text")?.to_owned())?;
            Value::Null
        },
        "react" => {
            let add = cmd["add"].as_bool().unwrap_or(true);
            api::messaging::react_message(bytes(cmd, "conversation")?, bytes(cmd, "dispatch")?, arg(cmd, "emoji")?.to_owned(), add)?;
            Value::Null
        },
        "reactions" => json!(
            api::messaging::reactions_for(bytes(cmd, "conversation")?)?
                .iter()
                .map(|r| json!({ "dispatch": hex::encode(&r.dispatch_id), "reactor": hex::encode(&r.reactor), "emoji": r.emoji }))
                .collect::<Vec<_>>()
        ),
        "delete" => {
            let everyone = cmd["everyone"].as_bool().unwrap_or(false);
            api::messaging::delete_message(bytes(cmd, "conversation")?, bytes(cmd, "dispatch")?, everyone)?;
            Value::Null
        },
        "read_all" => {
            api::messaging::mark_conversation_read(bytes(cmd, "conversation")?)?;
            Value::Null
        },
        "unread" => {
            let conv = bytes(cmd, "conversation")?;
            json!(api::messaging::unread_counts().into_iter().find(|u| u.conversation_id == conv).map_or(0, |u| u.count))
        },
        "pin" => {
            api::messaging::set_conversation_pinned(bytes(cmd, "conversation")?, cmd["on"].as_bool().unwrap_or(true))?;
            Value::Null
        },
        "mute" => {
            api::messaging::set_conversation_muted(bytes(cmd, "conversation")?, cmd["on"].as_bool().unwrap_or(true))?;
            Value::Null
        },
        "lock" => {
            api::privacy::lock_conversation(bytes(cmd, "conversation")?, arg(cmd, "code")?.to_owned())?;
            Value::Null
        },
        "lock_all" => {
            api::privacy::lock_private_conversations();
            Value::Null
        },
        "unlock" => {
            let opened = api::privacy::unlock_private_conversation(
                arg(cmd, "code")?.to_owned(),
                api::privacy::private_generation(),
            )?;
            json!(opened.map(hex::encode))
        },
        "hide" => {
            let tag = api::privacy::hide_conversation(
                bytes(cmd, "conversation")?,
                cmd["code"].as_str().map(str::to_owned),
            )?;
            json!({ "code": tag.code, "color": tag.color })
        },
        "unhide" => {
            api::privacy::unhide_conversation(bytes(cmd, "conversation")?)?;
            Value::Null
        },
        "remove_lock" => {
            api::privacy::remove_conversation_lock(bytes(cmd, "conversation")?)?;
            Value::Null
        },
        "set_pref" => {
            api::messaging::set_pref(arg(cmd, "key")?.to_owned(), arg(cmd, "value")?.to_owned())?;
            Value::Null
        },
        "get_pref" => json!(api::messaging::get_pref(arg(cmd, "key")?.to_owned())),
        "set_profile" => {
            api::profile::set_profile_details(arg(cmd, "name")?.to_owned(), arg(cmd, "bio")?.to_owned())?;
            Value::Null
        },
        "person" => {
            let p = api::profile::person_profile(bytes(cmd, "ipk")?)?;
            json!({ "name": p.name, "bio": p.bio })
        },
        "block_request" => {
            pz::people::requests::block_message_request(bytes(cmd, "peer")?).await?;
            json!(null)
        },
        "delete_request" => {
            pz::people::requests::delete_message_request(bytes(cmd, "peer")?).await?;
            json!(null)
        },
        "accept_request" => {
            pz::people::requests::accept_message_request(bytes(cmd, "peer")?)?;
            json!(null)
        },
        "forget" => {
            api::messaging::forget_contact(bytes(cmd, "peer")?).await?;
            json!(null)
        },
        "backup" => json!(hex::encode(pz::api::recovery::backup_export()?)),
        "restore_backup" => {
            pz::api::recovery::backup_import_merge(bytes(cmd, "blob")?)?;
            json!(null)
        },
        "unblock" => {
            pz::people::requests::unblock(bytes(cmd, "peer")?)?;
            json!(null)
        },
        "create_sticker_pack" => {
            let import = api::media::MediaImport::from_source(Arc::new(Square::new()))?;
            let sticker = import.begin_sticker(None)?.prepare()?;
            json!(hex::encode(api::stickers::create_sticker_pack(arg(cmd, "name")?.to_owned(), vec![sticker.artifact]).await?))
        },
        "sticker_packs" => json!(api::stickers::sticker_packs().iter().map(|p| json!({ "pack": hex::encode(&p.pack), "name": p.name, "stickers": p.stickers.len() })).collect::<Vec<_>>()),
        "remove_sticker_pack" => {
            api::stickers::remove_sticker_pack(bytes(cmd, "pack")?)?;
            json!(null)
        },
        "blocked" => json!(pz::people::requests::blocked_people().iter().map(|p| hex::encode(&p.ipk)).collect::<Vec<_>>()),
        "create_group" => {
            let members = cmd["members"].as_array().into_iter().flatten().filter_map(|m| m.as_str()).map(hex::decode).collect::<Result<Vec<_>, _>>()?;
            json!(hex::encode(api::messaging::create_group(arg(cmd, "title")?.to_owned(), members).await?))
        },
        "add_members" => {
            let members = cmd["members"].as_array().into_iter().flatten().filter_map(|m| m.as_str()).map(hex::decode).collect::<Result<Vec<_>, _>>()?;
            json!(api::messaging::add_group_members(bytes(cmd, "conversation")?, members).await?)
        },
        "remove_member" => json!(api::messaging::remove_group_member(bytes(cmd, "conversation")?, bytes(cmd, "member")?).await?),
        "set_role" => json!(api::messaging::set_group_role(bytes(cmd, "conversation")?, bytes(cmd, "member")?, cmd["role"].as_u64().unwrap_or(0) as u8).await?),
        "leave" => {
            api::messaging::leave_group(bytes(cmd, "conversation")?).await?;
            Value::Null
        },
        other => return Err(anyhow!("unknown command {other}")),
    })
}
