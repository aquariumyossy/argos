//! Outlook Classic COM mail sync (separate from FS indexer).

pub mod attach;
pub mod calendar;
pub mod ical;
pub mod ole_date;
pub mod path;
pub mod sync;

#[cfg(windows)]
pub mod outlook_com;
#[cfg(windows)]
pub mod sta_worker;

#[cfg(not(windows))]
pub mod outlook_com {
    use super::sync::{OutlookFolderInfo, OutlookMessage};

    pub fn outlook_is_running() -> bool {
        false
    }

    pub fn detect_outlook() -> Result<String, String> {
        Err("Outlook 連携は Windows のみ対応です".into())
    }

    pub fn list_mail_folders() -> Result<Vec<OutlookFolderInfo>, String> {
        Err("Outlook 連携は Windows のみ対応です".into())
    }

    pub fn fetch_messages_in_folder(
        _folder_entry_id: &str,
        _store_id: &str,
        _since_unix: i64,
        _allow_launch: bool,
        _index_attachments: bool,
    ) -> Result<Vec<OutlookMessage>, String> {
        Err("Outlook 連携は Windows のみ対応です".into())
    }

    pub fn fill_attachment_texts(
        _msg: &mut OutlookMessage,
        _host: &mut crate::extract_host::ExtractHost,
        _temp_dir: &std::path::Path,
    ) -> crate::mail::attach::AttachmentFill {
        crate::mail::attach::AttachmentFill::Complete
    }

    pub fn open_mail_item(_store_id: &str, _entry_id: &str) -> Result<(), String> {
        Err("Outlook 連携は Windows のみ対応です".into())
    }

    pub fn list_calendar_folders() -> Result<Vec<crate::mail::calendar::CalendarFolderInfo>, String> {
        Err("Outlook 連携は Windows のみ対応です".into())
    }

    pub fn fetch_appointments_in_folder(
        _folder_entry_id: &str,
        _store_id: &str,
        _calendar_name: &str,
        _start_unix: i64,
        _end_exclusive_unix: i64,
        _allow_launch: bool,
    ) -> Result<(Vec<crate::mail::calendar::OutlookAppointment>, bool), String> {
        Err("Outlook 連携は Windows のみ対応です".into())
    }
}

#[cfg(not(windows))]
pub mod sta_worker {
    use std::sync::Arc;

    use crate::db::Db;
    use crate::search::tantivy_backend::TantivyBackend;

    use super::sync::{MailSyncProgress, MailSyncStats, OutlookFolderInfo};

    #[derive(Clone)]
    pub struct MailStaHandle {
        _db: Arc<Db>,
        _backend: Arc<TantivyBackend>,
        syncing: Arc<std::sync::atomic::AtomicBool>,
    }

    impl MailStaHandle {
        pub fn start(db: Arc<Db>, backend: Arc<TantivyBackend>) -> Result<Self, String> {
            Ok(Self {
                _db: db,
                _backend: backend,
                syncing: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            })
        }

        pub fn is_syncing(&self) -> bool {
            self.syncing.load(std::sync::atomic::Ordering::SeqCst)
        }

        #[cfg(test)]
        pub fn set_syncing_for_test(&self, on: bool) {
            self.syncing
                .store(on, std::sync::atomic::Ordering::SeqCst);
        }

        pub fn detect(&self) -> Result<String, String> {
            if self.is_syncing() {
                return Err(
                    "メールの同期中です。同期が終わってから、もう一度お試しください。".into(),
                );
            }
            Err("Outlook 連携は Windows のみ対応です".into())
        }

        pub fn is_running(&self) -> bool {
            self.is_syncing()
        }

        pub fn list_folders(&self) -> Result<Vec<OutlookFolderInfo>, String> {
            Err("Outlook 連携は Windows のみ対応です".into())
        }

        pub fn sync_all<F>(
            &self,
            _allow_launch: bool,
            _on_progress: F,
        ) -> Result<MailSyncStats, String>
        where
            F: FnMut(MailSyncProgress) + Send + 'static,
        {
            Err("Outlook 連携は Windows のみ対応です".into())
        }

        pub fn open_item(&self, _store_id: &str, _entry_id: &str) -> Result<(), String> {
            Err("Outlook 連携は Windows のみ対応です".into())
        }

        pub fn list_calendars(&self) -> Result<Vec<crate::mail::calendar::CalendarFolderInfo>, String> {
            if self.is_syncing() {
                return Err(
                    "メールの同期中です。同期が終わってから、もう一度お試しください。".into(),
                );
            }
            Err("Outlook 連携は Windows のみ対応です".into())
        }

        pub fn sync_calendar<F>(
            &self,
            _allow_launch: bool,
            _on_progress: F,
        ) -> Result<crate::mail::calendar::CalendarSyncStats, String>
        where
            F: FnMut(crate::mail::calendar::CalendarSyncProgress) + Send + 'static,
        {
            Err("Outlook 連携は Windows のみ対応です".into())
        }
    }
}

pub use path::{is_outlook_path, make_outlook_path, parse_outlook_path, OUTLOOK_SCHEME};
pub use sta_worker::MailStaHandle;
pub use sync::{MailSyncProgress, MailSyncStats, OutlookFolderInfo};
