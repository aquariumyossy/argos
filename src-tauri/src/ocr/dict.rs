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
    let raw = raw.trim_end();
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
}
