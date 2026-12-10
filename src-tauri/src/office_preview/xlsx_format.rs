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
pub(super) fn is_unsupported_format(code: &str) -> bool {
    let mut chars = code.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if !in_quote => {
                chars.next();
            }
            '[' if !in_quote => {
                for n in chars.by_ref() {
                    if n == ']' {
                        break;
                    }
                }
            }
            '?' if !in_quote => return true,
            'e' | 'E' if !in_quote => {
                if matches!(chars.peek(), Some('+' | '-')) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

pub(super) fn is_general_format(code: &str) -> bool {
    let positive = split_sections(code).into_iter().next().unwrap_or_default();
    let (cleaned, _, _) = preprocess_section(&positive);
    let trimmed = cleaned.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("general") || trimmed == "@"
}

pub(super) fn render_code(code: &str, value: f64, is_1904: bool) -> Rendered {
    if !value.is_finite() {
        return Rendered::ok(String::new(), false);
    }
    if is_unsupported_format(code) {
        return Rendered::unsupported(plain_number(value));
    }
    let sections = split_sections(code);
    let (section, abs_value) = pick_number_section(&sections, value);
    let number = if abs_value { value.abs() } else { value };
    render_section(section, number, abs_value, is_1904)
}

pub(super) fn render_code_text(code: &str, text: &str) -> Rendered {
    let sections = split_sections(code);
    if sections.len() >= 4 {
        let (body, red, _) = preprocess_section(&sections[3]);
        let shown = apply_text_section(&body, text);
        return Rendered::ok(shown, red);
    }
    Rendered::ok(text.to_string(), false)
}

fn render_section(
    section: &str,
    value: f64,
    from_negative_section: bool,
    is_1904: bool,
) -> Rendered {
    if section_is_system_long_date(section) {
        return render_date_code("yyyy\"年\"m\"月\"d\"日\"", value, is_1904, false);
    }
    if section_is_system_long_time(section) {
        return render_date_code("h:mm:ss", value, is_1904, false);
    }
    let (body, red, system) = preprocess_section(section);
    if is_date_body(&body) {
        return render_date_code(&body, value, is_1904, red);
    }
    match system {
        SystemFormat::LongDate => render_date_code("yyyy\"年\"m\"月\"d\"日\"", value, is_1904, red),
        SystemFormat::LongTime => render_date_code("h:mm:ss", value, is_1904, red),
        SystemFormat::None => match render_number_body(&body, value, from_negative_section) {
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

/// `(section, value_is_absolute)`.
fn pick_number_section(sections: &[String], value: f64) -> (&str, bool) {
    let zero = value == 0.0 || value.abs() < 1e-12;
    let neg = value.is_sign_negative() && !zero;
    match sections.len() {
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
    }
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
        return Tag::Literal(symbol.to_string());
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

fn render_date_code(body: &str, serial: f64, is_1904: bool, red: bool) -> Rendered {
    let Some(parts) = ymd_hms(serial, is_1904) else {
        return Rendered::unsupported(plain_number(serial));
    };
    Rendered::ok(format_date_body(body, parts), red)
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
    let dt = ExcelDateTime::new(serial, ExcelDateTimeType::DateTime, is_1904);
    let (y, m, d, h, min, s, _) = dt.to_ymd_hms_milli();
    if y == 0 || m == 0 || d == 0 {
        return None;
    }
    Some(YmdHms {
        y: y as i32,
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

fn format_date_body(body: &str, parts: YmdHms) -> String {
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
            Tok::EraYear(n) => out.push_str(&fmt_era_year(parts, n)),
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
        } else if width >= 3 {
            // `mmm` is an English month name. Keep the numeric month for the preview.
            toks[i] = Tok::Month(width.clamp(1, 2));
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

fn fmt_era_year(parts: YmdHms, width: u8) -> String {
    let year = era_of(parts)
        .map(|era| era.year(parts.y))
        .unwrap_or(parts.y);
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

fn render_number_body(body: &str, value: f64, from_negative_section: bool) -> Option<String> {
    let pattern = parse_number_pattern(body)?;
    if pattern.fraction || pattern.scientific {
        return None;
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
    let digits = format_digits(
        number,
        pattern.int_min,
        pattern.dec_max,
        pattern.dec_min,
        pattern.thousands,
    );
    let mut out = String::new();
    out.push_str(&pattern.prefix);
    if neg {
        out.push('-');
    }
    out.push_str(&digits);
    out.push_str(&pattern.suffix);
    Some(out)
}

struct NumPattern {
    prefix: String,
    suffix: String,
    int_min: usize,
    dec_min: usize,
    dec_max: usize,
    thousands: bool,
    percent: u32,
    scale_thousand: u32,
    fraction: bool,
    scientific: bool,
}

fn parse_number_pattern(body: &str) -> Option<NumPattern> {
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut int_part = String::new();
    let mut dec_part = String::new();
    let mut in_number = false;
    let mut after = false;
    let mut in_dec = false;
    let mut percent = 0u32;
    let mut fraction = false;
    let mut scientific = false;
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if !in_number && !after && c == '"' {
            read_quoted(&mut chars, &mut prefix);
            continue;
        }
        if after && c == '"' {
            read_quoted(&mut chars, &mut suffix);
            continue;
        }
        if !after && c == '\\' {
            if let Some(n) = chars.next() {
                if in_number {
                    // A literal inside the number ends the pattern.
                    after = true;
                    suffix.push(n);
                } else {
                    prefix.push(n);
                }
            }
            continue;
        }
        if !after && (c == '_' || c == '*') {
            chars.next();
            continue;
        }
        if !after && matches!(c, '0' | '#' | '?') {
            in_number = true;
            if in_dec {
                dec_part.push(if c == '?' { '#' } else { c });
            } else {
                int_part.push(if c == '?' { '#' } else { c });
            }
            continue;
        }
        if in_number && !after && c == '.' && !in_dec {
            in_dec = true;
            continue;
        }
        if in_number && !after && c == ',' {
            if in_dec {
                dec_part.push(',');
            } else {
                int_part.push(',');
            }
            continue;
        }
        if !after && c == '%' {
            percent += 1;
            if in_number {
                after = true;
            }
            suffix.push('%');
            continue;
        }
        if in_number && !after && (c == '/' || c == 'e' || c == 'E') {
            if c == '/' {
                fraction = true;
            } else {
                scientific = true;
            }
            after = true;
            continue;
        }
        if in_number {
            after = true;
        }
        if after {
            if c == '\\' {
                if let Some(n) = chars.next() {
                    suffix.push(n);
                }
            } else if c == '_' || c == '*' {
                chars.next();
            } else if c != '"' {
                suffix.push(c);
            }
        } else {
            prefix.push(c);
        }
    }
    let thousands = int_part.contains(',') && comma_between_digits(&int_part);
    let scale_thousand = trailing_commas(&int_part);
    let int_digits: String = int_part.chars().filter(|c| *c != ',').collect();
    let int_min = int_digits.chars().filter(|c| *c == '0').count();
    let dec_max = dec_part.chars().filter(|c| matches!(c, '0' | '#')).count();
    let dec_min = dec_part.chars().take_while(|c| *c == '0').count();
    // A format with no digit placeholder is a literal (or a date we already handled).
    if int_digits.is_empty() && dec_max == 0 && !fraction && !scientific {
        return Some(NumPattern {
            prefix: prefix + &suffix,
            suffix: String::new(),
            int_min: 0,
            dec_min: 0,
            dec_max: 0,
            thousands: false,
            percent,
            scale_thousand: 0,
            fraction: false,
            scientific: false,
        });
    }
    Some(NumPattern {
        prefix,
        suffix,
        int_min,
        dec_min,
        dec_max,
        thousands,
        percent,
        scale_thousand,
        fraction,
        scientific,
    })
}

fn read_quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, into: &mut String) {
    for n in chars.by_ref() {
        if n == '"' {
            break;
        }
        into.push(n);
    }
}

fn comma_between_digits(part: &str) -> bool {
    let chars: Vec<char> = part.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c != ',' {
            continue;
        }
        let before = chars[..i].iter().any(|ch| matches!(ch, '0' | '#'));
        let after = chars[i + 1..].iter().any(|ch| matches!(ch, '0' | '#'));
        if before && after {
            return true;
        }
    }
    false
}

fn trailing_commas(part: &str) -> u32 {
    let trimmed = part.trim_end_matches(',');
    part.len().saturating_sub(trimmed.len()) as u32
}

fn format_digits(
    number: f64,
    int_min: usize,
    dec_max: usize,
    dec_min: usize,
    thousands: bool,
) -> String {
    if dec_max == 0 && int_min == 0 && number == 0.0 {
        return "0".into();
    }
    let scale = 10f64.powi(dec_max as i32);
    let rounded = if dec_max == 0 {
        number.round()
    } else {
        (number * scale).round() / scale
    };
    let mut text = if dec_max == 0 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded:.prec$}", prec = dec_max)
    };
    if dec_max > 0 && dec_min < dec_max {
        let (int, frac) = text.split_once('.').unwrap_or((text.as_str(), ""));
        let frac: String = frac.chars().collect();
        let mut keep = frac.len();
        while keep > dec_min && frac.as_bytes().get(keep - 1) == Some(&b'0') {
            keep -= 1;
        }
        text = if keep == 0 {
            int.to_string()
        } else {
            format!("{int}.{}", &frac[..keep])
        };
    }
    if thousands {
        text = add_thousands(&text);
    }
    if int_min > 1 {
        let (int, frac) = text.split_once('.').unwrap_or((text.as_str(), ""));
        if int.len() < int_min && int.chars().all(|c| c.is_ascii_digit()) {
            let padded = format!("{int:0>width$}", width = int_min);
            text = if frac.is_empty() && !text.contains('.') {
                padded
            } else if text.contains('.') {
                format!("{padded}.{frac}")
            } else {
                padded
            };
        }
    }
    text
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
}
