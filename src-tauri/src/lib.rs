#![recursion_limit = "256"]

pub mod chat;
pub mod chatwork;
pub mod commands;
pub mod db;
pub mod docx_fmt;
pub mod extract_host;
pub mod extractor;
pub mod folder_inspect;
pub mod html_preview;
pub mod indexed_read;
pub mod indexer;
pub mod llm;
pub mod mail;
pub mod note_keep;
pub mod notes_md;
pub mod notes_search;
pub mod notices;
pub mod ocr;
pub mod office_edit;
pub mod office_preview;
pub mod pathutil;
pub mod remote_server;
pub mod routines;
pub mod search;
pub mod secret;
pub mod selection;
pub mod state;
pub mod statute;
pub mod watcher;
pub mod xlsx_fmt;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

use crate::state::AppState;

/// True while the user is dragging the popup (set from the frontend).
static POPUP_DRAGGING: AtomicBool = AtomicBool::new(false);
/// Set after `AppState` is managed so frontends can poll without needing State.
static APP_READY: AtomicBool = AtomicBool::new(false);
/// Set when setup has finished hiding windows. Second-instance clicks before this
/// are remembered and applied at the end of setup.
static SETUP_DONE: AtomicBool = AtomicBool::new(false);
/// Show the settings window once setup can do so (user launch or a second instance).
static OPEN_SETTINGS: AtomicBool = AtomicBool::new(false);
/// Ctrl+Alt+C asked the chat window to put the caret in the composer.
/// Taken once so a later ordinary focus does not move the caret.
static CHAT_SHORTCUT_FOCUS: AtomicBool = AtomicBool::new(false);

const CHAT_SHORTCUT: &str = "Ctrl+Alt+C";

fn spawn_pdf_page_migration(indexer: Arc<crate::indexer::Indexer>) {
    if let Err(err) = std::thread::Builder::new()
        .name("pdf-page-migration".into())
        .spawn(move || {
            let _priority = crate::indexer::MigrationPriority::lower();
            if let Err(err) = indexer.migrate_pdf_page_numbers() {
                eprintln!("argos: pdf page migration failed: {err}");
            }
        })
    {
        eprintln!("argos: pdf page migration thread failed: {err}");
    }
}

fn spawn_folder_sync(indexer: Arc<crate::indexer::Indexer>, app_handle: AppHandle) {
    tauri::async_runtime::spawn(async move {
        match tauri::async_runtime::spawn_blocking(move || indexer.sync_enabled_folders()).await {
            Ok(Ok(stats)) => {
                eprintln!(
                    "argos: startup sync done: indexed={} skipped={} removed={} errors={}",
                    stats.indexed, stats.skipped, stats.removed, stats.errors
                );
                if stats.indexed > 0 || stats.removed > 0 {
                    let _ = app_handle.emit("folders-updated", ());
                }
            }
            Ok(Err(e)) => eprintln!("argos: startup sync failed: {e}"),
            Err(e) => eprintln!("argos: startup sync join failed: {e}"),
        }
    });
}

/// Hourly diff. Same order as `indexer::drive_periodic_folder_sync`: wait the full
/// interval, then run one tick. The next wait starts only after that tick returns,
/// so a long crawl never overlaps the next one. A tick that finds a startup sync
/// or a user reindex already running returns immediately and still waits the full hour.
fn spawn_periodic_folder_sync(indexer: Arc<crate::indexer::Indexer>, app_handle: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(crate::indexer::PERIODIC_FOLDER_SYNC_INTERVAL).await;
            let indexer = indexer.clone();
            let app_handle = app_handle.clone();
            let joined = tauri::async_runtime::spawn_blocking(move || {
                run_periodic_folder_tick(&indexer, &app_handle)
            })
            .await;
            if let Err(e) = joined {
                eprintln!("argos: periodic sync join failed: {e}");
            }
        }
    });
}

fn run_periodic_folder_tick(indexer: &crate::indexer::Indexer, app: &AppHandle) {
    let watcher = app.state::<Arc<AppState>>().watcher.read().clone();
    match indexer.sync_enabled_folders_periodic(|path, online| match &watcher {
        Some(handle) => handle.rearm_folder(path, online),
        None => Err("watcher is not running".into()),
    }) {
        Ok(crate::indexer::PeriodicSync::Skipped) => {}
        Ok(crate::indexer::PeriodicSync::Finished(stats)) => {
            eprintln!(
                "argos: periodic sync done: indexed={} skipped={} removed={} errors={}",
                stats.indexed, stats.skipped, stats.removed, stats.errors
            );
            if stats.indexed > 0 || stats.removed > 0 {
                let _ = app.emit("folders-updated", ());
            }
        }
        Err(e) => eprintln!("argos: periodic sync failed: {e}"),
    }
}

fn sync_due(enabled: bool, interval: u64, last: &str) -> bool {
    if !enabled || interval == 0 {
        return false;
    }
    if last.is_empty() {
        return true;
    }
    match chrono::DateTime::parse_from_rfc3339(last) {
        Ok(dt) => chrono::Utc::now().timestamp() - dt.timestamp() >= interval as i64,
        Err(_) => true,
    }
}

pub fn set_popup_dragging(dragging: bool) {
    POPUP_DRAGGING.store(dragging, Ordering::SeqCst);
}

pub fn is_app_ready() -> bool {
    APP_READY.load(Ordering::SeqCst)
}

fn launched_via_autostart() -> bool {
    args_indicate_autostart(std::env::args())
}

fn args_indicate_autostart<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().any(|a| a.as_ref() == "--autostart")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(html_preview::isolation_plugin())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_autostart::Builder::new().arg("--autostart").build())
        .register_asynchronous_uri_scheme_protocol("htmlpreview", |ctx, request, responder| {
            // WebView2 raises this on the UI thread and has already taken a deferral.
            // Reading the file here would block close, chat, and tray quit for the
            // duration of the read. The response bytes are unchanged.
            let app = ctx.app_handle().clone();
            let uri = request.uri().clone();
            std::thread::spawn(move || {
                responder.respond(html_preview::respond(&app, &uri));
            });
        })
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            OPEN_SETTINGS.store(true, Ordering::SeqCst);
            if SETUP_DONE.load(Ordering::SeqCst) {
                show_main(app);
            }
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    let Some(state) = app.try_state::<Arc<AppState>>() else {
                        return;
                    };
                    let (search_sc, notes_sc) = {
                        let s = state.settings.read();
                        (s.shortcut.clone(), s.notes_shortcut.clone())
                    };
                    let app = app.clone();
                    match shortcut_action(shortcut, &search_sc, &notes_sc) {
                        ShortcutAction::Notes => {
                            tauri::async_runtime::spawn(async move {
                                show_notes(&app);
                            });
                        }
                        ShortcutAction::Chat => {
                            // Search copies the selection with Ctrl+C. If Alt is still
                            // down, that chord is Ctrl+Alt+C and must not open chat.
                            if selection::chat_shortcut_blocked_by_selection_copy() {
                                return;
                            }
                            tauri::async_runtime::spawn(async move {
                                open_chat_from_shortcut(&app);
                            });
                        }
                        // Search, including when the pressed key matches both search and notes.
                        ShortcutAction::Search => {
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) = commands::trigger_search(&app).await {
                                    eprintln!("search trigger failed: {e}");
                                }
                            });
                        }
                    }
                })
                .build(),
        )
        .setup(|app| {
            let _ = std::thread::Builder::new()
                .name("office-temp-clean".into())
                .spawn(crate::llm::office_raster::clean_all_check_dirs);
            let _ = std::thread::Builder::new()
                .name("mail-attach-temp-clean".into())
                .spawn(crate::mail::attach::cleanup_default_temp_dir);
            let _ = std::thread::Builder::new()
                .name("chatwork-attach-temp-clean".into())
                .spawn(crate::chatwork::attach::cleanup_default_temp_dir);
            let (state, needs_full_reindex) = AppState::open().map_err(|e| {
                eprintln!("failed to open app state: {e}");
                Box::<dyn std::error::Error>::from(e)
            })?;
            let shortcut = state.settings.read().shortcut.clone();
            let notes_shortcut = state.settings.read().notes_shortcut.clone();
            let folders = state
                .db
                .list_folders()
                .unwrap_or_default()
                .into_iter()
                .filter(|f| f.enabled)
                .map(|f| f.path)
                .collect::<Vec<_>>();
            let indexer = state.indexer.clone();
            let statute = state.statute.clone();
            app.manage(Arc::new(state));
            tauri::async_runtime::spawn(async move {
                let joined = tauri::async_runtime::spawn_blocking(move || {
                    crate::statute::prepare_service(&statute)
                })
                .await;
                match joined {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => eprintln!("argos: statute index: {err}"),
                    Err(err) => eprintln!("argos: statute index join failed: {err}"),
                }
            });
            APP_READY.store(true, Ordering::SeqCst);
            // Frontend may have mounted before AppState was ready; wake retrying loaders.
            let _ = app.emit("argos-ready", ());

            if let Err(e) = setup_tray(app.handle()) {
                eprintln!("argos: tray setup failed (continuing): {e}");
            }

            if let Err(e) = register_app_shortcuts(app.handle(), &shortcut, &notes_shortcut) {
                eprintln!("argos: shortcut registration failed (continuing): {e}");
            }

            if let Some(main) = app.get_webview_window("main") {
                attach_main_window_handlers(&main);
                let _ = main.hide();
            }
            if let Some(popup) = app.get_webview_window("popup") {
                let _ = popup.hide();
                attach_popup_window_handlers(&popup);
            }
            if let Some(notes) = app.get_webview_window("notes") {
                let _ = notes.hide();
                attach_notes_window_handlers(&notes);
            }
            if let Some(chat) = app.get_webview_window("chat") {
                let _ = chat.hide();
                attach_chat_window_handlers(&chat);
            }
            if let Some(preview) = app.get_webview_window("preview") {
                let _ = preview.hide();
                attach_preview_window_handlers(&preview);
            }
            if let Some(routines) = app.get_webview_window("routines") {
                let _ = routines.hide();
                attach_routines_window_handlers(&routines);
            }

            match watcher::start_watcher(folders, indexer.clone(), app.handle().clone()) {
                Ok(handle) => {
                    app.state::<Arc<AppState>>().set_watcher(handle);
                }
                Err(e) => eprintln!("watcher start failed: {e}"),
            }

                // Local search API (127.0.0.1) always; LAN bind if enabled.
            {
                let state = app.state::<Arc<AppState>>();
                state.sync_remote_server();
            }

            {
                let app_for_status = app.handle().clone();
                indexer.set_status_hook(move |event| {
                    let _ = app_for_status.emit("folder-index-status", &event);
                });
            }

            {
                let indexer_for_hook = indexer.clone();
                let app_for_hook = app.handle().clone();
                indexer.set_schedule_sync(move || {
                    spawn_folder_sync(indexer_for_hook.clone(), app_for_hook.clone());
                });
            }

            if needs_full_reindex {
                eprintln!(
                    "argos: schema migration — starting automatic full reindex (indexes are incompatible)"
                );
                let indexer = indexer.clone();
                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    match tauri::async_runtime::spawn_blocking(move || {
                        let stats = indexer.reindex_all(|_| {})?;
                        if let Err(err) = indexer.mark_pdf_page_numbers_current() {
                            eprintln!("argos: pdf page marker failed: {err}");
                        }
                        Ok::<_, String>(stats)
                    })
                    .await
                    {
                        Ok(Ok(stats)) => {
                            eprintln!(
                                "argos: schema reindex done: indexed={} skipped={} removed={} errors={}",
                                stats.indexed, stats.skipped, stats.removed, stats.errors
                            );
                            let _ = app_handle.emit("folders-updated", ());
                        }
                        Ok(Err(e)) => eprintln!("argos: schema reindex failed: {e}"),
                        Err(e) => eprintln!("argos: schema reindex join failed: {e}"),
                    }
                });
            } else {
                // Changes made while the process was closed are not in the watcher log.
                // Crawl in the background; unchanged files are skipped by size/mtime/hash.
                eprintln!("argos: startup sync — picking up changes made while closed");
                spawn_folder_sync(indexer.clone(), app.handle().clone());
                spawn_pdf_page_migration(indexer.clone());
            }

            spawn_periodic_folder_sync(indexer.clone(), app.handle().clone());
            crate::ocr::spawn(app.handle().clone());
            crate::routines::spawn_scheduler(app.handle().clone());
            crate::routines::badge::refresh_from_db(app.handle());

            // Periodic Outlook mail sync (dedicated interval; 0 = manual only).
            {
                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        let state = app_handle.state::<Arc<AppState>>();
                        let (mail_on, mail_interval, cal_on, cal_interval, cw_on, cw_interval) = {
                            let s = state.settings.read();
                            (
                                s.mail_enabled,
                                s.mail_sync_interval_secs,
                                s.calendar_enabled,
                                s.calendar_sync_interval_secs,
                                s.chatwork_enabled,
                                s.chatwork_sync_interval_mins.saturating_mul(60),
                            )
                        };
                        let mail_due = sync_due(
                            mail_on,
                            mail_interval,
                            &state.settings.read().mail_last_sync_at,
                        );
                        let cal_due = sync_due(
                            cal_on,
                            cal_interval,
                            &state.settings.read().calendar_last_sync_at,
                        );
                        if mail_due {
                            let mail = state.mail.clone();
                            let app2 = app_handle.clone();
                            let _ = tauri::async_runtime::spawn_blocking(move || {
                                mail.sync_all(false, move |p| {
                                    let _ = app2.emit("mail-sync-progress", &p);
                                })
                            })
                            .await;
                        }
                        if cal_due {
                            let st = (*app_handle.state::<Arc<AppState>>()).clone();
                            let app2 = app_handle.clone();
                            let _ = tauri::async_runtime::spawn_blocking(move || {
                                let Some(_guard) = st.calendar_sync.try_lock() else {
                                    return;
                                };
                                let _ = crate::mail::ical::sync_calendar_sources(
                                    &st.db,
                                    &st.mail,
                                    false,
                                    move |p| {
                                        let _ = app2.emit("calendar-sync-progress", &p);
                                    },
                                );
                            })
                            .await;
                        }
                        let cw_due = sync_due(
                            cw_on,
                            cw_interval,
                            &state.settings.read().chatwork_last_sync_at,
                        );
                        if cw_due {
                            let cw = state.chatwork.clone();
                            let app2 = app_handle.clone();
                            let _ = tauri::async_runtime::spawn_blocking(move || {
                                let _ = cw.sync_all(move |p| {
                                    let _ = app2.emit("chatwork-sync-progress", &p);
                                });
                            })
                            .await;
                        }
                        if mail_due || cal_due || cw_due {
                            let state = app_handle.state::<Arc<AppState>>();
                            let refreshed = state.db.load_settings();
                            *state.settings.write() = refreshed;
                        }
                    }
                });
            }

            // User double-clicked the Start Menu / desktop shortcut: show settings.
            // Windows logon autostart stays in the tray unless a second instance asked
            // to open settings while this process was still starting.
            if !launched_via_autostart() {
                OPEN_SETTINGS.store(true, Ordering::SeqCst);
            }
            if app.state::<Arc<AppState>>().settings.read().autostart {
                use tauri_plugin_autostart::ManagerExt;
                let _ = app.autolaunch().enable();
            }
            SETUP_DONE.store(true, Ordering::SeqCst);
            if OPEN_SETTINGS.load(Ordering::SeqCst) {
                show_main(app.handle());
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::windows_user_name,
            commands::get_settings,
            commands::is_app_ready,
            commands::update_settings,
            commands::list_folders,
            commands::add_folder,
            commands::update_folder_public_path,
            commands::update_folder_path,
            commands::remove_folder,
            commands::set_folder_share_remote,
            commands::list_exclude_paths,
            commands::add_exclude_path,
            commands::remove_exclude_path,
            commands::list_search_words,
            commands::add_search_word,
            commands::update_search_word,
            commands::remove_search_word,
            commands::clear_search_words,
            commands::import_search_words,
            commands::search_query,
            commands::search_path_matches,
            commands::preview_file,
            commands::office_layout_preview,
            commands::read_indexed_markdown,
            commands::pdf_preview_info,
            commands::pdf_preview_page,
            commands::pdf_preview_close,
            ocr::api::ocr_status,
            ocr::api::ocr_pause,
            ocr::api::ocr_resume,
            ocr::api::ocr_set_engine,
            ocr::api::ocr_download,
            ocr::api::ocr_check_runtime,
            ocr::api::ocr_page_marks,
            commands::register_indexed_html_preview,
            commands::list_search_scopes,
            commands::push_recent_search_scope,
            commands::list_search_history_terms,
            commands::record_search_query,
            commands::clear_search_term_history,
            commands::suggest_search_terms,
            commands::hide_popup,
            commands::open_hit,
            commands::open_containing_folder,
            commands::get_preview,
            commands::read_text_file,
            commands::write_text_file,
            commands::test_remote_connection,
            commands::test_searxng_connection,
            commands::open_web_url,
            commands::get_lan_ip_hint,
            commands::show_settings_window,
            commands::run_reindex,
            commands::run_reindex_folder,
            commands::set_popup_dragging,
            commands::mail_detect_outlook,
            commands::mail_outlook_running,
            commands::mail_list_folders,
            commands::mail_refresh_folder_catalog,
            commands::mail_set_selected_folders,
            commands::mail_list_selected_folder_names,
            commands::mail_run_sync,
            commands::mail_indexed_count,
            commands::chatwork_has_token,
            commands::chatwork_set_token,
            commands::chatwork_clear_token,
            commands::chatwork_test_connection,
            commands::chatwork_list_rooms,
            commands::chatwork_refresh_room_catalog,
            commands::chatwork_set_selected_rooms,
            commands::chatwork_run_sync,
            commands::chatwork_indexed_count,
            commands::calendar_list_folders,
            commands::calendar_refresh_folder_catalog,
            commands::calendar_set_selected_folders,
            commands::calendar_run_sync,
            commands::calendar_event_count,
            commands::calendar_related,
            commands::show_notes_window,
            commands::show_popup_window,
            commands::show_preview_window,
            commands::get_preview_target,
            commands::hide_preview_window,
            commands::list_notes,
            commands::search_notes,
            commands::create_note,
            commands::rename_note,
            commands::delete_note,
            commands::get_active_note,
            commands::set_active_note,
            commands::list_note_versions,
            commands::note_version_diff,
            commands::revert_note_to_version,
            commands::keep_unsaved_note_memo,
            commands::update_note_memo,
            commands::append_note_memo,
            commands::undo_append_note_memo,
            commands::set_note_view_mode,
            commands::list_note_items,
            commands::keep_to_note,
            commands::keep_path_matches,
            commands::remove_note_item,
            commands::update_note_item_memo,
            commands::reorder_note_items,
            commands::reorder_notes,
            llm::commands::show_chat_window,
            commands::consume_chat_shortcut_focus,
            llm::commands::llm_list_threads,
            llm::commands::llm_search_threads,
            llm::commands::llm_create_thread,
            llm::commands::llm_rename_thread,
            llm::commands::llm_set_thread_scope,
            llm::commands::llm_set_thread_search,
            llm::commands::llm_set_thread_note,
            llm::commands::summarize_chat_to_note,
            llm::commands::get_note_review,
            llm::commands::ack_note_review,
            llm::commands::revert_note_review,
            llm::commands::keep_note_hunk,
            llm::commands::revert_note_hunk,
            llm::commands::llm_delete_thread,
            llm::commands::llm_reorder_threads,
            llm::commands::llm_get_active_thread,
            llm::commands::llm_set_active_thread,
            llm::commands::llm_list_messages,
            llm::commands::llm_list_sources,
            llm::commands::llm_context_meter,
            llm::commands::llm_file_grain_meter,
            llm::commands::llm_attach_sources,
            llm::commands::llm_attach_files,
            llm::commands::llm_attach_pasted_image,
            llm::commands::llm_retry_ocr,
            llm::commands::llm_source_image,
            llm::commands::llm_image_source_group,
            llm::commands::llm_save_source_transcript,
            llm::commands::llm_attached_file_path,
            llm::commands::llm_remove_source,
            llm::commands::llm_preview_source_file,
            llm::commands::llm_set_source_grain,
            llm::commands::llm_send,
            llm::commands::llm_steer,
            llm::commands::open_output_file,
            llm::commands::open_output_folder,
            llm::commands::output_office_layout_preview,
            llm::commands::output_pdf_preview_info,
            llm::commands::output_pdf_preview_page,
            llm::commands::output_image_preview,
            llm::commands::llm_cancel,
            llm::commands::confirm_chat_setting,
            llm::commands::llm_test_connection,
            llm::commands::llm_thinking_budget,
            llm::commands::llm_active_model,
            llm::commands::llm_model_choices,
            llm::commands::llm_select_model,
            llm::commands::llm_select_subagent_model,
            llm::commands::llm_clear_subagent,
            llm::commands::llm_list_models,
            notices::read_bundled_notice,
            routines::commands::show_routines_window,
            routines::commands::routine_list,
            routines::commands::routine_pending_count,
            routines::commands::routine_pending_runs,
            routines::commands::routine_request_focus,
            routines::commands::routine_take_focus,
            routines::commands::routine_create,
            routines::commands::routine_update,
            routines::commands::routine_set_enabled,
            routines::commands::routine_delete,
            routines::commands::routine_run_now,
            routines::commands::routine_running_id,
            routines::commands::routine_running_progress,
            routines::commands::routine_cancel_running,
            routines::commands::routine_list_runs,
            routines::commands::routine_open_run,
            chat::commands::chat_unread_snapshot,
            chat::commands::chat_report_viewport,
            chat::commands::chat_clear_unread_thread,
        ])
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("error while running Argos: {e}");
        });
}

fn setup_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let show_settings = MenuItem::with_id(app, "settings", "設定を開く", true, None::<&str>)?;
    let search_item = MenuItem::with_id(app, "search", "検索を開く", true, None::<&str>)?;
    let notes_item = MenuItem::with_id(app, "notes", "ノートを開く", true, None::<&str>)?;
    let chat_item = MenuItem::with_id(app, "chat", "チャットを開く", true, None::<&str>)?;
    let routines_item = MenuItem::with_id(app, "routines", "行動予定を開く", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "終了", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &show_settings,
            &search_item,
            &notes_item,
            &chat_item,
            &routines_item,
            &quit,
        ],
    )?;

    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or("default window icon missing")?;
    let _tray = TrayIconBuilder::new()
        .icon(icon)
        .menu(&menu)
        .tooltip("Argos")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "settings" => {
                show_main(app);
            }
            "search" => {
                let _ = show_popup(app);
            }
            "notes" => {
                show_notes(app);
            }
            "chat" => {
                show_chat(app);
            }
            "routines" => {
                show_routines(app);
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

fn attach_main_window_handlers(window: &WebviewWindow) {
    let handle = window.clone();
    window.clone().on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = handle.hide() {
                eprintln!("argos: hide main window failed: {e}");
            }
        }
    });
}

fn attach_popup_window_handlers(window: &WebviewWindow) {
    let handle = window.clone();
    window.clone().on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = handle.hide() {
                eprintln!("argos: hide popup window failed: {e}");
            }
        }
    });
}

fn attach_notes_window_handlers(window: &WebviewWindow) {
    let handle = window.clone();
    window.clone().on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = handle.hide() {
                eprintln!("argos: hide notes window failed: {e}");
            }
        }
    });
}

fn attach_chat_window_handlers(window: &WebviewWindow) {
    let handle = window.clone();
    window.clone().on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = handle.hide() {
                eprintln!("argos: hide chat window failed: {e}");
            }
        }
    });
}

fn attach_preview_window_handlers(window: &WebviewWindow) {
    let handle = window.clone();
    window.clone().on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = handle.hide() {
                eprintln!("argos: hide preview window failed: {e}");
            }
        }
    });
}

fn attach_routines_window_handlers(window: &WebviewWindow) {
    let handle = window.clone();
    window.clone().on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = handle.hide() {
                eprintln!("argos: hide routines window failed: {e}");
            }
        }
    });
}

fn create_routines_window(app: &AppHandle) -> Option<WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "routines")?;
    let window = WebviewWindowBuilder::from_config(app, config)
        .ok()?
        .build()
        .map_err(|e| {
            eprintln!("argos: failed to recreate routines window: {e}");
            e
        })
        .ok()?;
    attach_routines_window_handlers(&window);
    Some(window)
}

fn ensure_routines_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("routines") {
        return Some(w);
    }
    eprintln!("argos: routines window missing; recreating");
    create_routines_window(app)
}

pub fn show_routines(app: &AppHandle) {
    let Some(w) = ensure_routines_window(app) else {
        eprintln!("argos: routines window unavailable");
        return;
    };
    if let Err(e) = w.unminimize() {
        eprintln!("argos: unminimize routines window failed: {e}");
    }
    if let Err(e) = w.show() {
        eprintln!("argos: show routines window failed: {e}");
    }
    if let Err(e) = w.set_focus() {
        eprintln!("argos: focus routines window failed: {e}");
    }
    crate::routines::badge::refresh_from_db(app);
}

fn create_notes_window(app: &AppHandle) -> Option<WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "notes")?;
    let window = WebviewWindowBuilder::from_config(app, config)
        .ok()?
        .build()
        .map_err(|e| {
            eprintln!("argos: failed to recreate notes window: {e}");
            e
        })
        .ok()?;
    attach_notes_window_handlers(&window);
    Some(window)
}

fn ensure_notes_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("notes") {
        return Some(w);
    }
    eprintln!("argos: notes window missing; recreating");
    create_notes_window(app)
}

pub fn notes_window_visible<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.get_webview_window("notes")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

pub fn show_notes(app: &AppHandle) {
    let Some(w) = ensure_notes_window(app) else {
        eprintln!("argos: notes window unavailable");
        return;
    };
    if let Err(e) = w.unminimize() {
        eprintln!("argos: unminimize notes window failed: {e}");
    }
    if let Err(e) = w.show() {
        eprintln!("argos: show notes window failed: {e}");
    }
    if let Err(e) = w.set_focus() {
        eprintln!("argos: focus notes window failed: {e}");
    }
    crate::routines::badge::refresh_from_db(app);
}

fn create_chat_window(app: &AppHandle) -> Option<WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "chat")?;
    let window = WebviewWindowBuilder::from_config(app, config)
        .ok()?
        .build()
        .map_err(|e| {
            eprintln!("argos: failed to recreate chat window: {e}");
            e
        })
        .ok()?;
    attach_chat_window_handlers(&window);
    Some(window)
}

fn ensure_chat_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("chat") {
        return Some(w);
    }
    eprintln!("argos: chat window missing; recreating");
    create_chat_window(app)
}

pub fn show_chat(app: &AppHandle) {
    let Some(w) = ensure_chat_window(app) else {
        eprintln!("argos: chat window unavailable");
        return;
    };
    if let Err(e) = w.unminimize() {
        eprintln!("argos: unminimize chat window failed: {e}");
    }
    if let Err(e) = w.show() {
        eprintln!("argos: show chat window failed: {e}");
    }
    if let Err(e) = w.set_focus() {
        eprintln!("argos: focus chat window failed: {e}");
    }
    if let Err(e) = app.emit_to("chat", "chat-window-shown", ()) {
        eprintln!("argos: emit chat-window-shown failed: {e}");
    }
    crate::routines::badge::refresh_from_db(app);
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatShortcutOpen {
    thread_id: String,
}

/// Bring the chat window forward and open the last-used conversation.
/// Same show / unminimize / focus path as the other global shortcuts.
fn open_chat_from_shortcut(app: &AppHandle) {
    let thread_id = match app.try_state::<Arc<AppState>>() {
        Some(state) => match state.db.prepare_last_used_chat() {
            Ok((thread, _)) => thread.id,
            Err(e) => {
                eprintln!("argos: prepare chat shortcut failed: {e}");
                String::new()
            }
        },
        None => String::new(),
    };
    CHAT_SHORTCUT_FOCUS.store(true, Ordering::SeqCst);
    show_chat(app);
    if let Err(e) = app.emit_to("chat", "chat-shortcut-open", ChatShortcutOpen { thread_id }) {
        eprintln!("argos: emit chat-shortcut-open failed: {e}");
    }
}

pub(crate) fn take_chat_shortcut_focus() -> bool {
    CHAT_SHORTCUT_FOCUS.swap(false, Ordering::SeqCst)
}

fn create_preview_window(app: &AppHandle) -> Option<WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "preview")?;
    let window = WebviewWindowBuilder::from_config(app, config)
        .ok()?
        .build()
        .map_err(|e| {
            eprintln!("argos: failed to recreate preview window: {e}");
            e
        })
        .ok()?;
    attach_preview_window_handlers(&window);
    Some(window)
}

fn ensure_preview_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("preview") {
        return Some(w);
    }
    eprintln!("argos: preview window missing; recreating");
    create_preview_window(app)
}

fn preview_window_title(target: &crate::state::PreviewTarget) -> String {
    let title = target.title.as_deref().unwrap_or("").trim();
    if !title.is_empty() {
        return title.to_string();
    }
    std::path::Path::new(&target.path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("プレビュー")
        .to_string()
}

pub fn show_preview(app: &AppHandle) {
    let Some(w) = ensure_preview_window(app) else {
        eprintln!("argos: preview window unavailable");
        return;
    };
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        if let Some(target) = state.preview_target.read().clone() {
            let title = preview_window_title(&target);
            if let Err(e) = w.set_title(&title) {
                eprintln!("argos: set preview title failed: {e}");
            }
            if let Err(e) = app.emit("preview-target", &target) {
                eprintln!("argos: emit preview-target failed: {e}");
            }
        }
    }
    if let Err(e) = w.unminimize() {
        eprintln!("argos: unminimize preview window failed: {e}");
    }
    if let Err(e) = w.show() {
        eprintln!("argos: show preview window failed: {e}");
    }
    if let Err(e) = w.set_focus() {
        eprintln!("argos: focus preview window failed: {e}");
    }
    crate::routines::badge::refresh_from_db(app);
}

pub fn hide_preview_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("preview") {
        let _ = w.hide();
    }
}

pub fn register_app_shortcuts(
    app: &AppHandle,
    search: &str,
    notes: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // Drop previous combos, then register search, notes, and the fixed chat key.
    // Chat registration failing is announced on its own and does not fail search.
    let _ = app.global_shortcut().unregister_all();
    let search_parsed = parse_shortcut(search)
        .unwrap_or_else(|| Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyA));
    let search_result = app.global_shortcut().register(search_parsed);
    let search_ok = search_result.is_ok();
    let mut notes_ok = false;
    let mut notes_held: Option<Shortcut> = None;
    if let Some(notes_parsed) = parse_shortcut(notes) {
        if notes_parsed == search_parsed {
            notes_ok = search_ok;
            if search_ok {
                notes_held = Some(notes_parsed);
            }
        } else {
            match app.global_shortcut().register(notes_parsed) {
                Ok(()) => {
                    notes_ok = true;
                    notes_held = Some(notes_parsed);
                }
                Err(e) => eprintln!("argos: notes shortcut register failed: {e}"),
            }
        }
    }
    if !try_register_chat_shortcut(
        app,
        search_ok,
        &search_parsed,
        notes_ok,
        notes_held.as_ref(),
    ) {
        notify_chat_shortcut_unavailable(app);
    }
    search_result?;
    Ok(())
}

fn try_register_chat_shortcut(
    app: &AppHandle,
    search_ok: bool,
    search: &Shortcut,
    notes_ok: bool,
    notes: Option<&Shortcut>,
) -> bool {
    if chat_key_already_held(search_ok, search, notes_ok, notes) {
        return true;
    }
    match app.global_shortcut().register(chat_shortcut()) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("argos: chat shortcut register failed: {e}");
            false
        }
    }
}

/// True when Ctrl+Alt+C is the search or notes key that was just registered.
/// A failed registration does not count: the chat key must still be tried.
fn chat_key_already_held(
    search_ok: bool,
    search: &Shortcut,
    notes_ok: bool,
    notes: Option<&Shortcut>,
) -> bool {
    let chat = chat_shortcut();
    (search_ok && search == &chat) || (notes_ok && notes.is_some_and(|sc| sc == &chat))
}

fn chat_shortcut() -> Shortcut {
    parse_shortcut(CHAT_SHORTCUT)
        .unwrap_or_else(|| Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyC))
}

fn chat_shortcut_unavailable_message() -> &'static str {
    "Ctrl+Alt+C を登録できませんでした。ほかのアプリがこのキーを使っている可能性があります。アプリ自体はそのまま使えます。"
}

fn notify_chat_shortcut_unavailable(app: &AppHandle) {
    let mut dialog = app
        .dialog()
        .message(chat_shortcut_unavailable_message())
        .title("Argos")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::Ok);
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            dialog = dialog.parent(&window);
        }
    }
    dialog.show(|_| {});
}

fn create_main_window(app: &AppHandle) -> Option<WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")?;
    let window = WebviewWindowBuilder::from_config(app, config)
        .ok()?
        .build()
        .map_err(|e| {
            eprintln!("argos: failed to recreate main window: {e}");
            e
        })
        .ok()?;
    attach_main_window_handlers(&window);
    Some(window)
}

fn ensure_main_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("main") {
        return Some(w);
    }
    eprintln!("argos: main window missing; recreating");
    create_main_window(app)
}

pub fn show_main(app: &AppHandle) {
    let Some(w) = ensure_main_window(app) else {
        eprintln!("argos: settings window unavailable");
        return;
    };
    if let Err(e) = w.unminimize() {
        eprintln!("argos: unminimize main window failed: {e}");
    }
    if let Err(e) = w.show() {
        eprintln!("argos: show main window failed: {e}");
    }
    if let Err(e) = w.set_focus() {
        eprintln!("argos: focus main window failed: {e}");
    }
    crate::routines::badge::refresh_from_db(app);
}

pub fn show_popup(app: &AppHandle) -> Option<WebviewWindow> {
    let w = ensure_popup_window(app)?;
    // Keep user-dragged position / resized size while the popup stays open
    let visible = w.is_visible().unwrap_or(false);
    if !visible {
        apply_popup_initial_size(app, &w);
        apply_popup_initial_position(app, &w);
    }
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
    crate::routines::badge::refresh_from_db(app);
    Some(w)
}

fn create_popup_window(app: &AppHandle) -> Option<WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "popup")?;
    let window = WebviewWindowBuilder::from_config(app, config)
        .ok()?
        .build()
        .map_err(|e| {
            eprintln!("argos: failed to recreate popup window: {e}");
            e
        })
        .ok()?;
    attach_popup_window_handlers(&window);
    Some(window)
}

fn ensure_popup_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("popup") {
        return Some(w);
    }
    eprintln!("argos: popup window missing; recreating");
    create_popup_window(app)
}

pub fn apply_popup_initial_size(app: &AppHandle, w: &WebviewWindow) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let (width, height) = {
        let s = state.settings.read();
        (s.popup_width.max(320), s.popup_height.max(280))
    };
    let _ = w.set_size(LogicalSize::new(width as f64, height as f64));
}

pub fn apply_popup_initial_position(app: &AppHandle, w: &WebviewWindow) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let position = state.settings.read().popup_position.clone();
    if position == "center" {
        let _ = w.center();
        return;
    }

    let monitor = w
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| w.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        let _ = w.center();
        return;
    };

    let work = monitor.work_area();
    let Ok(size) = w.outer_size() else {
        let _ = w.center();
        return;
    };
    let margin = (20.0 * monitor.scale_factor()).round() as i32;
    let y = work.position.y + ((work.size.height as i32 - size.height as i32) / 2).max(margin);
    let x = if position == "left" {
        work.position.x + margin
    } else {
        // right
        work.position.x + work.size.width as i32 - size.width as i32 - margin
    };
    let _ = w.set_position(PhysicalPosition::new(x, y));
}

pub fn hide_popup_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("popup") {
        let _ = w.hide();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutAction {
    Search,
    Notes,
    Chat,
}

/// Search wins when the same key is also notes or chat. Notes wins over chat.
/// Anything else that is Ctrl+Alt+C opens chat. Other keys stay on search.
fn shortcut_action(pressed: &Shortcut, search: &str, notes: &str) -> ShortcutAction {
    let is_search = parse_shortcut(search).is_some_and(|sc| &sc == pressed);
    let is_notes = parse_shortcut(notes).is_some_and(|sc| &sc == pressed);
    if is_search {
        return ShortcutAction::Search;
    }
    if is_notes {
        return ShortcutAction::Notes;
    }
    if &chat_shortcut() == pressed {
        return ShortcutAction::Chat;
    }
    ShortcutAction::Search
}

fn parse_shortcut(s: &str) -> Option<Shortcut> {
    let lower = s.to_lowercase();
    let mut mods = Modifiers::empty();
    if lower.contains("ctrl") || lower.contains("control") {
        mods |= Modifiers::CONTROL;
    }
    if lower.contains("shift") {
        mods |= Modifiers::SHIFT;
    }
    if lower.contains("alt") {
        mods |= Modifiers::ALT;
    }
    if lower.contains("super") || lower.contains("meta") || lower.contains("win") {
        mods |= Modifiers::SUPER;
    }
    if mods.is_empty() {
        return None;
    }
    let key = lower
        .split('+')
        .map(str::trim)
        .filter(|p| {
            !matches!(
                *p,
                "ctrl" | "control" | "shift" | "alt" | "super" | "meta" | "win" | "windows" | ""
            )
        })
        .next_back()?;
    let code = match key {
        "space" => Code::Space,
        "q" => Code::KeyQ,
        "w" => Code::KeyW,
        "e" => Code::KeyE,
        "a" => Code::KeyA,
        "s" => Code::KeyS,
        "d" => Code::KeyD,
        "z" => Code::KeyZ,
        "x" => Code::KeyX,
        "c" => Code::KeyC,
        "f" => Code::KeyF,
        "g" => Code::KeyG,
        "r" => Code::KeyR,
        "t" => Code::KeyT,
        "b" => Code::KeyB,
        "v" => Code::KeyV,
        "n" => Code::KeyN,
        "m" => Code::KeyM,
        "h" => Code::KeyH,
        "j" => Code::KeyJ,
        "k" => Code::KeyK,
        "l" => Code::KeyL,
        "y" => Code::KeyY,
        "u" => Code::KeyU,
        "i" => Code::KeyI,
        "o" => Code::KeyO,
        "p" => Code::KeyP,
        _ => return None,
    };
    Some(Shortcut::new(Some(mods), code))
}

#[cfg(test)]
mod startup_tests {
    use super::{
        args_indicate_autostart, chat_key_already_held, chat_shortcut,
        chat_shortcut_unavailable_message, parse_shortcut, shortcut_action, ShortcutAction,
    };

    #[test]
    fn autostart_flag_is_detected() {
        assert!(args_indicate_autostart(["argos.exe", "--autostart"]));
        assert!(!args_indicate_autostart(["argos.exe"]));
        assert!(!args_indicate_autostart(["argos.exe", "--foo"]));
    }

    #[test]
    fn ctrl_alt_c_opens_chat_and_leaves_search_and_notes_alone() {
        let search = parse_shortcut("Ctrl+Alt+A").unwrap();
        let notes = parse_shortcut("Ctrl+Alt+N").unwrap();
        let chat = parse_shortcut("Ctrl+Alt+C").unwrap();
        assert_eq!(chat, chat_shortcut());
        assert_eq!(
            shortcut_action(&search, "Ctrl+Alt+A", "Ctrl+Alt+N"),
            ShortcutAction::Search
        );
        assert_eq!(
            shortcut_action(&notes, "Ctrl+Alt+A", "Ctrl+Alt+N"),
            ShortcutAction::Notes
        );
        assert_eq!(
            shortcut_action(&chat, "Ctrl+Alt+A", "Ctrl+Alt+N"),
            ShortcutAction::Chat
        );
        let other = parse_shortcut("Ctrl+Alt+B").unwrap();
        assert_eq!(
            shortcut_action(&other, "Ctrl+Alt+A", "Ctrl+Alt+N"),
            ShortcutAction::Search
        );
    }

    #[test]
    fn configured_search_or_notes_key_wins_over_chat() {
        let chat = chat_shortcut();
        assert_eq!(
            shortcut_action(&chat, "Ctrl+Alt+C", "Ctrl+Alt+N"),
            ShortcutAction::Search
        );
        assert_eq!(
            shortcut_action(&chat, "Ctrl+Alt+A", "Ctrl+Alt+C"),
            ShortcutAction::Notes
        );
    }

    #[test]
    fn chat_key_is_registered_unless_search_or_notes_already_holds_it() {
        let search = parse_shortcut("Ctrl+Alt+A").unwrap();
        let notes = parse_shortcut("Ctrl+Alt+N").unwrap();
        let chat = chat_shortcut();
        assert!(!chat_key_already_held(true, &search, true, Some(&notes)));
        assert!(chat_key_already_held(true, &chat, false, None));
        assert!(chat_key_already_held(false, &search, true, Some(&chat)));
        // A failed notes registration must not suppress the chat attempt.
        assert!(!chat_key_already_held(false, &search, false, Some(&chat)));
    }

    #[test]
    fn chat_shortcut_failure_notice_names_the_key() {
        let message = chat_shortcut_unavailable_message();
        assert!(message.contains("Ctrl+Alt+C"));
        assert!(message.contains("登録できませんでした"));
    }
}
