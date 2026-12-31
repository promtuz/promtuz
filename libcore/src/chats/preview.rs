//! What the links in messages show. Whoever sends a link asks its site once, and what they found goes
//! along with the message. Locked chats have none.

use std::net::IpAddr;
use std::net::Ipv6Addr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use common::proto::mls_wire::AppPayload;
use common::proto::mls_wire::LinkPreviewP;
use common::proto::pack::Packer;
use reqwest::Url;
use reqwest::dns::Name;
use reqwest::dns::Resolve;
use reqwest::dns::Resolving;
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Row;

use crate::chats::conversation::Conversation;
use crate::platform::CoreError;
use crate::state::core;
use crate::sync::app_prefs;

const LONGEST: (usize, usize, usize) = (2048, 300, 500);
const LARGEST_IMAGE: usize = 128 * 1024;
const LARGEST_PAGE: usize = 2 * 1024 * 1024;
const LARGEST_SOURCE: usize = 5 * 1024 * 1024;

/// One line, without what turns or hides the text around it.
fn clean(text: &str, most: usize) -> String {
    let hidden = |c: &char| matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{061C}' | '\u{FEFF}');
    let text: String = text.chars().filter(|c| !hidden(c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(most).collect()
}

/// The site a link leads to.
pub fn host(url: &str) -> Option<String> {
    let url = Url::parse(url).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
    url.host_str().map(|host| host.trim_start_matches("www.").to_owned())
}

/// Others can send anything here, and it may come before its message or after it was deleted.
pub fn save_tx(conn: &Connection, conversation: &[u8; 16], message: &[u8; 16], author: &[u8; 32], it: &LinkPreviewP) -> Result<()> {
    let (title, text) = (clean(&it.title, LONGEST.1), clean(&it.text, LONGEST.2));
    let fits = it.url.len() <= LONGEST.0 && host(&it.url).is_some() && it.image.len() <= LARGEST_IMAGE;
    if !fits || title.is_empty() && it.image.is_empty() || store::vault::is_private_tx(conn, conversation)? {
        return Ok(());
    }
    conn.execute(
        "INSERT OR REPLACE INTO link_previews SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13
         WHERE NOT EXISTS (SELECT 1 FROM message_deletions WHERE conversation_id = ?1 AND sender_ipk = ?3 AND dispatch_id = ?2)
           AND NOT EXISTS (SELECT 1 FROM messages WHERE conversation_id = ?1 AND dispatch_id = ?2 AND deleted = 1)",
        rusqlite::params![conversation, message, author, it.url, it.video, title, text, it.width, it.height, it.secs, it.large, it.color, it.image],
    )?;
    Ok(())
}

fn read(row: &Row) -> rusqlite::Result<LinkPreviewP> {
    Ok(LinkPreviewP {
        url:    row.get("url")?,
        video:  row.get("video")?,
        title:  row.get("title")?,
        text:   row.get("text")?,
        image:  row.get("image")?,
        width:  row.get("width")?,
        height: row.get("height")?,
        secs:   row.get("secs")?,
        large:  row.get("large")?,
        color:  row.get("color")?,
    })
}

pub fn of(conversation: &[u8; 16], message: &[u8; 16], author: &[u8; 32]) -> Option<LinkPreviewP> {
    let conn = core().db.messages().lock();
    let sql = "SELECT * FROM link_previews WHERE conversation_id = ?1 AND dispatch_id = ?2 AND author = ?3";
    conn.query_row(sql, (conversation, message, author), read).optional().ok().flatten()
}

/// Those of the messages from one id to another, by the message they are for. Their pictures are
/// left out: `image` holds nothing, and `width` is 0 where there is none.
pub fn between(conversation: &[u8; 16], me: &[u8; 32], first: &str, last: &str) -> Vec<(Vec<u8>, LinkPreviewP)> {
    let sql = "SELECT p.dispatch_id, p.url, p.video, p.title, p.text, x'' AS image, iif(length(p.image) > 0, p.width, 0) AS width, p.height, p.secs, p.large, p.color
        FROM messages m JOIN link_previews p ON p.conversation_id = m.conversation_id AND p.dispatch_id = m.dispatch_id
        WHERE m.conversation_id = ?1 AND m.id BETWEEN ?3 AND ?4 AND m.deleted = 0 AND p.author = ifnull(m.sender_ipk, ?2)";
    let conn = core().db.messages().lock();
    store::all(&conn, sql, (conversation, me, first, last), |row| Ok((row.get("dispatch_id")?, read(row)?))).unwrap_or_default()
}

pub(crate) fn to_send(conversation: &[u8; 16], message: &[u8; 16], me: &[u8; 32]) -> Option<Vec<u8>> {
    let preview = of(conversation, message, me)?;
    AppPayload::LinkPreview { target: *message, preview }.ser().ok()
}

/// Not something in our own network, which a link must not make us ask.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_documentation())
                && !(a == 0 || a >= 224 || a == 100 && b & 0xC0 == 64 || a == 192 && b == 0 && c == 0 || a == 198 && b & 0xFE == 18)
        },
        IpAddr::V6(ip) => {
            let [a, b, .., g, h] = ip.segments();
            let inside = Ipv6Addr::from(u128::from(g) << 16 | u128::from(h)).to_ipv4();
            match (a, b) {
                (0x64, 0xFF9B) => inside.is_some_and(|ip| is_public(ip.into())),
                (0x2001, 0 | 0xDB8) | (0x2002, _) => false,
                _ => a & 0xE000 == 0x2000,
            }
        },
    }
}

fn may_ask(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    matches!(url.scheme(), "http" | "https") && host.parse().map_or(host.contains('.'), is_public)
}

struct Outside;

impl Resolve for Outside {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<_> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|it| is_public(it.ip())).collect();
            if found.is_empty() { Err("not a public address".into()) } else { Ok(Box::new(found.into_iter()) as _) }
        })
    }
}

/// Up to so many bytes of it, or until they hold `end`, and what it says it is.
async fn get(client: &reqwest::Client, url: Url, most: impl Fn(&str) -> usize, end: &[u8]) -> Option<(String, Vec<u8>, bool)> {
    let mut answer = client.get(url).send().await.ok().filter(|it| it.status().is_success())?;
    let kind = answer.headers().get(CONTENT_TYPE).and_then(|it| it.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let (most, mut bytes) = (most(&kind), vec![]);
    while let Some(part) = answer.chunk().await.ok()? {
        let from = bytes.len().saturating_sub(end.len());
        bytes.extend_from_slice(&part);
        if bytes.len() > most {
            return Some((kind, bytes, false));
        }
        if !end.is_empty() && bytes[from..].windows(end.len()).any(|it| it.eq_ignore_ascii_case(end)) {
            break;
        }
    }
    Some((kind, bytes, true))
}

/// What goes along with a message that has a link.
pub enum Look {
    Found(LinkPreviewP),
    /// It was sent before the site answered, and gets what that says afterwards.
    Later(String),
}

/// Whether links we send are looked up.
pub fn enabled() -> bool {
    app_prefs::get("link_previews").is_none_or(|value| value != "false")
}

pub fn set_enabled(on: bool) -> Result<(), CoreError> {
    Ok(app_prefs::set("link_previews", if on { "true" } else { "false" })?)
}

/// Asks the site of a link we send in this chat, unless previews are off or the chat is locked.
pub async fn look(conversation: [u8; 16], link: String) -> Option<LinkPreviewP> {
    if !enabled() || crate::locked::is_private(&conversation) { None } else { fetch(link).await }
}

pub(crate) async fn follow(conversation: [u8; 16], message: [u8; 16], me: [u8; 32], link: String) -> Result<()> {
    let Some(preview) = look(conversation, link).await else { return Ok(()) };
    save_tx(&core().db.messages().lock(), &conversation, &message, &me, &preview)?;
    // A chat that isn't set up yet has nobody to tell. Its message takes this along.
    if let Some(preview) = of(&conversation, &message, &me).filter(|_| Conversation::group_of(&conversation).is_some()) {
        crate::messaging::send_control(conversation, AppPayload::LinkPreview { target: message, preview }).await?;
    }
    Ok(())
}

/// The site itself learns our address.
async fn fetch(link: String) -> Option<LinkPreviewP> {
    let url = Url::parse(&link).ok().filter(|url| link.len() <= LONGEST.0 && may_ask(url))?;
    let follow = Policy::custom(|to| if to.previous().len() > 5 || !may_ask(to.url()) { to.stop() } else { to.follow() });
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (compatible; LinkPreview)")
        .dns_resolver(Arc::new(Outside))
        .redirect(follow)
        .referer(false)
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let most = |kind: &str| match kind {
        _ if kind.starts_with("image/") => LARGEST_SOURCE,
        _ if kind.starts_with("text/html") || kind.starts_with("application/xhtml") => LARGEST_PAGE,
        _ => 0,
    };
    let (kind, bytes, whole) = get(&client, url.clone(), most, b"</head>").await?;
    let mut it = LinkPreviewP { url: link, video: kind.starts_with("video/"), title: String::new(), text: String::new(), image: vec![], width: 0, height: 0, secs: 0, large: false, color: None };
    let mut wants = None;
    let picture = if kind.starts_with("image/") {
        whole.then_some(bytes)
    } else if it.video {
        None
    } else {
        let page = Page::read(&String::from_utf8_lossy(&bytes));
        (it.title, it.text) = (clean(&page.title, LONGEST.1), clean(&page.text, LONGEST.2));
        (it.video, it.secs, it.color, wants) = (page.video, page.secs, page.color, page.large);
        // Written in letters we don't read.
        if it.title.contains('\u{FFFD}') {
            return None;
        }
        match url.join(&page.image).ok().filter(|to| !page.image.is_empty() && may_ask(to)) {
            Some(from) => get(&client, from, |_| LARGEST_SOURCE, b"").await.filter(|it| it.2).map(|it| it.1),
            None => None,
        }
    };
    if it.title.is_empty() && (it.video || kind.starts_with("image/")) {
        it.title = clean(url.path_segments().and_then(|mut it| it.next_back()).unwrap_or_default(), LONGEST.1);
    }
    if let Some(bytes) = picture
        && let Ok(Ok(made)) = tokio::task::spawn_blocking(move || media::image::prepare_link_image(&bytes)).await
    {
        (it.image, it.width, it.height) = (made.bytes, made.width, made.height);
        let wide = made.width >= 400 && made.width * 2 >= made.height * 3;
        it.large = it.video || kind.starts_with("image/") || wants.unwrap_or(wide);
    }
    (!it.title.is_empty() || !it.image.is_empty()).then_some(it)
}

/// What the head of a page says about it.
#[derive(Default, Debug, PartialEq)]
struct Page {
    title: String,
    text:  String,
    image: String,
    video: bool,
    secs:  u32,
    large: Option<bool>,
    color: Option<u32>,
}

impl Page {
    fn read(html: &str) -> Self {
        let (mut it, mut rest) = (Self::default(), html);
        // The place of the best title, text and picture so far.
        let mut best = [usize::MAX; 3];
        while let Some((_, tag)) = rest.split_once('<') {
            rest = tag;
            let named = |name: &str| tag.get(..name.len()).is_some_and(|it| it.eq_ignore_ascii_case(name));
            let after = |tag: &str, end: &str| {
                let at = tag.as_bytes().windows(end.len()).position(|it| it.eq_ignore_ascii_case(end.as_bytes()));
                at.map_or((tag.len(), tag.len()), |at| (at, at + end.len()))
            };
            if let Some(end) = [("!--", "-->"), ("script", "</script"), ("style", "</style")].iter().find(|it| named(it.0)).map(|it| it.1) {
                rest = &tag[after(tag, end).1..];
            } else if named("title") && best[0] > 2 {
                let said = tag.split_once('>').map_or("", |it| it.1);
                (it.title, best[0]) = (unescape(&said[..after(said, "</title").0]), 2);
            } else if named("meta") {
                let (mut name, mut said) = (String::new(), String::new());
                for (key, value) in attributes(tag[4..].split('<').next().unwrap_or_default()) {
                    match key.to_ascii_lowercase().as_str() {
                        "property" | "name" | "itemprop" => name = value.to_ascii_lowercase(),
                        "content" => said = unescape(value),
                        _ => {},
                    }
                }
                let order: [&[&str]; 3] = [
                    &["og:title", "twitter:title"],
                    &["og:description", "twitter:description", "description"],
                    &["og:image", "og:image:secure_url", "og:image:url", "twitter:image", "twitter:image:src"],
                ];
                let place = order.iter().enumerate().find_map(|(i, names)| Some((i, names.iter().position(|it| *it == name)?)));
                match (place, name.as_str()) {
                    (Some((i, place)), _) if place < best[i] && !said.trim().is_empty() => {
                        best[i] = place;
                        *[&mut it.title, &mut it.text, &mut it.image][i] = said.trim().to_owned();
                    },
                    (_, "og:video" | "og:video:url" | "og:video:secure_url") => it.video = true,
                    (_, "og:type") => it.video |= said.starts_with("video"),
                    (_, "og:video:duration" | "video:duration") => it.secs = said.trim().parse().unwrap_or(0),
                    (_, "twitter:card") => it.large = Some(said.trim() != "summary"),
                    (_, "theme-color") if it.color.is_none() => it.color = color(&said),
                    (_, "duration") if it.secs == 0 => it.secs = duration(&said),
                    _ => {},
                }
            }
        }
        it
    }
}

/// "#RGB" or "#RRGGBB".
fn color(text: &str) -> Option<u32> {
    let hex = text.trim().strip_prefix('#').filter(|hex| hex.bytes().all(|it| it.is_ascii_hexdigit()))?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        3 => Some((value >> 8 & 15) * 0x110000 | (value >> 4 & 15) * 0x1100 | (value & 15) * 0x11),
        6 => Some(value),
        _ => None,
    }
}

/// "PT1H2M3S".
fn duration(text: &str) -> u32 {
    let (mut all, mut number) = (0u32, 0u32);
    for c in text.trim_start_matches("PT").chars() {
        let unit = match c {
            '0'..='9' => {
                number = number.saturating_mul(10).saturating_add(c as u32 - 48);
                continue;
            },
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return 0,
        };
        all = all.saturating_add(std::mem::take(&mut number).saturating_mul(unit));
    }
    all
}

fn attributes(mut tag: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        tag = tag.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let end = tag.find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'))?;
        let (key, rest) = tag.split_at(end);
        if key.is_empty() {
            return None;
        }
        let Some(rest) = rest.trim_start().strip_prefix('=').map(str::trim_start) else {
            tag = rest;
            return Some((key, ""));
        };
        let (value, left) = match rest.chars().next() {
            Some(quote @ ('"' | '\'')) => rest[1..].split_once(quote)?,
            _ => rest.split_at(rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len())),
        };
        tag = left;
        Some((key, value))
    })
}

fn unescape(text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let end = after.bytes().take(9).position(|it| it == b';');
        let name = end.map(|end| (&after[..end], &after[end + 1..]));
        let c = name.and_then(|(name, _)| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            "hellip" => Some('…'),
            "lsquo" => Some('‘'),
            "rsquo" => Some('’'),
            "ldquo" => Some('“'),
            "rdquo" => Some('”'),
            _ => {
                let code = name.strip_prefix('#')?;
                let hex = code.strip_prefix(['x', 'X']).map(|code| u32::from_str_radix(code, 16));
                char::from_u32(hex.unwrap_or_else(|| code.parse()).ok()?)
            },
        });
        rest = match (c, name) {
            (Some(c), Some((_, left))) => {
                out.push(c);
                left
            },
            _ => {
                out.push('&');
                after
            },
        };
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_says_what_it_is() {
        let page = Page::read(
            "<!doctype html><HEAD><!-- <meta property=og:title content=no> --><script>'<meta property=\"og:title\" content=\"no\">'</script>
             <title>Plain &amp; old</title><meta name='description' content='Not this'>
             <meta content=\"Tom &#38; Jerry&#x2019;s &quot;big&quot; day\" property=\"og:title\"/><meta property=og:description content=short>
             <meta property=\"og:image\" content=\"/a.png?x=1&amp;y=2\"><meta property=\"og:type\" content=\"video.other\"><meta itemprop=\"duration\" content=\"PT1M5S\">
             <meta name=twitter:card content=summary><meta name=theme-color content='#1af'><meta name=theme-color content='#000000'>",
        );
        let said = |it: &str| it.to_owned();
        assert_eq!(page, Page { title: said("Tom & Jerry’s \"big\" day"), text: said("short"), image: said("/a.png?x=1&y=2"), video: true, secs: 65, large: Some(false), color: Some(0x11AAFF) });
        assert_eq!(Page::read("<title>Only this</title>").title, "Only this");
        for broken in ["<", "<meta", "<meta content=\"", "<title>", "<title", "<script>", "é<é", "<meta é='&#xFFFFFFFF;&;'>", "<!--"] {
            Page::read(broken);
        }
        for slow in ["<meta", "&", "<title", "<meta content='", "<meta a "] {
            Page::read(&format!("<title>{}", slow.repeat(LARGEST_PAGE / slow.len())));
        }
    }

    #[test]
    fn a_link_never_reaches_our_own_network() {
        for own in ["127.0.0.1", "10.1.2.3", "192.168.1.1", "169.254.169.254", "100.100.1.1", "0.0.0.0", "::1", "::ffff:10.0.0.1", "fe80::1", "fd00::1", "64:ff9b::a00:1", "2002:a00:1::"] {
            assert!(!is_public(own.parse().unwrap()), "{own}");
        }
        for out in ["1.1.1.1", "2606:4700::1111", "64:ff9b::101:101"] {
            assert!(is_public(out.parse().unwrap()), "{out}");
        }
        for (link, may) in [("http://localhost/", false), ("http://2130706433/", false), ("http://[::1]:80/", false), ("ftp://a.com/", false), ("https://a.com/", true)] {
            assert_eq!(may_ask(&Url::parse(link).unwrap()), may, "{link}");
        }
    }

    #[tokio::test]
    async fn a_preview_is_its_authors_and_goes_with_its_message() {
        let scope = crate::test_support::ScopedCore::new();
        let (chat, id, author, other, me) = ([1; 16], [2; 16], [3; 32], [4; 32], [5; 32]);
        let conn = || scope.core.db.messages().lock();
        let it = LinkPreviewP { url: "https://a.com/x".into(), video: false, title: "A\u{202E}\n page".into(), text: String::new(), image: vec![7; 9], width: 4, height: 3, secs: 0, large: true, color: Some(5) };
        let shown = || between(&chat, &me, "", "~").into_iter().map(|(_, it)| (it.title, it.width)).collect::<Vec<_>>();
        conn().execute("INSERT INTO conversations(id) VALUES(?1)", [chat]).unwrap();
        for who in [other, author] {
            save_tx(&conn(), &chat, &id, &who, &LinkPreviewP { title: format!("{}{}", it.title, who[0]), ..it.clone() }).unwrap();
        }
        for bad in [LinkPreviewP { url: "file:///etc".into(), ..it.clone() }, LinkPreviewP { image: vec![0; LARGEST_IMAGE + 1], ..it.clone() }] {
            save_tx(&conn(), &chat, &[9; 16], &author, &bad).unwrap();
            assert!(of(&chat, &[9; 16], &author).is_none());
        }
        assert!(shown().is_empty());
        conn().execute("INSERT INTO messages(id,conversation_id,sender_ipk,content,outgoing,timestamp,dispatch_id) VALUES('01ARZ3NDEKTSV4RRFFQ69G5FAV',?1,?2,'https://a.com/x',0,1,?3)", (chat, author, id)).unwrap();
        assert_eq!(shown(), [("A page3".into(), 4)]);
        crate::chats::message::Message::receive_delete(&chat, &id, &author).unwrap();
        save_tx(&conn(), &chat, &id, &author, &it).unwrap();
        assert!(shown().is_empty() && of(&chat, &id, &author).is_none());
    }
}
