//! Dedicated STA thread for all Outlook COM work.

#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::db::{CalendarEventRow, Db};
use crate::mail::calendar::{self, CalendarFolderInfo};
use crate::mail::outlook_com;
use crate::mail::path::{make_calendar_path, make_outlook_path};
use crate::mail::sync::{
    content_fingerprint, decide_mail_sync, index_message, ExistingMailState, MailSyncDecision,
    MailSyncProgress, MailSyncStats, OutlookFolderInfo, ThreadWinnerState,
};
use crate::search::tantivy_backend::TantivyBackend;

/// Short COM ops (detect / list / open). Outlook connect alone can take ~25s.
const SHORT_JOB_TIMEOUT: Duration = Duration::from_secs(60);
const SYNC_BUSY: &str = "メールの同期中です。同期が終わってから、もう一度お試しください。";
/// Full mailbox sync may run a long time; still bound so UI never waits forever.
const SYNC_JOB_TIMEOUT: Duration = Duration::from_secs(30 * 60);

enum Job {
    Detect {
        reply: Sender<Result<String, String>>,
    },
    IsRunning {
        reply: Sender<bool>,
    },
    ListFolders {
        reply: Sender<Result<Vec<OutlookFolderInfo>, String>>,
    },
    Sync {
        allow_launch: bool,
        reply: Sender<Result<MailSyncStats, String>>,
        progress: Sender<MailSyncProgress>,
    },
    Open {
        store_id: String,
        entry_id: String,
        reply: Sender<Result<(), String>>,
    },
    ListCalendars {
        reply: Sender<Result<Vec<CalendarFolderInfo>, String>>,
    },
    SyncCalendar {
        allow_launch: bool,
        reply: Sender<Result<calendar::CalendarSyncStats, String>>,
        progress: Sender<calendar::CalendarSyncProgress>,
    },
}

#[derive(Clone)]
pub struct MailStaHandle {
    tx: Sender<Job>,
    /// True while the STA thread is inside `run_sync` (including Outlook fetch).
    syncing: Arc<AtomicBool>,
}

fn recv_result<T>(rx: Receiver<T>, timeout: Duration, label: &str) -> Result<T, String> {
    match rx.recv_timeout(timeout) {
        Ok(v) => Ok(v),
        Err(RecvTimeoutError::Timeout) => Err(format!(
            "Outlook STA 応答タイムアウト（{label}、{}秒）",
            timeout.as_secs()
        )),
        Err(RecvTimeoutError::Disconnected) => Err("Outlook STA 応答なし".to_string()),
    }
}

impl MailStaHandle {
    pub fn start(db: Arc<Db>, backend: Arc<TantivyBackend>) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel::<Job>();
        let syncing = Arc::new(AtomicBool::new(false));
        let syncing_thread = syncing.clone();
        thread::Builder::new()
            .name("argos-outlook-sta".into())
            .spawn(move || sta_loop(rx, db, backend, syncing_thread))
            .map_err(|e| format!("Outlook STA スレッドを起動できません: {e}"))?;
        Ok(Self { tx, syncing })
    }

    /// True while mail or calendar sync occupies the Outlook STA thread.
    pub fn is_syncing(&self) -> bool {
        self.syncing.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn set_syncing_for_test(&self, on: bool) {
        self.syncing.store(on, Ordering::SeqCst);
    }

    pub fn detect(&self) -> Result<String, String> {
        if self.is_syncing() {
            return Err(SYNC_BUSY.into());
        }
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Job::Detect { reply })
            .map_err(|_| "Outlook STA スレッドが停止しています".to_string())?;
        recv_result(rx, SHORT_JOB_TIMEOUT, "detect")?
    }

    pub fn is_running(&self) -> bool {
        // Sync already holds Outlook, so do not wait behind the STA job.
        if self.is_syncing() {
            return true;
        }
        let (reply, rx) = mpsc::channel();
        if self.tx.send(Job::IsRunning { reply }).is_err() {
            return false;
        }
        recv_result(rx, SHORT_JOB_TIMEOUT, "is_running").unwrap_or(false)
    }

    pub fn list_folders(&self) -> Result<Vec<OutlookFolderInfo>, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Job::ListFolders { reply })
            .map_err(|_| "Outlook STA スレッドが停止しています".to_string())?;
        recv_result(rx, SHORT_JOB_TIMEOUT, "list_folders")?
    }

    /// User-initiated sync may launch Outlook. Background sync should pass `false`.
    pub fn sync_all<F>(&self, allow_launch: bool, on_progress: F) -> Result<MailSyncStats, String>
    where
        F: FnMut(MailSyncProgress) + Send + 'static,
    {
        let (reply, rx) = mpsc::channel();
        let (ptx, prx) = mpsc::channel::<MailSyncProgress>();
        self.tx
            .send(Job::Sync {
                allow_launch,
                reply,
                progress: ptx,
            })
            .map_err(|_| "Outlook STA スレッドが停止しています".to_string())?;

        let progress_thread = thread::spawn(move || {
            let mut cb = on_progress;
            while let Ok(p) = prx.recv() {
                cb(p);
            }
        });

        let result = recv_result(rx, SYNC_JOB_TIMEOUT, "sync")?;
        let _ = progress_thread.join();
        result
    }

    pub fn open_item(&self, store_id: &str, entry_id: &str) -> Result<(), String> {
        if self.syncing.load(Ordering::SeqCst) {
            return Err(
                "メール同期中のため Outlook で開けません。同期の完了後に再試行してください。"
                    .into(),
            );
        }
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Job::Open {
                store_id: store_id.to_string(),
                entry_id: entry_id.to_string(),
                reply,
            })
            .map_err(|_| "Outlook STA スレッドが停止しています".to_string())?;
        recv_result(rx, SHORT_JOB_TIMEOUT, "open")?
    }

    pub fn list_calendars(&self) -> Result<Vec<CalendarFolderInfo>, String> {
        if self.is_syncing() {
            return Err(SYNC_BUSY.into());
        }
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Job::ListCalendars { reply })
            .map_err(|_| "Outlook STA スレッドが停止しています".to_string())?;
        recv_result(rx, SHORT_JOB_TIMEOUT, "list_calendars")?
    }

    pub fn sync_calendar<F>(
        &self,
        allow_launch: bool,
        on_progress: F,
    ) -> Result<calendar::CalendarSyncStats, String>
    where
        F: FnMut(calendar::CalendarSyncProgress) + Send + 'static,
    {
        let (reply, rx) = mpsc::channel();
        let (ptx, prx) = mpsc::channel::<calendar::CalendarSyncProgress>();
        self.tx
            .send(Job::SyncCalendar {
                allow_launch,
                reply,
                progress: ptx,
            })
            .map_err(|_| "Outlook STA スレッドが停止しています".to_string())?;
        let progress_thread = thread::spawn(move || {
            let mut cb = on_progress;
            while let Ok(p) = prx.recv() {
                cb(p);
            }
        });
        let result = recv_result(rx, SYNC_JOB_TIMEOUT, "calendar_sync")?;
        let _ = progress_thread.join();
        result
    }
}

fn sta_loop(
    rx: Receiver<Job>,
    db: Arc<Db>,
    backend: Arc<TantivyBackend>,
    syncing: Arc<AtomicBool>,
) {
    if let Err(e) = outlook_com::com_init() {
        eprintln!("argos: Outlook STA CoInitializeEx failed: {e}");
        while let Ok(job) = rx.recv() {
            match job {
                Job::Detect { reply } => {
                    let _ = reply.send(Err(e.clone()));
                }
                Job::IsRunning { reply } => {
                    let _ = reply.send(false);
                }
                Job::ListFolders { reply } => {
                    let _ = reply.send(Err(e.clone()));
                }
                Job::Sync { reply, .. } => {
                    let _ = reply.send(Err(e.clone()));
                }
                Job::Open { reply, .. } => {
                    let _ = reply.send(Err(e.clone()));
                }
                Job::ListCalendars { reply } => {
                    let _ = reply.send(Err(e.clone()));
                }
                Job::SyncCalendar { reply, .. } => {
                    let _ = reply.send(Err(e.clone()));
                }
            }
        }
        return;
    }

    while let Ok(job) = rx.recv() {
        match job {
            Job::Detect { reply } => {
                let _ = reply.send(outlook_com::detect_outlook());
            }
            Job::IsRunning { reply } => {
                let _ = reply.send(outlook_com::outlook_is_running());
            }
            Job::ListFolders { reply } => {
                let _ = reply.send(outlook_com::list_mail_folders());
            }
            Job::Sync {
                allow_launch,
                reply,
                progress,
            } => {
                syncing.store(true, Ordering::SeqCst);
                let result = run_sync(&db, &backend, allow_launch, |p| {
                    let _ = progress.send(p);
                });
                syncing.store(false, Ordering::SeqCst);
                drop(progress);
                let _ = reply.send(result);
            }
            Job::Open {
                store_id,
                entry_id,
                reply,
            } => {
                let _ = reply.send(outlook_com::open_mail_item(&store_id, &entry_id));
            }
            Job::ListCalendars { reply } => {
                let _ = reply.send(outlook_com::list_calendar_folders());
            }
            Job::SyncCalendar {
                allow_launch,
                reply,
                progress,
            } => {
                syncing.store(true, Ordering::SeqCst);
                let result = run_calendar_sync(&db, allow_launch, |p| {
                    let _ = progress.send(p);
                });
                syncing.store(false, Ordering::SeqCst);
                drop(progress);
                let _ = reply.send(result);
            }
        }
    }

    outlook_com::com_uninit();
}

fn run_sync<F>(
    db: &Db,
    backend: &TantivyBackend,
    allow_launch: bool,
    mut on_progress: F,
) -> Result<MailSyncStats, String>
where
    F: FnMut(MailSyncProgress),
{
    let settings = db.load_settings();
    if !settings.mail_enabled {
        return Err("Outlook メールインデックスが無効です".into());
    }

    let folders = db
        .list_selected_email_folders()
        .map_err(|e| e.to_string())?;
    if folders.is_empty() {
        return Err("同期する Outlook フォルダが選択されていません".into());
    }

    // Announce before the blocking launch/retry so the UI can show it immediately.
    if allow_launch && !outlook_com::outlook_is_running() {
        on_progress(mail_progress(
            db,
            "starting",
            "",
            0,
            folders.len() as u32,
            "Outlook を起動しています…",
            0,
        ));
    }

    match outlook_com::connect_outlook(allow_launch) {
        Ok((_, _info)) => {}
        Err(e) if !allow_launch => {
            eprintln!("argos: periodic mail sync skipped: {e}");
            return Ok(MailSyncStats::default());
        }
        Err(e) => return Err(e),
    }

    let days = settings.mail_days_back.max(1) as i64;
    let since = chrono::Utc::now().timestamp() - days * 86400;
    let latest_only = settings.mail_latest_only;
    let index_attachments = settings.mail_index_attachments;
    let temp_dir = if index_attachments {
        match crate::mail::attach::prepare_temp_dir() {
            Ok(dir) => Some(dir),
            Err(err) => {
                eprintln!("argos: mail attachment temp dir: {err}");
                None
            }
        }
    } else {
        crate::mail::attach::cleanup_default_temp_dir();
        None
    };
    let mut extract_host = crate::extract_host::ExtractHost::new();

    let mut stats = MailSyncStats::default();
    stats.folders = folders.len() as u32;

    on_progress(mail_progress(
        db,
        "starting",
        "",
        0,
        folders.len() as u32,
        "Outlook 同期を開始",
        0,
    ));

    for (fi, folder) in folders.iter().enumerate() {
        on_progress(mail_progress(
            db,
            "folder",
            folder.path_label.clone(),
            fi as u32 + 1,
            folders.len() as u32,
            format!("フォルダ取得中: {}", folder.path_label),
            0,
        ));

        // Outlook should already be running after connect_outlook above.
        let messages = match outlook_com::fetch_messages_in_folder(
            &folder.entry_id,
            &folder.store_id,
            since,
            false,
            index_attachments,
        ) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("argos: mail folder sync error ({}): {e}", folder.path_label);
                stats.errors += 1;
                continue;
            }
        };

        let total = messages.len() as u32;
        let mut folder_indexed = 0u32;
        for (mi, msg) in messages.into_iter().enumerate() {
            let path = make_outlook_path(&msg.store_id, &msg.entry_id);
            let mut msg = msg;
            msg.folder_name = folder.path_label.clone();
            let hash = content_fingerprint(&msg, index_attachments);

            let existing = db.get_email_message_by_path(&path).ok().flatten();
            let existing_state = existing.as_ref().map(|row| ExistingMailState {
                content_hash: row.content_hash.clone(),
                status: row.status.clone(),
                folder_name: row.folder_name.clone(),
                date_unix: row.date_unix,
                indexed_in_search: backend.has_path(&path).unwrap_or(false),
            });
            let winner = if latest_only && !msg.conversation_id.is_empty() {
                db.get_email_thread_winner(&msg.conversation_id)
                    .ok()
                    .flatten()
                    .map(|row| ThreadWinnerState {
                        path: row.path,
                        date_unix: row.date_unix,
                    })
            } else {
                None
            };
            match decide_mail_sync(
                &path,
                msg.received_unix,
                &msg.conversation_id,
                &hash,
                &msg.folder_name,
                existing_state.as_ref(),
                latest_only,
                winner.as_ref(),
            ) {
                MailSyncDecision::SkipUnchanged => {
                    stats.skipped += 1;
                    folder_indexed += 1;
                }
                MailSyncDecision::Superseded => {
                    let _ = db.upsert_email_message(
                        &path,
                        &msg.store_id,
                        &msg.entry_id,
                        &msg.conversation_id,
                        &msg.folder_name,
                        &msg.from,
                        &msg.subject,
                        msg.received_unix,
                        &hash,
                        "superseded",
                    );
                    stats.superseded += 1;
                }
                MailSyncDecision::Index { retire_path } => {
                    let fill = if index_attachments
                        && crate::mail::attach::needs_content_extract(&msg.attachments)
                    {
                        match temp_dir.as_ref() {
                            Some(dir) => outlook_com::fill_attachment_texts(
                                &mut msg,
                                &mut extract_host,
                                dir,
                            ),
                            None => crate::mail::attach::AttachmentFill::Transient,
                        }
                    } else {
                        crate::mail::attach::AttachmentFill::Complete
                    };
                    if crate::mail::attach::defer_attachment_index(
                        index_attachments,
                        &msg.attachments,
                        temp_dir.is_some(),
                        fill,
                    ) {
                        eprintln!(
                            "argos: mail attachment extract deferred ({path}); will retry on the next sync"
                        );
                        stats.errors += 1;
                    } else {
                        if let Some(old_path) = retire_path {
                            let _ = backend.delete_by_path(&old_path);
                            let _ = db.set_email_message_status(&old_path, "superseded");
                        }
                        match index_message(backend, &msg, index_attachments) {
                            Ok(_) => {
                                let _ = db.upsert_email_message(
                                    &path,
                                    &msg.store_id,
                                    &msg.entry_id,
                                    &msg.conversation_id,
                                    &msg.folder_name,
                                    &msg.from,
                                    &msg.subject,
                                    msg.received_unix,
                                    &hash,
                                    "indexed",
                                );
                                if !msg.conversation_id.is_empty() {
                                    let _ = db.upsert_email_thread(
                                        &msg.conversation_id,
                                        &path,
                                        msg.received_unix,
                                    );
                                }
                                stats.indexed += 1;
                                folder_indexed += 1;
                            }
                            Err(e) => {
                                eprintln!("argos: index email failed ({path}): {e}");
                                stats.errors += 1;
                            }
                        }
                    }
                }
            }

            if mi % 25 == 0 || mi + 1 == total as usize {
                on_progress(mail_progress(
                    db,
                    "indexing",
                    folder.path_label.clone(),
                    mi as u32 + 1,
                    total,
                    format!("{} ({}/{})", folder.path_label, mi + 1, total),
                    folder_indexed,
                ));
            }
        }
    }

    let _ = db.set_mail_last_sync_now();
    on_progress(mail_progress(
        db,
        "done",
        "",
        stats.folders,
        stats.folders,
        format!(
            "完了: インデックス登録 {} / スキップ {} / エラー {}",
            stats.indexed, stats.skipped, stats.errors
        ),
        0,
    ));
    Ok(stats)
}

fn mail_progress(
    db: &Db,
    phase: &str,
    folder_label: impl Into<String>,
    current: u32,
    total: u32,
    message: impl Into<String>,
    folder_indexed: u32,
) -> MailSyncProgress {
    MailSyncProgress {
        phase: phase.into(),
        folder_label: folder_label.into(),
        current,
        total,
        message: message.into(),
        indexed_total: db.count_indexed_emails().unwrap_or(0),
        folder_indexed,
    }
}

fn run_calendar_sync<F>(
    db: &Db,
    allow_launch: bool,
    mut on_progress: F,
) -> Result<calendar::CalendarSyncStats, String>
where
    F: FnMut(calendar::CalendarSyncProgress),
{
    let settings = db.load_settings();
    if !settings.calendar_enabled {
        return Err("予定表が無効です".into());
    }
    let folders = db
        .list_selected_calendar_folders()
        .map_err(|e| e.to_string())?;
    if folders.is_empty() {
        let _ = db.prune_outlook_events_to_selected();
        return Ok(calendar::CalendarSyncStats::default());
    }
    if allow_launch && !outlook_com::outlook_is_running() {
        on_progress(calendar_progress(
            db,
            "starting",
            "",
            0,
            folders.len() as u32,
            "Outlook を起動しています…",
        ));
    }
    match outlook_com::connect_outlook(allow_launch) {
        Ok(_) => {}
        Err(e) if !allow_launch => {
            eprintln!("argos: periodic calendar sync skipped: {e}");
            return Ok(calendar::CalendarSyncStats::default());
        }
        Err(e) => return Err(e),
    }
    let (start, end_excl) = calendar::window_bounds(
        settings.calendar_days_back,
        settings.calendar_days_ahead,
        chrono::Local::now(),
    );
    let mut stats = calendar::CalendarSyncStats {
        folders: folders.len() as u32,
        ..calendar::CalendarSyncStats::default()
    };
    on_progress(calendar_progress(
        db,
        "starting",
        "",
        0,
        folders.len() as u32,
        "予定表の同期を開始",
    ));
    for (fi, folder) in folders.iter().enumerate() {
        on_progress(calendar_progress(
            db,
            "folder",
            folder.path_label.clone(),
            fi as u32 + 1,
            folders.len() as u32,
            format!("予定表取得中: {}", folder.path_label),
        ));
        let fetched = outlook_com::fetch_appointments_in_folder(
            &folder.entry_id,
            &folder.store_id,
            &folder.path_label,
            start,
            end_excl,
            false,
        );
        let (appointments, truncated) = match fetched {
            Ok(v) => v,
            Err(e) => {
                eprintln!(
                    "argos: calendar folder sync error ({}): {e}",
                    folder.path_label
                );
                stats.errors += 1;
                continue;
            }
        };
        if truncated {
            stats.truncated = true;
        }
        let rows: Vec<CalendarEventRow> = appointments
            .into_iter()
            .map(|a| CalendarEventRow {
                path: make_calendar_path(&a.store_id, &a.entry_id, a.start_unix),
                folder_entry_id: a.folder_entry_id,
                store_id: a.store_id,
                entry_id: a.entry_id,
                start_unix: a.start_unix,
                end_unix: a.end_unix,
                all_day: a.all_day,
                subject: a.subject,
                location: a.location,
                organizer: a.organizer,
                attendees: a.attendees,
                categories: a.categories,
                body: a.body,
                calendar_name: a.calendar_name,
                busy_status: a.busy_status,
                private: a.private,
            })
            .collect();
        let n = rows.len() as u32;
        if let Err(e) = db.replace_calendar_folder_events(&folder.entry_id, &rows) {
            eprintln!(
                "argos: calendar replace failed ({}): {e}",
                folder.path_label
            );
            stats.errors += 1;
            continue;
        }
        stats.indexed += n;
    }
    let _ = db.prune_outlook_events_to_selected();
    Ok(stats)
}

fn calendar_progress(
    db: &Db,
    phase: &str,
    folder_label: impl Into<String>,
    current: u32,
    total: u32,
    message: impl Into<String>,
) -> calendar::CalendarSyncProgress {
    calendar::CalendarSyncProgress {
        phase: phase.into(),
        folder_label: folder_label.into(),
        current,
        total,
        message: message.into(),
        indexed_total: db.count_calendar_events().unwrap_or(0),
    }
}
