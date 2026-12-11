//! Excel number-format rendering for the spreadsheet preview.
//!
//! Locale tags (`[$-ja-JP]`, `[$-411]`, `[$-F800]`, `[$-F400]`), currency tags
//! (`[$¥-411]`, `[$$-409]`), and color tags are handled. Japanese era codes and
//! ordinary number sections are rendered. Scientific notation and fractions stay
//! unsupported so the preview can still say that something was left out.

use calamine::{ExcelDateTime, ExcelDateTimeType};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rendered {
    pub text: String,
    pub red: bool,
    pub handled: bool,
}

impl Rendered {
    fn ok(text: String, red: bool) -> Self {
        Self {
            text,
            red,
            handled: true,
        }
    }

    fn unsupported(text: String) -> Self {
        Self {
            text,
            red: false,
            handled: false,
        }
    }

    pub(super) fn plain(text: String, handled: bool) -> Self {
        Self {
            text,
            red: false,
            handled,
        }
    }
}

/// Built-in format ids Excel defines for the Japanese locale.
pub(super) fn ja_builtin_format(id: u32) -> Option<&'static str> {
    Some(match id {
        27 | 36 | 50 | 57 => "[$-411]ge.m.d",
        28 | 29 | 51 | 54 | 58 => "[$-411]ggge\"年\"m\"月\"d\"日\"",
        30 => "m/d/yy",
        31 => "yyyy\"年\"m\"月\"d\"日\"",
        32 => "h\"時\"mm\"分\"",
        33 => "h\"時\"mm\"分\"ss\"秒\"",
        34 | 52 | 55 => "yyyy\"年\"m\"月\"",
        35 | 53 | 56 => "m\"月\"d\"日\"",
        _ => return None,
    })
}

/// Scientific notation and fractions are the codes this preview still skips.
/// A date or elapsed-time code is not scientific just because it contains `e-`.
pub(super) fn is_unsupported_format(code: &str) -> bool {
    let mut chars = code.chars().peekable();
    let mut in_quote = false;
    let mut prev = ' ';
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                chars.next();
            }
            '[' if !in_quote => {
                let mut tag = String::new();
                for n in chars.by_ref() {
                    if n == ']' {
                        break;
                    }
                    tag.push(n);
                }
                if tag_looks_like_condition(&tag) && parse_condition(&tag).is_none() {
                    return true;
                }
            }
            '?' if !in_quote => return true,
            'e' | 'E' if !in_quote => {
                // `ge-m-d` is an era date. `0.00E+00` is scientific.
                if matches!(chars.peek(), Some('+' | '-'))
                    && matches!(prev, '0' | '#' | '?' | '.' | '1'..='9')
                {
                    return true;
                }
                prev = c;
            }
            _ => {
                if !in_quote && !c.is_whitespace() {
                    prev = c;
                }
            }
        }
    }
    false
}

pub(super) fn is_general_format(code: &str) -> bool {
    let positive = split_sections(code).into_iter().next().unwrap_or_default();
    let (cleaned, _, _) = preprocess_section(&positive);
    let trimmed = cleaned.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("general")
        || trimmed == "G/標準"
        || trimmed == "@"
}

pub(super) fn render_code(code: &str, value: f64, is_1904: bool) -> Rendered {
    if !value.is_finite() {
        return Rendered::ok(String::new(), false);
    }
    if is_unsupported_format(code) {
        return Rendered::unsupported(plain_number(value));
    }
    let sections = split_sections(code);
    let Some((section_owned, abs_value)) = pick_number_section(&sections, value) else {
        return Rendered::unsupported(plain_number(value));
    };
    let section = section_owned.as_str();
    if section_is_blank(section) {
        return Rendered::ok(String::new(), false);
    }
    let number = if abs_value { value.abs() } else { value };
    let single = sections.len() == 1 && !section_has_condition(section);
    render_section(section, number, abs_value, single, is_1904)
}

pub(super) fn render_code_text(code: &str, text: &str) -> Rendered {
    let sections = split_sections(code);
    let body = if sections.len() >= 4 {
        sections[3].as_str()
    } else {
        sections
            .iter()
            .rev()
            .find(|section| section.contains('@'))
            .map(String::as_str)
            .unwrap_or("")
    };
    if body.is_empty() || !body.contains('@') {
        return Rendered::ok(text.to_string(), false);
    }
    let (cleaned, red, _) = preprocess_section(body);
    Rendered::ok(apply_text_section(&cleaned, text), red)
}

fn render_section(
    section: &str,
    value: f64,
    from_negative_section: bool,
    single_section: bool,
    is_1904: bool,
) -> Rendered {
    if section_is_text_only(section) {
        return Rendered::ok(plain_number(value), false);
    }
    if section_is_system_long_date(section) {
        return render_date_code("yyyy\"年\"m\"月\"d\"日\"", value, is_1904, false, false);
    }
    if section_is_system_long_time(section) {
        return render_date_code("h:mm:ss", value, is_1904, false, false);
    }
    if section_has_elapsed(section) {
        return render_elapsed(section, value);
    }
    let (body, red, system) = preprocess_section(section);
    if let Some((before, after)) = split_general_token(&body) {
        let shown = render_general_placeholder(
            &before,
            &after,
            value,
            from_negative_section,
            single_section,
        );
        return Rendered::ok(shown, red);
    }
    if is_date_body(&body) {
        return render_date_code(&body, value, is_1904, red, section_has_gannen(section));
    }
    match system {
        SystemFormat::LongDate => {
            render_date_code("yyyy\"年\"m\"月\"d\"日\"", value, is_1904, red, false)
        }
        SystemFormat::LongTime => render_date_code("h:mm:ss", value, is_1904, red, false),
        SystemFormat::None => match render_number_body(&body, value, from_negative_section, single_section)
        {
            Some(text) => Rendered::ok(text, red),
            None => Rendered::unsupported(plain_number(value)),
        },
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SystemFormat {
    None,
    LongDate,
    LongTime,
}

fn section_is_system_long_date(section: &str) -> bool {
    let flat = strip_wrappers(section);
    flat.eq_ignore_ascii_case("[$-F800]") || flat.eq_ignore_ascii_case("[$-x-sysdate]")
}

fn section_is_system_long_time(section: &str) -> bool {
    let flat = strip_wrappers(section);
    flat.eq_ignore_ascii_case("[$-F400]") || flat.eq_ignore_ascii_case("[$-x-systime]")
}

fn strip_wrappers(section: &str) -> String {
    section.chars().filter(|c| !c.is_whitespace()).collect()
}

fn section_is_blank(section: &str) -> bool {
    section.trim().is_empty()
}

fn section_has_elapsed(section: &str) -> bool {
    scan_brackets(section).any(|tag| elapsed_unit(&tag).is_some())
}

fn elapsed_unit(tag: &str) -> Option<(char, u8)> {
    let lower = tag.trim().trim_start_matches('+').to_ascii_lowercase();
    if lower.is_empty() || !lower.chars().all(|c| c == lower.chars().next().unwrap_or(' ')) {
        return None;
    }
    let kind = lower.chars().next()?;
    if !matches!(kind, 'h' | 'm' | 's') || lower.len() > 2 {
        return None;
    }
    Some((kind, lower.len() as u8))
}

fn scan_brackets(section: &str) -> impl Iterator<Item = String> + '_ {
    let mut chars = section.chars().peekable();
    let mut tags = Vec::new();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                chars.next();
            }
            '[' if !in_quote => {
                let mut tag = String::new();
                for n in chars.by_ref() {
                    if n == ']' {
                        break;
                    }
                    tag.push(n);
                }
                tags.push(tag);
            }
            _ => {}
        }
    }
    tags.into_iter()
}

#[derive(Clone, Copy)]
enum CondOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

struct Cond {
    op: CondOp,
    n: f64,
}

impl Cond {
    fn matches(&self, value: f64) -> bool {
        match self.op {
            CondOp::Lt => value < self.n,
            CondOp::Le => value <= self.n,
            CondOp::Gt => value > self.n,
            CondOp::Ge => value >= self.n,
            CondOp::Eq => (value - self.n).abs() < 1e-9,
            CondOp::Ne => (value - self.n).abs() >= 1e-9,
        }
    }
}

fn tag_looks_like_condition(tag: &str) -> bool {
    let t = tag.trim();
    t.starts_with('<') || t.starts_with('>') || t.starts_with('=')
}

fn parse_condition(tag: &str) -> Option<Cond> {
    let t = tag.trim();
    let (op, rest) = if let Some(rest) = t.strip_prefix("<=") {
        (CondOp::Le, rest)
    } else if let Some(rest) = t.strip_prefix(">=") {
        (CondOp::Ge, rest)
    } else if let Some(rest) = t.strip_prefix("<>") {
        (CondOp::Ne, rest)
    } else if let Some(rest) = t.strip_prefix('<') {
        (CondOp::Lt, rest)
    } else if let Some(rest) = t.strip_prefix('>') {
        (CondOp::Gt, rest)
    } else {
        let rest = t.strip_prefix('=')?;
        (CondOp::Eq, rest)
    };
    let n = rest.trim().parse::<f64>().ok()?;
    if !n.is_finite() {
        return None;
    }
    Some(Cond { op, n })
}

fn section_has_condition(section: &str) -> bool {
    peel_conditions(section).0.is_some()
}

/// Drop a leading `[<=n]` (and similar) and keep color or locale tags.
fn peel_conditions(section: &str) -> (Option<Cond>, String) {
    let mut rest = section;
    let mut cond = None;
    let mut out = String::new();
    loop {
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('[') {
            out.push_str(rest);
            break;
        }
        let Some(end) = trimmed.find(']') else {
            out.push_str(rest);
            break;
        };
        let tag = &trimmed[1..end];
        let after = &trimmed[end + 1..];
        if cond.is_none() && tag_looks_like_condition(tag) {
            cond = parse_condition(tag);
            rest = after;
            continue;
        }
        let skipped = rest.len() - trimmed.len();
        out.push_str(&rest[..skipped]);
        out.push('[');
        out.push_str(tag);
        out.push(']');
        rest = after;
    }
    (cond, out)
}

fn section_is_text_only(section: &str) -> bool {
    let (_, body) = peel_conditions(section);
    let (body, _, _) = preprocess_section(&body);
    if !body.contains('@') {
        return false;
    }
    let mut chars = body.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                chars.next();
            }
            '0' | '#' | '?' | 'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S'
                if !in_quote =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

fn render_elapsed(section: &str, serial: f64) -> Rendered {
    let (body, red, _) = preprocess_keeping_elapsed(section);
    let tokens = tokenize_elapsed(&body);
    let has_seconds = tokens.iter().any(|tok| {
        matches!(
            tok,
            ETok::ElapsedS(_) | ETok::Sec(_)
        )
    });
    let has_minutes = tokens.iter().any(|tok| {
        matches!(tok, ETok::ElapsedM(_) | ETok::Min(_))
    });
    let neg = serial.is_sign_negative();
    let serial = serial.abs();
    let (hours, mins, secs, total_m, total_s) = if has_seconds {
        let total = (serial * 86_400.0).round() as i64;
        (
            total / 3600,
            (total / 60) % 60,
            total % 60,
            total / 60,
            total,
        )
    } else if has_minutes {
        let total = (serial * 1_440.0).round() as i64;
        (total / 60, total % 60, 0, total, total * 60)
    } else {
        let total = (serial * 24.0).round() as i64;
        (total, 0, 0, total * 60, total * 3600)
    };
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    for tok in tokens {
        match tok {
            ETok::ElapsedH(w) => out.push_str(&pad_i64(hours, w)),
            ETok::ElapsedM(w) => out.push_str(&pad_i64(total_m, w)),
            ETok::ElapsedS(w) => out.push_str(&pad_i64(total_s, w)),
            ETok::Hour(w) => out.push_str(&pad_i64(hours % 24, w)),
            ETok::Min(w) => out.push_str(&pad_i64(mins, w)),
            ETok::Sec(w) => out.push_str(&pad_i64(secs, w)),
            ETok::Lit(text) => out.push_str(&text),
        }
    }
    Rendered::ok(out, red)
}

enum ETok {
    ElapsedH(u8),
    ElapsedM(u8),
    ElapsedS(u8),
    Hour(u8),
    Min(u8),
    Sec(u8),
    Lit(String),
}

fn preprocess_keeping_elapsed(section: &str) -> (String, bool, SystemFormat) {
    let mut out = String::new();
    let mut red = false;
    let mut system = SystemFormat::None;
    let mut chars = section.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quote = !in_quote;
                out.push('"');
            }
            '\\' if !in_quote => {
                out.push('\\');
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '[' if !in_quote => {
                let mut tag = String::new();
                for n in chars.by_ref() {
                    if n == ']' {
                        break;
                    }
                    tag.push(n);
                }
                if let Some((kind, width)) = elapsed_unit(&tag) {
                    out.push('\u{E000}');
                    out.push(kind);
                    out.push(char::from(b'0' + width));
                    continue;
                }
                match classify_tag(&tag) {
                    Tag::Red => red = true,
                    Tag::Ignore => {}
                    Tag::LongDate => system = SystemFormat::LongDate,
                    Tag::LongTime => system = SystemFormat::LongTime,
                    Tag::Literal(text) => out.push_str(&text),
                }
            }
            _ => out.push(c),
        }
    }
    (out, red, system)
}

fn tokenize_elapsed(body: &str) -> Vec<ETok> {
    let mut out = Vec::new();
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{E000}' && i + 2 < chars.len() {
            let kind = chars[i + 1];
            let width = chars[i + 2].to_digit(10).unwrap_or(1) as u8;
            out.push(match kind {
                'h' => ETok::ElapsedH(width),
                'm' => ETok::ElapsedM(width),
                _ => ETok::ElapsedS(width),
            });
            i += 3;
            continue;
        }
        if chars[i] == '"' {
            let mut lit = String::new();
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                lit.push(chars[i]);
                i += 1;
            }
            if i < chars.len() && chars[i] == '"' {
                i += 1;
            }
            out.push(ETok::Lit(lit));
            continue;
        }
        if chars[i] == '\\' {
            i += 1;
            if i < chars.len() {
                out.push(ETok::Lit(chars[i].to_string()));
                i += 1;
            }
            continue;
        }
        let lower = chars[i].to_ascii_lowercase();
        if matches!(lower, 'h' | 'm' | 's') {
            let mut n = 1u8;
            i += 1;
            while i < chars.len() && chars[i].to_ascii_lowercase() == lower && n < 2 {
                n += 1;
                i += 1;
            }
            let prev_time = out.iter().rev().find_map(|tok| match tok {
                ETok::Lit(_) => None,
                ETok::ElapsedH(_) | ETok::Hour(_) => Some('h'),
                ETok::ElapsedM(_) | ETok::Min(_) => Some('m'),
                ETok::ElapsedS(_) | ETok::Sec(_) => Some('s'),
            });
            out.push(match lower {
                'h' => ETok::Hour(n),
                'm' if matches!(prev_time, Some('h')) => ETok::Min(n),
                'm' => ETok::Min(n),
                's' => ETok::Sec(n),
                _ => ETok::Lit(lower.to_string()),
            });
            continue;
        }
        let mut lit = String::new();
        lit.push(chars[i]);
        i += 1;
        if let Some(ETok::Lit(prev)) = out.last_mut() {
            prev.push_str(&lit);
        } else {
            out.push(ETok::Lit(lit));
        }
    }
    out
}

fn pad_i64(n: i64, width: u8) -> String {
    let text = n.unsigned_abs().to_string();
    let width = width as usize;
    if text.len() >= width {
        text
    } else {
        format!("{text:0>width$}")
    }
}

fn split_sections(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = code.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quote = !in_quote;
                cur.push(c);
            }
            '\\' if !in_quote => {
                cur.push('\\');
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '[' if !in_quote => {
                cur.push('[');
                for n in chars.by_ref() {
                    cur.push(n);
                    if n == ']' {
                        break;
                    }
                }
            }
            ';' if !in_quote => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// `(section, value_is_absolute)`. `None` when a condition cannot be applied.
fn pick_number_section(sections: &[String], value: f64) -> Option<(String, bool)> {
    if sections.iter().any(|section| section_has_condition(section)) {
        let mut fallback: Option<String> = None;
        for section in sections {
            let (cond, rest) = peel_conditions(section);
            if let Some(cond) = cond {
                if cond.matches(value) {
                    return Some((rest, false));
                }
            } else if fallback.is_none() {
                fallback = Some(rest);
            }
        }
        return fallback.map(|section| (section, false));
    }
    let zero = value == 0.0 || value.abs() < 1e-12;
    let neg = value.is_sign_negative() && !zero;
    let (section, abs_value) = match sections.len() {
        0 => ("", false),
        1 => (sections[0].as_str(), false),
        2 => {
            if neg {
                (sections[1].as_str(), true)
            } else {
                (sections[0].as_str(), false)
            }
        }
        _ => {
            if zero {
                (sections[2].as_str(), false)
            } else if neg {
                (sections[1].as_str(), true)
            } else {
                (sections[0].as_str(), false)
            }
        }
    };
    Some((section.to_string(), abs_value))
}

/// Turn bracket tags into literals or drop them. Currency symbols stay.
fn preprocess_section(section: &str) -> (String, bool, SystemFormat) {
    let mut out = String::new();
    let mut red = false;
    let mut system = SystemFormat::None;
    let mut chars = section.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quote = !in_quote;
                out.push('"');
            }
            '\\' if !in_quote => {
                out.push('\\');
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '[' if !in_quote => {
                let mut tag = String::new();
                for n in chars.by_ref() {
                    if n == ']' {
                        break;
                    }
                    tag.push(n);
                }
                match classify_tag(&tag) {
                    Tag::Red => red = true,
                    Tag::Ignore => {}
                    Tag::LongDate => system = SystemFormat::LongDate,
                    Tag::LongTime => system = SystemFormat::LongTime,
                    Tag::Literal(text) => out.push_str(&text),
                }
            }
            _ => out.push(c),
        }
    }
    (out, red, system)
}

enum Tag {
    Red,
    Ignore,
    LongDate,
    LongTime,
    Literal(String),
}

fn classify_tag(tag: &str) -> Tag {
    let lower = tag.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "red" | "赤" | "color 3" | "color3" | "色3" | "色 3"
    ) || lower.starts_with("color 3")
    {
        return Tag::Red;
    }
    if is_named_color(&lower) {
        return Tag::Ignore;
    }
    if lower.starts_with("color") || lower.starts_with("色") {
        return Tag::Ignore;
    }
    if lower.starts_with("$-f800") || lower.starts_with("$-x-sysdate") {
        return Tag::LongDate;
    }
    if lower.starts_with("$-f400") || lower.starts_with("$-x-systime") {
        return Tag::LongTime;
    }
    // `[$-411]` / `[$-ja-JP]` is a locale. `[$¥-411]` is a currency symbol.
    if let Some(rest) = tag.strip_prefix('$') {
        if rest.starts_with('-') || rest.is_empty() {
            return Tag::Ignore;
        }
        let symbol = rest.split('-').next().unwrap_or(rest);
        if symbol.is_empty() {
            return Tag::Ignore;
        }
        // Quote the symbol so letters such as `Y` in `[$JPY]` are not date tokens.
        return Tag::Literal(format!("\"{symbol}\""));
    }
    if lower.starts_with('>')
        || lower.starts_with('<')
        || lower.starts_with('=')
        || lower.starts_with("<>")
    {
        return Tag::Ignore;
    }
    Tag::Ignore
}

fn is_named_color(lower: &str) -> bool {
    matches!(
        lower,
        "black"
            | "blue"
            | "cyan"
            | "green"
            | "magenta"
            | "white"
            | "yellow"
            | "黒"
            | "青"
            | "水"
            | "緑"
            | "紫"
            | "白"
            | "黄"
    )
}

fn is_date_body(body: &str) -> bool {
    let owned;
    let body = if let Some((before, after)) = split_general_token(body) {
        owned = format!("{before}{after}");
        owned.as_str()
    } else {
        body
    };
    let mut chars = body.chars().peekable();
    let mut in_quote = false;
    let mut saw_date = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                chars.next();
            }
            'y' | 'Y' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' | 'g' | 'G' | 'e' | 'a' | 'A'
                if !in_quote =>
            {
                saw_date = true;
            }
            'm' | 'M' if !in_quote => saw_date = true,
            _ => {}
        }
    }
    saw_date
}

/// Split a `General` or `G/標準` placeholder out of a section.
/// Literals may sit on either side (`"約"General"件"`).
fn split_general_token(body: &str) -> Option<(String, String)> {
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    let mut in_quote = false;
    while i < chars.len() {
        if chars[i] == '"' {
            in_quote = !in_quote;
            i += 1;
            continue;
        }
        if chars[i] == '\\' && !in_quote {
            i += 1;
            if i < chars.len() {
                i += 1;
            }
            continue;
        }
        if !in_quote {
            if let Some(end) = general_token_len(&chars[i..]) {
                let before: String = chars[..i].iter().collect();
                let after: String = chars[i + end..].iter().collect();
                return Some((before, after));
            }
        }
        i += 1;
    }
    None
}

fn general_token_len(chars: &[char]) -> Option<usize> {
    let word: String = chars.iter().take(7).collect();
    if word.eq_ignore_ascii_case("general") {
        let next = chars.get(7).copied();
        if next.is_some_and(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        return Some(7);
    }
    let ja: String = chars.iter().take(4).collect();
    if ja == "G/標準" {
        return Some(4);
    }
    None
}

fn render_general_placeholder(
    before: &str,
    after: &str,
    value: f64,
    from_negative_section: bool,
    single_section: bool,
) -> String {
    let number = if from_negative_section {
        value.abs()
    } else {
        value
    };
    let neg = single_section && !from_negative_section && number.is_sign_negative() && number != 0.0;
    let mut text = format!(
        "{}{}{}",
        literals_only(before),
        general_number(number.abs()),
        literals_only(after)
    );
    if neg {
        text.insert(0, '-');
    }
    text
}

/// Same 15-digit rounding the plain `General` cell uses.
fn general_number(n: f64) -> String {
    let n = round_sig15(n);
    if !n.is_finite() {
        return String::new();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    format!("{n}")
}

fn round_sig15(n: f64) -> f64 {
    if !n.is_finite() || n == 0.0 {
        return n;
    }
    let text = format!("{n:.14e}");
    text.parse().unwrap_or(n)
}

fn literals_only(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '_' | '*' if !in_quote => {
                chars.next();
                out.push(' ');
            }
            _ => out.push(c),
        }
    }
    out
}

fn section_has_gannen(section: &str) -> bool {
    section.to_ascii_lowercase().contains("x-gannen")
}

fn render_date_code(body: &str, serial: f64, is_1904: bool, red: bool, gannen: bool) -> Rendered {
    let Some(parts) = ymd_hms(serial, is_1904) else {
        return Rendered::unsupported(plain_number(serial));
    };
    Rendered::ok(format_date_body(body, parts, gannen), red)
}

#[derive(Clone, Copy)]
struct YmdHms {
    y: i32,
    m: u32,
    d: u32,
    h: u32,
    min: u32,
    s: u32,
}

fn ymd_hms(serial: f64, is_1904: bool) -> Option<YmdHms> {
    // Excel's last serial is 2958465 (9999-12-31). Larger values panic inside calamine.
    if !serial.is_finite() || serial >= 2_958_466.0 || serial < -693_594.0 {
        return None;
    }
    // Serial 0 is Excel's fictional 1900-01-00. Calamine turns it into 1899-12-31.
    if (0.0..1.0).contains(&serial) {
        let seconds = (serial * 86_400.0).round() as u32;
        return Some(YmdHms {
            y: 1900,
            m: 1,
            d: 0,
            h: seconds / 3600,
            min: (seconds / 60) % 60,
            s: seconds % 60,
        });
    }
    let converted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dt = ExcelDateTime::new(serial, ExcelDateTimeType::DateTime, is_1904);
        dt.to_ymd_hms_milli()
    }));
    let Ok((y, m, d, h, min, s, _)) = converted else {
        return None;
    };
    // Serial 0 is Excel's 1900-01-00. Day 0 is kept; a zero month is not a date.
    if y == 0 || m == 0 {
        return None;
    }
    Some(YmdHms {
        y: i32::from(y),
        m: u32::from(m),
        d: u32::from(d),
        h: u32::from(h),
        min: u32::from(min),
        s: u32::from(s),
    })
}

#[derive(Clone)]
enum Tok {
    Lit(String),
    Year(u8),
    Month(u8),
    Minute(u8),
    Day(u8),
    WeekJa(u8),
    WeekEn(u8),
    Era(u8),
    EraYear(u8),
    Hour(u8),
    Sec(u8),
    AmPm,
}

fn format_date_body(body: &str, parts: YmdHms, gannen: bool) -> String {
    let mut toks = tokenize_date(body);
    resolve_minutes(&mut toks);
    let am = toks.iter().any(|t| matches!(t, Tok::AmPm));
    let mut out = String::new();
    for tok in toks {
        match tok {
            Tok::Lit(text) => out.push_str(&text),
            Tok::Year(n) => out.push_str(&fmt_year(parts.y, n)),
            Tok::Month(n) => out.push_str(&fmt_month(parts.m, n)),
            Tok::Minute(n) => out.push_str(&pad_num(parts.min, n)),
            Tok::Day(n) => out.push_str(&pad_num(parts.d, n)),
            Tok::WeekJa(n) => out.push_str(ja_weekday(parts, n >= 4)),
            Tok::WeekEn(n) => out.push_str(en_weekday(parts, n >= 4)),
            Tok::Era(n) => out.push_str(&era_name(parts, n)),
            Tok::EraYear(n) => out.push_str(&fmt_era_year(parts, n, gannen)),
            Tok::Hour(n) => out.push_str(&fmt_hour(parts.h, n, am)),
            Tok::Sec(n) => out.push_str(&pad_num(parts.s, n)),
            Tok::AmPm => out.push_str(if parts.h < 12 { "AM" } else { "PM" }),
        }
    }
    out
}

fn tokenize_date(body: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            let mut lit = String::new();
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                lit.push(chars[i]);
                i += 1;
            }
            if i < chars.len() && chars[i] == '"' {
                i += 1;
            }
            push_lit(&mut out, lit);
            continue;
        }
        if c == '\\' {
            i += 1;
            if i < chars.len() {
                push_lit(&mut out, chars[i].to_string());
                i += 1;
            }
            continue;
        }
        if c == '_' || c == '*' {
            i += 1;
            if i < chars.len() {
                i += 1;
            }
            continue;
        }
        if looks_like_ampm(&chars[i..]) {
            out.push(Tok::AmPm);
            i += if chars[i + 1] == '/' { 3 } else { 5 };
            continue;
        }
        let lower = c.to_ascii_lowercase();
        if matches!(lower, 'y' | 'm' | 'd' | 'h' | 's' | 'g' | 'e' | 'a') {
            let mut n = 1u8;
            i += 1;
            while i < chars.len() && chars[i].to_ascii_lowercase() == lower && n < 8 {
                n += 1;
                i += 1;
            }
            out.push(date_token(lower, n));
            continue;
        }
        push_lit(&mut out, c.to_string());
        i += 1;
    }
    out
}

fn looks_like_ampm(chars: &[char]) -> bool {
    let word: String = chars
        .iter()
        .take(5)
        .collect::<String>()
        .to_ascii_lowercase();
    word.starts_with("am/pm") || word.starts_with("a/p")
}

fn date_token(kind: char, n: u8) -> Tok {
    match kind {
        'y' => Tok::Year(n),
        'm' => Tok::Month(n),
        'd' => Tok::Day(n.min(4)),
        'h' => Tok::Hour(n.min(2)),
        's' => Tok::Sec(n.min(2)),
        'g' => Tok::Era(n.min(3)),
        'e' => Tok::EraYear(n.min(2)),
        'a' => {
            if n >= 3 {
                Tok::WeekJa(n.min(4))
            } else {
                Tok::Lit("a".repeat(n as usize))
            }
        }
        _ => Tok::Lit(String::new()),
    }
}

fn push_lit(out: &mut Vec<Tok>, text: String) {
    if text.is_empty() {
        return;
    }
    if let Some(Tok::Lit(prev)) = out.last_mut() {
        prev.push_str(&text);
    } else {
        out.push(Tok::Lit(text));
    }
}

fn resolve_minutes(toks: &mut [Tok]) {
    let n = toks.len();
    for i in 0..n {
        if !matches!(toks[i], Tok::Month(_)) {
            continue;
        }
        let prev = (0..i).rev().find_map(|j| non_lit(&toks[j]));
        let next = (i + 1..n).find_map(|j| non_lit(&toks[j]));
        let width = match &toks[i] {
            Tok::Month(w) => *w,
            _ => 1,
        };
        if matches!(prev, Some(TokKind::Hour)) || matches!(next, Some(TokKind::Sec)) {
            toks[i] = Tok::Minute(width.min(2));
        } else if width > 4 {
            toks[i] = Tok::Month(4);
        }
    }
    // `ddd` / `dddd` were tokenized as days. Re-read the source widths: Day(3)/Day(4)
    // are weekday tokens in Excel, not a 3-digit day number.
    for tok in toks.iter_mut() {
        if let Tok::Day(w) = tok {
            if *w >= 3 {
                *tok = Tok::WeekEn(*w);
            }
        }
    }
}

enum TokKind {
    Hour,
    Sec,
    Other,
}

fn non_lit(tok: &Tok) -> Option<TokKind> {
    match tok {
        Tok::Lit(_) => None,
        Tok::Hour(_) => Some(TokKind::Hour),
        Tok::Sec(_) => Some(TokKind::Sec),
        _ => Some(TokKind::Other),
    }
}

fn fmt_year(y: i32, n: u8) -> String {
    if n == 2 {
        format!("{:02}", y.rem_euclid(100))
    } else {
        format!("{y}")
    }
}

fn fmt_month(m: u32, n: u8) -> String {
    const SHORT: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const LONG: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let idx = m.saturating_sub(1) as usize;
    if n >= 4 {
        return LONG.get(idx).copied().unwrap_or("").to_string();
    }
    if n == 3 {
        return SHORT.get(idx).copied().unwrap_or("").to_string();
    }
    pad_num(m, n.clamp(1, 2))
}

fn pad_num(n: u32, width: u8) -> String {
    if width >= 2 {
        format!("{n:02}")
    } else {
        format!("{n}")
    }
}

fn fmt_hour(h: u32, width: u8, ampm: bool) -> String {
    let h = if ampm {
        let h = h % 12;
        if h == 0 {
            12
        } else {
            h
        }
    } else {
        h
    };
    pad_num(h, width)
}

fn fmt_era_year(parts: YmdHms, width: u8, gannen: bool) -> String {
    let year = era_of(parts)
        .map(|era| era.year(parts.y))
        .unwrap_or(parts.y);
    if gannen && year == 1 {
        return "元".into();
    }
    if width >= 2 {
        format!("{year:02}")
    } else {
        format!("{year}")
    }
}

fn era_name(parts: YmdHms, width: u8) -> String {
    let Some(era) = era_of(parts) else {
        return String::new();
    };
    match width {
        1 => era.latin.to_string(),
        2 => era.kanji.to_string(),
        _ => era.name.to_string(),
    }
}

struct Era {
    start: (i32, u32, u32),
    latin: char,
    kanji: char,
    name: &'static str,
    year_base: i32,
}

impl Era {
    fn year(&self, gregorian: i32) -> i32 {
        gregorian - self.year_base + 1
    }
}

/// Windows / Excel Japanese calendar. Meiji starts 1868-01-01, which is what
/// Excel shows, rather than the historical proclamation on 1868-01-25.
const ERAS: &[Era] = &[
    Era {
        start: (2019, 5, 1),
        latin: 'R',
        kanji: '令',
        name: "令和",
        year_base: 2019,
    },
    Era {
        start: (1989, 1, 8),
        latin: 'H',
        kanji: '平',
        name: "平成",
        year_base: 1989,
    },
    Era {
        start: (1926, 12, 25),
        latin: 'S',
        kanji: '昭',
        name: "昭和",
        year_base: 1926,
    },
    Era {
        start: (1912, 7, 30),
        latin: 'T',
        kanji: '大',
        name: "大正",
        year_base: 1912,
    },
    Era {
        start: (1868, 1, 1),
        latin: 'M',
        kanji: '明',
        name: "明治",
        year_base: 1868,
    },
];

fn era_of(parts: YmdHms) -> Option<&'static Era> {
    ERAS.iter().find(|era| date_on_or_after(parts, era.start))
}

fn date_on_or_after(parts: YmdHms, start: (i32, u32, u32)) -> bool {
    (parts.y, parts.m, parts.d) >= start
}

fn weekday_index(parts: YmdHms) -> u32 {
    // Sakamoto. 0 = Sunday.
    let mut y = parts.y;
    let m = parts.m as i32;
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    if m < 3 {
        y -= 1;
    }
    let w = (y + y / 4 - y / 100 + y / 400 + t[(m as usize) - 1] + parts.d as i32).rem_euclid(7);
    w as u32
}

fn ja_weekday(parts: YmdHms, long: bool) -> &'static str {
    let names = ["日", "月", "火", "水", "木", "金", "土"];
    let long_names = [
        "日曜日",
        "月曜日",
        "火曜日",
        "水曜日",
        "木曜日",
        "金曜日",
        "土曜日",
    ];
    let i = weekday_index(parts) as usize;
    if long {
        long_names[i]
    } else {
        names[i]
    }
}

fn en_weekday(parts: YmdHms, long: bool) -> &'static str {
    let names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let long_names = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let i = weekday_index(parts) as usize;
    if long {
        long_names[i]
    } else {
        names[i]
    }
}

fn render_number_body(
    body: &str,
    value: f64,
    from_negative_section: bool,
    _single_section: bool,
) -> Option<String> {
    if section_is_blank(body) {
        return Some(String::new());
    }
    let pattern = parse_number_pattern(body)?;
    if pattern.fraction || pattern.scientific {
        return None;
    }
    if pattern.no_digits {
        return Some(pattern.text);
    }
    let mut number = if from_negative_section {
        value.abs()
    } else {
        value
    };
    if number == 0.0 {
        number = 0.0;
    }
    for _ in 0..pattern.percent {
        number *= 100.0;
    }
    for _ in 0..pattern.scale_thousand {
        number /= 1000.0;
    }
    let neg = number.is_sign_negative() && number != 0.0 && !from_negative_section;
    let number = number.abs();
    if !number.is_finite() || number >= (i64::MAX as f64) {
        return None;
    }
    let digits = fill_digits(&pattern, number)?;
    let mut out = String::new();
    out.push_str(&pattern.prefix);
    out.push_str(&digits);
    out.push_str(&pattern.suffix);
    if neg {
        // A dedicated negative section already contains its own sign.
        // Every other section puts the minus before the prefix.
        out.insert(0, '-');
    }
    Some(out)
}

#[derive(Clone)]
enum Piece {
    /// `0` forces a digit. `#` does not.
    Digit { zero: bool },
    /// A format character. An unquoted, unescaped comma is grouping or scale.
    Lit(char),
    /// A quoted or backslash-escaped character. A comma here is always text.
    Text(char),
    Dot,
}

struct NumPattern {
    prefix: String,
    suffix: String,
    /// Integer pieces, left to right. Empty when the section is only literals.
    int_pieces: Vec<Piece>,
    dec_pieces: Vec<Piece>,
    thousands: bool,
    percent: u32,
    scale_thousand: u32,
    fraction: bool,
    scientific: bool,
    no_digits: bool,
    /// Literals and padding, used when there is no digit placeholder.
    text: String,
}

fn parse_number_pattern(body: &str) -> Option<NumPattern> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut percent = 0u32;
    let mut fraction = false;
    let mut scientific = false;
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut quoted = String::new();
                read_quoted(&mut chars, &mut quoted);
                for ch in quoted.chars() {
                    pieces.push(Piece::Text(ch));
                }
            }
            '\\' => {
                if let Some(n) = chars.next() {
                    pieces.push(Piece::Text(n));
                }
            }
            '_' | '*' => {
                chars.next();
                pieces.push(Piece::Lit(' '));
            }
            '0' => pieces.push(Piece::Digit { zero: true }),
            '#' | '?' => pieces.push(Piece::Digit { zero: false }),
            '.' => pieces.push(Piece::Dot),
            ',' => pieces.push(Piece::Lit(',')),
            '%' => {
                percent += 1;
                pieces.push(Piece::Lit('%'));
            }
            '/' => {
                fraction = true;
                pieces.push(Piece::Lit('/'));
            }
            'e' | 'E' => {
                if matches!(chars.peek(), Some('+' | '-')) {
                    scientific = true;
                }
                pieces.push(Piece::Lit(c));
            }
            _ => pieces.push(Piece::Lit(c)),
        }
    }
    if fraction || scientific {
        return Some(NumPattern {
            prefix: String::new(),
            suffix: String::new(),
            int_pieces: Vec::new(),
            dec_pieces: Vec::new(),
            thousands: false,
            percent,
            scale_thousand: 0,
            fraction,
            scientific,
            no_digits: false,
            text: String::new(),
        });
    }
    let dot = pieces.iter().position(|piece| matches!(piece, Piece::Dot));
    let (int_raw, dec_raw) = match dot {
        Some(i) => (pieces[..i].to_vec(), pieces[i + 1..].to_vec()),
        None => (pieces, Vec::new()),
    };
    let (int_pieces, thousands, scale_thousand) = split_integer_commas(&int_raw);
    let digit_count = int_pieces
        .iter()
        .chain(dec_raw.iter())
        .filter(|piece| matches!(piece, Piece::Digit { .. }))
        .count();
    if digit_count == 0 {
        let mut text = String::new();
        for piece in int_pieces.iter().chain(dec_raw.iter()) {
            match piece {
                Piece::Text(ch) => text.push(*ch),
                Piece::Lit(ch) if *ch != ',' => text.push(*ch),
                _ => {}
            }
        }
        return Some(NumPattern {
            prefix: String::new(),
            suffix: String::new(),
            int_pieces: Vec::new(),
            dec_pieces: Vec::new(),
            thousands: false,
            percent,
            scale_thousand: 0,
            fraction: false,
            scientific: false,
            no_digits: true,
            text,
        });
    }
    let (prefix, int_core, suffix) = peel_literals(int_pieces);
    let (dec_core, dec_suffix) = peel_trailing_literals(dec_raw);
    let mut suffix = suffix;
    if dot.is_some() && dec_core.is_empty() && dec_suffix.is_empty() {
        // A trailing dot with no fraction digits is not shown.
    } else if dot.is_some() {
        // The decimal point is emitted by fill_digits.
    }
    suffix.push_str(&dec_suffix);
    Some(NumPattern {
        prefix,
        suffix,
        int_pieces: int_core,
        dec_pieces: dec_core,
        thousands,
        percent,
        scale_thousand,
        fraction: false,
        scientific: false,
        no_digits: false,
        text: String::new(),
    })
}

fn split_integer_commas(pieces: &[Piece]) -> (Vec<Piece>, bool, u32) {
    let Some(last_digit) = pieces
        .iter()
        .rposition(|piece| matches!(piece, Piece::Digit { .. }))
    else {
        return (pieces.to_vec(), false, 0);
    };
    // An unquoted comma after the last digit is a thousands scale
    // (`#,##0,"千円"`), even when text follows it. A quoted or escaped comma
    // is text and stays in the output.
    let scale = pieces[last_digit + 1..]
        .iter()
        .filter(|piece| is_plain_comma(piece))
        .count() as u32;
    let mut thousands = false;
    let mut out = Vec::new();
    for (idx, piece) in pieces.iter().enumerate() {
        if is_plain_comma(piece) && idx > last_digit {
            continue;
        }
        if is_plain_comma(piece) {
            let before = pieces[..idx]
                .iter()
                .any(|item| matches!(item, Piece::Digit { .. }));
            let after = pieces[idx + 1..=last_digit]
                .iter()
                .any(|item| matches!(item, Piece::Digit { .. }));
            if before && after {
                thousands = true;
                continue;
            }
        }
        out.push(piece.clone());
    }
    (out, thousands, scale)
}

fn is_plain_comma(piece: &Piece) -> bool {
    matches!(piece, Piece::Lit(','))
}

fn piece_char(piece: &Piece) -> Option<char> {
    match piece {
        Piece::Lit(ch) | Piece::Text(ch) => Some(*ch),
        _ => None,
    }
}

fn peel_literals(pieces: Vec<Piece>) -> (String, Vec<Piece>, String) {
    let first = pieces
        .iter()
        .position(|piece| matches!(piece, Piece::Digit { .. }))
        .unwrap_or(pieces.len());
    let last = pieces
        .iter()
        .rposition(|piece| matches!(piece, Piece::Digit { .. }))
        .map(|i| i + 1)
        .unwrap_or(0);
    let prefix = pieces[..first].iter().filter_map(piece_char).collect();
    let suffix = pieces
        .get(last..)
        .unwrap_or(&[])
        .iter()
        .filter_map(piece_char)
        .collect();
    let core = if first < last {
        pieces[first..last].to_vec()
    } else {
        Vec::new()
    };
    (prefix, core, suffix)
}

fn peel_trailing_literals(pieces: Vec<Piece>) -> (Vec<Piece>, String) {
    let last = pieces
        .iter()
        .rposition(|piece| matches!(piece, Piece::Digit { .. }))
        .map(|i| i + 1)
        .unwrap_or(0);
    let suffix = pieces
        .get(last..)
        .unwrap_or(&[])
        .iter()
        .filter_map(piece_char)
        .collect();
    (pieces[..last].to_vec(), suffix)
}

fn fill_digits(pattern: &NumPattern, number: f64) -> Option<String> {
    let scale = 10f64.powi(dec_width(&pattern.dec_pieces) as i32);
    let rounded = if pattern.dec_pieces.is_empty() {
        number.round()
    } else {
        (number * scale).round() / scale
    };
    if !rounded.is_finite() || rounded >= (i64::MAX as f64) {
        return None;
    }
    let int_value = rounded.trunc() as i64;
    let mut frac = if pattern.dec_pieces.is_empty() {
        String::new()
    } else {
        let digits = dec_width(&pattern.dec_pieces);
        let text = format!("{rounded:.prec$}", prec = digits);
        text.split_once('.')
            .map(|(_, frac)| frac.to_string())
            .unwrap_or_default()
    };
    let zero_pad = pattern
        .int_pieces
        .iter()
        .filter(|piece| matches!(piece, Piece::Digit { zero: true }))
        .count();
    let placeholders = pattern
        .int_pieces
        .iter()
        .filter(|piece| matches!(piece, Piece::Digit { .. }))
        .count();
    let mut int_digits = if int_value == 0 {
        String::new()
    } else {
        int_value.to_string()
    };
    if int_digits.len() < zero_pad {
        int_digits = format!("{int_digits:0>zero_pad$}");
    }
    if int_value == 0 && zero_pad == 0 && frac_is_blank(&frac, &pattern.dec_pieces) {
        int_digits.clear();
        frac.clear();
    }
    let interleaved = pattern
        .int_pieces
        .iter()
        .any(|piece| matches!(piece, Piece::Lit(_) | Piece::Text(_)));
    let int_text = if interleaved {
        fill_right_to_left(&pattern.int_pieces, &int_digits)
    } else if pattern.thousands {
        add_thousands(&if int_digits.is_empty() {
            if zero_pad > 0 {
                "0".to_string()
            } else {
                String::new()
            }
        } else {
            int_digits
        })
    } else if int_digits.is_empty() && zero_pad > 0 {
        "0".repeat(zero_pad.min(placeholders.max(1)))
    } else {
        int_digits
    };
    let mut out = int_text;
    if !pattern.dec_pieces.is_empty() {
        let frac_text = fill_fraction(&pattern.dec_pieces, &frac);
        if !frac_text.is_empty() {
            out.push('.');
            out.push_str(&frac_text);
        } else if zero_pad == 0 && out.is_empty() {
            // `#` with 0 stays empty.
        }
    }
    Some(out)
}

fn dec_width(pieces: &[Piece]) -> usize {
    pieces
        .iter()
        .filter(|piece| matches!(piece, Piece::Digit { .. }))
        .count()
}

fn frac_is_blank(frac: &str, pieces: &[Piece]) -> bool {
    let min = pieces
        .iter()
        .take_while(|piece| matches!(piece, Piece::Digit { zero: true }))
        .count();
    min == 0 && frac.chars().all(|c| c == '0')
}

fn fill_right_to_left(pieces: &[Piece], digits: &str) -> String {
    let slots: Vec<bool> = pieces
        .iter()
        .map(|piece| matches!(piece, Piece::Digit { zero: true }))
        .collect();
    let count = pieces
        .iter()
        .filter(|piece| matches!(piece, Piece::Digit { .. }))
        .count();
    let chars: Vec<char> = digits.chars().collect();
    let mut assigned = vec![None; count];
    let mut di = chars.len();
    for slot in assigned.iter_mut().rev() {
        if di == 0 {
            break;
        }
        di -= 1;
        *slot = Some(chars[di]);
    }
    let extra: String = chars[..di].iter().collect();
    let mut out = String::new();
    let mut slot_i = 0usize;
    let mut extra_used = false;
    for piece in pieces {
        match piece {
            Piece::Digit { zero } => {
                if !extra_used {
                    out.push_str(&extra);
                    extra_used = true;
                }
                match assigned.get(slot_i).copied().flatten() {
                    Some(ch) => out.push(ch),
                    None if *zero => out.push('0'),
                    None => {}
                }
                slot_i += 1;
            }
            Piece::Lit(ch) | Piece::Text(ch) => out.push(*ch),
            Piece::Dot => {}
        }
    }
    let _ = slots;
    if !extra_used {
        out.insert_str(0, &extra);
    }
    out
}

fn fill_fraction(pieces: &[Piece], frac: &str) -> String {
    let chars: Vec<char> = frac.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut min_end = 0usize;
    for piece in pieces {
        if matches!(piece, Piece::Digit { zero: true }) {
            min_end += 1;
        } else {
            break;
        }
    }
    let mut seen = 0usize;
    for piece in pieces {
        match piece {
            Piece::Digit { zero } => {
                let ch = chars.get(i).copied();
                i += 1;
                seen += 1;
                match ch {
                    Some(ch) if ch != '0' || *zero || seen <= min_end => out.push(ch),
                    Some('0') if seen <= min_end => out.push('0'),
                    Some(ch) => out.push(ch),
                    None if *zero => out.push('0'),
                    None => {}
                }
            }
            Piece::Lit(ch) | Piece::Text(ch) => out.push(*ch),
            Piece::Dot => {}
        }
    }
    while out.ends_with('0') {
        let digits_after = out.chars().rev().take_while(|c| c.is_ascii_digit()).count();
        if digits_after == 0 {
            break;
        }
        let keep = pieces
            .iter()
            .filter(|piece| matches!(piece, Piece::Digit { zero: true }))
            .count();
        let shown = out.chars().filter(|c| c.is_ascii_digit()).count();
        if shown <= keep {
            break;
        }
        out.pop();
    }
    out
}

fn read_quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, into: &mut String) {
    for n in chars.by_ref() {
        if n == '"' {
            break;
        }
        into.push(n);
    }
}

fn add_thousands(text: &str) -> String {
    let (int, frac) = text.split_once('.').unwrap_or((text, ""));
    let digits: Vec<char> = int.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return text.to_string();
    }
    let mut grouped = String::new();
    for (i, ch) in digits.iter().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*ch);
    }
    let mut out: String = grouped.chars().rev().collect();
    if text.contains('.') {
        out.push('.');
        out.push_str(frac);
    }
    out
}

fn plain_number(n: f64) -> String {
    if !n.is_finite() {
        return String::new();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    format!("{n}")
}

fn apply_text_section(body: &str, text: &str) -> String {
    if !body.contains('@') {
        return if body.is_empty() {
            String::new()
        } else {
            strip_quotes(body)
        };
    }
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '@' if !in_quote => out.push_str(text),
            _ => out.push(c),
        }
    }
    out
}

fn strip_quotes(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(code: &str, value: f64) -> String {
        let rendered = render_code(code, value, false);
        assert!(rendered.handled, "{code} -> {}", rendered.text);
        rendered.text
    }

    #[test]
    fn japanese_era_date_matches_excel() {
        let parts = ymd_hms(46113.0, false).unwrap();
        assert_eq!((parts.y, parts.m, parts.d), (2026, 4, 1));
        assert_eq!(text_of("[$-ja-JP]ge.m.d", 46113.0), "R8.4.1");
        assert_eq!(text_of("[$-411]ge.m.d", 46113.0), "R8.4.1");
        assert_eq!(
            text_of("[$-411]ggge\"年\"m\"月\"d\"日\"", 46113.0),
            "令和8年4月1日"
        );
        assert_eq!(
            text_of("ggge\"年\"m\"月\"d\"日\"", 46113.0),
            "令和8年4月1日"
        );
        assert_eq!(text_of("yyyy\"年\"m\"月\"d\"日\"", 46113.0), "2026年4月1日");
        assert_eq!(text_of("m\"月\"d\"日\"", 46113.0), "4月1日");
        assert_eq!(text_of("aaa", 46113.0), "水");
        assert_eq!(text_of("aaaa", 46113.0), "水曜日");
    }

    #[test]
    fn era_boundaries_follow_excel() {
        // 令和 2019-05-01, 平成 1989-01-08, 昭和 1926-12-25, 大正 1912-07-30.
        assert_eq!(text_of("ggge", 43586.0), "令和1");
        assert_eq!(text_of("ggge", 43585.0), "平成31");
        assert_eq!(text_of("ge.m.d", 43586.0), "R1.5.1");
        assert_eq!(text_of("ge.m.d", 43585.0), "H31.4.30");
        assert_eq!(text_of("ggge", 32516.0), "平成1");
        assert_eq!(text_of("ggge", 32515.0), "昭和64");
        assert_eq!(text_of("ggge", 9856.0), "昭和1");
        assert_eq!(text_of("ggge", 9855.0), "大正15");
        assert_eq!(text_of("ggge", 4595.0), "大正1");
        assert_eq!(text_of("ggge", 4594.0), "明治45");
        assert_eq!(
            text_of("[$-ja-JP-x-gannen]ggge\"年\"m\"月\"d\"日\"", 43586.0),
            "令和元年5月1日"
        );
        assert_eq!(
            text_of("[$-ja-JP-x-gannen]ggge\"年\"m\"月\"d\"日\"", 46113.0),
            "令和8年4月1日"
        );
        assert_eq!(text_of("g", 4594.0), "M");
        assert_eq!(text_of("gg", 4594.0), "明");
    }

    #[test]
    fn builtin_ja_ids_render_as_dates() {
        assert_eq!(text_of(ja_builtin_format(27).unwrap(), 46113.0), "R8.4.1");
        assert_eq!(
            text_of(ja_builtin_format(28).unwrap(), 46113.0),
            "令和8年4月1日"
        );
        assert_eq!(
            text_of(ja_builtin_format(31).unwrap(), 46113.0),
            "2026年4月1日"
        );
        assert_eq!(text_of(ja_builtin_format(32).unwrap(), 0.5625), "13時30分");
        assert_eq!(
            text_of(ja_builtin_format(33).unwrap(), 0.5625),
            "13時30分00秒"
        );
        assert_eq!(text_of("[$-F800]", 46113.0), "2026年4月1日");
        assert_eq!(text_of("[$-F400]", 0.5625), "13:30:00");
    }

    #[test]
    fn yen_sections_and_currency_tags() {
        let code = "\"¥\"#,##0;[Red]\"¥\"\\-#,##0";
        let pos = render_code(code, 40000.0, false);
        assert_eq!(pos.text, "¥40,000");
        assert!(!pos.red);
        assert!(pos.handled);
        let neg = render_code(code, -1234.0, false);
        assert_eq!(neg.text, "¥-1,234");
        assert!(neg.red);
        assert!(neg.handled);
        assert_eq!(text_of("[$¥-411]#,##0", 40000.0), "¥40,000");
        assert_eq!(text_of("[$¥-ja-JP]#,##0", 71349251.0), "¥71,349,251");
        assert_eq!(text_of("[$$-409]#,##0.00", 12.5), "$12.50");
        assert_eq!(text_of("0%", 0.15), "15%");
        assert_eq!(text_of("#,##0", 1500.0), "1,500");
        let sci = render_code("0.00E+00", 1234.0, false);
        assert!(!sci.handled);
    }

    #[test]
    fn general_with_a_quoted_unit_is_a_number() {
        assert_eq!(text_of("General\"件\"", 12.0), "12件");
        assert_eq!(text_of("G/標準\"円\"", 12.0), "12円");
        assert_eq!(text_of("G/標準\"円\"", 2980.0 * 1.1), "3278円");
        assert_eq!(text_of("General\"件\"", 0.1 + 0.2), "0.3件");
        assert_eq!(text_of("\"約\"General\"件\"", 12.0), "約12件");
        assert_eq!(
            text_of("General\"件\";\"△\"General\"件\"", -5.0),
            "△5件"
        );
        assert!(render_code("General\"件\"", 12.0, false).handled);
        assert!(is_general_format("General"));
        assert!(is_general_format("G/標準"));
        assert!(!is_general_format("General\"件\""));
    }

    #[test]
    fn elapsed_hours_keep_total_hours_and_minutes() {
        assert_eq!(text_of("[h]:mm", 1.5), "36:00");
        assert_eq!(text_of("[h]:mm:ss", 1.5), "36:00:00");
        assert_eq!(text_of("[m]", 1.5), "2160");
        assert_eq!(text_of("[s]", 1.5), "129600");
        assert_eq!(text_of("h:mm", 1.5), "12:00");
    }

    #[test]
    fn empty_and_literal_sections_do_not_emit_digits() {
        assert_eq!(text_of("#,##0,\"千円\"", 1_234_567.0), "1,235千円");
        assert_eq!(text_of("#,##0,,\"百万円\"", 1_234_567_890.0), "1,235百万円");
        assert_eq!(text_of("#,##0\" 千円, 税込\"", 1234.0), "1,234 千円, 税込");
        assert_eq!(text_of("#,##0 \"pcs, net\"", 1234.0), "1,234 pcs, net");
        assert_eq!(
            text_of("#,##0;[Red]-#,##0\" (a, b)\"", -1234.0),
            "-1,234 (a, b)"
        );
        assert_eq!(text_of("#,##0\\,", 1234.0), "1,234,");
        assert_eq!(text_of("#,##0;-#,##0;\"-\"", 0.0), "-");
        assert_eq!(
            text_of("_ * #,##0_ ;_ * -#,##0_ ;_ * \"-\"_ ;_ @_ ", 0.0),
            "  - "
        );
        assert_eq!(text_of("0;-0;;@", 0.0), "");
        assert_eq!(text_of("#,##0;;", -5.0), "");
        assert_eq!(text_of("#", 0.0), "");
        assert_eq!(text_of("#", 12.0), "12");
    }

    #[test]
    fn single_section_minus_goes_before_the_prefix() {
        assert_eq!(text_of("\"¥\"#,##0", -5.0), "-¥5");
        assert_eq!(text_of("[$¥-411]#,##0", -5.0), "-¥5");
        assert_eq!(text_of("\"▲\"#,##0", -5.0), "-▲5");
        assert_eq!(text_of("[$JPY] #,##0", 1200.0), "JPY 1,200");
        assert!(render_code("[$JPY] #,##0", 1200.0, false).handled);
    }

    #[test]
    fn digits_fill_through_literals_and_conditions() {
        assert_eq!(text_of("000-0000", 1_000_001.0), "100-0001");
        assert_eq!(text_of("0000-00-0000", 9_012_345_678.0), "9012-34-5678");
        assert_eq!(text_of("[<=999999]000\\-00;000\\-0000", 12_345.0), "123-45");
        assert_eq!(
            text_of("[<=999999]000\\-00;000\\-0000", 1_000_001.0),
            "100-0001"
        );
        assert_eq!(text_of("ge-m-d", 46113.0), "R8-4-1");
        assert!(!is_unsupported_format("ge-m-d"));
        assert!(is_unsupported_format("0.00E+00"));
    }

    #[test]
    fn text_placeholder_months_and_serial_zero() {
        assert_eq!(render_code("@\"様\"", 1.0, false).text, "1");
        assert_eq!(render_code_text("@\"様\"", "田中").text, "田中様");
        assert_eq!(text_of("mmm", 46113.0), "Apr");
        assert_eq!(text_of("mmmm", 46113.0), "April");
        assert_eq!(text_of("yyyy/m/d", 0.0), "1900/1/0");
        let huge = render_code("yyyy/m/d", 2_958_466.0, false);
        assert!(!huge.handled);
        assert_eq!(huge.text, "2958466");
    }

    #[test]
    fn comma_formats_do_not_panic() {
        let mut formats = vec![
            "#,##0".to_string(),
            "#,##0.00".to_string(),
            "\"¥\"#,##0".to_string(),
            "#,##0;-#,##0".to_string(),
            "#,##0,,,".to_string(),
        ];
        for commas in 0..4 {
            for suffix in ["", "\"円\"", "\"千円\"", "\"百万円\""] {
                formats.push(format!("#,##0{}{suffix}", ",".repeat(commas)));
                formats.push(format!("#,##0.00{}{suffix}", ",".repeat(commas)));
            }
        }
        let values = [0.0, 1.0, -5.0, 12.5, 1234.0, 1_234_567.0, 1e12];
        for format in &formats {
            for value in values {
                let rendered = std::panic::catch_unwind(|| render_code(format, value, false));
                assert!(rendered.is_ok(), "panicked on {format} {value}");
            }
        }
    }
}
