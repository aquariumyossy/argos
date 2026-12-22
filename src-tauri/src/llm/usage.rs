//! Argos usage text. The settings screen reads the same JSON.

use serde_json::Value;

const GUIDE_JSON: &str = include_str!("../../../src/usage/guide.json");

/// Plain text for the on-demand usage tool. Same sentences as the 操作方法 tab.
pub fn usage_reference() -> String {
    render_guide(&guide_value())
}

fn guide_value() -> Value {
    serde_json::from_str(GUIDE_JSON).unwrap_or_else(|_| Value::Null)
}

fn render_guide(value: &Value) -> String {
    let Some(sections) = value.get("sections").and_then(|item| item.as_array()) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for section in sections {
        let title = section.get("title").and_then(|item| item.as_str()).unwrap_or("");
        let body = section.get("body").and_then(|item| item.as_str()).unwrap_or("");
        if title.is_empty() && body.is_empty() {
            continue;
        }
        parts.push(format!("{title}\n{body}"));
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_reference_is_the_shared_source() {
        let value = guide_value();
        let sections = value["sections"].as_array().expect("sections");
        assert!(!sections.is_empty());
        let text = usage_reference();
        let expected = render_guide(&value);
        assert_eq!(text, expected);
        for section in sections {
            let title = section["title"].as_str().unwrap();
            let body = section["body"].as_str().unwrap();
            assert!(text.contains(title), "{title}");
            assert!(text.contains(body), "{body}");
        }
        assert!(text.contains("APIキー、接続先の URL、Google カレンダーの iCal URL は、設定画面でだけ変えます。"));
        assert!(text.contains("topic を status にして現状を確認します"));
        assert!(text.contains("look_image だけが画素を送る"));
        assert!(!text.contains("思考をオフ"));
    }
}
