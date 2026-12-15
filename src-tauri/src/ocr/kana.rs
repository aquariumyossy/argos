//! Half-width katakana from bank passbooks, including a dakuten or handakuten
//! printed as its own character (`ﾌﾞ` → `ブ`).
//!
//! Recognized text is rewritten when it is stored. A search query that still
//! contains half-width kana is matched against both that spelling and this
//! full-width form, so pages indexed earlier stay findable. The search schema
//! is not changed and files are not reindexed.

/// Map half-width kana to full-width, and fold a following voiced-sound mark
/// into the preceding kana.
pub fn normalize_halfwidth_kana(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let base = map_halfwidth(chars[index]);
        let mark_at = mark_index(&chars, index + 1);
        if let Some(mark_at) = mark_at {
            let composed = if is_dakuten(chars[mark_at]) {
                with_dakuten(base)
            } else if is_handakuten(chars[mark_at]) {
                with_handakuten(base)
            } else {
                None
            };
            if let Some(composed) = composed {
                out.push(composed);
                index = mark_at + 1;
                continue;
            }
        }
        out.push(base);
        index += 1;
    }
    out
}

/// A voiced or semi-voiced mark, optionally after one space the OCR inserted.
fn mark_index(chars: &[char], start: usize) -> Option<usize> {
    if start >= chars.len() {
        return None;
    }
    if is_voice_mark(chars[start]) {
        return Some(start);
    }
    if start + 1 < chars.len() && is_thin_space(chars[start]) && is_voice_mark(chars[start + 1]) {
        return Some(start + 1);
    }
    None
}

fn is_thin_space(ch: char) -> bool {
    matches!(ch, ' ' | '\u{3000}' | '\t')
}

fn is_voice_mark(ch: char) -> bool {
    is_dakuten(ch) || is_handakuten(ch)
}

fn is_dakuten(ch: char) -> bool {
    matches!(ch, '\u{FF9E}' | '\u{309B}' | '\u{3099}')
}

fn is_handakuten(ch: char) -> bool {
    matches!(ch, '\u{FF9F}' | '\u{309C}' | '\u{309A}')
}

fn map_halfwidth(ch: char) -> char {
    match ch {
        '\u{FF61}' => '。',
        '\u{FF62}' => '「',
        '\u{FF63}' => '」',
        '\u{FF64}' => '、',
        '\u{FF65}' => '・',
        '\u{FF66}' => 'ヲ',
        '\u{FF67}' => 'ァ',
        '\u{FF68}' => 'ィ',
        '\u{FF69}' => 'ゥ',
        '\u{FF6A}' => 'ェ',
        '\u{FF6B}' => 'ォ',
        '\u{FF6C}' => 'ャ',
        '\u{FF6D}' => 'ュ',
        '\u{FF6E}' => 'ョ',
        '\u{FF6F}' => 'ッ',
        '\u{FF70}' => 'ー',
        '\u{FF71}' => 'ア',
        '\u{FF72}' => 'イ',
        '\u{FF73}' => 'ウ',
        '\u{FF74}' => 'エ',
        '\u{FF75}' => 'オ',
        '\u{FF76}' => 'カ',
        '\u{FF77}' => 'キ',
        '\u{FF78}' => 'ク',
        '\u{FF79}' => 'ケ',
        '\u{FF7A}' => 'コ',
        '\u{FF7B}' => 'サ',
        '\u{FF7C}' => 'シ',
        '\u{FF7D}' => 'ス',
        '\u{FF7E}' => 'セ',
        '\u{FF7F}' => 'ソ',
        '\u{FF80}' => 'タ',
        '\u{FF81}' => 'チ',
        '\u{FF82}' => 'ツ',
        '\u{FF83}' => 'テ',
        '\u{FF84}' => 'ト',
        '\u{FF85}' => 'ナ',
        '\u{FF86}' => 'ニ',
        '\u{FF87}' => 'ヌ',
        '\u{FF88}' => 'ネ',
        '\u{FF89}' => 'ノ',
        '\u{FF8A}' => 'ハ',
        '\u{FF8B}' => 'ヒ',
        '\u{FF8C}' => 'フ',
        '\u{FF8D}' => 'ヘ',
        '\u{FF8E}' => 'ホ',
        '\u{FF8F}' => 'マ',
        '\u{FF90}' => 'ミ',
        '\u{FF91}' => 'ム',
        '\u{FF92}' => 'メ',
        '\u{FF93}' => 'モ',
        '\u{FF94}' => 'ヤ',
        '\u{FF95}' => 'ユ',
        '\u{FF96}' => 'ヨ',
        '\u{FF97}' => 'ラ',
        '\u{FF98}' => 'リ',
        '\u{FF99}' => 'ル',
        '\u{FF9A}' => 'レ',
        '\u{FF9B}' => 'ロ',
        '\u{FF9C}' => 'ワ',
        '\u{FF9D}' => 'ン',
        '\u{FF9E}' => '゛',
        '\u{FF9F}' => '゜',
        other => other,
    }
}

fn with_dakuten(ch: char) -> Option<char> {
    Some(match ch {
        'か' => 'が',
        'き' => 'ぎ',
        'く' => 'ぐ',
        'け' => 'げ',
        'こ' => 'ご',
        'さ' => 'ざ',
        'し' => 'じ',
        'す' => 'ず',
        'せ' => 'ぜ',
        'そ' => 'ぞ',
        'た' => 'だ',
        'ち' => 'ぢ',
        'つ' => 'づ',
        'て' => 'で',
        'と' => 'ど',
        'は' => 'ば',
        'ひ' => 'び',
        'ふ' => 'ぶ',
        'へ' => 'べ',
        'ほ' => 'ぼ',
        'う' => 'ゔ',
        'カ' => 'ガ',
        'キ' => 'ギ',
        'ク' => 'グ',
        'ケ' => 'ゲ',
        'コ' => 'ゴ',
        'サ' => 'ザ',
        'シ' => 'ジ',
        'ス' => 'ズ',
        'セ' => 'ゼ',
        'ソ' => 'ゾ',
        'タ' => 'ダ',
        'チ' => 'ヂ',
        'ツ' => 'ヅ',
        'テ' => 'デ',
        'ト' => 'ド',
        'ハ' => 'バ',
        'ヒ' => 'ビ',
        'フ' => 'ブ',
        'ヘ' => 'ベ',
        'ホ' => 'ボ',
        'ウ' => 'ヴ',
        _ => return None,
    })
}

fn with_handakuten(ch: char) -> Option<char> {
    Some(match ch {
        'は' => 'ぱ',
        'ひ' => 'ぴ',
        'ふ' => 'ぷ',
        'へ' => 'ぺ',
        'ほ' => 'ぽ',
        'ハ' => 'パ',
        'ヒ' => 'ピ',
        'フ' => 'プ',
        'ヘ' => 'ペ',
        'ホ' => 'ポ',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halfwidth_kana_and_a_separate_dakuten_become_fullwidth() {
        assert_eq!(normalize_halfwidth_kana("ﾌﾞ"), "ブ");
        assert_eq!(normalize_halfwidth_kana("ﾊﾟ"), "パ");
        assert_eq!(normalize_halfwidth_kana("ｶﾞ"), "ガ");
        assert_eq!(normalize_halfwidth_kana("ｳﾞ"), "ヴ");
        assert_eq!(normalize_halfwidth_kana("ﾌ ﾞ"), "ブ");
        assert_eq!(normalize_halfwidth_kana("フ゛"), "ブ");
        assert_eq!(normalize_halfwidth_kana("ふ゛"), "ぶ");
        assert_eq!(normalize_halfwidth_kana("は゜"), "ぱ");
        assert_eq!(normalize_halfwidth_kana("残高ﾌﾞ 1,000"), "残高ブ 1,000");
        assert_eq!(normalize_halfwidth_kana("ｱｲｳｴｵｶﾞ"), "アイウエオガ");
        assert_eq!(
            normalize_halfwidth_kana("ﾌﾞ"),
            normalize_halfwidth_kana("ブ")
        );
        assert_eq!(normalize_halfwidth_kana("ブ"), "ブ");
        assert_eq!(normalize_halfwidth_kana("１２３Ａ"), "１２３Ａ");
        assert_eq!(normalize_halfwidth_kana("ｱﾞ"), "ア゛");
        assert_eq!(normalize_halfwidth_kana("ﾞ"), "゛");
        assert_eq!(normalize_halfwidth_kana("ﾌ\nﾞ"), "フ\n゛");
        assert_eq!(normalize_halfwidth_kana("ｼﾞｭｳ"), "ジュウ");
        assert_eq!(normalize_halfwidth_kana("ｼﾞﾕｳ"), "ジユウ");
    }
}
