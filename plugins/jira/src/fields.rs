//! 把一個欄位的值變成看得懂的字。自訂欄位什麼樣子都有：認得的挑名稱，不認得的列出裡面的每一項，不假裝沒有。

use serde_json::{Map, Value};

/// 物件的名稱在這幾個裡面找，前面的優先
const NAMES: [&str; 6] = ["displayName", "name", "value", "summary", "filename", "key"];

/// `2026-12-29T03:04:05.000+0900` → `2026-12-29 03:04`（照網站給的時區）
pub fn time(text: &str) -> Option<String> {
    let (day, rest) = text.split_once('T')?;
    let shape = |part: &str, mark: char, size: usize| {
        part.len() == size && part.chars().all(|one| one.is_ascii_digit() || one == mark)
    };
    let clock = rest.get(..5)?;
    (shape(day, '-', 10) && shape(clock, ':', 5)).then(|| format!("{day} {clock}"))
}

/// 自架的舊版把 sprint 寫成 `…Sprint@1f[id=1,state=ACTIVE,name=Sprint 1,startDate=…]`
fn sprint(text: &str) -> Option<&str> {
    let inside = text.strip_prefix("com.atlassian.greenhopper")?.split_once("name=")?.1;
    inside.split([',', ']']).next()
}

fn object(value: &Map<String, Value>) -> String {
    let named = NAMES.iter().find_map(|name| value.get(*name)?.as_str()).filter(|one| !one.is_empty());
    if let Some(name) = named {
        // 兩層的選單：後面接選的那一項
        let child = value.get("child").map(text).filter(|one| !one.is_empty());
        return child.map_or_else(|| name.to_owned(), |child| format!("{name} / {child}"));
    }
    let inside = value.iter().filter(|(name, one)| name.as_str() != "self" && !one.is_object() && !one.is_array());
    let mut parts: Vec<(String, String)> =
        inside.map(|(name, one)| (name.clone(), text(one))).filter(|(_, one)| !one.is_empty()).collect();
    parts.sort();
    // 進度、票數這些全是 0 的就是沒有
    if parts.iter().all(|(_, one)| one == "0" || one == "false") {
        return String::new();
    }
    parts.iter().map(|(name, one)| format!("{name}: {one}")).collect::<Vec<_>>().join(", ")
}

/// 沒有值是空字串
pub fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(one) => one.to_string(),
        Value::Number(one) => one.as_i64().map_or_else(|| short(one.as_f64()), |whole| whole.to_string()),
        Value::String(one) => {
            let one = one.trim().replace('\r', "");
            time(&one).or_else(|| sprint(&one).map(str::to_owned)).unwrap_or(one)
        }
        Value::Array(all) => all.iter().map(text).filter(|one| !one.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(one) => object(one),
    }
}

/// Jira 的數字欄位都是小數：`3.0` 寫成 `3`
fn short(value: Option<f64>) -> String {
    value.map_or_else(String::new, |one| one.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::text;

    #[test]
    fn values_of_every_shape_become_words() {
        for (value, expected) in [
            (json!(null), ""),
            (json!([]), ""),
            (json!(3.0), "3"),
            (json!(2.5), "2.5"),
            (json!("2026-12-29T03:04:05.000+0900"), "2026-12-29 03:04"),
            (json!("Try Tuesday"), "Try Tuesday"),
            (json!({ "self": "u", "displayName": "Mei", "accountId": "1" }), "Mei"),
            (json!([{ "name": "api" }, { "name": "web" }]), "api, web"),
            (json!({ "value": "Asia", "child": { "value": "Taipei" } }), "Asia / Taipei"),
            (json!({ "progress": 0, "total": 0 }), ""),
            (json!({ "self": "u", "watchCount": 2, "isWatching": false }), "isWatching: false, watchCount: 2"),
            (
                json!(["com.atlassian.greenhopper.service.sprint.Sprint@1[id=1,state=ACTIVE,name=Sprint 9,goal=]"]),
                "Sprint 9",
            ),
        ] {
            assert_eq!(text(&value), expected, "{value}");
        }
    }
}
