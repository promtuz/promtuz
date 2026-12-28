//! The desktop message limit is in Unicode scalar values. The same split
//! determines the confirmation count and the exact payloads saved by core.
use unicode_segmentation::UnicodeSegmentation;

pub(super) const LIMIT: usize = 16_000;
pub(super) const MAX_PARTS: usize = 10;
pub(super) const DRAFT_LIMIT: usize = LIMIT * MAX_PARTS;

/// Prefer a nearby word boundary. Keep whitespace, emoji and combining marks
/// together, including when the entire message is one uninterrupted line.
pub(super) fn split(text: &str) -> Option<Vec<&str>> {
    let mut rest = text;
    let mut parts = Vec::new();
    while !rest.is_empty() {
        if parts.len() == MAX_PARTS {
            return None;
        }
        let mut count = 0;
        let mut boundary = None;
        let mut end = rest.len();
        for (at, cluster) in rest.grapheme_indices(true) {
            count += cluster.chars().count();
            if count > LIMIT {
                end = boundary.unwrap_or(at);
                break;
            }
            if count >= LIMIT * 9 / 10 && cluster.chars().all(char::is_whitespace) {
                boundary = Some(at + cluster.len());
            }
        }
        let (part, tail) = rest.split_at(end);
        if part.trim().is_empty() {
            return None;
        }
        parts.push(part);
        rest = tail;
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_preserves_every_byte_and_never_severs_a_cluster() {
        for cluster in ["👩🏾‍💻", "e\u{301}", "🇮🇳"] {
            let text = format!("{}{} {}", "x".repeat(LIMIT - 1), cluster, "ब".repeat(LIMIT));
            let parts = split(&text).unwrap();
            assert_eq!(parts.concat(), text);
            assert!(parts.iter().all(|part| part.chars().count() <= LIMIT));
            assert!(parts[1].starts_with(cluster));
        }
        assert_eq!(split(&"x".repeat(LIMIT)).unwrap().len(), 1);
        assert!(split(&"x".repeat(DRAFT_LIMIT + 1)).is_none());
        assert!(split(&format!("a{}", "\u{301}".repeat(LIMIT))).is_none());
    }
}
