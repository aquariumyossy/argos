//! LLM tool-calling: index search and unit preview.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::TimeZone;
use parking_lot::{Condvar, Mutex};
use serde_json::{json, Value};

use crate::db::LlmSourceRow;
use crate::llm::context::format_sources;
pub use crate::llm::create_html::{TOOL_CREATE_HTML, TOOL_EDIT_HTML};
pub use crate::llm::create_office::{TOOL_CREATE_DOCX, TOOL_CREATE_XLSX};
pub use crate::llm::folder_list::TOOL_LIST_FOLDERS;
pub use crate::llm::indexed_office::TOOL_COPY_INDEXED_OFFICE;
pub use crate::llm::output_files::TOOL_OUTPUT_FILE;
pub use crate::llm::scan_edit::TOOL_EDIT_SCAN;
use crate::search::{self, SearchHit};
use crate::state::AppState;

pub const TOOL_SEARCH: &str = "search_index";
/// Public web only. Offered when this thread's index search is off and web search is on.
/// `search_index` must not be offered then, and web search otherwise runs only as its sidecar.
pub const TOOL_SEARCH_WEB: &str = "search_web";
pub const TOOL_LAW: &str = "law_article";
/// Articles accepted in one `law_article` call.
pub const MAX_LAW_ARTICLES: usize = 10;
/// `law_article` calls accepted in one answer. Separate from web search and tool rounds.
pub const MAX_LAW_CALLS: usize = 10;
pub const TOOL_LIST_CALENDAR: &str = "list_calendar";
pub const TOOL_READ: &str = "read_unit";
pub const TOOL_LOOK_IMAGE: &str = "look_image";
pub const TOOL_READ_URL: &str = "read_url";
pub const TOOL_LIST_NOTES: &str = "list_notes";
pub const TOOL_READ_NOTE: &str = "read_note";
pub const TOOL_CREATE_NOTE: &str = "create_note";
pub const TOOL_WRITE_NOTE: &str = "write_note";
pub const TOOL_EDIT_OFFICE: &str = "edit_office";
pub const MAX_TOOL_ROUNDS: usize = 8;

/// Shown alone when the no-tools final call fails or comes back empty.
pub fn tool_round_limit_notice(max_rounds: usize) -> String {
    format!(
        "ツール往復が上限の {max_rounds} 回に達したため、残りの操作はしていません。続きはもう一度指示してください。"
    )
}

/// Shown with the answer after that final call succeeds.
pub fn tool_round_limit_short_notice(max_rounds: usize) -> String {
    format!(
        "ツール往復が上限の {max_rounds} 回に達したため、続きの操作はせず、ここまでの資料で答えています。"
    )
}

pub struct RoundLimitAnswer {
    pub text: String,
    /// Set only when `text` is the model's answer, not the fallback notice.
    pub notice: Option<String>,
}

/// Keep a real answer and a short notice. An empty or missing body is the long notice alone.
pub fn round_limit_answer(body: Option<&str>, max_rounds: usize) -> RoundLimitAnswer {
    if let Some(text) = body.filter(|text| !text.trim().is_empty()) {
        RoundLimitAnswer {
            text: text.to_string(),
            notice: Some(tool_round_limit_short_notice(max_rounds)),
        }
    } else {
        RoundLimitAnswer {
            text: tool_round_limit_notice(max_rounds),
            notice: None,
        }
    }
}

/// The no-tools final call failed. Name the cause in Japanese, without secrets from `error`.
pub fn round_limit_failure(max_rounds: usize, error: &str) -> RoundLimitAnswer {
    let reason = round_limit_failure_reason(error);
    RoundLimitAnswer {
        text: format!(
            "ツール往復が上限の {max_rounds} 回に達したため、残りの操作はしていません。続きの回答は失敗しました（{reason}）。続きはもう一度指示してください。"
        ),
        notice: None,
    }
}

fn round_limit_failure_reason(error: &str) -> String {
    let l = error.to_lowercase();
    // `error` is already a fixed Japanese message. A status is named only when that
    // message contains our own `（HTTP n）` clause. Raw server text is not parsed.
    if let Some(clause) = crate::llm::http_error::owned_status_clause(error) {
        return clause;
    }
    if error.contains("API キーが拒否") {
        return "サーバが認証を拒否しました".into();
    }
    if error.contains("指定したモデルが見つかりません") {
        return "指定したモデルが見つかりません".into();
    }
    if error.contains("字に達しても答えが出ない") {
        return "思考が長く続いたため止めました".into();
    }
    if error.contains("思考を閉じられず") {
        return "思考を閉じられず止めました".into();
    }
    if error == crate::llm::http_error::CONTEXT_TOO_LONG_ERROR
        || l.contains("コンテキスト長")
        || l.contains("コンテキストに対して長すぎ")
        || l.contains("context length")
        || l.contains("context window")
        || l.contains("n_ctx")
        || l.contains("too many tokens")
        || l.contains("prompt is too long")
        || l.contains("maximum context")
    {
        return "コンテキストが長すぎます".into();
    }
    if l.contains("タイムアウト")
        || l.contains("時間切れ")
        || l.contains("timed out")
        || l.contains("timeout")
    {
        return "応答が時間切れになりました".into();
    }
    if l.contains("接続が切れ") {
        return "サーバとの接続が切れました".into();
    }
    if l.contains("混雑しています") {
        return "サーバが混雑しています".into();
    }
    if l.contains("接続できません")
        || l.contains("届きません")
        || l.contains("connection refused")
        || l.contains("connect")
        || l.contains("dns")
        || l.contains("os error 10060")
        || l.contains("os error 10061")
    {
        return "サーバに接続できません".into();
    }
    "応答を受け取れませんでした".into()
}

pub const MAX_READ_URL_PER_ROUND: usize = 2;
pub const LLM_SEARCH_K_MAX: usize = 16;
/// Body length per search hit. Deliberately small: a search round returns up to `k`
/// hits, and the model is expected to call `read_unit` on the one it actually needs.
const TOOL_BODY_CAP: usize = 1_200;
/// `read_unit` is a deliberate request for one specific paragraph, so it may be longer.
const READ_BODY_CAP: usize = 6_000;
/// Units accepted in one `read_unit` call. Extra targets are named and left unread.
pub const MAX_READ_UNITS: usize = 8;
/// Combined body characters returned by one multi-unit `read_unit` call.
pub const MAX_READ_BATCH_CHARS: usize = 24_000;
/// Search phrases accepted in one `search_index` call.
pub const MAX_SEARCH_QUERIES: usize = 8;
/// `search_index` hits shown at [`TOOL_BODY_CAP`]. Later ones are shorter; `read_unit` has the rest.
const SEARCH_FULL_HITS: usize = 8;
/// Search terms run together, up to this many at a time. Result order stays the serial order.
const SEARCH_QUERY_CONCURRENCY: usize = 4;
/// Extra model rounds kept after the tool-result budget is spent, so finishing tools can still run.
pub const MAX_POST_BUDGET_ROUNDS: usize = 3;
/// Fixed refusal when a retrieval tool is called after the tool-result budget is spent.
pub const BUDGET_RESEARCH_REFUSAL: &str =
    "ツール結果の上限に達したため、検索や読み取りはできません。手元の結果で仕上げてください。";
const SEARCH_TAIL_BODY_CAP: usize = 300;
/// Paragraphs of the same file returned per search round. A statute file holds hundreds
/// of articles and a contract many clauses, so one unit per file loses the rest.
const UNITS_PER_FILE: usize = 3;
/// Cap on simultaneous thread folder scopes (each prefix is a separate index search).
pub const MAX_THREAD_SCOPES: usize = 8;

fn calendar_tool_description(index_search: bool) -> &'static str {
    if index_search {
        "このPCの予定表。予定・期日・会議はこちら（索引の期間はファイル用）。資料は search_index。"
    } else {
        "このPCの予定表。予定・期日・会議・今日・今週・明日。"
    }
}

fn read_url_tool_description(index_search: bool) -> &'static str {
    if index_search {
        "公開ウェブの URL 本文。検索スニペットで足りないときだけ。貼付 URL は呼ばない。最大2件。"
    } else {
        "公開ウェブの URL 本文。search_web のスニペットで足りないときだけ。"
    }
}

fn search_web_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_SEARCH_WEB,
            "description": "公開ウェブだけを検索する。索引・ファイル・メールは検索しない。添付出典で足りるときは呼ばない。\
    クエリは単語を空白区切り（例: 『解雇 有効性 裁判例』）。結果はスニペットであり（ウェブ）と付く。本文が必要な URL は read_url に渡す。",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "検索語（単語を空白区切り。\"...\" で完全一致、-語 で除外）" }
                },
                "required": ["query"]
            }
        }
    })
}

/// Index search on. Same schema as before this toggle existed.
pub fn tools_schema(
    web_search: bool,
    remote_index: bool,
    remote_only: bool,
    look_image: bool,
) -> Value {
    tools_schema_with(
        web_search,
        remote_index,
        remote_only,
        look_image,
        true,
        true,
    )
}

/// `index_search` is the per-thread flag. When it is false, `search_index` is left out.
/// Web search then uses one `search_web` tool instead of the `search_index` sidecar.
/// `calendar` is true only when `list_calendar` can return synced events.
pub fn tools_schema_with(
    web_search: bool,
    remote_index: bool,
    remote_only: bool,
    look_image: bool,
    index_search: bool,
    calendar: bool,
) -> Value {
    let _ = look_image;
    let mut search_desc = if remote_only && web_search {
        "別PC共有の索引とウェブを同時に検索。添付で足りるときは呼ばない。クエリ・期間・送信者・path_prefix と restrict の詳細は read_usage。"
    } else if remote_only {
        "別PC共有の索引だけを検索。添付で足りるときは呼ばない。クエリ・期間・path_prefix と restrict の詳細は read_usage。"
    } else if web_search {
        "索引（ファイルとメール）とウェブを同時に検索。添付で足りるときは呼ばない。クエリ・期間・送信者・ウェブ抜粋の扱いは read_usage。"
    } else {
        "索引（ファイルとメール）を検索。添付で足りるときは呼ばない。クエリ・期間・送信者・path_prefix と restrict の詳細は read_usage。"
    }
    .to_string();
    if remote_index && !remote_only {
        search_desc.push_str("別PC共有も対象（出典は（リモート））。");
    }
    let calendar_desc = calendar_tool_description(index_search);
    let mut tools = Vec::new();
    if index_search {
        tools.push(crate::llm::folder_list::tool_schema());
        tools.push(json!({
            "type": "function",
            "function": {
                "name": TOOL_SEARCH,
                "description": search_desc,
                "parameters": {
                    "type": "object",
                    "properties": {
                        "queries": {
                            "type": "array",
                            "minItems": 1,
                            "items": { "type": "string", "minLength": 1 },
                            "description": "複数の検索語。1回でまとめて検索し、結果を統合する。最大8件。索引のヒット件数上限は全語で共有する。各語は空白区切り。\"...\" で完全一致、-語 で除外。"
                        },
                        "path_prefix": {
                            "type": "string",
                            "description": "優先フォルダのフルパス。フォルダ内だけに限定するには restrict: true。"
                        },
                        "path_prefixes": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "優先フォルダ（複数）。restrict: true で限定。"
                        },
                        "restrict": {
                            "type": "boolean",
                            "description": "true なら指定フォルダ内だけ。"
                        },
                        "exts": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "pdf, docx, doc, xlsx, xls, txt, md, markdown, html, htm, json, jtd"
                        },
                        "k": { "type": "integer", "description": "件数（1〜16）" },
                        "after": {
                            "type": "string",
                            "description": "この日以降（YYYY-MM-DD、含む）。"
                        },
                        "before": {
                            "type": "string",
                            "description": "この日以前（YYYY-MM-DD、ローカル日付、含む）"
                        },
                        "from": {
                            "type": "string",
                            "description": "メール送信者の表示名（部分一致）。指定時はメールのみを検索する。"
                        },
                        "sort": {
                            "type": "string",
                            "description": "relevance（既定）または date（新しい順）。直近の一覧では date。"
                        }
                    },
                    "required": ["queries"]
                }
            }
        }));
    } else if web_search {
        tools.push(search_web_tool());
    }
    tools.push(json!({
            "type": "function",
            "function": {
                "name": TOOL_LAW,
                "description": "法令の条文本文を取得する。内蔵DBを先に使い、無い条は e-Gov から取得する。引用する条をすべて渡す。1回10条まで、1回答で10回まで。本文にない効果は書かない。取得できない条は要確認。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "articles": {
                            "type": "array",
                            "description": "取得する条文。最大10件。",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "law": { "type": "string", "description": "法令名。例: 民法、会社法、労基法、憲法" },
                                    "article": { "type": "string", "description": "条番号。例: 555、第555条、548の2" }
                                },
                                "required": ["law", "article"]
                            }
                        }
                    },
                    "required": ["articles"]
                }
            }
        }));
    if calendar {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": TOOL_LIST_CALENDAR,
                "description": calendar_desc,
                "parameters": {
                    "type": "object",
                    "properties": {
                        "after": { "type": "string", "description": "この日以降（YYYY-MM-DD）。省略時は今日。" },
                        "before": { "type": "string", "description": "この日以前（YYYY-MM-DD）。省略時は今日から14日後。" },
                        "query": { "type": "string", "description": "任意。空白区切りの語をすべて含む予定だけ（件名・場所・参加者・本文）。" }
                    }
                }
            }
        }));
    }
    tools.push(json!({
            "type": "function",
            "function": {
                "name": TOOL_READ,
                "description": "段落の本文を読む。既読 [n] は cite_no。根拠の条は articles。条の見出しが無い文書は start と end。末尾が […] で切れた出典の続きは paragraph_id。cite_nos と paragraph_ids で複数単位をまとめて読める（最大8件、合計24000字）。超えた分は読めなかった単位として返す。articles も範囲も省略すると保存された全文を返す。答える前に読み直す。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cite_no": {
                            "type": "integer",
                            "description": "出典番号 [n]。既読スタブや添付の原文を、この会話の保存分から読み直す。"
                        },
                        "cite_nos": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "まとめて読む出典番号。最大8件。条番号ではない。"
                        },
                        "articles": {
                            "type": "array",
                            "description": "読み直す条番号。例: [6, 7]。第6条の2 は \"6の2\"。文書にある条だけを原文のまま、文書の順で返す。無い番号では、ある条番号の一覧を返す。",
                            "items": { "type": ["integer", "string"], "description": "条番号。6 または \"6の2\"。" }
                        },
                        "start": {
                            "type": "integer",
                            "description": "文字範囲の開始（1文字目から、含む）。条の見出しが無い文書で使う。複数ページは ## nページ目 を含む書き起こしで数える。"
                        },
                        "end": {
                            "type": "integer",
                            "description": "文字範囲の終了（含む）。省略すると末尾まで。"
                        },
                        "paragraph_id": {
                            "type": "string",
                            "description": "段落ID。出典番号が無いとき、索引からその段落を読む。"
                        },
                        "paragraph_ids": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "まとめて読む段落ID。最大8件。"
                        },
                        "with_neighbors": {
                            "type": "boolean",
                            "description": "前後の段落も併せて読む（既定 false）"
                        }
                    }
                }
            }
        }));
    tools.push(json!({
            "type": "function",
            "function": {
                "name": TOOL_LOOK_IMAGE,
                "description": "必要なときだけ。画素はこの呼び出しだけ。スキャンは索引のOCRを見返す。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cite_no": { "type": "integer", "description": "出典番号 [n]。画像が1件なら省略できる。" },
                        "page": { "type": "integer", "description": "スキャンPDFのページ番号。1ページなら省略できる。" },
                        "path": { "type": "string", "description": "索引にあるスキャンPDFまたは画像のパス。cite_no があるときは省略できる。" },
                        "paragraph_id": { "type": "string", "description": "出典の paragraph_id。そのファイルのページを見る。" },
                        "focus": { "type": "string", "description": "確認したい点。矢印の接続、続柄、表の行と列、疑わしいOCRなど。" },
                        "region": { "type": "string", "description": "page既定 top-left top-right bottom-left bottom-right" },
                        "rotate": { "type": "integer", "description": "時計回り 90 180 270" },
                        "deskew": { "type": "boolean", "description": "約8度まで水平" }
                    },
                    "required": ["focus"]
                }
            }
        }));
    if web_search {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": TOOL_READ_URL,
                "description": read_url_tool_description(index_search),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "http(s) の URL" }
                    },
                    "required": ["url"]
                }
            }
        }));
    }
    tools.push(list_notes_tool_schema());
    tools.push(json!({
        "type": "function",
        "function": {
            "name": TOOL_READ_NOTE,
            "description": "ノートの全文を読む。note_id を省略したら対象ノート。長いノートも全文を返す。書き換える前に、この送信で必ずこれを呼ぶ。",
            "parameters": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "ノート id。空なら対象ノート。" }
                }
            }
        }
    }));
    tools.push(json!({
        "type": "function",
        "function": {
            "name": TOOL_CREATE_NOTE,
            "description": "ノートを新規作成し、memo をその全文として書く。この会話の対象にする。",
            "parameters": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "題名" },
                    "memo": { "type": "string", "description": "メモ本文（Markdown）" },
                    "keeps": {
                        "type": "array",
                        "description": "キープのバッジに足す出典。索引は id（paragraph_id）、ウェブは url と title。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "url": { "type": "string" },
                                "title": { "type": "string" }
                            }
                        }
                    }
                },
                "required": ["memo"]
            }
        }
    }));
    tools.push(json!({
        "type": "function",
        "function": {
            "name": TOOL_WRITE_NOTE,
            "description": "読んだノートを書く。mode 省略時は memo でメモ全体を置き換える。append は末尾または指定した節へ追記し、section は指定した節だけを置き換える。指定していない部分は変えない。存在しない節や同じ見出しが複数ある節は書かずにエラーを返す。この送信で read_note の全文を受け取ったノートだけ。同じ応答の read_note や、前の送信の読み取りでは書けない。読んだ後にノートが変わっていたら、もう一度 read_note してから書く。全文置換では memo は新しい全文で、残す箇所もそのまま書く。keeps で出典バッジを足し、remove_keeps で外す。```html を変えるのは OK のあとだけ。",
            "parameters": {
                "type": "object",
                "properties": {
                    "note_id": { "type": "string", "description": "ノート id。空なら対象ノート。" },
                    "title": { "type": "string", "description": "題名を変えるとき" },
                    "mode": { "type": "string", "description": "replace（既定の全文置換）、append（追記）、section（節の置き換え）。" },
                    "heading": { "type": "string", "description": "append または section の対象見出し。section では必須。無い節や曖昧な節はエラー。" },
                    "memo": { "type": "string", "description": "replace では新しいメモ全文。append では追記する文。section ではその節の新しい本文。指定していない箇所は残る。" },
                    "keeps": {
                        "type": "array",
                        "description": "create_note の keeps と同じ形。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "url": { "type": "string" },
                                "title": { "type": "string" }
                            }
                        }
                    },
                    "remove_keeps": {
                        "type": "array",
                        "description": "外す出典バッジ。read_note の keep_id、または出典バッジの番号。",
                        "items": { "type": "string" }
                    }
                },
                "required": ["memo"]
            }
        }
    }));
    if index_search {
        tools.push(crate::llm::indexed_office::tool_schema());
    }
    tools.push(json!({
        "type": "function",
        "function": {
                "name": TOOL_EDIT_OFFICE,
                "description": "添付または出力の .docx / .xlsx を編集。番号は legal_level。本文外。階層は飛ばさない。1回の呼び出しにすべて入れる。書式・上書き・作成者（dc:creator）と最終更新者（cp:lastModifiedBy）の制約は read_usage の topic=office。取り違えると失敗する。",
            "parameters": {
                "type": "object",
                "properties": {
                    "cite_no": { "type": "integer", "description": "添付の出典番号 [n]。" },
                    "filename": { "type": "string", "description": "添付か出力のファイル名。" },
                    "path": { "type": "string", "description": "添付のフルパス。" },
                    "tracked": { "type": "boolean", "description": "Word の置換を変更履歴にする。" },
                    "fresh": { "type": "boolean", "description": "元の版から作り直す。" },
                    "new_filename": { "type": "string", "description": "保存名。拡張子は変えない。" },
                    "overwrite": { "type": "boolean", "description": "同名を置き換える。同意が必要。" },
                    "creator": { "type": "string", "description": "Word の作成者。" },
                    "clear_creator": { "type": "boolean" },
                    "last_modified_by": { "type": "string", "description": "Word の最終更新者。" },
                    "clear_last_modified_by": { "type": "boolean" },
                    "font": { "type": "string", "description": "Word の書体。例: 游明朝" },
                    "east_asia_font": { "type": "string", "description": "Word の日本語書体。" },
                    "size": { "type": "number", "description": "Word の本文のポイント。" },
                    "page": {
                        "type": "object",
                        "description": "Word の用紙・余白・字数×行数。",
                        "properties": {
                            "paper": { "type": "string", "description": "A4, A3, B5, Letter" },
                            "orientation": { "type": "string", "description": "portrait または landscape" },
                            "margin_mm": { "type": "number" },
                            "margin_top_mm": { "type": "number" },
                            "margin_bottom_mm": { "type": "number" },
                            "margin_left_mm": { "type": "number" },
                            "margin_right_mm": { "type": "number" },
                            "chars_per_line": { "type": "integer" },
                            "lines_per_page": { "type": "integer" }
                        }
                    },
                    "page_number": {
                        "description": "Word のページ番号。center、right、{position, format}。"
                    },
                    "heading_numbers": {
                        "type": "array",
                        "description": "Word の見出し番号。詳細は read_usage。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "level": { "type": "integer" },
                                "format": { "type": "string" },
                                "prefix": { "type": "string" },
                                "suffix": { "type": "string" },
                                "space": { "type": "boolean" }
                            },
                            "required": ["level", "format"]
                        }
                    },
                    "xlsx": {
                        "type": "object",
                        "description": "Excel の font、size、sheets。",
                        "properties": {
                            "font": { "type": "string" },
                            "size": { "type": "number" },
                            "sheets": { "type": "array", "items": { "type": "object" } }
                        }
                    },
                    "replacements": {
                        "type": "array",
                        "description": "find をすべて replace にする。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "find": { "type": "string" },
                                "replace": { "type": "string" },
                                "comment": { "type": "string", "description": "Word のコメント。" }
                            },
                            "required": ["find", "replace"]
                        }
                    },
                    "paragraphs": {
                        "type": "array",
                        "description": "match を含む段落（Excel はセル）を text に。Word は text 省略で書式だけ。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "match": { "type": "string" },
                                "text": { "type": "string" },
                                "font": { "type": "string" },
                                "size": { "type": "number" },
                                "bold": { "type": "boolean" },
                                "italic": { "type": "boolean" },
                                "underline": { "type": "boolean" },
                                "align": { "type": "string", "description": "left, center, right, justify" },
                                "line_spacing": { "type": "number" },
                                "line_spacing_pt": { "type": "number" },
                                "indent_left_mm": { "type": "number" },
                                "indent_right_mm": { "type": "number" },
                                "first_line_mm": { "type": "number" },
                                "hanging_mm": { "type": "number" },
                                "indent_left_chars": { "type": "number" },
                                "indent_right_chars": { "type": "number" },
                                "first_line_chars": { "type": "number" },
                                "hanging_chars": { "type": "number" },
                                "page_break_before": { "type": "boolean" },
                                "legal_level": { "type": "integer" },
                                "runs": {
                                    "type": "array",
                                    "description": "text の代わりの run 列。図や欄のある段落は不可。",
                                    "items": { "type": "object" }
                                }
                            },
                            "required": ["match"]
                        }
                    },
                    "targets": {
                        "type": "array",
                        "description": "位置指定。Word は {index,text} か {table,row,column,text}、Excel は {cell,value か formula}。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "index": { "type": "integer" },
                                "table": { "type": "integer" },
                                "row": { "type": "integer" },
                                "column": { "type": "integer" },
                                "line": { "type": "integer" },
                                "text": { "type": "string" },
                                "sheet": { "type": "string" },
                                "cell": { "type": "string" },
                                "value": {},
                                "formula": { "type": "string" },
                                "replace_formula": { "type": "boolean" }
                            }
                        }
                    },
                    "operations": {
                        "type": "array",
                        "description": "Word の行・段落の複製・削除。texts は列順。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": { "type": "string", "enum": ["clone", "delete"] },
                                "index": { "type": "integer" },
                                "table": { "type": "integer" },
                                "row": { "type": "integer" },
                                "text": { "type": "string" },
                                "texts": { "type": "array", "items": {} }
                            },
                            "required": ["op"]
                        }
                    },
                    "freeze_formulas": { "type": "boolean", "description": "Word の数式を表示値に固定（依頼時だけ）。" }
                }
            }
        }
    }));
    tools.extend(crate::llm::output_files::tool_schemas());
    tools.extend(crate::llm::created_files::tool_schemas());
    tools.extend(crate::llm::create_office::tool_schemas());
    tools.extend(crate::llm::create_html::tool_schemas());
    tools.extend(crate::llm::scan_edit::tool_schemas());
    tools.extend(usage_and_setting_tools());
    tools.extend(crate::routines::manage::routine_tool_schemas());
    Value::Array(tools)
}

/// Tools offered to a background 行動予定. Management tools stay on the chat schema.
pub fn routine_tools_schema(calendar: bool) -> Value {
    let full = tools_schema_with(false, false, false, false, true, calendar);
    let Some(tools) = full.as_array() else {
        return Value::Array(Vec::new());
    };
    Value::Array(
        tools
            .iter()
            .filter(|tool| {
                tool.pointer("/function/name")
                    .and_then(|item| item.as_str())
                    .is_some_and(crate::routines::safety::routine_allows_tool)
            })
            .cloned()
            .collect(),
    )
}

pub const TOOL_READ_USAGE: &str = "read_usage";
pub const TOOL_UPDATE_SETTING: &str = "update_setting";

const OFFICE_TOPIC_ALIASES: &[&str] =
    &["office", "word", "excel", "docx", "xlsx", "format", "書式"];
const UNKNOWN_TOPIC_LINE: &str = "指定できる topic は office と status です。";

/// No topic is the usage guide. Office aliases return the format guide.
/// Status aliases need the live settings, so [`read_usage_for_state`] handles them.
/// An unknown topic is the usage guide plus one fixed line.
pub fn read_usage_text(args: &Value) -> String {
    let topic = args
        .get("topic")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    if topic.is_empty() {
        return crate::llm::usage::usage_reference();
    }
    if OFFICE_TOPIC_ALIASES
        .iter()
        .any(|name| topic.eq_ignore_ascii_case(name))
    {
        let guide = crate::llm::office_guide::office_format_guide();
        let policy = crate::llm::office_guide::edit_office_policy();
        return format!("{policy}\n\n{guide}");
    }
    let mut text = crate::llm::usage::usage_reference();
    text.push('\n');
    text.push_str(UNKNOWN_TOPIC_LINE);
    text
}

/// Usage, office format, or the current settings summary.
pub fn read_usage_for_state(state: &crate::state::AppState, args: &Value) -> String {
    let topic = args
        .get("topic")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    if crate::llm::status::is_status_topic(topic) {
        return crate::llm::status::status_report(state);
    }
    read_usage_text(args)
}

fn usage_and_setting_tools() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": TOOL_READ_USAGE,
                "description": "使い方、いまの設定、Word/Excel書式を返す。操作は topic 省略。初期設定は topic=status。書式の前に topic=office。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "topic": {
                            "type": "string",
                            "enum": ["office", "status"],
                            "description": "省略は使い方。office は書式。status はいまの設定。"
                        }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": TOOL_UPDATE_SETTING,
                "description": "設定を1つ変える。keyは revision_author、office_self_check、llm_auto_switch、searxng_url、add_folder、mail_setup、calendar_setup、ocr_setup。確認が要る項目は変更するのあとで反映。APIキー、接続先URL、iCal URLは不可。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "key": { "type": "string" },
                        "value": { "type": "string" }
                    },
                    "required": ["key", "value"]
                }
            }
        }),
    ]
}

pub fn max_tool_rounds(rounds: u32) -> usize {
    crate::db::normalize_tool_rounds(rounds) as usize
}

/// Read-only tools that may run concurrently in one model round without reordering
/// `tool_call_id` replies or violating thread safety.
pub fn tool_may_run_in_parallel(name: &str) -> bool {
    matches!(
        name,
        TOOL_LAW
            | TOOL_READ
            | TOOL_SEARCH
            | TOOL_SEARCH_WEB
            | TOOL_LIST_NOTES
            | TOOL_READ_NOTE
            | TOOL_LIST_CALENDAR
            | TOOL_LIST_FOLDERS
            | TOOL_READ_USAGE
            | crate::llm::created_files::TOOL_SHOW_OUTPUT
            | "list_output_files"
    )
}

/// Paragraph bodies already shown in this send. A later search stubs a hit only
/// while that body is still in the delivered tool text.
#[derive(Default)]
pub struct SendHitMemory {
    visible: HashMap<String, String>,
}

impl SendHitMemory {
    fn key(path: &str, paragraph_id: &str) -> String {
        format!(
            "{}\n{}",
            path.trim().to_ascii_lowercase(),
            paragraph_id.trim()
        )
    }

    pub fn still_visible(&self, path: &str, paragraph_id: &str, body: &str) -> bool {
        self.visible
            .get(&Self::key(path, paragraph_id))
            .is_some_and(|seen| seen == body.trim())
    }

    pub fn note_delivered(&mut self, path: &str, paragraph_id: &str, body: &str, delivered: &str) {
        let body = body.trim();
        if body.is_empty() {
            return;
        }
        let key = Self::key(path, paragraph_id);
        if delivered.contains(body) {
            self.visible.insert(key, body.to_string());
            return;
        }
        // A later 既読 stub does not repeat the full body. Keep the earlier record
        // so a third search in the same send can stub again.
        if delivered.contains("既読") && self.visible.contains_key(&key) {
            return;
        }
        self.visible.remove(&key);
    }

    /// Drop records whose bodies are no longer present in the live tool turns.
    pub fn retain_visible_in(&mut self, live_tool_text: &str) {
        self.visible
            .retain(|_, body| !body.is_empty() && live_tool_text.contains(body.as_str()));
    }
}

/// After context fitting, forget search bodies that the request no longer carries.
pub fn sync_hit_memory_with_turns(
    memory: &Mutex<SendHitMemory>,
    turns: &[crate::llm::context::ChatTurn],
) {
    let mut live = String::new();
    for turn in turns {
        if turn.role == "tool" {
            live.push_str(&turn.content);
            live.push('\n');
        }
    }
    memory.lock().retain_visible_in(&live);
}

/// Citation numbers follow call order even when read tools finish out of order.
pub struct SourceCommitGate {
    next: AtomicUsize,
    lock: Mutex<HashSet<usize>>,
    ready: Condvar,
}

impl SourceCommitGate {
    pub fn new() -> Self {
        Self {
            next: AtomicUsize::new(0),
            lock: Mutex::new(HashSet::new()),
            ready: Condvar::new(),
        }
    }

    fn wait_turn(&self, index: usize) {
        let mut guard = self.lock.lock();
        while self.next.load(Ordering::SeqCst) != index {
            self.ready.wait(&mut guard);
        }
    }

    fn finish_turn(&self, index: usize) {
        let mut done = self.lock.lock();
        done.insert(index);
        let mut next = self.next.load(Ordering::SeqCst);
        while done.remove(&next) {
            next += 1;
        }
        self.next.store(next, Ordering::SeqCst);
        self.ready.notify_all();
    }
}

/// End index (exclusive) of the consecutive parallel-read span that starts at `start`.
pub fn consecutive_parallel_read_end(names: &[impl AsRef<str>], start: usize) -> usize {
    let mut end = start;
    while end < names.len() && tool_may_run_in_parallel(names[end].as_ref()) {
        end += 1;
    }
    end
}

struct CommitTurn {
    gate: Arc<SourceCommitGate>,
    index: usize,
}

impl Drop for CommitTurn {
    fn drop(&mut self) {
        self.gate.finish_turn(self.index);
    }
}

thread_local! {
    static HIT_MEMORY: RefCell<Option<Arc<Mutex<SendHitMemory>>>> = const { RefCell::new(None) };
    static COMMIT_GATE: RefCell<Option<(Arc<SourceCommitGate>, usize)>> = const { RefCell::new(None) };
}

fn wait_source_commit() {
    COMMIT_GATE.with(|slot| {
        if let Some((gate, index)) = slot.borrow().as_ref() {
            gate.wait_turn(*index);
        }
    });
}

fn with_hit_memory<R>(f: impl FnOnce(Option<&Mutex<SendHitMemory>>) -> R) -> R {
    HIT_MEMORY.with(|slot| {
        let current = slot.borrow().clone();
        f(current.as_deref())
    })
}

/// Record which search bodies are still present after the tool result was fitted.
pub fn remember_delivered_hits(
    state: &AppState,
    thread_id: &str,
    consumed: &[(String, i64)],
    delivered: &str,
    memory: &Mutex<SendHitMemory>,
) {
    if consumed.is_empty() {
        return;
    }
    let Ok(rows) = state.db.list_llm_sources(thread_id) else {
        return;
    };
    let ids: HashSet<&str> = consumed.iter().map(|(id, _)| id.as_str()).collect();
    let mut mem = memory.lock();
    for row in rows {
        if ids.contains(row.id.as_str()) {
            mem.note_delivered(&row.path, &row.paragraph_id, &row.body, delivered);
        }
    }
}

fn list_notes_tool_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_LIST_NOTES,
            "description": "ノートの題名とメモ本文を検索する。query に調べたい語を渡すと、一致したノートの id・題名・更新日時と短い抜粋を返す。query が空なら一覧だけ（本文なし）。調査の質問では、索引やウェブを検索するより先に、質問の語でこれを呼ぶ（文書作成や過去文書のひな型再利用では不要）。使ったノートは返った出典番号 [n] を答えに付ける。",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "題名とメモを検索する語。空なら一覧。" }
                }
            }
        }
    })
}

/// Drop `list_notes` when the library has no notes. Other tools stay as they are.
/// When a note appears later in the same send, put `list_notes` back.
pub fn apply_list_notes_availability(schema: &mut Value, has_notes: bool) {
    let Some(tools) = schema.as_array_mut() else {
        return;
    };
    let present = tools.iter().any(|tool| {
        tool.pointer("/function/name").and_then(Value::as_str) == Some(TOOL_LIST_NOTES)
    });
    if has_notes {
        if !present {
            let at = tools
                .iter()
                .position(|tool| {
                    tool.pointer("/function/name").and_then(Value::as_str) == Some(TOOL_READ_NOTE)
                })
                .unwrap_or(tools.len());
            tools.insert(at, list_notes_tool_schema());
        }
        return;
    }
    tools.retain(|tool| {
        tool.pointer("/function/name").and_then(Value::as_str) != Some(TOOL_LIST_NOTES)
    });
}

pub fn library_has_notes(state: &AppState) -> bool {
    state
        .db
        .list_notes()
        .map(|notes| !notes.is_empty())
        .unwrap_or(false)
}

/// Same note hint without asking the model to call `list_notes` first.
pub const LLM_NOTE_HINT_NO_LIST: &str =
    "ノートを作る・読む・書き換えるツールがあります。書いた内容はすぐメモに反映されます。版の履歴に残ります。使ったノートには出典番号を付けてください。";

const LIST_NOTES_FIRST_SENTENCE: &str = "調査では先に list_notes で関連ノートを探し、ノートで足りないときだけ索引やウェブを検索してください。ただし、文書の作成や過去の文書をひな型にする作業では list_notes を先に呼ばなくてかまいません。";

pub fn apply_note_hint_for_library(system: &mut String, has_notes: bool) {
    if has_notes {
        return;
    }
    if system.contains(crate::db::LLM_NOTE_HINT) {
        *system = system.replace(crate::db::LLM_NOTE_HINT, LLM_NOTE_HINT_NO_LIST);
    }
    if system.contains(LIST_NOTES_FIRST_SENTENCE) {
        *system = system.replace(LIST_NOTES_FIRST_SENTENCE, "");
    }
}

/// A round that only calls `law_article` does not spend the tool-round budget.
pub fn counts_toward_tool_round(names: &[impl AsRef<str>]) -> bool {
    names.iter().any(|name| name.as_ref() != TOOL_LAW)
}

pub fn law_call_limit_message() -> &'static str {
    "law_article は1つの回答で10回までです。残りの条は要確認と書いてください。"
}

/// Marker the tool description points at, so the model knows `read_unit` can fetch the
/// rest instead of answering from a sentence that was cut mid-way.
const TRUNCATED_MARK: &str = " […]";

fn cap_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str(TRUNCATED_MARK);
    out
}

fn hit_body_capped(hit: &SearchHit, cap: usize) -> String {
    let preview = hit.preview_text.trim();
    let snippet = hit.snippet.trim();
    let body = if preview.len() >= snippet.len() {
        preview
    } else if !snippet.is_empty() {
        snippet
    } else {
        preview
    };
    cap_chars(body, cap)
}

fn hit_body(hit: &SearchHit) -> String {
    hit_body_capped(hit, TOOL_BODY_CAP)
}

fn hit_body_uncapped(hit: &SearchHit) -> String {
    let preview = hit.preview_text.trim();
    let snippet = hit.snippet.trim();
    if preview.len() >= snippet.len() {
        preview.to_string()
    } else if !snippet.is_empty() {
        snippet.to_string()
    } else {
        preview.to_string()
    }
}

fn stored_matches_hit(stored: &str, full: &str) -> bool {
    let stored = stored.trim();
    let full = full.trim();
    if stored == full {
        return true;
    }
    if stored.is_empty() || full.is_empty() {
        return false;
    }
    let stored_truncated = stored.ends_with(TRUNCATED_MARK);
    let full_truncated = full.ends_with(TRUNCATED_MARK);
    // Prefix comparison is only for a body that was cut with the omission mark.
    // An appended or shortened file is a different text, not the same hit.
    if !stored_truncated && !full_truncated {
        return false;
    }
    let stored_core = stored
        .strip_suffix(TRUNCATED_MARK)
        .unwrap_or(stored)
        .trim_end();
    let full_core = full.strip_suffix(TRUNCATED_MARK).unwrap_or(full).trim_end();
    if stored_core.is_empty() || full_core.is_empty() {
        return false;
    }
    if stored_truncated && !full_truncated {
        // A truncated body is a strict prefix of the original text.
        return full_core.starts_with(stored_core)
            && full_core.chars().count() > stored_core.chars().count();
    }
    if full_truncated && !stored_truncated {
        return stored_core.starts_with(full_core);
    }
    stored_core == full_core
}

fn body_without_truncation_mark(body: &str) -> &str {
    let body = body.trim();
    body.strip_suffix(TRUNCATED_MARK).unwrap_or(body).trim_end()
}

/// Whether the stored body already contains everything the current body would show.
/// Length is compared after removing the omission mark. A truncated stored body does
/// not cover a current body that is no longer truncated.
fn stored_covers_current(stored: &str, current: &str) -> bool {
    let stored = stored.trim();
    let current = current.trim();
    if !stored.ends_with(TRUNCATED_MARK) {
        return true;
    }
    if !current.ends_with(TRUNCATED_MARK) {
        return false;
    }
    body_without_truncation_mark(stored).chars().count()
        >= body_without_truncation_mark(current).chars().count()
}

#[derive(Clone)]
pub struct ToolExec {
    pub content: String,
    pub consumed: Vec<(String, i64)>,
    pub wrote_note_id: Option<String>,
    /// Paragraph ids removed by this `write_note`. Auto-keep must not add them back.
    pub removed_keep_keys: Vec<String>,
    /// Set only by `create_docx` / `create_xlsx` / `create_html` / `copy_indexed_office` / `edit_scan`.
    /// Never parsed out of tool text.
    pub saved_file: Option<crate::llm::create_office::SavedOfficeFile>,
    /// Fixed metrics code set by parsing or dispatch. Not read back from `content`.
    pub result_code: &'static str,
    /// New search hits delivered by this call. Zero for other tools.
    pub hits_new: u32,
    /// Search hits stubbed as already seen. Zero for other tools.
    pub hits_seen: u32,
    /// Local match totals of this `search_index` call. Recorded after the blocking search.
    pub search_totals: Option<SearchMatchTotals>,
}

/// Counts only. No query text or path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchMatchTotals {
    pub paragraphs: Option<u32>,
    pub files: Option<u32>,
    pub shown: Option<u32>,
    pub at_limit: Option<bool>,
}

impl ToolExec {
    pub(crate) fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            consumed: Vec::new(),
            saved_file: None,
            wrote_note_id: None,
            removed_keep_keys: Vec::new(),
            result_code: "ok",
            hits_new: 0,
            hits_seen: 0,
            search_totals: None,
        }
    }

    pub(crate) fn with_code(mut self, code: &'static str) -> Self {
        self.result_code = code;
        self
    }
}

/// Record search totals on the async side. The tool itself runs inside `spawn_blocking`,
/// where the task-local metrics collector is not visible.
pub fn record_tool_search_totals(exec: &ToolExec) {
    if let Some(totals) = exec.search_totals {
        crate::llm::harness_metrics::note_search_totals(
            totals.paragraphs,
            totals.files,
            totals.shown,
            totals.at_limit,
        );
    }
}

/// Same-send hits whose full text is still in the conversation. Citation numbers only.
fn seen_cites_line(cites: &[i64]) -> String {
    let nums = cites
        .iter()
        .map(|n| format!("[{n}]"))
        .collect::<Vec<_>>()
        .join(" ");
    if nums.is_empty() {
        "既読".into()
    } else {
        format!("既読 {nums}")
    }
}

/// A hit already cited earlier in the thread is not re-sent in full. Carry a short
/// snippet anyway: context assembly may have evicted the original body, in which case a
/// bare title would leave the model with nothing to work from.
fn already_line(row: &LlmSourceRow) -> String {
    let n = if row.cite_no > 0 { row.cite_no } else { 0 };
    let title = if row.title.trim().is_empty() {
        row.path.as_str()
    } else {
        row.title.as_str()
    };
    let pid = row.paragraph_id.trim();
    let head: String = row.body.trim().chars().take(120).collect();
    let mut line = format!("既読 [{n}] {title}");
    if !pid.is_empty() {
        line.push_str(&format!(" (paragraph_id: {pid})"));
    }
    if !head.is_empty() {
        line.push_str(&format!("\n  {head}…"));
    }
    line
}

fn looks_thin(body: &str, snippet: &str) -> bool {
    let n = body.chars().count();
    n < 80 || (!snippet.is_empty() && body.trim() == snippet.trim())
}

/// Search hits often carry a short snippet until preview is loaded.
fn enrich_hit(state: &AppState, hit: &SearchHit) -> SearchHit {
    enrich_hit_for_cap(state, hit, None)
}

/// Skip preview when the delivered text is already capped and the hit already has that much.
fn enrich_hit_for_cap(state: &AppState, hit: &SearchHit, body_cap: Option<usize>) -> SearchHit {
    let body = hit_body(hit);
    if let Some(cap) = body_cap {
        // A long snippet with no preview still needs the preview load. Skipping it
        // stores the snippet, and a later full preview no longer matches that row.
        if cap <= SEARCH_TAIL_BODY_CAP
            && !hit.preview_text.trim().is_empty()
            && body.chars().count() >= cap
        {
            return hit.clone();
        }
    }
    if !looks_thin(&body, &hit.snippet) || hit.id.trim().is_empty() {
        return hit.clone();
    }
    let also_remote = hit.source.eq_ignore_ascii_case("remote");
    match preview_hit(state, &hit.id, also_remote) {
        Ok(Some(preview)) => {
            let p = hit_body(&preview);
            if p.chars().count() > body.chars().count() {
                let mut out = hit.clone();
                out.preview_text = preview.preview_text;
                if out.title.trim().is_empty() {
                    out.title = preview.title;
                }
                out
            } else {
                hit.clone()
            }
        }
        _ => hit.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn persist_search_hit(
    state: &AppState,
    thread_id: &str,
    hit: &SearchHit,
    query: &str,
    body_cap: usize,
    new_rows: &mut Vec<LlmSourceRow>,
    already: &mut Vec<String>,
    seen_cites: &mut Vec<i64>,
    consumed: &mut Vec<(String, i64)>,
) -> Result<(), String> {
    persist_hit_with_stub(
        state,
        thread_id,
        hit,
        query,
        body_cap,
        new_rows,
        already,
        consumed,
        true,
        Some(seen_cites),
    )
}

#[allow(clippy::too_many_arguments)]
fn persist_hit_with_stub(
    state: &AppState,
    thread_id: &str,
    hit: &SearchHit,
    query: &str,
    body_cap: usize,
    new_rows: &mut Vec<LlmSourceRow>,
    already: &mut Vec<String>,
    consumed: &mut Vec<(String, i64)>,
    allow_stub: bool,
    seen_cites: Option<&mut Vec<i64>>,
) -> Result<(), String> {
    wait_source_commit();
    if let Some(cited) = state
        .db
        .find_cited_llm_source(thread_id, &hit.path, &hit.id)
        .map_err(|e| e.to_string())?
    {
        if allow_stub {
            already.push(already_line(&cited));
            return Ok(());
        }
    }
    let pending = state
        .db
        .find_pending_llm_source(thread_id, &hit.path, &hit.id)
        .map_err(|e| e.to_string())?;
    // Pending hits still need the full body for the same-text check. A new tail hit
    // that already covers the 300-char cap does not need a preview load.
    let hit = if pending.is_some() {
        enrich_hit(state, hit)
    } else {
        enrich_hit_for_cap(state, hit, Some(body_cap))
    };
    let full = hit_body_uncapped(&hit);
    let body = hit_body_capped(&hit, body_cap);
    if body.trim().is_empty() {
        return Ok(());
    }
    if let Some(pending) = pending {
        let same_body = stored_matches_hit(&pending.body, &full);
        let visible = with_hit_memory(|memory| {
            memory
                .map(|memory| {
                    memory
                        .lock()
                        .still_visible(&hit.path, &hit.id, &pending.body)
                })
                .unwrap_or(false)
        });
        if allow_stub && same_body && visible && stored_covers_current(&pending.body, &body) {
            if let Some(seen_cites) = seen_cites {
                seen_cites.push(pending.cite_no);
            } else {
                already.push(already_line(&pending));
            }
            if pending.cite_no > 0 {
                consumed.push((pending.id.clone(), pending.cite_no));
            }
            return Ok(());
        }
        if same_body && stored_covers_current(&pending.body, &body) {
            consumed.push((pending.id.clone(), pending.cite_no));
            new_rows.push(pending);
            return Ok(());
        }
        if !same_body || !stored_covers_current(&pending.body, &body) {
            let title = source_title(&hit);
            let kind = if hit.source.eq_ignore_ascii_case("remote") {
                "remote"
            } else {
                "text"
            };
            let (row, _) = state
                .db
                .insert_llm_source_full(
                    thread_id, "tool", &hit.path, &title, &hit.id, &body, query, "unit", kind, "",
                    "", None,
                )
                .map_err(|e| e.to_string())?;
            consumed.push((row.id.clone(), row.cite_no));
            new_rows.push(row);
            return Ok(());
        }
        consumed.push((pending.id.clone(), pending.cite_no));
        new_rows.push(pending);
        return Ok(());
    }
    let title = source_title(&hit);
    let kind = if hit.source.eq_ignore_ascii_case("remote") {
        "remote"
    } else {
        "text"
    };
    let (row, _) = state
        .db
        .insert_llm_source_full(
            thread_id, "tool", &hit.path, &title, &hit.id, &body, query, "unit", kind, "", "", None,
        )
        .map_err(|e| e.to_string())?;
    consumed.push((row.id.clone(), row.cite_no));
    new_rows.push(row);
    Ok(())
}

/// `read_unit` always shows the paragraph, so a cited one keeps its number and
/// is not reduced to the 既読 stub.
fn persist_read(
    state: &AppState,
    thread_id: &str,
    hit: &SearchHit,
    new_rows: &mut Vec<LlmSourceRow>,
    consumed: &mut Vec<(String, i64)>,
) -> Result<(), String> {
    wait_source_commit();
    if let Some(mut cited) = state
        .db
        .find_cited_llm_source(thread_id, &hit.path, &hit.id)
        .map_err(|e| e.to_string())?
    {
        let body = hit_body_capped(&enrich_hit(state, hit), READ_BODY_CAP);
        if !body.trim().is_empty() {
            cited.body = body;
        }
        consumed.push((cited.id.clone(), cited.cite_no));
        new_rows.push(cited);
        return Ok(());
    }
    persist_hit_with_stub(
        state,
        thread_id,
        hit,
        "",
        READ_BODY_CAP,
        new_rows,
        &mut Vec::new(),
        consumed,
        false,
        None,
    )
}

const WEB_EMPTY_SNIPPET: &str = "（スニペットなし）";

fn web_body_looks_full(body: &str) -> bool {
    body.chars().count() > TOOL_BODY_CAP + TRUNCATED_MARK.chars().count()
}

fn persist_web_hit(
    state: &AppState,
    thread_id: &str,
    hit: &crate::llm::searxng::WebHit,
    query: &str,
    new_rows: &mut Vec<LlmSourceRow>,
    already: &mut Vec<String>,
    consumed: &mut Vec<(String, i64)>,
) -> Result<(), String> {
    wait_source_commit();
    if let Some(existing) = state
        .db
        .find_llm_source_by_path(thread_id, &hit.url)
        .map_err(|e| e.to_string())?
    {
        already.push(already_line(&existing));
        return Ok(());
    }
    let body = {
        let raw = hit.content.trim();
        if raw.is_empty() {
            WEB_EMPTY_SNIPPET.to_string()
        } else {
            cap_chars(raw, TOOL_BODY_CAP)
        }
    };
    let (row, _) = state
        .db
        .insert_llm_source_full(
            thread_id, "tool", &hit.url, &hit.title, "", &body, query, "unit", "web", "", "", None,
        )
        .map_err(|e| e.to_string())?;
    consumed.push((row.id.clone(), row.cite_no));
    new_rows.push(row);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn persist_web_page(
    state: &AppState,
    thread_id: &str,
    url: &str,
    title: &str,
    body: &str,
    origin: &str,
    new_rows: &mut Vec<LlmSourceRow>,
    already: &mut Vec<String>,
    consumed: &mut Vec<(String, i64)>,
) -> Result<(), String> {
    wait_source_commit();
    if let Some(existing) = state
        .db
        .find_llm_source_by_path(thread_id, url)
        .map_err(|e| e.to_string())?
    {
        if web_body_looks_full(&existing.body)
            && existing.body.chars().count() >= body.chars().count()
        {
            already.push(already_line(&existing));
            if existing.cite_no > 0 {
                consumed.push((existing.id.clone(), existing.cite_no));
            }
            return Ok(());
        }
    }
    let body = cap_chars(body.trim(), crate::llm::fetch_url::FETCH_BODY_CAP);
    if body.is_empty() {
        return Ok(());
    }
    let title = if title.trim().is_empty() { url } else { title };
    let (row, _) = state
        .db
        .insert_llm_source_full(
            thread_id, origin, url, title, "", &body, "", "unit", "web", "", "", None,
        )
        .map_err(|e| e.to_string())?;
    consumed.push((row.id.clone(), row.cite_no));
    new_rows.push(row);
    Ok(())
}

fn source_title(hit: &SearchHit) -> String {
    let title = if hit.title.trim().is_empty() {
        hit.path.as_str()
    } else {
        hit.title.as_str()
    };
    if hit.doc_kind != "email" && !crate::chatwork::uses_mail_index(&hit.path) {
        return with_ocr_citation_mark(title.to_string(), &hit.unit_label);
    }
    let from = hit.mail_from.trim();
    let ymd = search::format_unix_ymd(&hit.mail_date);
    let titled = match (from.is_empty(), ymd.is_empty()) {
        (true, true) => title.to_string(),
        (false, true) => format!("{title}（送信者: {from}）"),
        (true, false) => format!("{title}（{ymd}）"),
        (false, false) => format!("{title}（送信者: {from} / {ymd}）"),
    };
    with_ocr_citation_mark(titled, &hit.unit_label)
}

fn with_ocr_citation_mark(title: String, unit_label: &str) -> String {
    let Some(suffix) = crate::ocr::citation_suffix(unit_label) else {
        return title;
    };
    if title.contains("AI補正") || title.contains("（OCR ") {
        return title;
    }
    format!("{title}{suffix}")
}

const MAIL_QUERY_NOISE: &[&str] = &[
    "メール",
    "メイル",
    "mail",
    "email",
    "e-mail",
    "直近",
    "最近",
    "最新",
    "件",
    "通",
    "送信",
    "送信者",
    "差出人",
    "探す",
    "探して",
    "検索",
    "から",
    "の",
    "を",
    "が",
    "は",
];

/// Drop sender name and listing boilerplate so they are not required in the body.
pub fn topical_query(query: &str, mail_from: Option<&str>) -> String {
    let from = mail_from.unwrap_or("").trim();
    let mut parts: Vec<String> = Vec::new();
    for raw in query.split(|c: char| c.is_whitespace() || matches!(c, ',' | '、' | '・')) {
        let t = raw
            .trim()
            .trim_matches(|c: char| "「」『』。．、,!?！？".contains(c));
        if t.is_empty() {
            continue;
        }
        if !from.is_empty() && (t == from || from.contains(t) || t.contains(from)) {
            continue;
        }
        if MAIL_QUERY_NOISE.iter().any(|n| n.eq_ignore_ascii_case(t)) {
            continue;
        }
        parts.push(t.to_string());
    }
    parts.join(" ")
}

pub fn format_calendar_system_line() -> String {
    "\n予定・期日・会議・今日・今週・明日は list_calendar を使う。".into()
}

/// Empty when `list_calendar` is not offered. The schema uses the same flag.
pub fn format_calendar_system_line_for(calendar: bool) -> String {
    if calendar {
        format_calendar_system_line()
    } else {
        String::new()
    }
}

/// Synced events exist only when the calendar is on and a sync has finished.
pub fn calendar_data_ready(enabled: bool, last_sync_at: &str) -> bool {
    enabled && !last_sync_at.trim().is_empty()
}

/// Optional folder listing, file-type filter, and folder restriction. The model decides.
pub fn format_search_folder_system_line() -> String {
    "\nフォルダの一覧（list_folders）と、search_index のファイル種類（exts）やフォルダ限定（restrict）は任意です。必要なときだけ使ってください。利用者が過去の類似文書や書式を探すときは、フォルダを横断して検索してください。検索語に案件名やフォルダ名が含まれるだけでは、フォルダを限定しないでください。フォルダを限定するか横断するかは、質問の目的に合わせて判断してください。"
        .into()
}

pub fn format_search_date_system_line(mail_days_back: u32) -> String {
    format!(
        "\n本日は {}（ローカル日付）です。時期や「直近」「最近」があるときだけ search_index の after / before を YYYY-MM-DD で渡してください。無いときは期間で絞らないでください。送信者は from に表示名を入れてください。「直近」は after を今日の30日前、sort は date にしてください。0件や件数不足なら after を90日前、次に1年前へ広げて再検索してください。新着をスコアで優遇しないでください。メールの同期範囲は過去{}日です。",
        search::today_ymd(),
        mail_days_back.max(1)
    )
}

/// Marker wrapped around a user message's fixed local send time.
pub const USER_SEND_STAMP_MARK: &str = "送信日時:";

/// Local `YYYY-MM-DD HH:MM` for a stored unix timestamp. `None` when the row has no time.
pub fn local_send_stamp(created_at: i64) -> Option<String> {
    if created_at <= 0 {
        return None;
    }
    chrono::Local
        .timestamp_opt(created_at, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
}

/// Append this message's fixed send time. The same `created_at` always yields the same bytes.
pub fn with_user_send_stamp(question: &str, created_at: i64) -> String {
    let Some(stamp) = local_send_stamp(created_at) else {
        return question.to_string();
    };
    let line = format!("{USER_SEND_STAMP_MARK} {stamp}（ローカル）");
    if question.is_empty() {
        line
    } else if question.ends_with('\n') {
        format!("{question}{line}")
    } else {
        format!("{question}\n{line}")
    }
}

const WEB_EXCERPT_NOTE: &str =
    "ウェブの抜粋は判決全文ではない。ウェブだけを根拠にするときは公開情報だと明示する。";

pub fn format_web_search_system_line() -> String {
    format!(
        "\nウェブ検索が有効です。search_index を呼ぶと同じ語で公開ウェブも検索します。公開情報が必要で、ノートで足りないときは search_index を呼んでください。{WEB_EXCERPT_NOTE}"
    )
}

const INDEX_SEARCH_PROMPT_SENTENCE: &str =
    "インデックスを検索するツールがあります。添付出典で足りるときは検索しないでください。検索したら結果を [n] で引用してください。";
const LEGACY_INDEX_SEARCH_PROMPT_SENTENCE: &str =
    "索引を検索するツールがあります。添付出典で足りるときは検索しないでください。検索したら結果を [n] で引用してください。";
pub const INDEX_SEARCH_OFF_SENTENCE: &str =
    "この会話ではインデックス検索はオフです。索引のファイルやメールは検索しません。添付・ノート・渡された出典は読めます。";

/// Drop the stored "you have an index search tool" sentence when this thread has it off.
pub fn apply_index_search_off(system: &mut String) {
    let replaced = if system.contains(INDEX_SEARCH_PROMPT_SENTENCE) {
        *system = system.replace(INDEX_SEARCH_PROMPT_SENTENCE, INDEX_SEARCH_OFF_SENTENCE);
        true
    } else if system.contains(LEGACY_INDEX_SEARCH_PROMPT_SENTENCE) {
        *system = system.replace(
            LEGACY_INDEX_SEARCH_PROMPT_SENTENCE,
            INDEX_SEARCH_OFF_SENTENCE,
        );
        true
    } else {
        false
    };
    if !replaced && !system.contains(INDEX_SEARCH_OFF_SENTENCE) {
        if !system.is_empty() && !system.ends_with('\n') {
            system.push('\n');
        }
        system.push_str(INDEX_SEARCH_OFF_SENTENCE);
    }
}

/// Web search without the index. Does not name `search_index`.
pub fn format_web_only_system_line() -> String {
    format!(
        "\nウェブ検索が有効です。インデックス検索はオフです。公開ウェブは search_web で検索します。索引・ファイル・メールは検索しません。公開情報が必要で、ノートで足りないときは search_web を呼んでください。{WEB_EXCERPT_NOTE}"
    )
}

pub fn thread_has_relook_image(sources: &[crate::db::LlmSourceRow]) -> bool {
    sources
        .iter()
        .any(|row| row.is_image() && !row.stored_relpath.trim().is_empty())
}

pub fn format_look_image_system_line() -> String {
    format!(
        "\n添付画像に入っているのは書き起こしだけである。足りないときは look_image を呼ぶ。画像を送るのはその呼び出しだけ。索引のスキャンPDFや画像はOCR文である。疑わしいときだけ look_image で原本を見る。四分の一は元の解像度から切る。画像を読めないときはOCR文だけを根拠にする。{}",
        super::PASSBOOK_READ_HINT
    )
}

pub fn thread_has_indexed_scan(sources: &[crate::db::LlmSourceRow]) -> bool {
    sources.iter().any(is_indexed_scan_source)
}

fn is_indexed_scan_source(row: &crate::db::LlmSourceRow) -> bool {
    if row.is_image() || row.is_candidate() {
        return false;
    }
    let ext = scan_ext(&row.path);
    if matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
        return true;
    }
    ext == "pdf" && (row.title.contains("AI補正") || row.title.contains("（OCR "))
}

fn scan_ext(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[derive(Debug, Clone)]
pub struct IndexedScanLook {
    pub path: String,
    pub page: u32,
    pub focus: String,
    pub label: String,
    pub view: super::page_view::LookView,
}

/// `Ok(None)` when this call is about an attachment image, not an indexed scan.
pub fn resolve_indexed_scan_look(
    sources: &[crate::db::LlmSourceRow],
    args: &Value,
) -> Result<Option<IndexedScanLook>, String> {
    let cite = arg_i64(args.get("cite_no")).filter(|n| *n > 0);
    let path_arg = args
        .get("path")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let paragraph = args
        .get("paragraph_id")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let row = if let Some(cite) = cite {
        sources
            .iter()
            .find(|row| row.cite_no == cite && is_indexed_scan_source(row))
    } else if !paragraph.is_empty() {
        sources
            .iter()
            .find(|row| row.paragraph_id == paragraph && is_indexed_scan_source(row))
    } else if !path_arg.is_empty() {
        sources
            .iter()
            .find(|row| row.path == path_arg && is_indexed_scan_source(row))
    } else {
        let mut scans: Vec<&crate::db::LlmSourceRow> = sources
            .iter()
            .filter(|row| is_indexed_scan_source(row))
            .collect();
        if scans.len() == 1 {
            scans.pop()
        } else {
            None
        }
    };
    let (path, title) = if let Some(row) = row {
        (row.path.clone(), row.title.clone())
    } else if scan_ext(&path_arg) == "pdf"
        || matches!(scan_ext(&path_arg).as_str(), "png" | "jpg" | "jpeg")
    {
        (path_arg.clone(), path_arg.clone())
    } else {
        return Ok(None);
    };
    let focus = args
        .get("focus")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    if focus.is_empty() {
        return Err("focus に、確認したい点を書いてください。".into());
    }
    let page = arg_i64(args.get("page"))
        .filter(|n| *n > 0)
        .map(|n| n as u32)
        .or_else(|| page_number_in(&title))
        .or_else(|| page_number_in(&path));
    let page = match page {
        Some(page) => page,
        None if matches!(scan_ext(&path).as_str(), "png" | "jpg" | "jpeg") => 1,
        None => {
            return Err("page に、見たいページ番号を指定してください。".into());
        }
    };
    let name = if title.trim().is_empty() {
        path.clone()
    } else {
        title.trim().to_string()
    };
    let view = super::page_view::parse_look_view(args)?;
    Ok(Some(IndexedScanLook {
        path,
        page,
        focus: focus.to_string(),
        label: with_view_note(format!("{name} {page}ページ目を見返した結果"), &view),
        view,
    }))
}

fn with_view_note(label: String, view: &super::page_view::LookView) -> String {
    let note = super::page_view::look_view_note(view);
    if note.is_empty() {
        label
    } else {
        format!("{label}（{note}）")
    }
}

fn page_number_in(text: &str) -> Option<u32> {
    let index = text.find("ページ目")?;
    let digits: String = text[..index]
        .chars()
        .rev()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse().ok().filter(|page: &u32| *page > 0)
}

pub fn format_look_image_answer(label: &str, answer: &str) -> String {
    let answer = answer.trim();
    let label = label.trim();
    if label.is_empty() {
        return answer.to_string();
    }
    format!("{label}\n{answer}")
}

/// Tool text when the re-look itself fails. The chat keeps going from the pre-read.
pub fn look_image_failure(error: &str) -> String {
    let error = error.trim();
    let base = if error == crate::llm::http_error::VISION_UNSUPPORTED_ERROR {
        crate::llm::http_error::VISION_UNSUPPORTED_ERROR.to_string()
    } else if error.is_empty() {
        "画像を見返せませんでした。".to_string()
    } else {
        error.to_string()
    };
    if base.contains("書き起こしだけ") {
        return base;
    }
    format!("{base} 書き起こしだけを根拠にして答えてください。")
}

#[derive(Debug)]
pub struct LookImageTarget {
    pub source_id: String,
    pub focus: String,
    pub label: String,
    pub view: super::page_view::LookView,
}

/// Pick one stored image. Does not read pixels.
pub fn resolve_look_image(
    sources: &[crate::db::LlmSourceRow],
    args: &Value,
) -> Result<LookImageTarget, String> {
    let focus = args
        .get("focus")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if focus.is_empty() {
        return Err("focus に、確認したい点を書いてください。".into());
    }
    let images: Vec<&crate::db::LlmSourceRow> = sources
        .iter()
        .filter(|row| row.is_image() && !row.stored_relpath.trim().is_empty())
        .collect();
    if images.is_empty() {
        return Err("見返せる添付画像がありません。".into());
    }
    let chosen_cite = match arg_i64(args.get("cite_no")).filter(|n| *n > 0) {
        Some(n) => n,
        None => {
            let mut cites: Vec<i64> = images
                .iter()
                .map(|row| row.cite_no)
                .filter(|n| *n > 0)
                .collect();
            cites.sort_unstable();
            cites.dedup();
            if cites.len() == 1 {
                cites[0]
            } else {
                return Err(format!(
                    "cite_no に出典番号を指定してください。{}",
                    image_choice_line(&images)
                ));
            }
        }
    };
    let mut rows: Vec<crate::db::LlmSourceRow> = images
        .iter()
        .filter(|row| row.cite_no == chosen_cite)
        .map(|row| (*row).clone())
        .collect();
    if rows.is_empty() {
        return Err(format!(
            "出典 [{chosen_cite}] は見返せる画像ではありません。"
        ));
    }
    crate::llm::transcript::sort_image_pages(&mut rows);
    let page = arg_i64(args.get("page")).filter(|n| *n > 0);
    let row = if rows.len() == 1 {
        let only = &rows[0];
        if let Some(want) = page {
            match crate::llm::transcript::parse_pdf_page_no(&only.paragraph_id) {
                Some(have) if i64::from(have) == want => only.clone(),
                Some(_) => {
                    return Err(format!(
                        "出典 [{chosen_cite}] に {want} ページ目はありません。{}",
                        page_list(&rows)
                    ));
                }
                None => only.clone(),
            }
        } else {
            only.clone()
        }
    } else if let Some(want) = page {
        rows.iter()
            .find(|row| {
                crate::llm::transcript::parse_pdf_page_no(&row.paragraph_id)
                    .is_some_and(|n| i64::from(n) == want)
            })
            .cloned()
            .ok_or_else(|| {
                format!(
                    "出典 [{chosen_cite}] に {want} ページ目はありません。{}",
                    page_list(&rows)
                )
            })?
    } else {
        return Err(format!(
            "出典 [{chosen_cite}] は複数ページです。page にページ番号を指定してください。{}",
            page_list(&rows)
        ));
    };
    let view = super::page_view::parse_look_view(args)?;
    Ok(LookImageTarget {
        source_id: row.id.clone(),
        focus: focus.to_string(),
        label: with_view_note(look_label(chosen_cite, &row), &view),
        view,
    })
}

fn look_label(cite: i64, row: &crate::db::LlmSourceRow) -> String {
    let name = if row.title.trim().is_empty() {
        row.path.trim()
    } else {
        row.title.trim()
    };
    let name = if name.is_empty() {
        "添付画像"
    } else {
        name
    };
    match crate::llm::transcript::parse_pdf_page_no(&row.paragraph_id) {
        Some(page) => format!("[{cite}] {name} {page}ページ目を見返した結果"),
        None => format!("[{cite}] {name}を見返した結果"),
    }
}

fn image_choice_line(rows: &[&crate::db::LlmSourceRow]) -> String {
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    for row in rows {
        if row.cite_no <= 0 || !seen.insert(row.cite_no) {
            continue;
        }
        let name = if row.title.trim().is_empty() {
            row.path.trim()
        } else {
            row.title.trim()
        };
        let name = if name.is_empty() {
            "添付画像"
        } else {
            name
        };
        parts.push(format!("[{}] {name}", row.cite_no));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" {}", parts.join("、"))
    }
}

fn page_list(rows: &[crate::db::LlmSourceRow]) -> String {
    let pages: Vec<String> = rows
        .iter()
        .filter_map(|row| crate::llm::transcript::parse_pdf_page_no(&row.paragraph_id))
        .map(|n| n.to_string())
        .collect();
    if pages.is_empty() {
        String::new()
    } else {
        format!("ページ: {}", pages.join("、"))
    }
}

pub fn format_remote_index_system_line() -> String {
    "\n別PCの共有フォルダも検索対象です。ファイル出典に（リモート）が付くことがあります。メールと送信者はこのPCだけです。期間はホストが対応しているときだけ別PCにも効きます。".into()
}

/// Hybrid and host-only modes add the "shared folders are also in scope" line.
/// A remote-only thread scope already says this PC is excluded, so that line would contradict it.
pub fn include_hybrid_remote_system_line(search_mode: &str, thread_prefix: &str) -> bool {
    matches!(search_mode, "hybrid" | "remote") && !is_remote_only_thread(thread_prefix)
}

pub fn scopes_are_remote_only(scopes: &[String]) -> bool {
    scopes.iter().any(|s| search::is_remote_only_scope(s))
}

pub fn is_remote_only_thread(raw: &str) -> bool {
    scopes_are_remote_only(&parse_thread_scopes(raw))
}

/// Host index search runs beside the local one. Mail listing and a mail-folder scope stay here.
/// A remote-only thread scope queries the host even when settings are local-only.
pub fn should_run_remote_sidecar(
    search_mode: &str,
    list_mail: bool,
    mail_from: Option<&str>,
    outer_scopes: &[String],
) -> bool {
    if list_mail {
        return false;
    }
    if mail_from.map(str::trim).is_some_and(|s| !s.is_empty()) {
        return false;
    }
    if scopes_are_remote_only(outer_scopes) {
        return true;
    }
    if search_mode != "hybrid" && search_mode != "remote" {
        return false;
    }
    if !outer_scopes.is_empty()
        && outer_scopes
            .iter()
            .all(|p| p.trim().starts_with("mailfolder:"))
    {
        return false;
    }
    true
}

/// Filesystem prefixes to send to the host. Mail folders and the remote-only mark are not paths.
pub fn remote_chat_prefixes(outer: &[String]) -> Vec<String> {
    outer
        .iter()
        .map(|s| s.trim())
        .filter(|s| {
            !s.is_empty() && !s.starts_with("mailfolder:") && !search::is_remote_only_scope(s)
        })
        .map(|s| s.to_string())
        .collect()
}

pub const REMOTE_DATE_UNSUPPORTED: &str =
    "ホストが期間指定に未対応のため、別 PC の結果は使わなかった。";

/// Drop host hits when this query had a date and the host did not apply it.
pub fn remote_date_rejection(asked_date: bool, date_applied: bool) -> Option<&'static str> {
    if asked_date && !date_applied {
        Some(REMOTE_DATE_UNSUPPORTED)
    } else {
        None
    }
}

/// Keep the host's rank. Paths already returned locally are omitted. Cap is paragraphs, not files.
pub fn select_remote_chat_hits(
    local: &[SearchHit],
    remote: &[SearchHit],
    k: usize,
) -> Vec<SearchHit> {
    if k == 0 {
        return Vec::new();
    }
    let local_paths: HashSet<String> = local.iter().map(|h| h.path.to_ascii_lowercase()).collect();
    let mut seen_ids = HashSet::new();
    let mut out = Vec::new();
    for hit in remote {
        if local_paths.contains(&hit.path.to_ascii_lowercase()) {
            continue;
        }
        if !seen_ids.insert(hit.id.to_ascii_lowercase()) {
            continue;
        }
        out.push(hit.clone());
        if out.len() >= k {
            break;
        }
    }
    out
}

/// Chat always retrieves locally with [`search::SearchOpts::for_llm`].
/// `remote` mode still skips this PC's files. Mail stays.
fn prepare_chat_local_search(mode: &str, mut filter: search::SearchFilter) -> search::SearchFilter {
    if mode == "remote" {
        filter.file_paths = Some(Vec::new());
    }
    filter
}

pub fn should_run_web_sidecar(web_search: bool, list_mail: bool, search_q: &str) -> bool {
    web_search && !list_mail && !search_q.trim().is_empty()
}

fn run_index_search(
    state: &AppState,
    query: &str,
    path_prefix: Option<&str>,
    k: usize,
    filter: &search::SearchFilter,
    list_mail: bool,
    exts: Option<&[String]>,
) -> Result<Vec<SearchHit>, String> {
    let mut settings = state.settings.read().clone();
    let mode = settings.search_mode.clone();
    let user_dict = state.user_dict.read().clone();
    if list_mail {
        if filter.mail_paths_union().is_none() {
            search::note_match_search(false);
            return Ok(Vec::new());
        }
        let listed =
            search::list_mail_hits_for_filter(state.mail_backend.as_ref(), &settings, filter, k);
        let mut hits = listed?;
        hits.retain(|hit| search_hit_allowed(state, hit).unwrap_or(false));
        return Ok(hits);
    }
    // Hybrid and remote modes would drop SearchOpts inside run_search_with_opts.
    // Force local so this half stays on for_llm. The host is a separate call.
    settings.search_mode = "local".into();
    let filter = prepare_chat_local_search(&mode, filter.clone());
    let hits = search::run_search_precise(
        &settings,
        state.backend.as_ref(),
        Some(state.mail_backend.as_ref()),
        None,
        query,
        unit_limit_for(k),
        path_prefix,
        exts,
        &user_dict,
        UNITS_PER_FILE,
        &filter,
    );
    let mut hits = hits?;
    hits.retain(|hit| search_hit_allowed(state, hit).unwrap_or(false));
    Ok(hits)
}

/// Search may return a Tantivy hit whose files row is missing, as older tests do.
/// Drop it only when the folder is disabled or the path is excluded.
fn search_hit_allowed(state: &AppState, hit: &SearchHit) -> Result<bool, String> {
    if crate::chatwork::is_chatwork_path(&hit.path) || crate::mail::is_outlook_path(&hit.path) {
        return local_hit_searchable(state, hit);
    }
    if state
        .db
        .find_indexed_file(&hit.path)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return local_path_searchable(state, &hit.path);
    }
    if path_excluded(state, &hit.path)? {
        return Ok(false);
    }
    Ok(true)
}

fn unit_limit_for(k: usize) -> usize {
    k.saturating_mul(UNITS_PER_FILE).min(24).max(k.min(24))
}

/// Label written to the harness log. Invented names become `unknown`.
pub(crate) fn metrics_tool_label(name: &str) -> &'static str {
    known_tool_name(name).unwrap_or("unknown")
}

fn known_tool_name(name: &str) -> Option<&'static str> {
    Some(match name {
        TOOL_SEARCH => TOOL_SEARCH,
        TOOL_SEARCH_WEB => TOOL_SEARCH_WEB,
        TOOL_LAW => TOOL_LAW,
        TOOL_LIST_CALENDAR => TOOL_LIST_CALENDAR,
        TOOL_READ => TOOL_READ,
        TOOL_LOOK_IMAGE => TOOL_LOOK_IMAGE,
        TOOL_READ_URL => TOOL_READ_URL,
        TOOL_LIST_NOTES => TOOL_LIST_NOTES,
        TOOL_READ_NOTE => TOOL_READ_NOTE,
        TOOL_CREATE_NOTE => TOOL_CREATE_NOTE,
        TOOL_WRITE_NOTE => TOOL_WRITE_NOTE,
        TOOL_EDIT_OFFICE => TOOL_EDIT_OFFICE,
        TOOL_LIST_FOLDERS => TOOL_LIST_FOLDERS,
        TOOL_COPY_INDEXED_OFFICE => TOOL_COPY_INDEXED_OFFICE,
        TOOL_OUTPUT_FILE => TOOL_OUTPUT_FILE,
        TOOL_CREATE_DOCX => TOOL_CREATE_DOCX,
        TOOL_CREATE_XLSX => TOOL_CREATE_XLSX,
        TOOL_CREATE_HTML => TOOL_CREATE_HTML,
        TOOL_EDIT_HTML => TOOL_EDIT_HTML,
        TOOL_EDIT_SCAN => TOOL_EDIT_SCAN,
        TOOL_READ_USAGE => TOOL_READ_USAGE,
        TOOL_UPDATE_SETTING => TOOL_UPDATE_SETTING,
        crate::llm::created_files::TOOL_SHOW_OUTPUT => crate::llm::created_files::TOOL_SHOW_OUTPUT,
        crate::llm::created_files::TOOL_DELETE_OUTPUT => {
            crate::llm::created_files::TOOL_DELETE_OUTPUT
        }
        crate::llm::subagent::TOOL_DELEGATE => crate::llm::subagent::TOOL_DELEGATE,
        "list_output_files" => "list_output_files",
        "read_output_file" => "read_output_file",
        "list_routines" => "list_routines",
        "create_routine" => "create_routine",
        "update_routine" => "update_routine",
        "delete_routine" => "delete_routine",
        "set_routine_enabled" => "set_routine_enabled",
        "search_routine_runs" => "search_routine_runs",
        _ => return None,
    })
}

/// Keywords the search tool would accept. Argument text is not returned.
pub(crate) fn metrics_search_query_count(arguments: &str) -> u32 {
    let Ok(args) = crate::llm::tool_args::parse_tool_arguments(TOOL_SEARCH, arguments) else {
        return 0;
    };
    search_queries_from_args(&args).len() as u32
}

/// Units execution accepts from this call's arguments. Argument text is not returned.
/// Argument checks that reject the call count as 0. A batch counts only the first
/// [`MAX_READ_UNITS`] targets, which is what execution reads. Whether the citation
/// or paragraph exists is known only when the tool runs, so a well-formed call
/// still counts even if that later lookup finds nothing.
pub(crate) fn metrics_read_unit_count(arguments: &str) -> u32 {
    let Ok(args) = crate::llm::tool_args::parse_tool_arguments(TOOL_READ, arguments) else {
        return 0;
    };
    if let Some(batch) = read_unit_batch_targets(&args) {
        return batch.len().min(MAX_READ_UNITS) as u32;
    }
    match route_read_unit(&args) {
        ReadRoute::Saved(_) if saved_selection_args_rejected(&args) => 0,
        ReadRoute::Saved(_) | ReadRoute::Paragraph(_) => 1,
        ReadRoute::NeedCite | ReadRoute::Empty => 0,
    }
}

/// True when `read_saved_selection` rejects the sub-arguments before reading.
/// Citation lookup is left to execution.
fn saved_selection_args_rejected(args: &Value) -> bool {
    match parse_article_args(args.get("articles")) {
        Err(_) => return true,
        Ok(articles) if !articles.is_empty() => return false,
        Ok(_) => {}
    }
    if !range_arg_active(args.get("start")) && !range_arg_active(args.get("end")) {
        return false;
    }
    let start = match optional_char_pos(args.get("start"), "start") {
        Ok(start) => start.unwrap_or(1),
        Err(_) => return true,
    };
    let end = match optional_char_pos(args.get("end"), "end") {
        Ok(end) => end,
        Err(_) => return true,
    };
    // Order does not depend on the document. PastEnd does, so it stays with execution.
    // Compare the numbers directly: do not build a string as long as start or end.
    end.is_some_and(|end| end < start)
}

fn search_queries_from_args(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    push_search_query_value(&mut out, args.get("query"));
    push_search_query_value(&mut out, args.get("queries"));
    out.truncate(MAX_SEARCH_QUERIES);
    out
}

fn push_search_query_value(out: &mut Vec<String>, value: Option<&Value>) {
    match value {
        Some(Value::String(text)) => push_search_query(out, Some(text)),
        Some(Value::Array(items)) => {
            for item in items {
                push_search_query(out, item.as_str());
            }
        }
        _ => {}
    }
}

fn empty_search_query_message() -> String {
    "query が空です。例: {\"queries\": [\"term1\", \"term2\"]}".into()
}

/// Finishing tools stay available after the tool-result budget is spent.
pub fn tool_allowed_after_budget(name: &str) -> bool {
    matches!(
        name,
        TOOL_LIST_NOTES
            | TOOL_READ_NOTE
            | TOOL_CREATE_NOTE
            | TOOL_WRITE_NOTE
            | TOOL_EDIT_OFFICE
            | TOOL_COPY_INDEXED_OFFICE
            | TOOL_OUTPUT_FILE
            | TOOL_CREATE_DOCX
            | TOOL_CREATE_XLSX
            | TOOL_CREATE_HTML
            | TOOL_EDIT_HTML
            | TOOL_EDIT_SCAN
            | "list_output_files"
            | "read_output_file"
            | "list_routines"
            | TOOL_UPDATE_SETTING
    ) || name == crate::llm::created_files::TOOL_SHOW_OUTPUT
        || name == crate::llm::created_files::TOOL_DELETE_OUTPUT
        || crate::routines::manage::chat_routine_tool_mutates(name)
}

/// Create and edit confirmations must reach the model even when the reserve is spent.
pub fn tool_keeps_save_confirmation(name: &str, arguments: &str) -> bool {
    if matches!(
        name,
        TOOL_CREATE_NOTE
            | TOOL_WRITE_NOTE
            | TOOL_EDIT_OFFICE
            | TOOL_COPY_INDEXED_OFFICE
            | TOOL_CREATE_DOCX
            | TOOL_CREATE_XLSX
            | TOOL_CREATE_HTML
            | TOOL_EDIT_HTML
            | TOOL_EDIT_SCAN
            | TOOL_UPDATE_SETTING
    ) || name == crate::llm::created_files::TOOL_DELETE_OUTPUT
        || crate::routines::manage::chat_routine_tool_mutates(name)
    {
        return true;
    }
    if name == TOOL_OUTPUT_FILE {
        return output_file_action(arguments) == "rename";
    }
    false
}

fn output_file_action(arguments: &str) -> String {
    crate::llm::tool_args::parse_tool_arguments(TOOL_OUTPUT_FILE, arguments)
        .ok()
        .and_then(|args| {
            args.get("action")
                .and_then(|value| value.as_str())
                .map(|action| action.trim().to_string())
        })
        .unwrap_or_default()
}

/// Search and file-read tools keep a detailed metrics code. Every other tool logs `unclassified`.
pub fn metrics_result_code(name: &str, code: &str) -> &'static str {
    if code == "blocked_budget" {
        return "blocked_budget";
    }
    if !metrics_code_is_classified(name) {
        return "unclassified";
    }
    match code {
        "ok" => "ok",
        "ok_empty" => "ok_empty",
        "err_empty_query" => "err_empty_query",
        "err_bad_args" => "err_bad_args",
        "err_invalid_json" => "err_invalid_json",
        "err_runtime" => "err_runtime",
        _ => "err_runtime",
    }
}

fn metrics_code_is_classified(name: &str) -> bool {
    matches!(
        name,
        TOOL_SEARCH
            | TOOL_SEARCH_WEB
            | TOOL_READ
            | TOOL_OUTPUT_FILE
            | "read_output_file"
            | "list_output_files"
    )
}

/// Token cap for one closing-phase read, so a later round does not trim it again.
pub const CLOSING_READ_TOKEN_CAP: usize = 2_048;

/// Record one tool call the same way for chat and routine metrics.
pub fn note_round_call(
    round_tools: &mut Vec<String>,
    round_query_counts: &mut Vec<u32>,
    round_result_codes: &mut Vec<String>,
    round_hits_new: &mut u32,
    round_hits_seen: &mut u32,
    name: &str,
    arguments: &str,
    code: &str,
    hits_new: u32,
    hits_seen: u32,
) {
    round_tools.push(name.to_string());
    if name == TOOL_SEARCH {
        round_query_counts.push(metrics_search_query_count(arguments));
    }
    if name == TOOL_SEARCH || name == TOOL_SEARCH_WEB {
        *round_hits_new = round_hits_new.saturating_add(hits_new);
        *round_hits_seen = round_hits_seen.saturating_add(hits_seen);
    }
    round_result_codes.push(metrics_result_code(name, code).to_string());
}

fn create_html_reject_code(arguments: &str) -> &'static str {
    let trimmed = arguments.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return "err_bad_args";
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(_)) => "err_bad_args",
        Ok(_) => "err_bad_args",
        Err(_) => "err_invalid_json",
    }
}

fn query_is_list_mail(query: &str, mail_from: Option<&str>) -> bool {
    mail_from.is_some_and(|from| !from.trim().is_empty())
        && topical_query(query, mail_from).is_empty()
}

fn push_search_query(out: &mut Vec<String>, raw: Option<&str>) {
    let Some(text) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return;
    };
    if !out.iter().any(|have| have == text) {
        out.push(text.to_string());
    }
}

fn hit_unit_key(hit: &SearchHit) -> String {
    format!("{}\n{}", hit.path.to_ascii_lowercase(), hit.id.trim())
}

fn interleave_query_hits(per_query: &[Vec<SearchHit>]) -> Vec<SearchHit> {
    let mut indexes = vec![0usize; per_query.len()];
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    loop {
        let mut progressed = false;
        for (query_index, hits) in per_query.iter().enumerate() {
            while indexes[query_index] < hits.len() {
                let hit = hits[indexes[query_index]].clone();
                indexes[query_index] += 1;
                if seen.insert(hit_unit_key(&hit)) {
                    out.push(hit);
                    progressed = true;
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    out
}

fn fill_outside_without_taking_preferred_slots(
    hits: Vec<SearchHit>,
    preferred: &[String],
    limit: usize,
) -> Vec<SearchHit> {
    let other_cap = limit.saturating_sub(preferred_quota(limit));
    let mut out = Vec::new();
    let mut held_outside = Vec::new();
    let mut taken_others = 0usize;
    for hit in hits {
        if path_in_any_folder(&hit.path, preferred) {
            out.push(hit);
        } else if taken_others < other_cap {
            taken_others += 1;
            out.push(hit);
        } else {
            held_outside.push(hit);
        }
    }
    for hit in held_outside {
        if out.len() >= limit {
            break;
        }
        out.push(hit);
    }
    out.truncate(limit);
    out
}

struct QuerySearchBatch {
    hits_by_query: Vec<Vec<SearchHit>>,
    remote_hits_by_query: Vec<Vec<SearchHit>>,
    remote_note: Option<String>,
    remote_errors: Vec<String>,
    remote_date_rejected: bool,
    web_hits_all: Vec<crate::llm::searxng::WebHit>,
    web_errors: Vec<String>,
    ran_web: bool,
    web_successes: usize,
    list_mail: bool,
    local_totals: search::MatchCountAcc,
}

struct OneQuerySearch {
    hits: Vec<SearchHit>,
    remote: Option<Result<(Vec<SearchHit>, bool), String>>,
    web: Option<Result<Vec<crate::llm::searxng::WebHit>, String>>,
    query_list_mail: bool,
    local_totals: search::MatchCountAcc,
}

fn merge_match_counts(into: &mut search::MatchCountAcc, part: search::MatchCountAcc) {
    into.searched |= part.searched;
    into.at_limit |= part.at_limit;
    into.hits.extend(part.hits);
    into.relaxed_ids.extend(part.relaxed_ids);
    into.exact_ids.extend(part.exact_ids);
}

fn count_fetched_hits(hits: &[SearchHit]) -> (usize, usize) {
    let mut paragraphs = HashSet::new();
    let mut files = HashSet::new();
    for hit in hits {
        if !hit.id.is_empty() {
            paragraphs.insert(hit.id.clone());
        }
        if !hit.path.is_empty() {
            files.insert(hit.path.to_ascii_lowercase());
        }
    }
    (paragraphs.len(), files.len())
}

fn format_match_totals_line(
    paragraphs: usize,
    files: usize,
    shown: usize,
    relaxed: bool,
    local_only: bool,
    at_limit: bool,
) -> String {
    let head = if local_only { "このPC" } else { "一致" };
    let bound = if at_limit { "以上" } else { "" };
    let mut line =
        format!("{head}: {paragraphs}段落{bound} / {files}ファイル{bound}。表示: {shown}段落。");
    if relaxed {
        line.push_str("条件を緩めて検索");
    }
    line
}

#[allow(clippy::too_many_arguments)]
fn run_one_search_query(
    state: &AppState,
    one: &str,
    scopes: &SearchScopes,
    k: usize,
    date: search::DateFilter,
    mail_from: Option<&str>,
    sort_date: bool,
    web_search: bool,
    after: Option<&str>,
    before: Option<&str>,
    exts: Option<&[String]>,
) -> Result<OneQuerySearch, String> {
    let topical = topical_query(one, mail_from);
    let query_list_mail = query_is_list_mail(one, mail_from);
    let search_q = if query_list_mail || topical.is_empty() {
        one
    } else {
        topical.as_str()
    };
    let run_web = should_run_web_sidecar(web_search, query_list_mail, search_q);
    let web_job = if run_web {
        let settings = state.settings.read().clone();
        let q = search_q.to_string();
        Some(std::thread::spawn(move || {
            crate::llm::searxng::search(&settings, &q)
        }))
    } else {
        None
    };
    let run_remote = should_run_remote_sidecar(
        &state.settings.read().search_mode,
        query_list_mail,
        mail_from,
        &scopes.outer,
    );
    let remote_job = if run_remote {
        let settings = state.settings.read().clone();
        let q = search_q.to_string();
        let prefixes = remote_chat_prefixes(&scopes.outer);
        let user_dict = state.user_dict.read().clone();
        let after_s = after
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let before_s = before
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let k_remote = k;
        let exts_remote = exts.map(|items| items.to_vec());
        Some(std::thread::spawn(move || {
            let rewritten = search::apply_user_dictionary(&q, &user_dict);
            let remote = search::RemoteArgosBackend::from_settings(&settings)?;
            remote.search_chat(
                &rewritten,
                k_remote,
                &prefixes,
                search::SearchOpts::for_llm(UNITS_PER_FILE),
                after_s.as_deref(),
                before_s.as_deref(),
                exts_remote.as_deref(),
            )
        }))
    } else {
        None
    };
    search::begin_match_count();
    let hits = match run_index_search_multi(
        state,
        search_q,
        scopes,
        k,
        date,
        mail_from,
        sort_date,
        query_list_mail,
        exts,
    ) {
        Ok(hits) => hits,
        Err(e) => {
            let _ = search::take_match_count();
            return Err(e);
        }
    };
    let mut local_totals = search::take_match_count();
    local_totals
        .hits
        .retain(|hit| search_hit_allowed(state, hit).unwrap_or(false));
    let remote = remote_job.map(|job| match job.join() {
        Ok(Ok(found)) => Ok((found.hits, found.date_applied)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("リモート検索スレッドが失敗しました。".into()),
    });
    let web = web_job.map(|job| match job.join() {
        Ok(result) => result,
        Err(_) => Err("ウェブ検索スレッドが失敗しました。".into()),
    });
    Ok(OneQuerySearch {
        hits,
        remote,
        web,
        query_list_mail,
        local_totals,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_search_queries(
    state: &AppState,
    queries: &[String],
    scopes: &SearchScopes,
    k: usize,
    date: search::DateFilter,
    mail_from: Option<&str>,
    sort_date: bool,
    web_search: bool,
    after: Option<&str>,
    before: Option<&str>,
    exts: Option<&[String]>,
) -> Result<QuerySearchBatch, String> {
    let mut parts: Vec<Option<OneQuerySearch>> = (0..queries.len()).map(|_| None).collect();
    if queries.len() <= 1 {
        for (index, one) in queries.iter().enumerate() {
            parts[index] = Some(run_one_search_query(
                state, one, scopes, k, date, mail_from, sort_date, web_search, after, before, exts,
            )?);
        }
    } else {
        for chunk_start in (0..queries.len()).step_by(SEARCH_QUERY_CONCURRENCY) {
            let chunk_end = (chunk_start + SEARCH_QUERY_CONCURRENCY).min(queries.len());
            let chunk: Result<Vec<OneQuerySearch>, String> = std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for one in &queries[chunk_start..chunk_end] {
                    handles.push(scope.spawn(|| {
                        run_one_search_query(
                            state, one, scopes, k, date, mail_from, sort_date, web_search, after,
                            before, exts,
                        )
                    }));
                }
                let mut joined = Vec::new();
                for handle in handles {
                    joined.push(handle.join());
                }
                let mut out = Vec::new();
                let mut first_err = None;
                for item in joined {
                    match item {
                        Ok(Ok(part)) => out.push(part),
                        Ok(Err(e)) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                        Err(_) => {
                            if first_err.is_none() {
                                first_err = Some("検索スレッドが失敗しました。".to_string());
                            }
                        }
                    }
                }
                match first_err {
                    Some(e) => Err(e),
                    None => Ok(out),
                }
            });
            for (offset, part) in chunk?.into_iter().enumerate() {
                parts[chunk_start + offset] = Some(part);
            }
        }
    }

    let mut hits_by_query = Vec::new();
    let mut remote_hits_by_query = Vec::new();
    let mut remote_note = None;
    let mut remote_errors = Vec::new();
    let mut remote_date_rejected = false;
    let mut web_hits_all = Vec::new();
    let mut web_errors = Vec::new();
    let mut ran_web = false;
    let mut web_successes = 0usize;
    let mut list_mail = true;
    let mut saw_query = false;
    let mut local_totals = search::MatchCountAcc::default();
    for part in parts.into_iter().flatten() {
        saw_query = true;
        if !part.query_list_mail {
            list_mail = false;
        }
        merge_match_counts(&mut local_totals, part.local_totals);
        hits_by_query.push(part.hits);
        match part.remote {
            Some(Ok((found_hits, date_applied))) => {
                if let Some(note) = remote_date_rejection(date.is_active(), date_applied) {
                    remote_date_rejected = true;
                    remote_note = Some(note.to_string());
                } else if !remote_date_rejected {
                    remote_hits_by_query.push(found_hits);
                }
            }
            Some(Err(e)) => {
                if e == "リモート検索スレッドが失敗しました。" {
                    remote_errors.push(e);
                } else {
                    remote_errors.push(format!("リモート検索に失敗: {e}"));
                }
            }
            None => {}
        }
        match part.web {
            Some(Ok(found_web)) => {
                ran_web = true;
                web_successes += 1;
                web_hits_all.extend(found_web);
            }
            Some(Err(e)) => {
                ran_web = true;
                web_errors.push(e);
            }
            None => {}
        }
    }
    if !saw_query {
        list_mail = false;
    }
    Ok(QuerySearchBatch {
        hits_by_query,
        remote_hits_by_query,
        remote_note,
        remote_errors,
        remote_date_rejected,
        web_hits_all,
        web_errors,
        ran_web,
        web_successes,
        list_mail,
        local_totals,
    })
}

fn merge_multi_query_hits(
    per_query: Vec<Vec<SearchHit>>,
    k: usize,
    sort_date: bool,
    list_mail: bool,
    preferred: &[String],
) -> Vec<SearchHit> {
    let mut hits: Vec<SearchHit> = per_query.iter().flatten().cloned().collect();
    if sort_date || list_mail {
        hits.sort_by(|a, b| {
            let da: i64 = a.mail_date.parse().unwrap_or(0);
            let db: i64 = b.mail_date.parse().unwrap_or(0);
            db.cmp(&da)
        });
        let mut seen = HashSet::new();
        hits.retain(|hit| seen.insert(hit.path.to_ascii_lowercase()));
        hits.truncate(k);
        return hits;
    }
    // Each query already applied the preferred-folder quota and its own score floor.
    if per_query.len() <= 1 {
        return per_query.into_iter().next().unwrap_or_default();
    }
    let limit = unit_limit_for(k);
    let merged = interleave_query_hits(&per_query);
    if preferred.is_empty() {
        let mut merged = merged;
        merged.truncate(limit);
        return merged;
    }
    fill_outside_without_taking_preferred_slots(merged, preferred, limit)
}

fn dedupe_web_hits(hits: Vec<crate::llm::searxng::WebHit>) -> Vec<crate::llm::searxng::WebHit> {
    let mut seen = HashSet::new();
    hits.into_iter()
        .filter(|hit| seen.insert(hit.url.to_ascii_lowercase()))
        .collect()
}

fn write_note_mode(args: &Value) -> String {
    args.get("mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .unwrap_or("replace")
        .to_ascii_lowercase()
}

fn compose_note_write(
    current: &str,
    args: &Value,
    memo: &str,
    mode: &str,
) -> Result<String, String> {
    let heading = args
        .get("heading")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    match mode {
        "replace" => {
            if heading.is_some() {
                return Err(
                    "全文置換では heading を指定できません。ノートは変更していません。追記は mode=append、節の更新は mode=section を使ってください。"
                        .into(),
                );
            }
            Ok(memo.to_string())
        }
        "append" => {
            if let Some(heading) = heading {
                append_note_section(current, heading, memo)
            } else {
                crate::notes_md::append_chunk(current, None, memo).map_err(|err| err.message(""))
            }
        }
        "section" => {
            let Some(heading) = heading else {
                return Err("section では heading が必要です。ノートは変更していません。".into());
            };
            replace_note_section(current, heading, memo)
        }
        other => Err(format!(
            "mode は replace、append、section のいずれかです（{other}）。ノートは変更していません。"
        )),
    }
}

fn section_error(heading: &str, err: crate::notes_md::SectionError) -> String {
    format!("{}ノートは変更していません。", err.message(heading))
}

fn append_note_section(md: &str, heading: &str, chunk: &str) -> Result<String, String> {
    let sections = crate::notes_md::split_sections(md);
    crate::notes_md::find_section(&sections, heading).map_err(|err| section_error(heading, err))?;
    let want = crate::notes_md::normalize_heading(heading);
    let piece = crate::notes_md::format_append_chunk(chunk);
    let mut out = String::new();
    for section in sections {
        if section.level > 0 && crate::notes_md::normalize_heading(&section.heading) == want {
            let mut text = section.text;
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&piece);
            out.push_str(&text);
        } else {
            out.push_str(&section.text);
        }
    }
    Ok(out)
}

fn replace_note_section(md: &str, heading: &str, memo: &str) -> Result<String, String> {
    let sections = crate::notes_md::split_sections(md);
    let found = crate::notes_md::find_section(&sections, heading)
        .map_err(|err| section_error(heading, err))?;
    let next = crate::notes_md::normalize_section_text(heading, memo, found.level);
    crate::notes_md::replace_section(md, heading, &next).map_err(|err| section_error(heading, err))
}

enum ReadBatchTarget {
    Cite(i64),
    Paragraph(String),
}

fn read_unit_batch_targets(args: &Value) -> Option<Vec<ReadBatchTarget>> {
    let mut out = Vec::new();
    if let Some(items) = args.get("cite_nos").and_then(Value::as_array) {
        for item in items {
            if let Some(n) = arg_i64(Some(item)).filter(|n| *n > 0) {
                out.push(ReadBatchTarget::Cite(n));
            }
        }
    }
    if let Some(items) = args.get("paragraph_ids").and_then(Value::as_array) {
        for item in items {
            if let Some(id) = item.as_str().map(str::trim).filter(|id| !id.is_empty()) {
                out.push(ReadBatchTarget::Paragraph(id.to_string()));
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn tool_read_unit_batch(
    state: &AppState,
    thread_id: &str,
    thread_scope: Option<&str>,
    args: &Value,
    targets: Vec<ReadBatchTarget>,
) -> Result<ToolExec, String> {
    let _ = args;
    let extra: Vec<String> = targets
        .iter()
        .skip(MAX_READ_UNITS)
        .map(|target| match target {
            ReadBatchTarget::Cite(n) => format!("cite_no {n}"),
            ReadBatchTarget::Paragraph(id) => format!("paragraph_id {id}"),
        })
        .collect();
    let take = targets.into_iter().take(MAX_READ_UNITS);
    let also_remote = thread_scope.is_some_and(is_remote_only_thread);
    let mut new_rows = Vec::new();
    let mut consumed = Vec::new();
    let mut unread = extra;
    let mut used_chars = 0usize;
    let mut ok_count = 0usize;
    let mut refused_scope = false;
    let mut failure_codes: Vec<&'static str> = Vec::new();
    for target in take {
        match target {
            ReadBatchTarget::Cite(cite_no) => {
                let exec = read_saved_selection(&state.db, thread_id, cite_no, &json!({}));
                let add = exec.content.chars().count();
                if used_chars > 0 && used_chars + add > MAX_READ_BATCH_CHARS {
                    unread.push(format!("cite_no {cite_no}"));
                    continue;
                }
                used_chars += add;
                consumed.extend(exec.consumed);
                if exec.result_code == "ok" {
                    ok_count += 1;
                } else {
                    failure_codes.push(exec.result_code);
                }
                if !exec.content.trim().is_empty() {
                    new_rows.push(exec.content);
                }
            }
            ReadBatchTarget::Paragraph(paragraph_id) => {
                if !thread_index_search_enabled(state, thread_id)
                    || paragraph_id_out_of_scope(state, thread_id, thread_scope, &paragraph_id)?
                {
                    refused_scope = true;
                    failure_codes.push("err_runtime");
                    continue;
                }
                let remote_only = thread_scope.is_some_and(is_remote_only_thread);
                let Some(hit) = preview_hit_scoped(state, &paragraph_id, also_remote, remote_only)?
                else {
                    refused_scope = true;
                    failure_codes.push("err_runtime");
                    continue;
                };
                if !read_hit_in_scope(state, thread_scope, &hit)? {
                    refused_scope = true;
                    failure_codes.push("err_runtime");
                    continue;
                }
                let preview = hit_body_capped(&enrich_hit(state, &hit), READ_BODY_CAP);
                let mut add = preview.chars().count();
                if let Ok(Some(pending)) = state
                    .db
                    .find_pending_llm_source(thread_id, &hit.path, &hit.id)
                {
                    add = add.max(pending.body.chars().count());
                }
                if let Ok(Some(cited)) = state
                    .db
                    .find_cited_llm_source(thread_id, &hit.path, &hit.id)
                {
                    add = add.max(cited.body.chars().count());
                }
                if used_chars > 0 && used_chars + add > MAX_READ_BATCH_CHARS {
                    unread.push(format!("paragraph_id {paragraph_id}"));
                    continue;
                }
                let mut rows = Vec::new();
                persist_read(state, thread_id, &hit, &mut rows, &mut consumed)?;
                let body = format_sources(&rows);
                used_chars += add;
                if body.trim().is_empty() {
                    failure_codes.push("err_runtime");
                } else {
                    ok_count += 1;
                }
                new_rows.push(body);
            }
        }
    }
    let mut content = String::new();
    if !unread.is_empty() {
        content.push_str("読めなかった単位: ");
        content.push_str(&unread.join("、"));
        content.push_str("。件数または返却量の上限です。");
    }
    if refused_scope {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(READ_OUT_OF_SCOPE);
    }
    if !new_rows.is_empty() {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&new_rows.join("\n"));
    }
    if content.trim().is_empty() {
        content = "本文が空です。".into();
    }
    let result_code = if ok_count > 0 {
        "ok"
    } else if !failure_codes.is_empty() && failure_codes.iter().all(|code| *code == "err_bad_args")
    {
        "err_bad_args"
    } else {
        "err_runtime"
    };
    Ok(ToolExec {
        content,
        consumed,
        saved_file: None,
        wrote_note_id: None,
        removed_keep_keys: Vec::new(),
        result_code,
        hits_new: 0,
        hits_seen: 0,
        search_totals: None,
    })
}

/// Share of the result slots kept for the preferred folder.
const PREFERRED_FOLDER_SHARE: f32 = 0.6;
/// How close to the best in-folder hit an outside hit must score to spend one of the
/// remaining slots. Below this the slot returns to the preferred folder: a narrowing that
/// was right should not be diluted with weak cross-folder noise.
const OTHER_FOLDER_SCORE_RATIO: f32 = 0.6;

fn run_index_search_multi(
    state: &AppState,
    query: &str,
    scopes: &SearchScopes,
    k: usize,
    date: search::DateFilter,
    mail_from: Option<&str>,
    sort_date: bool,
    list_mail: bool,
    exts: Option<&[String]>,
) -> Result<Vec<SearchHit>, String> {
    // The mark is not a folder. Searching it locally would miss, and mail stays off too.
    if scopes_are_remote_only(&scopes.outer) {
        return Ok(Vec::new());
    }
    let prefixes: Vec<Option<&str>> = if scopes.outer.is_empty() {
        vec![None]
    } else {
        scopes.outer.iter().map(|p| Some(p.as_str())).collect()
    };
    let mut all = Vec::new();
    for prefix in prefixes {
        let filter =
            search::build_search_filter(&state.db, date, mail_from, prefix, exts, sort_date)?;
        all.extend(run_index_search(
            state, query, prefix, k, &filter, list_mail, exts,
        )?);
    }
    if sort_date || list_mail {
        all.sort_by(|a, b| {
            let da: i64 = a.mail_date.parse().unwrap_or(0);
            let db: i64 = b.mail_date.parse().unwrap_or(0);
            db.cmp(&da)
        });
        let mut seen = HashSet::new();
        all.retain(|h| seen.insert(h.path.to_ascii_lowercase()));
        all.truncate(k);
        return Ok(all);
    }

    let limit = unit_limit_for(k);
    let preferred = scopes.mixing_prefixes(mail_from, sort_date, list_mail);
    if preferred.is_empty() {
        return Ok(merge_hits_diversified(all, limit));
    }

    // Preferred-folder retrieval can surface hits the outer fetch missed. Count those too.
    // The later id dedupe drops paragraphs the outer search already counted.
    let mut scoped = Vec::new();
    for folder in &preferred {
        let base =
            search::build_search_filter(&state.db, date, mail_from, Some(folder), exts, sort_date)?;
        let filter = search::narrow_filter_to_prefix(&state.db, &base, folder)?;
        scoped.extend(run_index_search(
            state,
            query,
            Some(folder),
            k,
            &filter,
            list_mail,
            exts,
        )?);
    }
    Ok(merge_with_folder_quota(scoped, all, &preferred, limit))
}

fn sort_and_dedupe_by_path(hits: &mut Vec<SearchHit>) {
    hits.sort_by(|x, y| y.score.total_cmp(&x.score));
    let mut seen = HashSet::new();
    hits.retain(|h| seen.insert(h.path.to_ascii_lowercase()));
}

/// Slots the tail gives up when one folder has shut everyone else out.
const DIVERSITY_MAX_SWAPS: usize = 2;
/// How close to the top hit an outside paragraph must score to claim a tail slot.
const DIVERSITY_SCORE_RATIO: f32 = 0.7;

/// Directory holding the file, or empty when the path has no folder to speak of (Outlook
/// items, which scope through `mail_folder` instead).
fn parent_folder(path: &str) -> String {
    if crate::chatwork::uses_mail_index(path) {
        return String::new();
    }
    let normalized = crate::pathutil::simplify_windows_path(path);
    match normalized.rfind('\\') {
        Some(i) => normalized[..i].to_string(),
        None => String::new(),
    }
}

/// Let a second folder into the tail when one folder has taken every slot.
///
/// Without a preferred folder there is nothing to state the user's intent, so a single
/// case folder can fill the results while a comparable paragraph sits one folder over. The
/// swap is deliberately small and never touches the top slots: when the answer really does
/// live in one folder, that has to keep working.
fn merge_hits_diversified(mut hits: Vec<SearchHit>, limit: usize) -> Vec<SearchHit> {
    sort_and_dedupe_by_path(&mut hits);
    let max_swaps = DIVERSITY_MAX_SWAPS.min(limit.saturating_sub(1));
    if hits.len() <= limit || max_swaps == 0 {
        hits.truncate(limit);
        return hits;
    }
    let dominant = parent_folder(&hits[0].path);
    if dominant.is_empty() {
        hits.truncate(limit);
        return hits;
    }
    let in_dominant = |hit: &SearchHit| parent_folder(&hit.path).eq_ignore_ascii_case(&dominant);
    // Only step in when the cut is a shutout; a mixed result needs no help.
    if !hits[..limit].iter().all(in_dominant) {
        hits.truncate(limit);
        return hits;
    }
    let floor = hits[0].score * DIVERSITY_SCORE_RATIO;
    let swaps: Vec<SearchHit> = hits[limit..]
        .iter()
        .filter(|h| h.score >= floor && !in_dominant(h))
        .take(max_swaps)
        .cloned()
        .collect();
    hits.truncate(limit);
    for (i, hit) in swaps.into_iter().enumerate() {
        let idx = hits.len() - 1 - i;
        hits[idx] = hit;
    }
    hits.sort_by(|x, y| y.score.total_cmp(&x.score));
    hits
}

/// Blend the preferred-folder search with the whole-boundary search.
///
/// The outside share is a cap rather than a reservation. Filling it unconditionally would
/// punish a correct narrowing, so an outside hit has to score near the best in-folder one;
/// otherwise its slot goes back to the preferred folder. When the folder itself comes up
/// short the outside hits fill in, which is what stops the model from having to widen the
/// scope and search again.
fn merge_with_folder_quota(
    scoped: Vec<SearchHit>,
    outer: Vec<SearchHit>,
    prefixes: &[String],
    limit: usize,
) -> Vec<SearchHit> {
    let mut preferred: Vec<SearchHit> = Vec::new();
    let mut others: Vec<SearchHit> = Vec::new();
    for hit in scoped.into_iter().chain(outer) {
        if path_in_any_folder(&hit.path, prefixes) {
            preferred.push(hit);
        } else {
            others.push(hit);
        }
    }
    sort_and_dedupe_by_path(&mut preferred);
    sort_and_dedupe_by_path(&mut others);

    let floor = preferred
        .first()
        .map(|h| h.score * OTHER_FOLDER_SCORE_RATIO)
        .unwrap_or(f32::MIN);
    let other_cap = limit.saturating_sub(preferred_quota(limit));

    let mut out: Vec<SearchHit> = Vec::with_capacity(limit);
    let mut others_rest: Vec<SearchHit> = Vec::new();
    let mut taken_others = 0usize;
    for hit in others {
        if taken_others < other_cap && hit.score >= floor {
            taken_others += 1;
            out.push(hit);
        } else {
            others_rest.push(hit);
        }
    }
    let room_for_preferred = limit.saturating_sub(out.len());
    let mut preferred_iter = preferred.into_iter();
    out.extend(preferred_iter.by_ref().take(room_for_preferred));
    // Whatever the preferred folder left unused goes to the rest, best score first.
    let leftover = limit.saturating_sub(out.len());
    if leftover > 0 {
        out.extend(others_rest.into_iter().take(leftover));
    }
    out.sort_by(|x, y| y.score.total_cmp(&x.score));
    out.truncate(limit);
    out
}

fn preferred_quota(limit: usize) -> usize {
    (((limit as f32) * PREFERRED_FOLDER_SHARE).round() as usize).clamp(1, limit.max(1))
}

fn path_in_any_folder(path: &str, prefixes: &[String]) -> bool {
    prefixes
        .iter()
        .any(|prefix| crate::pathutil::path_starts_with(path, prefix))
}

/// Split a persisted `path_prefix` (newline-separated) into folder paths.
pub fn parse_thread_scopes(raw: &str) -> Vec<String> {
    raw.split('\n')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// Drop children when a parent is already selected, then cap the count.
pub fn join_thread_scopes(prefixes: &[String]) -> String {
    collapse_thread_scopes(prefixes)
        .into_iter()
        .take(MAX_THREAD_SCOPES)
        .collect::<Vec<_>>()
        .join("\n")
}

fn collapse_thread_scopes(prefixes: &[String]) -> Vec<String> {
    if scopes_are_remote_only(prefixes) {
        return vec![search::REMOTE_ONLY_SCOPE.to_string()];
    }
    crate::pathutil::collapse_path_prefixes(prefixes)
}

/// System-prompt line so the model does not treat a scoped miss as "nothing exists".
pub fn format_thread_scope_system_line(raw: &str) -> Option<String> {
    let scopes = parse_thread_scopes(raw);
    if scopes.is_empty() {
        return None;
    }
    if scopes_are_remote_only(&scopes) {
        return Some(
            "\nこの会話の索引検索は別PCの共有フォルダだけです。このPCのファイルとメールは対象外です。"
                .into(),
        );
    }
    let quoted = scopes
        .iter()
        .map(|s| format!("「{s}」"))
        .collect::<Vec<_>>()
        .join("、");
    Some(format!(
        "\nインデックス検索は{quoted}配下に限定されています。ここに無いものは索引外として扱ってください。"
    ))
}

pub fn format_note_target_system_line(id: &str, title: &str, memo: &str) -> String {
    let heads = crate::notes_md::outline(memo);
    let outline = if heads.is_empty() {
        "見出しはまだありません。".to_string()
    } else {
        format!("見出し: {}。", heads.join("、"))
    };
    let link = argos_note_link(id)
        .map(|link| format!("リンク: {link}。"))
        .unwrap_or_default();
    format!("\n対象ノートは「{title}」。{outline}{link}")
}

/// `argos://note/<uuid>`. Rejects anything that is not a note id.
pub fn argos_note_link(id: &str) -> Option<String> {
    let id = id.trim();
    if !note_id_is_safe(id) {
        return None;
    }
    Some(format!("argos://note/{id}"))
}

pub fn note_id_is_safe(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

/// Marker the chat uses to place 「ノート『題名』を開く」 under the answer.
pub const NOTE_LINK_MARKER: &str = "[[argos-note]]";

fn append_written_note_link(content: &mut String, id: &str, title: &str) {
    let Some(link) = argos_note_link(id) else {
        return;
    };
    let title = title.replace(['\t', '\r', '\n'], " ");
    if !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(NOTE_LINK_MARKER);
    content.push('\t');
    content.push_str(id.trim());
    content.push('\t');
    content.push_str(&title);
    content.push('\n');
    content.push_str(&link);
}

fn note_link_suffix(id: &str) -> String {
    argos_note_link(id)
        .map(|link| format!("\n{link}"))
        .unwrap_or_default()
}

fn scope_display(scope: &str) -> String {
    if search::is_remote_only_scope(scope) {
        "リモート".into()
    } else {
        scope.to_string()
    }
}

fn scope_where_clause(scopes: &[String]) -> String {
    if scopes.is_empty() {
        String::new()
    } else {
        let shown: Vec<String> = scopes.iter().map(|s| scope_display(s)).collect();
        format!("（検索範囲: {}）", shown.join("、"))
    }
}

/// Subject of an empty search_index line. Remote-only did not search this PC.
fn empty_hit_subject(remote_only: bool, remote_note: Option<&str>) -> &'static str {
    if !remote_only && remote_note == Some(REMOTE_DATE_UNSUPPORTED) {
        "このPCの索引"
    } else {
        "索引"
    }
}

fn date_where_clause(after: Option<&str>, before: Option<&str>) -> String {
    match (
        after.map(str::trim).filter(|s| !s.is_empty()),
        before.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (None, None) => String::new(),
        (Some(a), None) => format!("（期間: {a}〜）"),
        (None, Some(b)) => format!("（期間: 〜{b}）"),
        (Some(a), Some(b)) => format!("（期間: {a}〜{b}）"),
    }
}

fn date_reaches_before_sync(date: search::DateFilter, mail_days_back: u32) -> bool {
    let cutoff = chrono::Local::now().timestamp() - (mail_days_back.max(1) as i64) * 86_400;
    match date.after_unix {
        Some(after) => after < cutoff,
        None => date.is_active(),
    }
}

/// Folder scoping for one search round.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SearchScopes {
    /// Hard boundary. Empty means the whole index. The user sets the thread scope; the
    /// model may narrow it further only by asking for `restrict`.
    pub outer: Vec<String>,
    /// Folders the model asked to favour. Not a boundary: hits outside them still come back
    /// through the other-folder quota, because the model can pick the wrong folder and a
    /// case's answer often sits partly in shared statute or evidence folders.
    pub preferred: Vec<String>,
}

impl SearchScopes {
    /// The folders to favour for this round. Empty when the round blends nothing.
    ///
    /// Date listings and sender lookups order their results themselves, and a sender filter
    /// searches mail only, so none of them has file paths to weigh.
    fn mixing_prefixes(
        &self,
        mail_from: Option<&str>,
        sort_date: bool,
        list_mail: bool,
    ) -> Vec<String> {
        if sort_date || list_mail || mail_from.is_some() {
            return Vec::new();
        }
        self.preferred_for_mixing()
    }

    /// Folders to favour, when favouring them would actually change the retrieval.
    ///
    /// A preferred folder equal to the boundary would run the same query twice, and a mail
    /// folder is not a path prefix, so both fall back to the single-search path.
    fn preferred_for_mixing(&self) -> Vec<String> {
        if self.preferred.is_empty() {
            return Vec::new();
        }
        if self
            .preferred
            .iter()
            .any(|preferred| preferred.starts_with("mailfolder:"))
        {
            return Vec::new();
        }
        if self.preferred.len() == 1 {
            let preferred = &self.preferred[0];
            let same_as_boundary = self
                .outer
                .iter()
                .any(|outer| same_folder_path(outer, preferred));
            if same_as_boundary {
                return Vec::new();
            }
            return self.preferred.clone();
        }
        let preferred = crate::pathutil::collapse_path_prefixes(&self.preferred);
        let outer = crate::pathutil::collapse_path_prefixes(&self.outer);
        if !outer.is_empty()
            && preferred.len() == outer.len()
            && preferred
                .iter()
                .all(|folder| outer.iter().any(|limit| same_folder_path(limit, folder)))
        {
            return Vec::new();
        }
        preferred
    }
}

fn same_folder_path(a: &str, b: &str) -> bool {
    crate::pathutil::simplify_windows_path(a)
        .eq_ignore_ascii_case(&crate::pathutil::simplify_windows_path(b))
}

/// Folders the model named on this call. `path_prefix` may be a string or an array.
pub fn requested_folders_from_args(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    push_folder_arg(&mut out, args.get("path_prefix"));
    push_folder_arg(&mut out, args.get("path_prefixes"));
    crate::pathutil::collapse_path_prefixes(&out)
        .into_iter()
        .take(MAX_THREAD_SCOPES)
        .collect()
}

fn push_folder_arg(out: &mut Vec<String>, value: Option<&Value>) {
    let Some(value) = value else {
        return;
    };
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
        return;
    }
    if let Some(items) = value.as_array() {
        for item in items {
            if let Some(text) = item.as_str() {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
            }
        }
    }
}

/// True only when the model explicitly asked to keep results inside the named folders.
pub fn restrict_requested(args: &Value) -> bool {
    match args.get("restrict") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
}

const SUPPORTED_SEARCH_EXTS: &str =
    "pdf, docx, doc, xlsx, xls, txt, md, markdown, html, htm, json, jtd";

/// File-type filter matching manual search.
///
/// `Ok(None)` means the model did not ask for a type filter. An explicit `exts`
/// value that contains no supported extension is an error, so the search does
/// not silently run unfiltered.
pub fn search_exts_from_args(args: &Value) -> Result<Option<Vec<String>>, String> {
    let mut raw = Vec::new();
    push_ext_arg(&mut raw, args.get("exts"));
    push_ext_arg(&mut raw, args.get("ext"));
    let Some(normalized) = search::normalize_exts(Some(raw)) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for ext in normalized {
        for alias in expand_search_ext(&ext) {
            if !out.iter().any(|kept| kept == alias) {
                out.push(alias.to_string());
            }
        }
    }
    if out.is_empty() {
        Err(format!(
            "指定できるファイル種類は {SUPPORTED_SEARCH_EXTS} です。"
        ))
    } else {
        Ok(Some(out))
    }
}

fn push_ext_arg(out: &mut Vec<String>, value: Option<&Value>) {
    let Some(value) = value else {
        return;
    };
    if let Some(text) = value.as_str() {
        push_ext_tokens(out, text);
        return;
    }
    if let Some(items) = value.as_array() {
        for item in items {
            if let Some(text) = item.as_str() {
                push_ext_tokens(out, text);
            }
        }
    }
}

fn push_ext_tokens(out: &mut Vec<String>, text: &str) {
    for part in text.split(|c: char| c == ',' || c.is_whitespace()) {
        if !part.trim().is_empty() {
            out.push(part.to_string());
        }
    }
}

fn expand_search_ext(ext: &str) -> &'static [&'static str] {
    match ext {
        "pdf" => &["pdf"],
        "docx" => &["docx"],
        "doc" => &["doc"],
        "xlsx" => &["xlsx"],
        "xls" => &["xls"],
        "txt" => &["txt"],
        "md" | "markdown" => &["md", "markdown"],
        "html" | "htm" => &["html", "htm"],
        "json" => &["json"],
        "jtd" => &["jtd"],
        _ => &[],
    }
}

/// True for the remote-only mark and for model-supplied variants of it.
/// `source:remote` is not a filesystem folder, so `source:remote/sub` and
/// `SOURCE:REMOTE` must not be treated as local path prefixes.
fn is_remote_scope_variant(folder: &str) -> bool {
    let lower = folder.trim().to_ascii_lowercase();
    lower == search::REMOTE_ONLY_SCOPE
        || lower.starts_with("source:remote/")
        || lower.starts_with("source:remote\\")
}

/// The model may narrow folders, but it must not switch the search to the other PC
/// or rewrite the user's remote-only scope into a local path.
fn model_scope_allowed(folder: &str, thread: &[String]) -> bool {
    !is_remote_scope_variant(folder) && folder_inside_thread(folder, thread)
}

fn folder_inside_thread(folder: &str, thread: &[String]) -> bool {
    if thread.is_empty() {
        return true;
    }
    if folder.starts_with("mailfolder:") {
        return thread
            .iter()
            .any(|limit| limit.eq_ignore_ascii_case(folder));
    }
    thread.iter().any(|limit| {
        !limit.starts_with("mailfolder:") && crate::pathutil::path_starts_with(folder, limit)
    })
}

/// Resolve the folder scoping for a tool call.
///
/// The thread scope is a user instruction, so it stays a hard boundary and a model-supplied
/// folder outside it is discarded rather than honoured — otherwise the model could
/// silently search folders the user excluded.
///
/// Inside the boundary the model's folders are only a preference, unless `restrict` is
/// true. Making every prefix a filter trades one kind of miss for another: the folder-name
/// signal is real, but so is the answer that lives one folder over.
///
/// A `mailfolder:` request is a hard scope, not a preference. Outlook folders are not a
/// path hierarchy, so there is no "nearby folder" to fall back to.
///
/// Query wording is not an input. Folder names in the question never narrow the search.
fn resolve_scopes(
    thread_scope: Option<&str>,
    requested: &[String],
    restrict: bool,
) -> SearchScopes {
    let mut thread = thread_scope.map(parse_thread_scopes).unwrap_or_default();
    if thread.iter().any(|scope| is_remote_scope_variant(scope)) {
        thread = vec![search::REMOTE_ONLY_SCOPE.to_string()];
    }
    let requested: Vec<String> = requested
        .iter()
        .map(|folder| folder.trim().to_string())
        .filter(|folder| !folder.is_empty())
        .filter(|folder| model_scope_allowed(folder, &thread))
        .collect();
    let requested = crate::pathutil::collapse_path_prefixes(&requested)
        .into_iter()
        .take(MAX_THREAD_SCOPES)
        .collect::<Vec<_>>();

    if requested.is_empty() {
        return SearchScopes {
            outer: thread,
            preferred: Vec::new(),
        };
    }
    if requested
        .iter()
        .all(|folder| folder.starts_with("mailfolder:"))
    {
        return SearchScopes {
            outer: requested,
            preferred: Vec::new(),
        };
    }
    if restrict {
        return SearchScopes {
            outer: requested,
            preferred: Vec::new(),
        };
    }
    SearchScopes {
        outer: thread,
        preferred: requested
            .into_iter()
            .filter(|folder| !folder.starts_with("mailfolder:"))
            .collect(),
    }
}

/// Flag the sources that came from outside the folder the model asked to favour, so it can
/// weigh them as neighbouring material rather than assume everything is in-scope.
///
/// Carried in the tool reply instead of a source column: `llm_thread_sources` would need a
/// migration for something only this round cares about.
fn outside_folder_note(prefixes: &[String], rows: &[crate::db::LlmSourceRow]) -> Option<String> {
    if prefixes.is_empty() {
        return None;
    }
    let outside: Vec<String> = rows
        .iter()
        .filter(|r| !r.is_web() && !r.is_remote() && !path_in_any_folder(&r.path, prefixes))
        .map(|r| format!("[{}]", r.cite_no))
        .collect();
    if outside.is_empty() {
        return None;
    }
    let label = prefixes.join("、");
    Some(format!(
        "{} は「{label}」の外にある関連候補です。",
        outside.join("")
    ))
}

/// Tell the model when a file has matching paragraphs beyond the ones returned, so it can
/// narrow the query instead of concluding the file only says this much.
///
/// `match_count` is the number of matching units in that file; the returned rows are
/// capped at `UNITS_PER_FILE`.
fn more_matches_note(hits: &[SearchHit]) -> Option<String> {
    let mut seen: Vec<(&str, u32)> = Vec::new();
    for hit in hits {
        let label = if hit.title.trim().is_empty() {
            hit.path.as_str()
        } else {
            hit.title.as_str()
        };
        if hit.match_count as usize > UNITS_PER_FILE && !seen.iter().any(|(l, _)| *l == label) {
            seen.push((label, hit.match_count));
        }
    }
    if seen.is_empty() {
        return None;
    }
    let list = seen
        .iter()
        .map(|(l, n)| format!("{l}（{n}件）"))
        .collect::<Vec<_>>()
        .join("、");
    Some(format!(
        "他にも一致段落があります: {list}。必要なら検索語を絞るか read_unit で前後を読んでください。"
    ))
}

/// Paragraph ids are `<path>#<unit_id>`; Windows paths can contain `#`, so split on the
/// last one. Neighbours are the adjacent units of the same file.
fn neighbor_ids(paragraph_id: &str) -> Vec<String> {
    let Some(idx) = paragraph_id.rfind('#') else {
        return Vec::new();
    };
    let (path, unit) = (&paragraph_id[..idx], &paragraph_id[idx + 1..]);
    let Ok(n) = unit.parse::<i64>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if n > 0 {
        out.push(format!("{path}#{}", n - 1));
    }
    out.push(format!("{path}#{}", n + 1));
    out
}

fn preview_hit(
    state: &AppState,
    paragraph_id: &str,
    also_remote: bool,
) -> Result<Option<SearchHit>, String> {
    preview_hit_scoped(state, paragraph_id, also_remote, false)
}

fn preview_hit_scoped(
    state: &AppState,
    paragraph_id: &str,
    also_remote: bool,
    remote_only: bool,
) -> Result<Option<SearchHit>, String> {
    let settings = state.settings.read().clone();
    if remote_only {
        let remote = search::RemoteArgosBackend::from_settings(&settings)?;
        return search::SearchBackend::preview(&remote, paragraph_id);
    }
    if also_remote {
        search::run_preview_also_remote(
            &settings,
            state.backend.as_ref(),
            Some(state.mail_backend.as_ref()),
            paragraph_id,
        )
    } else {
        search::run_preview(
            &settings,
            state.backend.as_ref(),
            Some(state.mail_backend.as_ref()),
            paragraph_id,
        )
    }
}

fn paragraph_path(paragraph_id: &str) -> &str {
    paragraph_id
        .rsplit_once('#')
        .map(|(path, _)| path)
        .unwrap_or(paragraph_id)
}

/// Path-level scope check that does not open the paragraph. Used before preview so a
/// missing id and an out-of-scope id return the same error.
fn paragraph_id_out_of_scope(
    state: &AppState,
    _thread_id: &str,
    thread_scope: Option<&str>,
    paragraph_id: &str,
) -> Result<bool, String> {
    let path = paragraph_path(paragraph_id);
    let scopes = thread_scope.map(parse_thread_scopes).unwrap_or_default();
    if scopes_are_remote_only(&scopes) {
        return Ok(crate::chatwork::uses_mail_index(path));
    }
    if crate::chatwork::is_chatwork_path(path) {
        let settings = state.settings.read();
        if !settings.chatwork_enabled {
            return Ok(true);
        }
        if crate::chatwork::is_chatwork_file_path(path) && !settings.chatwork_index_attachments {
            return Ok(true);
        }
    } else if crate::mail::is_outlook_path(path) {
        if !state.settings.read().mail_enabled {
            return Ok(true);
        }
    } else if local_path_blocked(state, path)? {
        return Ok(true);
    }
    if scopes.is_empty() {
        return Ok(false);
    }
    if scopes.iter().all(|scope| scope.starts_with("mailfolder:")) {
        return Ok(!crate::chatwork::uses_mail_index(path));
    }
    // A sender search ignores the filesystem folder and can still return mail.
    // Anything search_index can return in this thread has to stay readable.
    if crate::chatwork::uses_mail_index(path) {
        return Ok(false);
    }
    Ok(!scopes.iter().any(|scope| {
        !scope.starts_with("mailfolder:")
            && !search::is_remote_only_scope(scope)
            && crate::pathutil::path_starts_with(path, scope)
    }))
}

/// True when an indexed local path is in a disabled folder or on an exclude path.
/// A path that is not in the index is not treated as blocked here.
fn local_path_blocked(state: &AppState, path: &str) -> Result<bool, String> {
    let Some(row) = state
        .db
        .find_indexed_file(path)
        .map_err(|e| e.to_string())?
    else {
        return Ok(false);
    };
    let Some(folder) = state
        .db
        .get_folder(row.folder_id)
        .map_err(|e| e.to_string())?
    else {
        return Ok(true);
    };
    if !folder.enabled {
        return Ok(true);
    }
    if path_excluded(state, path)? {
        return Ok(true);
    }
    let local = local_path_from_public(path, &folder.public_path, &folder.path);
    if local != path && path_excluded(state, &local)? {
        return Ok(true);
    }
    Ok(false)
}

const READ_OUT_OF_SCOPE: &str = "この段落は検索範囲の外です。";

/// Same hard limits as local `search_index`: thread folder scope, disabled folders,
/// and exclude paths. A miss here must not return the body or the path.
fn read_hit_in_scope(
    state: &AppState,
    thread_scope: Option<&str>,
    hit: &SearchHit,
) -> Result<bool, String> {
    let scopes = thread_scope.map(parse_thread_scopes).unwrap_or_default();
    let remote = hit.source.eq_ignore_ascii_case("remote");
    if scopes_are_remote_only(&scopes) {
        return Ok(remote);
    }
    if remote {
        if scopes.is_empty() {
            return Ok(true);
        }
        return Ok(scopes.iter().any(|scope| {
            !scope.starts_with("mailfolder:")
                && !search::is_remote_only_scope(scope)
                && crate::pathutil::path_starts_with(&hit.path, scope)
        }));
    }
    if !local_hit_searchable(state, hit)? {
        return Ok(false);
    }
    if scopes.is_empty() {
        return Ok(true);
    }
    // A mailfolder scope is the mail boundary. A filesystem scope beside it must
    // not make mail from another mail folder readable.
    if crate::chatwork::uses_mail_index(&hit.path)
        && scopes.iter().any(|scope| scope.starts_with("mailfolder:"))
    {
        return Ok(scopes.iter().any(|scope| {
            scope.strip_prefix("mailfolder:").is_some_and(|folder| {
                hit.doc_kind == "email" && hit.mail_folder.eq_ignore_ascii_case(folder.trim())
            })
        }));
    }
    Ok(scopes
        .iter()
        .any(|scope| hit_matches_thread_scope(hit, scope)))
}

fn hit_matches_thread_scope(hit: &SearchHit, scope: &str) -> bool {
    if search::is_remote_only_scope(scope) {
        return hit.source.eq_ignore_ascii_case("remote");
    }
    if let Some(folder) = scope.strip_prefix("mailfolder:") {
        let folder = folder.trim();
        return hit.doc_kind == "email" && hit.mail_folder.eq_ignore_ascii_case(folder);
    }
    // Filesystem scope does not bind mail. `from` searches still return it.
    if crate::chatwork::uses_mail_index(&hit.path) {
        return true;
    }
    crate::pathutil::path_starts_with(&hit.path, scope)
}

fn local_hit_searchable(state: &AppState, hit: &SearchHit) -> Result<bool, String> {
    if crate::chatwork::is_chatwork_path(&hit.path) {
        let settings = state.settings.read();
        if !settings.chatwork_enabled {
            return Ok(false);
        }
        if crate::chatwork::is_chatwork_file_path(&hit.path) && !settings.chatwork_index_attachments
        {
            return Ok(false);
        }
        return Ok(true);
    }
    if crate::mail::is_outlook_path(&hit.path) {
        return Ok(state.settings.read().mail_enabled);
    }
    local_path_searchable(state, &hit.path)
}

fn local_path_searchable(state: &AppState, path: &str) -> Result<bool, String> {
    let Some(row) = state
        .db
        .find_indexed_file(path)
        .map_err(|e| e.to_string())?
    else {
        return Ok(false);
    };
    let Some(folder) = state
        .db
        .get_folder(row.folder_id)
        .map_err(|e| e.to_string())?
    else {
        return Ok(false);
    };
    if !folder.enabled {
        return Ok(false);
    }
    if path_excluded(state, path)? {
        return Ok(false);
    }
    let local = local_path_from_public(path, &folder.public_path, &folder.path);
    if local != path && path_excluded(state, &local)? {
        return Ok(false);
    }
    Ok(true)
}

/// Map a stored public path back to the local folder path. `\\server\share` and
/// `/server/share` name the same prefix.
fn local_path_from_public(path: &str, public_path: &str, local_root: &str) -> String {
    let direct = crate::pathutil::rewrite_prefix(path, public_path, local_root);
    if direct != path || public_path.trim().is_empty() {
        return direct;
    }
    let path_slash = path.replace('\\', "/");
    let public_slash = public_path.replace('\\', "/");
    let local_slash = local_root.replace('\\', "/");
    let mapped = crate::pathutil::rewrite_prefix(&path_slash, &public_slash, &local_slash);
    if mapped != path_slash {
        mapped
    } else {
        path.to_string()
    }
}

fn path_excluded(state: &AppState, path: &str) -> Result<bool, String> {
    let excludes = state.db.list_exclude_paths().map_err(|e| e.to_string())?;
    let slash = path.replace('\\', "/");
    Ok(excludes.iter().any(|row| {
        crate::pathutil::path_starts_with(path, &row.path)
            || crate::pathutil::path_starts_with(&slash, &row.path.replace('\\', "/"))
    }))
}

fn bound_note(state: &AppState, thread_id: &str) -> Result<crate::db::NoteRow, String> {
    let thread = state
        .db
        .get_llm_thread(thread_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "会話が見つかりません".to_string())?;
    let id = thread.note_id.trim();
    if id.is_empty() {
        return Err("対象ノートがありません。list_notes か create_note を使ってください。".into());
    }
    state
        .db
        .get_note(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            "対象ノートがありません。list_notes か create_note を使ってください。".into()
        })
}

fn resolve_note(
    state: &AppState,
    thread_id: &str,
    args: &Value,
) -> Result<crate::db::NoteRow, String> {
    let id = args
        .get("note_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(id) = id {
        return state
            .db
            .get_note(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "ノートが見つかりません。".into());
    }
    bound_note(state, thread_id)
}

fn bind_thread_note(state: &AppState, thread_id: &str, note_id: &str) {
    let _ = state.db.set_llm_thread_note(thread_id, note_id);
}

fn note_source_path(id: &str) -> String {
    format!("note:{id}")
}

fn persist_note_source(
    state: &AppState,
    thread_id: &str,
    note_id: &str,
    title: &str,
    body: &str,
    new_rows: &mut Vec<LlmSourceRow>,
    already: &mut Vec<String>,
    consumed: &mut Vec<(String, i64)>,
) -> Result<(), String> {
    wait_source_commit();
    let path = note_source_path(note_id);
    let body = cap_chars(body.trim(), TOOL_BODY_CAP);
    let stored_body = if body.trim().is_empty() {
        "（抜粋なし）".to_string()
    } else {
        body
    };
    if let Some(existing) = state
        .db
        .find_llm_source_by_path(thread_id, &path)
        .map_err(|e| e.to_string())?
    {
        if existing.injected_user_message_id.trim().is_empty() {
            consumed.push((existing.id.clone(), existing.cite_no));
            new_rows.push(existing);
        } else {
            already.push(already_line(&existing));
        }
        return Ok(());
    }
    let title = if title.trim().is_empty() {
        "無題のノート"
    } else {
        title.trim()
    };
    let (row, _) = state
        .db
        .insert_llm_source_full(
            thread_id,
            "tool",
            &path,
            title,
            "",
            &stored_body,
            "",
            "unit",
            "note",
            "",
            "",
            None,
        )
        .map_err(|e| e.to_string())?;
    consumed.push((row.id.clone(), row.cite_no));
    new_rows.push(row);
    Ok(())
}

fn tool_list_notes(state: &AppState, thread_id: &str, args: &Value) -> ToolExec {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if query.is_empty() {
        return match state.db.list_notes() {
            Ok(list) if list.is_empty() => ToolExec::text("ノートはありません。"),
            Ok(list) => {
                let mut lines = vec!["id\t題名\tupdated_at\tリンク".to_string()];
                for n in list {
                    lines.push(format!(
                        "{}\t{}\t{}\t{}",
                        n.id,
                        n.title.replace(['\t', '\n'], " "),
                        n.updated_at,
                        argos_note_link(&n.id).unwrap_or_default()
                    ));
                }
                ToolExec::text(lines.join("\n"))
            }
            Err(e) => ToolExec::text(format!("ツールエラー: {e}")),
        };
    }
    let (hits, extra) = match state
        .db
        .search_note_memos(query, crate::notes_search::NOTE_SEARCH_LIMIT)
    {
        Ok(v) => v,
        Err(e) => return ToolExec::text(format!("ツールエラー: {e}")),
    };
    if hits.is_empty() {
        return ToolExec::text("一致するノートはありません。");
    }
    let mut new_rows = Vec::new();
    let mut already = Vec::new();
    let mut consumed = Vec::new();
    for hit in &hits {
        if let Err(e) = persist_note_source(
            state,
            thread_id,
            &hit.id,
            &hit.title,
            &hit.snippet,
            &mut new_rows,
            &mut already,
            &mut consumed,
        ) {
            return ToolExec::text(format!("ツールエラー: {e}"));
        }
    }
    let mut content = String::new();
    if !new_rows.is_empty() {
        content.push_str(&format_sources(&new_rows));
    }
    if !already.is_empty() {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&already.join("\n"));
        content.push('\n');
    }
    content.push_str("使ったノートは出典番号 [n] を付けてください。\n");
    for hit in &hits {
        content.push_str(&format!(
            "note_id={}\t{}\t{}\n",
            hit.id,
            hit.title.replace(['\t', '\n'], " "),
            argos_note_link(&hit.id).unwrap_or_default()
        ));
    }
    if extra {
        content.push_str("他にも一致があります。query を狭めてください。\n");
    }
    ToolExec {
        content,
        consumed,
        saved_file: None,
        wrote_note_id: None,
        removed_keep_keys: Vec::new(),
        result_code: "ok",
        hits_new: 0,
        hits_seen: 0,
        search_totals: None,
    }
}

fn with_note_cite(
    state: &AppState,
    thread_id: &str,
    note_id: &str,
    title: &str,
    body: &str,
    text: String,
) -> ToolExec {
    let mut new_rows = Vec::new();
    let mut already = Vec::new();
    let mut consumed = Vec::new();
    if let Err(e) = persist_note_source(
        state,
        thread_id,
        note_id,
        title,
        body,
        &mut new_rows,
        &mut already,
        &mut consumed,
    ) {
        return ToolExec::text(format!("{text}\nツールエラー: {e}"));
    }
    let mut content = text;
    if let Some(row) = new_rows.first() {
        content = format!(
            "[{}] {content}\n答えに使うときは [{}] を付けてください。",
            row.cite_no, row.cite_no
        );
    } else if let Some(line) = already.first() {
        content = format!("{line}\n{content}");
    }
    ToolExec {
        content,
        consumed,
        saved_file: None,
        wrote_note_id: None,
        removed_keep_keys: Vec::new(),
        result_code: "ok",
        hits_new: 0,
        hits_seen: 0,
        search_totals: None,
    }
}

fn apply_note_keeps(state: &AppState, note_id: &str, args: &Value) -> String {
    let Some(value) = args.get("keeps") else {
        return String::new();
    };
    let Some(items) = value.as_array() else {
        return "\nkeeps は配列で指定してください。".into();
    };
    if items.is_empty() {
        return String::new();
    }
    let mut lines = Vec::new();
    for item in items {
        match keep_one(state, note_id, item) {
            Ok(line) => lines.push(line),
            Err(e) => lines.push(e),
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("\n{}", lines.join("\n"))
    }
}

fn keep_one(state: &AppState, note_id: &str, item: &Value) -> Result<String, String> {
    let id = item
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let url = item
        .get("url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let badge = if !id.is_empty() {
        keep_from_index_id(state, id)?
    } else if !url.is_empty() {
        keep_from_web(url, title)?
    } else {
        return Err("キープには id か url が必要です。".into());
    };
    let title = badge.title.clone();
    let added = crate::note_keep::add_badge(&state.db, note_id, &badge)?;
    if added.created {
        Ok(format!("キープに追加しました: {title}"))
    } else {
        Ok(format!("すでにキープ済みです: {title}"))
    }
}

fn keep_from_web(url: &str, title: &str) -> Result<crate::note_keep::KeepBadge, String> {
    if !crate::note_keep::is_http_url(url) {
        return Err("url は http(s) で指定してください。".into());
    }
    let url = url.trim();
    let title = title.trim();
    let title = if title.is_empty() {
        url.to_string()
    } else {
        title.to_string()
    };
    Ok(crate::note_keep::KeepBadge {
        path: url.to_string(),
        title,
        source: "web".into(),
        paragraph_id: url.to_string(),
        body: String::new(),
        query: String::new(),
    })
}

fn keep_from_index_id(state: &AppState, id: &str) -> Result<crate::note_keep::KeepBadge, String> {
    let id = id.trim();
    let mut path = crate::note_keep::path_before_unit(id);
    let mut title = crate::note_keep::file_title(&path);
    let mut body = String::new();
    let mut source = "index".to_string();
    if let Ok(Some(hit)) = preview_hit(state, id, true) {
        if !hit.path.trim().is_empty() {
            path = hit.path.clone();
        }
        if !hit.title.trim().is_empty() {
            title = hit.title.clone();
        }
        let text = hit_body_capped(&hit, 400);
        if !text.trim().is_empty() {
            body = text;
        }
        if hit.source.eq_ignore_ascii_case("remote") {
            source = "remote".into();
        }
    }
    if path.trim().is_empty() {
        return Err(format!("索引に id がありません: {id}"));
    }
    Ok(crate::note_keep::KeepBadge {
        path,
        title,
        source,
        paragraph_id: id.to_string(),
        body,
        query: String::new(),
    })
}

/// Memo and title at the moment `read_note` returned. A later user edit changes it.
pub fn note_content_stamp(memo: &str, title: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    memo.hash(&mut hasher);
    title.hash(&mut hasher);
    hasher.finish()
}

/// Ordered keep ids `read_note` showed, and the ids last confirmed this send.
/// Numbers in `remove_keeps` stay tied to `badge_ids`. `badge_now` is refreshed
/// after this send's own write so the next write is not refused for our edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteReadGrant {
    pub content_stamp: u64,
    pub badge_ids: Vec<String>,
    pub badge_now: Vec<String>,
}

impl NoteReadGrant {
    pub fn from_note(memo: &str, title: &str, badge_ids: Vec<String>) -> Self {
        Self {
            content_stamp: note_content_stamp(memo, title),
            badge_now: badge_ids.clone(),
            badge_ids,
        }
    }
}

pub fn ordered_note_badge_ids(state: &AppState, note_id: &str) -> Vec<String> {
    state
        .db
        .list_note_items(note_id)
        .unwrap_or_default()
        .into_iter()
        .map(|item| item.id)
        .collect()
}

/// `note_id:` line in a full `read_note` result. Context trimming drops the line
/// together with the body, which withdraws permission to write.
pub fn note_id_in_read_result(content: &str) -> Option<String> {
    for line in content.lines() {
        if let Some(id) = line.trim().strip_prefix("note_id:") {
            let id = id.trim();
            if !id.is_empty() {
                return Some(id.to_string());
            }
        }
    }
    None
}

fn tool_read_note(state: &AppState, thread_id: &str, args: &Value) -> ToolExec {
    let note = match resolve_note(state, thread_id, args) {
        Ok(n) => n,
        Err(e) => return ToolExec::text(e),
    };
    let chars = note.memo.chars().count();
    let outline = crate::notes_md::outline(&note.memo);
    let outline_line = if outline.is_empty() {
        "見出し: （なし）".to_string()
    } else {
        format!("見出し: {}", outline.join("、"))
    };
    let mut head = format!("ノート『{}』\nnote_id:{}", note.title, note.id);
    head.push_str(&note_link_suffix(&note.id));
    head.push('\n');
    head.push_str(&outline_line);
    head.push_str(&format!("\n文字数: {chars}"));
    if let Some(hint) = crate::notes_md::note_split_hint(chars) {
        head.push('\n');
        head.push_str(hint);
    }
    let badges = format_note_badges(state, &note.id);
    with_note_cite(
        state,
        thread_id,
        &note.id,
        &note.title,
        &note.memo,
        format!("{head}\n{badges}\n\n{}", note.memo),
    )
}

fn format_note_badges(state: &AppState, note_id: &str) -> String {
    let items = match state.db.list_note_items(note_id) {
        Ok(items) => items,
        Err(_) => return "出典バッジ: （なし）".to_string(),
    };
    if items.is_empty() {
        return "出典バッジ: （なし）".to_string();
    }
    let mut lines = vec!["出典バッジ:".to_string()];
    for (i, item) in items.iter().enumerate() {
        lines.push(format!(
            "{}. keep_id={} {}",
            i + 1,
            item.id,
            crate::db::note_item_label(item)
        ));
    }
    lines.join("\n")
}

fn remove_keep_tokens(args: &Value) -> Vec<String> {
    args.get("remove_keeps")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    if let Some(text) = item.as_str() {
                        Some(text.to_string())
                    } else if let Some(n) = item.as_i64() {
                        Some(n.to_string())
                    } else if let Some(n) = item.as_u64() {
                        Some(n.to_string())
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn note_item_ids(state: &AppState, note_id: &str) -> Vec<String> {
    let mut ids = state
        .db
        .list_note_items(note_id)
        .unwrap_or_default()
        .into_iter()
        .map(|item| item.id)
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

const NOTE_REPLACEMENT_CHAR: char = '\u{FFFD}';

fn replacement_char_count(text: &str) -> usize {
    text.chars()
        .filter(|ch| *ch == NOTE_REPLACEMENT_CHAR)
        .count()
}

fn field_introduces_replacement_char(previous: &str, next: &str) -> bool {
    let next_count = replacement_char_count(next);
    if next_count == 0 {
        return false;
    }
    let previous_count = replacement_char_count(previous);
    previous_count == 0 || next_count > previous_count
}

fn create_note_replacement_block(title: &str, memo: &str) -> Option<&'static str> {
    if title.contains(NOTE_REPLACEMENT_CHAR) || memo.contains(NOTE_REPLACEMENT_CHAR) {
        Some(
            "題名または本文に文字化け（U+FFFD）が含まれています。ノートは作成しません。文字化けのない文章でやり直してください。",
        )
    } else {
        None
    }
}

fn write_note_replacement_block(
    previous_title: &str,
    previous_memo: &str,
    next_title: Option<&str>,
    next_memo: &str,
) -> Option<&'static str> {
    let title_bad = next_title
        .map(|title| field_introduces_replacement_char(previous_title, title))
        .unwrap_or(false);
    if title_bad || field_introduces_replacement_char(previous_memo, next_memo) {
        Some(
            "題名または本文に新しい文字化け（U+FFFD）が含まれています。ノートは変更していません。文字化けのない文章でやり直してください。",
        )
    } else {
        None
    }
}

fn tool_create_note(state: &AppState, thread_id: &str, args: &Value) -> ToolExec {
    let memo = args
        .get("memo")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_end();
    if memo.trim().is_empty() {
        return ToolExec::text("memo が空です。ノートは作りません。");
    }
    if let Some(message) = crate::llm::create_html::template_marker_value_block(memo) {
        return ToolExec::text(message);
    }
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if let Some(message) = create_note_replacement_block(title, memo) {
        return ToolExec::text(message);
    }
    let note = match state.db.create_note(title) {
        Ok(n) => n,
        Err(e) => return ToolExec::text(format!("ノートの作成に失敗しました: {e}")),
    };
    match state.db.apply_llm_note_write(&note.id, memo, None) {
        Ok(note) => {
            bind_thread_note(state, thread_id, &note.id);
            let keeps = apply_note_keeps(state, &note.id, args);
            let hint = crate::notes_md::note_split_hint(note.memo.chars().count())
                .map(|line| format!("\n{line}"))
                .unwrap_or_default();
            let mut content = format!(
                "ノート『{}』を作成してメモに書きました。id={}。反映済みです。履歴に残っています。{keeps}{hint}",
                note.title, note.id
            );
            append_written_note_link(&mut content, &note.id, &note.title);
            ToolExec {
                content,
                consumed: Vec::new(),
                saved_file: None,
                wrote_note_id: Some(note.id),
                removed_keep_keys: Vec::new(),
                result_code: "ok",
                hits_new: 0,
                hits_seen: 0,
                search_totals: None,
            }
        }
        Err(e) => ToolExec::text(format!("ノートの作成に失敗しました: {e}")),
    }
}

fn tool_write_note(
    state: &AppState,
    thread_id: &str,
    args: &Value,
    read_stamps: &HashMap<String, NoteReadGrant>,
) -> ToolExec {
    let note = match resolve_note(state, thread_id, args) {
        Ok(n) => n,
        Err(e) => return ToolExec::text(e),
    };
    let grant = match read_stamps.get(&note.id) {
        None => {
            return ToolExec::text(format!(
                "この送信では、前のモデル呼び出しで返った read_note の全文がありません。同じ応答で読んだもの、前の送信の読み取り、省略された本文では書けません。ノート『{}』（id={}）は変更していません。先に read_note を呼んでください。",
                note.title, note.id
            ));
        }
        Some(grant) if grant.content_stamp != note_content_stamp(&note.memo, &note.title) => {
            return ToolExec::text(format!(
                "読んだ後にノート『{}』（id={}）が変わっています。ノートは変更していません。もう一度 read_note を呼んでください。",
                note.title, note.id
            ));
        }
        Some(grant) => grant,
    };
    let memo_arg = args
        .get("memo")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_end();
    if memo_arg.trim().is_empty() {
        return ToolExec::text("memo が空です。書き込みません。");
    }
    let write_mode = write_note_mode(args);
    let memo_owned = match compose_note_write(&note.memo, args, memo_arg, &write_mode) {
        Ok(text) => text,
        Err(message) => return ToolExec::text(message),
    };
    let memo = memo_owned.as_str();
    if crate::llm::create_html::html_fences_differ(&note.memo, memo)
        && !crate::llm::create_html::user_approved_template_writeback(&latest_user_text(
            state, thread_id,
        ))
    {
        return ToolExec::text(
            "```html のひな形は、利用者の送信全体が OK のときだけノートに書けます。ノートは変更していません。利用者に OK と返信するよう聞いてください。OK と返信されたあとで write_note してください。",
        );
    }
    if let Some(message) = crate::llm::create_html::template_writeback_block(&note.memo, memo) {
        return ToolExec::text(message);
    }
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(message) = write_note_replacement_block(&note.title, &note.memo, title, memo) {
        return ToolExec::text(message);
    }
    let tokens = remove_keep_tokens(args);
    if !tokens.is_empty() && ordered_note_badge_ids(state, &note.id) != grant.badge_now {
        return ToolExec::text(format!(
            "読んだ後にノート『{}』（id={}）の出典バッジが変わっています。ノートは変更していません。もう一度 read_note を呼んでください。",
            note.title, note.id
        ));
    }
    let plan = match state
        .db
        .plan_note_keep_removals(&note.id, &tokens, &grant.badge_ids)
    {
        Ok(plan) => plan,
        Err(e) => return ToolExec::text(format!("出典バッジの確認に失敗しました: {e}")),
    };
    let before_items = note_item_ids(state, &note.id);
    let before_memo = note.memo.clone();
    let before_title = note.title.clone();
    if let Err(e) = state.db.remember_items_before_ai_edit(&note.id) {
        return ToolExec::text(format!("履歴の保存に失敗しました: {e}"));
    }
    if let Err(e) = state.db.delete_note_items(&plan.ids) {
        return ToolExec::text(format!("出典バッジを外せませんでした: {e}"));
    }
    match state.db.apply_llm_note_write(&note.id, memo, title) {
        Ok(note) => {
            bind_thread_note(state, thread_id, &note.id);
            let keeps = apply_note_keeps(state, &note.id, args);
            let memo_changed = note.memo != before_memo || note.title != before_title;
            if note_item_ids(state, &note.id) != before_items {
                if let Err(e) = state.db.seal_ai_note_items(&note.id, memo_changed) {
                    return ToolExec::text(format!("出典バッジの履歴を保存できませんでした: {e}"));
                }
            }
            let mut removed = String::new();
            for title in &plan.titles {
                removed.push_str(&format!("\n出典バッジを外しました: {title}"));
            }
            for token in &plan.unknown {
                removed.push_str(&format!("\n出典バッジが見つかりません: {token}"));
            }
            let hint = crate::notes_md::note_split_hint(note.memo.chars().count())
                .map(|line| format!("\n{line}"))
                .unwrap_or_default();
            let action = match write_mode.as_str() {
                "append" => "追記しました",
                "section" => "指定した節を更新しました",
                _ => "メモ全体を置き換えました",
            };
            let mut content = format!(
                "ノート『{}』の{action}。id={}。反映済みです。履歴に残っています。{removed}{keeps}{hint}",
                note.title, note.id
            );
            append_written_note_link(&mut content, &note.id, &note.title);
            ToolExec {
                content,
                consumed: Vec::new(),
                saved_file: None,
                wrote_note_id: Some(note.id),
                removed_keep_keys: plan.paragraph_ids,
                result_code: "ok",
                hits_new: 0,
                hits_seen: 0,
                search_totals: None,
            }
        }
        Err(e) => ToolExec::text(e),
    }
}

fn tool_list_calendar(state: &AppState, args: &Value) -> ToolExec {
    let settings = state.settings.read().clone();
    if !settings.calendar_enabled {
        return ToolExec::text(
            "予定表は設定でオフです。設定の予定表をオンにして同期してください。",
        );
    }
    let now = chrono::Local::now();
    let synced = crate::mail::calendar::sync_window_filter(
        settings.calendar_days_back,
        settings.calendar_days_ahead,
        now,
    );
    let after = args.get("after").and_then(|v| v.as_str());
    let before = args.get("before").and_then(|v| v.as_str());
    let requested = if after.map(str::trim).unwrap_or("").is_empty()
        && before.map(str::trim).unwrap_or("").is_empty()
    {
        crate::mail::calendar::default_list_filter(now)
    } else {
        match crate::search::parse_date_range(after, before) {
            Ok(f) => f,
            Err(e) => return ToolExec::text(e),
        }
    };
    let terms = crate::mail::calendar::whitespace_terms(
        args.get("query").and_then(|v| v.as_str()).unwrap_or(""),
    );
    if settings.calendar_last_sync_at.trim().is_empty() {
        return ToolExec::text("予定表はまだ同期されていません。設定から同期してください。");
    }
    let rows = match state.db.list_calendar_events() {
        Ok(r) => r,
        Err(e) => return ToolExec::text(format!("予定表を読めません: {e}")),
    };
    let mut views: Vec<_> = rows
        .iter()
        .map(|row| {
            let appt = crate::mail::calendar::OutlookAppointment {
                store_id: row.store_id.clone(),
                entry_id: row.entry_id.clone(),
                folder_entry_id: row.folder_entry_id.clone(),
                calendar_name: row.calendar_name.clone(),
                subject: row.subject.clone(),
                location: row.location.clone(),
                organizer: row.organizer.clone(),
                attendees: row.attendees.clone(),
                categories: row.categories.clone(),
                body: row.body.clone(),
                start_unix: row.start_unix,
                end_unix: row.end_unix,
                all_day: row.all_day,
                busy_status: row.busy_status,
                private: row.private,
            };
            crate::mail::calendar::to_view(&appt)
        })
        .filter(|v| crate::mail::calendar::in_date_filter(v.start_unix, requested))
        .filter(|v| crate::mail::calendar::event_matches_terms(v, &terms))
        .collect();
    views = crate::mail::calendar::sort_by_start(views);
    let mut head = String::new();
    if crate::mail::calendar::range_outside_sync(requested, synced) {
        let from = synced
            .after_unix
            .map(crate::mail::calendar::ymd_of_unix)
            .unwrap_or_default();
        let to = synced
            .before_unix
            .map(crate::mail::calendar::ymd_of_unix)
            .unwrap_or_default();
        head.push_str(&format!(
            "問い合わせ範囲の一部は同期範囲（{from}〜{to}）の外です。範囲内の予定だけを返します。\n"
        ));
    }
    if settings.calendar_truncated {
        head.push_str("一部の予定表は件数上限で打ち切られています。\n");
    }
    if views.is_empty() {
        head.push_str("この期間の予定はありません。");
        return ToolExec::text(head);
    }
    let mut lines = Vec::new();
    for v in views {
        let when = if v.all_day {
            format!("{} 終日", v.start)
        } else if v.end.is_empty() {
            v.start.clone()
        } else {
            format!("{}–{}", v.start, v.end)
        };
        let mut line = format!("- {when} {}", v.subject);
        if !v.private {
            let mut extra = Vec::new();
            if !v.location.is_empty() {
                extra.push(v.location.clone());
            }
            if !v.organizer.is_empty() {
                extra.push(format!("主催 {}", v.organizer));
            }
            if !v.attendees.is_empty() {
                extra.push(v.attendees.clone());
            }
            if !v.categories.is_empty() {
                extra.push(v.categories.clone());
            }
            if !v.calendar_name.is_empty() {
                extra.push(v.calendar_name.clone());
            }
            if !extra.is_empty() {
                line.push_str(&format!("（{}）", extra.join("、")));
            }
            if !v.body.is_empty() {
                line.push('\n');
                line.push_str(&v.body);
            }
        } else {
            line.push_str("（非公開）");
        }
        lines.push(line);
    }
    head.push_str(&lines.join("\n"));
    ToolExec::text(head)
}

fn arg_i64(value: Option<&serde_json::Value>) -> Option<i64> {
    let value = value?;
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(n) = value.as_u64() {
        return i64::try_from(n).ok();
    }
    value
        .as_str()
        .and_then(|text| text.trim().parse::<i64>().ok())
}

/// Re-read a source already stored on this thread. Does not allocate a citation number.
pub fn read_saved_cite(db: &crate::db::Db, thread_id: &str, cite_no: i64) -> ToolExec {
    read_saved_selection(db, thread_id, cite_no, &json!({}))
}

/// `cite_no` plus optional `articles` or `start`/`end`. Omitting both returns the saved text.
///
/// Article and range slices are returned whole. The caller applies the tool-result
/// budget (`fit_tool_text`) the same way as a full re-read.
fn read_saved_selection(
    db: &crate::db::Db,
    thread_id: &str,
    cite_no: i64,
    args: &Value,
) -> ToolExec {
    if cite_no <= 0 {
        return ToolExec::text("出典番号が不正です。").with_code("err_bad_args");
    }
    let articles = match parse_article_args(args.get("articles")) {
        Ok(articles) => articles,
        Err(message) => return ToolExec::text(message).with_code("err_bad_args"),
    };
    let rows: Vec<_> = match db.list_llm_sources_by_cite(thread_id, cite_no) {
        Ok(rows) => rows.into_iter().filter(|row| !row.is_candidate()).collect(),
        Err(e) => return ToolExec::text(format!("出典を読めません: {e}")).with_code("err_runtime"),
    };
    if rows.is_empty() {
        return ToolExec::text(format!("出典 [{cite_no}] はこの会話にありません。"))
            .with_code("err_bad_args");
    }
    let consumed = rows
        .iter()
        .filter(|row| row.is_pending())
        .map(|row| (row.id.clone(), row.cite_no))
        .collect();
    if !articles.is_empty() {
        return read_saved_articles(cite_no, &rows, &articles, consumed);
    }
    if range_arg_active(args.get("start")) || range_arg_active(args.get("end")) {
        return read_saved_range(cite_no, &rows, args, consumed);
    }
    ToolExec {
        content: format_sources(&rows),
        consumed,
        saved_file: None,
        wrote_note_id: None,
        removed_keep_keys: Vec::new(),
        result_code: "ok",
        hits_new: 0,
        hits_seen: 0,
        search_totals: None,
    }
}

fn parse_article_args(
    value: Option<&Value>,
) -> Result<Vec<crate::llm::articles::ArticleNo>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::new();
    for item in items {
        let token = article_item_token(item)?;
        if token.trim().is_empty() {
            continue;
        }
        let Some(no) = crate::llm::articles::parse_article_token(&token) else {
            return Err(format!(
                "条番号として読めません: {token}。6 や \"6の2\" のように指定してください。"
            ));
        };
        if !out.contains(&no) {
            out.push(no);
        }
    }
    Ok(out)
}

fn article_item_token(value: &Value) -> Result<String, String> {
    if value.is_null() {
        return Ok(String::new());
    }
    if let Some(n) = value.as_i64() {
        if n <= 0 {
            return Ok(String::new());
        }
        return Ok(n.to_string());
    }
    if let Some(n) = value.as_u64() {
        if n == 0 || n > u32::MAX as u64 {
            return Ok(String::new());
        }
        return Ok(n.to_string());
    }
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    Err("条番号は整数か文字列で指定してください。".into())
}

fn saved_plain_text(rows: &[LlmSourceRow]) -> String {
    rows.iter()
        .map(|row| row.body.trim())
        .filter(|body| !body.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Text the model sees inside a 出典 block. Multi-page OCR includes `## nページ目`.
fn saved_visible_text(rows: &[LlmSourceRow]) -> String {
    let refs: Vec<&LlmSourceRow> = rows.iter().collect();
    let pages = refs
        .iter()
        .filter(|row| crate::llm::transcript::parse_pdf_page_no(&row.paragraph_id).is_some())
        .count();
    if pages >= 2 {
        return crate::llm::transcript::transcript_body(&refs, true);
    }
    saved_plain_text(rows)
}

fn range_arg_active(value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return false;
    };
    if value.is_null() {
        return false;
    }
    match arg_i64(Some(value)) {
        Some(n) => n > 0,
        None => !value.as_str().is_some_and(|text| text.trim().is_empty()),
    }
}

#[derive(Debug)]
pub(crate) enum ReadRoute {
    Saved(i64),
    Paragraph(String),
    NeedCite,
    Empty,
}

pub(crate) fn route_read_unit(args: &Value) -> ReadRoute {
    let cite = arg_i64(args.get("cite_no")).filter(|n| *n > 0);
    let articles_on = match parse_article_args(args.get("articles")) {
        Ok(list) => !list.is_empty(),
        Err(_) => true,
    };
    let range_on = range_arg_active(args.get("start")) || range_arg_active(args.get("end"));
    if cite.is_some() || articles_on || range_on {
        return match cite {
            Some(n) => ReadRoute::Saved(n),
            None => ReadRoute::NeedCite,
        };
    }
    let paragraph_id = args
        .get("paragraph_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if paragraph_id.is_empty() {
        ReadRoute::Empty
    } else {
        ReadRoute::Paragraph(paragraph_id)
    }
}

fn format_saved_body(row: &LlmSourceRow, body: &str) -> String {
    let mut shown = row.clone();
    shown.body = body.to_string();
    format_sources(std::slice::from_ref(&shown))
}

fn finish_read(content: impl Into<String>, consumed: Vec<(String, i64)>) -> ToolExec {
    ToolExec {
        content: content.into(),
        consumed,
        saved_file: None,
        wrote_note_id: None,
        removed_keep_keys: Vec::new(),
        result_code: "ok",
        hits_new: 0,
        hits_seen: 0,
        search_totals: None,
    }
}

fn read_saved_articles(
    cite_no: i64,
    rows: &[LlmSourceRow],
    articles: &[crate::llm::articles::ArticleNo],
    consumed: Vec<(String, i64)>,
) -> ToolExec {
    let text = saved_visible_text(rows);
    if text.is_empty() {
        return finish_read(format!("出典 [{cite_no}] の本文は空です。"), consumed)
            .with_code("err_runtime");
    }
    let spans = crate::llm::articles::article_spans(&text);
    if spans.is_empty() {
        return finish_read(
            format!(
                "出典 [{cite_no}] に条の見出し（第n条）がありません。start と end で文字範囲を指定してください（1文字目から、end は含みます。全{}文字）。",
                text.chars().count()
            ),
            consumed,
        )
        .with_code("err_bad_args");
    }
    let present: HashSet<_> = spans.iter().map(|span| span.no).collect();
    let missing: Vec<_> = articles
        .iter()
        .copied()
        .filter(|no| !present.contains(no))
        .collect();
    let found: Vec<_> = spans
        .iter()
        .filter(|span| articles.contains(&span.no))
        .collect();
    let available = crate::llm::articles::available_labels(&spans).join("、");
    if found.is_empty() {
        let missing_labels = missing
            .iter()
            .map(|no| no.label())
            .collect::<Vec<_>>()
            .join("、");
        return finish_read(
            format!("出典 [{cite_no}] に{missing_labels}はありません。ある条番号: {available}。"),
            consumed,
        )
        .with_code("err_bad_args");
    }
    let mut content = String::new();
    if !missing.is_empty() {
        let missing_labels = missing
            .iter()
            .map(|no| no.label())
            .collect::<Vec<_>>()
            .join("、");
        content.push_str(&format!(
            "出典 [{cite_no}] に{missing_labels}はありません。ある条番号: {available}。\n"
        ));
    }
    content.push_str(&format_saved_body(&rows[0], &pack_article_blocks(&found)));
    finish_read(content, consumed)
}

fn pack_article_blocks(found: &[&crate::llm::articles::ArticleSpan]) -> String {
    let mut used = 0usize;
    let mut out = String::new();
    for span in found {
        let label = span.display_label();
        let span_len = span.text.chars().count();
        let full_end = span.start_char + span_len.saturating_sub(1);
        let header = format!(
            "［再読］{label}。{}文字目から{full_end}文字目。全{span_len}文字\n",
            span.start_char
        );
        let block_len = header.chars().count() + span_len + 1;
        if used > 0 && used + block_len > READ_BODY_CAP {
            let room = READ_BODY_CAP.saturating_sub(used);
            if room < header.chars().count() + 8 {
                break;
            }
            let take = room.saturating_sub(header.chars().count() + 24).max(1);
            let take = take.min(span_len);
            let prefix: String = span.text.chars().take(take).collect();
            let end = span.start_char + prefix.chars().count() - 1;
            out.push_str(&format!(
                "［再読］{label}の先頭。{}文字目から{end}文字目。全{span_len}文字。続きは start={}\n{prefix}\n",
                span.start_char,
                end + 1
            ));
            break;
        }
        if span_len > READ_BODY_CAP && used == 0 {
            let prefix: String = span.text.chars().take(READ_BODY_CAP).collect();
            let end = span.start_char + prefix.chars().count() - 1;
            out.push_str(&format!(
                "［再読］{label}の先頭。{}文字目から{end}文字目。全{span_len}文字。続きは start={}\n{prefix}\n",
                span.start_char,
                end + 1
            ));
            break;
        }
        out.push_str(&header);
        out.push_str(&span.text);
        out.push('\n');
        used += block_len;
    }
    out
}

fn read_saved_range(
    cite_no: i64,
    rows: &[LlmSourceRow],
    args: &Value,
    consumed: Vec<(String, i64)>,
) -> ToolExec {
    let text = saved_visible_text(rows);
    if text.is_empty() {
        return finish_read(format!("出典 [{cite_no}] の本文は空です。"), consumed);
    }
    let start = match optional_char_pos(args.get("start"), "start") {
        Ok(Some(start)) => start,
        Ok(None) => 1,
        Err(message) => return finish_read(message, consumed).with_code("err_bad_args"),
    };
    let end = match optional_char_pos(args.get("end"), "end") {
        Ok(end) => end,
        Err(message) => return finish_read(message, consumed).with_code("err_bad_args"),
    };
    match crate::llm::articles::char_range(&text, start, end) {
        Ok(range) => {
            let pages = text.contains("## ") && text.contains("ページ目");
            let (body, _, capped) = cap_delivered_slice(&range.text, range.start, READ_BODY_CAP);
            let delivered_end = range.start + body.chars().count().saturating_sub(1);
            let note = range_note(range.start, delivered_end, range.len, capped, pages);
            finish_read(
                format_saved_body(&rows[0], &format!("{note}\n{body}")),
                consumed,
            )
        }
        Err(err) => finish_read(char_range_message(err), consumed).with_code("err_bad_args"),
    }
}

fn cap_delivered_slice(text: &str, start: usize, cap: usize) -> (String, usize, bool) {
    let len = text.chars().count();
    if len <= cap {
        return (text.to_string(), start + len.saturating_sub(1), false);
    }
    let body: String = text.chars().take(cap).collect();
    (body, start + cap - 1, true)
}

fn range_note(start: usize, end: usize, total: usize, more: bool, pages: bool) -> String {
    let mut note = format!("［再読］{start}文字目から{end}文字目。全{total}文字");
    if pages {
        note.push_str("。ページ見出しを含む");
    }
    if more {
        note.push_str(&format!("。続きは start={}", end.saturating_add(1)));
    }
    note
}

fn optional_char_pos(value: Option<&Value>, name: &str) -> Result<Option<usize>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(n) = arg_i64(Some(value)) else {
        return Err(format!(
            "{name} は 1 以上の文字位置です（1文字目から数えます）。"
        ));
    };
    if n <= 0 {
        return Ok(None);
    }
    let n = usize::try_from(n).map_err(|_| format!("{name} が大きすぎます。"))?;
    Ok(Some(n))
}

fn char_range_message(err: crate::llm::articles::CharRangeError) -> String {
    use crate::llm::articles::CharRangeError;
    match err {
        CharRangeError::Start => "start は 1 以上の文字位置です（1文字目から数えます）。".into(),
        CharRangeError::Order => "end は start 以上にしてください。".into(),
        CharRangeError::PastEnd { len } => {
            format!("start が文書の長さ（{len}文字）を超えています。")
        }
    }
}

/// If `text` is a re-read result that does not fit in `max_chars`, rewrite the
/// `［再読］` claim so it describes only the characters that remain.
pub(crate) fn refit_reread_text(text: &str, max_chars: usize) -> Option<String> {
    let marker = "［再読］";
    let pos = text.find(marker)?;
    if max_chars == 0 {
        return Some(String::new());
    }
    if text.chars().count() <= max_chars {
        return Some(text.to_string());
    }
    let preamble = &text[..pos];
    let sections = split_reread_sections(&text[pos..]);
    if sections.is_empty() {
        return None;
    }
    if sections.len() == 1 && section_is_range(&sections[0].header) {
        return Some(refit_range_section(preamble, &sections[0], max_chars));
    }
    Some(refit_article_sections(preamble, &sections, max_chars))
}

struct RereadSection {
    header: String,
    body: String,
}

fn split_reread_sections(text: &str) -> Vec<RereadSection> {
    let mut sections = Vec::new();
    let mut current: Option<RereadSection> = None;
    for line in text.split_inclusive('\n') {
        if line.starts_with("［再読］") {
            if let Some(done) = current.take() {
                sections.push(done);
            }
            let header = line.trim_end_matches(['\n', '\r']).to_string();
            current = Some(RereadSection {
                header,
                body: String::new(),
            });
        } else if let Some(section) = current.as_mut() {
            section.body.push_str(line);
        }
    }
    if let Some(done) = current {
        sections.push(done);
    }
    for section in &mut sections {
        let trimmed = section.body.trim_end();
        section.body = trimmed.to_string();
    }
    sections
}

fn section_is_range(header: &str) -> bool {
    header
        .trim_start_matches("［再読］")
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
}

fn refit_range_section(preamble: &str, section: &RereadSection, max_chars: usize) -> String {
    let Some((start, _end, total, pages)) = parse_range_header(&section.header) else {
        return trim_plain(preamble, &section.header, &section.body, max_chars);
    };
    let body: Vec<char> = section.body.chars().collect();
    let mut best = String::new();
    for k in 0..=body.len() {
        let end = if k == 0 {
            start.saturating_sub(1)
        } else {
            start + k - 1
        };
        let more = k < body.len() || end < total;
        let note = if k == 0 {
            format!("［再読］全{total}文字。続きは start={start}")
        } else {
            range_note(start, end, total, more, pages)
        };
        let text_body: String = body.iter().take(k).collect();
        let rendered = if k == 0 {
            format!("{preamble}{note}")
        } else {
            format!("{preamble}{note}\n{text_body}")
        };
        if rendered.chars().count() <= max_chars {
            best = rendered;
        } else {
            break;
        }
    }
    if best.is_empty() {
        let note = format!("［再読］全{total}文字。続きは start={start}");
        let note_len = note.chars().count();
        if note_len >= max_chars {
            return note.chars().take(max_chars).collect();
        }
        let head: String = preamble.chars().take(max_chars - note_len).collect();
        format!("{head}{note}")
    } else {
        best
    }
}

fn parse_range_header(header: &str) -> Option<(usize, usize, usize, bool)> {
    let rest = header.trim_start_matches("［再読］");
    let (start_s, rest) = rest.split_once("文字目から")?;
    let (end_s, rest) = rest.split_once("文字目。全")?;
    let total_s = rest.split("文字").next()?;
    let start = start_s.trim().parse().ok()?;
    let end = end_s.trim().parse().ok()?;
    let total = total_s.trim().parse().ok()?;
    let pages = header.contains("ページ見出し");
    Some((start, end, total, pages))
}

fn refit_article_sections(preamble: &str, sections: &[RereadSection], max_chars: usize) -> String {
    let mut out = preamble.to_string();
    for section in sections {
        let full = format!("{}\n{}\n", section.header, section.body);
        if out.chars().count() + full.chars().count() <= max_chars {
            out.push_str(&full);
            continue;
        }
        if let Some((start, _end, total, label)) = parse_article_header(&section.header) {
            let body: Vec<char> = section.body.chars().collect();
            let mut best: Option<String> = None;
            for k in 0..=body.len() {
                let piece = render_article_piece(&label, start, &body, k, total);
                let rendered = format!("{out}{piece}");
                if rendered.chars().count() <= max_chars {
                    best = Some(rendered);
                } else {
                    break;
                }
            }
            if let Some(best) = best {
                return best;
            }
            let note = format!("［再読］{label}。続きは start={start}\n");
            return append_notice_without_lying(out, &note, max_chars);
        }
        break;
    }
    if out.chars().count() > max_chars {
        append_notice_without_lying(out, "", max_chars)
    } else {
        out
    }
}

/// The next article's notice did not fit. Shrink the last accepted article and
/// rewrite its header, instead of cutting its body while it still claims the full range.
fn append_notice_without_lying(accepted: String, next_note: &str, max_chars: usize) -> String {
    let note = if next_note.is_empty() {
        String::new()
    } else if accepted.ends_with('\n') {
        next_note.to_string()
    } else {
        format!("\n{next_note}")
    };
    let room = max_chars.saturating_sub(note.chars().count());
    if let Some(shrunk) = shrink_last_article(&accepted, room) {
        let joined = format!("{shrunk}{note}");
        if joined.chars().count() <= max_chars {
            return joined;
        }
    }
    if accepted.chars().count() <= max_chars {
        return accepted;
    }
    shrink_last_article(&accepted, max_chars)
        .unwrap_or_else(|| accepted.chars().take(max_chars).collect())
}

fn shrink_last_article(text: &str, room: usize) -> Option<String> {
    if room == 0 {
        return Some(String::new());
    }
    let marker_at = text.rfind("［再読］")?;
    if marker_at > 0 && !text[..marker_at].ends_with('\n') {
        return None;
    }
    let prefix = &text[..marker_at];
    let section = &text[marker_at..];
    let (header, body) = section.split_once('\n')?;
    let (start, _end, total, label) = parse_article_header(header)?;
    let chars: Vec<char> = body.trim_end().chars().collect();
    let prefix_len = prefix.chars().count();
    if prefix_len > room {
        return None;
    }
    let mut best: Option<String> = None;
    for k in 0..=chars.len() {
        let piece = render_article_piece(&label, start, &chars, k, total);
        if prefix_len + piece.chars().count() <= room {
            best = Some(format!("{prefix}{piece}"));
        } else {
            break;
        }
    }
    best
}

fn render_article_piece(
    label: &str,
    start: usize,
    body: &[char],
    k: usize,
    total: usize,
) -> String {
    if k == 0 {
        return format!("［再読］{label}。続きは start={start}\n");
    }
    let end = start + k - 1;
    let text: String = body.iter().take(k).collect();
    if k >= total {
        format!("［再読］{label}。{start}文字目から{end}文字目。全{total}文字\n{text}\n")
    } else {
        format!(
            "［再読］{label}の先頭。{start}文字目から{end}文字目。全{total}文字。続きは start={}\n{text}\n",
            end + 1
        )
    }
}

fn parse_article_header(header: &str) -> Option<(usize, usize, usize, String)> {
    let rest = header.trim_start_matches("［再読］");
    let (label, rest) = rest.split_once('。')?;
    let label = label.trim_end_matches("の先頭").to_string();
    let (start_s, rest) = rest.split_once("文字目から")?;
    let (end_s, rest) = rest.split_once("文字目。全")?;
    let total_s = rest.split("文字").next()?;
    Some((
        start_s.trim().parse().ok()?,
        end_s.trim().parse().ok()?,
        total_s.trim().parse().ok()?,
        label,
    ))
}

fn trim_plain(preamble: &str, header: &str, body: &str, max_chars: usize) -> String {
    let mut out = format!("{preamble}{header}\n{body}");
    if out.chars().count() > max_chars {
        out = out.chars().take(max_chars).collect();
    }
    out
}

fn tool_law_article(state: &AppState, args: &Value) -> ToolExec {
    if !state
        .statute
        .enabled
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return ToolExec::text("法令DBは起動時に準備できなかったため、条文を確認できません。");
    }
    let mut queries = Vec::new();
    if let Some(list) = args.get("articles").and_then(|v| v.as_array()) {
        for item in list {
            let law = item
                .get("law")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let article = item
                .get("article")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if law.is_empty() && article.is_empty() {
                continue;
            }
            queries.push(crate::statute::ArticleQuery {
                law: law.to_string(),
                article: article.to_string(),
            });
        }
    } else {
        let law = args
            .get("law")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let article = args
            .get("article")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !law.is_empty() || !article.is_empty() {
            queries.push(crate::statute::ArticleQuery {
                law: law.to_string(),
                article: article.to_string(),
            });
        }
    }
    if queries.is_empty() {
        return ToolExec::text("law と article を指定してください。例: 民法 555。");
    }
    let omitted = queries.len().saturating_sub(MAX_LAW_ARTICLES);
    queries.truncate(MAX_LAW_ARTICLES);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let articles = crate::statute::resolve_articles(
        &state.statute.db,
        state.statute.client.as_ref(),
        &queries,
        &today,
    );
    crate::statute::index_verified(&state.statute.db, &state.statute.index, &articles);
    ToolExec::text(crate::statute::format_tool_result(&articles, omitted))
}

pub(crate) fn office_saved_notice(
    tool_name: &str,
    saved: Option<&crate::llm::create_office::SavedOfficeFile>,
) -> Option<String> {
    crate::llm::create_office::notice_for_tool(tool_name, saved)
        .or_else(|| crate::llm::indexed_office::notice_for_tool(tool_name, saved))
}

fn office_tool_exec(wrote: crate::llm::create_office::OfficeToolResult) -> ToolExec {
    let result_code = if wrote.saved.is_some() {
        "ok"
    } else {
        "err_runtime"
    };
    ToolExec {
        content: wrote.message,
        consumed: Vec::new(),
        wrote_note_id: None,
        removed_keep_keys: Vec::new(),
        saved_file: wrote.saved,
        result_code,
        hits_new: 0,
        hits_seen: 0,
        search_totals: None,
    }
}

fn thread_index_search_enabled(state: &AppState, thread_id: &str) -> bool {
    state
        .db
        .get_llm_thread(thread_id)
        .ok()
        .flatten()
        .map(|thread| thread.search_enabled)
        .unwrap_or(true)
}

/// Web hits only. Does not query the file or mail index.
fn tool_search_web(
    state: &AppState,
    thread_id: &str,
    args: &Value,
    web_search: bool,
) -> Result<ToolExec, String> {
    if !web_search {
        return Ok(ToolExec::text("ウェブ検索がオフです。").with_code("err_runtime"));
    }
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if query.is_empty() {
        return Ok(ToolExec::text("query が空です。").with_code("err_empty_query"));
    }
    let settings = state.settings.read().clone();
    let web_hits = match crate::llm::searxng::search(&settings, &query) {
        Ok(hits) => hits,
        Err(e) => {
            return Ok(ToolExec::text(format!("ウェブ検索に失敗: {e}")).with_code("err_runtime"));
        }
    };
    if web_hits.is_empty() {
        return Ok(ToolExec::text("ウェブ検索のヒットはありませんでした。").with_code("ok_empty"));
    }
    let mut new_rows = Vec::new();
    let mut already = Vec::new();
    let mut consumed = Vec::new();
    for hit in &web_hits {
        persist_web_hit(
            state,
            thread_id,
            hit,
            &query,
            &mut new_rows,
            &mut already,
            &mut consumed,
        )?;
    }
    let mut content = String::new();
    if !new_rows.is_empty() {
        content.push_str(&format_sources(&new_rows));
    }
    if !already.is_empty() {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&already.join("\n"));
    }
    if content.trim().is_empty() {
        content = "使える本文のあるヒットはありませんでした。".into();
    }
    let hits_new = new_rows.len() as u32;
    let hits_seen = already.len() as u32;
    let result_code = if hits_new == 0 && hits_seen == 0 {
        "ok_empty"
    } else {
        "ok"
    };
    Ok(ToolExec {
        content,
        consumed,
        saved_file: None,
        wrote_note_id: None,
        removed_keep_keys: Vec::new(),
        result_code,
        hits_new,
        hits_seen,
        search_totals: None,
    })
}

pub fn execute_tool(
    state: &AppState,
    thread_id: &str,
    name: &str,
    arguments: &str,
    thread_scope: Option<&str>,
    web_search: bool,
    request_id: &str,
    read_stamps: &HashMap<String, NoteReadGrant>,
) -> ToolExec {
    execute_tool_in_send(
        state,
        thread_id,
        name,
        arguments,
        thread_scope,
        web_search,
        request_id,
        read_stamps,
        None,
        None,
    )
}

pub fn execute_tool_in_send(
    state: &AppState,
    thread_id: &str,
    name: &str,
    arguments: &str,
    thread_scope: Option<&str>,
    web_search: bool,
    request_id: &str,
    read_stamps: &HashMap<String, NoteReadGrant>,
    hits: Option<Arc<Mutex<SendHitMemory>>>,
    commit: Option<(Arc<SourceCommitGate>, usize)>,
) -> ToolExec {
    HIT_MEMORY.with(|slot| *slot.borrow_mut() = hits);
    COMMIT_GATE.with(|slot| *slot.borrow_mut() = commit.clone());
    let _turn = commit.map(|(gate, index)| CommitTurn { gate, index });
    let result = match execute_tool_inner(
        state,
        thread_id,
        name,
        arguments,
        thread_scope,
        web_search,
        request_id,
        read_stamps,
    ) {
        Ok(exec) => exec,
        Err(e) => ToolExec {
            content: format!("ツールエラー: {e}"),
            consumed: Vec::new(),
            saved_file: None,
            wrote_note_id: None,
            removed_keep_keys: Vec::new(),
            result_code: "err_runtime",
            hits_new: 0,
            hits_seen: 0,
            search_totals: None,
        },
    };
    HIT_MEMORY.with(|slot| *slot.borrow_mut() = None);
    COMMIT_GATE.with(|slot| *slot.borrow_mut() = None);
    result
}

fn output_file_tool(state: &AppState, args: &Value) -> ToolExec {
    let limit = crate::db::effective_context_tokens(&state.settings.read()) as usize;
    let (content, code) =
        crate::llm::output_files::exec_with_code(&state.db, &state.data_dir, args, limit);
    ToolExec::text(content).with_code(code)
}

fn output_file_alias(state: &AppState, args: &Value, action: &str) -> ToolExec {
    let mut args = args.clone();
    if let Some(obj) = args.as_object_mut() {
        obj.insert("action".into(), json!(action));
    }
    output_file_tool(state, &args)
}

fn latest_user_text(state: &AppState, thread_id: &str) -> String {
    state
        .db
        .list_llm_messages(thread_id)
        .ok()
        .and_then(|rows| {
            rows.into_iter()
                .rev()
                .find(|row| row.role == "user")
                .map(|row| row.content)
        })
        .unwrap_or_default()
}

fn dispatch_create_html(
    state: &AppState,
    args: &Value,
) -> Result<crate::llm::create_office::OfficeToolResult, String> {
    if crate::llm::create_html::create_html_sources_conflict(args) {
        return Ok(crate::llm::create_html::exec_create(&state.data_dir, args));
    }
    if let Some(id) = crate::llm::create_html::template_note_id(args) {
        let note = match state.db.get_note(id) {
            Ok(Some(note)) => note,
            Ok(None) => {
                return Err(format!(
                    "テンプレートのノートが見つかりません（id={id}）。保存しません。"
                ));
            }
            Err(err) => {
                return Err(format!(
                    "テンプレートのノートを読めませんでした（{err}）。保存しません。"
                ));
            }
        };
        return Ok(crate::llm::create_html::exec_create_with_template(
            &state.data_dir,
            args,
            Some(note.memo.as_str()),
        ));
    }
    if let Some(path) = crate::llm::create_html::template_path_arg(args) {
        let folders = match state.db.list_folders() {
            Ok(rows) => rows
                .into_iter()
                .filter(|folder| folder.enabled)
                .map(|folder| std::path::PathBuf::from(folder.path))
                .collect::<Vec<_>>(),
            Err(err) => {
                return Err(format!(
                    "検索フォルダを読めませんでした（{err}）。保存しません。"
                ));
            }
        };
        let exclude_paths = match state.db.list_exclude_paths() {
            Ok(rows) => rows.into_iter().map(|row| row.path).collect::<Vec<_>>(),
            Err(err) => {
                return Err(format!(
                    "除外パスを読めませんでした（{err}）。保存しません。"
                ));
            }
        };
        let html = match crate::llm::create_html::read_html_template_file(
            &state.data_dir,
            &folders,
            &exclude_paths,
            path,
        ) {
            Ok(html) => html,
            Err(message) => {
                if message.contains("保存しません") {
                    return Err(message);
                }
                return Err(format!("{message}保存しません。"));
            }
        };
        return Ok(crate::llm::create_html::exec_create_with_template(
            &state.data_dir,
            args,
            Some(html.as_str()),
        ));
    }
    Ok(crate::llm::create_html::exec_create(&state.data_dir, args))
}

fn execute_tool_inner(
    state: &AppState,
    thread_id: &str,
    name: &str,
    arguments: &str,
    thread_scope: Option<&str>,
    web_search: bool,
    _request_id: &str,
    read_stamps: &HashMap<String, NoteReadGrant>,
) -> Result<ToolExec, String> {
    // A cut-off call must not become {} and, for create_html, save an empty chart.
    let parsed = if name == TOOL_CREATE_HTML {
        crate::llm::create_html::parse_create_html_arguments(arguments)
    } else {
        crate::llm::tool_args::parse_tool_arguments(name, arguments)
    };
    let mut args = match parsed {
        Ok(value) => value,
        Err(message) => {
            let code = if name == TOOL_CREATE_HTML {
                create_html_reject_code(arguments)
            } else {
                "err_invalid_json"
            };
            return Ok(ToolExec::text(message).with_code(code));
        }
    };
    let ignored = match crate::llm::tool_args::check_keys(name, &mut args) {
        Ok(note) => note,
        Err(message) => return Ok(ToolExec::text(message).with_code("err_bad_args")),
    };
    let mut exec = dispatch_tool(
        state,
        thread_id,
        name,
        args,
        thread_scope,
        web_search,
        read_stamps,
    )?;
    if let Some(note) = ignored {
        exec.content = append_ignored_note(&exec.content, &note);
    }
    Ok(exec)
}

/// The note goes first for an HTML source so the model cannot copy it back into the file.
fn append_ignored_note(content: &str, note: &str) -> String {
    if crate::llm::output_files::is_html_source_payload(content) {
        format!("{note}\n{content}")
    } else {
        format!("{content}\n{note}")
    }
}

fn dispatch_tool(
    state: &AppState,
    thread_id: &str,
    name: &str,
    args: Value,
    thread_scope: Option<&str>,
    web_search: bool,
    read_stamps: &HashMap<String, NoteReadGrant>,
) -> Result<ToolExec, String> {
    if let Some(message) = crate::llm::japanese_han::foreign_char_tool_error(name, &args) {
        return Ok(ToolExec::text(format!("エラー: {message}")));
    }
    if state.db.llm_thread_origin(thread_id).ok().as_deref() == Some("routine")
        && !crate::routines::safety::routine_allows_tool(name)
    {
        return Ok(ToolExec::text(
            crate::routines::safety::routine_blocked_tool_message(name),
        ));
    }
    if let Some(text) =
        crate::routines::manage::execute_routine_tool(&state.db, thread_id, name, &args)
    {
        return Ok(ToolExec::text(text));
    }
    match name {
        TOOL_LAW => Ok(tool_law_article(state, &args)),
        TOOL_LIST_CALENDAR => Ok(tool_list_calendar(state, &args)),
        TOOL_SEARCH_WEB => tool_search_web(state, thread_id, &args, web_search),
        TOOL_LIST_FOLDERS => {
            if !thread_index_search_enabled(state, thread_id) {
                return Ok(ToolExec::text(
                    "インデックス検索はオフです。添付・ノート・出典は読めます。",
                ));
            }
            Ok(ToolExec::text(crate::llm::folder_list::list_folders_text(
                state,
                &args,
                thread_scope,
            )))
        }
        TOOL_SEARCH => {
            if !thread_index_search_enabled(state, thread_id) {
                return Ok(ToolExec::text(
                    "インデックス検索はオフです。添付・ノート・出典は読めます。",
                )
                .with_code("err_runtime"));
            }
            let queries = search_queries_from_args(&args);
            if queries.is_empty() {
                return Ok(
                    ToolExec::text(empty_search_query_message()).with_code("err_empty_query")
                );
            }
            let query = queries.join(" / ");
            let requested = requested_folders_from_args(&args);
            let scopes = resolve_scopes(thread_scope, &requested, restrict_requested(&args));
            let exts = match search_exts_from_args(&args) {
                Ok(exts) => exts,
                Err(message) => return Ok(ToolExec::text(message).with_code("err_bad_args")),
            };
            let settings_k = state
                .settings
                .read()
                .llm_search_top_k
                .clamp(1, LLM_SEARCH_K_MAX as u32) as usize;
            let k = args
                .get("k")
                .and_then(|v| v.as_u64())
                .map(|n| (n as usize).clamp(1, LLM_SEARCH_K_MAX))
                .unwrap_or(settings_k);
            let mail_from = args
                .get("from")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let after = args.get("after").and_then(|v| v.as_str());
            let before = args.get("before").and_then(|v| v.as_str());
            let date = match search::parse_date_range(after, before) {
                Ok(d) => d,
                Err(e) => {
                    return Ok(ToolExec::text(e).with_code("err_bad_args"));
                }
            };
            let sort_date = args
                .get("sort")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("date"));
            for one in &queries {
                let query_list_mail = query_is_list_mail(one, mail_from);
                if scopes_are_remote_only(&scopes.outer) && (query_list_mail || mail_from.is_some())
                {
                    return Ok(ToolExec::text(
                        "メールはこの検索範囲の対象外です。別PCの共有ファイルだけが対象です。",
                    )
                    .with_code("err_bad_args"));
                }
            }
            let collected = run_search_queries(
                state,
                &queries,
                &scopes,
                k,
                date,
                mail_from,
                sort_date,
                web_search,
                after,
                before,
                exts.as_deref(),
            )?;
            let hits_by_query = collected.hits_by_query;
            let remote_hits_by_query = collected.remote_hits_by_query;
            let mut remote_hits = Vec::new();
            let mut remote_note = collected.remote_note;
            let remote_errors = collected.remote_errors;
            let remote_date_rejected = collected.remote_date_rejected;
            let web_hits_all = collected.web_hits_all;
            let web_errors = collected.web_errors;
            let ran_web = collected.ran_web;
            let web_successes = collected.web_successes;
            let list_mail = collected.list_mail;
            let local_totals = collected.local_totals;
            let preferred = scopes.mixing_prefixes(mail_from, sort_date, list_mail);
            let hits = merge_multi_query_hits(hits_by_query, k, sort_date, list_mail, &preferred);
            if remote_date_rejected {
                remote_hits.clear();
            } else {
                remote_hits = interleave_query_hits(&remote_hits_by_query);
                remote_hits = select_remote_chat_hits(&hits, &remote_hits, k);
                if !remote_errors.is_empty() {
                    remote_note = Some(remote_errors.join(" "));
                }
            }
            let outside_prefixes = preferred;
            let web_outcome: Option<Result<Vec<crate::llm::searxng::WebHit>, String>> = if !ran_web
            {
                None
            } else if web_successes == 0 {
                Some(Err(web_errors.join(" ")))
            } else {
                Some(Ok(dedupe_web_hits(web_hits_all)))
            };
            let mut new_rows = Vec::new();
            let mut already = Vec::new();
            let mut seen_cites = Vec::new();
            let mut consumed = Vec::new();
            let mut shown_local = 0usize;
            for (rank, hit) in hits.iter().chain(&remote_hits).enumerate() {
                let body_cap = if rank < SEARCH_FULL_HITS {
                    TOOL_BODY_CAP
                } else {
                    SEARCH_TAIL_BODY_CAP
                };
                let before_rows = new_rows.len();
                let before_already = already.len();
                let before_seen = seen_cites.len();
                persist_search_hit(
                    state,
                    thread_id,
                    hit,
                    &query,
                    body_cap,
                    &mut new_rows,
                    &mut already,
                    &mut seen_cites,
                    &mut consumed,
                )?;
                if !hit.source.eq_ignore_ascii_case("remote")
                    && (new_rows.len() > before_rows
                        || already.len() > before_already
                        || seen_cites.len() > before_seen)
                {
                    shown_local += 1;
                }
            }
            let folder_note = outside_folder_note(&outside_prefixes, &new_rows);
            let mut web_note = String::new();
            match web_outcome {
                Some(Ok(web_hits)) => {
                    if web_hits.is_empty() {
                        web_note = "ウェブ検索のヒットはありませんでした。".into();
                    } else {
                        for hit in &web_hits {
                            persist_web_hit(
                                state,
                                thread_id,
                                hit,
                                &query,
                                &mut new_rows,
                                &mut already,
                                &mut consumed,
                            )?;
                        }
                    }
                }
                Some(Err(e)) => {
                    web_note = format!("ウェブ検索に失敗: {e}");
                }
                None => {}
            }
            if web_successes > 0 && !web_errors.is_empty() {
                let note = format!("ウェブ検索に失敗: {}", web_errors.join(" "));
                if web_note.is_empty() {
                    web_note = note;
                } else {
                    web_note.push('\n');
                    web_note.push_str(&note);
                }
            }
            let mut content = String::new();
            if hits.is_empty() && remote_hits.is_empty() {
                // Only the hard boundary explains an empty result. Naming the preferred
                // folder would read as "not in that folder", which is not what was searched.
                // A host that ignored the date is not "zero hits on the other PC".
                let where_ = scope_where_clause(&scopes.outer);
                let period = date_where_clause(after, before);
                let remote_only = scopes_are_remote_only(&scopes.outer);
                let which = empty_hit_subject(remote_only, remote_note.as_deref());
                let mut msg =
                    format!("「{query}」に一致する{which}ヒットはありません{period}{where_}。");
                if date.is_active() {
                    msg.push_str(
                        "この期間にヒットがなければ after を過去へ広げて再検索してください。",
                    );
                    if !remote_only {
                        let days = state.settings.read().mail_days_back.max(1);
                        if date_reaches_before_sync(date, days) {
                            msg.push_str(&format!(
                                "メールの同期範囲は過去{days}日です。それより前は索引にありません。"
                            ));
                        }
                    }
                } else {
                    msg.push_str("語を減らすか別の語で言い換えてください。");
                }
                content.push_str(&msg);
            }
            if !new_rows.is_empty() {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&format_sources(&new_rows));
            }
            if !seen_cites.is_empty() {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&seen_cites_line(&seen_cites));
            }
            if !already.is_empty() {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&already.join("\n"));
            }
            if let Some(note) = folder_note {
                content.push('\n');
                content.push_str(&note);
            }
            if let Some(note) = more_matches_note(&hits) {
                content.push('\n');
                content.push_str(&note);
            }
            if let Some(note) = more_matches_note(&remote_hits) {
                content.push('\n');
                content.push_str(&note);
            }
            if let Some(note) = remote_note {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&note);
            }
            if !web_note.is_empty() {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&web_note);
            }
            if content.trim().is_empty() {
                content = "使える本文のあるヒットはありませんでした。".into();
            }
            let mut search_totals = None;
            let search_mode = state.settings.read().search_mode.clone();
            let remote_only_thread = scopes_are_remote_only(&scopes.outer);
            if search_mode == "remote" || remote_only_thread {
                // Keep one metrics row per search_index call. The count is unknown here.
                search_totals = Some(SearchMatchTotals {
                    paragraphs: None,
                    files: None,
                    shown: None,
                    at_limit: None,
                });
            } else if local_totals.searched {
                let local_only = search_mode == "hybrid";
                let mut counted = local_totals.hits.clone();
                let mut seen = HashSet::new();
                counted.retain(|hit| seen.insert(hit.id.clone()));
                let (paragraphs, files) = count_fetched_hits(&counted);
                debug_assert!(
                    paragraphs >= shown_local,
                    "match count {paragraphs} is below shown {shown_local}"
                );
                let relaxed = search::counted_hits_all_relaxed(&local_totals, &counted);
                let line = format_match_totals_line(
                    paragraphs,
                    files,
                    shown_local,
                    relaxed,
                    local_only,
                    local_totals.at_limit,
                );
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&line);
                search_totals = Some(SearchMatchTotals {
                    paragraphs: Some(paragraphs as u32),
                    files: Some(files as u32),
                    shown: Some(shown_local as u32),
                    at_limit: Some(local_totals.at_limit),
                });
            }
            let hits_new = new_rows.len() as u32;
            let hits_seen = (seen_cites.len() + already.len()) as u32;
            let result_code = if hits_new == 0 && hits_seen == 0 {
                "ok_empty"
            } else {
                "ok"
            };
            Ok(ToolExec {
                content,
                consumed,
                saved_file: None,
                wrote_note_id: None,
                removed_keep_keys: Vec::new(),
                result_code,
                hits_new,
                hits_seen,
                search_totals,
            })
        }
        TOOL_READ => {
            if let Some(batch) = read_unit_batch_targets(&args) {
                return tool_read_unit_batch(state, thread_id, thread_scope, &args, batch);
            }
            let paragraph_id = match route_read_unit(&args) {
                ReadRoute::NeedCite => {
                    return Ok(
                        ToolExec::text("cite_no に出典番号 [n] を指定してください。")
                            .with_code("err_bad_args"),
                    );
                }
                ReadRoute::Saved(cite_no) => {
                    return Ok(read_saved_selection(&state.db, thread_id, cite_no, &args));
                }
                ReadRoute::Empty => {
                    return Ok(ToolExec::text("paragraph_id が空です。").with_code("err_bad_args"));
                }
                ReadRoute::Paragraph(id) => id,
            };
            if !thread_index_search_enabled(state, thread_id) {
                return Ok(ToolExec::text(
                    "インデックス検索はオフです。添付・ノート・出典は読めます。",
                )
                .with_code("err_runtime"));
            }
            if paragraph_id_out_of_scope(state, thread_id, thread_scope, &paragraph_id)? {
                return Ok(ToolExec::text(READ_OUT_OF_SCOPE).with_code("err_runtime"));
            }
            let also_remote = thread_scope.is_some_and(is_remote_only_thread);
            let Some(hit) = preview_hit_scoped(state, &paragraph_id, also_remote, also_remote)?
            else {
                return Ok(ToolExec::text(READ_OUT_OF_SCOPE).with_code("err_runtime"));
            };
            if !read_hit_in_scope(state, thread_scope, &hit)? {
                return Ok(ToolExec::text(READ_OUT_OF_SCOPE).with_code("err_runtime"));
            }
            let mut new_rows = Vec::new();
            let mut consumed = Vec::new();
            persist_read(state, thread_id, &hit, &mut new_rows, &mut consumed)?;
            // An article split across units, or a clause whose meaning sits in the
            // preceding sentence, needs the neighbours to be readable at all.
            let with_neighbors = args
                .get("with_neighbors")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // One email is one unit, so its neighbours are unrelated messages.
            if with_neighbors && !crate::chatwork::uses_mail_index(&hit.path) {
                for nid in neighbor_ids(&paragraph_id) {
                    if paragraph_id_out_of_scope(state, thread_id, thread_scope, &nid)? {
                        continue;
                    }
                    if let Some(n) = preview_hit_scoped(state, &nid, also_remote, also_remote)? {
                        if read_hit_in_scope(state, thread_scope, &n)? {
                            persist_read(state, thread_id, &n, &mut new_rows, &mut consumed)?;
                        }
                    }
                }
            }
            let mut content = String::new();
            if !new_rows.is_empty() {
                content.push_str(&format_sources(&new_rows));
            }
            if content.trim().is_empty() {
                content = "本文が空です。".into();
            }
            Ok(ToolExec {
                content,
                consumed,
                saved_file: None,
                wrote_note_id: None,
                removed_keep_keys: Vec::new(),
                result_code: "ok",
                hits_new: 0,
                hits_seen: 0,
                search_totals: None,
            })
        }
        TOOL_READ_URL => {
            if !web_search {
                return Ok(ToolExec {
                    content: "ウェブ検索がオフです。".into(),
                    consumed: Vec::new(),
                    saved_file: None,
                    wrote_note_id: None,
                    removed_keep_keys: Vec::new(),
                    result_code: "ok",
                    hits_new: 0,
                    hits_seen: 0,
                    search_totals: None,
                });
            }
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if url.is_empty() {
                return Ok(ToolExec {
                    content: "url が空です。".into(),
                    consumed: Vec::new(),
                    saved_file: None,
                    wrote_note_id: None,
                    removed_keep_keys: Vec::new(),
                    result_code: "ok",
                    hits_new: 0,
                    hits_seen: 0,
                    search_totals: None,
                });
            }
            if let Some(existing) = state
                .db
                .find_llm_source_by_path(thread_id, &url)
                .map_err(|e| e.to_string())?
            {
                if web_body_looks_full(&existing.body) {
                    let mut consumed = Vec::new();
                    if existing.cite_no > 0 {
                        consumed.push((existing.id.clone(), existing.cite_no));
                    }
                    return Ok(ToolExec {
                        content: already_line(&existing),
                        consumed,
                        saved_file: None,
                        wrote_note_id: None,
                        removed_keep_keys: Vec::new(),
                        result_code: "ok",
                        hits_new: 0,
                        hits_seen: 0,
                        search_totals: None,
                    });
                }
            }
            let settings = state.settings.read().clone();
            let page = match crate::llm::fetch_url::fetch_page(
                &settings,
                &url,
                crate::llm::fetch_url::FetchAccess::Tool,
            ) {
                Ok(p) => p,
                Err(e) => {
                    return Ok(ToolExec {
                        content: format!("URL を読めません: {e}"),
                        consumed: Vec::new(),
                        saved_file: None,
                        wrote_note_id: None,
                        removed_keep_keys: Vec::new(),
                        result_code: "ok",
                        hits_new: 0,
                        hits_seen: 0,
                        search_totals: None,
                    });
                }
            };
            let mut body = page.body;
            if page.thin {
                body.push_str(
                    "\n（本文がほとんど取れませんでした。JavaScript で描画されている可能性があります。）",
                );
            }
            let mut new_rows = Vec::new();
            let mut already = Vec::new();
            let mut consumed = Vec::new();
            persist_web_page(
                state,
                thread_id,
                &url,
                &page.title,
                &body,
                "tool",
                &mut new_rows,
                &mut already,
                &mut consumed,
            )?;
            let mut content = String::new();
            if !new_rows.is_empty() {
                content.push_str(&format_sources(&new_rows));
            }
            if !already.is_empty() {
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&already.join("\n"));
            }
            if content.trim().is_empty() {
                content = "本文が空です。".into();
            }
            Ok(ToolExec {
                content,
                consumed,
                saved_file: None,
                wrote_note_id: None,
                removed_keep_keys: Vec::new(),
                result_code: "ok",
                hits_new: 0,
                hits_seen: 0,
                search_totals: None,
            })
        }
        TOOL_LIST_NOTES => Ok(tool_list_notes(state, thread_id, &args)),
        TOOL_READ_NOTE => Ok(tool_read_note(state, thread_id, &args)),
        TOOL_CREATE_NOTE => Ok(tool_create_note(state, thread_id, &args)),
        TOOL_WRITE_NOTE => Ok(tool_write_note(state, thread_id, &args, read_stamps)),
        TOOL_OUTPUT_FILE => Ok(output_file_tool(state, &args)),
        crate::llm::created_files::TOOL_SHOW_OUTPUT => {
            Ok(ToolExec::text(crate::llm::created_files::exec_show(&args)))
        }
        crate::llm::created_files::TOOL_DELETE_OUTPUT => Ok(ToolExec::text(
            crate::llm::created_files::exec_delete(&state.db, &state.data_dir, thread_id, &args),
        )),
        "list_output_files" => Ok(output_file_alias(state, &args, "list")),
        "read_output_file" => Ok(output_file_alias(state, &args, "read")),
        TOOL_EDIT_OFFICE => Ok(ToolExec::text(crate::office_edit::edit_from_tool(
            state, thread_id, &args,
        ))),
        TOOL_COPY_INDEXED_OFFICE => Ok(office_tool_exec(crate::llm::indexed_office::exec(
            &state.db,
            &state.data_dir,
            &args,
        ))),
        TOOL_CREATE_DOCX => Ok(office_tool_exec(crate::llm::create_office::exec_docx(
            state, &args,
        ))),
        TOOL_CREATE_XLSX => Ok(office_tool_exec(crate::llm::create_office::exec_xlsx(
            state, &args,
        ))),
        TOOL_CREATE_HTML => match dispatch_create_html(state, &args) {
            Ok(result) => Ok(office_tool_exec(result)),
            Err(message) => Ok(ToolExec::text(message).with_code("err_bad_args")),
        },
        TOOL_EDIT_HTML => Ok(ToolExec::text(crate::llm::create_html::exec_edit(
            &state.data_dir,
            &args,
        ))),
        TOOL_EDIT_SCAN => {
            let edited = crate::llm::scan_edit::exec_from_tool(state, thread_id, &args);
            let result_code = if edited.saved.is_some() {
                "ok"
            } else {
                "err_runtime"
            };
            Ok(ToolExec {
                content: edited.message,
                consumed: Vec::new(),
                saved_file: edited.saved,
                wrote_note_id: None,
                removed_keep_keys: Vec::new(),
                result_code,
                hits_new: 0,
                hits_seen: 0,
                search_totals: None,
            })
        }
        crate::llm::subagent::TOOL_DELEGATE => Ok(ToolExec::text(
            "delegate_subagent は親の会話だけが呼べます。入れ子では使えません。",
        )),
        TOOL_READ_USAGE => Ok(ToolExec::text(read_usage_for_state(state, &args))),
        TOOL_UPDATE_SETTING => {
            let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("");
            let value = match crate::llm::chat_settings::json_setting_value(key, args.get("value"))
            {
                Ok(value) => value,
                Err(err) => return Ok(ToolExec::text(err)),
            };
            let line = match crate::llm::chat_settings::dispatch(state, thread_id, key, &value) {
                Ok(line) => line,
                Err(err) => err,
            };
            Ok(ToolExec::text(line))
        }
        other => Ok(ToolExec {
            content: format!("未知のツールです: {other}"),
            consumed: Vec::new(),
            saved_file: None,
            wrote_note_id: None,
            removed_keep_keys: Vec::new(),
            result_code: "ok",
            hits_new: 0,
            hits_seen: 0,
            search_totals: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scopes(outer: &[&str], preferred: Option<&str>) -> SearchScopes {
        SearchScopes {
            outer: outer.iter().map(|s| s.to_string()).collect(),
            preferred: preferred.map(|s| vec![s.to_string()]).unwrap_or_default(),
        }
    }

    fn folders(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn thread_scope_is_a_hard_boundary() {
        let thread = Some(r"C:\cases\alpha");
        assert_eq!(
            resolve_scopes(thread, &folders(&[r"C:\cases\alpha\pleadings"]), false),
            scopes(&[r"C:\cases\alpha"], Some(r"C:\cases\alpha\pleadings")),
            "a narrower request only sets a preference; the boundary is unchanged"
        );
        assert_eq!(
            resolve_scopes(thread, &folders(&[r"C:\cases\beta"]), false),
            scopes(&[r"C:\cases\alpha"], None),
            "a request outside the thread scope must be discarded, not followed"
        );
        assert_eq!(
            resolve_scopes(thread, &[], false),
            scopes(&[r"C:\cases\alpha"], None)
        );
        assert_eq!(
            resolve_scopes(None, &[], false),
            scopes(&[], None),
            "unscoped stays unscoped"
        );
    }

    #[test]
    fn model_prefix_prefers_a_folder_without_excluding_the_rest() {
        // Without a thread scope the model may still steer, but it must not shrink the
        // searched universe: the answer often sits in a shared statute folder.
        let resolved = resolve_scopes(None, &folders(&[r"C:\cases\beta"]), false);
        assert_eq!(resolved, scopes(&[], Some(r"C:\cases\beta")));
        assert_eq!(
            resolved.preferred_for_mixing(),
            vec![r"C:\cases\beta".to_string()]
        );
    }

    #[test]
    fn preferred_equal_to_the_boundary_does_not_run_twice() {
        let resolved = resolve_scopes(
            Some(r"C:\cases\alpha"),
            &folders(&[r"C:\cases\alpha/"]),
            false,
        );
        assert_eq!(resolved.outer, vec![r"C:\cases\alpha".to_string()]);
        assert!(
            resolved.preferred_for_mixing().is_empty(),
            "the two halves would issue the same query"
        );
    }

    #[test]
    fn mail_folder_request_stays_a_hard_scope() {
        // Outlook folders are not a path hierarchy, so there is no neighbouring folder to
        // fall back to and nothing to blend.
        let resolved = resolve_scopes(None, &folders(&["mailfolder:受信トレイ"]), false);
        assert_eq!(resolved.outer, vec!["mailfolder:受信トレイ".to_string()]);
        assert!(resolved.preferred_for_mixing().is_empty());
    }

    #[test]
    fn multi_thread_scope_allows_narrowing_into_any_folder() {
        let thread = Some("C:\\cases\\alpha\nC:\\cases\\beta");
        assert_eq!(
            resolve_scopes(thread, &folders(&[r"C:\cases\beta\exhibits"]), false),
            scopes(
                &[r"C:\cases\alpha", r"C:\cases\beta"],
                Some(r"C:\cases\beta\exhibits")
            ),
            "both user folders stay searchable; one is merely favoured"
        );
        assert_eq!(
            resolve_scopes(thread, &folders(&[r"C:\cases\gamma"]), false),
            scopes(&[r"C:\cases\alpha", r"C:\cases\beta"], None),
            "outside the union, keep every thread folder"
        );
        assert_eq!(
            resolve_scopes(thread, &[], false),
            scopes(&[r"C:\cases\alpha", r"C:\cases\beta"], None)
        );
    }

    #[test]
    fn restrict_keeps_only_the_requested_folders() {
        let resolved = resolve_scopes(None, &folders(&[r"C:\cases\alpha", r"C:\cases\beta"]), true);
        assert_eq!(
            resolved.outer,
            vec![r"C:\cases\alpha".to_string(), r"C:\cases\beta".to_string()]
        );
        assert!(resolved.preferred.is_empty());
        assert!(resolved.preferred_for_mixing().is_empty());
    }

    #[test]
    fn restrict_cannot_leave_the_thread_scope() {
        let thread = Some(r"C:\cases\alpha");
        let resolved = resolve_scopes(thread, &folders(&[r"C:\cases\beta"]), true);
        assert_eq!(resolved, scopes(&[r"C:\cases\alpha"], None));
        let mixed = resolve_scopes(
            thread,
            &folders(&[r"C:\cases\alpha\pleadings", r"C:\cases\beta"]),
            true,
        );
        assert_eq!(mixed.outer, vec![r"C:\cases\alpha\pleadings".to_string()]);
        assert!(mixed.preferred.is_empty());
    }

    #[test]
    fn query_wording_is_not_an_input_to_folder_scope() {
        // resolve_scopes never sees the query. A case name in the question cannot narrow.
        let resolved = resolve_scopes(None, &[], false);
        assert_eq!(resolved, scopes(&[], None));
        let args = serde_json::json!({ "query": "案件アルファ 準備書面" });
        assert!(requested_folders_from_args(&args).is_empty());
        assert!(!restrict_requested(&args));
    }

    #[test]
    fn search_exts_match_manual_search_and_expand_aliases() {
        let args = serde_json::json!({ "exts": ["PDF", ".md", "htm", "exe"] });
        assert_eq!(
            search_exts_from_args(&args).unwrap(),
            Some(vec![
                "pdf".into(),
                "md".into(),
                "markdown".into(),
                "html".into(),
                "htm".into()
            ])
        );
        assert_eq!(search_exts_from_args(&serde_json::json!({})).unwrap(), None);
        let comma = serde_json::json!({ "exts": ["pdf, docx"] });
        assert_eq!(
            search_exts_from_args(&comma).unwrap(),
            Some(vec!["pdf".into(), "docx".into()])
        );
        let unsupported = search_exts_from_args(&serde_json::json!({ "exts": ["pptx"] }))
            .expect_err("unsupported filter must not disappear");
        assert!(unsupported.contains("pdf"), "{unsupported}");
        assert!(unsupported.contains("jtd"), "{unsupported}");
    }

    #[test]
    fn restrict_keeps_a_file_folder_and_a_mail_folder_together() {
        let resolved = resolve_scopes(
            None,
            &folders(&[r"C:\cases\alpha", "mailfolder:受信トレイ"]),
            true,
        );
        assert_eq!(
            resolved.outer,
            vec![
                r"C:\cases\alpha".to_string(),
                "mailfolder:受信トレイ".to_string()
            ]
        );
        assert!(resolved.preferred.is_empty());
    }

    #[test]
    fn model_remote_mark_does_not_leave_the_local_index() {
        let resolved = resolve_scopes(None, &folders(&[search::REMOTE_ONLY_SCOPE]), true);
        assert_eq!(resolved, scopes(&[], None));
        let preferred = resolve_scopes(None, &folders(&[search::REMOTE_ONLY_SCOPE]), false);
        assert_eq!(preferred, scopes(&[], None));
        let kept = resolve_scopes(
            Some(search::REMOTE_ONLY_SCOPE),
            &folders(&[search::REMOTE_ONLY_SCOPE]),
            true,
        );
        assert_eq!(kept.outer, vec![search::REMOTE_ONLY_SCOPE.to_string()]);
        for variant in ["source:remote/sub", "SOURCE:REMOTE", r"source:remote\sub"] {
            let restricted =
                resolve_scopes(Some(search::REMOTE_ONLY_SCOPE), &folders(&[variant]), true);
            assert_eq!(
                restricted.outer,
                vec![search::REMOTE_ONLY_SCOPE.to_string()],
                "{variant} must not replace the user's remote-only scope"
            );
            let local = resolve_scopes(None, &folders(&[variant]), true);
            assert_eq!(
                local.outer,
                Vec::<String>::new(),
                "{variant} must not become a local path prefix"
            );
        }
    }

    #[test]
    fn path_prefix_accepts_one_or_many_folders() {
        let one = serde_json::json!({ "path_prefix": r"C:\cases\alpha" });
        assert_eq!(
            requested_folders_from_args(&one),
            vec![r"C:\cases\alpha".to_string()]
        );
        let many = serde_json::json!({
            "path_prefixes": [r"C:\cases\alpha", r"C:\cases\beta"]
        });
        assert_eq!(
            requested_folders_from_args(&many),
            vec![r"C:\cases\alpha".to_string(), r"C:\cases\beta".to_string()]
        );
    }

    #[test]
    fn search_index_folder_parameters_say_restrict_is_required() {
        let schema = tools_schema(false, false, false, false);
        let search = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["function"]["name"] == TOOL_SEARCH)
            .expect("search_index");
        let props = &search["function"]["parameters"]["properties"];
        assert_eq!(
            props["path_prefix"]["description"],
            "優先フォルダのフルパス。フォルダ内だけに限定するには restrict: true。"
        );
        assert_eq!(
            props["path_prefixes"]["description"],
            "優先フォルダ（複数）。restrict: true で限定。"
        );
    }

    fn file_hit(path: &str, score: f32) -> SearchHit {
        SearchHit {
            id: format!("{path}#1"),
            title: path.rsplit(['\\', '/']).next().unwrap_or(path).to_string(),
            snippet: String::new(),
            path: path.into(),
            page: None,
            chunk_id: None,
            score,
            source: "local".into(),
            preview_text: "本文".into(),
            highlight_terms: vec![],
            match_count: 1,
            paragraphs: vec![],
            unit_label: String::new(),
            mail_from: String::new(),
            mail_date: String::new(),
            mail_conversation_id: String::new(),
            mail_folder: String::new(),
            doc_kind: "file".into(),
        }
    }

    fn paths_of(hits: &[SearchHit]) -> Vec<&str> {
        hits.iter().map(|h| h.path.as_str()).collect()
    }

    #[test]
    fn quota_keeps_a_strong_hit_from_outside_the_preferred_folder() {
        // The preferred folder could fill every slot on score alone. A comparable paragraph
        // in the shared statute folder is exactly what hard scoping used to lose.
        let scoped = vec![
            file_hit(r"C:\cases\alpha\a1.txt", 9.0),
            file_hit(r"C:\cases\alpha\a2.txt", 8.0),
            file_hit(r"C:\cases\alpha\a3.txt", 7.5),
            file_hit(r"C:\cases\alpha\a4.txt", 7.0),
        ];
        let outer = vec![file_hit(r"C:\law\minpo.txt", 8.5)];
        let merged = merge_with_folder_quota(scoped, outer, &folders(&[r"C:\cases\alpha"]), 4);
        assert!(
            merged.iter().any(|h| h.path == r"C:\law\minpo.txt"),
            "outside hit above the floor must survive: {:?}",
            paths_of(&merged)
        );
        assert_eq!(merged.len(), 4);
        let inside = merged
            .iter()
            .filter(|h| h.path.starts_with(r"C:\cases\alpha"))
            .count();
        assert_eq!(inside, 3, "the preferred folder still holds the 60% share");
    }

    #[test]
    fn quota_slot_returns_to_the_preferred_folder_when_outside_is_weak() {
        // The other-folder share is a cap, not a reservation: a correct narrowing must not
        // be diluted with whatever happened to rank next.
        let scoped = vec![
            file_hit(r"C:\cases\alpha\a1.txt", 10.0),
            file_hit(r"C:\cases\alpha\a2.txt", 9.0),
            file_hit(r"C:\cases\alpha\a3.txt", 8.0),
            file_hit(r"C:\cases\alpha\a4.txt", 7.0),
        ];
        let outer = vec![file_hit(r"C:\other\weak.txt", 1.0)];
        let merged = merge_with_folder_quota(scoped, outer, &folders(&[r"C:\cases\alpha"]), 4);
        assert_eq!(
            paths_of(&merged),
            vec![
                r"C:\cases\alpha\a1.txt",
                r"C:\cases\alpha\a2.txt",
                r"C:\cases\alpha\a3.txt",
                r"C:\cases\alpha\a4.txt",
            ]
        );
    }

    #[test]
    fn quota_falls_back_to_other_folders_when_the_preferred_one_is_thin() {
        // Nothing in the folder means the model should still get material, instead of
        // widening the scope and searching again.
        let outer = vec![
            file_hit(r"C:\law\a.txt", 5.0),
            file_hit(r"C:\law\b.txt", 4.0),
        ];
        let merged = merge_with_folder_quota(Vec::new(), outer, &folders(&[r"C:\cases\alpha"]), 4);
        assert_eq!(paths_of(&merged), vec![r"C:\law\a.txt", r"C:\law\b.txt"]);
    }

    #[test]
    fn quota_dedupes_the_overlap_between_the_two_halves() {
        let scoped = vec![file_hit(r"C:\cases\alpha\a1.txt", 9.0)];
        let outer = vec![
            file_hit(r"C:\cases\alpha\a1.txt", 6.0),
            file_hit(r"C:\law\x.txt", 8.0),
        ];
        let merged = merge_with_folder_quota(scoped, outer, &folders(&[r"C:\cases\alpha"]), 4);
        assert_eq!(
            paths_of(&merged),
            vec![r"C:\cases\alpha\a1.txt", r"C:\law\x.txt"]
        );
    }

    #[test]
    fn diversify_breaks_a_single_folder_shutout() {
        let hits = vec![
            file_hit(r"C:\cases\alpha\a1.txt", 10.0),
            file_hit(r"C:\cases\alpha\a2.txt", 9.5),
            file_hit(r"C:\cases\alpha\a3.txt", 9.0),
            file_hit(r"C:\law\minpo.txt", 8.0),
        ];
        let out = merge_hits_diversified(hits, 3);
        assert!(
            out.iter().any(|h| h.path == r"C:\law\minpo.txt"),
            "a close second folder should reach the tail: {:?}",
            paths_of(&out)
        );
        assert_eq!(
            out[0].path, r"C:\cases\alpha\a1.txt",
            "the top slot is never given away"
        );
    }

    #[test]
    fn diversify_leaves_a_genuinely_single_folder_answer_alone() {
        let hits = vec![
            file_hit(r"C:\cases\alpha\a1.txt", 10.0),
            file_hit(r"C:\cases\alpha\a2.txt", 9.5),
            file_hit(r"C:\cases\alpha\a3.txt", 9.0),
            file_hit(r"C:\law\minpo.txt", 2.0),
        ];
        let out = merge_hits_diversified(hits, 3);
        assert!(
            out.iter().all(|h| h.path.starts_with(r"C:\cases\alpha")),
            "a distant hit must not displace in-folder ones: {:?}",
            paths_of(&out)
        );
    }

    #[test]
    fn diversify_ignores_outlook_paths() {
        // Mail has no parent folder in the filesystem sense; it scopes via mail_folder.
        let mut a = file_hit("outlook:store/one", 10.0);
        a.doc_kind = "email".into();
        let mut b = file_hit("outlook:store/two", 9.0);
        b.doc_kind = "email".into();
        let out = merge_hits_diversified(vec![a, b], 1);
        assert_eq!(paths_of(&out), vec!["outlook:store/one"]);
    }

    #[test]
    fn join_thread_scopes_drops_children_and_caps() {
        let joined = join_thread_scopes(&[
            r"C:\cases\alpha".into(),
            r"C:\cases\alpha\pleadings".into(),
            r"C:\cases\beta".into(),
        ]);
        assert_eq!(joined, "C:\\cases\\alpha\nC:\\cases\\beta");
        assert!(parse_thread_scopes("").is_empty());
        assert_eq!(
            parse_thread_scopes("C:\\a\n\nC:\\b"),
            vec![r"C:\a".to_string(), r"C:\b".to_string()]
        );
        let many: Vec<String> = (0..12).map(|i| format!(r"C:\cases\{i}")).collect();
        assert_eq!(parse_thread_scopes(&join_thread_scopes(&many)).len(), 8);
        assert_eq!(
            format_thread_scope_system_line("C:\\a\nC:\\b").as_deref(),
            Some(
                "\nインデックス検索は「C:\\a」、「C:\\b」配下に限定されています。ここに無いものは索引外として扱ってください。"
            )
        );
        assert!(format_thread_scope_system_line("").is_none());
    }

    #[test]
    fn neighbor_ids_split_on_the_last_hash() {
        // Windows paths can contain `#`, so only the trailing segment is the unit id.
        let ids = neighbor_ids(r"C:\docs\a#1 note.txt#3");
        assert_eq!(
            ids,
            vec![
                r"C:\docs\a#1 note.txt#2".to_string(),
                r"C:\docs\a#1 note.txt#4".to_string()
            ]
        );
        assert_eq!(
            neighbor_ids(r"C:\docs\x.txt#0"),
            vec![r"C:\docs\x.txt#1".to_string()],
            "unit 0 has no predecessor"
        );
        assert!(
            neighbor_ids("outlook:abc").is_empty(),
            "no unit id, no neighbours"
        );
    }

    #[test]
    fn truncated_body_is_marked_so_the_model_can_read_on() {
        let long: String = "あ".repeat(TOOL_BODY_CAP + 50);
        let capped = cap_chars(&long, TOOL_BODY_CAP);
        assert!(capped.ends_with(TRUNCATED_MARK));
        assert_eq!(
            capped.chars().count(),
            TOOL_BODY_CAP + TRUNCATED_MARK.chars().count()
        );
        let short = "短い本文";
        assert_eq!(
            cap_chars(short, TOOL_BODY_CAP),
            short,
            "no marker when it fits"
        );
    }

    #[test]
    fn topical_query_drops_sender_and_mail_noise() {
        assert_eq!(topical_query("Aさん メール 直近", Some("Aさん")), "");
        assert_eq!(topical_query("Aさん 契約", Some("Aさん")), "契約");
        assert_eq!(topical_query("解雇 有効性", None), "解雇 有効性");
    }

    #[test]
    fn remote_sidecar_skips_local_mode_mail_and_mail_folders() {
        assert!(!should_run_remote_sidecar("local", false, None, &[]));
        assert!(should_run_remote_sidecar("hybrid", false, None, &[]));
        assert!(should_run_remote_sidecar("remote", false, None, &[]));
        assert!(!should_run_remote_sidecar(
            "hybrid",
            false,
            Some("Aさん"),
            &[]
        ));
        assert!(!should_run_remote_sidecar("hybrid", true, None, &[]));
        assert!(!should_run_remote_sidecar(
            "hybrid",
            false,
            None,
            &["mailfolder:受信トレイ".into()]
        ));
        assert_eq!(
            remote_chat_prefixes(&["mailfolder:受信トレイ".into(), r"C:\cases".into()]),
            vec![r"C:\cases".to_string()]
        );
    }

    #[test]
    fn remote_only_scope_is_exclusive_and_not_a_host_folder() {
        let mark = search::REMOTE_ONLY_SCOPE;
        let joined = join_thread_scopes(&[
            mark.into(),
            r"C:\cases".into(),
            "mailfolder:受信トレイ".into(),
        ]);
        assert_eq!(joined, mark);
        assert!(
            remote_chat_prefixes(&[mark.to_string()]).is_empty(),
            "the mark must not be sent as a path prefix"
        );
        assert!(should_run_remote_sidecar(
            "local",
            false,
            None,
            &[mark.to_string()]
        ));
        assert!(!should_run_remote_sidecar(
            "local",
            true,
            None,
            &[mark.to_string()]
        ));
        assert!(!should_run_remote_sidecar(
            "local",
            false,
            Some("Aさん"),
            &[mark.to_string()]
        ));
        assert_eq!(
            resolve_scopes(Some(mark), &folders(&[r"C:\cases"]), false),
            scopes(&[mark], None),
            "a local folder from the model is outside this scope"
        );
        let line = format_thread_scope_system_line(mark).expect("line");
        assert!(line.contains("別PCの共有フォルダだけ"));
        assert!(!line.contains(mark), "do not quote the mark as a folder");
        assert!(!include_hybrid_remote_system_line("hybrid", mark));
        assert!(include_hybrid_remote_system_line("hybrid", r"C:\cases"));
        assert_eq!(
            scope_where_clause(&[mark.to_string()]),
            "（検索範囲: リモート）"
        );
        assert_eq!(
            empty_hit_subject(true, Some(REMOTE_DATE_UNSUPPORTED)),
            "索引"
        );
        assert_eq!(
            empty_hit_subject(false, Some(REMOTE_DATE_UNSUPPORTED)),
            "このPCの索引"
        );
        let schema = tools_schema(false, true, true, false).to_string();
        assert!(schema.contains("別PC共有"));
        assert!(!schema.contains("メールと送信者はこのPCだけ"));
        let usage = crate::llm::usage::usage_reference();
        assert!(usage.contains("path_prefix"));
    }

    #[test]
    fn dated_remote_without_flag_is_dropped_with_a_note() {
        assert_eq!(
            remote_date_rejection(true, false),
            Some(REMOTE_DATE_UNSUPPORTED)
        );
        assert!(remote_date_rejection(true, true).is_none());
        assert!(remote_date_rejection(false, false).is_none());
    }

    #[test]
    fn remote_hits_drop_local_paths_and_cap_at_k() {
        let local = vec![file_hit(r"C:\cases\a.txt", 9.0)];
        let mut remote_a = file_hit(r"C:\cases\a.txt", 8.0);
        remote_a.source = "remote".into();
        let mut remote_b = file_hit(r"D:\share\b.txt", 7.0);
        remote_b.source = "remote".into();
        let mut remote_b2 = file_hit(r"D:\share\b.txt", 6.0);
        remote_b2.id = r"D:\share\b.txt#2".into();
        remote_b2.source = "remote".into();
        let mut remote_c = file_hit(r"D:\share\c.txt", 5.0);
        remote_c.source = "remote".into();
        let kept = select_remote_chat_hits(&local, &[remote_a, remote_b, remote_b2, remote_c], 2);
        assert_eq!(
            kept.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![r"D:\share\b.txt#1", r"D:\share\b.txt#2"]
        );
    }

    #[test]
    fn hybrid_chat_search_keeps_local_files_on_the_precise_path() {
        let filter = prepare_chat_local_search("hybrid", search::SearchFilter::default());
        assert!(filter.file_paths.is_none());
        let remote_only = prepare_chat_local_search("remote", search::SearchFilter::default());
        assert_eq!(remote_only.file_paths.as_deref(), Some(&[][..]));
    }

    #[test]
    fn outside_folder_note_skips_remote_sources() {
        let rows = vec![
            source_row("text", r"C:\other\a.txt", 1),
            source_row("remote", r"D:\host\b.txt", 2),
            source_row("web", "https://example.com", 3),
        ];
        let note = outside_folder_note(&folders(&[r"C:\cases"]), &rows).expect("local outside");
        assert!(note.contains("[1]"), "{note}");
        assert!(!note.contains("[2]"), "{note}");
        assert!(!note.contains("[3]"), "{note}");
    }

    fn source_row(kind: &str, path: &str, cite: i64) -> LlmSourceRow {
        LlmSourceRow {
            id: format!("id{cite}"),
            thread_id: "t".into(),
            sort_order: 0,
            origin: "tool".into(),
            path: path.into(),
            title: "t".into(),
            paragraph_id: "p".into(),
            body: "b".into(),
            query: String::new(),
            created_at: 0,
            grain: "unit".into(),
            unit_body: String::new(),
            injected_user_message_id: String::new(),
            cited_assistant_message_id: String::new(),
            cite_no: cite,
            kind: kind.into(),
            stored_relpath: String::new(),
            ocr_status: String::new(),
        }
    }

    #[test]
    fn a_candidate_scan_is_not_offered_to_the_next_turn() {
        let mut candidate = source_row("text", r"C:\scans\旧.pdf", 1);
        candidate.title = "旧.pdf（OCR 1ページ目）".into();
        candidate.cited_assistant_message_id = "a1".into();
        assert!(candidate.is_candidate());
        let attached = stored_image("new", 2, "新.png", None);
        let sources = [candidate, attached];

        assert!(!thread_has_indexed_scan(&sources));
        for args in [
            json!({"focus": "金額"}),
            json!({"focus": "金額", "cite_no": 1}),
            json!({"focus": "金額", "paragraph_id": "p"}),
        ] {
            let resolved = resolve_indexed_scan_look(&sources, &args).unwrap();
            assert!(resolved.is_none(), "{args}: {resolved:?}");
        }
    }

    #[test]
    fn web_sidecar_skips_mail_listing() {
        assert!(should_run_web_sidecar(true, false, "解雇 有効性"));
        assert!(
            !should_run_web_sidecar(true, true, "Aさん"),
            "mail listing must not hit the web"
        );
        assert!(!should_run_web_sidecar(true, false, "  "));
        assert!(!should_run_web_sidecar(false, false, "解雇"));
    }

    #[test]
    fn read_unit_schema_accepts_a_citation_number() {
        let schema = tools_schema(false, false, false, false).to_string();
        assert!(schema.contains("cite_no"), "{schema}");
        assert!(schema.contains("既読"), "{schema}");
        assert!(schema.contains("articles"), "{schema}");
        assert!(schema.contains("6の2"), "{schema}");
        assert!(schema.contains("答える前に読み直す"), "{schema}");
        assert!(schema.contains("文字範囲の開始"), "{schema}");
        assert!(schema.contains("文字範囲の終了"), "{schema}");
        assert!(schema.contains("[\"integer\",\"string\"]"), "{schema}");
        assert!(schema.contains("複数単位をまとめて読める"), "{schema}");
        assert!(schema.contains("最大8件、合計24000字"), "{schema}");
        assert!(!schema.contains("1回にまとめて読む"), "{schema}");
        assert!(!schema.contains("足りなければ続けて読んでよい"), "{schema}");
        assert!(
            !schema.contains("言い換えは queries にまとめる"),
            "{schema}"
        );
        assert!(
            schema.contains("索引のヒット件数上限は全語で共有する"),
            "{schema}"
        );
        assert!(
            !schema.contains("ウェブは語ごとに集め、同じURLは除く"),
            "{schema}"
        );
        assert!(
            schema.contains("最大8件。索引のヒット件数上限は全語で共有する"),
            "{schema}"
        );
        assert!(!schema.contains("足りなければ再検索してよい"), "{schema}");
        assert!(
            !schema.contains("query だけでも従来どおり使える"),
            "{schema}"
        );
        assert!(
            schema.contains("各語は空白区切り。\\\"...\\\" で完全一致、-語 で除外。"),
            "{schema}"
        );
        assert_eq!(MAX_SEARCH_QUERIES, 8);
        assert_eq!(MAX_READ_UNITS, 8);
        assert_eq!(MAX_READ_BATCH_CHARS, 24_000);
        let hint = crate::db::LLM_REREAD_HINT;
        assert!(hint.contains("cite_no と articles"), "{hint}");
        assert!(hint.contains("cite_nos"), "{hint}");
        assert!(hint.contains("条番号ではない"), "{hint}");
        assert!(!hint.contains("まとめて読む"), "{hint}");
        assert!(schema.contains("根拠の条は articles"), "{schema}");
        assert!(schema.contains("まとめて読む出典番号"), "{schema}");
        assert!(schema.contains("条番号ではない"), "{schema}");
    }

    #[test]
    fn search_index_schema_requires_queries_and_hides_query() {
        let schema = tools_schema(false, false, false, false);
        let search = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["function"]["name"] == TOOL_SEARCH)
            .expect("search_index");
        let params = &search["function"]["parameters"];
        assert_eq!(params["required"], serde_json::json!(["queries"]));
        assert_eq!(params["properties"]["queries"]["minItems"], 1);
        assert_eq!(
            params["properties"]["queries"]["items"],
            serde_json::json!({ "type": "string", "minLength": 1 })
        );
        assert!(params["properties"].get("query").is_none(), "{params}");
        let routine = routine_tools_schema(false);
        let routine_search = routine
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["function"]["name"] == TOOL_SEARCH)
            .expect("routine search_index");
        assert_eq!(
            routine_search["function"]["parameters"]["required"],
            serde_json::json!(["queries"])
        );
        assert!(
            routine_search["function"]["parameters"]["properties"]
                .get("query")
                .is_none(),
            "{routine_search}"
        );
    }

    #[test]
    fn rejected_read_unit_calls_count_as_zero_units() {
        for arguments in [
            "{}",
            "",
            "null",
            r#"{"cite_no":0}"#,
            r#"{"cite_no":-1}"#,
            r#"{"paragraph_id":""}"#,
            r#"{"cite_nos":[]}"#,
            r#"{"cite_nos":"1"}"#,
            r#"{"paragraph_ids":"p1"}"#,
            r#"{"articles":[6,7]}"#,
            r#"{"cite_no":1,"articles":"3,5"}"#,
            r#"{"cite_no":1,"articles":["解除"]}"#,
            r#"{"cite_no":1,"start":"abc"}"#,
            r#"{"cite_no":1,"start":20,"end":5}"#,
        ] {
            assert_eq!(metrics_read_unit_count(arguments), 0, "{arguments}");
        }
        assert_eq!(metrics_read_unit_count(r#"{"cite_no":1}"#), 1);
        assert_eq!(
            metrics_read_unit_count(r#"{"cite_no":1,"articles":[6,7]}"#),
            1
        );
        assert_eq!(
            metrics_read_unit_count(r#"{"cite_no":1,"start":1,"end":4}"#),
            1
        );
        let huge = i64::MAX;
        assert_eq!(
            metrics_read_unit_count(&format!(r#"{{"cite_no":1,"start":1,"end":{huge}}}"#)),
            1
        );
        assert_eq!(
            metrics_read_unit_count(&format!(r#"{{"cite_no":1,"start":{huge},"end":1}}"#)),
            0
        );
        assert_eq!(
            metrics_read_unit_count(&format!(r#"{{"cite_no":1,"start":{huge}}}"#)),
            1
        );
        assert_eq!(metrics_read_unit_count(r#"{"paragraph_id":"p1"}"#), 1);
        assert_eq!(
            metrics_read_unit_count(r#"{"cite_nos":[1,2],"paragraph_ids":["p3"]}"#),
            3
        );
        let nine: Vec<i64> = (1..=9).collect();
        assert_eq!(
            metrics_read_unit_count(&serde_json::json!({ "cite_nos": nine }).to_string()),
            MAX_READ_UNITS as u32
        );
        assert_eq!(metrics_search_query_count("{}"), 0);
        assert_eq!(metrics_search_query_count(""), 0);
        assert_eq!(
            metrics_search_query_count(r#"{"queries":"AlphaOnlyTerm"}"#),
            1
        );
        assert_eq!(
            metrics_search_query_count(r#"{"query":["AlphaOnlyTerm","BetaOnlyTerm"]}"#),
            2
        );
    }

    #[test]
    fn read_saved_cite_returns_the_stored_body_and_does_not_move_the_counter() {
        let dir = std::env::temp_dir().join(format!("argos-cite-read-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        let thread = db.create_llm_thread("t", true).unwrap();
        let (row, _) = db
            .insert_llm_source(
                &thread.id,
                "attach",
                r"C:\law\民法.txt",
                "民法.txt",
                r"C:\law\民法.txt#4",
                "第一条の原文",
                "",
            )
            .unwrap();
        let before = db.llm_cite_counter(&thread.id).unwrap();
        assert!(row.cite_no > 0);
        let exec = read_saved_cite(&db, &thread.id, row.cite_no);
        assert!(exec.content.contains("第一条の原文"), "{}", exec.content);
        assert!(
            exec.content.contains(&format!("[{}]", row.cite_no)),
            "{}",
            exec.content
        );
        assert_eq!(exec.consumed, vec![(row.id.clone(), row.cite_no)]);
        assert_eq!(db.llm_cite_counter(&thread.id).unwrap(), before);
        let again = read_saved_cite(&db, &thread.id, row.cite_no);
        assert_eq!(again.content, exec.content);
        assert_eq!(db.llm_cite_counter(&thread.id).unwrap(), before);
        let missing = read_saved_cite(&db, &thread.id, row.cite_no + 50);
        assert!(
            missing.content.contains("ありません"),
            "{}",
            missing.content
        );
        assert!(missing.consumed.is_empty());
        assert_eq!(db.llm_cite_counter(&thread.id).unwrap(), before);
        let user = db.insert_llm_message(&thread.id, "user", "最初").unwrap();
        let assistant = db
            .insert_llm_message(&thread.id, "assistant", "答え [1]")
            .unwrap();
        db.consume_llm_sources(&[(row.id.clone(), row.cite_no)], &user.id, &assistant.id)
            .unwrap();
        let reread = read_saved_cite(&db, &thread.id, row.cite_no);
        assert!(reread.consumed.is_empty(), "{:?}", reread.consumed);
        let later = db
            .insert_llm_message(&thread.id, "user", "もう一度")
            .unwrap();
        let later_answer = db
            .insert_llm_message(&thread.id, "assistant", "再掲")
            .unwrap();
        db.consume_llm_sources(
            &[(row.id.clone(), row.cite_no)],
            &later.id,
            &later_answer.id,
        )
        .unwrap();
        let owned = db
            .list_llm_sources(&thread.id)
            .unwrap()
            .into_iter()
            .find(|source| source.id == row.id)
            .unwrap();
        assert_eq!(owned.injected_user_message_id, user.id);
        assert_eq!(owned.cited_assistant_message_id, assistant.id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_db(name: &str) -> (std::path::PathBuf, crate::db::Db, crate::db::LlmThreadRow) {
        let dir = std::env::temp_dir().join(format!("argos-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("argos.db")).unwrap();
        let thread = db.create_llm_thread("t", true).unwrap();
        (dir, db, thread)
    }

    fn attach_text(db: &crate::db::Db, thread_id: &str, body: &str) -> crate::db::LlmSourceRow {
        db.insert_llm_source_full(
            thread_id,
            "attach",
            r"C:\docs\契約書.txt",
            "契約書.txt",
            "",
            body,
            "",
            "file",
            "text",
            "",
            "",
            None,
        )
        .unwrap()
        .0
    }

    const CONTRACT: &str = "\
前文。第3条の規定は前文の中にある。

第6条（解除）
甲は、乙が義務に違反したときは解除できる。

第6条の2（中途解約）
甲は30日前に通知して解約できる。

第7条（準拠法）
日本法による。
";

    #[test]
    fn read_unit_returns_requested_articles_verbatim_and_lists_missing_ones() {
        let (dir, db, thread) = temp_db("articles");
        let row = attach_text(&db, &thread.id, CONTRACT);
        let whole = read_saved_selection(&db, &thread.id, row.cite_no, &json!({}));
        assert!(whole.content.contains("前文。"));
        assert!(whole.content.contains("日本法による。"));
        assert!(whole.content.contains("30日前に通知して解約できる。"));

        let spans = crate::llm::articles::article_spans(CONTRACT.trim());
        let article6 = spans
            .iter()
            .find(|span| span.no.main == 6 && span.no.branch.is_none())
            .unwrap();
        let both = read_saved_selection(&db, &thread.id, row.cite_no, &json!({"articles": [6, 7]}));
        assert!(both.content.contains(&article6.text), "{}", both.content);
        assert!(both.content.contains("日本法による。"), "{}", both.content);
        assert!(!both.content.contains("30日前"), "{}", both.content);
        assert!(!both.content.contains("前文。"), "{}", both.content);
        assert!(
            both.content.contains(&format!("[{}]", row.cite_no)),
            "{}",
            both.content
        );
        assert_eq!(both.consumed, vec![(row.id.clone(), row.cite_no)]);

        let branch = read_saved_selection(
            &db,
            &thread.id,
            row.cite_no,
            &json!({"articles": ["6の2", "第六条の二"]}),
        );
        assert!(
            branch.content.contains("甲は30日前に通知して解約できる。"),
            "{}",
            branch.content
        );
        assert!(!branch.content.contains("解除できる"), "{}", branch.content);

        let missing = read_saved_selection(&db, &thread.id, row.cite_no, &json!({"articles": [9]}));
        assert!(
            missing.content.contains("第9条はありません"),
            "{}",
            missing.content
        );
        assert!(
            missing
                .content
                .contains("ある条番号: 第6条、第6条の2、第7条。"),
            "{}",
            missing.content
        );
        assert!(
            !missing.content.contains("解除できる"),
            "{}",
            missing.content
        );

        let partial =
            read_saved_selection(&db, &thread.id, row.cite_no, &json!({"articles": [6, 99]}));
        assert!(
            partial.content.contains("第99条はありません"),
            "{}",
            partial.content
        );
        assert!(
            partial.content.contains(&article6.text),
            "{}",
            partial.content
        );
        assert!(!partial.content.contains("30日前"), "{}", partial.content);

        let bad =
            read_saved_selection(&db, &thread.id, row.cite_no, &json!({"articles": ["解除"]}));
        assert!(
            bad.content.contains("条番号として読めません"),
            "{}",
            bad.content
        );
        assert!(bad.consumed.is_empty(), "{:?}", bad.consumed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn several_articles_are_read_with_cite_no_and_articles() {
        let dir = test_dir("article-args");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("t", true).unwrap();
        let row = attach_text(&state.db, &thread.id, CONTRACT);
        assert_eq!(row.cite_no, 1);

        let guided = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            r#"{"cite_no":1,"articles":[6,7]}"#,
        );
        assert!(guided.contains("解除できる"), "{guided}");
        assert!(guided.contains("日本法による。"), "{guided}");
        assert!(!guided.contains("30日前"), "{guided}");
        assert!(!guided.contains("前文。"), "{guided}");

        let as_citations = run_named_tool(&state, &thread.id, TOOL_READ, r#"{"cite_nos":[6,7]}"#);
        assert!(!as_citations.contains("解除できる"), "{as_citations}");
        assert!(!as_citations.contains("日本法による。"), "{as_citations}");

        let batch_ignores_articles = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            r#"{"cite_nos":[1],"articles":[6,7]}"#,
        );
        assert!(
            batch_ignores_articles.contains("前文。"),
            "{batch_ignores_articles}"
        );
        assert!(
            batch_ignores_articles.contains("30日前"),
            "{batch_ignores_articles}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn huge_read_unit_end_still_reads_and_counts_as_one() {
        let dir = test_dir("huge-end");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("t", true).unwrap();
        let memo = "これは条立てではないメモです。日付は令和2年。";
        let row = attach_text(&state.db, &thread.id, memo);
        let args = format!(
            r#"{{"cite_no":{},"start":1,"end":{}}}"#,
            row.cite_no,
            i64::MAX
        );
        assert_eq!(metrics_read_unit_count(&args), 1);
        let read = run_named_tool(&state, &thread.id, TOOL_READ, &args);
        assert!(read.contains(memo), "{read}");
        assert!(!read.contains("end は start 以上"), "{read}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn read_unit_reads_a_character_range_when_the_document_has_no_articles() {
        let (dir, db, thread) = temp_db("range");
        let memo = "これは条立てではないメモです。日付は令和2年。";
        let row = attach_text(&db, &thread.id, memo);
        let no_articles =
            read_saved_selection(&db, &thread.id, row.cite_no, &json!({"articles": [1]}));
        assert!(
            no_articles.content.contains("条の見出し"),
            "{}",
            no_articles.content
        );
        assert!(
            no_articles.content.contains("start と end"),
            "{}",
            no_articles.content
        );
        assert!(
            no_articles
                .content
                .contains(&format!("全{}文字", memo.chars().count())),
            "{}",
            no_articles.content
        );
        assert!(
            !no_articles.content.contains("令和2年"),
            "{}",
            no_articles.content
        );

        let range =
            read_saved_selection(&db, &thread.id, row.cite_no, &json!({"start": 1, "end": 4}));
        assert!(range.content.contains("これは条"), "{}", range.content);
        assert!(!range.content.contains("立てではない"), "{}", range.content);
        assert!(
            range.content.contains("1文字目から4文字目"),
            "{}",
            range.content
        );

        let tail = read_saved_selection(&db, &thread.id, row.cite_no, &json!({"start": 5}));
        assert!(
            tail.content.contains("立てではないメモです。"),
            "{}",
            tail.content
        );
        assert!(!tail.content.contains("これは条"), "{}", tail.content);

        let clamped = read_saved_selection(
            &db,
            &thread.id,
            row.cite_no,
            &json!({"start": 1, "end": 1000}),
        );
        assert!(clamped.content.contains(memo), "{}", clamped.content);
        assert!(
            clamped
                .content
                .contains(&format!("全{}文字", memo.chars().count())),
            "{}",
            clamped.content
        );
        assert!(
            !clamped.content.contains("1000文字目"),
            "{}",
            clamped.content
        );

        let backwards =
            read_saved_selection(&db, &thread.id, row.cite_no, &json!({"start": 4, "end": 2}));
        assert!(
            backwards.content.contains("end は start 以上"),
            "{}",
            backwards.content
        );
        let past = read_saved_selection(&db, &thread.id, row.cite_no, &json!({"start": 80}));
        assert!(past.content.contains("文書の長さ"), "{}", past.content);
        assert!(past
            .content
            .contains(&format!("{}文字", memo.chars().count())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_attachment_keeps_the_full_text_so_a_later_article_can_be_reread() {
        let (dir, db, thread) = temp_db("trunc");
        let mut body = String::from("第1条（目的）\n");
        body.push_str(&"甲".repeat(12_000));
        body.push_str("\n\n");
        for n in 2..=8 {
            body.push_str(&format!(
                "第{n}条（第{n}条の見出し）\n第{n}条だけの固有文言。\n\n"
            ));
        }
        let row = attach_text(&db, &thread.id, &body);
        let history = vec![crate::db::LlmMessageRow {
            id: "u1".into(),
            thread_id: thread.id.clone(),
            role: "user".into(),
            content: "第8条の解除事由は何ですか。".into(),
            created_at: 0,
            reasoning: String::new(),
            tool_calls: String::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            kind: String::new(),
            original_content: String::new(),
            script_fix: String::new(),
            elapsed_ms: 0,
            generated_tokens: 0,
            tokens_estimated: false,
            decode_ms: None,
            carries_summary: false,
        }];
        let (turns, stats) = crate::llm::context::assemble_turns(
            "役割",
            std::slice::from_ref(&row),
            &history,
            1_000,
        );
        assert!(stats.truncated);
        assert!(!stats.question_exceeds);
        let user = turns.iter().find(|turn| turn.role == "user").unwrap();
        assert!(
            user.content.contains("文字のみ") && user.content.contains("続きは start="),
            "{}",
            user.content
        );
        assert!(
            user.content
                .contains(&format!("全{}文字", body.trim().chars().count())),
            "{}",
            user.content
        );
        assert!(user.content.contains("第1条"), "{}", user.content);
        assert!(!user.content.contains("第8条だけの固有文言"));
        let stored = db
            .list_llm_sources(&thread.id)
            .unwrap()
            .into_iter()
            .find(|source| source.id == row.id)
            .unwrap();
        assert_eq!(stored.body, body, "the stored copy stays the full text");
        let reread = read_saved_selection(&db, &thread.id, row.cite_no, &json!({"articles": [8]}));
        assert!(
            reread
                .content
                .contains("第8条（第8条の見出し）\n第8条だけの固有文言。"),
            "{}",
            reread.content
        );
        assert!(
            !reread.content.contains("第7条だけの固有文言"),
            "{}",
            reread.content
        );
        assert!(!reread.content.contains(&"甲".repeat(12_000)));
        let whole = read_saved_cite(&db, &thread.id, row.cite_no);
        assert!(whole.content.contains("第8条だけの固有文言"));
        assert!(whole.content.contains(&"甲".repeat(100)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_placeholders_still_read_the_paragraph_and_zero_start_is_the_whole_text() {
        for args in [
            json!({"paragraph_id": "unit-9", "articles": null}),
            json!({"paragraph_id": "unit-9", "articles": []}),
            json!({"paragraph_id": "unit-9", "start": 0}),
            json!({"paragraph_id": "unit-9", "end": 0}),
            json!({"paragraph_id": "unit-9", "articles": [0], "start": null, "end": 0}),
        ] {
            match route_read_unit(&args) {
                ReadRoute::Paragraph(id) => assert_eq!(id, "unit-9"),
                other => panic!("paragraph read was refused: {args} -> {other:?}"),
            }
        }
        assert!(matches!(
            route_read_unit(&json!({"articles": [6]})),
            ReadRoute::NeedCite
        ));
        assert!(matches!(
            route_read_unit(&json!({"cite_no": 3, "start": 0})),
            ReadRoute::Saved(3)
        ));

        let (dir, db, thread) = temp_db("zero-start");
        let row = attach_text(&db, &thread.id, CONTRACT);
        let whole = read_saved_selection(
            &db,
            &thread.id,
            row.cite_no,
            &json!({"start": 0, "end": 0, "articles": []}),
        );
        assert!(whole.content.contains("前文。"), "{}", whole.content);
        assert!(
            whole.content.contains("日本法による。"),
            "{}",
            whole.content
        );
        assert!(!whole.content.contains("1 以上"), "{}", whole.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn range_cap_reports_the_delivered_end_and_the_next_start() {
        let (dir, db, thread) = temp_db("cap");
        let body = "あ".repeat(READ_BODY_CAP + 500);
        let row = attach_text(&db, &thread.id, &body);
        let exec = read_saved_selection(
            &db,
            &thread.id,
            row.cite_no,
            &json!({"start": 1, "end": 100_000}),
        );
        let delivered = READ_BODY_CAP;
        assert!(
            exec.content
                .contains(&format!("1文字目から{delivered}文字目")),
            "{}",
            exec.content
        );
        assert!(
            exec.content
                .contains(&format!("続きは start={}", delivered + 1)),
            "{}",
            exec.content
        );
        assert!(
            exec.content
                .contains(&format!("全{}文字", body.chars().count())),
            "{}",
            exec.content
        );
        assert_eq!(
            exec.content.matches('あ').count(),
            delivered,
            "{}",
            exec.content.chars().take(80).collect::<String>()
        );
        let trimmed = crate::llm::context::fit_tool_text(exec.content.clone(), 200, 0);
        assert!(trimmed.contains("続きは start="), "{trimmed}");
        let claimed = claimed_span(&trimmed);
        let a_count = trimmed.matches('あ').count();
        assert_eq!(
            claimed, a_count,
            "claim {claimed} vs delivered {a_count}: {trimmed}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn claimed_span(text: &str) -> usize {
        let line = text
            .lines()
            .find(|line| line.contains("文字目から"))
            .unwrap();
        let start: usize = line
            .split("文字目から")
            .next()
            .unwrap()
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let end: usize = line
            .split("文字目から")
            .nth(1)
            .unwrap()
            .split("文字目")
            .next()
            .unwrap()
            .parse()
            .unwrap();
        end - start + 1
    }

    #[test]
    fn multi_article_read_does_not_claim_a_cut_off_article() {
        let (dir, db, thread) = temp_db("multi");
        let mut body = String::new();
        for n in 1..=3 {
            body.push_str(&format!("第{n}条（条）\n"));
            body.push_str(&format!("UNIQUE{n}"));
            body.push_str(&"文".repeat(4_000));
            body.push_str("\n\n");
        }
        let row = attach_text(&db, &thread.id, &body);
        let exec = read_saved_selection(
            &db,
            &thread.id,
            row.cite_no,
            &json!({"articles": [1, 2, 3]}),
        );
        assert!(exec.content.contains("UNIQUE1"), "{}", exec.content);
        assert!(exec.content.contains("続きは start="), "{}", exec.content);
        assert!(!exec.content.contains("UNIQUE3"), "{}", exec.content);
        let trimmed = crate::llm::context::fit_tool_text(exec.content, 90, 0);
        assert!(
            !trimmed
                .lines()
                .any(|line| line.starts_with("［再読］第3条")),
            "{trimmed}"
        );
        assert!(!trimmed.contains("UNIQUE3"), "{trimmed}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_page_range_uses_the_page_headings_the_prompt_shows() {
        let (dir, db, thread) = temp_db("pages");
        let path = r"C:\docs\scan.pdf";
        let _first = db
            .insert_llm_source_full(
                &thread.id,
                "attach",
                path,
                "scan.pdf",
                "pdf-page:1",
                "甲ページ本文",
                "",
                "file",
                "image",
                "",
                "",
                None,
            )
            .unwrap()
            .0;
        let second = db
            .insert_llm_source_full(
                &thread.id,
                "attach",
                path,
                "scan.pdf",
                "pdf-page:2",
                "乙ページ本文",
                "",
                "file",
                "image",
                "",
                "",
                None,
            )
            .unwrap()
            .0;
        let rows = db
            .list_llm_sources_by_cite(&thread.id, second.cite_no)
            .unwrap();
        assert!(rows.len() >= 2, "pages share a cite: {rows:?}");
        let visible =
            crate::llm::transcript::transcript_body(&rows.iter().collect::<Vec<_>>(), true);
        assert!(visible.contains("## 1ページ目"), "{visible}");
        assert!(visible.contains("## 2ページ目"), "{visible}");
        let start = visible.chars().position(|c| c == '乙').unwrap() + 1;
        let exec = read_saved_selection(
            &db,
            &thread.id,
            second.cite_no,
            &json!({"start": start, "end": start + 2}),
        );
        assert!(exec.content.contains("乙ペ"), "{}", exec.content);
        assert!(
            exec.content.contains("ページ見出しを含む"),
            "{}",
            exec.content
        );
        let joined = format!("{}\n\n{}", "甲ページ本文", "乙ページ本文");
        let wrong: String = joined.chars().skip(start - 1).take(3).collect();
        assert_ne!(wrong, "乙ペ", "the no-heading join must not be the index");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refit_of_a_full_article_header_keeps_a_reread_line_at_a_tight_budget() {
        let body = "あ".repeat(2_550);
        let preamble = "【出典】\n[1] 契約.txt — C:\\docs\\契約.txt\n";
        let text = format!("{preamble}［再読］第1条。1文字目から2550文字目。全2550文字\n{body}\n");
        let budget = preamble.chars().count() + 36;
        let out = refit_reread_text(&text, budget).expect("refit");
        assert!(
            out.contains("［再読］") || out.contains("続きは start="),
            "{out}"
        );
        assert!(!out.contains("1文字目から0文字目"), "{out}");
        assert!(!out.contains(&"あ".repeat(2_550)), "{out}");
        let partial = format!(
            "{preamble}［再読］第1条の先頭。1文字目から10文字目。全2550文字。続きは start=11\n{}\n",
            "あ".repeat(10)
        );
        let again = refit_reread_text(&partial, budget).expect("refit partial header");
        assert!(
            again.contains("［再読］") || again.contains("続きは start="),
            "{again}"
        );
        assert!(!again.contains("1文字目から0文字目"), "{again}");
    }

    #[test]
    fn shortened_ocr_page_notice_start_reaches_the_later_page() {
        let (dir, db, thread) = temp_db("ocr-cut");
        let path = r"C:\docs\scan.pdf";
        let page1 = "甲".repeat(2_400);
        let marker = "乙PAGE_MARKER";
        db.insert_llm_source_full(
            &thread.id,
            "attach",
            path,
            "scan.pdf",
            "pdf-page:1",
            &page1,
            "",
            "file",
            "image",
            "",
            "",
            None,
        )
        .unwrap();
        let second = db
            .insert_llm_source_full(
                &thread.id,
                "attach",
                path,
                "scan.pdf",
                "pdf-page:2",
                marker,
                "",
                "file",
                "image",
                "",
                "",
                None,
            )
            .unwrap()
            .0;
        let rows = db
            .list_llm_sources_by_cite(&thread.id, second.cite_no)
            .unwrap();
        assert!(rows.len() >= 2, "{rows:?}");
        let history = vec![crate::db::LlmMessageRow {
            id: "u1".into(),
            thread_id: thread.id.clone(),
            role: "user".into(),
            content: "読んで".into(),
            created_at: 0,
            reasoning: String::new(),
            tool_calls: String::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            kind: String::new(),
            original_content: String::new(),
            script_fix: String::new(),
            elapsed_ms: 0,
            generated_tokens: 0,
            tokens_estimated: false,
            decode_ms: None,
            carries_summary: false,
        }];
        let mut saw = false;
        for budget in [500usize, 700, 900, 1_100, 1_400] {
            let (turns, _) = crate::llm::context::assemble_turns("役割", &rows, &history, budget);
            let user = turns.iter().find(|turn| turn.role == "user").unwrap();
            if user.content.contains(&page1) {
                continue;
            }
            let Some(start) = notice_start(&user.content) else {
                continue;
            };
            saw = true;
            let exec = read_saved_selection(
                &db,
                &thread.id,
                second.cite_no,
                &json!({"start": start, "end": start + 4_000}),
            );
            assert!(
                exec.content.contains(marker),
                "budget {budget} start={start} missed the marker: {}",
                exec.content.chars().take(240).collect::<String>()
            );
        }
        assert!(
            saw,
            "no budget shortened page 1 while hiding the page 2 marker"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn notice_start(text: &str) -> Option<i64> {
        let line = text.lines().find(|line| line.contains("続きは start="))?;
        let digits: String = line
            .split("続きは start=")
            .nth(1)?
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        digits.parse().ok()
    }

    #[test]
    fn multi_article_refit_rewrites_a_trimmed_header_and_keeps_the_next_notice_on_its_own_line() {
        for labels in [
            vec!["第2条", "第3条", "第5条"],
            vec!["第6条", "第7条"],
            vec!["第1条", "第1条（別紙1）"],
        ] {
            let mut blocks = String::from("【出典】\n[1] 契約.txt — C:\\docs\\契約.txt\n");
            let mut start = 1usize;
            for label in &labels {
                let body = format!("{}END{label}", "あ".repeat(72));
                let n = body.chars().count();
                let end = start + n - 1;
                blocks.push_str(&format!(
                    "［再読］{label}。{start}文字目から{end}文字目。全{n}文字\n{body}\n"
                ));
                start = end + 1;
            }
            // The first article ends at its trailing newline. Cut 8 characters into the next notice.
            let first_article_end = blocks.match_indices("［再読］").nth(1).map(|(i, _)| i);
            let cut_at = match first_article_end {
                Some(next) => blocks[..next].chars().count(),
                None => blocks.chars().count(),
            };
            for extra in [8usize, 0] {
                let budget = cut_at + extra;
                let out = refit_reread_text(&blocks, budget).expect("refit");
                assert!(
                    out.contains("続きは start="),
                    "{labels:?} +{extra} dropped the overflow without a continuation: {out}"
                );
                assert_reread_claims_are_honest(&out, &format!("{labels:?} +{extra}"));
            }
            if labels.len() >= 3 {
                let third = blocks
                    .match_indices("［再読］")
                    .nth(2)
                    .map(|(i, _)| i)
                    .unwrap();
                let budget = blocks[..third].chars().count() + 8;
                let out = refit_reread_text(&blocks, budget).expect("refit third");
                assert_reread_claims_are_honest(&out, &format!("{labels:?} third"));
            }
        }
    }

    fn assert_reread_claims_are_honest(text: &str, what: &str) {
        let mut rest = text;
        while let Some(pos) = rest.find("［再読］") {
            if pos > 0 {
                assert!(
                    rest[..pos].ends_with('\n'),
                    "{what} glued a notice onto the body: {text}"
                );
            }
            rest = &rest[pos + "［再読］".len()..];
        }
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            if !lines[i].starts_with("［再読］") {
                i += 1;
                continue;
            }
            let header = lines[i];
            let mut body = String::new();
            let mut j = i + 1;
            while j < lines.len() && !lines[j].starts_with("［再読］") {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(lines[j]);
                j += 1;
            }
            if let Some((start, end)) = claimed_range(header) {
                let delivered = body.chars().count();
                assert_eq!(
                    delivered,
                    end - start + 1,
                    "{what} header claims {start}..={end} but body is {delivered}: {header}"
                );
                if !header.contains("続きは") {
                    assert!(
                        header.contains(&format!("全{delivered}文字")),
                        "{what} full claim does not match the body: {header}"
                    );
                }
            } else {
                assert!(
                    header.contains("続きは start="),
                    "{what} empty section has neither a range nor 続きは: {header}"
                );
            }
            i = j;
        }
    }

    fn claimed_range(header: &str) -> Option<(usize, usize)> {
        let (start_s, rest) = header.split_once("文字目から")?;
        let start: usize = start_s
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()?;
        let end: usize = rest.split("文字目").next()?.parse().ok()?;
        Some((start, end))
    }

    #[test]
    fn one_page_scan_start_does_not_skip_the_heading_that_is_not_shown() {
        let (dir, db, thread) = temp_db("one-page");
        let page = format!("{}MARK{}", "甲".repeat(400), "甲".repeat(2_000));
        let row = db
            .insert_llm_source_full(
                &thread.id,
                "attach",
                r"C:\docs\one.pdf",
                "one.pdf",
                "pdf-page:1",
                &page,
                "",
                "file",
                "image",
                "",
                "",
                None,
            )
            .unwrap()
            .0;
        let history = vec![crate::db::LlmMessageRow {
            id: "u1".into(),
            thread_id: thread.id.clone(),
            role: "user".into(),
            content: "読んで".into(),
            created_at: 0,
            reasoning: String::new(),
            tool_calls: String::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            kind: String::new(),
            original_content: String::new(),
            script_fix: String::new(),
            elapsed_ms: 0,
            generated_tokens: 0,
            tokens_estimated: false,
            decode_ms: None,
            carries_summary: false,
        }];
        let mut saw = false;
        for budget in [200usize, 300, 400, 600, 800, 1_000, 1_400] {
            let (turns, _) =
                crate::llm::context::assemble_turns("役割", &[row.clone()], &history, budget);
            let user = turns.iter().find(|turn| turn.role == "user").unwrap();
            if user.content.contains("MARK") || !user.content.contains("このページは先頭") {
                continue;
            }
            let start = notice_start(&user.content).expect("start");
            let shown = shown_page_chars(&user.content).expect("shown");
            assert_eq!(
                start as usize,
                shown + 1,
                "budget {budget} advertised start={start} shown={shown}: {}",
                user.content.chars().rev().take(80).collect::<String>()
            );
            assert!(
                user.content
                    .contains(&format!("書き起こし全{}文字", page.chars().count())),
                "{}",
                user.content
            );
            saw = true;
            let exec = read_saved_selection(
                &db,
                &thread.id,
                row.cite_no,
                &json!({"start": start, "end": start + 20}),
            );
            let expect: String = page.chars().skip(shown).take(8).collect();
            assert!(
                exec.content.contains(&expect),
                "start={start} expected {expect}: {}",
                exec.content.chars().take(180).collect::<String>()
            );
        }
        assert!(saw, "no budget shortened the single page");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_sibling_page_keeps_the_read_index_on_the_stored_transcript() {
        let glyphs: Vec<char> =
            "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめも"
                .chars()
                .collect();
        let page: String = (0..2_400).map(|i| glyphs[i % glyphs.len()]).collect();
        for status in ["error", ""] {
            let (dir, db, thread) = temp_db(&format!("sib-{status}"));
            let path = r"C:\docs\scan.pdf";
            let filled = insert_page(&db, &thread.id, path, 1, &page, "");
            insert_page(&db, &thread.id, path, 2, "", status);
            assert_page_cut_matches_stored(&db, &thread.id, &filled, &page, &[400, 800, 1_200]);
            let _ = std::fs::remove_dir_all(&dir);
        }
        let (dir, db, thread) = temp_db("page10");
        let path = r"C:\docs\scan.pdf";
        insert_page(&db, &thread.id, path, 1, "", "error");
        let filled = insert_page(&db, &thread.id, path, 10, &page, "");
        assert_page_cut_matches_stored(&db, &thread.id, &filled, &page, &[400, 800, 1_200]);
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, db, thread) = temp_db("between");
        let path = r"C:\docs\scan.pdf";
        let page1 = "甲".repeat(2_400);
        insert_page(&db, &thread.id, path, 1, &page1, "");
        insert_page(&db, &thread.id, path, 2, "", "error");
        let third = insert_page(&db, &thread.id, path, 3, "乙PAGE_MARKER", "");
        let rows = db
            .list_llm_sources_by_cite(&thread.id, third.cite_no)
            .unwrap();
        let history = vec![user_msg(&thread.id)];
        let mut saw = false;
        for budget in [500usize, 900, 1_400] {
            let (turns, _) = crate::llm::context::assemble_turns("役割", &rows, &history, budget);
            let user = turns.iter().find(|turn| turn.role == "user").unwrap();
            if user.content.contains(&page1) {
                continue;
            }
            let Some(start) = notice_start(&user.content) else {
                continue;
            };
            saw = true;
            let exec = read_saved_selection(
                &db,
                &thread.id,
                third.cite_no,
                &json!({"start": start, "end": start + 4_000}),
            );
            assert!(
                exec.content.contains("乙PAGE_MARKER"),
                "budget {budget} start={start} missed the later page: {}",
                exec.content.chars().take(180).collect::<String>()
            );
        }
        assert!(saw, "no budget shortened page 1 around the empty page");
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, db, thread) = temp_db("p10p11");
        let path = r"C:\docs\ten.pdf";
        let page10 = "甲".repeat(2_400);
        insert_page(&db, &thread.id, path, 10, &page10, "");
        let eleventh = insert_page(&db, &thread.id, path, 11, "乙PAGE_MARKER", "");
        let rows = db
            .list_llm_sources_by_cite(&thread.id, eleventh.cite_no)
            .unwrap();
        let history = vec![user_msg(&thread.id)];
        let mut saw = false;
        for budget in [500usize, 900, 1_400] {
            let (turns, _) = crate::llm::context::assemble_turns("役割", &rows, &history, budget);
            let user = turns.iter().find(|turn| turn.role == "user").unwrap();
            if user.content.contains(&page10) {
                continue;
            }
            let Some(start) = notice_start(&user.content) else {
                continue;
            };
            saw = true;
            let exec = read_saved_selection(
                &db,
                &thread.id,
                eleventh.cite_no,
                &json!({"start": start, "end": start + 4_000}),
            );
            assert!(
                exec.content.contains("乙PAGE_MARKER"),
                "budget {budget} start={start} missed page 11: {}",
                exec.content.chars().take(180).collect::<String>()
            );
        }
        assert!(saw, "no budget shortened page 10");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn insert_page(
        db: &crate::db::Db,
        thread_id: &str,
        path: &str,
        page: u32,
        body: &str,
        ocr_status: &str,
    ) -> crate::db::LlmSourceRow {
        db.insert_llm_source_full(
            thread_id,
            "attach",
            path,
            "scan.pdf",
            &format!("pdf-page:{page}"),
            body,
            "",
            "file",
            "image",
            "",
            ocr_status,
            None,
        )
        .unwrap()
        .0
    }

    fn user_msg(thread_id: &str) -> crate::db::LlmMessageRow {
        crate::db::LlmMessageRow {
            id: "u1".into(),
            thread_id: thread_id.into(),
            role: "user".into(),
            content: "読んで".into(),
            created_at: 0,
            reasoning: String::new(),
            tool_calls: String::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            kind: String::new(),
            original_content: String::new(),
            script_fix: String::new(),
            elapsed_ms: 0,
            generated_tokens: 0,
            tokens_estimated: false,
            decode_ms: None,
            carries_summary: false,
        }
    }

    fn assert_page_cut_matches_stored(
        db: &crate::db::Db,
        thread_id: &str,
        filled: &crate::db::LlmSourceRow,
        page: &str,
        budgets: &[usize],
    ) {
        let rows = db
            .list_llm_sources_by_cite(thread_id, filled.cite_no)
            .unwrap();
        let stored = saved_visible_text(&rows);
        let history = vec![user_msg(thread_id)];
        let mut saw = false;
        for budget in budgets {
            let (turns, _) = crate::llm::context::assemble_turns("役割", &rows, &history, *budget);
            let user = turns.iter().find(|turn| turn.role == "user").unwrap();
            if !user.content.contains("このページは先頭") {
                continue;
            }
            let start = notice_start(&user.content).expect("start");
            let shown = shown_page_chars(&user.content).expect("shown");
            let from_stored: String = stored.chars().skip(start as usize - 1).take(8).collect();
            let from_page: String = page.chars().skip(shown).take(8).collect();
            assert_eq!(
                from_stored,
                from_page,
                "budget {budget} start={start} shown={shown} stored={}",
                stored.chars().take(24).collect::<String>()
            );
            assert!(
                user.content
                    .contains(&format!("書き起こし全{}文字", stored.chars().count())),
                "{}",
                user.content
            );
            saw = true;
            let exec = read_saved_selection(
                db,
                thread_id,
                filled.cite_no,
                &json!({"start": start, "end": start + 20}),
            );
            assert!(
                exec.content.contains(&from_page),
                "start={start} expected {from_page}: {}",
                exec.content.chars().take(180).collect::<String>()
            );
        }
        assert!(saw, "no budget shortened the surviving page");
    }

    fn shown_page_chars(text: &str) -> Option<usize> {
        let line = text
            .lines()
            .find(|line| line.contains("このページは先頭"))?;
        let digits: String = line
            .split("このページは先頭")
            .nth(1)?
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        digits.parse().ok()
    }

    #[test]
    fn read_only_tools_may_run_in_parallel_in_model_order() {
        assert!(tool_may_run_in_parallel(TOOL_LAW));
        assert!(tool_may_run_in_parallel(TOOL_READ));
        assert!(tool_may_run_in_parallel(TOOL_READ_NOTE));
        assert!(tool_may_run_in_parallel(TOOL_SEARCH));
        assert!(tool_may_run_in_parallel(TOOL_SEARCH_WEB));
        assert!(!tool_may_run_in_parallel(TOOL_WRITE_NOTE));
        assert!(!tool_may_run_in_parallel(TOOL_LOOK_IMAGE));
        assert!(!tool_may_run_in_parallel(TOOL_EDIT_OFFICE));
    }

    #[test]
    fn arg_i64_reads_numbers_and_numeric_strings() {
        assert_eq!(arg_i64(Some(&json!(12))), Some(12));
        assert_eq!(arg_i64(Some(&json!("12"))), Some(12));
        assert_eq!(arg_i64(Some(&json!("no"))), None);
        assert_eq!(arg_i64(None), None);
    }

    #[test]
    fn look_image_stays_in_the_schema_for_kv_prefix_stability() {
        let schema = tools_schema(false, false, false, false);
        let offered = schema.to_string();
        assert!(offered.contains(TOOL_LOOK_IMAGE), "{offered}");
        assert!(offered.contains("focus"), "{offered}");
        assert_eq!(
            tools_schema(false, false, false, false),
            tools_schema(false, false, false, true)
        );
        assert!(counts_toward_tool_round(&[TOOL_LOOK_IMAGE]));
        assert!(!counts_toward_tool_round(&[TOOL_LAW]));
        assert!(!thread_has_relook_image(&[]));
        let mut text = source_row("text", r"C:\a.txt", 1);
        text.stored_relpath.clear();
        assert!(!thread_has_relook_image(std::slice::from_ref(&text)));
        let image = stored_image("img", 2, "戸籍.png", None);
        assert!(thread_has_relook_image(std::slice::from_ref(&image)));
        let line = format_look_image_system_line();
        assert!(line.contains("look_image"), "{line}");
        assert!(line.contains("書き起こしだけ"), "{line}");
        assert!(line.contains("その呼び出しだけ"), "{line}");
        assert!(line.contains("ﾌﾞはブ"), "{line}");
        assert!(offered.contains("top-left"), "{offered}");
        assert!(offered.contains("deskew"), "{offered}");
        assert!(offered.contains("rotate"), "{offered}");
    }

    #[test]
    fn look_image_picks_one_page_and_does_not_guess_a_missing_image() {
        let single = vec![stored_image("a", 3, "戸籍.png", None)];
        let target = resolve_look_image(&single, &json!({"focus": "続柄"})).unwrap();
        assert_eq!(target.source_id, "a");
        assert_eq!(target.focus, "続柄");
        assert!(target.label.contains("[3]"), "{}", target.label);
        assert!(target.label.contains("戸籍.png"), "{}", target.label);
        let answer = format_look_image_answer(&target.label, "父と子。");
        assert!(answer.contains("父と子。"), "{answer}");
        assert!(!answer.contains("image_url"), "{answer}");

        let pages = vec![
            stored_image("p1", 4, "相続関係図.pdf", Some(1)),
            stored_image("p2", 4, "相続関係図.pdf", Some(2)),
        ];
        let need_page = resolve_look_image(&pages, &json!({"focus": "矢印"})).unwrap_err();
        assert!(need_page.contains("page"), "{need_page}");
        let page = resolve_look_image(
            &pages,
            &json!({"cite_no": "4", "page": 2, "focus": "矢印の接続"}),
        )
        .unwrap();
        assert_eq!(page.source_id, "p2");
        assert!(page.label.contains("2ページ目"), "{}", page.label);
        let missing =
            resolve_look_image(&pages, &json!({"cite_no": 4, "page": 9, "focus": "矢印"}))
                .unwrap_err();
        assert!(missing.contains("9"), "{missing}");
        assert!(
            resolve_look_image(&pages, &json!({"cite_no": 4, "page": 1})).is_err(),
            "focus is required"
        );

        let two = vec![
            stored_image("a", 1, "戸籍.png", None),
            stored_image("b", 2, "関係図.png", None),
        ];
        let which = resolve_look_image(&two, &json!({"focus": "続柄"})).unwrap_err();
        assert!(which.contains("[1]"), "{which}");
        assert!(which.contains("[2]"), "{which}");
        let not_image =
            resolve_look_image(&two, &json!({"cite_no": 9, "focus": "続柄"})).unwrap_err();
        assert!(not_image.contains("見返せ"), "{not_image}");

        let mut bare = stored_image("bare", 5, "空.png", None);
        bare.stored_relpath.clear();
        assert!(
            resolve_look_image(std::slice::from_ref(&bare), &json!({"focus": "文字"}))
                .unwrap_err()
                .contains("見返せ")
        );

        let failure = look_image_failure(crate::llm::http_error::VISION_UNSUPPORTED_ERROR);
        assert!(failure.contains("画像を読めません"), "{failure}");
        assert!(failure.contains("書き起こしだけを根拠にして"), "{failure}");
        assert!(!failure.contains("image input"), "{failure}");
        let down =
            look_image_failure("LLM サーバに接続できません。起動と URL を確認してください。");
        assert!(down.contains("接続できません"), "{down}");
        assert!(down.contains("書き起こしだけ"), "{down}");
        assert!(!down.contains("sk-live"), "{down}");

        let zoomed = resolve_look_image(
            &single,
            &json!({
                "focus": "残高",
                "region": "bottom-left",
                "rotate": 180,
                "deskew": false
            }),
        )
        .unwrap();
        assert_eq!(
            zoomed.view.region,
            crate::llm::page_view::PageRegion::BottomLeft
        );
        assert_eq!(zoomed.view.rotate, 180);
        assert!(!zoomed.view.deskew);
        assert!(zoomed.label.contains("左下"), "{}", zoomed.label);
        assert!(
            resolve_look_image(&single, &json!({"focus": "残高", "region": "center"})).is_err()
        );

        let mut scan = source_row("text", r"C:\scans\通帳.pdf", 6);
        scan.title = "通帳.pdf（OCR 2ページ目）".into();
        scan.path = r"C:\scans\通帳.pdf".into();
        let indexed = resolve_indexed_scan_look(
            std::slice::from_ref(&scan),
            &json!({
                "focus": "摘要",
                "page": 2,
                "region": "top-right",
                "rotate": "270",
                "deskew": true
            }),
        )
        .unwrap()
        .unwrap();
        assert_eq!(indexed.page, 2);
        assert_eq!(
            indexed.view.region,
            crate::llm::page_view::PageRegion::TopRight
        );
        assert_eq!(indexed.view.rotate, 270);
        assert!(indexed.view.deskew);
        assert!(indexed.label.contains("右上"), "{}", indexed.label);
        assert!(indexed.label.contains("傾き補正"), "{}", indexed.label);
    }

    fn stored_image(id: &str, cite: i64, title: &str, page: Option<u32>) -> LlmSourceRow {
        let mut row = source_row("image", title, cite);
        row.id = id.into();
        row.title = title.into();
        row.path = title.into();
        row.stored_relpath = format!("chat-files/t/{id}.png");
        row.origin = "attach".into();
        row.paragraph_id = page.map(|n| format!("pdf-page:{n}")).unwrap_or_default();
        row.body = "書き起こし".into();
        row.grain = "file".into();
        row
    }

    #[test]
    fn tools_schema_mentions_web_only_when_enabled() {
        let off = tools_schema(false, false, false, false).to_string();
        assert!(!off.contains("公開ウェブも同時に検索"));
        assert!(!off.contains("（リモート）"));
        assert!(tools_schema(false, true, false, false)
            .to_string()
            .contains("（リモート）"));
        assert!(!off.contains(TOOL_READ_URL));
        assert!(off.contains(TOOL_LIST_NOTES));
        assert!(off.contains(TOOL_READ_NOTE));
        assert!(off.contains(TOOL_CREATE_NOTE));
        assert!(off.contains(TOOL_WRITE_NOTE));
        assert!(off.contains(TOOL_LAW));
        assert!(off.contains("要確認"));
        assert!(!off.contains("propose_note_"));
        let mut budgets_rounds = 0usize;
        let mut law_calls = 0usize;
        let read_urls = 0usize;
        for _ in 0..MAX_LAW_CALLS {
            assert!(law_calls < MAX_LAW_CALLS);
            law_calls += 1;
            assert!(!counts_toward_tool_round(&[TOOL_LAW]));
        }
        assert!(law_calls >= MAX_LAW_CALLS);
        assert_eq!(budgets_rounds, 0);
        assert!(counts_toward_tool_round(&[TOOL_SEARCH, TOOL_LAW]));
        if counts_toward_tool_round(&[TOOL_SEARCH]) {
            budgets_rounds += 1;
        }
        assert_eq!(budgets_rounds, 1);
        assert_eq!(read_urls, 0);
        assert_eq!(12.min(MAX_LAW_ARTICLES), MAX_LAW_ARTICLES);
        assert!(law_call_limit_message().contains("10回"));
        let on = tools_schema(true, false, false, false).to_string();
        assert!(on.contains("ウェブ"));
        assert!(on.contains(TOOL_READ_URL));
        assert!(crate::llm::usage::usage_reference().contains("（ウェブ）と付く"));
        assert!(on.contains("read_url"));
        assert_eq!(max_tool_rounds(8), MAX_TOOL_ROUNDS);
        assert_eq!(max_tool_rounds(0), 0);
        assert_eq!(max_tool_rounds(3), MAX_TOOL_ROUNDS);
        assert!(tool_round_limit_notice(8).contains("上限の 8 回"));
        assert!(tool_round_limit_notice(8).contains("ツール往復が上限の"));
        assert!(!tool_round_limit_notice(8).contains("設定の"));
        let answered = round_limit_answer(Some("ここまでの結論です。"), 8);
        assert_eq!(answered.text, "ここまでの結論です。");
        let short = answered.notice.expect("short notice");
        assert!(short.contains("上限の 8 回"));
        assert!(short.contains("ここまでの資料"));
        assert_ne!(short, tool_round_limit_notice(8));
        assert!(short.chars().count() < tool_round_limit_notice(8).chars().count());
        for body in [None, Some(""), Some("  \n")] {
            let fallback = round_limit_answer(body, 16);
            assert_eq!(fallback.text, tool_round_limit_notice(16));
            assert!(fallback.notice.is_none());
            assert!(!fallback.text.contains("失敗しました"));
        }
        let secret = "sk-live-secret";
        let runaway = round_limit_failure(
            8,
            &format!("思考が 24576 字に達しても答えが出ないため止めました。 key={secret}"),
        );
        assert!(runaway.text.contains("上限の 8 回"));
        assert!(runaway.text.contains("思考が長く続いたため止めました"));
        assert!(runaway.notice.is_none());
        assert!(!runaway.text.contains(secret));
        let too_long = round_limit_failure(8, &format!("context length exceeded Bearer {secret}"));
        assert!(too_long.text.contains("コンテキストが長すぎます"));
        assert!(!too_long.text.contains(secret));
        assert!(!too_long.text.contains("Bearer"));
        let bridge = round_limit_failure(8, &crate::llm::thinking::thinking_bridge_error());
        assert!(bridge.text.contains("思考を閉じられず止めました"));
        assert!(bridge.notice.is_none());
        let runaway_mapped =
            round_limit_failure(8, &crate::llm::thinking::runaway_thinking_error(24_576));
        assert!(runaway_mapped
            .text
            .contains("思考が長く続いたため止めました"));
        assert!(!runaway_mapped.text.contains("24576"));
        assert!(!runaway_mapped.text.contains("HTTP"));
        let too_long_mapped = round_limit_failure(
            8,
            "コンテキスト長が足りません。Ollama の num_ctx などを 64k 以上にしてください。",
        );
        assert!(too_long_mapped.text.contains("コンテキストが長すぎます"));
        let timed_out = round_limit_failure(
            8,
            "応答が止まりました（タイムアウト）。指示を分けて送り直してください。",
        );
        assert!(timed_out.text.contains("応答が時間切れになりました"));
        let tailscale = round_limit_failure(
            8,
            "LLM サーバのポートに届きません。例: mtplx serve --host 0.0.0.0 --port 8000 --api-key sk-live-secret",
        );
        assert!(tailscale.text.contains("サーバに接続できません"));
        assert!(!tailscale.text.contains(secret));
        assert!(!tailscale.text.contains("api-key"));
        assert!(!tailscale.text.contains("HTTP"));
        let auth = round_limit_failure(8, "API キーが拒否されました。キー欄を確認してください。");
        assert!(auth.text.contains("サーバが認証を拒否しました"));
        assert!(!auth.text.contains("キー欄"));
        let unknown = round_limit_failure(8, &format!("unexpected blob api_key={secret}"));
        assert!(unknown.text.contains("応答を受け取れませんでした"));
        assert!(!unknown.text.contains(secret));
        assert!(!unknown.text.contains("api_key"));
        assert!(on.contains(TOOL_WRITE_NOTE));
        assert!(off.contains("ノートの id・題名・更新日時"));
    }

    #[test]
    fn round_limit_names_a_drop_a_busy_server_and_a_timeout() {
        let dropped = round_limit_failure(8, crate::llm::http_error::DROPPED_MID_MESSAGE);
        assert!(
            dropped.text.contains("接続が切れました"),
            "{}",
            dropped.text
        );
        assert!(
            !dropped.text.contains("応答を受け取れませんでした"),
            "{}",
            dropped.text
        );
        let busy = round_limit_failure(8, crate::llm::http_error::BUSY_MESSAGE);
        assert!(busy.text.contains("混雑しています"), "{}", busy.text);
        let timed = round_limit_failure(8, crate::llm::http_error::TIMEOUT_MESSAGE);
        assert!(timed.text.contains("時間切れ"), "{}", timed.text);
    }

    #[test]
    fn round_limit_names_only_a_status_already_in_our_message() {
        let secret = "sk-live-secret";
        let raw = round_limit_failure(8, &format!("500 internal api_key={secret}"));
        assert!(
            raw.text.contains("応答を受け取れませんでした"),
            "{}",
            raw.text
        );
        assert!(!raw.text.contains("HTTP"), "{}", raw.text);
        assert!(!raw.text.contains(secret), "{}", raw.text);
        assert!(!raw.text.contains("api_key"), "{}", raw.text);
        let mapped = round_limit_failure(
            8,
            &crate::llm::http_error::chat_failure(500, &format!("internal api_key={secret}")),
        );
        assert!(mapped.text.contains("HTTP 500"), "{}", mapped.text);
        assert!(!mapped.text.contains(secret), "{}", mapped.text);
        assert!(!mapped.text.contains("api_key"), "{}", mapped.text);
        for port in ["8080", "11434", "1234", "500", "404"] {
            let refused =
                round_limit_failure(8, &format!("connection refused to http://127.0.0.1:{port}"));
            assert!(
                refused.text.contains("サーバに接続できません"),
                "{port}: {}",
                refused.text
            );
            assert!(!refused.text.contains("HTTP"), "{port}: {}", refused.text);
            let bare = round_limit_failure(8, &format!("http://127.0.0.1:{port}/v1/chat"));
            assert!(!bare.text.contains("HTTP"), "{port}: {}", bare.text);
            assert!(!bare.text.contains("認証"), "{port}: {}", bare.text);
        }
        let auth_status = round_limit_failure(8, "401 Unauthorized");
        assert!(
            auth_status.text.contains("応答を受け取れませんでした"),
            "{}",
            auth_status.text
        );
        assert!(!auth_status.text.contains("認証"), "{}", auth_status.text);
        let http_line = round_limit_failure(8, "HTTP/1.1 404 Not Found");
        assert!(
            http_line.text.contains("応答を受け取れませんでした"),
            "{}",
            http_line.text
        );
        assert!(!http_line.text.contains("HTTP"), "{}", http_line.text);
        let status_field = round_limit_failure(8, "status_code=503");
        assert!(
            status_field.text.contains("応答を受け取れませんでした"),
            "{}",
            status_field.text
        );
        assert!(!status_field.text.contains("HTTP"), "{}", status_field.text);
        assert!(!status_field.text.contains("503"), "{}", status_field.text);
    }

    #[test]
    fn mapped_http_status_is_the_only_status_round_limit_names() {
        let wrapped = crate::llm::http_error::chat_failure(
            500,
            r#"{"message":"request failed: HTTP 404 Not Found"}"#,
        );
        let wrapped_reason = round_limit_failure(8, &wrapped);
        assert!(
            wrapped_reason.text.contains("HTTP 500"),
            "{}",
            wrapped_reason.text
        );
        assert!(
            !wrapped_reason.text.contains("404"),
            "{}",
            wrapped_reason.text
        );
        let gateway = crate::llm::http_error::chat_failure(502, r#"{"error":"upstream HTTP 500"}"#);
        let gateway_reason = round_limit_failure(8, &gateway);
        assert!(
            gateway_reason.text.contains("HTTP 502"),
            "{}",
            gateway_reason.text
        );
        assert!(
            !gateway_reason.text.contains("500"),
            "{}",
            gateway_reason.text
        );
        let missing = round_limit_failure(
            8,
            &crate::llm::http_error::chat_failure(404, "HTTP/1.1 404 Not Found"),
        );
        assert!(
            missing.text.contains("指定したモデルが見つかりません"),
            "{}",
            missing.text
        );
        assert!(!missing.text.contains("HTTP"), "{}", missing.text);
        assert!(!missing.text.contains("Not Found"), "{}", missing.text);
    }

    #[test]
    fn round_limit_treats_403_the_same_as_401() {
        for code in [401_u16, 403] {
            let msg = round_limit_failure(
                8,
                &crate::llm::http_error::chat_failure(code, "Forbidden req_10061"),
            );
            assert!(
                msg.text.contains("サーバが認証を拒否しました"),
                "{code}: {}",
                msg.text
            );
            assert!(!msg.text.contains("HTTP"), "{code}: {}", msg.text);
            assert!(!msg.text.contains("req_10061"), "{code}: {}", msg.text);
            assert!(!msg.text.contains("Forbidden"), "{code}: {}", msg.text);
        }
    }

    #[test]
    fn round_limit_server_error_quoting_10061_tokens_is_not_a_connection_error() {
        let msg = round_limit_failure(
            8,
            &crate::llm::http_error::chat_failure(500, "prompt is 10061 tokens"),
        );
        assert!(msg.text.contains("HTTP 500"), "{}", msg.text);
        assert!(!msg.text.contains("接続"), "{}", msg.text);
        assert!(!msg.text.contains("10061"), "{}", msg.text);
    }

    #[test]
    fn round_limit_auth_status_wins_when_the_body_quotes_a_socket_code() {
        let msg = round_limit_failure(
            8,
            &crate::llm::http_error::chat_failure(401, r#"{"request_id":"req_10061"}"#),
        );
        assert!(
            msg.text.contains("サーバが認証を拒否しました"),
            "{}",
            msg.text
        );
        assert!(!msg.text.contains("接続"), "{}", msg.text);
        assert!(!msg.text.contains("req_10061"), "{}", msg.text);
    }

    #[test]
    fn round_limit_prompt_token_count_inside_a_server_error_is_not_auth() {
        let msg = round_limit_failure(
            8,
            &crate::llm::http_error::chat_failure(500, "prompt_tokens 14049"),
        );
        assert!(msg.text.contains("HTTP 500"), "{}", msg.text);
        assert!(!msg.text.contains("認証"), "{}", msg.text);
        assert!(!msg.text.contains("14049"), "{}", msg.text);
    }

    #[test]
    fn round_limit_quoted_404_inside_a_server_error_stays_a_server_error() {
        let msg = round_limit_failure(
            8,
            &crate::llm::http_error::chat_failure(500, "HTTP 404 Not Found"),
        );
        assert!(msg.text.contains("HTTP 500"), "{}", msg.text);
        assert!(!msg.text.contains("404"), "{}", msg.text);
    }

    #[test]
    fn round_limit_unauthorized_phrase_inside_a_server_error_stays_a_server_error() {
        let raw = round_limit_failure(8, "500 Internal Server Error Unauthorized for url");
        assert!(
            raw.text.contains("応答を受け取れませんでした"),
            "{}",
            raw.text
        );
        assert!(!raw.text.contains("認証"), "{}", raw.text);
        assert!(!raw.text.contains("Unauthorized"), "{}", raw.text);
        let msg = round_limit_failure(
            8,
            &crate::llm::http_error::chat_failure(500, "Unauthorized for url"),
        );
        assert!(msg.text.contains("HTTP 500"), "{}", msg.text);
        assert!(!msg.text.contains("認証"), "{}", msg.text);
        assert!(!msg.text.contains("Unauthorized"), "{}", msg.text);
    }

    #[test]
    fn round_limit_socket_error_without_an_http_status_is_a_connection_error() {
        let msg = round_limit_failure(8, "connection failed: os error 10061");
        assert!(msg.text.contains("サーバに接続できません"), "{}", msg.text);
        assert!(!msg.text.contains("HTTP"), "{}", msg.text);
        let timed_out = round_limit_failure(8, "os error 10060");
        assert!(
            timed_out.text.contains("サーバに接続できません"),
            "{}",
            timed_out.text
        );
    }

    #[test]
    fn web_snippet_is_not_treated_as_full_body() {
        let snippet = cap_chars(&"あ".repeat(5_000), TOOL_BODY_CAP);
        assert!(!web_body_looks_full(&snippet));
        assert!(!web_body_looks_full(WEB_EMPTY_SNIPPET));
        assert!(web_body_looks_full(&"あ".repeat(2_000)));
    }

    #[test]
    fn source_title_includes_from_and_date() {
        let hit = SearchHit {
            id: "outlook:x#1".into(),
            title: "件名".into(),
            snippet: String::new(),
            path: "outlook:store/entry".into(),
            page: None,
            chunk_id: None,
            score: 1.0,
            source: "outlook".into(),
            preview_text: String::new(),
            highlight_terms: vec![],
            match_count: 1,
            paragraphs: vec![],
            unit_label: String::new(),
            mail_from: "山田太郎".into(),
            mail_date: "1755446400".into(),
            mail_conversation_id: String::new(),
            mail_folder: String::new(),
            doc_kind: "email".into(),
        };
        let title = source_title(&hit);
        assert!(title.contains("件名"));
        assert!(title.contains("山田太郎"));
        let ymd = search::format_unix_ymd(&hit.mail_date);
        assert!(!ymd.is_empty());
        assert!(title.contains(&ymd), "title={title} ymd={ymd}");
        assert!(title.contains("送信者"));
    }

    #[test]
    fn date_where_clause_and_zero_hit_sync_hint() {
        assert_eq!(date_where_clause(None, None), "");
        assert_eq!(
            date_where_clause(Some("2026-08-01"), None),
            "（期間: 2026-08-01〜）"
        );
        assert_eq!(
            date_where_clause(Some("2026-08-01"), Some("2026-08-18")),
            "（期間: 2026-08-01〜2026-08-18）"
        );
        let recent = search::parse_date_range(Some(&search::today_ymd()), None).unwrap();
        assert!(!date_reaches_before_sync(recent, 730));
        let old = search::parse_date_range(Some("2010-01-01"), None).unwrap();
        assert!(date_reaches_before_sync(old, 730));
        let line = format_search_date_system_line(730);
        assert!(line.contains(&search::today_ymd()));
        assert!(line.contains("730"));
        assert!(line.contains("after"));
        let created_at = chrono::Local::now().timestamp();
        let stamped = with_user_send_stamp("いまから5分後", created_at);
        let stamp = local_send_stamp(created_at).expect("stamp");
        assert!(stamped.contains("いまから5分後"), "{stamped}");
        assert!(stamped.contains(&stamp), "{stamped}");
        assert!(stamped.contains(USER_SEND_STAMP_MARK), "{stamped}");
        assert_eq!(
            with_user_send_stamp("いまから5分後", created_at),
            stamped,
            "the same created_at must format identically"
        );
        assert_eq!(with_user_send_stamp("いまから5分後", 0), "いまから5分後");
        assert!(!line.contains(&stamp), "search date line stays date-only");
    }

    #[test]
    fn topical_query_sender_only_is_empty() {
        assert_eq!(topical_query("Aさん", Some("Aさん")), "");
        assert_eq!(topical_query("「Aさん」のメール", Some("Aさん")), "");
    }

    #[test]
    fn edit_office_is_offered_and_counts_as_a_round() {
        let schema = tools_schema(false, false, false, false);
        let desc = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == TOOL_EDIT_OFFICE)
            .unwrap()["function"]["description"]
            .as_str()
            .unwrap();
        assert!(desc.chars().count() <= 320, "{}", desc.chars().count());
        assert!(tools_schema(false, false, false, false)
            .to_string()
            .contains(TOOL_EDIT_OFFICE));
        assert!(desc.contains("dc:creator"));
        assert!(desc.contains("cp:lastModifiedBy"));
        assert!(desc.contains("legal_level"));
        assert!(desc.contains("1回の呼び出しにすべて入れる"));
        assert!(desc.contains("read_usage"));
        assert!(desc.contains("取り違えると失敗する"));
        let policy = crate::llm::office_guide::edit_office_policy();
        assert!(policy.contains("編集の確認は取らない。overwrite は利用者が同意したときだけ"));
        assert!(policy.contains(crate::office_edit::LLM_DOC_AUTHOR_SENTINEL));
        assert!(policy.contains("チャットで利用者に聞いてください"));
        assert!(policy.contains("この2項目は変えない"));
        assert!(policy.contains("数値のセルも置換できる"));
        assert!(policy.contains("計算式の入ったセルは変えない"));
        assert!(policy.contains("前回の編集済みファイルに上書きする"));
        assert!(policy.contains("元の添付は変えない"));
        assert!(policy.contains("fresh"));
        assert!(policy.contains("候補が複数なら呼ばず"));
        let guide = crate::llm::office_guide::office_format_guide();
        assert!(guide.contains("行数を指定すると本文は 1 行送り、段落後は 0"));
        assert!(guide.contains("見出しスタイルの書体は変わる"));
        assert!(guide.contains("箇条書きの記号は変えない"));
        assert!(policy.contains("別の会話のファイルは上書きしない"));
        assert!(desc.contains("legal_level"));
        assert!(desc.contains("階層は飛ばさない"));
        assert!(!desc.contains("heading_numbers。"));
        assert!(!desc.contains("Excel では tracked と comment は使えず"));
        assert!(!desc.contains("前回の出力ファイル名を filename に渡して続きを編集する"));
        assert!(!desc.contains("上書きできないときは、新しいファイルを保存する"));
        assert!(!desc.contains("見つかりませんでした"));
        assert!(!desc.contains("直前の呼び出しが対象にした同じファイル"));
        assert!(!desc.contains("同じ語・名前の表記だと判断したものだけ"));
        assert!(!desc.contains("このツールでは変更できない場所"));
        assert!(!desc.contains("甲"));
        assert!(!desc.contains("日　本"));
        assert!(!desc.contains("前回の出力には重ねない"));
        let schema_text = schema.to_string();
        assert!(schema_text.contains("変更履歴"), "{schema_text}");
        assert!(schema_text.contains("tracked"), "{schema_text}");
        assert!(schema_text.contains("comment"), "{schema_text}");
        assert!(guide.contains(
            "見出しの番号は legal_level（1〜5）に付け、本文の paragraph には付けない。階層は飛ばさない。"
        ));
        assert!(guide.contains("heading_numbers を渡した階層だけ変え、無ければ文書の形式を残す。"));
        let usage = crate::llm::usage::usage_reference();
        assert_eq!(read_usage_text(&serde_json::json!({})), usage);
        let office_usage = read_usage_text(&serde_json::json!({"topic": "office"}));
        assert!(office_usage.contains(policy));
        assert!(office_usage.contains(guide));
        for alias in ["WORD", "Excel", "Docx", "xlsx", "Format", "書式"] {
            let alias_usage = read_usage_text(&serde_json::json!({"topic": alias}));
            assert!(alias_usage.contains(policy), "{alias}");
            assert!(alias_usage.contains(guide), "{alias}");
        }
        let unknown = read_usage_text(&serde_json::json!({"topic": "other"}));
        assert!(unknown.starts_with(&usage), "{unknown}");
        assert!(unknown.ends_with("\n指定できる topic は office と status です。"));
        assert!(!unknown.contains("other"));
        let topic = schema
            .pointer("/0/function/parameters/properties/topic")
            .or_else(|| {
                schema.as_array().unwrap().iter().find_map(|tool| {
                    (tool["function"]["name"] == TOOL_READ_USAGE)
                        .then(|| &tool["function"]["parameters"]["properties"]["topic"])
                })
            })
            .expect("topic");
        assert_eq!(topic["enum"], serde_json::json!(["office", "status"]));
        let usage_desc = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == TOOL_READ_USAGE)
            .unwrap()["function"]["description"]
            .as_str()
            .unwrap();
        assert!(usage_desc.contains("status"), "{usage_desc}");
        let setting_desc = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == TOOL_UPDATE_SETTING)
            .unwrap()["function"]["description"]
            .as_str()
            .unwrap();
        assert!(setting_desc.contains("add_folder"), "{setting_desc}");
        assert!(setting_desc.contains("iCal"), "{setting_desc}");
        assert!(counts_toward_tool_round(&[TOOL_EDIT_OFFICE]));
        assert!(!counts_toward_tool_round(&[TOOL_LAW]));
        let fullest = tools_schema_with(true, true, false, true, true, true)
            .to_string()
            .chars()
            .count();
        // create_html のひな形引数と、壊れた図の直し方の説明分。
        // list_folders と search_index の種類・フォルダ限定を足した分。
        // path_prefix / path_prefixes が restrict: true を要すると書いた分。
        // edit_scan の引数分。1字の余裕にはしない。
        assert!(
            fullest < 26_500,
            "tool definitions grew to {fullest} characters"
        );
    }

    /// Strict OpenAI-compatible APIs answer HTTP 400 to an array without `items`.
    #[test]
    fn every_array_in_every_tool_schema_has_items() {
        fn missing(value: &Value, path: &str, found: &mut Vec<String>) {
            match value {
                Value::Object(map) => {
                    let is_array = map.get("type").is_some_and(|kind| {
                        kind == "array"
                            || kind
                                .as_array()
                                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "array"))
                    });
                    if is_array && !map.contains_key("items") {
                        found.push(path.to_string());
                    }
                    for (key, child) in map {
                        missing(child, &format!("{path}/{key}"), found);
                    }
                }
                Value::Array(items) => {
                    for (index, child) in items.iter().enumerate() {
                        let name = child["function"]["name"]
                            .as_str()
                            .map_or_else(|| index.to_string(), str::to_string);
                        missing(child, &format!("{path}/{name}"), found);
                    }
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        for flags in 0..64u32 {
            let on = |bit: u32| flags & (1 << bit) != 0;
            let schema = tools_schema_with(on(0), on(1), on(2), on(3), on(4), on(5));
            missing(&schema, "", &mut found);
        }
        for calendar in [false, true] {
            missing(&routine_tools_schema(calendar), "routine", &mut found);
        }
        found.sort();
        found.dedup();
        assert!(found.is_empty(), "array schema missing items: {found:?}");
    }

    fn tool_names(schema: &Value) -> Vec<String> {
        schema
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn both_on_schema_matches_the_index_search_tool() {
        for args in [
            (true, false, false, false),
            (true, true, false, true),
            (true, false, true, false),
            (false, true, true, false),
            (false, false, false, true),
        ] {
            assert_eq!(
                tools_schema(args.0, args.1, args.2, args.3),
                tools_schema_with(args.0, args.1, args.2, args.3, true, true),
                "index on must keep the previous schema"
            );
        }
        let both = tools_schema(true, false, false, false).to_string();
        assert!(both.contains("read_usage"));
        assert!(both.contains(TOOL_SEARCH));
        assert!(both.contains(TOOL_LOOK_IMAGE));
        assert!(!both.contains(TOOL_SEARCH_WEB));
        let usage = crate::llm::usage::usage_reference();
        assert!(usage.contains("path_prefix は優先するだけで"));
        assert!(usage.contains("（ウェブ）と付く"));
        let line = format_web_search_system_line();
        assert!(line.contains("search_index を呼ぶと同じ語で公開ウェブも検索します"));
        assert!(
            line.contains("公開情報が必要で、ノートで足りないときは search_index を呼んでください")
        );
        assert!(crate::db::LLM_NOTE_HINT.contains("先に list_notes で関連ノートを探し"));
        assert_eq!(
            format_calendar_system_line_for(true),
            format_calendar_system_line()
        );
    }

    #[test]
    fn search_tools_follow_the_four_toggle_combinations() {
        let both = tools_schema_with(true, false, false, false, true, true);
        let index_only = tools_schema_with(false, false, false, false, true, true);
        let web_only = tools_schema_with(true, false, false, false, false, true);
        let neither = tools_schema_with(false, false, false, false, false, true);
        let both_names = tool_names(&both);
        let index_names = tool_names(&index_only);
        let web_names = tool_names(&web_only);
        let neither_names = tool_names(&neither);

        assert!(both_names.contains(&TOOL_SEARCH.to_string()));
        assert!(!both_names.contains(&TOOL_SEARCH_WEB.to_string()));
        assert!(both_names.contains(&TOOL_READ_URL.to_string()));
        assert_eq!(
            index_names,
            tool_names(&tools_schema(false, false, false, false))
        );

        let mut web_expected = both_names.clone();
        let at = web_expected
            .iter()
            .position(|name| name == TOOL_SEARCH)
            .unwrap();
        web_expected[at] = TOOL_SEARCH_WEB.to_string();
        web_expected.retain(|name| name != TOOL_COPY_INDEXED_OFFICE && name != TOOL_LIST_FOLDERS);
        assert_eq!(web_names, web_expected);
        assert!(both_names.contains(&TOOL_COPY_INDEXED_OFFICE.to_string()));
        assert!(!web_names.contains(&TOOL_COPY_INDEXED_OFFICE.to_string()));
        let web_text = web_only.to_string();
        assert!(!web_text.contains(TOOL_SEARCH), "{web_text}");
        assert!(web_text.contains("公開ウェブだけを検索する"));
        assert!(web_text.contains("search_web のスニペット"));
        assert!(web_text.contains(TOOL_READ));
        assert!(web_text.contains(TOOL_READ_URL));
        assert!(web_text.contains(TOOL_LIST_NOTES));
        assert!(web_text.contains(TOOL_READ_NOTE));
        assert!(web_text.contains(TOOL_LAW));
        assert!(web_text.contains(TOOL_LIST_CALENDAR));

        let mut off_expected = index_names.clone();
        off_expected.retain(|name| {
            name != TOOL_SEARCH && name != TOOL_COPY_INDEXED_OFFICE && name != TOOL_LIST_FOLDERS
        });
        assert_eq!(neither_names, off_expected);
        assert!(index_names.contains(&TOOL_COPY_INDEXED_OFFICE.to_string()));
        assert!(!neither_names.contains(&TOOL_COPY_INDEXED_OFFICE.to_string()));
        let neither_text = neither.to_string();
        assert!(!neither_text.contains(TOOL_SEARCH), "{neither_text}");
        assert!(!neither_text.contains(TOOL_SEARCH_WEB), "{neither_text}");
        assert!(!neither_text.contains(TOOL_READ_URL), "{neither_text}");
        assert!(neither_text.contains(TOOL_READ));
        assert!(neither_text.contains(TOOL_LIST_NOTES));
        assert!(neither_text.contains("list_calendar"));
        assert!(!neither_text.contains("search_index"));

        let only_web_line = format_web_only_system_line();
        assert!(!only_web_line.contains("search_index"));
        assert!(only_web_line.contains("search_web で検索します"));
        assert!(format_calendar_system_line_for(false).is_empty());
        assert!(!format_calendar_system_line().contains("search_index"));
        assert!(counts_toward_tool_round(&[TOOL_SEARCH_WEB]));

        let mut custom = "事務所のルールだけ。".to_string();
        apply_index_search_off(&mut custom);
        assert!(custom.contains(INDEX_SEARCH_OFF_SENTENCE));
        assert!(!custom.contains("search_index"));
        let mut legacy = crate::db::LEGACY_TOOL_LLM_SYSTEM_PROMPT.to_string();
        apply_index_search_off(&mut legacy);
        assert!(!legacy.contains("索引を検索するツールがあります"));
        assert!(legacy.contains("添付・ノート・渡された出典は読めます"));
        let mut current = crate::db::DEFAULT_LLM_SYSTEM_PROMPT.to_string();
        assert!(current.contains("インデックスを検索するツールがあります"));
        apply_index_search_off(&mut current);
        assert!(!current.contains("インデックスを検索するツールがあります"));
        assert!(current.contains("出典ブロックがあるときは"));
        assert!(current.contains(INDEX_SEARCH_OFF_SENTENCE));
    }

    #[test]
    fn list_calendar_schema_stays_in_sync_with_its_system_line() {
        for index in [false, true] {
            for web in [false, true] {
                for calendar in [false, true] {
                    let schema = tools_schema_with(web, false, false, false, index, calendar);
                    let names = tool_names(&schema);
                    let line = format_calendar_system_line_for(calendar);
                    let offered = names.iter().any(|name| name == TOOL_LIST_CALENDAR);
                    assert_eq!(offered, calendar, "index={index} web={web} names={names:?}");
                    assert_eq!(line.contains("list_calendar"), calendar, "{line}");
                    if calendar {
                        assert_eq!(line, format_calendar_system_line());
                        assert!(schema.to_string().contains("予定表"));
                    } else {
                        assert!(line.is_empty());
                        assert!(!schema.to_string().contains(TOOL_LIST_CALENDAR));
                    }
                    assert_eq!(names.iter().any(|name| name == TOOL_SEARCH), index);
                    assert_eq!(
                        names.iter().any(|name| name == TOOL_SEARCH_WEB),
                        web && !index
                    );
                    assert_eq!(names.iter().any(|name| name == TOOL_READ_URL), web);
                    assert_eq!(
                        names.iter().any(|name| name == TOOL_COPY_INDEXED_OFFICE),
                        index
                    );
                    assert!(names.iter().any(|name| name == TOOL_LIST_NOTES));
                    assert!(names.iter().any(|name| name == TOOL_READ));
                    assert!(!line.contains("search_index"));
                }
            }
        }
        assert!(!calendar_data_ready(false, ""));
        assert!(!calendar_data_ready(false, "2026-12-01T00:00:00Z"));
        assert!(!calendar_data_ready(true, "   "));
        assert!(calendar_data_ready(true, "2026-12-01T00:00:00Z"));
        let chat_schema = tools_schema(false, false, false, false).to_string();
        assert!(chat_schema.contains("list_routines"));
        assert!(chat_schema.contains("search_routine_runs"));
        assert!(chat_schema.contains("create_routine"));
        assert!(chat_schema.contains("最新のユーザーメッセージに付いた送信日時"));
        let routine_schema = routine_tools_schema(true).to_string();
        assert!(routine_schema.contains(TOOL_SEARCH));
        assert!(routine_schema.contains(TOOL_READ_NOTE));
        assert!(!routine_schema.contains("create_docx"));
        assert!(!routine_schema.contains("delete_routine"));
        assert!(!routine_schema.contains("search_routine_runs"));
        assert!(!routine_schema.contains(TOOL_SEARCH_WEB));
        assert!(!routine_schema.contains("update_setting"));
        let id = "01234567-89ab-4def-8123-456789abcdef";
        assert_eq!(
            argos_note_link(id).as_deref(),
            Some("argos://note/01234567-89ab-4def-8123-456789abcdef")
        );
        assert!(argos_note_link("n1").is_none());
        assert!(argos_note_link("../secret").is_none());
        assert!(argos_note_link(&format!("{id}/extra")).is_none());
        let line = format_note_target_system_line(id, "準備書面", "## 請求\n本文");
        assert!(line.contains("対象ノートは「準備書面」"));
        assert!(line.contains("argos://note/01234567-89ab-4def-8123-456789abcdef"));
        assert!(!format_note_target_system_line("n1", "準備書面", "").contains("argos://"));
    }

    #[test]
    fn search_schema_and_guidance_keep_cross_folder_search_available() {
        let schema = tools_schema(false, false, false, false);
        let names = tool_names(&schema);
        assert!(names.contains(&TOOL_LIST_FOLDERS.to_string()), "{names:?}");
        let text = schema.to_string();
        assert!(text.contains("\"restrict\""), "{text}");
        assert!(text.contains("\"exts\""), "{text}");
        assert!(text.contains("pdf, docx, doc, xlsx, xls, txt, md, markdown, html, htm, json, jtd"));
        assert!(text.contains("restrict"), "{text}");
        let line = format_search_folder_system_line();
        assert!(line.contains("過去の類似文書"), "{line}");
        assert!(line.contains("任意"), "{line}");
        assert!(line.contains("横断"), "{line}");
        assert!(
            line.contains("検索語に案件名やフォルダ名が含まれるだけでは"),
            "{line}"
        );
        assert!(line.contains("判断してください"), "{line}");
        let listed = crate::llm::folder_list::tool_schema().to_string();
        assert!(listed.contains("任意"), "{listed}");
        assert!(listed.contains("検索は絞らない"), "{listed}");
    }

    fn search_test_state(dir: &std::path::Path) -> std::sync::Arc<crate::state::AppState> {
        let db = std::sync::Arc::new(crate::db::Db::open(&dir.join("argos.db")).unwrap());
        let mut settings = crate::db::Settings::default();
        settings.search_mode = "local".into();
        settings.mail_enabled = false;
        let backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open(&dir.join("index"))
                .unwrap()
                .backend,
        );
        let mail_backend = std::sync::Arc::new(
            crate::search::tantivy_backend::TantivyBackend::open_mail(&dir.join("index-mail"))
                .unwrap()
                .backend,
        );
        let indexer =
            std::sync::Arc::new(crate::indexer::Indexer::new(db.clone(), backend.clone()));
        let mail = crate::mail::MailStaHandle::start(db.clone(), mail_backend.clone()).unwrap();
        let statute = std::sync::Arc::new(
            crate::statute::StatuteService::open_offline(dir).expect("statute"),
        );
        let chatwork = crate::chatwork::ChatworkHandle::new(db.clone(), mail_backend.clone(), dir);
        std::sync::Arc::new(crate::state::AppState {
            db,
            settings: std::sync::Arc::new(parking_lot::RwLock::new(settings)),
            data_dir: dir.to_path_buf(),
            backend,
            mail_backend,
            indexer,
            remote_server: crate::remote_server::RemoteServerHandle::new(),
            watcher: parking_lot::RwLock::new(None),
            user_dict: std::sync::Arc::new(parking_lot::RwLock::new(
                crate::search::UserDictMatcher::from_words(std::iter::empty::<String>()),
            )),
            mail,
            chatwork,
            statute,
            calendar_sync: parking_lot::Mutex::new(()),
            llm_job: parking_lot::RwLock::new(None),
            preview_target: parking_lot::RwLock::new(None),
            routines: crate::routines::Runtime::new(),
            chat_unread: crate::chat::ChatUnread::new(),
        })
    }

    fn index_search_doc(
        state: &crate::state::AppState,
        folder_id: i64,
        path: &std::path::Path,
        body: &str,
    ) {
        let path_str = path.to_string_lossy().to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();
        state
            .db
            .upsert_file(folder_id, &path_str, &ext, body.len() as i64, 1, "hash")
            .unwrap();
        state
            .backend
            .index_file(
                path,
                &path_str,
                "",
                1,
                body.len() as u64,
                &crate::extractor::ExtractedDoc {
                    title: path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("doc")
                        .into(),
                    pages: vec![body.into()],
                },
            )
            .unwrap();
    }

    fn run_search_tool(
        state: &crate::state::AppState,
        thread_id: &str,
        args: &str,
        scope: Option<&str>,
    ) -> String {
        execute_tool(
            state,
            thread_id,
            TOOL_SEARCH,
            args,
            scope,
            false,
            "req",
            &HashMap::new(),
        )
        .content
    }

    fn test_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "argos-{label}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run_named_tool(
        state: &crate::state::AppState,
        thread_id: &str,
        name: &str,
        args: &str,
    ) -> String {
        execute_tool(
            state,
            thread_id,
            name,
            args,
            None,
            false,
            "req",
            &HashMap::new(),
        )
        .content
    }

    #[test]
    fn cut_off_arguments_are_refused_by_every_tool() {
        let dir = test_dir("cut-args");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let mut names: Vec<String> = Vec::new();
        for schema in [
            tools_schema_with(true, true, true, true, false, true),
            routine_tools_schema(true),
        ] {
            for item in schema.as_array().unwrap() {
                let name = item["function"]["name"].as_str().unwrap().to_string();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        assert!(names.len() > 10, "{names:?}");
        for name in names {
            let out = run_named_tool(&state, &thread.id, &name, r#"{"memo":"途中で"#);
            assert!(out.contains("JSON"), "{name}: {out}");
        }
        assert!(state.db.list_notes().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_argument_stops_a_write_and_is_noted_on_a_read() {
        let dir = test_dir("unknown-args");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let refused = run_named_tool(
            &state,
            &thread.id,
            "create_note",
            r#"{"memo":"本文","memos":"x"}"#,
        );
        assert!(refused.contains("memos"), "{refused}");
        assert!(state.db.list_notes().unwrap().is_empty());
        let read = run_named_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"ZephyrClause","limit_hits":3}"#,
        );
        assert!(read.contains("無視しました: limit_hits"), "{read}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_indexed_office_accepts_paragraph_id_and_id() {
        let dir = test_dir("copy-by-id");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let src = root.join("ひな型.docx");
        std::fs::write(&src, b"template").unwrap();
        let stored = crate::pathutil::to_indexed_path(
            &src.to_string_lossy(),
            &folder.path,
            &folder.public_path,
        );
        state
            .db
            .upsert_file(folder.id, &stored, "docx", 8, 1, "hash")
            .unwrap();
        let thread = state.db.create_llm_thread("ひな型", true).unwrap();
        for key in ["paragraph_id", "id"] {
            let args = serde_json::json!({ key: format!("{stored}#1") }).to_string();
            let out = run_named_tool(&state, &thread.id, "copy_indexed_office", &args);
            assert!(out.contains("作業コピー『"), "{key}: {out}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn later_search_hits_are_shortened_and_read_unit_returns_the_whole_paragraph() {
        let dir = test_dir("slim-hits");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..10 {
            let path = root.join(format!("memo{n}.txt"));
            let body = format!("ZephyrClause {}末尾{n}", "あ".repeat(900));
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        run_named_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"ZephyrClause","k":16}"#,
        );
        let mut rows = state.db.list_llm_sources(&thread.id).unwrap();
        rows.sort_by_key(|row| row.cite_no);
        let lengths: Vec<usize> = rows.iter().map(|row| row.body.chars().count()).collect();
        assert_eq!(lengths.len(), 10, "{lengths:?}");
        assert!(lengths[..8].iter().all(|len| *len > 900), "{lengths:?}");
        assert!(lengths[8..].iter().all(|len| *len <= 320), "{lengths:?}");

        let last = &rows[9];
        let full = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "paragraph_id": last.paragraph_id }).to_string(),
        );
        assert!(full.contains("末尾"), "{full}");
        assert!(full.matches('あ').count() >= 900, "{full}");
        assert!(!full.contains("既読"), "{full}");
        assert_eq!(state.db.list_llm_sources(&thread.id).unwrap().len(), 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_search_filters_file_types_restricts_folders_and_ignores_query_wording() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-scope-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("案件アルファ").join("準備書面");
        let beta = root.join("案件ベータ");
        let shared = root.join("共有");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let alpha_txt = alpha.join("memo.txt");
        let alpha_pdf = alpha.join("brief.pdf");
        let beta_txt = beta.join("note.txt");
        let shared_txt = shared.join("民法.txt");
        std::fs::write(&alpha_txt, "ZephyrClause 案件アルファのメモ").unwrap();
        std::fs::write(&alpha_pdf, "pdf").unwrap();
        std::fs::write(&beta_txt, "ZephyrClause 案件アルファ 案件ベータのメモ").unwrap();
        std::fs::write(&shared_txt, "ZephyrClause 案件アルファ 共有フォルダの法令").unwrap();
        index_search_doc(
            &state,
            folder.id,
            &alpha_txt,
            "ZephyrClause 案件アルファのメモ",
        );
        index_search_doc(
            &state,
            folder.id,
            &alpha_pdf,
            "ZephyrClause 案件アルファのPDF",
        );
        index_search_doc(
            &state,
            folder.id,
            &beta_txt,
            "ZephyrClause 案件アルファ 案件ベータのメモ",
        );
        index_search_doc(
            &state,
            folder.id,
            &shared_txt,
            "ZephyrClause 案件アルファ 共有フォルダの法令",
        );

        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let alpha_prefix = root.join("案件アルファ").to_string_lossy().to_string();
        let beta_prefix = beta.to_string_lossy().to_string();
        let shared_hit = shared_txt.to_string_lossy().to_string();
        let beta_hit = beta_txt.to_string_lossy().to_string();
        let pdf_hit = alpha_pdf.to_string_lossy().to_string();
        let txt_hit = alpha_txt.to_string_lossy().to_string();

        let broad = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16}"#,
            None,
        );
        assert!(
            broad.contains(&shared_hit) || broad.contains("共有フォルダ"),
            "{broad}"
        );
        assert!(
            broad.contains(&beta_hit) || broad.contains("案件ベータ"),
            "{broad}"
        );

        let typed = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16,"exts":["pdf"]}"#,
            None,
        );
        assert!(
            typed.contains(&pdf_hit) || typed.contains("brief.pdf"),
            "{typed}"
        );
        assert!(!typed.contains(&txt_hit), "{typed}");
        assert!(!typed.contains(&beta_hit), "{typed}");
        assert!(!typed.contains(&shared_hit), "{typed}");

        let preferred = run_search_tool(
            &state,
            &thread.id,
            &format!(
                r#"{{"query":"ZephyrClause","k":16,"path_prefix":{}}}"#,
                serde_json::to_string(&alpha_prefix).unwrap()
            ),
            None,
        );
        assert!(
            preferred.contains(&shared_hit)
                || preferred.contains(&beta_hit)
                || preferred.contains("共有フォルダ")
                || preferred.contains("案件ベータ"),
            "preference must still allow hits outside the folder: {preferred}"
        );

        let restricted = run_search_tool(
            &state,
            &thread.id,
            &format!(
                r#"{{"query":"ZephyrClause","k":16,"path_prefix":{},"restrict":true}}"#,
                serde_json::to_string(&alpha_prefix).unwrap()
            ),
            None,
        );
        assert!(
            restricted.contains(&txt_hit) || restricted.contains("案件アルファ"),
            "{restricted}"
        );
        assert!(!restricted.contains(&beta_hit), "{restricted}");
        assert!(!restricted.contains(&shared_hit), "{restricted}");

        let multi = run_search_tool(
            &state,
            &thread.id,
            &format!(
                r#"{{"query":"ZephyrClause","k":16,"path_prefixes":[{},{}],"restrict":true}}"#,
                serde_json::to_string(&alpha_prefix).unwrap(),
                serde_json::to_string(&beta_prefix).unwrap()
            ),
            None,
        );
        assert!(
            multi.contains(&beta_hit) || multi.contains("案件ベータ"),
            "{multi}"
        );
        assert!(!multi.contains(&shared_hit), "{multi}");

        let wording = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"案件アルファ ZephyrClause","k":16}"#,
            None,
        );
        assert!(
            wording.contains(&shared_hit)
                || wording.contains(&beta_hit)
                || wording.contains("共有フォルダ")
                || wording.contains("案件ベータ"),
            "a folder name in the query must not restrict search: {wording}"
        );

        let scoped = run_search_tool(
            &state,
            &thread.id,
            &format!(
                r#"{{"query":"ZephyrClause","k":16,"path_prefix":{},"restrict":true}}"#,
                serde_json::to_string(&beta_prefix).unwrap()
            ),
            Some(&alpha_prefix),
        );
        assert!(
            !scoped.contains(&beta_hit),
            "thread scope must stay a hard limit: {scoped}"
        );
        assert!(
            scoped.contains(&txt_hit)
                || scoped.contains(&pdf_hit)
                || scoped.contains("案件アルファ")
                || scoped.contains("一致する索引ヒットはありません"),
            "{scoped}"
        );

        let listed = execute_tool(
            &state,
            &thread.id,
            TOOL_LIST_FOLDERS,
            r#"{"query":"準備書面"}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(listed.content.contains("準備書面"), "{}", listed.content);
        assert!(listed.content.contains("文書"), "{}", listed.content);
        assert!(
            listed.content.contains("検索範囲は変わりません"),
            "{}",
            listed.content
        );

        let unsupported = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16,"exts":["pptx"]}"#,
            None,
        );
        assert!(
            unsupported.contains("指定できるファイル種類"),
            "{unsupported}"
        );
        assert!(!unsupported.contains(&txt_hit), "{unsupported}");
        assert!(!unsupported.contains("【出典】"), "{unsupported}");

        let comma = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16,"exts":["pdf, docx"]}"#,
            None,
        );
        assert!(
            comma.contains(&pdf_hit) || comma.contains("brief.pdf"),
            "{comma}"
        );
        assert!(!comma.contains(&txt_hit), "{comma}");

        let remote_mark = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16,"path_prefix":"source:remote","restrict":true}"#,
            None,
        );
        assert!(
            remote_mark.contains(&txt_hit) || remote_mark.contains("案件アルファ"),
            "model remote mark must not skip the local index: {remote_mark}"
        );
        assert!(!remote_mark.contains("検索範囲: リモート"), "{remote_mark}");
        assert!(!remote_mark.contains("リモート検索に失敗"), "{remote_mark}");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn restrict_searches_a_file_folder_and_a_mail_folder_together() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-mail-scope-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = search_test_state(&dir);
        state.settings.write().mail_enabled = true;
        let root = dir.join("docs");
        let alpha = root.join("案件アルファ");
        std::fs::create_dir_all(&alpha).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let file = alpha.join("memo.txt");
        std::fs::write(&file, "ZephyrClause 案件アルファのメモ").unwrap();
        index_search_doc(&state, folder.id, &file, "ZephyrClause 案件アルファのメモ");

        let mail_path = "outlook:store/zephyr";
        state
            .db
            .upsert_email_message(
                mail_path,
                "store",
                "entry",
                "",
                "受信トレイ",
                "送信者",
                "ZephyrClause のメール",
                1_700_000_000,
                "h",
                "indexed",
            )
            .unwrap();
        let units = crate::extractor::segment_pages(&["ZephyrClause のメール本文".into()]);
        state
            .mail_backend
            .index_email(
                mail_path,
                "ZephyrClause のメール",
                1,
                20,
                &units,
                &crate::search::tantivy_backend::EmailDocMeta {
                    from: "送信者".into(),
                    date_unix: 1_700_000_000,
                    conversation_id: String::new(),
                    folder: "受信トレイ".into(),
                },
            )
            .unwrap();

        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let alpha_prefix = alpha.to_string_lossy().to_string();
        let file_hit = file.to_string_lossy().to_string();

        let mail_only = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16,"path_prefix":"mailfolder:受信トレイ","restrict":true}"#,
            None,
        );
        assert!(
            mail_only.contains(mail_path) || mail_only.contains("メール本文"),
            "{mail_only}"
        );
        assert!(!mail_only.contains(&file_hit), "{mail_only}");

        let both = run_search_tool(
            &state,
            &thread.id,
            &format!(
                r#"{{"query":"ZephyrClause","k":16,"path_prefixes":[{},"mailfolder:受信トレイ"],"restrict":true}}"#,
                serde_json::to_string(&alpha_prefix).unwrap()
            ),
            None,
        );
        assert!(
            both.contains(&file_hit) || both.contains("案件アルファのメモ"),
            "{both}"
        );
        assert!(
            both.contains(mail_path) || both.contains("メール本文"),
            "restrict must keep the mail folder as well as the file folder: {both}"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remote_only_thread_scope_ignores_model_remote_variants() {
        let dir = std::env::temp_dir().join(format!(
            "argos-chat-remote-scope-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = search_test_state(&dir);
        state.settings.write().mail_enabled = true;
        let mail_path = "outlook:store/sender-a";
        let mail_body = "ZephyrClause のこのPCのメール本文";
        state
            .db
            .upsert_email_message(
                mail_path,
                "store",
                "entry",
                "",
                "受信トレイ",
                "SenderA",
                "ZephyrClause",
                1_700_000_000,
                "h",
                "indexed",
            )
            .unwrap();
        let units = crate::extractor::segment_pages(&[mail_body.into()]);
        state
            .mail_backend
            .index_email(
                mail_path,
                "ZephyrClause",
                1,
                20,
                &units,
                &crate::search::tantivy_backend::EmailDocMeta {
                    from: "SenderA".into(),
                    date_unix: 1_700_000_000,
                    conversation_id: String::new(),
                    folder: "受信トレイ".into(),
                },
            )
            .unwrap();
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let scope = Some(search::REMOTE_ONLY_SCOPE);

        let baseline = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16,"from":"SenderA"}"#,
            scope,
        );
        assert!(
            baseline.contains("メールはこの検索範囲の対象外です"),
            "{baseline}"
        );
        assert!(!baseline.contains(mail_body), "{baseline}");

        for prefix in ["source:remote/sub", "SOURCE:REMOTE"] {
            let with_from = run_search_tool(
                &state,
                &thread.id,
                &format!(
                    r#"{{"query":"ZephyrClause","k":16,"from":"SenderA","path_prefix":{},"restrict":true}}"#,
                    serde_json::to_string(prefix).unwrap()
                ),
                scope,
            );
            assert!(
                with_from.contains("メールはこの検索範囲の対象外です"),
                "{prefix}: {with_from}"
            );
            assert!(
                !with_from.contains(mail_body),
                "{prefix} must not return local mail: {with_from}"
            );

            let without_from = run_search_tool(
                &state,
                &thread.id,
                &format!(
                    r#"{{"query":"ZephyrClause","k":16,"path_prefix":{},"restrict":true}}"#,
                    serde_json::to_string(prefix).unwrap()
                ),
                scope,
            );
            assert!(
                without_from.contains("リモート検索に失敗") || without_from.contains("ホスト URL"),
                "{prefix} must keep the remote-only search: {without_from}"
            );
            assert!(
                !without_from.contains(mail_body),
                "{prefix}: {without_from}"
            );
        }

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn routine_thread_cannot_run_destructive_or_manage_tools() {
        let dir = std::env::temp_dir().join(format!("argos-routine-safe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = search_test_state(&dir);
        let thread = state.db.create_routine_thread("行動予定", "").unwrap();
        let blocked = execute_tool(
            &state,
            &thread.id,
            "delete_output_file",
            r#"{"name":"a.docx"}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(
            blocked.content.contains("行動予定では"),
            "{}",
            blocked.content
        );
        let manage = execute_tool(
            &state,
            &thread.id,
            "delete_routine",
            r#"{"id":"x"}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(
            manage.content.contains("行動予定では"),
            "{}",
            manage.content
        );
        let chat = state.db.create_llm_thread("会話", true).unwrap();
        let listed = execute_tool(
            &state,
            &chat.id,
            "list_routines",
            "{}",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(
            listed.content.contains("行動予定はまだありません"),
            "{}",
            listed.content
        );
        let runs = execute_tool(
            &state,
            &chat.id,
            "search_routine_runs",
            "{}",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(
            runs.content.contains("実行履歴はまだありません"),
            "{}",
            runs.content
        );
        let blocked_runs = execute_tool(
            &state,
            &thread.id,
            "search_routine_runs",
            "{}",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(
            blocked_runs.content.contains("行動予定では"),
            "{}",
            blocked_runs.content
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn note_write_grant(
        state: &crate::state::AppState,
        note_id: &str,
    ) -> HashMap<String, NoteReadGrant> {
        let note = state.db.get_note(note_id).unwrap().unwrap();
        let badges = ordered_note_badge_ids(state, note_id);
        let mut stamps = HashMap::new();
        stamps.insert(
            note_id.to_string(),
            NoteReadGrant::from_note(&note.memo, &note.title, badges),
        );
        stamps
    }

    #[test]
    fn create_note_rejects_replacement_characters() {
        let dir = test_dir("create-note-fffd");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("作成", true).unwrap();
        let title_bad = run_named_tool(
            &state,
            &thread.id,
            "create_note",
            &serde_json::json!({
                "title": "題\u{FFFD}名",
                "memo": "本文です"
            })
            .to_string(),
        );
        assert!(title_bad.contains("U+FFFD"), "{title_bad}");
        assert!(title_bad.contains("やり直"), "{title_bad}");
        assert!(state.db.list_notes().unwrap().is_empty());

        let memo_bad = run_named_tool(
            &state,
            &thread.id,
            "create_note",
            &serde_json::json!({
                "title": "題名",
                "memo": "本\u{FFFD}文"
            })
            .to_string(),
        );
        assert!(memo_bad.contains("U+FFFD"), "{memo_bad}");
        assert!(state.db.list_notes().unwrap().is_empty());

        let created = run_named_tool(
            &state,
            &thread.id,
            "create_note",
            r#"{"title":"題名","memo":"本文です"}"#,
        );
        assert!(created.contains("作成"), "{created}");
        assert_eq!(state.db.list_notes().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_note_rejects_newly_introduced_replacement_characters() {
        let dir = test_dir("write-note-fffd");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        state.db.update_note_memo(&note.id, "元の本文").unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let stamps = note_write_grant(&state, &note.id);

        let memo_bad = execute_tool(
            &state,
            &thread.id,
            "write_note",
            &serde_json::json!({ "memo": "新しい\u{FFFD}本文" }).to_string(),
            None,
            false,
            "req",
            &stamps,
        );
        assert!(memo_bad.content.contains("U+FFFD"), "{}", memo_bad.content);
        assert!(memo_bad.wrote_note_id.is_none());
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "元の本文"
        );

        let title_bad = execute_tool(
            &state,
            &thread.id,
            "write_note",
            &serde_json::json!({
                "title": "準備\u{FFFD}書面",
                "memo": "元の本文"
            })
            .to_string(),
            None,
            false,
            "req",
            &stamps,
        );
        assert!(
            title_bad.content.contains("U+FFFD"),
            "{}",
            title_bad.content
        );
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().title,
            "準備書面"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_note_keeps_existing_replacement_characters_editable() {
        let dir = test_dir("write-note-existing-fffd");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("題\u{FFFD}名").unwrap();
        state
            .db
            .update_note_memo(&note.id, "元の\u{FFFD}本文")
            .unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let stamps = note_write_grant(&state, &note.id);

        let same = execute_tool(
            &state,
            &thread.id,
            "write_note",
            &serde_json::json!({
                "title": "題\u{FFFD}名",
                "memo": "直した\u{FFFD}本文"
            })
            .to_string(),
            None,
            false,
            "req",
            &stamps,
        );
        assert!(same.wrote_note_id.is_some(), "{}", same.content);
        let saved = state.db.get_note(&note.id).unwrap().unwrap();
        assert_eq!(saved.title, "題\u{FFFD}名");
        assert_eq!(saved.memo, "直した\u{FFFD}本文");

        let stamps = note_write_grant(&state, &note.id);
        let fewer = execute_tool(
            &state,
            &thread.id,
            "write_note",
            &serde_json::json!({ "memo": "文字化けを除いた本文" }).to_string(),
            None,
            false,
            "req",
            &stamps,
        );
        assert!(fewer.wrote_note_id.is_some(), "{}", fewer.content);
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "文字化けを除いた本文"
        );

        let stamps = note_write_grant(&state, &note.id);
        let more = execute_tool(
            &state,
            &thread.id,
            "write_note",
            &serde_json::json!({ "memo": "また\u{FFFD}\u{FFFD}増えた" }).to_string(),
            None,
            false,
            "req",
            &stamps,
        );
        assert!(more.content.contains("U+FFFD"), "{}", more.content);
        assert!(more.wrote_note_id.is_none());
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "文字化けを除いた本文"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn search_with_memory(
        state: &crate::state::AppState,
        thread_id: &str,
        args: &str,
        memory: &std::sync::Arc<parking_lot::Mutex<SendHitMemory>>,
    ) -> ToolExec {
        execute_tool_in_send(
            state,
            thread_id,
            TOOL_SEARCH,
            args,
            None,
            false,
            "req",
            &HashMap::new(),
            Some(std::sync::Arc::clone(memory)),
            None,
        )
    }

    #[test]
    fn repeated_search_in_the_same_send_stubs_unchanged_visible_hits() {
        let dir = test_dir("same-send-dedupe");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "ZephyrClause 同じ段落の本文です。十分な長さの本文を置きます。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));

        let first = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16}"#,
            &memory,
        );
        assert!(
            first.content.contains("同じ段落の本文"),
            "{}",
            first.content
        );
        assert!(first.content.contains("【出典】"), "{}", first.content);
        assert!(!first.content.contains("既読"), "{}", first.content);
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let sources_after_first = state.db.list_llm_sources(&thread.id).unwrap().len();

        let second = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"同じ段落","k":16}"#,
            &memory,
        );
        assert!(second.content.contains("既読"), "{}", second.content);
        assert!(!second.content.contains("【出典】"), "{}", second.content);
        assert_eq!(
            state.db.list_llm_sources(&thread.id).unwrap().len(),
            sources_after_first
        );

        remember_delivered_hits(
            &state,
            &thread.id,
            &first.consumed,
            "（文脈の上限に達したため、この結果は省略しました）",
            &memory,
        );
        let restored = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16}"#,
            &memory,
        );
        assert!(
            restored.content.contains("【出典】"),
            "{}",
            restored.content
        );
        assert!(
            restored.content.contains("同じ段落の本文"),
            "{}",
            restored.content
        );

        let changed = "ZephyrClause 内容が変わった本文です。十分な長さの本文を置きます。";
        std::fs::write(&path, changed).unwrap();
        index_search_doc(&state, folder.id, &path, changed);
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let refreshed = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"ZephyrClause","k":16}"#,
            &memory,
        );
        assert!(
            refreshed.content.contains("内容が変わった本文"),
            "{}",
            refreshed.content
        );
        assert_eq!(unit_limit_for(16), 24);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_index_accepts_multiple_queries_and_keeps_scope_limits() {
        let dir = test_dir("multi-query");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("案件アルファ");
        let beta = root.join("案件ベータ");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let alpha_txt = alpha.join("a.txt");
        let beta_txt = beta.join("b.txt");
        std::fs::write(&alpha_txt, "AlphaOnlyTerm 案件アルファの資料").unwrap();
        std::fs::write(&beta_txt, "BetaOnlyTerm 案件ベータの資料").unwrap();
        index_search_doc(
            &state,
            folder.id,
            &alpha_txt,
            "AlphaOnlyTerm 案件アルファの資料",
        );
        index_search_doc(
            &state,
            folder.id,
            &beta_txt,
            "BetaOnlyTerm 案件ベータの資料",
        );
        let thread = state.db.create_llm_thread("調査", true).unwrap();

        let single = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"AlphaOnlyTerm","k":16}"#,
            None,
        );
        assert!(single.contains("案件アルファ"), "{single}");
        assert!(!single.contains("案件ベータ"), "{single}");
        assert!(
            !single.contains("指定できない引数は無視しました"),
            "{single}"
        );

        let multi = run_search_tool(
            &state,
            &thread.id,
            r#"{"queries":["AlphaOnlyTerm","BetaOnlyTerm"],"k":16}"#,
            None,
        );
        assert!(multi.contains("案件アルファ"), "{multi}");
        assert!(multi.contains("案件ベータ"), "{multi}");

        let restricted = run_search_tool(
            &state,
            &thread.id,
            &serde_json::json!({
                "queries": ["AlphaOnlyTerm", "BetaOnlyTerm"],
                "k": 16,
                "path_prefix": alpha.to_string_lossy(),
                "restrict": true
            })
            .to_string(),
            None,
        );
        assert!(restricted.contains("案件アルファ"), "{restricted}");
        assert!(!restricted.contains("案件ベータ"), "{restricted}");

        let dated = run_search_tool(
            &state,
            &thread.id,
            r#"{"queries":["AlphaOnlyTerm","BetaOnlyTerm"],"k":16,"after":"2099-01-01"}"#,
            None,
        );
        assert!(
            dated.contains("ヒットはありません") || dated.contains("一致する"),
            "{dated}"
        );
        assert!(!dated.contains("案件アルファの資料"), "{dated}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_unit_reads_several_units_and_names_the_unread_rest() {
        let dir = test_dir("read-batch");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let mut ids = Vec::new();
        for n in 0..10 {
            let path = root.join(format!("u{n}.txt"));
            let body = format!("BatchUnit{n} 本文");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        run_named_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"BatchUnit","k":16}"#,
        );
        let mut rows = state.db.list_llm_sources(&thread.id).unwrap();
        rows.sort_by(|a, b| a.path.cmp(&b.path));
        for row in &rows {
            ids.push(row.paragraph_id.clone());
        }
        assert_eq!(ids.len(), 10, "{ids:?}");
        let single = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "paragraph_id": ids[0] }).to_string(),
        );
        assert!(single.contains("BatchUnit0"), "{single}");

        let batch = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "paragraph_ids": ids }).to_string(),
        );
        assert!(batch.contains("BatchUnit0"), "{batch}");
        assert!(batch.contains("BatchUnit7"), "{batch}");
        assert!(batch.contains("読めなかった単位"), "{batch}");
        assert!(batch.contains(&ids[8]), "{batch}");
        assert!(batch.contains(&ids[9]), "{batch}");
        assert!(!batch.contains("BatchUnit8"), "{batch}");
        assert!(!batch.contains("BatchUnit9"), "{batch}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parallel_search_commits_citations_in_call_order() {
        let dir = test_dir("cite-order");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let first_path = root.join("one.txt");
        let second_path = root.join("two.txt");
        std::fs::write(&first_path, "OrderTermAlpha 先の資料").unwrap();
        std::fs::write(&second_path, "OrderTermBeta 後の資料").unwrap();
        index_search_doc(&state, folder.id, &first_path, "OrderTermAlpha 先の資料");
        index_search_doc(&state, folder.id, &second_path, "OrderTermBeta 後の資料");
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let gate = std::sync::Arc::new(SourceCommitGate::new());
        let state_a = std::sync::Arc::clone(&state);
        let state_b = std::sync::Arc::clone(&state);
        let thread_a = thread.id.clone();
        let thread_b = thread.id.clone();
        let gate_a = std::sync::Arc::clone(&gate);
        let gate_b = std::sync::Arc::clone(&gate);
        let first = std::thread::spawn(move || {
            execute_tool_in_send(
                &state_a,
                &thread_a,
                TOOL_SEARCH,
                r#"{"query":"OrderTermAlpha"}"#,
                None,
                false,
                "req",
                &HashMap::new(),
                None,
                Some((gate_a, 0)),
            )
        });
        let second = std::thread::spawn(move || {
            execute_tool_in_send(
                &state_b,
                &thread_b,
                TOOL_SEARCH,
                r#"{"query":"OrderTermBeta"}"#,
                None,
                false,
                "req",
                &HashMap::new(),
                None,
                Some((gate_b, 1)),
            )
        });
        let first = first.join().unwrap();
        let second = second.join().unwrap();
        let cite = |exec: &ToolExec| exec.consumed.first().map(|(_, n)| *n).unwrap_or(0);
        assert!(cite(&first) > 0, "{}", first.content);
        assert!(cite(&second) > 0, "{}", second.content);
        assert!(
            cite(&first) < cite(&second),
            "call order must decide [n]: {} then {}",
            first.content,
            second.content
        );
        assert!(!tool_may_run_in_parallel(TOOL_WRITE_NOTE));
        let body = crate::llm::build_chat_body("m", &[], Some(&json!([])), None, None);
        assert!(body.get("parallel_tool_calls").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_note_append_and_section_keep_the_rest_and_reject_bad_headings() {
        let dir = test_dir("write-note-modes");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        let original = "# 争点\n元の争点\n\n# 日程\n元の日程\n";
        state.db.update_note_memo(&note.id, original).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();

        let stamps = note_write_grant(&state, &note.id);
        let appended = execute_tool(
            &state,
            &thread.id,
            TOOL_WRITE_NOTE,
            r##"{"mode":"append","memo":"追記した一文"}"##,
            None,
            false,
            "req",
            &stamps,
        );
        assert!(appended.wrote_note_id.is_some(), "{}", appended.content);
        let after_append = state.db.get_note(&note.id).unwrap().unwrap();
        assert!(
            after_append.memo.contains("元の争点"),
            "{}",
            after_append.memo
        );
        assert!(
            after_append.memo.contains("追記した一文"),
            "{}",
            after_append.memo
        );

        let stamps = note_write_grant(&state, &note.id);
        let section = execute_tool(
            &state,
            &thread.id,
            TOOL_WRITE_NOTE,
            r##"{"mode":"section","heading":"日程","memo":"新しい日程"}"##,
            None,
            false,
            "req",
            &stamps,
        );
        assert!(section.wrote_note_id.is_some(), "{}", section.content);
        let after_section = state.db.get_note(&note.id).unwrap().unwrap();
        assert!(
            after_section.memo.contains("元の争点"),
            "{}",
            after_section.memo
        );
        assert!(
            after_section.memo.contains("新しい日程"),
            "{}",
            after_section.memo
        );
        assert!(
            !after_section.memo.contains("元の日程"),
            "{}",
            after_section.memo
        );

        let before_bad = after_section.memo.clone();
        let stamps = note_write_grant(&state, &note.id);
        let missing = execute_tool(
            &state,
            &thread.id,
            TOOL_WRITE_NOTE,
            r##"{"mode":"section","heading":"存在しない","memo":"x"}"##,
            None,
            false,
            "req",
            &stamps,
        );
        assert!(missing.wrote_note_id.is_none(), "{}", missing.content);
        assert!(
            missing.content.contains("ありません"),
            "{}",
            missing.content
        );
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            before_bad
        );

        state
            .db
            .update_note_memo(&note.id, "## 日程\na\n## 日程\nb\n")
            .unwrap();
        let stamps = note_write_grant(&state, &note.id);
        let ambiguous = execute_tool(
            &state,
            &thread.id,
            TOOL_WRITE_NOTE,
            r##"{"mode":"append","heading":"日程","memo":"x"}"##,
            None,
            false,
            "req",
            &stamps,
        );
        assert!(ambiguous.wrote_note_id.is_none(), "{}", ambiguous.content);
        assert!(ambiguous.content.contains("複数"), "{}", ambiguous.content);
        assert_eq!(
            state.db.get_note(&note.id).unwrap().unwrap().memo,
            "## 日程\na\n## 日程\nb\n"
        );

        let stamps = note_write_grant(&state, &note.id);
        let dirty = execute_tool(
            &state,
            &thread.id,
            TOOL_WRITE_NOTE,
            &serde_json::json!({ "mode": "append", "memo": "足す\u{FFFD}文" }).to_string(),
            None,
            false,
            "req",
            &stamps,
        );
        assert!(dirty.content.contains("U+FFFD"), "{}", dirty.content);
        assert!(dirty.wrote_note_id.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_library_omits_list_notes_and_created_notes_remain_readable() {
        let dir = test_dir("no-notes-schema");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        assert!(state.db.list_notes().unwrap().is_empty());

        let mut schema = tools_schema(false, false, false, true);
        apply_list_notes_availability(&mut schema, library_has_notes(&state));
        let names = tool_names(&schema);
        assert!(!names.contains(&TOOL_LIST_NOTES.to_string()), "{names:?}");
        assert!(names.contains(&TOOL_LOOK_IMAGE.to_string()), "{names:?}");
        assert!(names.contains(&TOOL_READ_NOTE.to_string()), "{names:?}");
        assert!(names.contains(&TOOL_CREATE_NOTE.to_string()), "{names:?}");
        let look = tools_schema(false, false, false, true)
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == TOOL_LOOK_IMAGE)
            .cloned()
            .unwrap();
        let look_after = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == TOOL_LOOK_IMAGE)
            .cloned()
            .unwrap();
        assert_eq!(look, look_after);

        let mut system = crate::db::LLM_NOTE_HINT.to_string();
        apply_note_hint_for_library(&mut system, false);
        assert!(!system.contains("list_notes"), "{system}");
        assert!(system.contains("ノートを作る"), "{system}");

        let created = run_named_tool(
            &state,
            &thread.id,
            TOOL_CREATE_NOTE,
            r#"{"title":"作成ノート","memo":"作成した本文"}"#,
        );
        assert!(created.contains("作成"), "{created}");
        let read = run_named_tool(&state, &thread.id, TOOL_READ_NOTE, "{}");
        assert!(read.contains("作成した本文"), "{read}");
        assert!(
            !tool_names(&schema).contains(&TOOL_LIST_NOTES.to_string()),
            "the same send must keep the tool list unchanged"
        );
        let mut next = tools_schema(false, false, false, true);
        apply_list_notes_availability(&mut next, library_has_notes(&state));
        assert!(tool_names(&next).contains(&TOOL_LIST_NOTES.to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_commit_gate_advances_when_the_middle_slot_finishes_first() {
        let gate = std::sync::Arc::new(SourceCommitGate::new());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut joins = Vec::new();
        for index in 0..3 {
            let gate = std::sync::Arc::clone(&gate);
            let tx = tx.clone();
            joins.push(std::thread::spawn(move || {
                if index != 1 {
                    gate.wait_turn(index);
                }
                gate.finish_turn(index);
                tx.send(index).unwrap();
            }));
        }
        drop(tx);
        let mut finished = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while finished.len() < 3 {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(index) => finished.push(index),
                Err(_) => panic!("commit gate deadlocked: {finished:?}"),
            }
        }
        for join in joins {
            join.join().unwrap();
        }
        assert_eq!(finished.len(), 3);
    }

    #[test]
    fn third_search_in_the_same_send_still_stubs_a_long_body() {
        let dir = test_dir("triple-stub");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("long.txt");
        let body = format!("TripleStubTerm {}", "あ".repeat(180));
        std::fs::write(&path, &body).unwrap();
        index_search_doc(&state, folder.id, &path, &body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first =
            search_with_memory(&state, &thread.id, r#"{"query":"TripleStubTerm"}"#, &memory);
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let second =
            search_with_memory(&state, &thread.id, r#"{"query":"TripleStubTerm"}"#, &memory);
        assert!(second.content.contains("既読"), "{}", second.content);
        remember_delivered_hits(
            &state,
            &thread.id,
            &second.consumed,
            &second.content,
            &memory,
        );
        let third =
            search_with_memory(&state, &thread.id, r#"{"query":"TripleStubTerm"}"#, &memory);
        assert!(third.content.contains("既読"), "{}", third.content);
        assert!(!third.content.contains("【出典】"), "{}", third.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compressed_tool_text_makes_the_next_search_return_the_body_again() {
        let dir = test_dir("compress-resync");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "CompressTerm 圧縮前の本文です。十分な長さの本文を置きます。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first = search_with_memory(&state, &thread.id, r#"{"query":"CompressTerm"}"#, &memory);
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let mut turn = crate::llm::context::ChatTurn::text("tool", first.content.clone());
        turn.name = Some(TOOL_SEARCH.into());
        let mut turns = vec![turn];
        crate::llm::context::fit_followup_request(&mut turns, 8);
        sync_hit_memory_with_turns(&memory, &turns);
        let again = search_with_memory(&state, &thread.id, r#"{"query":"CompressTerm"}"#, &memory);
        assert!(again.content.contains("【出典】"), "{}", again.content);
        assert!(again.content.contains("圧縮前の本文"), "{}", again.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn later_rank_does_not_shorten_a_stored_search_body() {
        let dir = test_dir("rank-cap");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let unique = root.join("unique.txt");
        let unique_body = format!("RankCapUnique {}", "い".repeat(400));
        std::fs::write(&unique, &unique_body).unwrap();
        index_search_doc(&state, folder.id, &unique, &unique_body);
        for n in 0..6 {
            let path = root.join(format!("other{n}.txt"));
            let body = format!("RankCapShared other{n} {}", "う".repeat(400));
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let shared = root.join("shared-unique.txt");
        let shared_body = format!("RankCapUnique RankCapShared {}", "い".repeat(400));
        std::fs::write(&shared, &shared_body).unwrap();
        index_search_doc(&state, folder.id, &shared, &shared_body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"RankCapUnique","k":16}"#,
            &memory,
        );
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let before = state
            .db
            .list_llm_sources(&thread.id)
            .unwrap()
            .into_iter()
            .find(|row| row.path.contains("unique.txt") && !row.path.contains("shared"))
            .expect("unique source");
        assert!(before.body.chars().count() > 300, "{}", before.body.len());
        let second = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"RankCapShared","k":16}"#,
            &memory,
        );
        let after = state.db.get_llm_source(&before.id).unwrap().unwrap();
        assert_eq!(after.body, before.body, "{}", after.body);
        assert!(
            second.content.contains("既読") || second.content.contains("RankCapUnique"),
            "{}",
            second.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_unit_after_search_returns_the_paragraph_body() {
        let dir = test_dir("read-after-search");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        std::fs::write(&path, "ReadAfterSearchTerm 段落本文").unwrap();
        index_search_doc(&state, folder.id, &path, "ReadAfterSearchTerm 段落本文");
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let searched = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"ReadAfterSearchTerm"}"#,
            &memory,
        );
        remember_delivered_hits(
            &state,
            &thread.id,
            &searched.consumed,
            &searched.content,
            &memory,
        );
        let paragraph_id = state.db.list_llm_sources(&thread.id).unwrap()[0]
            .paragraph_id
            .clone();
        let read = execute_tool_in_send(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "paragraph_id": paragraph_id }).to_string(),
            None,
            false,
            "req",
            &HashMap::new(),
            Some(std::sync::Arc::clone(&memory)),
            None,
        );
        assert!(read.content.contains("段落本文"), "{}", read.content);
        assert!(!read.content.contains("本文が空です"), "{}", read.content);
        let batch = execute_tool_in_send(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "paragraph_ids": [paragraph_id] }).to_string(),
            None,
            false,
            "req",
            &HashMap::new(),
            Some(std::sync::Arc::clone(&memory)),
            None,
        );
        assert!(batch.content.contains("段落本文"), "{}", batch.content);
        let neighbors = execute_tool_in_send(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "paragraph_id": paragraph_id, "with_neighbors": true })
                .to_string(),
            None,
            false,
            "req",
            &HashMap::new(),
            Some(memory),
            None,
        );
        assert!(
            neighbors.content.contains("段落本文"),
            "{}",
            neighbors.content
        );
        assert!(
            !neighbors.content.contains("本文が空です"),
            "{}",
            neighbors.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_read_does_not_store_units_past_the_character_cap() {
        let dir = test_dir("batch-cap");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let mut cites = Vec::new();
        for n in 0..6 {
            let body = format!("BatchCap{n} {}", "え".repeat(5_500));
            let (row, _) = state
                .db
                .insert_llm_source_full(
                    &thread.id,
                    "tool",
                    &format!("/tmp/batch-cap-{n}.txt"),
                    &format!("long{n}.txt"),
                    &format!("/tmp/batch-cap-{n}.txt#0"),
                    &body,
                    "BatchCap",
                    "unit",
                    "text",
                    "",
                    "",
                    None,
                )
                .unwrap();
            cites.push(row.cite_no);
        }
        let before = state.db.list_llm_sources(&thread.id).unwrap().len();
        let batch = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "cite_nos": cites }).to_string(),
        );
        assert!(batch.contains("読めなかった単位"), "{batch}");
        assert!(batch.contains("BatchCap0"), "{batch}");
        assert!(!batch.contains("BatchCap5"), "{batch}");
        let after = state.db.list_llm_sources(&thread.id).unwrap();
        assert_eq!(after.len(), before, "unread units must not be stored");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_query_keeps_preferred_folder_quota_and_partial_web_errors() {
        let dir = test_dir("multi-quota");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("案件アルファ");
        let shared = root.join("共有");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..4 {
            let path = alpha.join(format!("a{n}.txt"));
            let body = format!("QuotaAlpha QuotaShared 案件アルファ{n}");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        for n in 0..4 {
            let path = shared.join(format!("s{n}.txt"));
            let body = format!("QuotaBeta QuotaShared 共有{n}");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let merged = run_search_tool(
            &state,
            &thread.id,
            &serde_json::json!({
                "queries": ["QuotaAlpha", "QuotaBeta"],
                "k": 4,
                "path_prefix": alpha.to_string_lossy()
            })
            .to_string(),
            None,
        );
        let alpha_hits = merged.matches("案件アルファ").count();
        assert!(alpha_hits >= 2, "{merged}");

        assert!(!query_is_list_mail("QuotaAlpha", Some("送信者だけ")));
        assert!(query_is_list_mail("送信者だけ", Some("送信者だけ")));
        assert!(
            !(query_is_list_mail("QuotaAlpha", Some("送信者だけ"))
                && query_is_list_mail("送信者だけ", Some("送信者だけ"))),
            "list_mail is true only when every query is a mail listing"
        );
        let mixed = run_search_tool(
            &state,
            &thread.id,
            r#"{"queries":["QuotaAlpha","QuotaBeta"],"k":16}"#,
            None,
        );
        assert!(mixed.contains("案件アルファ"), "{mixed}");
        assert!(mixed.contains("共有"), "{mixed}");

        let web = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"queries":["QuotaAlpha","QuotaBeta"],"k":16}"#,
            None,
            true,
            "req",
            &HashMap::new(),
        );
        assert!(
            web.content.contains("案件アルファ") || web.content.contains("共有"),
            "{}",
            web.content
        );
        assert!(
            web.content.contains("ウェブ検索に失敗")
                || web.content.contains("SearXNG")
                || web.content.contains("失敗"),
            "{}",
            web.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_note_replace_rejects_a_heading_instead_of_erasing_the_note() {
        let dir = test_dir("replace-heading");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("編集", true).unwrap();
        let note = state.db.create_note("準備書面").unwrap();
        let original = "# 争点\n残す本文\n";
        state.db.update_note_memo(&note.id, original).unwrap();
        state.db.set_llm_thread_note(&thread.id, &note.id).unwrap();
        let stamps = note_write_grant(&state, &note.id);
        let refused = execute_tool(
            &state,
            &thread.id,
            TOOL_WRITE_NOTE,
            r##"{"heading":"争点","memo":"全部消す"}"##,
            None,
            false,
            "req",
            &stamps,
        );
        assert!(refused.wrote_note_id.is_none(), "{}", refused.content);
        assert!(refused.content.contains("heading"), "{}", refused.content);
        assert_eq!(state.db.get_note(&note.id).unwrap().unwrap().memo, original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parallel_read_span_stops_before_writes_and_delegates() {
        let names = [
            TOOL_SEARCH,
            TOOL_READ,
            TOOL_WRITE_NOTE,
            TOOL_SEARCH,
            crate::llm::subagent::TOOL_DELEGATE,
            TOOL_READ,
            TOOL_READ,
        ];
        assert_eq!(consecutive_parallel_read_end(&names, 0), 2);
        assert_eq!(consecutive_parallel_read_end(&names, 2), 2);
        assert_eq!(consecutive_parallel_read_end(&names, 5), 7);
        assert!(!tool_may_run_in_parallel(TOOL_WRITE_NOTE));
        assert!(!tool_may_run_in_parallel(
            crate::llm::output_files::TOOL_OUTPUT_FILE
        ));
        assert!(!tool_may_run_in_parallel(
            crate::llm::subagent::TOOL_DELEGATE
        ));
    }

    #[test]
    fn appended_or_shortened_file_is_not_treated_as_the_same_hit() {
        let dir = test_dir("body-change");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let original = "ChangeTerm 元の本文です。追記前の段落です。";
        std::fs::write(&path, original).unwrap();
        index_search_doc(&state, folder.id, &path, original);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first = search_with_memory(&state, &thread.id, r#"{"query":"ChangeTerm"}"#, &memory);
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);

        let appended = "ChangeTerm 元の本文です。追記前の段落です。追記された一文です。";
        std::fs::write(&path, appended).unwrap();
        index_search_doc(&state, folder.id, &path, appended);
        let after_append =
            search_with_memory(&state, &thread.id, r#"{"query":"ChangeTerm"}"#, &memory);
        assert!(
            after_append.content.contains("追記された一文"),
            "{}",
            after_append.content
        );
        assert!(
            !after_append.content.contains("既読"),
            "{}",
            after_append.content
        );
        remember_delivered_hits(
            &state,
            &thread.id,
            &after_append.consumed,
            &after_append.content,
            &memory,
        );

        let shortened = "ChangeTerm 元の本文です。";
        std::fs::write(&path, shortened).unwrap();
        index_search_doc(&state, folder.id, &path, shortened);
        let after_delete =
            search_with_memory(&state, &thread.id, r#"{"query":"ChangeTerm"}"#, &memory);
        assert!(
            after_delete.content.contains("元の本文です。"),
            "{}",
            after_delete.content
        );
        assert!(
            !after_delete.content.contains("追記された一文"),
            "{}",
            after_delete.content
        );
        assert!(
            !after_delete.content.contains("追記前の段落"),
            "{}",
            after_delete.content
        );
        let stored = state.db.list_llm_sources(&thread.id).unwrap();
        assert!(
            stored
                .iter()
                .any(|row| row.body.contains("元の本文です。")
                    && !row.body.contains("追記された一文")),
            "{stored:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_query_keeps_a_rare_term_and_both_paragraphs_of_one_file() {
        let dir = test_dir("multi-fair");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..12 {
            let path = root.join(format!("many{n}.txt"));
            let body = format!("ManySkewTerm 多い語の資料{n}");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let rare = root.join("rare.txt");
        std::fs::write(&rare, "RareSkewTerm 少ない語の資料").unwrap();
        index_search_doc(&state, folder.id, &rare, "RareSkewTerm 少ない語の資料");
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let skewed = run_search_tool(
            &state,
            &thread.id,
            r#"{"queries":["ManySkewTerm","RareSkewTerm"],"k":1}"#,
            None,
        );
        assert!(skewed.contains("RareSkewTerm"), "{skewed}");
        assert!(skewed.contains("ManySkewTerm"), "{skewed}");

        let both = root.join("both.txt");
        let path_str = both.to_string_lossy().to_string();
        std::fs::write(&both, "ParaTermAlpha 前半\n\nParaTermBeta 後半").unwrap();
        state
            .db
            .upsert_file(folder.id, &path_str, "txt", 40, 1, "hash")
            .unwrap();
        state
            .backend
            .index_file(
                &both,
                &path_str,
                "",
                1,
                40,
                &crate::extractor::ExtractedDoc {
                    title: "both.txt".into(),
                    pages: vec!["ParaTermAlpha 前半".into(), "ParaTermBeta 後半".into()],
                },
            )
            .unwrap();
        let paragraphs = run_search_tool(
            &state,
            &thread.id,
            r#"{"queries":["ParaTermAlpha","ParaTermBeta"],"k":4}"#,
            None,
        );
        assert!(paragraphs.contains("ParaTermAlpha"), "{paragraphs}");
        assert!(paragraphs.contains("ParaTermBeta"), "{paragraphs}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_unread_notice_survives_a_32k_style_truncation() {
        let dir = test_dir("unread-head");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let mut cites = Vec::new();
        for n in 0..6 {
            let body = format!("UnreadHead{n} {}", "か".repeat(5_500));
            let (row, _) = state
                .db
                .insert_llm_source_full(
                    &thread.id,
                    "tool",
                    &format!("/tmp/unread-head-{n}.txt"),
                    &format!("long{n}.txt"),
                    &format!("/tmp/unread-head-{n}.txt#0"),
                    &body,
                    "UnreadHead",
                    "unit",
                    "text",
                    "",
                    "",
                    None,
                )
                .unwrap();
            cites.push(row.cite_no);
        }
        let batch = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "cite_nos": cites }).to_string(),
        );
        assert!(batch.starts_with("読めなかった単位:"), "{batch}");
        // 32k context leaves a smaller tool budget than the full batch body.
        let trimmed = crate::llm::context::fit_tool_text(batch.clone(), 400, 0);
        assert!(trimmed.contains("読めなかった単位"), "truncated={trimmed}");
        assert!(
            crate::llm::context::estimate_tokens(&trimmed)
                < crate::llm::context::estimate_tokens(&batch),
            "trimmed should be shorter than the full batch"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lower_rank_stub_expands_when_the_same_hit_moves_up() {
        let dir = test_dir("rank-expand");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..10 {
            let path = root.join(format!("rank{n}.txt"));
            let body = format!("SharedRankTerm UniqueRank{n} {}", "さ".repeat(400));
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"SharedRankTerm","k":16}"#,
            &memory,
        );
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let short = state
            .db
            .list_llm_sources(&thread.id)
            .unwrap()
            .into_iter()
            .find(|row| row.body.ends_with(TRUNCATED_MARK) && row.body.chars().count() <= 320)
            .expect("a tail hit should be stored at the short cap");
        let unique = (0..10)
            .find(|n| short.path.contains(&format!("rank{n}.txt")))
            .expect("short source path");
        let second = search_with_memory(
            &state,
            &thread.id,
            &format!(r#"{{"query":"UniqueRank{unique}","k":16}}"#),
            &memory,
        );
        assert!(!second.content.contains("既読"), "{}", second.content);
        assert!(
            second.content.contains(&"さ".repeat(350)),
            "{}",
            second.content
        );
        let expanded = state.db.get_llm_source(&short.id).unwrap().unwrap();
        assert!(
            expanded.body.chars().count() > short.body.chars().count(),
            "stored {} expanded {}",
            short.body.chars().count(),
            expanded.body.chars().count()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn serve_searxng(partial: bool) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let n = std::io::Read::read(&mut sock, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let fail = partial && req.contains("WebFailTerm");
                let (status, body) = if fail {
                    ("500 Internal Server Error", "nope")
                } else {
                    (
                        "200 OK",
                        r#"{"results":[{"title":"WebHitTitle","url":"https://example.test/hit","content":"WebHitSnippet"}]}"#,
                    )
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut sock, response.as_bytes());
            }
        });
        port
    }

    #[test]
    fn web_search_failures_are_not_reported_as_empty_hits() {
        let dir = test_dir("web-fail");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        std::fs::write(&path, "WebFailTerm 索引の本文").unwrap();
        index_search_doc(&state, folder.id, &path, "WebFailTerm 索引の本文");
        let thread = state.db.create_llm_thread("調査", true).unwrap();

        let single = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"WebFailTerm"}"#,
            None,
            true,
            "req",
            &HashMap::new(),
        );
        assert!(
            single.content.contains("ウェブ検索に失敗"),
            "{}",
            single.content
        );
        assert!(
            !single
                .content
                .contains("ウェブ検索のヒットはありませんでした"),
            "{}",
            single.content
        );

        let all_failed = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"queries":["WebFailTerm","WebFailOther"]}"#,
            None,
            true,
            "req",
            &HashMap::new(),
        );
        assert!(
            all_failed.content.contains("ウェブ検索に失敗"),
            "{}",
            all_failed.content
        );
        assert!(
            !all_failed
                .content
                .contains("ウェブ検索のヒットはありませんでした"),
            "{}",
            all_failed.content
        );

        let port = serve_searxng(true);
        {
            let mut settings = state.settings.write();
            settings.searxng_url = format!("http://127.0.0.1:{port}");
            settings.searxng_timeout_ms = 5_000;
        }
        let path_ok = root.join("ok.txt");
        std::fs::write(&path_ok, "WebOkTerm 成功側の索引").unwrap();
        index_search_doc(&state, folder.id, &path_ok, "WebOkTerm 成功側の索引");
        let partial = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"queries":["WebOkTerm","WebFailTerm"]}"#,
            None,
            true,
            "req",
            &HashMap::new(),
        );
        assert!(
            partial.content.contains("WebHitTitle"),
            "{}",
            partial.content
        );
        assert!(
            partial.content.contains("ウェブ検索に失敗"),
            "{}",
            partial.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn exact_body(prefix: &str, chars: usize) -> String {
        let mut body = prefix.to_string();
        while body.chars().count() < chars {
            body.push('境');
        }
        body.chars().take(chars).collect()
    }

    #[test]
    fn truncation_mark_is_not_counted_as_body_length() {
        let dir = test_dir("mark-len");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..10 {
            let path = root.join(format!("edge{n}.txt"));
            let body = exact_body(&format!("EdgeShared EdgeUnique{n} "), 302);
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let long = root.join("long-edge.txt");
        let long_body = exact_body("EdgeLongUnique ", 1202);
        std::fs::write(&long, &long_body).unwrap();
        index_search_doc(&state, folder.id, &long, &long_body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));

        let first = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"EdgeShared","k":16}"#,
            &memory,
        );
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let short = state
            .db
            .list_llm_sources(&thread.id)
            .unwrap()
            .into_iter()
            .find(|row| row.body.ends_with(TRUNCATED_MARK) && row.path.contains("edge"))
            .expect("tail hit");
        let unique = (0..10)
            .find(|n| short.path.contains(&format!("edge{n}.txt")))
            .unwrap();

        // (a) moving from the tail to the head must deliver the complete 302-char body.
        let promoted = search_with_memory(
            &state,
            &thread.id,
            &format!(r#"{{"query":"EdgeUnique{unique}","k":16}}"#),
            &memory,
        );
        assert!(!promoted.content.contains("既読"), "{}", promoted.content);
        assert!(
            !promoted.content.contains(TRUNCATED_MARK),
            "{}",
            promoted.content
        );
        assert!(
            promoted.content.contains("EdgeUnique"),
            "{}",
            promoted.content
        );

        // (b) read_unit must return the complete paragraph, not the earlier truncated stub.
        let read = run_named_tool(
            &state,
            &thread.id,
            TOOL_READ,
            &serde_json::json!({ "paragraph_id": short.paragraph_id }).to_string(),
        );
        assert!(!read.contains(TRUNCATED_MARK), "{read}");
        assert!(read.contains("EdgeUnique"), "{read}");

        // (c) a complete stored body must not be replaced by a later truncated search body.
        let before = state.db.get_llm_source(&short.id).unwrap().unwrap();
        assert!(!before.body.ends_with(TRUNCATED_MARK), "{}", before.body);
        for n in 0..7 {
            let path = root.join(format!("crowd{n}.txt"));
            let body = exact_body(&format!("EdgeCrowd EdgeUnique{unique} Crowd{n} "), 400);
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let _ = search_with_memory(
            &state,
            &thread.id,
            &format!(r#"{{"query":"EdgeCrowd EdgeUnique{unique}","k":16}}"#),
            &memory,
        );
        let after = state.db.get_llm_source(&short.id).unwrap().unwrap();
        assert_eq!(after.body, before.body, "{}", after.body);
        assert!(!after.body.ends_with(TRUNCATED_MARK), "{}", after.body);

        let complete_1202 = exact_body("LongBoundary ", 1202);
        let truncated_1200 = format!("{}{}", exact_body("LongBoundary ", 1200), TRUNCATED_MARK);
        let complete_1204 = exact_body("LongBoundary ", 1204);
        assert!(stored_covers_current(&complete_1202, &truncated_1200));
        assert!(!stored_covers_current(&truncated_1200, &complete_1202));
        assert!(!stored_covers_current(&truncated_1200, &complete_1204));
        assert!(stored_matches_hit(&truncated_1200, &complete_1202));
        assert!(!stored_matches_hit(
            &truncated_1200,
            &exact_body("LongBoundary ", 1200)
        ));
        let complete_302 = exact_body("ShortBoundary ", 302);
        let truncated_300 = format!("{}{}", exact_body("ShortBoundary ", 300), TRUNCATED_MARK);
        assert!(!stored_covers_current(&truncated_300, &complete_302));
        assert!(stored_covers_current(&complete_302, &truncated_300));
        assert!(!stored_matches_hit(
            &truncated_300,
            &exact_body("ShortBoundary ", 300)
        ));

        // (d) a truncated stored body is not kept when the current text is exactly the core length.
        let path = root.join(format!("edge{unique}.txt"));
        let shortened = exact_body(&format!("EdgeShared EdgeUnique{unique} "), 300);
        std::fs::write(&path, &shortened).unwrap();
        index_search_doc(&state, folder.id, &path, &shortened);
        let _ = search_with_memory(
            &state,
            &thread.id,
            &format!(r#"{{"query":"EdgeShared EdgeUnique{unique}","k":16}}"#),
            &memory,
        );
        let stored = state.db.get_llm_source(&short.id).unwrap().unwrap();
        assert!(!stored.body.ends_with(TRUNCATED_MARK), "{}", stored.body);
        assert_eq!(
            stored.body.chars().count(),
            300,
            "{}",
            stored.body.chars().count()
        );
        assert_eq!(stored.body, shortened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferred_folder_search_keeps_the_full_limit_and_a_second_query() {
        let dir = test_dir("quota-fill");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("案件アルファ");
        let shared = root.join("共有");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..8 {
            let path = alpha.join(format!("a{n}.txt"));
            let body = format!("QuotaFillTerm 案件アルファ{n} {}", "強".repeat(40));
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        for n in 0..8 {
            let path = shared.join(format!("s{n}.txt"));
            let body = format!("QuotaFillTerm 共有{n}");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let weak = shared.join("weak.txt");
        std::fs::write(&weak, "WeakOnlyTerm 共有だけ").unwrap();
        index_search_doc(&state, folder.id, &weak, "WeakOnlyTerm 共有だけ");
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let single = run_search_tool(
            &state,
            &thread.id,
            &serde_json::json!({
                "query": "QuotaFillTerm",
                "k": 4,
                "path_prefix": alpha.to_string_lossy()
            })
            .to_string(),
            None,
        );
        let single_hits = single.matches("paragraph_id:").count();
        assert_eq!(single_hits, 12, "{single}");

        let mixed = run_search_tool(
            &state,
            &thread.id,
            &serde_json::json!({
                "queries": ["QuotaFillTerm", "WeakOnlyTerm"],
                "k": 4,
                "path_prefix": alpha.to_string_lossy()
            })
            .to_string(),
            None,
        );
        assert!(mixed.contains("WeakOnlyTerm"), "{mixed}");
        assert!(mixed.contains("案件アルファ"), "{mixed}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn serve_remote_chat() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..16 {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = std::io::Read::read(&mut sock, &mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let text = String::from_utf8_lossy(&buf);
                        if let Some(len) = text
                            .lines()
                            .find_map(|line| line.strip_prefix("Content-Length: "))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                        {
                            let header_end = buf
                                .windows(4)
                                .position(|w| w == b"\r\n\r\n")
                                .map(|i| i + 4)
                                .unwrap_or(buf.len());
                            if buf.len() >= header_end + len {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf);
                let term = if req.contains("RemoteBetaTerm") {
                    "RemoteBetaTerm"
                } else {
                    "RemoteAlphaTerm"
                };
                let hits: Vec<serde_json::Value> = (0..4)
                    .map(|n| {
                        serde_json::json!({
                            "id": format!("remote/{term}/{n}#0"),
                            "title": format!("{term}-{n}.txt"),
                            "snippet": format!("{term} remote {n}"),
                            "path": format!("remote/{term}/{n}.txt"),
                            "score": 1.0,
                            "source": "remote",
                            "previewText": format!("{term} リモート本文 {n}"),
                            "highlightTerms": [term],
                        })
                    })
                    .collect();
                let body = serde_json::json!({
                    "hits": hits,
                    "unitRetrieval": true,
                    "dateApplied": true
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut sock, response.as_bytes());
            }
        });
        port
    }

    #[test]
    fn multi_query_remote_hits_keep_later_terms_in_remote_and_hybrid() {
        let dir = test_dir("remote-interleave");
        let state = search_test_state(&dir);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let port = serve_remote_chat();
        for mode in ["remote", "hybrid"] {
            {
                let mut settings = state.settings.write();
                settings.search_mode = mode.into();
                settings.remote_url = format!("http://127.0.0.1:{port}");
                settings.remote_token = "test-token".into();
                settings.remote_timeout_ms = 3_000;
            }
            let found = execute_tool(
                &state,
                &thread.id,
                TOOL_SEARCH,
                r#"{"queries":["RemoteAlphaTerm","RemoteBetaTerm"],"k":4}"#,
                None,
                false,
                "req",
                &HashMap::new(),
            );
            assert!(
                found.content.contains("RemoteAlphaTerm"),
                "{mode}: {}",
                found.content
            );
            assert!(
                found.content.contains("RemoteBetaTerm"),
                "{mode}: {}",
                found.content
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_send_seen_hits_are_citation_numbers_only() {
        let dir = test_dir("seen-compact");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "CompactSeenTerm 同じ送信で見える本文です。十分な長さの本文を置きます。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"CompactSeenTerm"}"#,
            &memory,
        );
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let second = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"CompactSeenTerm"}"#,
            &memory,
        );
        assert!(second.content.contains("既読"), "{}", second.content);
        assert!(second.content.contains("[1]"), "{}", second.content);
        assert!(
            !second.content.contains("paragraph_id"),
            "{}",
            second.content
        );
        assert!(
            !second.content.contains("同じ送信で見える本文"),
            "{}",
            second.content
        );
        assert!(!second.content.contains("memo.txt"), "{}", second.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previous_turn_cited_hits_keep_the_short_excerpt() {
        let dir = test_dir("cited-excerpt");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "CitedExcerptTerm 前のターンの本文です。十分な長さの本文を置きます。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let first = run_search_tool(&state, &thread.id, r#"{"query":"CitedExcerptTerm"}"#, None);
        let sources = state.db.list_llm_sources(&thread.id).unwrap();
        let consumed: Vec<(String, i64)> = sources
            .iter()
            .map(|row| (row.id.clone(), row.cite_no))
            .collect();
        let user = state
            .db
            .insert_llm_message(&thread.id, "user", "最初")
            .unwrap();
        let assistant = state
            .db
            .insert_llm_message(&thread.id, "assistant", "答え [1]")
            .unwrap();
        state
            .db
            .consume_llm_sources(&consumed, &user.id, &assistant.id)
            .unwrap();
        let second = run_search_tool(&state, &thread.id, r#"{"query":"CitedExcerptTerm"}"#, None);
        assert!(second.contains("既読"), "{second}");
        assert!(second.contains("paragraph_id"), "{second}");
        assert!(second.contains("前のターンの本文"), "{second}");
        assert!(first.contains("前のターンの本文"), "{first}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_cap_is_24_and_eight_hits_keep_long_snippets() {
        assert_eq!(unit_limit_for(1), 3);
        assert_eq!(unit_limit_for(8), 24);
        assert_eq!(unit_limit_for(16), 24);
        assert_eq!(unit_limit_for(40), 24);
        assert_eq!(SEARCH_FULL_HITS, 8);
        let dir = test_dir("eight-long");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..10 {
            let path = root.join(format!("long{n}.txt"));
            let body = format!("EightLongTerm {}tail{n}", "い".repeat(900));
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"EightLongTerm","k":16}"#,
            None,
        );
        let mut rows = state.db.list_llm_sources(&thread.id).unwrap();
        rows.sort_by_key(|row| row.cite_no);
        let lengths: Vec<usize> = rows.iter().map(|row| row.body.chars().count()).collect();
        assert!(lengths.len() >= 9, "{lengths:?}");
        assert!(lengths[..8].iter().all(|len| *len > 900), "{lengths:?}");
        assert!(lengths[8..].iter().all(|len| *len <= 320), "{lengths:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_queries_keep_deterministic_order() {
        let dir = test_dir("parallel-order");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let markers = [
            ("OrderQ1Term", "印1の資料"),
            ("OrderQ2Term", "印2の資料"),
            ("OrderQ3Term", "印3の資料"),
            ("OrderQ4Term", "印4の資料"),
            ("OrderQ5Term", "印5の資料"),
            ("OrderQ6Term", "印6の資料"),
        ];
        for (index, (term, marker)) in markers.iter().enumerate() {
            let path = root.join(format!("order{index}.txt"));
            let body = format!("{term} {marker}");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let args = r#"{"queries":["OrderQ1Term","OrderQ2Term","OrderQ3Term","OrderQ4Term","OrderQ5Term","OrderQ6Term"],"k":16}"#;
        let first = run_search_tool(&state, &thread.id, args, None);
        let thread2 = state.db.create_llm_thread("調査2", true).unwrap();
        let second = run_search_tool(&state, &thread2.id, args, None);
        let positions = |text: &str| {
            markers
                .iter()
                .map(|(_, marker)| text.find(marker).unwrap_or(usize::MAX))
                .collect::<Vec<_>>()
        };
        let first_pos = positions(&first);
        let second_pos = positions(&second);
        assert_eq!(first_pos, second_pos, "{first}\n{second}");
        assert!(first_pos.iter().all(|at| *at != usize::MAX), "{first}");
        assert!(
            first_pos.windows(2).all(|pair| pair[0] < pair[1]),
            "{first}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_query_accepts_swapped_shapes_and_shows_an_example() {
        let dir = test_dir("query-shapes");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        std::fs::write(&path, "ShapeTerm 形の違う検索").unwrap();
        index_search_doc(&state, folder.id, &path, "ShapeTerm 形の違う検索");
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let as_string = run_search_tool(&state, &thread.id, r#"{"queries":"ShapeTerm"}"#, None);
        assert!(as_string.contains("形の違う検索"), "{as_string}");
        let as_array = run_search_tool(&state, &thread.id, r#"{"query":["ShapeTerm"]}"#, None);
        assert!(
            as_array.contains("形の違う検索") || as_array.contains("既読"),
            "{as_array}"
        );
        let empty = run_search_tool(&state, &thread.id, "{}", None);
        assert!(empty.contains("query が空です"), "{empty}");
        assert!(
            empty.contains(r#"{"queries": ["term1", "term2"]}"#),
            "{empty}"
        );
        let empty_exec = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            "{}",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(empty_exec.result_code, "err_empty_query");
        let nine: Vec<String> = (0..9).map(|n| format!("Term{n}")).collect();
        assert_eq!(
            search_queries_from_args(&serde_json::json!({ "queries": nine })).len(),
            MAX_SEARCH_QUERIES
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_hit_with_empty_preview_still_loads_the_preview() {
        let dir = test_dir("tail-preview");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("tail.txt");
        let body = format!("TailPreviewTerm {}", "あ".repeat(400));
        std::fs::write(&path, &body).unwrap();
        index_search_doc(&state, folder.id, &path, &body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let first = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"TailPreviewTerm","k":16}"#,
            None,
        );
        assert!(first.contains("TailPreviewTerm"), "{first}");
        let rows = state.db.list_llm_sources(&thread.id).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let mut hit = file_hit(path.to_str().unwrap(), 1.0);
        hit.id = rows[0].paragraph_id.clone();
        hit.snippet = "あ".repeat(360);
        hit.preview_text.clear();
        let enriched = enrich_hit_for_cap(&state, &hit, Some(SEARCH_TAIL_BODY_CAP));
        assert!(
            !enriched.preview_text.trim().is_empty(),
            "empty preview must still load: {}",
            enriched.preview_text
        );
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let again = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"TailPreviewTerm","k":16}"#,
            &memory,
        );
        remember_delivered_hits(&state, &thread.id, &again.consumed, &again.content, &memory);
        let repeated = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"TailPreviewTerm","k":16}"#,
            &memory,
        );
        assert!(repeated.content.contains("既読"), "{}", repeated.content);
        let rows_after = state.db.list_llm_sources(&thread.id).unwrap();
        assert_eq!(rows_after.len(), 1, "{rows_after:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn structured_result_codes_ignore_document_wording() {
        let dir = test_dir("result-codes");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "CodeTerm 本文に 壊れている 指定してください が空です ヒットはありません [重要] 既読 （ウェブ）";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();

        let empty = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            "{}",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(empty.result_code, "err_empty_query");

        let bad_json = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            "{",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(bad_json.result_code, "err_invalid_json");

        let html = execute_tool(
            &state,
            &thread.id,
            TOOL_CREATE_HTML,
            "",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(html.result_code, "err_bad_args");
        let html_null = execute_tool(
            &state,
            &thread.id,
            TOOL_CREATE_HTML,
            "null",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(html_null.result_code, "err_bad_args");

        let found = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"CodeTerm","unused_key":"x"}"#,
            None,
            true,
            "req",
            &HashMap::new(),
        );
        assert_eq!(found.result_code, "ok", "{}", found.content);
        assert!(found.hits_new >= 1, "{}", found.content);
        assert!(found.content.contains("壊れている"), "{}", found.content);

        let miss = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"NoSuchCodeTermXYZ"}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(miss.result_code, "ok_empty", "{}", miss.content);
        assert_eq!(miss.hits_new, 0);
        assert_eq!(miss.hits_seen, 0);

        let missing_folder = execute_tool(
            &state,
            &thread.id,
            TOOL_OUTPUT_FILE,
            r#"{"action":"read","filename":"報告.docx"}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(
            missing_folder.content.contains("出力フォルダがありません"),
            "{}",
            missing_folder.content
        );
        assert_eq!(
            missing_folder.result_code, "err_runtime",
            "{}",
            missing_folder.content
        );
        let failed_create = execute_tool(
            &state,
            &thread.id,
            TOOL_CREATE_DOCX,
            "{}",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(
            failed_create.result_code, "err_runtime",
            "{}",
            failed_create.content
        );
        assert_eq!(
            metrics_result_code(TOOL_CREATE_DOCX, failed_create.result_code),
            "unclassified"
        );
        let alias = execute_tool(
            &state,
            &thread.id,
            "read_output_file",
            r#"{"filename":"報告.docx"}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(alias.result_code, "err_runtime", "{}", alias.content);
        let bad_read = execute_tool(
            &state,
            &thread.id,
            TOOL_READ,
            "{}",
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(bad_read.result_code, "err_bad_args", "{}", bad_read.content);
        assert_eq!(metrics_result_code(TOOL_SEARCH, "ok_empty"), "ok_empty");
        assert_eq!(metrics_result_code(TOOL_WRITE_NOTE, "ok"), "unclassified");
        let missing_batch = execute_tool(
            &state,
            &thread.id,
            TOOL_READ,
            r#"{"cite_nos":[98,99]}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(
            missing_batch.result_code, "err_bad_args",
            "{}",
            missing_batch.content
        );
        let no_articles = execute_tool(
            &state,
            &thread.id,
            TOOL_READ,
            r#"{"cite_no":1,"articles":[999]}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert_eq!(
            no_articles.result_code, "err_bad_args",
            "{}",
            no_articles.content
        );
        assert!(
            no_articles.content.contains("条の見出し"),
            "{}",
            no_articles.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn structured_hit_counts_follow_search_execution() {
        let dir = test_dir("hit-counts");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "CountTerm [重要] 既読の行と （ウェブ） を含む本文です。十分な長さです。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first = search_with_memory(&state, &thread.id, r#"{"query":"CountTerm"}"#, &memory);
        assert_eq!(first.hits_new, 1, "{}", first.content);
        assert_eq!(first.hits_seen, 0, "{}", first.content);
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let second = search_with_memory(&state, &thread.id, r#"{"query":"CountTerm"}"#, &memory);
        assert_eq!(second.hits_new, 0, "{}", second.content);
        assert_eq!(second.hits_seen, 1, "{}", second.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn paragraph_id_for(path: &std::path::Path) -> String {
        format!("{}#0", path.to_string_lossy())
    }

    fn read_with_scope(
        state: &crate::state::AppState,
        thread_id: &str,
        args: &str,
        scope: Option<&str>,
    ) -> crate::llm::tools::ToolExec {
        execute_tool(
            state,
            thread_id,
            TOOL_READ,
            args,
            scope,
            false,
            "req",
            &HashMap::new(),
        )
    }

    #[test]
    fn search_index_appends_match_totals_before_the_display_limit() {
        let dir = test_dir("match-totals");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..6 {
            let path = root.join(format!("hit{n}.txt"));
            let body = format!("TotalMatchTerm 資料{n}の本文です。十分な長さの段落です。");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"TotalMatchTerm","k":1}"#,
            None,
        );
        assert!(found.contains("一致: 6段落 / 6ファイル。"), "{found}");
        let shown = found.matches("paragraph_id:").count();
        assert!(shown < 6, "{found}");
        assert!(found.contains(&format!("表示: {shown}段落。")), "{found}");
        assert!(!found.contains("条件を緩めて検索"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_index_counts_paragraphs_past_the_per_file_cap() {
        let dir = test_dir("match-totals-file");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("many.txt");
        let mut body = String::new();
        let paragraphs = [
            "CapMatchTerm の解除条件について、甲は書面で通知し、乙は受領後十日以内に回答する。",
            "CapMatchTerm の代金は毎月末日に請求し、翌月末日までに指定口座へ振り込む。",
            "CapMatchTerm の秘密情報は目的外に使わず、契約終了後も五年間保持する。",
            "CapMatchTerm の納期が遅れたときは、遅延一日につき代金の千分の一を支払う。",
            "CapMatchTerm の紛争は東京地方裁判所を第一審の専属的合意管轄とする。",
        ];
        for paragraph in paragraphs {
            body.push_str(paragraph);
            body.push_str("\n\n");
        }
        std::fs::write(&path, &body).unwrap();
        index_search_doc(&state, folder.id, &path, &body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"CapMatchTerm","k":16}"#,
            None,
        );
        let shown = found.matches("paragraph_id:").count();
        assert!(shown <= 3, "{found}");
        assert!(found.contains("一致: 5段落 / 1ファイル。"), "{found}");
        assert!(shown < 5, "{found}");
        assert!(found.contains(&format!("表示: {shown}段落。")), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_index_says_when_the_query_was_relaxed() {
        let dir = test_dir("match-relaxed");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("partial.txt");
        let body = "RelaxAlpha だけを含む資料です。ほかの語はありません。十分な長さです。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"RelaxAlpha RelaxBeta RelaxGamma","k":16}"#,
            None,
        );
        assert!(
            found.contains("RelaxAlpha") || found.contains("partial"),
            "{found}"
        );
        assert!(found.contains("条件を緩めて検索"), "{found}");
        assert!(found.contains("一致:"), "{found}");
        let strict = run_search_tool(&state, &thread.id, r#"{"query":"RelaxAlpha","k":16}"#, None);
        assert!(!strict.contains("条件を緩めて検索"), "{strict}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_unit_refuses_ids_outside_the_thread_folder_scope() {
        let dir = test_dir("read-scope");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("alpha");
        let beta = root.join("beta");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let alpha_path = alpha.join("a.txt");
        let beta_path = beta.join("b.txt");
        let alpha_body = "ScopeKeepTerm 範囲内の本文です。十分な長さの段落です。";
        let beta_body = "ScopeHideTerm 範囲外の秘密本文です。十分な長さの段落です。";
        std::fs::write(&alpha_path, alpha_body).unwrap();
        std::fs::write(&beta_path, beta_body).unwrap();
        index_search_doc(&state, folder.id, &alpha_path, alpha_body);
        index_search_doc(&state, folder.id, &beta_path, beta_body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let scope = alpha.to_string_lossy().to_string();
        let alpha_id = paragraph_id_for(&alpha_path);
        let beta_id = paragraph_id_for(&beta_path);

        let kept = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": alpha_id }).to_string(),
            Some(&scope),
        );
        assert!(kept.content.contains("範囲内の本文"), "{}", kept.content);

        let refused = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": beta_id }).to_string(),
            Some(&scope),
        );
        assert_eq!(refused.content, "この段落は検索範囲の外です。");
        assert!(!refused.content.contains("秘密本文"), "{}", refused.content);
        assert!(!refused.content.contains("beta"), "{}", refused.content);
        assert!(!refused.content.contains(&beta_id), "{}", refused.content);
        assert!(refused.consumed.is_empty());

        let batch = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_ids": [alpha_id, beta_id] }).to_string(),
            Some(&scope),
        );
        assert!(batch.content.contains("範囲内の本文"), "{}", batch.content);
        assert!(
            batch.content.contains("この段落は検索範囲の外です。"),
            "{}",
            batch.content
        );
        assert!(!batch.content.contains("秘密本文"), "{}", batch.content);
        assert!(!batch.content.contains(&beta_id), "{}", batch.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_unit_refuses_disabled_folders_and_exclude_paths() {
        let dir = test_dir("read-disabled");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let hidden = root.join("hidden");
        std::fs::create_dir_all(&hidden).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let open_path = root.join("open.txt");
        let hidden_path = hidden.join("secret.txt");
        let open_body = "VisibleReadTerm 見える本文です。十分な長さの段落です。";
        let hidden_body = "HiddenReadTerm 隠した本文です。十分な長さの段落です。";
        std::fs::write(&open_path, open_body).unwrap();
        std::fs::write(&hidden_path, hidden_body).unwrap();
        index_search_doc(&state, folder.id, &open_path, open_body);
        index_search_doc(&state, folder.id, &hidden_path, hidden_body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();

        state.db.add_exclude_path(hidden.to_str().unwrap()).unwrap();
        let excluded = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&hidden_path) }).to_string(),
            None,
        );
        assert_eq!(excluded.content, "この段落は検索範囲の外です。");
        assert!(
            !excluded.content.contains("隠した本文"),
            "{}",
            excluded.content
        );
        assert!(
            !excluded.content.contains(hidden_path.to_str().unwrap()),
            "{}",
            excluded.content
        );

        let visible = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&open_path) }).to_string(),
            None,
        );
        assert!(
            visible.content.contains("見える本文"),
            "{}",
            visible.content
        );

        state.db.set_folder_enabled(folder.id, false).unwrap();
        let disabled = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&open_path) }).to_string(),
            None,
        );
        assert_eq!(disabled.content, "この段落は検索範囲の外です。");
        assert!(
            !disabled.content.contains("見える本文"),
            "{}",
            disabled.content
        );
        assert!(
            !disabled.content.contains(open_path.to_str().unwrap()),
            "{}",
            disabled.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_mail_subsearch_does_not_mark_an_exact_file_hit_relaxed() {
        let dir = test_dir("relax-empty-mail");
        let state = search_test_state(&dir);
        state.settings.write().mail_enabled = true;
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("exact.txt");
        let body = "ExactFileTerm だけの資料です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ExactFileTerm","k":16}"#,
            None,
        );
        assert!(
            found.contains("ExactFileTerm") || found.contains("exact"),
            "{found}"
        );
        assert!(!found.contains("条件を緩めて検索"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_unit_paragraph_respects_index_search_off_and_cite_no_still_reads() {
        let dir = test_dir("read-search-off");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "SearchOffTerm 読める本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        run_search_tool(&state, &thread.id, r#"{"query":"SearchOffTerm"}"#, None);
        let cite = state.db.list_llm_sources(&thread.id).unwrap()[0].cite_no;
        state.db.set_llm_thread_search(&thread.id, false).unwrap();
        let blocked = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&path) }).to_string(),
            None,
        );
        assert!(
            blocked.content.contains("インデックス検索はオフです"),
            "{}",
            blocked.content
        );
        assert!(
            !blocked.content.contains("読める本文"),
            "{}",
            blocked.content
        );
        let cited = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "cite_no": cite }).to_string(),
            None,
        );
        assert!(cited.content.contains("読める本文"), "{}", cited.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_unit_refuses_chatwork_attachments_when_attachment_indexing_is_off() {
        let dir = test_dir("read-cw-attach");
        let state = search_test_state(&dir);
        {
            let mut settings = state.settings.write();
            settings.chatwork_enabled = true;
            settings.chatwork_index_attachments = false;
        }
        let path = "chatwork:1/f/2";
        state
            .mail_backend
            .index_file(
                std::path::Path::new(path),
                path,
                "",
                1,
                40,
                &crate::extractor::ExtractedDoc {
                    title: "memo".into(),
                    pages: vec!["ChatworkAttachTerm 添付の本文です。十分な長さです。".into()],
                },
            )
            .unwrap();
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": format!("{path}#0") }).to_string(),
            None,
        );
        assert_eq!(read.content, "この段落は検索範囲の外です。");
        assert!(!read.content.contains("添付の本文"), "{}", read.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_unit_maps_public_path_back_before_checking_excludes() {
        let dir = test_dir("read-public-exclude");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let public = dir.join("public");
        std::fs::create_dir_all(&public).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        state
            .db
            .update_folder_public_path(folder.id, public.to_str().unwrap())
            .unwrap();
        let local = root.join("secret.txt");
        let stored = public.join("secret.txt");
        let body = "PublicExcludeTerm 公開パスの本文です。十分な長さです。";
        std::fs::write(&local, body).unwrap();
        index_search_doc(&state, folder.id, &stored, body);
        state.db.add_exclude_path(root.to_str().unwrap()).unwrap();
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&stored) }).to_string(),
            None,
        );
        assert_eq!(read.content, "この段落は検索範囲の外です。");
        assert!(!read.content.contains("公開パスの本文"), "{}", read.content);

        let unc_public = r"\\server\share\pub";
        state
            .db
            .update_folder_public_path(folder.id, unc_public)
            .unwrap();
        let unc_stored = "//server/share/pub/secret.txt";
        index_search_doc(&state, folder.id, std::path::Path::new(unc_stored), body);
        let unc_read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": format!("{unc_stored}#0") }).to_string(),
            None,
        );
        assert_eq!(unc_read.content, "この段落は検索範囲の外です。");
        assert!(
            !unc_read.content.contains("公開パスの本文"),
            "{}",
            unc_read.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_only_read_does_not_return_a_local_paragraph() {
        let dir = test_dir("read-remote-only");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("local.txt");
        let body = "RemoteOnlyTerm ローカル本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&path) }).to_string(),
            Some("source:remote"),
        );
        assert!(!read.content.contains("ローカル本文"), "{}", read.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn out_of_scope_missing_and_present_ids_share_one_error() {
        let dir = test_dir("read-oracle");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("alpha");
        let beta = root.join("beta");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let present = beta.join("b.txt");
        let body = "OracleTerm 範囲外の本文です。十分な長さの段落です。";
        std::fs::write(&present, body).unwrap();
        index_search_doc(&state, folder.id, &present, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let scope = alpha.to_string_lossy().to_string();
        let present_read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&present) }).to_string(),
            Some(&scope),
        );
        let missing = beta.join("missing.txt");
        let missing_read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&missing) }).to_string(),
            Some(&scope),
        );
        assert_eq!(present_read.content, missing_read.content);
        assert_eq!(present_read.content, "この段落は検索範囲の外です。");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferred_folder_count_uses_the_outer_search() {
        let dir = test_dir("prefer-count");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..3 {
            let path = alpha.join(format!("a{n}.txt"));
            let body = format!("PreferCountTerm 案件の資料{n}です。十分な長さです。");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let plain = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"PreferCountTerm","k":16}"#,
            None,
        );
        let preferred = run_search_tool(
            &state,
            &thread.id,
            &serde_json::json!({
                "query": "PreferCountTerm",
                "k": 16,
                "path_prefix": alpha.to_string_lossy(),
            })
            .to_string(),
            None,
        );
        let plain_line = plain
            .lines()
            .find(|line| line.starts_with("一致:"))
            .unwrap();
        let preferred_line = preferred
            .lines()
            .find(|line| line.starts_with("一致:"))
            .unwrap();
        assert_eq!(plain_line, preferred_line, "{preferred}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hybrid_search_labels_the_count_as_local() {
        let dir = test_dir("hybrid-count");
        let state = search_test_state(&dir);
        state.settings.write().search_mode = "hybrid".into();
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "HybridCountTerm 本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"HybridCountTerm","k":16}"#,
            None,
        );
        assert!(found.contains("このPC:"), "{found}");
        assert!(!found.contains("ローカル一致:"), "{found}");
        let shown = found.matches("paragraph_id:").count();
        assert!(found.contains(&format!("表示: {shown}段落。")), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn date_filter_with_no_paths_still_records_a_search() {
        let dir = test_dir("date-empty-count");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "DateEmptyTerm 本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"DateEmptyTerm","k":16,"after":"2099-01-01"}"#,
            None,
        );
        assert!(found.contains("一致:"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_index_counts_every_match_past_the_fetch_window() {
        let dir = test_dir("match-totals-wide");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..220 {
            let path = root.join(format!("wide{n}.txt"));
            let body = format!("WideMatchTerm 資料{n}の本文です。十分な長さの段落です。");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"WideMatchTerm","k":16}"#,
            None,
        );
        assert!(found.contains("以上"), "{found}");
        assert!(!found.contains("一致: 220段落 /"), "{found}");
        assert!(!found.contains('+'), "{found}");
        let shown = found.matches("paragraph_id:").count();
        assert!(shown < 220, "{found}");
        assert!(found.contains(&format!("表示: {shown}段落。")), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn totals_line_keeps_an_exact_count() {
        assert_eq!(
            format_match_totals_line(12, 3, 2, false, false, false),
            "一致: 12段落 / 3ファイル。表示: 2段落。"
        );
        assert_eq!(
            format_match_totals_line(200, 40, 3, false, true, true),
            "このPC: 200段落以上 / 40ファイル以上。表示: 3段落。"
        );
    }

    fn paragraph_id_in(found: &str) -> String {
        let marker = "paragraph_id: ";
        let start = found.find(marker).expect(found) + marker.len();
        let rest = &found[start..];
        let end = rest.find(')').expect(found);
        rest[..end].to_string()
    }

    #[test]
    fn folder_scoped_sender_search_mail_can_be_read() {
        let dir = test_dir("mail-scope-read");
        let state = search_test_state(&dir);
        state.settings.write().mail_enabled = true;
        let root = dir.join("docs");
        let alpha = root.join("alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let file = alpha.join("memo.txt");
        std::fs::write(&file, "MailScopeTerm 案件のメモです。十分な長さです。").unwrap();
        index_search_doc(
            &state,
            folder.id,
            &file,
            "MailScopeTerm 案件のメモです。十分な長さです。",
        );
        let mail_path = "outlook:store/mail-scope";
        state
            .db
            .upsert_email_message(
                mail_path,
                "store",
                "entry",
                "",
                "受信トレイ",
                "送信者",
                "MailScopeTerm のメール",
                1_700_000_000,
                "h",
                "indexed",
            )
            .unwrap();
        let units = crate::extractor::segment_pages(&[
            "MailScopeTerm のメール本文です。十分な長さです。".into(),
        ]);
        state
            .mail_backend
            .index_email(
                mail_path,
                "MailScopeTerm のメール",
                1,
                20,
                &units,
                &crate::search::tantivy_backend::EmailDocMeta {
                    from: "送信者".into(),
                    date_unix: 1_700_000_000,
                    conversation_id: String::new(),
                    folder: "受信トレイ".into(),
                },
            )
            .unwrap();
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let scope = alpha.to_string_lossy().to_string();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"MailScopeTerm","k":16,"from":"送信者"}"#,
            Some(&scope),
        );
        assert!(
            found.contains(mail_path) || found.contains("メール本文"),
            "{found}"
        );
        let paragraph_id = paragraph_id_in(&found);
        let read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id }).to_string(),
            Some(&scope),
        );
        assert!(read.content.contains("メール本文"), "{}", read.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_mode_omits_the_totals_line() {
        let dir = test_dir("remote-count");
        let state = search_test_state(&dir);
        state.settings.write().search_mode = "remote".into();
        state.settings.write().mail_enabled = true;
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "RemoteCountTerm 本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"RemoteCountTerm","k":16}"#,
            None,
        );
        assert!(!found.contains("一致:"), "{found}");
        assert!(!found.contains("このPC:"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exclude_path_is_dropped_from_search_and_counts() {
        let dir = test_dir("exclude-count");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let hidden = root.join("hidden");
        std::fs::create_dir_all(&hidden).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let open_path = root.join("open.txt");
        let hidden_path = hidden.join("secret.txt");
        let open_body = "ExcludeCountTerm 見える本文です。十分な長さの段落です。";
        let hidden_body = "ExcludeCountTerm 隠した本文です。十分な長さの段落です。";
        std::fs::write(&open_path, open_body).unwrap();
        std::fs::write(&hidden_path, hidden_body).unwrap();
        index_search_doc(&state, folder.id, &open_path, open_body);
        index_search_doc(&state, folder.id, &hidden_path, hidden_body);
        state.db.add_exclude_path(hidden.to_str().unwrap()).unwrap();
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ExcludeCountTerm","k":16}"#,
            None,
        );
        assert!(found.contains("見える本文"), "{found}");
        assert!(!found.contains("隠した本文"), "{found}");
        assert!(found.contains("一致: 1段落 / 1ファイル。"), "{found}");
        state
            .db
            .set_folder_enabled(folder.id, false)
            .unwrap();
        let disabled = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ExcludeCountTerm","k":16}"#,
            None,
        );
        assert!(!disabled.contains("見える本文"), "{disabled}");
        assert!(!disabled.contains("一致: 1段落"), "{disabled}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_term_match_is_marked_relaxed() {
        let dir = test_dir("partial-relaxed");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("partial.txt");
        let body = "RelaxOne RelaxTwo RelaxThree だけを含む資料です。十分な長さです。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"RelaxOne RelaxTwo RelaxThree RelaxFour","k":16}"#,
            None,
        );
        assert!(
            found.contains("partial") || found.contains("RelaxOne"),
            "{found}"
        );
        assert!(!found.contains("条件を緩めて検索"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_zero_full_match_is_not_marked_relaxed() {
        let dir = test_dir("stage0-full");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("full.txt");
        let body = "売買契約 ExactA ExactB ExactC をすべて含む資料です。十分な長さです。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let four = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"ExactA ExactB ExactC 売買契約","k":16}"#,
            None,
        );
        assert!(four.contains("full") || four.contains("ExactA"), "{four}");
        assert!(!four.contains("条件を緩めて検索"), "{four}");
        let phrase = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"\"売買契約\" ExactA ExactB","k":16}"#,
            None,
        );
        assert!(
            phrase.contains("full") || phrase.contains("ExactA"),
            "{phrase}"
        );
        assert!(!phrase.contains("条件を緩めて検索"), "{phrase}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mixed_scope_refuses_mail_outside_the_mail_folder() {
        let dir = test_dir("mixed-mail-scope");
        let state = search_test_state(&dir);
        state.settings.write().mail_enabled = true;
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let file = root.join("memo.txt");
        std::fs::write(&file, "MixedScopeTerm 本文です。十分な長さです。").unwrap();
        index_search_doc(
            &state,
            folder.id,
            &file,
            "MixedScopeTerm 本文です。十分な長さです。",
        );
        for (path, mail_folder, body) in [
            (
                "outlook:store/in-a",
                "受信トレイ",
                "MixedScopeTerm 受信トレイの本文です。十分な長さです。",
            ),
            (
                "outlook:store/in-b",
                "送信済み",
                "MixedScopeTerm 送信済みの秘密本文です。十分な長さです。",
            ),
        ] {
            state
                .db
                .upsert_email_message(
                    path,
                    "store",
                    path,
                    "",
                    mail_folder,
                    "送信者",
                    body,
                    1_700_000_000,
                    "h",
                    "indexed",
                )
                .unwrap();
            let units = crate::extractor::segment_pages(&[body.into()]);
            state
                .mail_backend
                .index_email(
                    path,
                    body,
                    1,
                    20,
                    &units,
                    &crate::search::tantivy_backend::EmailDocMeta {
                        from: "送信者".into(),
                        date_unix: 1_700_000_000,
                        conversation_id: String::new(),
                        folder: mail_folder.into(),
                    },
                )
                .unwrap();
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let scope = format!("{}\nmailfolder:受信トレイ", root.to_string_lossy());
        let allowed = read_with_scope(
            &state,
            &thread.id,
            r#"{"paragraph_id":"outlook:store/in-a#0"}"#,
            Some(&scope),
        );
        assert!(
            allowed.content.contains("受信トレイの本文"),
            "{}",
            allowed.content
        );
        let refused = read_with_scope(
            &state,
            &thread.id,
            r#"{"paragraph_id":"outlook:store/in-b#0"}"#,
            Some(&scope),
        );
        assert_eq!(refused.content, "この段落は検索範囲の外です。");
        assert!(!refused.content.contains("秘密本文"), "{}", refused.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_only_thread_scope_omits_the_totals_line() {
        let dir = test_dir("remote-scope-count");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "RemoteScopeCountTerm 本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"RemoteScopeCountTerm","k":16}"#,
            Some("source:remote"),
        );
        assert!(!found.contains("一致:"), "{found}");
        assert!(!found.contains("このPC:"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_in_scope_id_uses_the_out_of_scope_error() {
        let dir = test_dir("missing-unified");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "MissingUnifiedTerm 本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let missing = root.join("absent.txt");
        let read = read_with_scope(
            &state,
            &thread.id,
            &serde_json::json!({ "paragraph_id": paragraph_id_for(&missing) }).to_string(),
            None,
        );
        assert_eq!(read.content, "この段落は検索範囲の外です。");
        assert!(
            !read.content.contains("索引にありません"),
            "{}",
            read.content
        );
        assert!(!read.content.contains("absent"), "{}", read.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn totals_line(found: &str) -> &str {
        found
            .lines()
            .find(|line| line.starts_with("一致:") || line.starts_with("このPC:"))
            .unwrap_or_else(|| panic!("missing totals line: {found}"))
    }

    fn totals_match_and_shown(found: &str) -> (usize, usize) {
        let line = totals_line(found);
        let matched = line
            .split("段落")
            .next()
            .and_then(|head| head.rsplit(':').next())
            .map(str::trim)
            .map(|n| n.trim_end_matches("以上"))
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("bad match count: {line}"));
        let shown = line
            .split("表示: ")
            .nth(1)
            .and_then(|rest| rest.split("段落").next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("bad shown count: {line}"));
        (matched, shown)
    }

    #[test]
    fn default_k_counts_thirty_files_past_the_display_cap() {
        let dir = test_dir("match-totals-thirty");
        let state = search_test_state(&dir);
        state.settings.write().llm_search_top_k = 16;
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..30 {
            let path = root.join(format!("thirty{n}.txt"));
            let body = format!("ThirtyMatchTerm 資料{n}の本文です。十分な長さの段落です。");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(&state, &thread.id, r#"{"query":"ThirtyMatchTerm"}"#, None);
        assert!(found.contains("一致: 30段落 / 30ファイル。"), "{found}");
        assert!(!found.contains("一致: 24段落"), "{found}");
        assert!(!found.contains("以上"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_index_counts_files_past_the_collapse_window() {
        let dir = test_dir("match-totals-collapse");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..100 {
            let path = root.join(format!("collapse{n}.txt"));
            let body = format!("CollapseMatchTerm 資料{n}の本文です。十分な長さの段落です。");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"CollapseMatchTerm","k":8}"#,
            None,
        );
        assert!(found.contains("一致: 100段落 / 100ファイル。"), "{found}");
        assert!(!found.contains("以上"), "{found}");
        let (matched, shown) = totals_match_and_shown(&found);
        assert_eq!(matched, 100, "{found}");
        assert!(shown < matched, "{found}");
        assert!(matched >= shown, "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_send_seen_hits_count_toward_shown() {
        let dir = test_dir("seen-shown");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "SeenShownTerm 同じ段落の本文です。十分な長さの本文を置きます。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(SendHitMemory::default()));
        let first = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"SeenShownTerm","k":16}"#,
            &memory,
        );
        remember_delivered_hits(&state, &thread.id, &first.consumed, &first.content, &memory);
        let second = search_with_memory(
            &state,
            &thread.id,
            r#"{"query":"SeenShownTerm","k":16}"#,
            &memory,
        );
        assert!(second.content.contains("既読"), "{}", second.content);
        let (_, shown) = totals_match_and_shown(&second.content);
        assert!(shown > 0, "{}", second.content);
        assert!(
            !second.content.contains("表示: 0段落。"),
            "{}",
            second.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferred_folder_relaxed_search_counts_every_shown_hit() {
        let dir = test_dir("prefer-relaxed-count");
        let state = search_test_state(&dir);
        let root = dir.join("docs");
        let alpha = root.join("alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        for n in 0..3 {
            let path = root.join(format!("outer{n}.txt"));
            let body = format!("PreferRelaxA だけの外側資料{n}です。十分な長さです。");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        for n in 0..2 {
            let path = alpha.join(format!("inner{n}.txt"));
            let body = format!("PreferRelaxA だけの優先資料{n}です。十分な長さです。");
            std::fs::write(&path, &body).unwrap();
            index_search_doc(&state, folder.id, &path, &body);
        }
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            &serde_json::json!({
                "query": "PreferRelaxA PreferRelaxB PreferRelaxC",
                "k": 16,
                "path_prefix": alpha.to_string_lossy(),
            })
            .to_string(),
            None,
        );
        assert!(
            found.contains("一致: 5段落 / 5ファイル。表示: 5段落。条件を緩めて検索"),
            "{found}"
        );
        let (matched, shown) = totals_match_and_shown(&found);
        assert!(matched >= shown, "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exact_file_hit_is_not_relaxed_when_mail_search_relaxes() {
        let dir = test_dir("relax-mail-mixed");
        let state = search_test_state(&dir);
        state.settings.write().mail_enabled = true;
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("exact.txt");
        let body = "MixExactA MixExactB MixExactC をすべて含む資料です。十分な長さです。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let mail_path = "outlook:store/mix-relax";
        state
            .db
            .upsert_email_message(
                mail_path,
                "store",
                "entry",
                "",
                "受信トレイ",
                "送信者",
                "MixExactA のメール",
                1_700_000_000,
                "h",
                "indexed",
            )
            .unwrap();
        let units = crate::extractor::segment_pages(&[
            "MixExactA だけのメール本文です。十分な長さです。".into(),
        ]);
        state
            .mail_backend
            .index_email(
                mail_path,
                "MixExactA のメール",
                1,
                20,
                &units,
                &crate::search::tantivy_backend::EmailDocMeta {
                    from: "送信者".into(),
                    date_unix: 1_700_000_000,
                    conversation_id: String::new(),
                    folder: "受信トレイ".into(),
                },
            )
            .unwrap();
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"MixExactA MixExactB MixExactC","k":16}"#,
            None,
        );
        assert!(
            found.contains("exact") || found.contains("MixExactA"),
            "{found}"
        );
        assert!(
            found.contains("メール本文") || found.contains(mail_path),
            "{found}"
        );
        assert!(!found.contains("条件を緩めて検索"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_scoped_sender_search_with_no_hits_emits_zero_line() {
        let dir = test_dir("from-zero-count");
        let state = search_test_state(&dir);
        state.settings.write().mail_enabled = true;
        let root = dir.join("docs");
        let alpha = root.join("alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = alpha.join("memo.txt");
        let body = "FromZeroTerm 案件のメモです。十分な長さです。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let scope = alpha.to_string_lossy().to_string();
        let found = run_search_tool(
            &state,
            &thread.id,
            r#"{"query":"FromZeroTerm","k":16,"from":"いない送信者"}"#,
            Some(&scope),
        );
        assert!(found.contains("一致: 0段落 / 0ファイル。"), "{found}");
        assert!(found.contains("表示: 0段落。"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_search_records_null_match_totals() {
        let dir = test_dir("remote-null-totals");
        let state = search_test_state(&dir);
        state.settings.write().search_mode = "remote".into();
        let root = dir.join("docs");
        std::fs::create_dir_all(&root).unwrap();
        let folder = state.db.add_folder(root.to_str().unwrap(), "").unwrap();
        let path = root.join("memo.txt");
        let body = "RemoteNullTerm 本文です。十分な長さの段落です。";
        std::fs::write(&path, body).unwrap();
        index_search_doc(&state, folder.id, &path, body);
        let thread = state.db.create_llm_thread("調査", true).unwrap();
        let remote = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"RemoteNullTerm","k":16}"#,
            None,
            false,
            "req",
            &HashMap::new(),
        );
        assert!(!remote.content.contains("一致:"), "{}", remote.content);
        assert_eq!(
            remote.search_totals,
            Some(SearchMatchTotals {
                paragraphs: None,
                files: None,
                shown: None,
                at_limit: None,
            })
        );
        state.settings.write().search_mode = "local".into();
        let scoped = execute_tool(
            &state,
            &thread.id,
            TOOL_SEARCH,
            r#"{"query":"RemoteNullTerm","k":16}"#,
            Some("source:remote"),
            false,
            "req",
            &HashMap::new(),
        );
        assert!(!scoped.content.contains("一致:"), "{}", scoped.content);
        assert_eq!(
            scoped.search_totals,
            Some(SearchMatchTotals {
                paragraphs: None,
                files: None,
                shown: None,
                at_limit: None,
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
