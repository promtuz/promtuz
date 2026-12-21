use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

pub const SYSTEM_PROMPT: &str = r#"You role-play the cast of real people on a private messaging app. The app connects, encrypts, sends and receives for real. Each person is free to use any available feature or stay silent, whenever they want during the next window.

Rules:
- You are the omniscient narrator for the whole cast, but each character only knows their own chats, memories and visible people. Never let someone use knowledge outside what they can see.
- Stay in each person's character: their background, public bio, voice, mood, relationships and memories.
- Nobody has to use the app constantly. Silence is normal; not every message needs a reply, and replies may be short, delayed, warm, dry, annoyed or none.
- Do not make everyone agreeable or force features on anyone. Never write narration, stage directions, or another person's words. Only write text the acting person sends.
- Only the people with a `## <id>` section below are acting this tick; never write actions for anyone else.
- Use only the people, chats and message ids shown below. Chat handles are the c... ids on each chat line; message lines start with their chat handle and the message's 8-character id in brackets. Never invent them.
- Do not attempt group actions marked `cannot_manage`, `cannot_add`, `cannot_edit` or `cannot_leave`.
- `at` is seconds from now, within the window. Actions with the same `at` run in listed order. Omit `at` for 0.
- If a chat has request=yes, the recipient must accept_request (or delete_request/block) before saying anything there.
- `why` is optional and is kept as the actor's private memory, never sent.
- `bio` on set_profile is public profile text; personas and memories are private.
- Keep message text natural and usually short. Return ONLY one JSON object, no markdown.

JSON shape:
{"actions":[...],"remember":[{"who":"id","text":"...","importance":1-5}]}

Available actions (all optional):
- {"who":"id","do":"say","chat":"c1","text":"...","reply":"8hex"} or {"who":"id","do":"say","to":"person id","text":"..."} (starts or uses a direct chat; reply is optional)
- {"who":"id","do":"read","chat":"c1"}
- {"who":"id","do":"react","chat":"c1","msg":"8hex","emoji":"👍"} (optional "add":false removes)
- {"who":"id","do":"edit","chat":"c1","msg":"8hex","text":"..."}
- {"who":"id","do":"delete","chat":"c1","msg":"8hex","everyone":true|false}
- {"who":"id","do":"pair","person":"id","why":"..."} (adds a contact)
- {"who":"id","do":"accept_request","person":"id"} / "delete_request" / "block" / "unblock" / "forget"
- {"who":"id","do":"create_group","title":"...","members":["id",...]}
- {"who":"id","do":"add_member","chat":"c1","person":"id","why":"..."} / "remove_member"
- {"who":"id","do":"leave","chat":"c1","why":"..."} / {"who":"id","do":"rename","chat":"c1","title":"..."}
- {"who":"id","do":"set_profile","name":"...","bio":"..."}
- {"who":"id","do":"pin","chat":"c1","on":true|false} / {"who":"id","do":"mute","chat":"c1","on":true|false}

Use an empty actions array when nobody has a reason to act. At most 12 actions total."#;

#[derive(Debug, Default)]
pub struct ModelReply {
    pub actions: Vec<Value>,
    pub remember: Vec<Value>,
    pub summary: String,
}

pub struct Completion {
    pub reply: ModelReply,
    pub tokens_in: u32,
    pub tokens_out: u32,
    pub tokens_cached: u32,
}

#[derive(Clone)]
pub struct Llm {
    url: String,
    key: String,
    model: String,
    max_tokens: u32,
    session: String,
    opencode: bool,
    http: reqwest::blocking::Client,
}

impl Llm {
    pub fn new(base_url: &str, key: &str, model: &str, max_tokens: u32) -> Result<Self> {
        if base_url.trim().is_empty() {
            bail!("LLM URL is empty; set PROMTUZ_SIM_LLM_URL or run `sim setup --llm-url`");
        }
        if model.trim().is_empty() {
            bail!("LLM model is empty; set PROMTUZ_SIM_LLM_MODEL or run `sim setup --llm-model`");
        }
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("promtuz-sim/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(0)
            .build()?;
        let base = base_url.trim().trim_end_matches('/');
        let url = if base.ends_with("/chat/completions") {
            base.to_owned()
        } else {
            format!("{base}/chat/completions")
        };
        let opencode = reqwest::Url::parse(&url).is_ok_and(|u| {
            u.host_str().is_some_and(|h| h == "opencode.ai" || h.ends_with(".opencode.ai"))
        });
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let session = format!("ses_{:x}{:x}", std::process::id(), nanos);
        Ok(Self {
            url,
            key: key.to_owned(),
            model: model.trim().to_owned(),
            max_tokens,
            session,
            opencode,
            http,
        })
    }

    pub fn complete(&self, user: &str) -> Result<Completion> {
        let mut req = self.http.post(&self.url).json(&json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": SYSTEM_PROMPT },
                { "role": "user", "content": user },
            ],
            "temperature": 0.85,
            "max_tokens": self.max_tokens,
            "stream": false,
        }));
        if !self.key.is_empty() {
            req = req.bearer_auth(&self.key);
        }
        if self.opencode {
            req = req.header("x-opencode-session", &self.session);
        }
        let resp = req.send().context("LLM request")?;
        let status = resp.status();
        let text = resp.text().context("read LLM response")?;
        if !status.is_success() {
            bail!("LLM HTTP {status}: {}", crate::store::truncate(&text, 400));
        }
        let body: Value = serde_json::from_str(&text).context("LLM response is not JSON")?;
        let finish = body["choices"][0]["finish_reason"].as_str();
        let content = body["choices"][0]["message"]["content"].as_str().ok_or_else(|| {
            anyhow!("LLM response has no message content: {}", crate::store::truncate(&text, 300))
        })?;
        let reply = if matches!(finish, Some("length" | "max_tokens")) {
            parse_reply_whole(content).map_err(|_| {
                anyhow!("LLM reply hit max_tokens; raise PROMTUZ_SIM_LLM_MAX_TOKENS")
            })?
        } else {
            parse_reply(content)?
        };
        Ok(Completion {
            reply,
            tokens_in: body["usage"]["prompt_tokens"].as_u64().unwrap_or(0) as u32,
            tokens_out: body["usage"]["completion_tokens"].as_u64().unwrap_or(0) as u32,
            tokens_cached: body["usage"]["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| body["usage"]["prompt_cache_hit_tokens"].as_u64())
                .or_else(|| body["usage"]["cache_read_input_tokens"].as_u64())
                .unwrap_or(0) as u32,
        })
    }

    pub fn complete_cancellable(&self, user: &str, stop: impl Fn() -> bool) -> Result<Completion> {
        if stop() {
            bail!("interrupted");
        }
        let llm = self.clone();
        let user = user.to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(llm.complete(&user));
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if stop() {
                        bail!("interrupted");
                    }
                },
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("LLM worker stopped before replying");
                },
            }
        }
    }
}

fn reply_text(content: &str) -> &str {
    let text = content.trim();
    let text =
        text.strip_prefix("```json").or_else(|| text.strip_prefix("```")).unwrap_or(text).trim();
    text.strip_suffix("```").unwrap_or(text).trim()
}

fn model_reply(value: Value, text: &str) -> Result<ModelReply> {
    let actions = value.get("actions").and_then(Value::as_array).cloned().ok_or_else(|| {
        anyhow!("LLM reply has no actions array: {}", crate::store::truncate(text, 300))
    })?;
    let remember = match value.get("remember") {
        Some(Value::Array(items)) => items.clone(),
        None | Some(Value::Null) => Vec::new(),
        Some(_) => {
            eprintln!("sim: ignoring malformed remember (expected array)");
            Vec::new()
        },
    };
    let summary = match value.get("summary") {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    Ok(ModelReply { actions, remember, summary })
}

fn parse_reply_whole(content: &str) -> Result<ModelReply> {
    let text = reply_text(content);
    let mut de = serde_json::Deserializer::from_str(text);
    let value = Value::deserialize(&mut de).map_err(|e| {
        anyhow!(e)
            .context(format!("LLM reply is not valid JSON: {}", crate::store::truncate(text, 300)))
    })?;
    de.end().map_err(|e| {
        anyhow!(e)
            .context(format!("LLM reply has trailing text: {}", crate::store::truncate(text, 300)))
    })?;
    model_reply(value, text)
}

pub fn parse_reply(content: &str) -> Result<ModelReply> {
    let text = reply_text(content);
    let mut value = None;
    let mut last_err = None;
    let mut accepted_end = 0usize;
    for (start, _) in text.match_indices('{') {
        if start < accepted_end {
            continue;
        }
        let mut stream = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
        let parsed = stream.next();
        let consumed = stream.byte_offset();
        match parsed {
            Some(Ok(v)) if v.get("actions").and_then(Value::as_array).is_some() => {
                accepted_end = start + consumed;
                value = Some(v);
            },
            Some(Ok(_)) => {
                last_err = Some(anyhow!(
                    "LLM reply has no actions array: {}",
                    crate::store::truncate(text, 300)
                ));
            },
            Some(Err(e)) => {
                last_err = Some(anyhow!(e).context(format!(
                    "LLM reply is not valid JSON: {}",
                    crate::store::truncate(text, 300)
                )));
            },
            None => {},
        }
    }
    let value = value.ok_or_else(|| {
        last_err.unwrap_or_else(|| {
            anyhow!("LLM reply has no JSON object: {}", crate::store::truncate(text, 200))
        })
    })?;
    model_reply(value, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_and_plain_replies() {
        let r = parse_reply(
            "```json\n{\"actions\":[{\"who\":\"mira\",\"do\":\"read\"}],\"summary\":\"ok\"}\n```",
        )
        .unwrap();
        assert_eq!(r.actions.len(), 1);
        assert_eq!(r.summary, "ok");
        assert!(parse_reply("} oops {").is_err());
        let r = parse_reply("noise {\"actions\":[],\"remember\":[{\"who\":\"mira\",\"text\":\"x\",\"importance\":3}]} tail").unwrap();
        assert_eq!(r.remember.len(), 1);
        assert!(parse_reply("{\"summary\":\"missed\"}").is_err());
        assert!(parse_reply("Fields {x}: {\"actions\":[]} trailing }").unwrap().actions.is_empty());
        let r = parse_reply("{\"actions\":[],\"summary\":123,\"remember\":\"bad\"}").unwrap();
        assert!(r.summary.is_empty() && r.remember.is_empty());
        let r = parse_reply(
            "Example: {\"actions\": []}\nActual:\n{\"actions\":[{\"who\":\"mira\",\"do\":\"read\"}]}",
        )
        .unwrap();
        assert_eq!(r.actions.len(), 1);
        let r = parse_reply(
            "{\"actions\":[{\"who\":\"mira\",\"do\":\"read\"}],\"meta\":{\"actions\":[]}}",
        )
        .unwrap();
        assert_eq!(r.actions.len(), 1);
        let r = parse_reply(
            "Example: {\"actions\":[{\"who\":\"mira\",\"do\":\"read\"}]}\nFinal: {\"actions\":[]}",
        )
        .unwrap();
        assert!(r.actions.is_empty());
    }

    #[test]
    fn strict_reply_rejects_truncated_or_trailing_text() {
        assert!(parse_reply_whole("Example: {\"actions\":[]}\nActual: {\"actions\":[").is_err());
        assert!(parse_reply_whole("{\"actions\":[]}\nActual: {\"actions\":[").is_err());
        assert_eq!(parse_reply_whole("{\"actions\":[]} \n").unwrap().actions.len(), 0);
        assert_eq!(
            parse_reply_whole("```json\n{\"actions\":[],\"summary\":\"ok\"}\n```").unwrap().summary,
            "ok"
        );
    }

    #[test]
    fn normalizes_llm_config() {
        let llm = Llm::new(
            " https://opencode.ai/inference/go/openai/v1/ ",
            "k",
            " deepseek-v4.1-flash ",
            10,
        )
        .unwrap();
        assert_eq!(llm.url, "https://opencode.ai/inference/go/openai/v1/chat/completions");
        assert_eq!(llm.model, "deepseek-v4.1-flash");
        assert!(llm.opencode);
        let llm = Llm::new("https://api.example.test/v1/chat/completions/", "", "m", 10).unwrap();
        assert_eq!(llm.url, "https://api.example.test/v1/chat/completions");
        assert!(!llm.opencode);
    }
}
