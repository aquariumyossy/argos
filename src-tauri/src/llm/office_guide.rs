//! Word / Excel formatting rules. Sent only when the model calls `read_usage`
//! with `topic` = `office`, not on every chat request.

/// Edit-time cautions kept out of the compact tool schema. Stable text only.
pub fn edit_office_policy() -> &'static str {
    "edit_office の注意。元の添付は変えない。最初は新規保存し、同じ会話の続きは、元のファイル名を渡しても、前回の編集済みファイルに上書きする。別の会話のファイルは上書きしない。fresh で元の版からやり直す。編集の確認は取らない。overwrite は利用者が同意したときだけ。\
指定しなかった書式は残す。番号は legal_level。本文外。階層は飛ばさない。編集は1回の呼び出しにすべて入れる。.doc と .xls は対象外。検索フォルダは編集できない。\
文書プロパティの作成者（dc:creator）と最終更新者（cp:lastModifiedBy）は creator、clear_creator、last_modified_by、clear_last_modified_by のときだけ変える。本文の置換が同じ名前に当たっても、この2項目は変えない。\
作成者と最終更新者を変えるか、何を書くかが利用者の指示から明らかでないときは、名前を推測して入れたり消したりせず、チャットで利用者に聞いてください。\
Excel は数値のセルも置換できる。計算式の入ったセルは変えない（頼まれたときだけ下の replace_formula）。\
位置指定は、添付や編集結果の【構造】の番号を使う。targets は Word が {index: P番号, text} か {table, row, column, text}（セル内の1段落だけは line も）、Excel が {sheet, cell, value}（sheet 省略は開くシート）。\
Excel の数式は {cell, formula}。計算式のセルを値か別の数式にするときは、その要素に replace_formula: true。\
Word の行・段落を増やすのは operations の {op: \"clone\", table, row, texts: [左の列から。null は元のまま]} か {op: \"clone\", index, text}、削除は op: \"delete\"。番号は操作前の構造。結合セル・行をまたぐフィールド・変更履歴のある所はできない。\
Word の数式フィールドを文字にする freeze_formulas: true は頼まれたときだけ。表示値だけの置換は数式の更新で元に戻る。\
filename があるときは同名の添付や別の cite_no より優先する。候補が複数なら呼ばず、名前・種類・更新日時を挙げて利用者に聞く。保存したファイル名を答えに書く。"
}

/// Stable text. Do not interpolate per request; prompt caching depends on it.
pub fn office_format_guide() -> &'static str {
    "Word と Excel の書式。create_docx、create_xlsx、edit_office で使う。\
指定しなかった書式は、新規では従来どおり、編集では残す。Word の項目を Excel に、Excel の項目を Word に渡すと失敗する。\
見出しの番号は legal_level（1〜5）に付け、本文の paragraph には付けない。階層は飛ばさない。\
level を省略した見出しは 1→見出し1、2→見出し2、3〜5→見出し3。見た目の level は 1〜3。\
形式は heading_numbers。まず利用者の指示、次に利用者のノートの手順、どちらも無ければ文書の種類で決める。\
契約・規程は第1条が多い。訴訟文書は第1、1、(1)、ア、(ア) が多い。\
省略すると従来の第1、1、(1)、ア、(ア)。heading_numbers を渡した階層だけ変え、無ければ文書の形式を残す。\
第1条は {\"level\":1,\"format\":\"decimal\",\"prefix\":\"第\",\"suffix\":\"条\"}。\
番号の直後には全角スペースを付ける。suffix が空白で終わるときは足さない。付けないときは space を false。\
format は decimal、decimalFullWidth（全角数字）、aiueo、aiueoFullWidth、iroha、irohaFullWidth、\
japaneseCounting（漢数字）、japaneseLegal、upperLetter、lowerLetter、upperRoman、lowerRoman、\
decimalEnclosedParen、decimalEnclosedCircle。\
create_docx の blocks の type は heading、paragraph、bullets、numbered、table、page_break。\
例: {\"type\":\"heading\",\"legal_level\":1,\"text\":\"趣旨\"}。restart が true なら番号を 1 に戻す。\
用紙は page。paper は A4、A3、B5（JIS B5）、Letter。orientation は portrait か landscape。\
余白は margin_mm、または上下左右を別々に mm。chars_per_line は 1 行の字数（例: 37）。lines_per_page は 1 ページの行数（例: 26）。\
行数を指定すると本文は 1 行送り、段落後は 0。字数と行数は、その用紙の幅で入る。\
ページ番号は page_number。\"center\" や \"right\"、または {position, format}。\
format は plain、dash（- 1 -）、fraction（1 / N）、または {page} と {pages}。\
書体は font。日本語は east_asia_font。省略時は font と同じ。size は本文のポイント。\
legal_level の見出しもそのサイズ。番号なし見出しの文字サイズは変えない。\
編集で font を渡すと文書と見出しスタイルの書体は変わる。記号フォント、コード用フォント、箇条書きの記号は変えない。\
編集の size は本文。見出し・タイトルと、本文より 4pt 以上大きい文字は変えない。\
段落の字下げは first_line_mm と hanging_mm を同時に使わない。indent_left_chars と mm 指定も同時に使わない。\
line_spacing は倍率、line_spacing_pt は固定のポイント。同時に使わない。\
表の罫線は single（省略時）、double、none。列幅は widths_mm。先頭行は header を false にしない限り見出し。\
Excel のセル format は yen、comma、date、era（和暦。元年）。font と size はブック。\
sheets は name、rows、columns（列幅。col は A、width は Excel の文字幅）、heights（行の高さ pt）、freeze（固定する先頭行数）、\
merges（例: A1:C1）、print（paper は A4、A3、B4、B5、Letter。orientation、fit_width、fit_height、area）、\
cells（range に bold、fill、border、align、valign、wrap、format、font、size）。\
数式は =SUM(A1:A3) のように = で始め、ファイルを開いたときに計算される。計算式の入ったセルは edit_office の置換で変えない。"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_policy_holds_creator_and_overwrite_rules() {
        let policy = edit_office_policy();
        assert!(policy.contains("overwrite は利用者が同意したときだけ"));
        assert!(policy.contains("dc:creator"));
        for needle in [
            "targets",
            "replace_formula: true",
            "operations",
            "freeze_formulas: true",
            "texts",
        ] {
            assert!(policy.contains(needle), "{needle}");
        }
    }

    #[test]
    fn guide_holds_the_numbering_and_layout_rules() {
        let text = office_format_guide();
        for needle in [
            "legal_level",
            "heading_numbers",
            "decimalFullWidth",
            "第1条",
            "chars_per_line は 1 行の字数（例: 37）",
            "lines_per_page は 1 ページの行数（例: 26）",
            "行数を指定すると本文は 1 行送り、段落後は 0",
            "first_line_mm",
            "hanging_mm",
            "箇条書きの記号は変えない",
            "width は Excel の文字幅",
            "era（和暦。元年）",
            "=SUM(A1:A3)",
        ] {
            assert!(text.contains(needle), "{needle}");
        }
    }
}
