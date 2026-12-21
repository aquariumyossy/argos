//! Mail sync types and indexing helpers (COM-agnostic).

use serde::{Deserialize, Serialize};

use crate::extractor;
use crate::extractor::segment_mail_body;
use crate::mail::attach::{append_attachment_units, attachment_fingerprint_lines, MailAttachment};
use crate::mail::path::make_outlook_path;
use crate::search::tantivy_backend::{EmailDocMeta, TantivyBackend};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlookFolderInfo {
    pub store_id: String,
    pub entry_id: String,
    pub name: String,
    pub path_label: String,
    pub item_count: i32,
}

#[derive(Debug, Clone)]
pub struct OutlookMessage {
    pub store_id: String,
    pub entry_id: String,
    pub subject: String,
    pub body_text: String,
    pub from: String,
    pub conversation_id: String,
    pub folder_name: String,
    pub received_unix: i64,
    pub last_mod_unix: i64,
    /// Real attachments only. Inline signature images are omitted.
    pub attachments: Vec<MailAttachment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailSyncStats {
    pub indexed: u32,
    pub skipped: u32,
    pub superseded: u32,
    pub errors: u32,
    pub folders: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailSyncProgress {
    pub phase: String,
    pub folder_label: String,
    pub current: u32,
    pub total: u32,
    pub message: String,
    /// Running total of `email_messages` with status=indexed (for live UI).
    pub indexed_total: u32,
    /// Indexed count for `folder_label` so far in this folder pass.
    pub folder_indexed: u32,
}

/// Prefer plain body; fall back to HTML stripped to text.
pub fn normalize_mail_body(plain: &str, html_body: &str) -> String {
    let plain = plain.trim();
    if !plain.is_empty() {
        return plain.to_string();
    }
    let html_body = html_body.trim();
    if html_body.is_empty() {
        return String::new();
    }
    let (_, text) = extractor::html_to_text(html_body);
    text
}

/// Fingerprint used to skip unchanged mail.
///
/// `attach-v1` is included even when attachment indexing is off, so mail indexed
/// before this feature is re-read on the next sync. Attachment names, sizes, and
/// collection indexes are included when indexing is on, so a changed attachment
/// or a toggled setting forces a reindex. Extracted text is not part of the hash:
/// metadata is enough to decide whether to extract again.
pub fn content_fingerprint(msg: &OutlookMessage, index_attachments: bool) -> String {
    use xxhash_rust::xxh64::xxh64;
    let mut payload = format!(
        "{}\n{}\n{}\n{}\n{}\nattach-v1:{}",
        msg.subject,
        msg.from,
        msg.received_unix,
        msg.conversation_id,
        msg.body_text,
        if index_attachments { "1" } else { "0" }
    );
    if index_attachments {
        payload.push_str(&attachment_fingerprint_lines(&msg.attachments));
    }
    format!("{:016x}", xxh64(payload.as_bytes(), 0))
}

/// Row already stored for this mail path.
#[derive(Debug, Clone)]
pub struct ExistingMailState {
    pub content_hash: String,
    pub status: String,
    pub folder_name: String,
    pub date_unix: i64,
    pub indexed_in_search: bool,
}

/// Current newest indexed message in a conversation.
#[derive(Debug, Clone)]
pub struct ThreadWinnerState {
    pub path: String,
    pub date_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailSyncDecision {
    SkipUnchanged,
    Superseded,
    /// Index this message. `retire_path` is the previous thread winner to drop.
    Index {
        retire_path: Option<String>,
    },
}

/// Same skip / `mail_latest_only` rules as the previous sync loop.
pub fn decide_mail_sync(
    path: &str,
    received_unix: i64,
    conversation_id: &str,
    hash: &str,
    folder_name: &str,
    existing: Option<&ExistingMailState>,
    latest_only: bool,
    winner: Option<&ThreadWinnerState>,
) -> MailSyncDecision {
    if let Some(existing) = existing {
        if existing.content_hash == hash
            && existing.status == "indexed"
            && existing.folder_name == folder_name
            && (existing.date_unix > 0 || received_unix <= 0)
            && existing.indexed_in_search
        {
            return MailSyncDecision::SkipUnchanged;
        }
    }
    if latest_only && !conversation_id.is_empty() {
        if let Some(winner) = winner {
            if received_unix < winner.date_unix
                || (received_unix == winner.date_unix && path != winner.path)
            {
                return MailSyncDecision::Superseded;
            }
            if winner.path != path {
                return MailSyncDecision::Index {
                    retire_path: Some(winner.path.clone()),
                };
            }
        }
    }
    MailSyncDecision::Index { retire_path: None }
}

/// Index one message into Tantivy (replaces any prior units for this virtual path).
pub fn index_message(
    backend: &TantivyBackend,
    msg: &OutlookMessage,
    index_attachments: bool,
) -> Result<usize, String> {
    let path = make_outlook_path(&msg.store_id, &msg.entry_id);
    let title = if msg.subject.trim().is_empty() {
        "(件名なし)".to_string()
    } else {
        msg.subject.clone()
    };
    let body = if msg.body_text.trim().is_empty() {
        title.clone()
    } else {
        msg.body_text.clone()
    };
    let mut units = segment_mail_body(&body);
    if index_attachments {
        append_attachment_units(&mut units, &msg.attachments);
    }
    let mut size = body.as_bytes().len() as u64;
    if index_attachments {
        for att in &msg.attachments {
            size = size.saturating_add(att.text.as_bytes().len() as u64);
            size = size.saturating_add(att.file_name.as_bytes().len() as u64);
        }
    }
    let meta = EmailDocMeta {
        from: msg.from.clone(),
        date_unix: msg.received_unix,
        conversation_id: msg.conversation_id.clone(),
        folder: msg.folder_name.clone(),
    };
    backend.index_email(
        &path,
        &title,
        msg.received_unix.max(0) as u64,
        size,
        &units,
        &meta,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::attach::OL_BY_VALUE;
    use crate::mail::path::parse_outlook_path;
    use crate::search::tantivy_backend::TantivyBackend;
    use crate::search::SearchOpts;

    fn sample_message() -> OutlookMessage {
        OutlookMessage {
            store_id: "STORE".into(),
            entry_id: "ENTRY".into(),
            subject: "打合せ".into(),
            body_text: "本文だけです".into(),
            from: "送信者".into(),
            conversation_id: "CONV".into(),
            folder_name: "受信トレイ".into(),
            received_unix: 1_700_000_000,
            last_mod_unix: 1_700_000_000,
            attachments: Vec::new(),
        }
    }

    fn legacy_fingerprint(msg: &OutlookMessage) -> String {
        use xxhash_rust::xxh64::xxh64;
        let payload = format!(
            "{}\n{}\n{}\n{}\n{}",
            msg.subject, msg.from, msg.received_unix, msg.conversation_id, msg.body_text
        );
        format!("{:016x}", xxh64(payload.as_bytes(), 0))
    }

    #[test]
    fn fingerprint_changes_when_attachment_indexing_is_enabled_or_toggled() {
        let mut msg = sample_message();
        let legacy = legacy_fingerprint(&msg);
        let off = content_fingerprint(&msg, false);
        let on_empty = content_fingerprint(&msg, true);
        assert_ne!(legacy, off, "old indexes must be re-read after upgrade");
        assert_ne!(
            off, on_empty,
            "toggling the setting must change the fingerprint"
        );

        msg.attachments.push(MailAttachment {
            index: 1,
            file_name: "見積.pdf".into(),
            size: 1200,
            attach_type: OL_BY_VALUE,
            text: "抽出テキストはハッシュに含めない".into(),
        });
        let on_with_file = content_fingerprint(&msg, true);
        assert_ne!(on_empty, on_with_file);
        msg.attachments[0].text = "別の抽出結果".into();
        assert_eq!(
            on_with_file,
            content_fingerprint(&msg, true),
            "extracted text is not part of the skip hash"
        );
        msg.attachments[0].size = 1300;
        assert_ne!(on_with_file, content_fingerprint(&msg, true));
    }

    #[test]
    fn latest_only_still_skips_older_mail_and_retires_the_previous_winner() {
        let path = "outlook:STORE/OLD";
        let existing = ExistingMailState {
            content_hash: "abc".into(),
            status: "indexed".into(),
            folder_name: "受信トレイ".into(),
            date_unix: 10,
            indexed_in_search: true,
        };
        assert_eq!(
            decide_mail_sync(
                path,
                10,
                "CONV",
                "abc",
                "受信トレイ",
                Some(&existing),
                true,
                None,
            ),
            MailSyncDecision::SkipUnchanged
        );

        let winner = ThreadWinnerState {
            path: "outlook:STORE/NEW".into(),
            date_unix: 20,
        };
        assert_eq!(
            decide_mail_sync(
                path,
                10,
                "CONV",
                "changed",
                "受信トレイ",
                Some(&existing),
                true,
                Some(&winner),
            ),
            MailSyncDecision::Superseded
        );

        let older_winner = ThreadWinnerState {
            path: "outlook:STORE/OLD".into(),
            date_unix: 10,
        };
        assert_eq!(
            decide_mail_sync(
                "outlook:STORE/NEW",
                20,
                "CONV",
                "new",
                "受信トレイ",
                None,
                true,
                Some(&older_winner),
            ),
            MailSyncDecision::Index {
                retire_path: Some("outlook:STORE/OLD".into()),
            }
        );

        assert_eq!(
            decide_mail_sync(
                path,
                10,
                "CONV",
                "changed",
                "受信トレイ",
                Some(&existing),
                false,
                Some(&winner),
            ),
            MailSyncDecision::Index { retire_path: None }
        );
    }

    #[test]
    fn indexed_attachment_is_searchable_on_the_same_outlook_path() {
        let dir = std::env::temp_dir().join(format!(
            "argos-mail-attach-index-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mail = TantivyBackend::open_mail(&dir).expect("open mail").backend;
        let mut msg = sample_message();
        msg.attachments.push(MailAttachment {
            index: 1,
            file_name: "見積書.pdf".into(),
            size: 40,
            attach_type: OL_BY_VALUE,
            text: "ArgosAttachIndexToken 見積金額".into(),
        });
        index_message(&mail, &msg, true).expect("index");

        let path = make_outlook_path(&msg.store_id, &msg.entry_id);
        assert_eq!(
            parse_outlook_path(&path),
            Some(("STORE".into(), "ENTRY".into()))
        );
        assert!(mail.has_path(&path).unwrap());

        let hits = mail
            .search_filtered(
                "ArgosAttachIndexToken",
                8,
                None,
                None,
                false,
                SearchOpts {
                    per_file_units: Some(4),
                    ..SearchOpts::default()
                },
                None,
            )
            .expect("search attachment text");
        assert!(
            hits.iter().any(|hit| hit.path == path),
            "attachment text must be searchable: {:?}",
            hits.iter().map(|h| &h.path).collect::<Vec<_>>()
        );
        assert!(
            hits.iter().any(|hit| hit.unit_label == "見積書.pdf"),
            "unit label must be the attachment filename: {:?}",
            hits.iter().map(|h| &h.unit_label).collect::<Vec<_>>()
        );

        let by_name = mail
            .search_filtered(
                "見積書.pdf",
                8,
                None,
                None,
                false,
                SearchOpts::default(),
                None,
            )
            .expect("search filename");
        assert!(
            by_name.iter().any(|hit| hit.path == path),
            "attachment filename must be searchable: {:?}",
            by_name.iter().map(|h| &h.path).collect::<Vec<_>>()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
