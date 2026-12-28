//! Lightweight structural checks for JSON embedded in `create_html` / `edit_html`.
//!
//! Findings are appended to the tool result so the model can fix the data with
//! `edit_html`. The HTML file is still saved. Templates other than the
//! inheritance chart, and raw HTML, stay unchanged.

use serde_json::Value;

use super::create_html::{ARGOS_DATA_END, ARGOS_DATA_START};

/// Append findings to a successful tool message. Empty findings leave the text as-is.
pub fn with_findings(message: &str, data: Option<&Value>) -> String {
    let Some(data) = data else {
        return message.to_string();
    };
    let findings = findings_for_data(data);
    if findings.is_empty() {
        return message.to_string();
    }
    let mut out = message.trim_end().to_string();
    out.push_str("\nデータの確認:\n");
    for finding in findings {
        out.push_str("- ");
        out.push_str(&finding);
        out.push('\n');
    }
    out.push_str("問題があれば edit_html の data で直し、output_file で読み直してください。");
    out
}

pub fn data_from_args(args: &Value) -> Option<Value> {
    let value = args.get("data")?;
    match value {
        Value::Null => None,
        Value::String(text) => serde_json::from_str(text.trim()).ok(),
        other => Some(other.clone()),
    }
}

pub fn data_from_html(html: &str) -> Option<Value> {
    let start = html.find(ARGOS_DATA_START)?;
    let after = start + ARGOS_DATA_START.len();
    let end_rel = html[after..].find(ARGOS_DATA_END)?;
    serde_json::from_str(&html[after..after + end_rel]).ok()
}

pub fn findings_for_data(data: &Value) -> Vec<String> {
    let mut findings = Vec::new();
    if let Some(obj) = data.as_object() {
        if obj.contains_key("persons") && !obj.get("persons").is_some_and(Value::is_array) {
            findings.push("persons が配列ではありません。".into());
        }
        if obj.contains_key("marriages") && !obj.get("marriages").is_some_and(Value::is_array) {
            findings.push("marriages が配列ではありません。".into());
        }
    }
    if looks_like_inheritance_chart(data) {
        findings.extend(inheritance_findings(data));
    }
    findings
}

fn looks_like_inheritance_chart(data: &Value) -> bool {
    let Some(persons) = data.get("persons").and_then(Value::as_array) else {
        return false;
    };
    if data.get("decedent").is_some() || data.get("marriages").is_some() {
        return true;
    }
    persons.iter().any(|person| {
        person.get("of").is_some() || person.get("kind").is_some() || person.get("rel").is_some()
    })
}

fn inheritance_findings(data: &Value) -> Vec<String> {
    let mut findings = Vec::new();
    let persons = data
        .get("persons")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut by_id: Vec<(String, &Value)> = Vec::new();
    let mut seen = Vec::<String>::new();
    for person in &persons {
        let Some(id) = person.get("id").and_then(Value::as_str).map(str::trim) else {
            findings.push("persons の要素に id がありません。".into());
            continue;
        };
        if id.is_empty() {
            findings.push("persons の要素に id がありません。".into());
            continue;
        }
        if seen.iter().any(|known| known == id) {
            findings.push(format!("persons の id が重複しています（{id}）。"));
        } else {
            seen.push(id.to_string());
            by_id.push((id.to_string(), person));
        }
        if person
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            findings.push(format!("id {id} に name がありません。"));
        }
    }

    let decedent = data
        .get("decedent")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if decedent.is_empty() {
        findings.push("decedent（被相続人の id）がありません。".into());
    } else if !seen.iter().any(|id| id == decedent) {
        findings.push(format!("decedent（{decedent}）が persons にありません。"));
    }

    let lookup = |id: &str| by_id.iter().find(|(known, _)| known == id).map(|(_, p)| *p);

    for person in &persons {
        let id = person.get("id").and_then(Value::as_str).unwrap_or("");
        for parent in parent_ids(person) {
            if parent == id {
                findings.push(format!("{id} が自分自身を親にしています。"));
            } else if lookup(&parent).is_none() {
                findings.push(format!(
                    "{id} の of が存在しない id（{parent}）を参照しています。"
                ));
            }
        }
    }

    let marriages = data
        .get("marriages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (index, marriage) in marriages.iter().enumerate() {
        for key in ["a", "b"] {
            let id = marriage.get(key).and_then(Value::as_str).unwrap_or("");
            if id.is_empty() || lookup(id).is_none() {
                findings.push(format!(
                    "marriages[{index}].{key} が存在しない id を参照しています。"
                ));
            }
        }
    }

    if has_parent_cycle(&persons) {
        findings.push("親子関係が循環しています。of の参照を確認してください。".into());
    }

    if !decedent.is_empty() {
        if let Some(person) = lookup(decedent) {
            if text_field(person, "death").is_empty() {
                findings.push("警告: 被相続人に死亡日（death）がありません。".into());
            }
        }
        for person in &persons {
            if !marked_heir(person) {
                continue;
            }
            let parents = parent_ids(person);
            // 被相続人の子は第1順位の相続人であり、生存配偶者の死亡日不足は代襲ではない。
            if parents.iter().any(|parent| parent == decedent) {
                continue;
            }
            let child_name = text_field(person, "name");
            let child_id = person.get("id").and_then(Value::as_str).unwrap_or("");
            let any_parent_death = parents.iter().any(|parent| {
                lookup(parent).is_some_and(|par| !text_field(par, "death").is_empty())
            });
            if any_parent_death {
                continue;
            }
            for parent in parents {
                if let Some(par) = lookup(&parent) {
                    if text_field(par, "death").is_empty() {
                        let parent_name = text_field(par, "name");
                        findings.push(format!(
                            "警告: {child_name}（{child_id}）が相続人または代襲相続人ですが、親（{parent_name}）に死亡の記載がありません。"
                        ));
                    }
                }
            }
        }
        let isolated = isolated_ids(&persons, &marriages, decedent);
        if !isolated.is_empty() {
            findings.push(format!(
                "警告: 被相続人と婚姻・親子でつながっていない人がいます（{}）。",
                isolated.join("、")
            ));
        }
    }

    findings
}

fn parent_ids(person: &Value) -> Vec<String> {
    match person.get("of") {
        Some(Value::String(id)) if !id.trim().is_empty() => vec![id.trim().to_string()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn text_field(person: &Value, key: &str) -> String {
    person
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn marked_heir(person: &Value) -> bool {
    let blob = format!(
        "{} {} {}",
        text_field(person, "role"),
        text_field(person, "kind"),
        text_field(person, "note")
    );
    let stripped = blob.replace("被相続人", "");
    if [
        "代襲相続人ではない",
        "代襲相続人でない",
        "代襲相続人ではありません",
        "相続人にならない",
        "相続人になりません",
        "相続人ではありません",
        "相続人ではない",
        "相続人でない",
        "非相続人",
        "相続人なし",
        "代襲しない",
        "代襲相続しない",
    ]
    .iter()
    .any(|phrase| stripped.contains(phrase))
    {
        return false;
    }
    stripped.contains("代襲相続人") || stripped.contains("相続人")
}

fn has_parent_cycle(persons: &[Value]) -> bool {
    let mut children: Vec<(String, Vec<String>)> = Vec::new();
    for person in persons {
        let Some(id) = person.get("id").and_then(Value::as_str) else {
            continue;
        };
        for parent in parent_ids(person) {
            if let Some((_, kids)) = children.iter_mut().find(|(known, _)| known == &parent) {
                kids.push(id.to_string());
            } else {
                children.push((parent, vec![id.to_string()]));
            }
        }
    }
    let mut walk = std::collections::HashMap::<String, u8>::new();
    fn dfs(
        id: &str,
        children: &[(String, Vec<String>)],
        walk: &mut std::collections::HashMap<String, u8>,
    ) -> bool {
        match walk.get(id).copied() {
            Some(1) => return true,
            Some(2) => return false,
            _ => {}
        }
        walk.insert(id.to_string(), 1);
        if let Some((_, kids)) = children.iter().find(|(known, _)| known == id) {
            for child in kids {
                if dfs(child, children, walk) {
                    return true;
                }
            }
        }
        walk.insert(id.to_string(), 2);
        false
    }
    persons.iter().any(|person| {
        person
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| dfs(id, &children, &mut walk))
    })
}

fn isolated_ids(persons: &[Value], marriages: &[Value], decedent: &str) -> Vec<String> {
    let mut adj: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let mut link = |a: &str, b: &str| {
        if a.is_empty() || b.is_empty() || a == b {
            return;
        }
        adj.entry(a.to_string()).or_default().push(b.to_string());
        adj.entry(b.to_string()).or_default().push(a.to_string());
    };
    for marriage in marriages {
        let a = marriage.get("a").and_then(Value::as_str).unwrap_or("");
        let b = marriage.get("b").and_then(Value::as_str).unwrap_or("");
        link(a, b);
    }
    for person in persons {
        let id = person.get("id").and_then(Value::as_str).unwrap_or("");
        for parent in parent_ids(person) {
            link(id, &parent);
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![decedent.to_string()];
    seen.insert(decedent.to_string());
    while let Some(id) = stack.pop() {
        if let Some(next) = adj.get(&id) {
            for other in next {
                if seen.insert(other.clone()) {
                    stack.push(other.clone());
                }
            }
        }
    }
    persons
        .iter()
        .filter_map(|person| person.get("id").and_then(Value::as_str))
        .filter(|id| !seen.contains(*id))
        .map(ToOwned::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn other_templates_and_raw_objects_stay_quiet() {
        assert!(findings_for_data(&json!({"rows": []})).is_empty());
        assert!(
            findings_for_data(&json!({"nodes": [{"id": "n1", "name": "甲"}], "edges": []}))
                .is_empty()
        );
        assert!(findings_for_data(&json!({"name": "計算"})).is_empty());
        let msg = with_findings("保存しました。", Some(&json!({"rows": []})));
        assert_eq!(msg, "保存しました。");
    }

    #[test]
    fn inheritance_chart_reports_errors_and_warnings() {
        let dup = findings_for_data(&json!({
            "decedent": "p1",
            "persons": [
                {"id": "p1", "name": "被相続人", "kind": "dec"},
                {"id": "p1", "name": "別人"}
            ]
        }));
        assert!(dup.iter().any(|item| item.contains("重複")), "{dup:?}");

        let missing = findings_for_data(&json!({
            "persons": [{"id": "p1", "name": "被相続人", "kind": "dec"}]
        }));
        assert!(
            missing.iter().any(|item| item.contains("decedent")),
            "{missing:?}"
        );

        let bad_ref = findings_for_data(&json!({
            "decedent": "p1",
            "persons": [{"id": "p1", "name": "被相続人", "kind": "dec", "of": "missing"}]
        }));
        assert!(
            bad_ref.iter().any(|item| item.contains("存在しない")),
            "{bad_ref:?}"
        );

        let cycle = findings_for_data(&json!({
            "decedent": "p1",
            "persons": [
                {"id": "p1", "name": "被相続人", "kind": "dec", "of": "p2"},
                {"id": "p2", "name": "子", "of": "p1"}
            ]
        }));
        assert!(cycle.iter().any(|item| item.contains("循環")), "{cycle:?}");

        let warns = findings_for_data(&json!({
            "decedent": "p1",
            "persons": [
                {"id": "p1", "name": "被相続人", "kind": "dec"},
                {"id": "p2", "name": "長男", "of": "p1"},
                {"id": "p3", "name": "孫", "of": "p2", "role": "代襲相続人"},
                {"id": "p9", "name": "知人"}
            ]
        }));
        assert!(
            warns.iter().any(|item| item.contains("死亡日")),
            "{warns:?}"
        );
        assert!(
            warns.iter().any(|item| item.contains("代襲相続")),
            "{warns:?}"
        );
        assert!(warns.iter().any(|item| item.contains("p9")), "{warns:?}");

        let direct_child = findings_for_data(&json!({
            "decedent": "p1",
            "persons": [
                {"id": "p1", "name": "被相続人", "kind": "dec", "death": "令和7年12月1日"},
                {"id": "p2", "name": "配偶者", "role": "相続人"},
                {"id": "p3", "name": "長男", "role": "相続人", "of": ["p1", "p2"]}
            ],
            "marriages": [{"id": "m1", "a": "p1", "b": "p2"}]
        }));
        assert!(
            !direct_child
                .iter()
                .any(|item| item.contains("代襲") || item.contains("死亡の記載")),
            "{direct_child:?}"
        );

        for phrase in [
            "被相続人",
            "相続人ではない",
            "非相続人",
            "相続人でない",
            "相続人なし",
            "代襲相続人ではない",
            "相続人にならない",
            "相続人ではありません",
        ] {
            let quiet = findings_for_data(&json!({
                "decedent": "p1",
                "persons": [
                    {"id": "p1", "name": "本人", "kind": "dec", "death": "令和7年1月1日", "role": phrase},
                    {"id": "p2", "name": "長男", "of": "p1"},
                    {"id": "p3", "name": "孫", "of": "p2", "role": phrase}
                ]
            }));
            assert!(
                !quiet.iter().any(|item| item.contains("代襲相続の前提")
                    || item.contains("相続人または代襲相続人")),
                "{phrase}: {quiet:?}"
            );
        }

        let living_spouse = findings_for_data(&json!({
            "decedent": "p1",
            "persons": [
                {"id": "p1", "name": "被相続人", "kind": "dec", "death": "令和7年12月1日"},
                {"id": "p2", "name": "長男", "death": "令和6年1月1日", "of": "p1"},
                {"id": "p3", "name": "長男の妻"},
                {"id": "p4", "name": "孫", "role": "代襲相続人", "of": ["p2", "p3"]}
            ],
            "marriages": [{"id": "m1", "a": "p2", "b": "p3"}]
        }));
        assert!(
            !living_spouse
                .iter()
                .any(|item| item.contains("死亡の記載") || item.contains("代襲相続の前提")),
            "{living_spouse:?}"
        );

        let text = with_findings(
            "保存しました。",
            Some(&json!({
                "decedent": "p1",
                "persons": [{"id": "p1", "name": "被相続人", "kind": "dec"}]
            })),
        );
        assert!(text.contains("データの確認"), "{text}");
        assert!(text.contains("edit_html"), "{text}");
        assert!(text.contains("output_file"), "{text}");
        assert!(!text.contains("秀平") && !text.contains("吉田"), "{text}");
    }
}
