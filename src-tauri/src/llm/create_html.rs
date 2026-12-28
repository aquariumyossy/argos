//! HTML files from chat tools, saved in the same output folder as Word and Excel.
//!
//! `create_html` writes a new file. Passing `template_note_id` copies the single
//! fenced html block in that note and replaces one `/*ARGOS_DATA*/` with the model's
//! JSON. `template_path` does the same from a `.html` / `.htm` file in the output
//! folder or a registered search folder. Filled pages wrap that JSON in
//! `/*ARGOS_DATA_START*/` … `/*ARGOS_DATA_END*/` so `edit_html` can replace only
//! the data. `edit_html` reads an HTML file that is already in the output folder
//! and writes a new file beside it. The original is left as it is. Output paths
//! are bare file names; containment is `create_office::output_file_path`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::llm::create_office::{
    contained_output_dir, file_stem, output_dir, output_file_path, unique_path, OfficeToolResult,
    SavedOfficeFile,
};
use crate::office_edit::{
    output_filename, unique_dest, FILE_LINE, OFFICE_MARKER, PATH_LINE, SOURCE_LINE,
};

pub const TOOL_CREATE_HTML: &str = "create_html";
pub const TOOL_EDIT_HTML: &str = "edit_html";
pub const LLM_HTML_SENTINEL: &str = "新しい HTML を作るツールがあります";
pub const LLM_HTML_HINT: &str = "\
新しい HTML を作るツールがあります。画面の小さな計算を求められたときだけ create_html を使います。\n\
ノートに ```html のひな形が1つあるときは、create_html に template_note_id と data だけを渡し、HTML は書き写しません。\n\
マーカーは const d = /*ARGOS_DATA*/; と書き、直後に初期値を置かない。";

const MAX_HTML_BYTES: usize = 512 * 1024;
/// One slot in a template. The note's JavaScript reads the JSON that replaces it.
pub const ARGOS_DATA_MARKER: &str = "/*ARGOS_DATA*/";
/// Reversible wrap around JSON injected into a filled template.
pub const ARGOS_DATA_START: &str = "/*ARGOS_DATA_START*/";
pub const ARGOS_DATA_END: &str = "/*ARGOS_DATA_END*/";
const DATA_REJECTED: &str = "\
data が無い、途中で切れている、または JSON ではありません。保存しません。create_html を、data を正しい JSON にしてもう一度呼んでください。";
const ARGS_REJECTED: &str = "\
引数の JSON が欠けているか途中で切れています。保存しません。create_html を、引数を正しい JSON にしてもう一度呼んでください。";
const EDIT_DATA_REJECTED: &str = "\
data が無い、途中で切れている、または JSON ではありません。保存しません。edit_html を、data を正しい JSON にしてもう一度呼んでください。";
const TEMPLATE_SOURCE_EXCLUSIVE: &str = "\
html、template_note_id、template_path はどれか1つだけ渡してください。保存しません。create_html をもう一度呼んでください。";
const DATA_MARKERS_MISSING: &str = "\
この HTML には /*ARGOS_DATA_START*/ と /*ARGOS_DATA_END*/ が1組ありません。データだけは差し替えられません。ひな形から作り直すか、edit_html の html に完全な文書を渡してください。";
const DATA_MARKERS_DUPLICATE: &str = "\
この HTML には /*ARGOS_DATA_START*/ と /*ARGOS_DATA_END*/ が2組以上あります。データだけは差し替えられません。ひな形から作り直すか、edit_html の html に完全な文書を渡してください。";

pub fn tool_schemas() -> Vec<Value> {
    vec![create_schema(), edit_schema()]
}

pub fn exec_create(data_dir: &Path, args: &Value) -> OfficeToolResult {
    exec_create_with_template(data_dir, args, None)
}

pub fn exec_create_with_template(
    data_dir: &Path,
    args: &Value,
    template_memo: Option<&str>,
) -> OfficeToolResult {
    match write_html_with_template(data_dir, args, template_memo) {
        Ok(file) => {
            let embedded = template_note_id(args).is_some() || template_path_arg(args).is_some();
            let data = if embedded {
                crate::llm::html_data_check::data_from_args(args)
            } else {
                None
            };
            OfficeToolResult {
                message: crate::llm::html_data_check::with_findings(
                    &html_tool_message(&file),
                    data.as_ref(),
                ),
                saved: Some(file),
            }
        }
        Err(message) => OfficeToolResult {
            message,
            saved: None,
        },
    }
}

pub fn exec_edit(data_dir: &Path, args: &Value) -> String {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H-%M-%S").to_string();
    match edit_html_at(data_dir, args, &stamp) {
        Ok(edited) => {
            let data = crate::llm::html_data_check::data_from_args(args).or_else(|| {
                fs::read_to_string(&edited.saved.path)
                    .ok()
                    .and_then(|html| crate::llm::html_data_check::data_from_html(&html))
            });
            crate::llm::html_data_check::with_findings(&edited.report, data.as_ref())
        }
        Err(message) => message,
    }
}

#[derive(Debug)]
pub struct HtmlEdit {
    pub saved: SavedOfficeFile,
    pub source_name: String,
    pub report: String,
}

pub fn write_html(data_dir: &Path, args: &Value) -> Result<SavedOfficeFile, String> {
    write_html_with_template(data_dir, args, None)
}

pub fn write_html_with_template(
    data_dir: &Path,
    args: &Value,
    template_memo: Option<&str>,
) -> Result<SavedOfficeFile, String> {
    let stem = file_stem(args, "ページ")?;
    let html = html_to_write(args, template_memo)?;
    let dir = output_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("出力フォルダを作れませんでした（{err}）。"))?;
    let dest = unique_path(&dir, &stem, "html");
    write_contained(&dir, &dest, &html)?;
    saved_file(&dest)
}

pub fn edit_html_at(data_dir: &Path, args: &Value, stamp: &str) -> Result<HtmlEdit, String> {
    let requested = source_name(args)?;
    if !requested.to_ascii_lowercase().ends_with(".html") {
        return Err("編集できるのは出力フォルダの .html だけです。".into());
    }
    let src = output_file_path(data_dir, requested)?;
    let meta = fs::metadata(&src).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if !meta.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    let source_name = src
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.to_ascii_lowercase().ends_with(".html"))
        .ok_or_else(|| "編集できるのは出力フォルダの .html だけです。".to_string())?
        .to_string();
    let original_bytes = fs::read(&src).map_err(|_| "ファイルを読めませんでした。".to_string())?;
    let original = crate::extractor::decode_html_bytes(&original_bytes);
    let html = html_for_edit(args, &original)?;
    if html_argument_present(args) && submission_is_truncated(&original, &html) {
        return Err("途中で切れた HTML は保存しません。元のファイルはそのままです。".into());
    }
    let dir = output_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("出力フォルダを作れませんでした（{err}）。"))?;
    let filename = output_filename(&src, stamp, "html");
    let dest = unique_dest(&dir, &filename, &src);
    write_contained(&dir, &dest, &html)?;
    let saved = saved_file(&dest)?;
    let report = format_report(&saved.name, &source_name, &dest);
    Ok(HtmlEdit {
        saved,
        source_name,
        report,
    })
}

fn html_tool_message(file: &SavedOfficeFile) -> String {
    format!(
        "HTMLファイル『{}』を Argos の出力フォルダに保存しました。回答にはこのファイル名を書いてください。",
        file.name
    )
}

fn format_report(filename: &str, source_name: &str, path: &Path) -> String {
    format!(
        "{FILE_LINE}{filename}\n{OFFICE_MARKER}\thtml\t{filename}\n{SOURCE_LINE}{source_name}\n{PATH_LINE}{}\n",
        path.display()
    )
}

fn source_name(args: &Value) -> Result<&str, String> {
    let name = args
        .get("filename")
        .and_then(|value| value.as_str())
        .or_else(|| args.get("name").and_then(|value| value.as_str()))
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        return Err("編集する HTML のファイル名を指定してください。".into());
    }
    Ok(name)
}

/// A tool-result prefix, or a copy that lost a closing tag the file already had,
/// must not be written back as a finished document.
fn submission_is_truncated(original: &str, submitted: &str) -> bool {
    if submitted.contains("…（長いので省略しました）")
        || submitted.contains("（文脈の上限に達したため")
        || submitted.contains("（以降は省略しました")
    {
        return true;
    }
    let original_lower = original.to_ascii_lowercase();
    let submitted_lower = submitted.to_ascii_lowercase();
    for tag in ["</html>", "</body>"] {
        if original_lower.contains(tag) && !submitted_lower.contains(tag) {
            return true;
        }
    }
    let original_trim = original.trim();
    let submitted_trim = submitted.trim();
    !submitted_trim.is_empty()
        && submitted_trim.len() < original_trim.len()
        && original_trim.starts_with(submitted_trim)
}

fn require_html(args: &Value) -> Result<String, String> {
    let html = args
        .get("html")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    if html.contains('\0') || html.trim().is_empty() || !html.contains('<') || !html.contains('>') {
        return Err("HTML の本文を指定してください。".into());
    }
    if html.len() > MAX_HTML_BYTES {
        return Err("HTML が大きすぎます。".into());
    }
    Ok(html.to_string())
}

fn saved_file(path: &Path) -> Result<SavedOfficeFile, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "ファイル名を作れませんでした。".to_string())?;
    Ok(SavedOfficeFile {
        kind: "html".into(),
        name: name.to_string(),
        path: path.to_string_lossy().into_owned(),
        notes: String::new(),
    })
}

fn write_contained(dir: &Path, dest: &Path, html: &str) -> Result<(), String> {
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "ファイル名を作れませんでした。".to_string())?;
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !name.to_ascii_lowercase().ends_with(".html")
    {
        return Err("ファイル名を作れませんでした。".into());
    }
    if dest.parent() != Some(dir) {
        return Err("出力フォルダの外には保存できません。".into());
    }
    let tmp = dir.join(format!(".argos-{}.tmp", uuid::Uuid::new_v4()));
    if let Err(err) = fs::write(&tmp, html.as_bytes()) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("ファイルを保存できませんでした（{err}）。"));
    }
    if let Err(err) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("ファイルを保存できませんでした（{err}）。"));
    }
    let canon_dir = fs::canonicalize(dir).map_err(|_| "出力フォルダがありません。".to_string())?;
    let canon_file =
        fs::canonicalize(dest).map_err(|_| "ファイルを保存できませんでした。".to_string())?;
    if !canon_file.starts_with(&canon_dir) {
        let _ = fs::remove_file(dest);
        return Err("出力フォルダの外には保存できません。".into());
    }
    Ok(())
}

/// Note id for template mode. Blank is the same as omitting it.
pub(crate) fn template_note_id(args: &Value) -> Option<&str> {
    args.get("template_note_id")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// File path for a raw HTML template. Blank is the same as omitting it.
pub(crate) fn template_path_arg(args: &Value) -> Option<&str> {
    args.get("template_path")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|path| !path.is_empty())
}

/// True when more than one of html, template_note_id, and template_path is set.
pub(crate) fn create_html_sources_conflict(args: &Value) -> bool {
    let count = usize::from(html_argument_present(args))
        + usize::from(template_note_id(args).is_some())
        + usize::from(template_path_arg(args).is_some());
    count > 1
}

/// `create_html` arguments. Invalid or cut-off JSON is an error, never `{}`.
pub(crate) fn parse_create_html_arguments(arguments: &str) -> Result<Value, String> {
    let trimmed = arguments.trim();
    if trimmed.is_empty() {
        return Err(ARGS_REJECTED.into());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Ok(Value::Object(map)),
        _ => Err(ARGS_REJECTED.into()),
    }
}

fn html_to_write(args: &Value, template_memo: Option<&str>) -> Result<String, String> {
    if create_html_sources_conflict(args) {
        return Err(TEMPLATE_SOURCE_EXCLUSIVE.into());
    }
    if let Some(path) = template_path_arg(args) {
        let Some(html) = template_memo else {
            return Err(format!(
                "テンプレートのファイルが見つかりません（{path}）。保存しません。"
            ));
        };
        return fill_html_template(path, html, args, TemplateKind::File);
    }
    let Some(id) = template_note_id(args) else {
        return require_html(args);
    };
    let Some(memo) = template_memo else {
        return Err(format!(
            "テンプレートのノートが見つかりません（id={id}）。保存しません。"
        ));
    };
    fill_note_template(id, memo, args)
}

fn html_argument_present(args: &Value) -> bool {
    match args.get("html") {
        None | Some(Value::Null) => false,
        Some(Value::String(html)) => !html.trim().is_empty(),
        Some(_) => true,
    }
}

#[derive(Clone, Copy)]
enum TemplateKind {
    Note,
    File,
}

fn fill_note_template(note_id: &str, memo: &str, args: &Value) -> Result<String, String> {
    let template = one_html_template(note_id, memo)?;
    fill_html_template(note_id, &template, args, TemplateKind::Note)
}

fn fill_html_template(
    label: &str,
    template: &str,
    args: &Value,
    kind: TemplateKind,
) -> Result<String, String> {
    if template.len() > MAX_HTML_BYTES {
        return Err(template_problem(label, kind, "ひな形が大きすぎます。"));
    }
    let markers = template.matches(ARGOS_DATA_MARKER).count();
    if markers == 0 {
        return Err(template_problem(
            label,
            kind,
            "ひな形に /*ARGOS_DATA*/ がありません。",
        ));
    }
    if markers > 1 {
        return Err(template_problem(
            label,
            kind,
            "ひな形に /*ARGOS_DATA*/ が2つ以上あります。",
        ));
    }
    if marker_has_default_value(template) {
        return Err(template_problem(label, kind, TEMPLATE_MARKER_VALUE_REFUSAL));
    }
    let data = template_data(args)?;
    let json_text = serde_json::to_string(&data).map_err(|_| DATA_REJECTED.to_string())?;
    let wrapped = wrap_injected_json(&escape_json_for_script(&json_text));
    let html = template.replacen(ARGOS_DATA_MARKER, &wrapped, 1);
    validate_filled(label, kind, template, &html)?;
    Ok(html)
}

fn wrap_injected_json(escaped_json: &str) -> String {
    format!("{ARGOS_DATA_START}{escaped_json}{ARGOS_DATA_END}")
}

fn validate_filled(
    label: &str,
    kind: TemplateKind,
    template: &str,
    html: &str,
) -> Result<(), String> {
    if template.contains('\0') || html.contains('\0') {
        return Err(template_problem(
            label,
            kind,
            "ひな形に使えない文字があります。",
        ));
    }
    if html.trim().is_empty() || !html.contains('<') || !html.contains('>') {
        return Err(template_problem(
            label,
            kind,
            "ひな形から作った HTML にタグがありません。",
        ));
    }
    if html.len() > MAX_HTML_BYTES {
        return Err(
            "data を入れると HTML が大きすぎます。保存しません。data を小さくして create_html をもう一度呼んでください。"
                .into(),
        );
    }
    Ok(())
}

fn template_problem(label: &str, kind: TemplateKind, reason: &str) -> String {
    match kind {
        TemplateKind::Note => format!(
            "{reason}保存しません。ひな形が原因です（note_id:{label}）。read_note でこのノートの ```html を読み、何が悪いかと直し方をチャットで説明してください。直した HTML は create_html の html で別ファイルとして保存し、利用者に確認してもらいます。利用者が OK と言うまで write_note でノートを上書きしないでください。"
        ),
        TemplateKind::File => format!(
            "{reason}保存しません。ひな形ファイルが原因です（{label}）。ファイルの HTML を読み、何が悪いかと直し方をチャットで説明してください。直した HTML は create_html の html で別ファイルとして保存し、利用者に確認してもらいます。"
        ),
    }
}

fn html_for_edit(args: &Value, original: &str) -> Result<String, String> {
    let html_present = html_argument_present(args);
    let data_present = data_argument_present(args);
    if html_present && data_present {
        return Err(
            "html と data は同時に渡せません。保存しません。edit_html を、どちらか一方でもう一度呼んでください。"
                .into(),
        );
    }
    if data_present {
        let data = edit_template_data(args)?;
        return replace_embedded_data(original, &data);
    }
    require_html(args)
}

fn data_argument_present(args: &Value) -> bool {
    match args.get("data") {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(_) => true,
    }
}

fn edit_template_data(args: &Value) -> Result<Value, String> {
    template_data(args).map_err(|_| EDIT_DATA_REJECTED.to_string())
}

/// Replace only the JSON between one START/END pair. Surrounding bytes stay.
fn replace_embedded_data(original: &str, data: &Value) -> Result<String, String> {
    let starts = original.match_indices(ARGOS_DATA_START).count();
    let ends = original.match_indices(ARGOS_DATA_END).count();
    if starts == 0 || ends == 0 {
        return Err(DATA_MARKERS_MISSING.into());
    }
    if starts > 1 || ends > 1 {
        return Err(DATA_MARKERS_DUPLICATE.into());
    }
    let start = original
        .find(ARGOS_DATA_START)
        .ok_or_else(|| DATA_MARKERS_MISSING.to_string())?;
    let after_start = start + ARGOS_DATA_START.len();
    let end_rel = original[after_start..]
        .find(ARGOS_DATA_END)
        .ok_or_else(|| DATA_MARKERS_MISSING.to_string())?;
    let json_text = serde_json::to_string(data).map_err(|_| EDIT_DATA_REJECTED.to_string())?;
    let escaped = escape_json_for_script(&json_text);
    let mut html = String::with_capacity(original.len() + escaped.len());
    html.push_str(&original[..after_start]);
    html.push_str(&escaped);
    html.push_str(&original[after_start + end_rel..]);
    if html.contains('\0') || html.trim().is_empty() || !html.contains('<') || !html.contains('>') {
        return Err("差し替えた HTML を保存できません。".into());
    }
    if html.len() > MAX_HTML_BYTES {
        return Err("HTML が大きすぎます。".into());
    }
    Ok(html)
}

const TEMPLATE_EXCLUDED: &str = "除外されたパスはひな形にできません。";

fn template_path_is_excluded(path: &str, exclude_paths: &[String]) -> bool {
    exclude_paths
        .iter()
        .any(|prefix| crate::pathutil::path_starts_with(path, prefix))
}

fn reject_excluded_template_path(path: &str, exclude_paths: &[String]) -> Result<(), String> {
    if template_path_is_excluded(path, exclude_paths) {
        Err(TEMPLATE_EXCLUDED.into())
    } else {
        Ok(())
    }
}

/// Read a `.html` / `.htm` template that sits in the output folder or a search folder.
pub fn read_html_template_file(
    data_dir: &Path,
    search_folders: &[PathBuf],
    exclude_paths: &[String],
    raw: &str,
) -> Result<String, String> {
    let requested = sanitize_template_path(raw)?;
    reject_excluded_template_path(&requested, exclude_paths)?;
    let path = resolve_html_template_file(data_dir, search_folders, raw)?;
    reject_excluded_template_path(&path.to_string_lossy(), exclude_paths)?;
    let meta = fs::metadata(&path).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if !meta.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    if meta.len() > MAX_HTML_BYTES as u64 {
        return Err("ひな形が大きすぎます。保存しません。".into());
    }
    let bytes = fs::read(&path).map_err(|_| "ファイルを読めませんでした。".to_string())?;
    if bytes.len() > MAX_HTML_BYTES {
        return Err("ひな形が大きすぎます。保存しません。".into());
    }
    Ok(crate::extractor::decode_html_bytes(&bytes))
}

/// Canonical `.html` / `.htm` under the output folder or a registered search folder.
pub fn resolve_html_template_file(
    data_dir: &Path,
    search_folders: &[PathBuf],
    raw: &str,
) -> Result<PathBuf, String> {
    let requested = sanitize_template_path(raw)?;
    if !html_template_ext(&requested) {
        return Err("ひな形にできるのは .html または .htm だけです。".into());
    }
    let candidate = template_candidate_path(data_dir, &requested)?;
    let canon_file =
        fs::canonicalize(&candidate).map_err(|_| "ファイルが見つかりません。".to_string())?;
    if !canon_file.is_file() {
        return Err("ファイルが見つかりません。".into());
    }
    if !html_template_ext(&canon_file.to_string_lossy()) {
        return Err("ひな形にできるのは .html または .htm だけです。".into());
    }
    if path_inside_allowed_root(&canon_file, data_dir, search_folders) {
        return Ok(canon_file);
    }
    Err("出力フォルダと検索フォルダの外は読めません。".into())
}

fn sanitize_template_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return Err("パスを指定してください。".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || trimmed.contains("://")
        || crate::chatwork::uses_mail_index(trimmed)
        || lower.starts_with("note:")
        || lower.starts_with("mailfolder:")
    {
        return Err("HTML ファイルのパスを指定してください。".into());
    }
    if trimmed.split(['/', '\\']).any(|part| part == "..") {
        return Err("出力フォルダと検索フォルダの外は読めません。".into());
    }
    let simplified = crate::pathutil::simplify_windows_path(trimmed);
    if simplified.is_empty() || simplified.split(['\\', '/']).any(|part| part == "..") {
        return Err("出力フォルダと検索フォルダの外は読めません。".into());
    }
    Ok(simplified)
}

fn html_template_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm")
}

fn template_candidate_path(data_dir: &Path, requested: &str) -> Result<PathBuf, String> {
    let as_path = Path::new(requested);
    if as_path.is_absolute()
        || requested.contains('/')
        || requested.contains('\\')
        || requested.contains(':')
    {
        return Ok(as_path.to_path_buf());
    }
    Ok(output_dir(data_dir).join(requested))
}

fn path_inside_allowed_root(file: &Path, data_dir: &Path, search_folders: &[PathBuf]) -> bool {
    if let Ok(output) = contained_output_dir(data_dir) {
        if file.starts_with(&output) {
            return true;
        }
    }
    for folder in search_folders {
        if let Ok(root) = fs::canonicalize(folder) {
            if root.is_dir() && file.starts_with(&root) {
                return true;
            }
        }
    }
    false
}

fn template_data(args: &Value) -> Result<Value, String> {
    let Some(value) = args.get("data") else {
        return Err(DATA_REJECTED.into());
    };
    let value = match value {
        Value::Null => return Err(DATA_REJECTED.into()),
        Value::String(text) => parse_data_string(text)?,
        other => other.clone(),
    };
    if value.is_null() || value_is_cut(&value) {
        return Err(DATA_REJECTED.into());
    }
    Ok(value)
}

fn parse_data_string(text: &str) -> Result<Value, String> {
    let text = text.trim();
    if text.is_empty() || text_is_cut(text) {
        return Err(DATA_REJECTED.into());
    }
    serde_json::from_str(text).map_err(|_| DATA_REJECTED.into())
}

fn value_is_cut(value: &Value) -> bool {
    match value {
        Value::String(text) => text_is_cut(text),
        Value::Array(items) => items.iter().any(value_is_cut),
        Value::Object(map) => map
            .iter()
            .any(|(key, item)| text_is_cut(key) || value_is_cut(item)),
        _ => false,
    }
}

fn text_is_cut(text: &str) -> bool {
    text.contains("…（長いので省略しました）")
        || text.contains("（文脈の上限に達したため")
        || text.contains("（以降は省略しました")
}

/// `<`, `>`, `&`, and the two line separators become JSON escapes so a name
/// cannot close the surrounding script or break a JavaScript string.
fn escape_json_for_script(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HtmlFence {
    body: String,
    closed: bool,
}

/// Closed and unclosed ```html fences, in order. Other languages are ignored.
fn html_fences(memo: &str) -> Vec<HtmlFence> {
    let mut fences = Vec::new();
    let mut offset = 0;
    while offset < memo.len() {
        let (line, next) = line_at(memo, offset);
        if let Some(ticks) = opening_html_fence(line) {
            let body_start = next;
            let mut scan = body_start;
            let mut close_at = None;
            let mut after_close = memo.len();
            while scan < memo.len() {
                let (candidate, after) = line_at(memo, scan);
                if closing_fence(candidate, ticks) {
                    close_at = Some(scan);
                    after_close = after;
                    break;
                }
                if after == scan {
                    break;
                }
                scan = after;
            }
            if let Some(close_at) = close_at {
                fences.push(HtmlFence {
                    body: memo[body_start..close_at].to_string(),
                    closed: true,
                });
                offset = after_close;
            } else {
                fences.push(HtmlFence {
                    body: memo[body_start..].to_string(),
                    closed: false,
                });
                break;
            }
        } else if next == offset {
            break;
        } else {
            offset = next;
        }
    }
    fences
}

/// True when a `write_note` would add, remove, or change a ```html fence.
pub(crate) fn html_fences_differ(before: &str, after: &str) -> bool {
    html_fences(before) != html_fences(after)
}

pub(crate) const TEMPLATE_MARKER_REFUSAL: &str = "\
ひな形の ```html には /*ARGOS_DATA*/ を1つだけ残してください。依頼者の名前などを入れたデータはひな形に保存しません。ノートは変更していません。利用者はノートを手で直すこともできます。";

pub(crate) const TEMPLATE_MARKER_VALUE_REFUSAL: &str = "\
/*ARGOS_DATA*/ の直後に初期値があります。例として const d = /*ARGOS_DATA*/; と書いてください。ノートは変更していません。利用者はノートを手で直すこともできます。";

/// Changing ```html fences keeps a marked template as one closed fence and one marker.
///
/// The guard runs when the old memo has the marker inside any ```html fence
/// (several fences, an unclosed fence, or any marker count), or when the new
/// memo itself contains the marker. A marker whose tail is not an expression
/// boundary is refused. Notes with no marker stay editable. Only `write_note`
/// calls this. The user's own edit does not.
pub(crate) fn template_writeback_block(before: &str, after: &str) -> Option<&'static str> {
    if !html_fences_differ(before, after) {
        return None;
    }
    let old_marked = html_fences(before)
        .iter()
        .any(|fence| fence.body.contains(ARGOS_DATA_MARKER));
    let new_marked = after.contains(ARGOS_DATA_MARKER);
    if !old_marked && !new_marked {
        return None;
    }
    let Some(body) = sole_closed_html_body(after) else {
        return Some(TEMPLATE_MARKER_REFUSAL);
    };
    if body.matches(ARGOS_DATA_MARKER).count() != 1 {
        return Some(TEMPLATE_MARKER_REFUSAL);
    }
    if marker_has_default_value(&body) {
        return Some(TEMPLATE_MARKER_VALUE_REFUSAL);
    }
    None
}

/// `create_note` refuses a marker inside an ```html fence when a value follows it.
/// A marker outside those fences is left alone. The user's own edit does not call this.
pub(crate) fn template_marker_value_block(memo: &str) -> Option<&'static str> {
    let bad = html_fences(memo)
        .iter()
        .any(|fence| marker_has_default_value(&fence.body));
    if bad {
        Some(TEMPLATE_MARKER_VALUE_REFUSAL)
    } else {
        None
    }
}

/// True when any `/*ARGOS_DATA*/` is not at an expression boundary.
fn marker_has_default_value(body: &str) -> bool {
    let mut rest = body;
    while let Some(at) = rest.find(ARGOS_DATA_MARKER) {
        let after = &rest[at + ARGOS_DATA_MARKER.len()..];
        if !marker_tail_allowed(after) {
            return true;
        }
        rest = after;
    }
    false
}

/// After the marker, whitespace and comments may precede `;` `,` `)` `]` `}`
/// `.` (not a numeric literal), `</script`, or the end of the fence.
/// A line break may also be followed by a new statement (`const`, `draw`).
/// `in` / `instanceof` and a value word on that next line still continue the
/// expression, and an identifier on the same line is still a default value.
fn marker_tail_allowed(after: &str) -> bool {
    let (rest, crossed_line) = skip_ws_and_comments(after);
    if rest.is_empty() {
        return true;
    }
    let Some(first) = rest.chars().next() else {
        return true;
    };
    match first {
        ';' | ',' | ')' | ']' | '}' => true,
        '.' => !rest[first.len_utf8()..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_digit()),
        '<' => starts_with_ignore_ascii(rest, "</script"),
        ch if crossed_line && ident_start(ch) => !next_line_value_word(rest),
        _ => false,
    }
}

fn ident_start(ch: char) -> bool {
    ch == '_' || ch == '$' || ch.is_alphabetic()
}

fn ident_continue(ch: char) -> bool {
    ch == '_' || ch == '$' || ch.is_alphanumeric()
}

fn ident_word(text: &str) -> &str {
    let mut end = 0;
    for (index, ch) in text.chars().enumerate() {
        let ok = if index == 0 {
            ident_start(ch)
        } else {
            ident_continue(ch)
        };
        if !ok {
            break;
        }
        end += ch.len_utf8();
    }
    &text[..end]
}

/// Words that keep the expression going, or that are a value of their own.
fn next_line_value_word(text: &str) -> bool {
    matches!(
        ident_word(text),
        "in" | "instanceof" | "true" | "false" | "null" | "undefined" | "NaN" | "void"
    )
}

fn skip_ws_and_comments(input: &str) -> (&str, bool) {
    let mut rest = input;
    let mut crossed = false;
    loop {
        let (trimmed, broke) = skip_space(rest);
        crossed |= broke;
        if let Some(after) = trimmed.strip_prefix("/*") {
            if let Some(end) = after.find("*/") {
                let comment = &after[..end];
                crossed |= comment.contains('\n') || comment.contains('\r');
                rest = &after[end + 2..];
                continue;
            }
            return (trimmed, crossed);
        }
        if let Some(after) = trimmed.strip_prefix("//") {
            let (next, broke) = take_line_comment(after);
            crossed |= broke;
            rest = next;
            continue;
        }
        return (trimmed, crossed);
    }
}

fn skip_space(input: &str) -> (&str, bool) {
    let mut rest = input;
    let mut crossed = false;
    while let Some(ch) = rest.chars().next() {
        if ch == '\n' || ch == '\r' {
            crossed = true;
        } else if !ch.is_whitespace() && ch != '\u{200B}' {
            break;
        }
        rest = &rest[ch.len_utf8()..];
    }
    (rest, crossed)
}

fn take_line_comment(after: &str) -> (&str, bool) {
    let bytes = after.as_bytes();
    let mut index = 0;
    while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
        index += 1;
    }
    if index >= bytes.len() {
        return ("", false);
    }
    if bytes[index] == b'\r' {
        index += 1;
    }
    if index < bytes.len() && bytes[index] == b'\n' {
        index += 1;
    }
    (&after[index..], true)
}

fn starts_with_ignore_ascii(text: &str, prefix: &str) -> bool {
    let mut chars = text.chars();
    for expected in prefix.chars() {
        match chars.next() {
            Some(ch) if ch.eq_ignore_ascii_case(&expected) => {}
            _ => return false,
        }
    }
    true
}

fn sole_closed_html_body(memo: &str) -> Option<String> {
    let fences = html_fences(memo);
    if fences.len() == 1 && fences[0].closed {
        Some(fences[0].body.clone())
    } else {
        None
    }
}

fn one_html_template(note_id: &str, memo: &str) -> Result<String, String> {
    let fences = html_fences(memo);
    let closed: Vec<&HtmlFence> = fences.iter().filter(|fence| fence.closed).collect();
    let unclosed = fences.iter().any(|fence| !fence.closed);
    if closed.is_empty() && unclosed {
        return Err(template_problem(
            note_id,
            TemplateKind::Note,
            "ノートの ```html が閉じられていません。",
        ));
    }
    if closed.is_empty() {
        return Err(template_problem(
            note_id,
            TemplateKind::Note,
            "ノートに ```html のブロックがありません。",
        ));
    }
    if closed.len() > 1 || unclosed {
        return Err(template_problem(
            note_id,
            TemplateKind::Note,
            "ノートに ```html のブロックが2つ以上あります。",
        ));
    }
    Ok(closed[0].body.clone())
}

fn line_at(text: &str, offset: usize) -> (&str, usize) {
    let rest = &text[offset..];
    match rest.find('\n') {
        Some(index) => {
            let end = offset + index;
            let raw = &text[offset..end];
            (raw.strip_suffix('\r').unwrap_or(raw), end + 1)
        }
        None => (rest.strip_suffix('\r').unwrap_or(rest), text.len()),
    }
}

/// 0–3 spaces, then at least three backticks, then an info string of exactly `html`.
fn opening_html_fence(line: &str) -> Option<usize> {
    let line = line.trim_end();
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if spaces > 3 {
        return None;
    }
    let after = &line[spaces..];
    let ticks = after.bytes().take_while(|byte| *byte == b'`').count();
    if ticks < 3 {
        return None;
    }
    let info = after[ticks..].trim();
    if info.eq_ignore_ascii_case("html") {
        Some(ticks)
    } else {
        None
    }
}

fn closing_fence(line: &str, open_ticks: usize) -> bool {
    let line = line.trim_end();
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if spaces > 3 {
        return false;
    }
    let after = &line[spaces..];
    let ticks = after.bytes().take_while(|byte| *byte == b'`').count();
    ticks >= open_ticks && after[ticks..].trim().is_empty()
}

/// The whole latest user message is one explicit approval to write the template back.
///
/// Trailing `。` `！` `!` and whitespace are ignored. A `?` or `？` anywhere is not
/// approval. A longer sentence that merely ends with 了解 or 承認 is not approval.
pub(crate) fn user_approved_template_writeback(text: &str) -> bool {
    if text.contains('?') || text.contains('？') {
        return false;
    }
    const EXPLICIT: &[&str] = &[
        "ok",
        "okay",
        "オーケー",
        "オッケー",
        "了解",
        "了解です",
        "了解しました",
        "りょうかい",
        "承知",
        "承知しました",
        "反映して",
        "反映してください",
        "書き戻して",
        "書き戻してください",
        "ノートに反映して",
        "ノートに反映してください",
        "ノートへ反映して",
        "ノートへ反映してください",
        "ノートを更新して",
        "ノートを更新してください",
        "ノートに書き戻して",
        "ノートに書き戻してください",
        "okです",
        "ok.",
        "わかりました",
        "分かりました",
    ];
    let normalized = normalize_explicit_approval(text);
    EXPLICIT.contains(&normalized.as_str())
}

/// Trim, drop trailing `。` `！` `!`, and fold fullwidth Latin so `ＯＫ` matches `ok`.
fn normalize_explicit_approval(text: &str) -> String {
    let mut trimmed = text.trim();
    loop {
        let next = trimmed.trim_end_matches(|ch: char| matches!(ch, '。' | '！' | '!'));
        let next = next.trim_end();
        if next.len() == trimmed.len() {
            trimmed = next;
            break;
        }
        trimmed = next;
    }
    let mut out = String::new();
    for ch in trimmed.chars() {
        let folded = match ch {
            'Ａ'..='Ｚ' => char::from_u32('A' as u32 + (ch as u32 - 'Ａ' as u32)).unwrap_or(ch),
            'ａ'..='ｚ' => char::from_u32('a' as u32 + (ch as u32 - 'ａ' as u32)).unwrap_or(ch),
            _ => ch,
        };
        for lower in folded.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

fn create_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_CREATE_HTML,
            "description": "新しい HTML を作り出力フォルダに保存する。小さな計算アプリに使う。CSS と JavaScript 可。html は完全な文書。既存は上書きしない。ファイル名を回答に書く。ひな形は template_note_id か template_path と data。html と同時不可。崩れたら read_note で説明し、直した HTML は別ファイル。ノートへ戻すのは OK のあと write_note。マーカーは const d = /*ARGOS_DATA*/; 直後に初期値を置かない。data が相続関係図なら重複 id などを結果に書く。",
            "parameters": {
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "拡張子なしのファイル名。例: 手数料計算" },
                    "html": { "type": "string", "description": "完全な HTML。style と script を含めてよい。" },
                    "template_note_id": { "type": "string", "description": "ひな形ノートの id。```html が1つ、/*ARGOS_DATA*/ が1つ。" },
                    "template_path": { "type": "string", "description": "ひな形の .html/.htm。出力フォルダ名か検索フォルダ内パス。" },
                    "data": { "description": "/*ARGOS_DATA*/ に入れる JSON。無い・不正なら保存しない。" }
                },
                "required": ["filename"]
            }
        }
    })
}

fn edit_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_EDIT_HTML,
            "description": "出力フォルダの HTML を編集し、元は残して新しいファイルを保存する。filename は output_file の名前。html は完全な文書。data だけなら ARGOS_DATA_START/END の JSON だけ差し替える。html と data は同時不可。切れたソースは保存しない。候補が複数なら名前を挙げて聞く。結果のファイル名を回答に書く。data が相続関係図なら重複 id などを結果に書く。",
            "parameters": {
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "出力フォルダの HTML ファイル名。例: 手数料計算.html" },
                    "html": { "type": "string", "description": "編集後の完全な HTML。" },
                    "data": { "description": "生成済み HTML の JSON だけを差し替える。" }
                },
                "required": ["filename"]
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::create_office::{output_dir, output_file_path, OUTPUT_DIR_NAME};
    use serde_json::Value;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Tmp(PathBuf);

    impl Tmp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "argos-html-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn page(body: &str) -> String {
        format!("<!DOCTYPE html><html><body>{body}</body></html>")
    }

    #[test]
    fn create_writes_only_inside_the_output_folder() {
        let tmp = Tmp::new();
        let saved = write_html(
            &tmp.0,
            &json!({
                "filename": r"..\..\秘密",
                "html": page("<p>計算</p>")
            }),
        )
        .unwrap();
        let dir = output_dir(&tmp.0);
        assert_eq!(Path::new(&saved.path).parent().unwrap(), dir);
        assert!(saved.name.ends_with(".html"), "{}", saved.name);
        assert!(
            !saved.name.contains('/') && !saved.name.contains('\\') && !saved.name.contains("..")
        );
        let canon = fs::canonicalize(&saved.path).unwrap();
        assert!(canon.starts_with(fs::canonicalize(&dir).unwrap()));
        assert_eq!(
            fs::read_to_string(&saved.path).unwrap(),
            page("<p>計算</p>")
        );
        let resolved = output_file_path(&tmp.0, &saved.name).unwrap();
        assert_eq!(resolved, canon);
    }

    #[test]
    fn create_collision_adds_the_office_suffix() {
        let tmp = Tmp::new();
        let html = page("<button>1</button>");
        let first = write_html(&tmp.0, &json!({"filename": "手数料", "html": html})).unwrap();
        let second = write_html(&tmp.0, &json!({"filename": "手数料.html", "html": html})).unwrap();
        assert_eq!(first.name, "手数料.html");
        assert_eq!(second.name, "手数料 (2).html");
        assert!(output_file_path(&tmp.0, "手数料.html").is_ok());
    }

    #[test]
    fn create_rejects_empty_and_oversized_html() {
        let tmp = Tmp::new();
        let err = write_html(&tmp.0, &json!({"filename": "a", "html": "ただの文章"})).unwrap_err();
        assert!(err.contains("HTML"), "{err}");
        let big = "a".repeat(MAX_HTML_BYTES);
        let err = write_html(
            &tmp.0,
            &json!({"filename": "a", "html": format!("<p>{big}</p>")}),
        )
        .unwrap_err();
        assert!(err.contains("大きすぎ"), "{err}");
        assert!(!output_dir(&tmp.0).join("a.html").exists());
    }

    #[test]
    fn edit_keeps_the_original_and_uses_the_office_edit_name() {
        let tmp = Tmp::new();
        let original = page("<p>旧</p>");
        let created = write_html(&tmp.0, &json!({"filename": "手数料", "html": original})).unwrap();
        let edited = edit_html_at(
            &tmp.0,
            &json!({"filename": created.name, "html": page("<p>新</p><script>1</script>")}),
            "2026-11-13 02-50-00",
        )
        .unwrap();
        assert_eq!(
            edited.saved.name,
            "手数料_編集済み（2026-11-13 02-50-00）.html"
        );
        assert_eq!(edited.source_name, "手数料.html");
        assert_eq!(fs::read_to_string(&created.path).unwrap(), original);
        assert!(fs::read_to_string(&edited.saved.path)
            .unwrap()
            .contains("<p>新</p>"));
        assert!(edited
            .report
            .contains(&format!("{OFFICE_MARKER}\thtml\t{}", edited.saved.name)));
        assert!(edited
            .report
            .contains(&format!("{SOURCE_LINE}手数料.html\n")));
        assert!(!edited.report.lines().any(|line| {
            line.starts_with(OFFICE_MARKER) && (line.contains('\\') || line.contains('/'))
        }));
        let again = edit_html_at(
            &tmp.0,
            &json!({"filename": "手数料.html", "html": page("<p>次</p>")}),
            "2026-11-13 02-50-00",
        )
        .unwrap();
        assert_eq!(
            again.saved.name,
            "手数料_編集済み（2026-11-13 02-50-00）（2）.html"
        );
    }

    #[test]
    fn edit_refuses_a_truncated_source_and_keeps_the_original() {
        let tmp = Tmp::new();
        let original = page("<p>旧の本文</p>");
        let created = write_html(&tmp.0, &json!({"filename": "手数料", "html": original})).unwrap();
        let before = fs::read(&created.path).unwrap();
        let cut = "<!DOCTYPE html><html><body><p>旧の本文</p>";
        let missing_close = edit_html_at(
            &tmp.0,
            &json!({"filename": created.name, "html": cut}),
            "2026-11-13 02-50-00",
        )
        .unwrap_err();
        assert!(missing_close.contains("切れた"), "{missing_close}");
        let marked = format!("{original}\n…（長いので省略しました）");
        let with_marker = edit_html_at(
            &tmp.0,
            &json!({"filename": created.name, "html": marked}),
            "2026-11-13 02-50-00",
        )
        .unwrap_err();
        assert!(with_marker.contains("切れた"), "{with_marker}");
        let prefix = &original[..original.len() - 8];
        let prefix_err = edit_html_at(
            &tmp.0,
            &json!({"filename": created.name, "html": prefix}),
            "2026-11-13 02-50-00",
        )
        .unwrap_err();
        assert!(prefix_err.contains("切れた"), "{prefix_err}");
        assert_eq!(fs::read(&created.path).unwrap(), before);
        assert_eq!(
            fs::read_dir(tmp.0.join(OUTPUT_DIR_NAME))
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .ok()
                        .and_then(|entry| entry.path().extension().map(|ext| ext == "html"))
                        .unwrap_or(false)
                })
                .count(),
            1
        );
    }

    #[test]
    fn edit_rejects_paths_outside_the_output_folder() {
        let tmp = Tmp::new();
        let _ = write_html(
            &tmp.0,
            &json!({"filename": "手数料", "html": page("<p>a</p>")}),
        )
        .unwrap();
        for name in [
            r"..\手数料.html",
            "../手数料.html",
            r"C:\Windows\calc.html",
            r"\\server\share\a.html",
            "手数料.docx",
            "notes.txt",
            "",
        ] {
            let err = edit_html_at(
                &tmp.0,
                &json!({"filename": name, "html": page("<p>b</p>")}),
                "2026-11-13 02-50-00",
            )
            .unwrap_err();
            assert!(
                err.contains("ファイル名")
                    || err.contains(".html")
                    || err.contains("出力")
                    || err.contains("見つかりません"),
                "{name}: {err}"
            );
        }
        assert_eq!(
            fs::read_dir(tmp.0.join(OUTPUT_DIR_NAME))
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .ok()
                        .and_then(|entry| entry.path().extension().map(|ext| ext == "html"))
                        .unwrap_or(false)
                })
                .count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_outside_the_output_folder_is_rejected() {
        let tmp = Tmp::new();
        let dir = output_dir(&tmp.0);
        fs::create_dir_all(&dir).unwrap();
        let outside = tmp.0.join("outside.html");
        fs::write(&outside, page("<p>外</p>")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link.html")).unwrap();
        let err = edit_html_at(
            &tmp.0,
            &json!({"filename": "link.html", "html": page("<p>内</p>")}),
            "2026-11-13 02-50-00",
        )
        .unwrap_err();
        assert!(
            err.contains("外は開けません") || err.contains("ファイル名"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&outside).unwrap(), page("<p>外</p>"));
    }

    #[test]
    fn notice_names_the_file_and_not_a_path() {
        let file = SavedOfficeFile {
            kind: "html".into(),
            name: "手数料.html".into(),
            path: r"C:\Windows\system32\cmd.exe".into(),
            notes: String::new(),
        };
        assert!(crate::llm::create_office::notice_for_tool("read_note", Some(&file)).is_none());
        assert!(crate::llm::create_office::notice_for_tool(
            crate::llm::create_office::TOOL_CREATE_DOCX,
            Some(&file)
        )
        .is_some());
        let notice =
            crate::llm::create_office::notice_for_tool(TOOL_CREATE_HTML, Some(&file)).unwrap();
        assert!(notice.contains("HTMLファイルを保存しました"));
        assert!(notice.contains("手数料.html"));
        assert!(!notice.contains("Windows"));
        assert!(!notice.contains("cmd.exe"));
        let tmp = Tmp::new();
        let result = exec_create(&tmp.0, &json!({"filename": "a", "html": page("<p>x</p>")}));
        assert!(result.saved.is_some());
        assert!(!result.message.contains(OFFICE_MARKER));
        assert!(
            !result.message.contains("データの確認"),
            "{}",
            result.message
        );
    }

    #[test]
    fn schema_offers_html_only() {
        let schema = crate::llm::tools::tools_schema(false, false, false, false).to_string();
        assert!(schema.contains(TOOL_CREATE_HTML), "{schema}");
        assert!(schema.contains(TOOL_EDIT_HTML), "{schema}");
        assert!(schema.contains("JavaScript"));
        assert!(!schema.contains("create_py"));
        assert!(!schema.contains("run_python"));
        assert!(crate::llm::tools::counts_toward_tool_round(&[
            TOOL_CREATE_HTML
        ]));
        assert!(crate::llm::tools::counts_toward_tool_round(&[
            TOOL_EDIT_HTML
        ]));
        let sys = super::super::system_for_request(&crate::db::Settings::default());
        assert_eq!(sys.matches(LLM_HTML_SENTINEL).count(), 1, "{sys}");
        assert_eq!(sys.matches("template_note_id").count(), 1, "{sys}");
        assert!(sys.contains("画面の小さな計算を求められたときだけ"));
        assert!(sys.contains("const d = /*ARGOS_DATA*/;"));
        assert!(sys.contains("直後に初期値を置かない"));
        assert!(!sys.contains("秀平"), "{sys}");
        assert!(!sys.contains("吉田"), "{sys}");
        let again = super::super::system_for_request(&crate::db::Settings {
            llm_system_prompt: sys,
            ..crate::db::Settings::default()
        });
        assert_eq!(again.matches(LLM_HTML_SENTINEL).count(), 1);
        let own = create_schema();
        let required = own["function"]["parameters"]["required"]
            .as_array()
            .unwrap();
        assert!(required.iter().any(|item| item == "filename"));
        assert!(!required.iter().any(|item| item == "html"));
        let text = own.to_string();
        assert!(text.contains("template_note_id"));
        assert!(text.contains("template_path"));
        assert!(text.contains(ARGOS_DATA_MARKER));
        let edit = edit_schema().to_string();
        assert!(edit.contains("ARGOS_DATA_START"), "{edit}");
        assert!(edit.contains("data"), "{edit}");
        assert!(edit.contains("\"data\""), "{edit}");
        assert!(text.contains("write_note"));
        assert!(text.contains("小さな計算アプリ"));
        assert!(text.contains("read_note"));
        assert!(text.contains("別ファイル"));
        assert!(text.contains("const d = /*ARGOS_DATA*/;"));
        assert!(text.contains("直後に初期値を置かない"));
        assert!(!text.contains("秀平"), "{text}");
        assert!(!text.contains("吉田"), "{text}");
    }

    fn chart_template(body: &str) -> String {
        format!("説明\n```html\n{body}\n```\n終わり\n")
    }

    fn slot_page() -> String {
        format!("<p id=\"chart\"></p>\n<script>const data = {ARGOS_DATA_MARKER};</script>")
    }

    fn template_args(filename: &str, data: Value) -> Value {
        json!({
            "filename": filename,
            "template_note_id": "note-1",
            "data": data
        })
    }

    fn assert_nothing_saved(dir: &Path, err: &str) {
        assert!(
            !output_dir(dir).exists()
                || fs::read_dir(output_dir(dir))
                    .unwrap()
                    .filter_map(|entry| entry.ok())
                    .all(|entry| entry.file_name().to_string_lossy().starts_with('.')),
            "a failed template call must not leave an html file: {err}"
        );
    }

    #[test]
    fn template_copies_one_html_fence_and_leaves_the_note_text_out() {
        let tmp = Tmp::new();
        let body = slot_page();
        let memo = chart_template(&body);
        let saved = write_html_with_template(
            &tmp.0,
            &template_args("関係図", json!({"name": "山田"})),
            Some(&memo),
        )
        .unwrap();
        let written = fs::read_to_string(&saved.path).unwrap();
        assert_eq!(
            written,
            format!(
                "<p id=\"chart\"></p>\n<script>const data = {ARGOS_DATA_START}{{\"name\":\"山田\"}}{ARGOS_DATA_END};</script>\n"
            )
        );
        assert!(!written.contains("説明"));
        assert!(!written.contains("終わり"));
        assert!(!written.contains("```"));
        assert_eq!(saved.name, "関係図.html");
        let again = write_html_with_template(
            &tmp.0,
            &template_args("関係図", json!({"name": "佐藤"})),
            Some(&memo),
        )
        .unwrap();
        assert_eq!(again.name, "関係図 (2).html");
        assert_eq!(
            fs::read_to_string(&saved.path).unwrap(),
            format!(
                "<p id=\"chart\"></p>\n<script>const data = {ARGOS_DATA_START}{{\"name\":\"山田\"}}{ARGOS_DATA_END};</script>\n"
            )
        );
    }

    #[test]
    fn template_keeps_crlf_and_ignores_other_fences() {
        let tmp = Tmp::new();
        let memo = "```js\nconst x = /*ARGOS_DATA*/;\n```\r\n```HTML\r\n<script>\r\n  /*ARGOS_DATA*/\r\n</script>\r\n```\r\n";
        let saved =
            write_html_with_template(&tmp.0, &template_args("図", json!({"n": 1})), Some(memo))
                .unwrap();
        assert_eq!(
            fs::read_to_string(&saved.path).unwrap(),
            format!("<script>\r\n  {ARGOS_DATA_START}{{\"n\":1}}{ARGOS_DATA_END}\r\n</script>\r\n")
        );
    }

    #[test]
    fn template_accepts_a_three_space_fence_and_a_json_string() {
        let tmp = Tmp::new();
        let memo = "   ```html\n<script>/*ARGOS_DATA*/</script>\n   ```\n";
        let saved = write_html_with_template(
            &tmp.0,
            &json!({
                "filename": "図",
                "template_note_id": "note-1",
                "data": "[{\"id\":1}]"
            }),
            Some(memo),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&saved.path).unwrap(),
            format!("<script>{ARGOS_DATA_START}[{{\"id\":1}}]{ARGOS_DATA_END}</script>\n")
        );
    }

    #[test]
    fn escaping_keeps_symbols_inside_the_script() {
        let tmp = Tmp::new();
        let memo = chart_template(&slot_page());
        let saved = write_html_with_template(
            &tmp.0,
            &template_args(
                "図",
                json!({
                    "name": "山田<太郎>",
                    "note": "a\u{2028}b\u{2029}c",
                    "amp": "A&B>C",
                    "keep": "/*ARGOS_DATA*/"
                }),
            ),
            Some(&memo),
        )
        .unwrap();
        let written = fs::read_to_string(&saved.path).unwrap();
        let json_text = written
            .split(ARGOS_DATA_START)
            .nth(1)
            .unwrap()
            .split(ARGOS_DATA_END)
            .next()
            .unwrap();
        assert!(json_text.contains("\\u003c"), "{json_text}");
        assert!(json_text.contains("\\u003e"), "{json_text}");
        assert!(json_text.contains("\\u0026"), "{json_text}");
        assert!(json_text.contains("\\u2028"), "{json_text}");
        assert!(json_text.contains("\\u2029"), "{json_text}");
        assert!(!json_text.contains('\u{2028}'), "{json_text}");
        assert!(!json_text.contains('\u{2029}'), "{json_text}");
        assert!(!json_text.contains('<'), "{json_text}");
        let value: Value = serde_json::from_str(json_text).unwrap();
        assert_eq!(value["name"], "山田<太郎>");
        assert_eq!(value["note"], "a\u{2028}b\u{2029}c");
        assert_eq!(value["amp"], "A&B>C");
        assert_eq!(value["keep"], "/*ARGOS_DATA*/");
        assert!(written.contains("<script>"));
        assert!(written.contains("</script>"));
    }

    #[test]
    fn missing_or_extra_fences_save_nothing() {
        let tmp = Tmp::new();
        let cases = [
            ("ただの文章", "ありません"),
            (
                "    ```html\n<p>/*ARGOS_DATA*/</p>\n    ```\n",
                "ありません",
            ),
            ("~~~html\n<p>/*ARGOS_DATA*/</p>\n~~~\n", "ありません"),
            ("```html extra\n<p>/*ARGOS_DATA*/</p>\n```\n", "ありません"),
            ("```html\n<p>/*ARGOS_DATA*/</p>\n", "閉じられていません"),
            (
                "```html\n<p>/*ARGOS_DATA*/</p>\n```\n```html\n<p>二</p>\n```\n",
                "2つ以上",
            ),
            (
                "```html\n<p>/*ARGOS_DATA*/</p>\n```\n```HTML\n<p>open",
                "2つ以上",
            ),
        ];
        for (memo, needle) in cases {
            let err =
                write_html_with_template(&tmp.0, &template_args("図", json!({"a": 1})), Some(memo))
                    .unwrap_err();
            assert!(err.contains(needle), "{memo}: {err}");
            assert!(err.contains("ひな形が原因"), "{err}");
            assert!(err.contains("read_note"), "{err}");
            assert!(err.contains("write_note"), "{err}");
            assert!(err.contains("OK"), "{err}");
            assert!(err.contains("note_id:note-1"), "{err}");
            assert_nothing_saved(&tmp.0, &err);
        }
    }

    #[test]
    fn missing_or_duplicate_markers_save_nothing() {
        let tmp = Tmp::new();
        let missing = chart_template("<p>マーカーなし</p>");
        let err = write_html_with_template(
            &tmp.0,
            &template_args("図", json!({"a": 1})),
            Some(&missing),
        )
        .unwrap_err();
        assert!(err.contains("/*ARGOS_DATA*/ がありません"), "{err}");
        assert!(err.contains("ひな形が原因"), "{err}");
        assert_nothing_saved(&tmp.0, &err);
        let twice = chart_template("<p>/*ARGOS_DATA*/</p><p>/*ARGOS_DATA*/</p>");
        let err =
            write_html_with_template(&tmp.0, &template_args("図", json!({"a": 1})), Some(&twice))
                .unwrap_err();
        assert!(err.contains("2つ以上"), "{err}");
        assert_nothing_saved(&tmp.0, &err);
        let outside = format!("先に {ARGOS_DATA_MARKER}\n```html\n<p>本文だけ</p>\n```\n");
        let err = write_html_with_template(
            &tmp.0,
            &template_args("図", json!({"a": 1})),
            Some(&outside),
        )
        .unwrap_err();
        assert!(err.contains("ありません"), "{err}");
        assert_nothing_saved(&tmp.0, &err);
    }

    #[test]
    fn invalid_or_cut_off_data_is_refused_and_empty_object_is_kept() {
        let tmp = Tmp::new();
        let memo = chart_template(&slot_page());
        let rejected = [
            json!({"filename": "図", "template_note_id": "note-1"}),
            json!({"filename": "図", "template_note_id": "note-1", "data": null}),
            json!({"filename": "図", "template_note_id": "note-1", "data": ""}),
            json!({"filename": "図", "template_note_id": "note-1", "data": "null"}),
            json!({"filename": "図", "template_note_id": "note-1", "data": "{\"name\":"}),
            json!({"filename": "図", "template_note_id": "note-1", "data": "山田"}),
            json!({
                "filename": "図",
                "template_note_id": "note-1",
                "data": "{\"note\":\"…（長いので省略しました）\"}"
            }),
            json!({
                "filename": "図",
                "template_note_id": "note-1",
                "data": {"note": "（文脈の上限に達したためここまで）"}
            }),
        ];
        for args in rejected {
            let err = write_html_with_template(&tmp.0, &args, Some(&memo)).unwrap_err();
            assert!(err.contains("data"), "{err}");
            assert!(err.contains("もう一度"), "{err}");
            assert!(!err.contains("ひな形が原因"), "{err}");
            assert_nothing_saved(&tmp.0, &err);
        }
        let saved =
            write_html_with_template(&tmp.0, &template_args("空", json!({})), Some(&memo)).unwrap();
        assert!(fs::read_to_string(&saved.path).unwrap().contains(&format!(
            "const data = {ARGOS_DATA_START}{{}}{ARGOS_DATA_END};"
        )));
        let listed = write_html_with_template(
            &tmp.0,
            &template_args("列", json!(["甲", "乙"])),
            Some(&memo),
        )
        .unwrap();
        assert!(fs::read_to_string(&listed.path).unwrap().contains(&format!(
            "{ARGOS_DATA_START}[\"甲\",\"乙\"]{ARGOS_DATA_END}"
        )));
    }

    #[test]
    fn cut_off_tool_arguments_are_not_an_empty_object() {
        let cut = r#"{"filename":"図","template_note_id":"note-1","data":{"name":"山田""#;
        let err = parse_create_html_arguments(cut).unwrap_err();
        assert!(err.contains("JSON"), "{err}");
        assert!(err.contains("もう一度"), "{err}");
        assert!(parse_create_html_arguments("").is_err());
        assert!(parse_create_html_arguments("null").is_err());
        assert!(parse_create_html_arguments("[1]").is_err());
        let html = r#"{"filename":"a","html":"<p>…（長いので省略しました）</p>"}"#;
        let parsed = parse_create_html_arguments(html).unwrap();
        assert!(parsed["html"].as_str().unwrap().contains('<'));
        let tmp = Tmp::new();
        let err = write_html(
            &tmp.0,
            &json!({"filename": "図", "template_note_id": "missing"}),
        )
        .unwrap_err();
        assert!(err.contains("見つかりません"), "{err}");
        assert_nothing_saved(&tmp.0, &err);
    }

    #[test]
    fn full_html_path_is_unchanged_when_no_template_is_requested() {
        let tmp = Tmp::new();
        let html = page("<p>山田<太郎></p>");
        let saved = write_html(
            &tmp.0,
            &json!({"filename": "手数料", "html": html, "data": {"ignored": true}}),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&saved.path).unwrap(), html);
        let blank_id = write_html(
            &tmp.0,
            &json!({"filename": "次", "template_note_id": "  ", "html": page("<p>b</p>")}),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&blank_id.path).unwrap(),
            page("<p>b</p>")
        );
        let both = write_html_with_template(
            &tmp.0,
            &json!({
                "filename": "両方",
                "template_note_id": "note-1",
                "html": page("<p>c</p>"),
                "data": {"a": 1}
            }),
            Some(&chart_template(&slot_page())),
        )
        .unwrap_err();
        assert!(both.contains("どれか1つだけ"), "{both}");
        assert!(!output_dir(&tmp.0).join("両方.html").exists());
    }

    #[test]
    fn oversized_template_or_filled_page_saves_nothing() {
        let tmp = Tmp::new();
        let huge = format!(
            "<script>{}{ARGOS_DATA_MARKER}</script>",
            "あ".repeat(MAX_HTML_BYTES)
        );
        let err = write_html_with_template(
            &tmp.0,
            &template_args("大", json!({"a": 1})),
            Some(&chart_template(&huge)),
        )
        .unwrap_err();
        assert!(err.contains("大きすぎ"), "{err}");
        assert!(err.contains("ひな形が原因"), "{err}");
        assert_nothing_saved(&tmp.0, &err);
        let room = MAX_HTML_BYTES - 80;
        let tight = format!("<script>{}{ARGOS_DATA_MARKER}</script>", "a".repeat(room));
        let err = write_html_with_template(
            &tmp.0,
            &template_args("大", json!({"text": "b".repeat(200)})),
            Some(&chart_template(&tight)),
        )
        .unwrap_err();
        assert!(err.contains("data を入れると"), "{err}");
        assert!(!err.contains("ひな形が原因"), "{err}");
        assert_nothing_saved(&tmp.0, &err);
    }

    #[test]
    fn fence_changes_need_an_explicit_ok() {
        let fence = "<p>/*ARGOS_DATA*/</p>\n";
        let before = format!("前\n```html\n{fence}```\n後");
        let prose = format!("前を直した\n```html\n{fence}```\n後");
        assert!(!html_fences_differ(&before, &prose));
        let changed = format!("前\n```html\n<p>直した</p>\n```\n後");
        assert!(html_fences_differ(&before, &changed));
        assert!(html_fences_differ(&before, "前\n後"));
        assert!(!html_fences_differ("前", "後"));
        for text in [
            "OK",
            "ok",
            "ＯＫ",
            "okay",
            "了解",
            "了解です",
            "了解しました",
            "承知しました",
            "オッケー",
            "オーケー",
            "反映して",
            "反映してください",
            "書き戻して",
            "ノートに反映して",
            "了解。",
            "OK！",
            "  反映してください  ",
            "OKです",
            "ＯＫです",
            "okです",
            "OK.",
            "わかりました",
            "分かりました",
        ] {
            assert!(
                user_approved_template_writeback(text),
                "{text} should allow write-back"
            );
        }
        for text in [
            "",
            "大丈夫？",
            "了解？",
            "OK?",
            "OKです？",
            "はい？",
            "相続人全員の了解",
            "裁判所の承認",
            "民法を適用して",
            "名前は直さないで了解",
            "はい",
            "うん",
            "それで",
            "お願いします",
            "この内容で了解",
            "OK、ノートに書き戻してください",
            "相続関係図を作って",
            "notebook",
        ] {
            assert!(
                !user_approved_template_writeback(text),
                "{text} should not allow write-back"
            );
        }
    }

    #[test]
    fn template_writeback_keeps_exactly_one_marker() {
        let template = "説明\n```html\n<p>/*ARGOS_DATA*/</p>\n```\n";
        let filled = "説明\n```html\n<p>{\"name\":\"山田\"}</p>\n```\n";
        let two = "説明\n```html\n<p>/*ARGOS_DATA*/ /*ARGOS_DATA*/</p>\n```\n";
        let removed = "説明だけ。データは入れない。";
        let fixed =
            "説明\n```html\n<p class=\"x\"></p>\n<script>const d = /*ARGOS_DATA*/;</script>\n```\n";
        let filled_msg = template_writeback_block(template, filled).unwrap();
        assert!(filled_msg.contains("/*ARGOS_DATA*/"), "{filled_msg}");
        assert!(filled_msg.contains("名前"), "{filled_msg}");
        assert!(filled_msg.contains("保存しません"), "{filled_msg}");
        assert!(filled_msg.contains("手で直す"), "{filled_msg}");
        assert!(template_writeback_block(template, two).is_some());
        assert!(template_writeback_block(template, removed).is_some());
        assert!(template_writeback_block(template, fixed).is_none());
        assert!(user_approved_template_writeback("OK"));
        let two_fences =
            "```html\n<p>/*ARGOS_DATA*/</p>\n```\n```html\n<p>/*ARGOS_DATA*/</p>\n```\n";
        assert!(template_writeback_block(two_fences, filled).is_some());
        let unclosed = "```html\n<p>/*ARGOS_DATA*/</p>\n";
        assert!(template_writeback_block(unclosed, filled).is_some());
        assert!(template_writeback_block(two_fences, fixed).is_none());
        assert!(template_writeback_block(unclosed, fixed).is_none());
        let plain = "ただのメモです。";
        assert!(template_writeback_block(plain, "直したメモです。").is_none());
        let calculator = "```html\n<p>計算</p>\n```\n";
        assert!(template_writeback_block(calculator, "```html\n<p>計算2</p>\n```\n").is_none());
        assert!(template_writeback_block(calculator, "計算アプリの説明だけ").is_none());
        let forgotten = "```html\n<p>図</p>\n```\n";
        assert!(template_writeback_block(forgotten, fixed).is_none());
        assert!(template_writeback_block(forgotten, two).is_some());
    }

    fn script_fence(tail: &str) -> String {
        format!("```html\n<script>const d = /*ARGOS_DATA*/{tail}</script>\n```\n")
    }

    #[test]
    fn template_writeback_rejects_a_literal_after_the_marker() {
        let before = "```html\n<p>old</p>\n```\n";
        let rejected = [
            script_fence(" {\"people\": []}"),
            script_fence("[]"),
            script_fence(" \"\""),
            script_fence(" ''"),
            script_fence(" 0"),
            script_fence("-2"),
            script_fence(" true"),
            script_fence("false"),
            script_fence("\nnull"),
            script_fence(" undefined"),
            script_fence(" void 0"),
            script_fence(" NaN"),
            script_fence(" `[]`"),
            script_fence(" people"),
            script_fence(".5"),
            script_fence(" +1"),
            script_fence(" /*c*/ {}"),
            script_fence(" //c\n{}"),
            script_fence(" || {}"),
            script_fence(" ?? {}"),
            script_fence(" sample"),
            script_fence("\n("),
            script_fence("\n["),
            script_fence("\n`"),
            script_fence("\n+"),
            script_fence("\n-"),
            script_fence("\n/"),
            script_fence("\n.5"),
            script_fence("\n{"),
            script_fence("\n\""),
            script_fence("\n'"),
            script_fence("\n1"),
            script_fence("\ntrue"),
            script_fence("\nfalse"),
            script_fence("\nundefined"),
            script_fence("\nNaN"),
            script_fence("\nvoid 0"),
            script_fence("\nin "),
            script_fence("\ninstanceof "),
        ];
        for after in &rejected {
            let msg = template_writeback_block(before, after).expect(after);
            assert!(msg.contains("初期値"), "{after}\n{msg}");
            assert!(msg.contains("const d = /*ARGOS_DATA*/;"), "{msg}");
            assert!(msg.contains("ノートは変更していません"), "{msg}");
            assert!(msg.contains("利用者はノートを手で直す"), "{msg}");
            assert!(!msg.contains("秀平") && !msg.contains("吉田"), "{msg}");
            assert!(template_marker_value_block(after).is_some(), "{after}");
        }
        let accepted = [
            script_fence(";"),
            script_fence(","),
            script_fence(")"),
            script_fence("]"),
            script_fence("}"),
            script_fence(".people"),
            script_fence(""),
            script_fence("</SCRIPT>"),
            script_fence(" /* keep */ ;"),
            script_fence(" // keep\r\n;"),
            script_fence("\r\n;"),
            script_fence("\u{3000};"),
            script_fence("\u{00A0};"),
            script_fence("\u{200B};"),
            "```html\n<script>const d = /*ARGOS_DATA*/\n```\n".to_string(),
            script_fence("\nconst title = '関係図'"),
            script_fence("\ndraw(d)"),
            script_fence("\r\nconst title = '関係図'"),
            script_fence("\r\ndraw(d)"),
            script_fence(" // データ\nconst title = '関係図'"),
            script_fence(" // データ\r\ndraw(d)"),
            script_fence("\n_hidden"),
            script_fence("\n$el"),
            script_fence("\n関係"),
            script_fence("\ninput"),
        ];
        for after in &accepted {
            assert!(template_writeback_block(before, after).is_none(), "{after}");
            assert!(template_marker_value_block(after).is_none(), "{after}");
        }
        let js = "```js\nconst d = /*ARGOS_DATA*/ undefined;\n```\n";
        assert!(template_marker_value_block(js).is_none(), "{js}");
    }

    #[test]
    fn fill_refuses_a_value_after_the_marker_and_saves_nothing() {
        let tmp = Tmp::new();
        let leaks = [
            "<script>const d = /*ARGOS_DATA*/ undefined;</script>",
            "<script>const d = /*ARGOS_DATA*/.5;</script>",
            "<script>const d = /*ARGOS_DATA*/ +1;</script>",
            "<script>const d = /*ARGOS_DATA*/ `[]`;</script>",
            "<script>const d = /*ARGOS_DATA*/ || {};</script>",
            "<script>const d = /*ARGOS_DATA*/ ?? {};</script>",
            "<script>const d = /*ARGOS_DATA*/ /*c*/ {};</script>",
            "<script>const d = /*ARGOS_DATA*/\nundefined;</script>",
            "<script>const d = /*ARGOS_DATA*/\n{ };</script>",
        ];
        for body in leaks {
            let err = write_html_with_template(
                &tmp.0,
                &template_args("図", json!({"people": []})),
                Some(&chart_template(body)),
            )
            .unwrap_err();
            assert!(err.contains("初期値"), "{body}\n{err}");
            assert!(err.contains("const d = /*ARGOS_DATA*/;"), "{err}");
            assert!(err.contains("利用者はノートを手で直す"), "{err}");
            assert!(err.contains("保存しません"), "{err}");
            assert!(!err.contains("秀平") && !err.contains("吉田"), "{err}");
            assert_nothing_saved(&tmp.0, &err);
        }
        let saved = write_html_with_template(
            &tmp.0,
            &template_args("図", json!({"people": []})),
            Some(&chart_template(
                "<script>const d = /*ARGOS_DATA*/.people;</script>",
            )),
        )
        .unwrap();
        assert!(fs::read_to_string(&saved.path).unwrap().contains(".people"));
        let statement = write_html_with_template(
            &tmp.0,
            &template_args("文", json!({"people": []})),
            Some(&chart_template(
                "<script>const d = /*ARGOS_DATA*/\nconst title = '関係図';</script>",
            )),
        )
        .unwrap();
        let written = fs::read_to_string(&statement.path).unwrap();
        assert!(written.contains("const title"), "{written}");
        assert!(written.contains("関係図"), "{written}");
    }

    #[test]
    fn template_path_fills_html_from_output_and_search_folders() {
        let tmp = Tmp::new();
        let output = output_dir(&tmp.0);
        fs::create_dir_all(&output).unwrap();
        let template = "<script>const data = /*ARGOS_DATA*/;</script>";
        fs::write(output.join("ひな形.html"), template).unwrap();
        let html = read_html_template_file(&tmp.0, &[], &[], "ひな形.html").unwrap();
        assert_eq!(html, template);
        let saved = write_html_with_template(
            &tmp.0,
            &json!({
                "filename": "図",
                "template_path": "ひな形.html",
                "data": {"n": 1}
            }),
            Some(&html),
        )
        .unwrap();
        let written = fs::read_to_string(&saved.path).unwrap();
        assert!(
            written.contains(&format!("{ARGOS_DATA_START}{{\"n\":1}}{ARGOS_DATA_END}")),
            "{written}"
        );

        let docs = tmp.0.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let search = docs.join("chart.htm");
        fs::write(&search, template).unwrap();
        let from_search =
            read_html_template_file(&tmp.0, &[docs.clone()], &[], search.to_str().unwrap())
                .unwrap();
        assert_eq!(from_search, template);
        let saved_search = write_html_with_template(
            &tmp.0,
            &json!({
                "filename": "検索図",
                "template_path": search.to_str().unwrap(),
                "data": {"n": 2}
            }),
            Some(&from_search),
        )
        .unwrap();
        assert!(fs::read_to_string(&saved_search.path)
            .unwrap()
            .contains("{\"n\":2}"));
    }

    #[test]
    fn template_path_rejects_missing_non_html_traversal_and_outside() {
        let tmp = Tmp::new();
        let output = output_dir(&tmp.0);
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("メモ.txt"), "<p>x</p>").unwrap();
        let missing = read_html_template_file(&tmp.0, &[], &[], "ない.html").unwrap_err();
        assert!(missing.contains("見つかりません"), "{missing}");
        let txt = read_html_template_file(&tmp.0, &[], &[], "メモ.txt").unwrap_err();
        assert!(txt.contains(".html"), "{txt}");
        let dotted = output.join("..").join("outside.html");
        fs::write(
            tmp.0.join("outside.html"),
            "<script>/*ARGOS_DATA*/</script>",
        )
        .unwrap();
        let traversal =
            read_html_template_file(&tmp.0, &[], &[], dotted.to_str().unwrap()).unwrap_err();
        assert!(traversal.contains("外"), "{traversal}");
        let outside = tmp.0.join("outside.html");
        let outside_err =
            read_html_template_file(&tmp.0, &[], &[], outside.to_str().unwrap()).unwrap_err();
        assert!(outside_err.contains("外"), "{outside_err}");
        let both = write_html(
            &tmp.0,
            &json!({
                "filename": "両方",
                "html": page("<p>a</p>"),
                "template_path": "ひな形.html",
                "data": {"a": 1}
            }),
        )
        .unwrap_err();
        assert!(both.contains("どれか1つだけ"), "{both}");
        let note_and_path = write_html_with_template(
            &tmp.0,
            &json!({
                "filename": "両方",
                "template_note_id": "note-1",
                "template_path": "ひな形.html",
                "data": {"a": 1}
            }),
            Some(&chart_template(&slot_page())),
        )
        .unwrap_err();
        assert!(note_and_path.contains("どれか1つだけ"), "{note_and_path}");
        assert!(!output.join("両方.html").exists());
    }

    #[test]
    fn template_path_rejects_excluded_subdirectory_but_allows_siblings() {
        let tmp = Tmp::new();
        let docs = tmp.0.join("docs");
        let secret = docs.join("secret");
        fs::create_dir_all(&secret).unwrap();
        let template = "<script>const data = /*ARGOS_DATA*/;</script>";
        let hidden = secret.join("hidden.html");
        let visible = docs.join("open.html");
        fs::write(&hidden, template).unwrap();
        fs::write(&visible, template).unwrap();
        let excludes = vec![secret.to_string_lossy().into_owned()];
        let hidden_err =
            read_html_template_file(&tmp.0, &[docs.clone()], &excludes, hidden.to_str().unwrap())
                .unwrap_err();
        assert!(hidden_err.contains("除外"), "{hidden_err}");
        let allowed = read_html_template_file(
            &tmp.0,
            &[docs.clone()],
            &excludes,
            visible.to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(allowed, template);
        let canon_hidden = fs::canonicalize(&hidden).unwrap();
        let canon_err = read_html_template_file(
            &tmp.0,
            &[docs.clone()],
            &[canon_hidden
                .parent()
                .unwrap()
                .to_string_lossy()
                .into_owned()],
            hidden.to_str().unwrap(),
        )
        .unwrap_err();
        assert!(canon_err.contains("除外"), "{canon_err}");
    }

    #[cfg(unix)]
    #[test]
    fn template_path_rejects_a_symlink_outside_allowed_folders() {
        let tmp = Tmp::new();
        let output = output_dir(&tmp.0);
        fs::create_dir_all(&output).unwrap();
        let outside = tmp.0.join("outside.html");
        fs::write(&outside, "<script>/*ARGOS_DATA*/</script>").unwrap();
        std::os::unix::fs::symlink(&outside, output.join("link.html")).unwrap();
        let err = read_html_template_file(&tmp.0, &[], &[], "link.html").unwrap_err();
        assert!(err.contains("外"), "{err}");
    }

    #[test]
    fn data_only_edit_replaces_json_and_keeps_the_rest() {
        let tmp = Tmp::new();
        let memo = chart_template(&slot_page());
        let created = write_html_with_template(
            &tmp.0,
            &template_args("図", json!({"name": "甲"})),
            Some(&memo),
        )
        .unwrap();
        let original = fs::read_to_string(&created.path).unwrap();
        assert!(original.contains(ARGOS_DATA_START), "{original}");
        let edited = edit_html_at(
            &tmp.0,
            &json!({"filename": created.name, "data": {"name": "乙", "note": "A&B"}}),
            "2026-12-21 03-00-00",
        )
        .unwrap();
        let written = fs::read_to_string(&edited.saved.path).unwrap();
        assert_eq!(fs::read_to_string(&created.path).unwrap(), original);
        assert!(written.starts_with("<p id=\"chart\"></p>\n<script>const data = "));
        assert!(written.contains(&format!(
            "{ARGOS_DATA_START}{{\"name\":\"乙\",\"note\":\"A\\u0026B\"}}{ARGOS_DATA_END}"
        )));
        assert!(written.ends_with(";</script>\n") || written.contains(";</script>"));
        let prefix = original.split(ARGOS_DATA_START).next().unwrap();
        let suffix = original.split(ARGOS_DATA_END).nth(1).unwrap();
        assert!(written.starts_with(prefix), "{written}");
        assert!(written.ends_with(suffix), "{written}");
        assert_eq!(edited.source_name, created.name);
    }

    #[test]
    fn data_only_edit_refuses_missing_duplicate_markers_and_oversize() {
        let tmp = Tmp::new();
        let plain = write_html(
            &tmp.0,
            &json!({"filename": "素", "html": page("<p>印なし</p>")}),
        )
        .unwrap();
        let missing = edit_html_at(
            &tmp.0,
            &json!({"filename": plain.name, "data": {"a": 1}}),
            "2026-12-21 03-00-00",
        )
        .unwrap_err();
        assert!(missing.contains("1組ありません"), "{missing}");
        assert!(missing.contains("edit_html"), "{missing}");
        let twice = format!(
            "<p>{}{{\"a\":1}}{}</p><p>{}{{\"b\":2}}{}</p>",
            ARGOS_DATA_START, ARGOS_DATA_END, ARGOS_DATA_START, ARGOS_DATA_END
        );
        let dup_file = write_html(&tmp.0, &json!({"filename": "二重", "html": twice})).unwrap();
        let dup = edit_html_at(
            &tmp.0,
            &json!({"filename": dup_file.name, "data": {"a": 1}}),
            "2026-12-21 03-00-00",
        )
        .unwrap_err();
        assert!(dup.contains("2組以上"), "{dup}");
        let both = edit_html_at(
            &tmp.0,
            &json!({
                "filename": plain.name,
                "html": page("<p>新</p>"),
                "data": {"a": 1}
            }),
            "2026-12-21 03-00-00",
        )
        .unwrap_err();
        assert!(both.contains("同時に渡せません"), "{both}");

        let room = MAX_HTML_BYTES - 80;
        let tight = format!(
            "<script>{}{}{}{}</script>",
            "a".repeat(room),
            ARGOS_DATA_START,
            "{}",
            ARGOS_DATA_END
        );
        let tight_file = write_html(&tmp.0, &json!({"filename": "際", "html": tight})).unwrap();
        let over = edit_html_at(
            &tmp.0,
            &json!({"filename": tight_file.name, "data": {"text": "b".repeat(200)}}),
            "2026-12-21 03-00-00",
        )
        .unwrap_err();
        assert!(over.contains("大きすぎ"), "{over}");
        assert_eq!(
            fs::read_dir(tmp.0.join(OUTPUT_DIR_NAME))
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .ok()
                        .and_then(|entry| entry.path().extension().map(|ext| ext == "html"))
                        .unwrap_or(false)
                })
                .count(),
            3
        );
    }

    fn bundled_memo(name: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../src/features/notes/bundled")
            .join(name);
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
    }

    fn assert_bundled_round_trip(file: &str, sample: Value, updated: Value) {
        let tmp = Tmp::new();
        let memo = bundled_memo(file);
        let saved = write_html_with_template(
            &tmp.0,
            &json!({
                "filename": "ひな形",
                "template_note_id": "bundled",
                "data": sample
            }),
            Some(&memo),
        )
        .unwrap_or_else(|err| panic!("{file}: {err}"));
        let written = fs::read_to_string(&saved.path).unwrap();
        assert!(written.contains(ARGOS_DATA_START), "{file}: {written}");
        assert!(written.contains(ARGOS_DATA_END), "{file}");
        assert!(
            !written.contains(ARGOS_DATA_MARKER),
            "{file}: leftover marker"
        );
        let edited = edit_html_at(
            &tmp.0,
            &json!({"filename": saved.name, "data": updated}),
            "2026-12-21 03-00-00",
        )
        .unwrap_or_else(|err| panic!("{file} re-edit: {err}"));
        let again = fs::read_to_string(&edited.saved.path).unwrap();
        let prefix = written.split(ARGOS_DATA_START).next().unwrap();
        let suffix = written.split(ARGOS_DATA_END).nth(1).unwrap();
        assert!(again.starts_with(prefix), "{file}");
        assert!(again.ends_with(suffix), "{file}");
        assert_ne!(again, written, "{file}");
    }

    #[test]
    fn create_and_edit_html_report_inheritance_chart_findings() {
        let tmp = Tmp::new();
        let memo = bundled_memo("sozoku-kankei.md");
        let created = exec_create_with_template(
            &tmp.0,
            &json!({
                "filename": "相続関係図",
                "template_note_id": "bundled",
                "data": {
                    "decedent": "p1",
                    "persons": [
                        {"id": "p1", "name": "被相続人", "kind": "dec"},
                        {"id": "p1", "name": "別人"}
                    ]
                }
            }),
            Some(&memo),
        );
        assert!(created.saved.is_some(), "{}", created.message);
        assert!(
            created.message.contains("データの確認"),
            "{}",
            created.message
        );
        assert!(created.message.contains("重複"), "{}", created.message);
        assert!(created.message.contains("edit_html"), "{}", created.message);
        assert!(!created.message.contains("秀平") && !created.message.contains("吉田"));

        let other = exec_create_with_template(
            &tmp.0,
            &json!({
                "filename": "時系列",
                "template_note_id": "bundled",
                "data": {
                    "title": "時系列表",
                    "rows": [{"when": "令和5年4月1日", "event": "契約"}]
                }
            }),
            Some(&bundled_memo("jikeiretsu.md")),
        );
        assert!(other.saved.is_some(), "{}", other.message);
        assert!(!other.message.contains("データの確認"), "{}", other.message);

        let raw = exec_create(
            &tmp.0,
            &json!({"filename": "計算", "html": page("<p>計算</p>"), "data": {"persons": []}}),
        );
        assert!(raw.saved.is_some());
        assert!(!raw.message.contains("データの確認"), "{}", raw.message);

        let saved = created.saved.unwrap();
        let edited = exec_edit(
            &tmp.0,
            &json!({
                "filename": saved.name,
                "data": {
                    "decedent": "p1",
                    "persons": [
                        {"id": "p1", "name": "被相続人", "kind": "dec"},
                        {"id": "p2", "name": "長男", "of": "p1"},
                        {"id": "p3", "name": "孫", "of": "p2", "role": "代襲相続人"},
                        {"id": "p9", "name": "知人"}
                    ]
                }
            }),
        );
        assert!(edited.contains("データの確認"), "{edited}");
        assert!(edited.contains("死亡日"), "{edited}");
        assert!(edited.contains("代襲相続"), "{edited}");
        assert!(edited.contains("p9"), "{edited}");
        assert!(edited.contains(OFFICE_MARKER), "{edited}");
    }

    #[test]
    fn bundled_html_templates_fill_and_round_trip() {
        assert_bundled_round_trip(
            "sozoku-kankei.md",
            json!({
                "title": "相続関係図",
                "decedent": "p1",
                "date": "令和8年1月1日",
                "author": "利用者",
                "persons": [
                    {"id": "p1", "name": "被相続人", "rel": "本人", "kind": "dec"},
                    {"id": "p2", "name": "配偶者", "rel": "配偶者", "kind": "heir"},
                    {"id": "p3", "name": "子", "rel": "子", "kind": "ren", "of": "p1"}
                ],
                "marriages": [{"id": "m1", "a": "p1", "b": "p2"}]
            }),
            json!({
                "title": "相続関係図",
                "decedent": "p1",
                "date": "令和8年1月2日",
                "author": "利用者",
                "persons": [
                    {"id": "p1", "name": "被相続人", "rel": "本人", "kind": "dec"}
                ],
                "marriages": []
            }),
        );
        assert_bundled_round_trip(
            "jikeiretsu.md",
            json!({
                "title": "時系列表",
                "caseName": "貸金返還請求事件",
                "date": "令和8年1月1日",
                "author": "利用者",
                "rows": [{"when": "令和5年4月1日", "event": "契約", "parties": "原告・被告", "evidence": "甲1", "note": ""}]
            }),
            json!({
                "title": "時系列表",
                "caseName": "貸金返還請求事件",
                "date": "令和8年1月2日",
                "author": "利用者",
                "rows": []
            }),
        );
        assert_bundled_round_trip(
            "kankei-zu.md",
            json!({
                "title": "相関図",
                "date": "令和8年1月1日",
                "nodes": [
                    {"id": "n1", "name": "原告", "role": "売主"},
                    {"id": "n2", "name": "被告", "role": "買主"}
                ],
                "edges": [{"from": "n1", "to": "n2", "label": "売買契約"}]
            }),
            json!({
                "title": "相関図",
                "date": "令和8年1月2日",
                "nodes": [{"id": "n1", "name": "原告", "role": "売主"}],
                "edges": []
            }),
        );
        assert_bundled_round_trip(
            "zaisan-mokuroku.md",
            json!({
                "title": "遺産目録",
                "asOf": "令和8年1月1日",
                "date": "令和8年1月2日",
                "author": "利用者",
                "realEstateLand": [{"location": "所在", "lot": "1番", "category": "宅地", "area": "100", "value": 1000000}],
                "realEstateBuilding": [],
                "cash": [{"bank": "銀行", "branch": "本店", "kind": "普通", "account": "123", "balance": 50000}],
                "securities": [],
                "insurance": [],
                "movables": [],
                "debts": [{"creditor": "債権者", "kind": "借入", "detail": "契約", "balance": 20000}]
            }),
            json!({
                "title": "財産目録",
                "asOf": "令和8年1月1日",
                "date": "令和8年1月3日",
                "author": "利用者",
                "cash": [],
                "debts": []
            }),
        );
        assert_bundled_round_trip(
            "songai-keisan.md",
            json!({
                "caseName": "損害賠償請求事件",
                "parties": "原告・被告",
                "asOf": "令和8年1月1日",
                "date": "令和8年1月2日",
                "positive": [{"item": "治療費", "amount": 100000}],
                "negative": [{"item": "休業損害", "amount": 50000}],
                "consolation": [{"item": "入通院慰謝料", "amount": 30000}],
                "faultPercent": 20,
                "paid": [{"item": "既払金", "amount": 10000}],
                "lawyerFee": 17000,
                "delayFrom": "令和7年1月1日",
                "delayRate": "年3パーセント"
            }),
            json!({
                "caseName": "損害賠償請求事件",
                "parties": "原告・被告",
                "asOf": "令和8年1月1日",
                "date": "令和8年1月3日",
                "positive": [{"item": "治療費", "amount": 80000}],
                "faultPercent": 0
            }),
        );
        assert_bundled_round_trip(
            "jukyosho-chosa.md",
            json!({
                "caseNumber": "令和8年(ハ)第1号",
                "caseName": "貸金返還請求事件",
                "nextDate": "令和8年2月1日",
                "court": "〇〇簡易裁判所 御中",
                "date": "令和8年1月10日",
                "investigator": "利用者",
                "relation": "訴訟代理人事務員",
                "recipient": "被告",
                "addressKind": "complaint",
                "conclusion": "absent",
                "investigatedAt": "令和8年1月9日",
                "ampm": "午後",
                "hour": "3",
                "place": "調査場所",
                "nameplate": "none",
                "mailbox": "none",
                "meter": "stopped",
                "remarks": "特記なし",
                "interviewee": "隣人",
                "interview": "転居したと聞いた"
            }),
            json!({
                "caseNumber": "令和8年(ハ)第1号",
                "caseName": "貸金返還請求事件",
                "nextDate": "令和8年2月1日",
                "court": "〇〇地方裁判所 御中",
                "date": "令和8年1月11日",
                "investigator": "利用者",
                "relation": "本人",
                "recipient": "被告",
                "addressKind": "application",
                "applicationDate": "令和8年1月5日",
                "conclusion": "resident",
                "investigatedAt": "令和8年1月10日",
                "ampm": "午前",
                "hour": "10",
                "place": "調査場所",
                "nameplate": "present",
                "nameplateName": "表札名",
                "mailbox": "present",
                "mail": "present",
                "meter": "running",
                "remarks": "",
                "interviewee": "本人",
                "interview": "居住を確認した"
            }),
        );
    }
}
