//! Virtual paths for Chatwork items: `chatwork:{room_id}/{message_id}`.

pub const CHATWORK_SCHEME: &str = "chatwork:";

pub fn is_chatwork_file_path(path: &str) -> bool {
    matches!(parse_chatwork_path(path), Some(ChatworkPathKind::File { .. }))
}

pub fn is_chatwork_path(path: &str) -> bool {
    path.len() > CHATWORK_SCHEME.len()
        && path
            .get(..CHATWORK_SCHEME.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(CHATWORK_SCHEME))
}

pub fn digits_only(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Message deep link: `chatwork:{room_id}/{message_id}` (both numeric).
pub fn make_chatwork_message_path(room_id: &str, message_id: &str) -> String {
    format!("{CHATWORK_SCHEME}{room_id}/{message_id}")
}

/// File unit: `chatwork:{room_id}/f/{file_id}`.
pub fn make_chatwork_file_path(room_id: &str, file_id: &str) -> String {
    format!("{CHATWORK_SCHEME}{room_id}/f/{file_id}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatworkPathKind {
    Message {
        room_id: String,
        message_id: String,
    },
    File {
        room_id: String,
        file_id: String,
    },
}

pub fn parse_chatwork_path(path: &str) -> Option<ChatworkPathKind> {
    if !is_chatwork_path(path) {
        return None;
    }
    let rest = &path[CHATWORK_SCHEME.len()..];
    let mut parts = rest.split('/');
    let room_id = parts.next()?.trim();
    if !digits_only(room_id) {
        return None;
    }
    let second = parts.next()?.trim();
    if second.is_empty() {
        return None;
    }
    if second.eq_ignore_ascii_case("f") {
        let file_id = parts.next()?.trim();
        if !digits_only(file_id) || parts.next().is_some() {
            return None;
        }
        return Some(ChatworkPathKind::File {
            room_id: room_id.to_string(),
            file_id: file_id.to_string(),
        });
    }
    if !digits_only(second) || parts.next().is_some() {
        return None;
    }
    Some(ChatworkPathKind::Message {
        room_id: room_id.to_string(),
        message_id: second.to_string(),
    })
}

/// Browser URL for a Chatwork message (room_id and message_id must be digits).
pub fn message_open_url(room_id: &str, message_id: &str) -> Option<String> {
    if !digits_only(room_id) || !digits_only(message_id) {
        return None;
    }
    Some(format!(
        "https://www.chatwork.com/#!rid{room_id}-{message_id}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_roundtrip() {
        let p = make_chatwork_message_path("123", "456");
        assert!(is_chatwork_path(&p));
        assert_eq!(
            parse_chatwork_path(&p),
            Some(ChatworkPathKind::Message {
                room_id: "123".into(),
                message_id: "456".into()
            })
        );
        assert_eq!(
            message_open_url("123", "456").as_deref(),
            Some("https://www.chatwork.com/#!rid123-456")
        );
    }

    #[test]
    fn file_path_parses() {
        let p = make_chatwork_file_path("99", "1001");
        assert_eq!(
            parse_chatwork_path(&p),
            Some(ChatworkPathKind::File {
                room_id: "99".into(),
                file_id: "1001".into()
            })
        );
        assert!(message_open_url("99", "f").is_none());
    }

    #[test]
    fn rejects_bad_ids() {
        assert!(parse_chatwork_path("chatwork:abc/1").is_none());
        assert!(parse_chatwork_path("chatwork:1/evil").is_none());
        assert!(!is_chatwork_path(r"C:\cw.txt"));
    }
}