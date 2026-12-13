//! Reading order for OCR word boxes.
//!
//! Vertical Japanese is columns from right to left, and top to bottom inside
//! a column. Horizontal text is lines from top to bottom, and left to right
//! inside a line. The engine's own word order is not trusted.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadingOrder {
    Horizontal,
    Vertical,
}

impl ReadingOrder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WordBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LineBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LaidOut {
    pub order: ReadingOrder,
    pub text: String,
    pub lines: Vec<LineBox>,
    pub words: Vec<WordBox>,
}

pub fn layout_words(words: &[WordBox]) -> LaidOut {
    let words: Vec<WordBox> = words
        .iter()
        .filter(|word| !word.text.trim().is_empty() && word.w > 0.0 && word.h > 0.0)
        .cloned()
        .collect();
    if words.is_empty() {
        return LaidOut {
            order: ReadingOrder::Horizontal,
            text: String::new(),
            lines: Vec::new(),
            words,
        };
    }
    let order = choose_order(&words);
    let groups = ordered_groups(&words, order);
    let mut lines = Vec::new();
    let mut parts = Vec::new();
    for group in groups {
        let text = join_group(&words, &group);
        if text.is_empty() {
            continue;
        }
        lines.push(line_box(&text, &words, &group));
        parts.push(text);
    }
    LaidOut {
        order,
        text: parts.join("\n"),
        lines,
        words,
    }
}

pub fn boxes_json(laid: &LaidOut) -> String {
    serde_json::to_string(laid).unwrap_or_else(|_| "{}".into())
}

fn choose_order(words: &[WordBox]) -> ReadingOrder {
    if words.len() == 1 {
        return if words[0].h > words[0].w * 1.2 {
            ReadingOrder::Vertical
        } else {
            ReadingOrder::Horizontal
        };
    }
    let columns = cluster(words, true);
    let lines = cluster(words, false);
    let vertical_gap = median_inner_gap(words, &columns, true);
    let horizontal_gap = median_inner_gap(words, &lines, false);
    let tall = words.iter().filter(|word| word.h > word.w * 1.2).count();
    let wide = words.iter().filter(|word| word.w > word.h * 1.2).count();
    match (vertical_gap, horizontal_gap) {
        (Some(vertical), Some(horizontal)) if vertical < horizontal * 0.85 => {
            ReadingOrder::Vertical
        }
        (Some(vertical), Some(horizontal)) if horizontal < vertical * 0.85 => {
            ReadingOrder::Horizontal
        }
        (None, Some(_)) if tall * 2 >= words.len() && tall >= wide => ReadingOrder::Vertical,
        (Some(_), None) if wide * 2 >= words.len() && wide > tall => ReadingOrder::Horizontal,
        (None, Some(_)) => ReadingOrder::Horizontal,
        (Some(_), None) => ReadingOrder::Vertical,
        _ if tall * 2 >= words.len() && tall > wide => ReadingOrder::Vertical,
        _ => ReadingOrder::Horizontal,
    }
}

fn ordered_groups(words: &[WordBox], order: ReadingOrder) -> Vec<Vec<usize>> {
    match order {
        ReadingOrder::Vertical => {
            let mut columns = cluster(words, true);
            columns
                .sort_by(|a, b| group_edge(words, b, true).total_cmp(&group_edge(words, a, true)));
            for column in &mut columns {
                column.sort_by(|&a, &b| words[a].y.total_cmp(&words[b].y));
            }
            columns
        }
        ReadingOrder::Horizontal => {
            let mut lines = cluster(words, false);
            lines.sort_by(|a, b| {
                group_edge(words, a, false).total_cmp(&group_edge(words, b, false))
            });
            for line in &mut lines {
                line.sort_by(|&a, &b| words[a].x.total_cmp(&words[b].x));
            }
            lines
        }
    }
}

fn cluster(words: &[WordBox], by_x: bool) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..words.len()).collect();
    order.sort_by(|&a, &b| {
        if by_x {
            words[a].x.total_cmp(&words[b].x)
        } else {
            words[a].y.total_cmp(&words[b].y)
        }
    });
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for index in order {
        if let Some(group) = groups
            .iter_mut()
            .find(|group| overlaps_group(words, group, index, by_x))
        {
            group.push(index);
        } else {
            groups.push(vec![index]);
        }
    }
    groups
}

fn overlaps_group(words: &[WordBox], group: &[usize], index: usize, by_x: bool) -> bool {
    let (start, end) = interval(&words[index], by_x);
    let mut group_start = f32::MAX;
    let mut group_end = f32::MIN;
    for &other in group {
        let (item_start, item_end) = interval(&words[other], by_x);
        group_start = group_start.min(item_start);
        group_end = group_end.max(item_end);
    }
    let overlap = (end.min(group_end) - start.max(group_start)).max(0.0);
    let smaller = (end - start).min(group_end - group_start).max(0.1);
    overlap / smaller >= 0.4
}

fn interval(word: &WordBox, by_x: bool) -> (f32, f32) {
    if by_x {
        (word.x, word.x + word.w)
    } else {
        (word.y, word.y + word.h)
    }
}

fn median_inner_gap(words: &[WordBox], groups: &[Vec<usize>], columns: bool) -> Option<f32> {
    let mut gaps = Vec::new();
    for group in groups {
        if group.len() < 2 {
            continue;
        }
        let mut indexes = group.clone();
        if columns {
            indexes.sort_by(|&a, &b| words[a].y.total_cmp(&words[b].y));
        } else {
            indexes.sort_by(|&a, &b| words[a].x.total_cmp(&words[b].x));
        }
        for pair in indexes.windows(2) {
            let gap = if columns {
                words[pair[1]].y - (words[pair[0]].y + words[pair[0]].h)
            } else {
                words[pair[1]].x - (words[pair[0]].x + words[pair[0]].w)
            };
            gaps.push(gap.max(0.0));
        }
    }
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_by(|a, b| a.total_cmp(b));
    Some(gaps[gaps.len() / 2])
}

fn group_edge(words: &[WordBox], group: &[usize], by_x: bool) -> f32 {
    group
        .iter()
        .map(|&index| if by_x { words[index].x } else { words[index].y })
        .fold(f32::MAX, f32::min)
}

fn join_group(words: &[WordBox], indexes: &[usize]) -> String {
    let mut out = String::new();
    for &index in indexes {
        let text = words[index].text.trim();
        if text.is_empty() {
            continue;
        }
        if !out.is_empty() && needs_space(&out, text) {
            out.push(' ');
        }
        out.push_str(text);
    }
    out
}

fn needs_space(prev: &str, next: &str) -> bool {
    match (prev.chars().last(), next.chars().next()) {
        (Some(left), Some(right)) if is_ascii_word(left) && is_ascii_word(right) => true,
        _ => false,
    }
}

fn is_ascii_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
}

fn line_box(text: &str, words: &[WordBox], indexes: &[usize]) -> LineBox {
    let mut x = f32::MAX;
    let mut y = f32::MAX;
    let mut right = f32::MIN;
    let mut bottom = f32::MIN;
    for &index in indexes {
        x = x.min(words[index].x);
        y = y.min(words[index].y);
        right = right.max(words[index].x + words[index].w);
        bottom = bottom.max(words[index].y + words[index].h);
    }
    LineBox {
        text: text.to_string(),
        x,
        y,
        w: (right - x).max(0.0),
        h: (bottom - y).max(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, x: f32, y: f32) -> WordBox {
        WordBox {
            text: text.into(),
            x,
            y,
            w: 20.0,
            h: 20.0,
        }
    }

    #[test]
    fn vertical_japanese_reads_columns_right_to_left_then_top_to_bottom() {
        let words = vec![
            word("あ", 100.0, 10.0),
            word("い", 100.0, 40.0),
            word("う", 40.0, 10.0),
            word("え", 40.0, 40.0),
        ];
        let laid = layout_words(&words);
        assert_eq!(laid.order, ReadingOrder::Vertical);
        assert_eq!(laid.text, "あい\nうえ");
        assert_eq!(laid.lines.len(), 2);
        assert!(laid.lines[0].x > laid.lines[1].x);
    }

    #[test]
    fn a_single_vertical_column_is_top_to_bottom() {
        let words = vec![
            word("下", 10.0, 80.0),
            word("上", 10.0, 10.0),
            word("中", 10.0, 40.0),
        ];
        let laid = layout_words(&words);
        assert_eq!(laid.order, ReadingOrder::Vertical);
        assert_eq!(laid.text, "上中下");
    }

    #[test]
    fn tall_columns_are_right_to_left_even_without_inner_gaps() {
        let words = vec![
            WordBox {
                text: "あい".into(),
                x: 100.0,
                y: 0.0,
                w: 30.0,
                h: 80.0,
            },
            WordBox {
                text: "うえ".into(),
                x: 20.0,
                y: 0.0,
                w: 30.0,
                h: 80.0,
            },
        ];
        let laid = layout_words(&words);
        assert_eq!(laid.order, ReadingOrder::Vertical);
        assert_eq!(laid.text, "あい\nうえ");
    }

    #[test]
    fn horizontal_japanese_reads_left_to_right_then_the_next_line() {
        let words = vec![
            word("こ", 0.0, 0.0),
            word("ん", 24.0, 0.0),
            word("に", 48.0, 0.0),
            word("ち", 0.0, 40.0),
            word("は", 24.0, 40.0),
        ];
        let laid = layout_words(&words);
        assert_eq!(laid.order, ReadingOrder::Horizontal);
        assert_eq!(laid.text, "こんに\nちは");
    }

    #[test]
    fn horizontal_ascii_keeps_a_space_between_words() {
        let words = vec![
            WordBox {
                text: "World".into(),
                x: 80.0,
                y: 0.0,
                w: 50.0,
                h: 16.0,
            },
            WordBox {
                text: "Hello".into(),
                x: 0.0,
                y: 0.0,
                w: 50.0,
                h: 16.0,
            },
        ];
        let laid = layout_words(&words);
        assert_eq!(laid.order, ReadingOrder::Horizontal);
        assert_eq!(laid.text, "Hello World");
    }

    #[test]
    fn saved_boxes_keep_word_positions() {
        let laid = layout_words(&[word("左", 10.0, 0.0), word("右", 80.0, 0.0)]);
        let json = boxes_json(&laid);
        assert!(
            json.contains("\"x\":10") || json.contains("\"x\":10.0"),
            "{json}"
        );
        assert!(json.contains("左"), "{json}");
        assert!(json.contains("horizontal"), "{json}");
    }
}
