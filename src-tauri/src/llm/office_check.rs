//! After `create_docx`, `create_xlsx`, or `edit_office` saves a file, render the
//! same page images as before and hand them to the chat model in this conversation.
//!
//! The tool result stays text. Pixels follow the whole tool batch in one user
//! message, because local OpenAI-compatible servers reject image parts on
//! `role: tool` and reject a user message between tool results. The chat model's
//! thinking is the normal chat setting. Further edits are ordinary `edit_office`
//! calls, bounded by the chat tool-round limit.
//!
//! Caps, unchanged:
//! - 2 pages, print order. Page 1 long edge 768 px, later pages 512 px
//! - 96 KiB per JPEG, 160 KiB across the images that are sent
//!
//! The image bytes are not written into the transcript. A later turn reloads text
//! only, the same way `look_image` keeps the reply and drops the pixels.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::llm::context::{ChatImage, ChatTurn, PAGE_IMAGE_PREFIX};
use crate::llm::create_office::{self, SavedOfficeFile};
use crate::llm::http_error::{self, VISION_UNSUPPORTED_ERROR};
use crate::llm::office_raster::{self, RasterCaps, RenderedPages};
use crate::state::AppState;

pub const MAX_CHECK_PAGES: usize = 2;
pub const FIRST_EDGE_PX: u32 = 768;
pub const LATER_EDGE_PX: u32 = 512;
pub const MAX_JPEG_BYTES: u64 = 96 * 1024;
pub const MAX_TOTAL_JPEG_BYTES: usize = 160 * 1024;

const MARKER: &str = "[[argos-office]]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficeTarget {
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct PagePlan {
    pub tool_note: Option<String>,
    pub turn: Option<ChatTurn>,
    pub cancelled: bool,
}

impl PagePlan {
    fn skip() -> Self {
        Self {
            tool_note: None,
            turn: None,
            cancelled: false,
        }
    }

    fn cancelled() -> Self {
        Self {
            tool_note: None,
            turn: None,
            cancelled: true,
        }
    }
}

/// `enabled` is the settings switch, already false when this turn knows the
/// model cannot read images. Rendering runs only when this returns true.
pub fn renders_pages(enabled: bool) -> bool {
    enabled
}

pub fn output_target(
    tool: &str,
    saved: Option<&SavedOfficeFile>,
    content: &str,
) -> Option<OfficeTarget> {
    match tool {
        "create_docx" | "create_xlsx" => saved.and_then(target_from_saved),
        "edit_office" => marker_file(content).map(|(kind, name)| OfficeTarget { kind, name }),
        _ => None,
    }
}

fn target_from_saved(file: &SavedOfficeFile) -> Option<OfficeTarget> {
    if file.kind != "docx" && file.kind != "xlsx" {
        return None;
    }
    if !is_bare_office_name(&file.name) {
        return None;
    }
    Some(OfficeTarget {
        kind: file.kind.clone(),
        name: file.name.clone(),
    })
}

pub fn marker_file(content: &str) -> Option<(String, String)> {
    for line in content.lines() {
        let Some(rest) = line.trim().strip_prefix(MARKER) else {
            continue;
        };
        let rest = rest.trim_start_matches(['\t', ' ']);
        let mut parts = rest.split('\t');
        let kind = parts.next().unwrap_or("").trim();
        let name = parts.next().unwrap_or("").trim();
        if (kind == "docx" || kind == "xlsx") && is_bare_office_name(name) {
            return Some((kind.to_string(), name.to_string()));
        }
    }
    None
}

fn is_bare_office_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
        || name.contains("..")
        || name.chars().any(|ch| ch.is_control())
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".docx") || lower.ends_with(".xlsx")
}

/// How many leading page images to send. Always keeps one page when any exist.
pub fn select_page_count(jpeg_lens: &[usize], max_pages: usize, max_total: usize) -> usize {
    let mut count = jpeg_lens.len().min(max_pages);
    while count > 1 && jpeg_lens.iter().take(count).sum::<usize>() > max_total {
        count -= 1;
    }
    count
}

/// The next chat call failed because of the page images. Drop them and retry
/// the same conversation as text, instead of failing the whole turn.
pub fn chat_rejected_page_images(err: &str) -> bool {
    err == VISION_UNSUPPORTED_ERROR || http_error::is_context_too_long_error(err)
}

/// Drop page-image turns already queued on this send. Returns false when there
/// is nothing left to remove, so the caller does not retry forever.
/// Models that cannot take images then see the tool text alone.
pub fn release_page_images(turns: &mut Vec<ChatTurn>) -> bool {
    let before = turns.len();
    turns.retain(|turn| turn.images.is_empty());
    before != turns.len()
}

/// Page pixels are not stored. A later send rebuilds turns from the transcript,
/// which has no image column, matching `look_image`.
pub fn store_with_transcript(turn: &ChatTurn) -> bool {
    turn.images.is_empty() && !turn.content.trim().starts_with(PAGE_IMAGE_PREFIX)
}

pub fn with_page_note(content: &str, note: Option<&str>) -> String {
    let Some(note) = note.map(str::trim).filter(|note| !note.is_empty()) else {
        return content.to_string();
    };
    if content.trim().is_empty() {
        note.to_string()
    } else {
        format!("{note}\n{content}")
    }
}

pub fn queue_page_turn(queue: &mut Vec<ChatTurn>, plan: &PagePlan) {
    if let Some(turn) = &plan.turn {
        queue.push(turn.clone());
    }
}

/// One user message after the whole tool batch. Image parts stay off `role: tool`,
/// and a user message is not inserted between tool results.
pub fn flush_page_turns(turns: &mut Vec<ChatTurn>, queue: Vec<ChatTurn>) {
    let queued: Vec<ChatTurn> = queue
        .into_iter()
        .filter(|turn| !turn.images.is_empty())
        .collect();
    match queued.len() {
        0 => {}
        1 => turns.extend(queued),
        _ => {
            let mut text = String::new();
            let mut images = Vec::new();
            for (index, turn) in queued.into_iter().enumerate() {
                if index > 0 {
                    text.push('\n');
                }
                text.push_str(turn.content.trim());
                images.extend(turn.images);
            }
            let mut merged = ChatTurn::text("user", text);
            merged.images = images;
            turns.push(merged);
        }
    }
}

/// `rendered` is `None` when the switch is off: nothing is rasterized.
pub fn plan_pages_for(
    enabled: bool,
    kind: &str,
    filename: &str,
    rendered: Option<Result<RenderedPages, office_raster::RenderFail>>,
) -> PagePlan {
    if !renders_pages(enabled) {
        return PagePlan::skip();
    }
    let pages = match rendered {
        Some(Ok(pages)) => pages,
        Some(Err(fail)) => return failed(fail),
        None => return failed(office_raster::RenderFail::Unavailable),
    };
    let shown = select_page_count(
        &pages
            .jpegs
            .iter()
            .map(|jpeg| jpeg.len())
            .collect::<Vec<_>>(),
        MAX_CHECK_PAGES,
        MAX_TOTAL_JPEG_BYTES,
    );
    if shown == 0 {
        return failed(office_raster::RenderFail::Unavailable);
    }
    let jpegs: Vec<Vec<u8>> = pages.jpegs.into_iter().take(shown).collect();
    let total = pages.total_pages.max(shown as u32);
    ready(kind, filename, shown as u32, total, jpegs)
}

fn ready(kind: &str, filename: &str, shown: u32, total: u32, jpegs: Vec<Vec<u8>>) -> PagePlan {
    let mut turn = ChatTurn::text("user", page_image_text(kind, filename, shown, total));
    turn.images = jpegs
        .into_iter()
        .map(|bytes| ChatImage {
            mime: "image/jpeg".into(),
            bytes,
        })
        .collect();
    PagePlan {
        tool_note: None,
        turn: Some(turn),
        cancelled: false,
    }
}

fn failed(fail: office_raster::RenderFail) -> PagePlan {
    PagePlan {
        tool_note: Some(render_failure_line(fail)),
        turn: None,
        cancelled: false,
    }
}

pub fn page_image_text(kind: &str, filename: &str, shown: u32, total: u32) -> String {
    let name = display_name(filename);
    let what = if kind == "xlsx" { "Excel" } else { "Word" };
    let shown = shown.max(1);
    let total = total.max(shown);
    let pages = if shown < total {
        format!("添付しているのは先頭{shown}ページで、全{total}ページあります。")
    } else if shown == 1 {
        "添付しているのは1ページです。".to_string()
    } else {
        format!("添付しているのは{shown}ページです。")
    };
    format!(
        "{PAGE_IMAGE_PREFIX}{what}「{name}」です。{pages}この会話で利用者が頼んだ内容と見比べ、違うところがあれば edit_office で直してください。"
    )
}

fn render_failure_line(fail: office_raster::RenderFail) -> String {
    match fail {
        office_raster::RenderFail::Unavailable => {
            "ページ画像を作れなかったため、仕上がりの画像は添付していません。".into()
        }
        office_raster::RenderFail::TimedOut => {
            "ページ画像の作成が時間内に終わらなかったため、仕上がりの画像は添付していません。"
                .into()
        }
        office_raster::RenderFail::WordDown => {
            "Word を起動できないため、仕上がりの画像は添付していません。".into()
        }
        office_raster::RenderFail::ExcelDown => {
            "Excel を起動できないため、仕上がりの画像は添付していません。".into()
        }
        office_raster::RenderFail::Shared => {
            "Office が別の書類を開いているため、仕上がりの画像は添付していません。".into()
        }
        office_raster::RenderFail::LeftOpen => {
            "ページ画像の作成中に別の書類が開かれたため、仕上がりの画像は添付していません。".into()
        }
    }
}

fn display_name(name: &str) -> String {
    name.chars()
        .filter(|ch| !ch.is_control())
        .take(60)
        .collect()
}

pub async fn pages_for_saved(
    state: &AppState,
    target: &OfficeTarget,
    enabled: bool,
    cancel: &AtomicBool,
) -> PagePlan {
    if !renders_pages(enabled) {
        return PagePlan::skip();
    }
    if cancel.load(Ordering::SeqCst) {
        return PagePlan::cancelled();
    }
    if !office_raster::platform_can_render() {
        return plan_pages_for(
            true,
            &target.kind,
            &target.name,
            Some(Err(office_raster::RenderFail::Unavailable)),
        );
    }
    match await_render(state, &target.name, cancel).await {
        Wait::Cancelled => PagePlan::cancelled(),
        Wait::Failed(fail) => plan_pages_for(true, &target.kind, &target.name, Some(Err(fail))),
        Wait::Ready(pages) => plan_pages_for(true, &target.kind, &target.name, Some(Ok(pages))),
    }
}

enum Wait {
    Cancelled,
    Failed(office_raster::RenderFail),
    Ready(RenderedPages),
}

async fn await_render(state: &AppState, filename: &str, cancel: &AtomicBool) -> Wait {
    let path = match create_office::output_file_path(&state.data_dir, filename) {
        Ok(path) => create_office::strip_verbatim_prefix(&path),
        Err(_) => return Wait::Failed(office_raster::RenderFail::Unavailable),
    };
    let caps = RasterCaps {
        max_pages: MAX_CHECK_PAGES as u32,
        later_edge_px: LATER_EDGE_PX as f32,
        first_edge_px: FIRST_EDGE_PX as f32,
        max_jpeg_bytes: MAX_JPEG_BYTES,
    };
    let task = tokio::task::spawn_blocking(move || office_raster::render_office_pages(&path, caps));
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Wait::Cancelled;
        }
        if task.is_finished() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    if cancel.load(Ordering::SeqCst) {
        return Wait::Cancelled;
    }
    match task.await {
        Ok(Ok(pages)) if !pages.jpegs.is_empty() => Wait::Ready(pages),
        Ok(Err(fail)) => Wait::Failed(fail),
        _ => Wait::Failed(office_raster::RenderFail::Unavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::context::is_synthetic_user_turn;
    use crate::llm::http_error::{CONTEXT_TOO_LONG_ERROR, VISION_UNSUPPORTED_ERROR};

    fn pages(count: usize, each: usize, total: u32) -> RenderedPages {
        RenderedPages {
            jpegs: (0..count).map(|index| vec![index as u8; each]).collect(),
            total_pages: total,
        }
    }

    fn tool_turn(name: &str, content: &str) -> ChatTurn {
        let mut turn = ChatTurn::text("tool", content);
        turn.name = Some(name.into());
        turn.tool_call_id = Some("call-1".into());
        turn
    }

    fn assert_one_line(note: &str) {
        assert!(!note.contains('\n'), "{note}");
        assert!(!note.contains('\r'), "{note}");
        assert!(!note.contains('\\'), "{note}");
        assert!(!note.contains("Yoshida"), "{note}");
        assert!(!note.contains("吉田"), "{note}");
    }

    #[test]
    fn on_attaches_page_images_after_the_tool_result() {
        let plan = plan_pages_for(true, "docx", "報告.docx", Some(Ok(pages(2, 32, 2))));
        assert!(plan.tool_note.is_none());
        let turn = plan.turn.clone().expect("user image turn");
        assert_eq!(turn.role, "user");
        assert_eq!(turn.images.len(), 2);
        assert!(turn.images.iter().all(|image| image.mime == "image/jpeg"));
        assert!(turn.content.contains("報告.docx"), "{}", turn.content);
        assert!(
            turn.content.contains("利用者が頼んだ内容"),
            "{}",
            turn.content
        );
        assert!(turn.content.contains("edit_office"), "{}", turn.content);
        assert!(is_synthetic_user_turn(&turn.content));
        assert!(!turn.content.contains("ページ数:"), "{}", turn.content);
        assert!(!turn.content.contains("判定できない"), "{}", turn.content);

        let mut content = "保存しました。".to_string();
        content = with_page_note(&content, plan.tool_note.as_deref());
        let mut turns = vec![tool_turn("create_docx", &content)];
        let mut queued = Vec::new();
        queue_page_turn(&mut queued, &plan);
        flush_page_turns(&mut turns, queued);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].role, "tool");
        assert_eq!(turns[1].role, "user");
        assert!(turns[0].images.is_empty());
        assert_eq!(turns[1].images.len(), 2);

        let tool_msg = super::super::turn_to_message(&turns[0]).expect("tool");
        assert!(tool_msg["content"].is_string(), "{tool_msg}");
        assert!(!tool_msg.to_string().contains("image_url"), "{tool_msg}");

        let user_msg = super::super::turn_to_message(&turns[1]).expect("user");
        let parts = user_msg["content"].as_array().expect("image parts");
        assert_eq!(parts[0]["type"], "text");
        assert!(parts[0]["text"].as_str().unwrap().contains("報告.docx"));
        assert_eq!(
            parts
                .iter()
                .filter(|part| part["type"] == "image_url")
                .count(),
            2,
            "{user_msg}"
        );
        assert_eq!(
            user_msg
                .to_string()
                .matches("data:image/jpeg;base64,")
                .count(),
            2
        );

        let capped = plan_pages_for(true, "xlsx", "表.xlsx", Some(Ok(pages(3, 16, 5))));
        assert_eq!(capped.turn.expect("two pages").images.len(), 2);
        let dropped = plan_pages_for(true, "docx", "報告.docx", Some(Ok(pages(2, 100_000, 2))));
        assert_eq!(dropped.turn.expect("byte cap").images.len(), 1);

        let mut mixed = vec![
            tool_turn("create_docx", "保存しました。"),
            tool_turn("search_index", "出典"),
        ];
        let mut queued = Vec::new();
        queue_page_turn(&mut queued, &plan);
        flush_page_turns(&mut mixed, queued);
        assert_eq!(mixed[0].role, "tool");
        assert_eq!(mixed[1].role, "tool");
        assert_eq!(mixed[2].role, "user");
        assert!(!mixed[2].images.is_empty());

        let sheet = plan_pages_for(true, "xlsx", "表.xlsx", Some(Ok(pages(1, 8, 1))));
        let mut batch = vec![
            tool_turn("create_docx", "保存しました。"),
            tool_turn("create_xlsx", "保存しました。"),
        ];
        let mut queued = Vec::new();
        queue_page_turn(&mut queued, &plan);
        queue_page_turn(&mut queued, &sheet);
        flush_page_turns(&mut batch, queued);
        assert_eq!(
            batch
                .iter()
                .map(|turn| turn.role.as_str())
                .collect::<Vec<_>>(),
            vec!["tool", "tool", "user"]
        );
        assert_eq!(batch[2].images.len(), 3);
        assert!(
            batch[2].content.contains("報告.docx"),
            "{}",
            batch[2].content
        );
        assert!(batch[2].content.contains("表.xlsx"), "{}", batch[2].content);
    }

    #[test]
    fn off_attaches_nothing_and_does_not_use_rendered_pages() {
        assert!(!renders_pages(false));
        let plan = plan_pages_for(false, "docx", "報告.docx", Some(Ok(pages(2, 32, 2))));
        assert!(plan.tool_note.is_none());
        assert!(plan.turn.is_none());
        assert!(!plan.cancelled);
        let content = with_page_note("保存しました。", plan.tool_note.as_deref());
        assert_eq!(content, "保存しました。");
        let mut turns = vec![tool_turn("create_docx", &content)];
        let mut queued = Vec::new();
        queue_page_turn(&mut queued, &plan);
        flush_page_turns(&mut turns, queued);
        assert_eq!(turns.len(), 1);
        assert!(turns[0].images.is_empty());
        assert!(!turns.iter().any(|turn| turn.role == "user"));
    }

    #[test]
    fn render_failure_is_a_short_tool_note_without_images() {
        for fail in [
            office_raster::RenderFail::Unavailable,
            office_raster::RenderFail::TimedOut,
            office_raster::RenderFail::WordDown,
            office_raster::RenderFail::ExcelDown,
            office_raster::RenderFail::Shared,
            office_raster::RenderFail::LeftOpen,
        ] {
            let plan = plan_pages_for(true, "docx", "報告.docx", Some(Err(fail)));
            let note = plan.tool_note.clone().expect("failure line");
            assert_one_line(&note);
            assert!(note.contains("添付していません"), "{note}");
            assert!(plan.turn.is_none());
            let content = with_page_note("保存しました。", Some(&note));
            assert!(content.starts_with(&note), "{content}");
            assert!(content.contains("保存しました。"), "{content}");
            let mut turns = vec![tool_turn("create_docx", &content)];
            let mut queued = Vec::new();
            queue_page_turn(&mut queued, &plan);
            flush_page_turns(&mut turns, queued);
            assert_eq!(turns.len(), 1);
            assert!(turns[0].images.is_empty());
        }
        let empty = plan_pages_for(
            true,
            "docx",
            "報告.docx",
            Some(Ok(RenderedPages {
                jpegs: Vec::new(),
                total_pages: 0,
            })),
        );
        assert!(empty.turn.is_none());
        assert!(empty.tool_note.is_some());
    }

    #[test]
    fn edits_continue_through_the_chat_tool_round_limit() {
        let max_rounds = crate::llm::tools::max_tool_rounds(8);
        assert!(
            max_rounds > 2,
            "the chat limit is the only cap, got {max_rounds}"
        );
        let mut turns = vec![ChatTurn::text("user", "A4横で、見出しを大きく")];
        let mut rounds = 0usize;
        let mut edits = 0usize;
        let mut use_tools = true;
        while use_tools {
            if rounds >= max_rounds {
                use_tools = false;
                break;
            }
            let name = if rounds == 0 {
                "create_docx"
            } else {
                edits += 1;
                "edit_office"
            };
            assert!(crate::llm::tools::counts_toward_tool_round(&[name]));
            rounds += 1;
            let body = "保存しました。\n[[argos-office]]\tdocx\t報告.docx";
            let plan = plan_pages_for(true, "docx", "報告.docx", Some(Ok(pages(1, 8, 1))));
            let content = with_page_note(body, plan.tool_note.as_deref());
            turns.push(tool_turn(name, &content));
            let mut queued = Vec::new();
            queue_page_turn(&mut queued, &plan);
            flush_page_turns(&mut turns, queued);
            let last = turns.len() - 1;
            assert_eq!(turns[last].role, "user");
            assert_eq!(turns[last - 1].role, "tool");
            assert_eq!(turns[last].images.len(), 1);
            assert!(store_with_transcript(&turns[last - 1]));
            assert!(!store_with_transcript(&turns[last]));
        }
        assert!(!use_tools);
        assert_eq!(rounds, max_rounds);
        assert!(edits > 2, "edit rounds {edits} are not stopped at 2");
        assert_eq!(
            turns.iter().filter(|turn| !turn.images.is_empty()).count(),
            max_rounds
        );
    }

    #[test]
    fn page_images_are_sent_once_and_dropped_on_replay() {
        let plan = plan_pages_for(true, "docx", "報告.docx", Some(Ok(pages(1, 4, 1))));
        let turn = plan.turn.expect("live turn");
        assert!(!store_with_transcript(&turn));
        let live = super::super::turn_to_message(&turn).expect("live");
        assert!(live.to_string().contains("image_url"), "{live}");

        let replayed = ChatTurn::text("user", turn.content.clone());
        assert!(replayed.images.is_empty());
        let again = super::super::turn_to_message(&replayed).expect("replay");
        assert!(again["content"].is_string(), "{again}");
        assert!(!again.to_string().contains("image_url"), "{again}");
        assert!(!again.to_string().contains("data:image"), "{again}");

        let mut kept = vec![
            ChatTurn::text("user", "A4横で"),
            tool_turn("create_docx", "保存しました。"),
            turn,
        ];
        assert!(chat_rejected_page_images(VISION_UNSUPPORTED_ERROR));
        assert!(release_page_images(&mut kept));
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().all(|turn| turn.images.is_empty()));
        assert_eq!(kept[0].content, "A4横で");
        assert_eq!(kept[1].role, "tool");
        let text_only = super::super::turn_to_message(&kept[1]).expect("tool");
        assert!(text_only["content"].is_string(), "{text_only}");
        assert!(!text_only.to_string().contains("image_url"));
        assert!(!release_page_images(&mut kept));

        let mut wide = vec![
            plan_pages_for(true, "docx", "報告.docx", Some(Ok(pages(1, 4, 1))))
                .turn
                .unwrap(),
        ];
        assert!(chat_rejected_page_images(CONTEXT_TOO_LONG_ERROR));
        assert!(release_page_images(&mut wide));
        assert!(wide.is_empty());
        assert!(!chat_rejected_page_images("LLM の呼び出しに失敗しました。"));
    }

    #[test]
    fn output_target_is_only_a_saved_docx_or_xlsx() {
        let saved = SavedOfficeFile {
            kind: "docx".into(),
            name: "メモ.docx".into(),
            path: r"C:\out\メモ.docx".into(),
            notes: String::new(),
        };
        assert_eq!(
            output_target("create_docx", Some(&saved), "").unwrap().name,
            "メモ.docx"
        );
        let html = SavedOfficeFile {
            kind: "html".into(),
            name: "a.html".into(),
            path: String::new(),
            notes: String::new(),
        };
        assert!(output_target("create_html", Some(&html), "").is_none());
        assert!(output_target("create_docx", None, "失敗").is_none());
        let edited =
            "出力ファイル: メモ_編集済み.docx\n[[argos-office]]\tdocx\tメモ_編集済み.docx\n";
        assert_eq!(
            output_target("edit_office", None, edited).unwrap().name,
            "メモ_編集済み.docx"
        );
        assert!(output_target(
            "edit_office",
            None,
            "指定した文字列は見つかりませんでした。"
        )
        .is_none());
        assert!(output_target(
            "edit_office",
            None,
            "[[argos-office]]\tdocx\t..\\secret.docx"
        )
        .is_none());
        assert_eq!(MAX_CHECK_PAGES, 2);
        assert_eq!(FIRST_EDGE_PX, 768);
        assert_eq!(LATER_EDGE_PX, 512);
        assert_eq!(MAX_JPEG_BYTES, 96 * 1024);
        assert_eq!(MAX_TOTAL_JPEG_BYTES, 160 * 1024);
    }
}
