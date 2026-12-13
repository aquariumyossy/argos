//! Character list embedded in a PP-OCRv6 `inference.yml`.
//! The list is downloaded with the model. It is not compiled into Argos.

pub fn parse_character_dict(yml: &str) -> Result<Vec<String>, String> {
    let mut lines = yml.lines();
    let start = lines
        .position(|line| line.trim() == "character_dict:")
        .ok_or("認識辞書が見つかりません。")?;
    let _ = start;
    let mut chars = Vec::new();
    for line in lines {
        let Some(raw) = line.strip_prefix("  - ") else {
            if line.starts_with("  -") {
                return Err("認識辞書の行を読めません。".into());
            }
            break;
        };
        chars.push(parse_yaml_scalar(raw)?);
    }
    if chars.is_empty() {
        return Err("認識辞書が空です。".into());
    }
    Ok(chars)
}

fn parse_yaml_scalar(raw: &str) -> Result<String, String> {
    // `trim_end` also strips U+3000. The real dictionary has an unquoted
    // full-width space (`  - 　`), and that character must stay in the list.
    let raw = raw.trim_end_matches(['\r', ' ', '\t']);
    if let Some(inner) = raw
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return Ok(inner.replace("''", "'"));
    }
    if let Some(inner) = raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return Ok(inner.replace("\\\"", "\"").replace("\\\\", "\\"));
    }
    if raw.is_empty() {
        return Err("認識辞書に空の文字があります。".into());
    }
    Ok(raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_dict_unquotes_punctuation_and_keeps_japanese() {
        let yml = "PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - '!'\n  - '\"'\n  - '#'\n  - $\n  - '%'\n  - '&'\n  - ''''\n  - (\n  - あ\n  - 漢\n";
        let chars = parse_character_dict(yml).unwrap();
        assert_eq!(
            chars,
            vec!["!", "\"", "#", "$", "%", "&", "'", "(", "あ", "漢"]
        );
    }

    #[test]
    fn fullwidth_space_in_the_real_list_layout_is_kept() {
        // The small and medium inference.yml files both have this line
        // (two spaces, dash, ASCII space, U+3000) near the middle of character_dict.
        let yml = "PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - '!'\n  - 　\r\n  - あ\n";
        let chars = parse_character_dict(yml).unwrap();
        assert_eq!(chars, vec!["!".to_string(), "\u{3000}".to_string(), "あ".to_string()]);
    }
}
