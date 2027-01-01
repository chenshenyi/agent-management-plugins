//! Jira Cloud 寫入用的 ADF（Atlassian Document Format）。這裡只寫得出純文字分段：空一行是下一段，單一換行是段內換行。
//! 讀回來時其他的東西（格式、提到人、圖片、表格）只取得出字，所以改之前要先知道會不會弄丟。

use serde_json::{Value, json};

fn paragraph(text: &str) -> Value {
    let mut content = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            content.push(json!({ "type": "hardBreak" }));
        }
        if !line.is_empty() {
            content.push(json!({ "type": "text", "text": line }));
        }
    }
    json!({ "type": "paragraph", "content": content })
}

pub fn from_text(text: &str) -> Value {
    let text = text.replace('\r', "");
    let parts = text.split("\n\n").map(|one| one.trim_matches('\n')).filter(|one| !one.is_empty());
    json!({ "type": "doc", "version": 1, "content": parts.map(paragraph).collect::<Vec<_>>() })
}

fn kind(value: &Value) -> &str {
    value.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn content(value: &Value) -> impl Iterator<Item = &Value> {
    value.get("content").and_then(Value::as_array).into_iter().flatten()
}

fn inline(node: &Value, out: &mut String) {
    match kind(node) {
        "hardBreak" => out.push('\n'),
        _ => {
            let attrs = node.get("attrs");
            let own = node.get("text").or_else(|| attrs?.get("text")).or_else(|| attrs?.get("url"));
            out.push_str(own.and_then(Value::as_str).unwrap_or_default());
            content(node).for_each(|one| inline(one, out));
        }
    }
}

fn blocks(node: &Value, out: &mut Vec<String>) {
    if matches!(kind(node), "paragraph" | "heading" | "codeBlock") {
        let mut text = String::new();
        content(node).for_each(|one| inline(one, &mut text));
        out.push(text);
    } else {
        content(node).for_each(|one| blocks(one, out));
    }
}

/// 只取字
pub fn to_text(doc: &Value) -> String {
    let mut out = Vec::new();
    blocks(doc, &mut out);
    out.join("\n\n")
}

/// 只有段落、字與換行：照 [`from_text`] 寫回去不會弄丟東西
pub fn is_plain(doc: &Value) -> bool {
    content(doc).all(|block| {
        kind(block) == "paragraph"
            && content(block).all(|one| matches!(kind(one), "text" | "hardBreak") && one.get("marks").is_none())
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{from_text, is_plain, to_text};

    #[test]
    fn plain_text_goes_there_and_back() {
        let text = "one\ntwo\n\nthree";
        let doc = from_text(text);
        assert_eq!(doc["content"].as_array().unwrap().len(), 2);
        assert_eq!(doc["content"][0]["content"][1]["type"], "hardBreak");
        assert_eq!(to_text(&doc), text);
        assert!(is_plain(&doc));
    }

    #[test]
    fn anything_else_is_noticed() {
        let bold = json!({ "type": "doc", "content": [{ "type": "paragraph", "content": [
            { "type": "text", "text": "a", "marks": [{ "type": "strong" }] },
            { "type": "mention", "attrs": { "id": "1", "text": "@Mei" } } ] }] });
        assert!(!is_plain(&bold));
        assert_eq!(to_text(&bold), "a@Mei");
        assert!(!is_plain(&json!({ "type": "doc", "content": [{ "type": "bulletList", "content": [] }] })));
    }
}
