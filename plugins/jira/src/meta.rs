//! 網站說某個欄位長什麼樣子（editmeta、createmeta、換狀態要填的欄位都是同一種格式），決定怎麼讓人填、怎麼送。
//! 不寫死自訂欄位的代號；認不得的型別說出來，不亂送。

use serde_json::{Value, json};

use crate::adf;
use crate::api::id_of;
use crate::fields;

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    /// 送給網站的樣子
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Text,
    /// 多行；Cloud 要送 ADF
    Long,
    Number,
    Date,
    DateTime,
    Labels,
    One(Vec<Choice>),
    Many(Vec<Choice>),
    User,
    Users,
    Parent,
    Sprint,
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Meta {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub required: bool,
    pub has_default: bool,
    /// story points：名字會翻譯，看型別
    pub points: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Text(String),
    Picked(Vec<Choice>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    pub meta: Meta,
    pub input: Input,
}

/// 填的字不合這個欄位
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    Number,
    Date,
    Required,
    /// 不是選項裡的
    Choice,
    Unsupported,
}

fn string<'value>(value: &'value Value, name: &str) -> &'value str {
    value.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// 選項的代號，順序跟 `choices` 一樣：平常就是名稱；有重複或帶逗號（分不開好幾個）時用第幾個
pub fn ids(choices: &[Choice]) -> Vec<String> {
    let names: std::collections::BTreeSet<&str> = choices.iter().map(|one| one.label.as_str()).collect();
    if names.len() == choices.len() && !names.iter().any(|one| one.contains(',') || one.trim() != *one) {
        return choices.iter().map(|one| one.label.clone()).collect();
    }
    (0..choices.len()).map(|at| at.to_string()).collect()
}

/// 一個可以選的值：有代號就送代號
fn option(value: &Value) -> Option<Choice> {
    let label = fields::text(value);
    let id = id_of(value);
    let sent = if !id.is_empty() {
        json!({ "id": id })
    } else if let Some(one) = value.get("value").and_then(Value::as_str) {
        json!({ "value": one })
    } else {
        json!({ "name": value.get("name")?.as_str()? })
    };
    (!label.is_empty()).then_some(Choice { label, value: sent })
}

/// 兩層的選單攤平成「上層 / 下層」
fn options(allowed: &[Value]) -> Vec<Choice> {
    let mut all = Vec::new();
    for one in allowed {
        let Some(parent) = option(one) else {
            continue;
        };
        let children = one.get("children").and_then(Value::as_array).into_iter().flatten();
        for child in children.filter_map(option) {
            let mut value = parent.value.clone();
            value["child"] = child.value;
            let name = one.get("value").and_then(Value::as_str).unwrap_or(&parent.label);
            all.push(Choice { label: format!("{name} / {}", child.label), value });
        }
        all.push(parent);
    }
    all
}

pub fn meta(id: &str, value: &Value) -> Meta {
    let schema = value.get("schema").unwrap_or(&Value::Null);
    let (kind, items) = (string(schema, "type"), string(schema, "items"));
    let (system, custom) = (string(schema, "system"), string(schema, "custom"));
    let allowed = value.get("allowedValues").and_then(Value::as_array).filter(|one| !one.is_empty());
    let found = if custom.ends_with(":gh-sprint") {
        Kind::Sprint
    } else if id == "parent" {
        Kind::Parent
    } else if matches!(system, "description" | "environment") || custom.ends_with(":textarea") {
        Kind::Long
    } else if matches!(
        id,
        "project" | "issuetype" | "attachment" | "issuelinks" | "comment" | "worklog" | "timetracking"
    ) {
        Kind::Unsupported(id.to_owned())
    } else if let Some(allowed) = allowed {
        let choices = options(allowed);
        if kind == "array" { Kind::Many(choices) } else { Kind::One(choices) }
    } else {
        match (kind, items) {
            ("user", _) => Kind::User,
            ("array", "user") => Kind::Users,
            ("array", "string") => Kind::Labels,
            ("number", _) => Kind::Number,
            ("date", _) => Kind::Date,
            ("datetime", _) => Kind::DateTime,
            // 史詩連結在自架上是一個單號
            ("string", _) => Kind::Text,
            ("any", _) if custom.ends_with(":gh-epic-link") => Kind::Text,
            _ => Kind::Unsupported(if kind.is_empty() { id.to_owned() } else { kind.to_owned() }),
        }
    };
    let name = string(value, "name");
    let yes = |name: &str| value.get(name).and_then(Value::as_bool) == Some(true);
    Meta {
        id: id.to_owned(),
        name: if name.is_empty() { id.to_owned() } else { name.to_owned() },
        kind: found,
        required: yes("required"),
        has_default: yes("hasDefaultValue"),
        points: custom.ends_with(":jsw-story-points"),
    }
}

/// 能不能改：`operations` 有 `set`（標籤也可以用 `add`、`remove`）
pub fn settable(value: &Value) -> bool {
    let operations = value.get("operations").and_then(Value::as_array).into_iter().flatten();
    operations.filter_map(Value::as_str).any(|one| matches!(one, "set" | "add"))
}

fn person(value: &Value) -> Option<Choice> {
    let (key, id) = ["accountId", "name"].iter().find_map(|key| Some((*key, value.get(*key)?.as_str()?)))?;
    let label = string(value, "displayName");
    Some(Choice { label: if label.is_empty() { id.to_owned() } else { label.to_owned() }, value: json!({ key: id }) })
}

/// 網站上現在的值放進控制項。`raw` 是那個欄位的 JSON；Cloud 的多行欄位給 ADF
pub fn current(meta: &Meta, raw: &Value) -> Input {
    let picked = |choices: &[Choice], raw: &Value| {
        let wanted = option(raw)?;
        let mut sent = wanted.value.clone();
        if let Some(child) = raw.get("child").and_then(option) {
            sent["child"] = child.value;
        }
        choices.iter().find(|one| one.value == sent).cloned().or(Some(wanted))
    };
    let all = raw.as_array().map(Vec::as_slice).unwrap_or_default();
    match &meta.kind {
        Kind::One(choices) => Input::Picked(picked(choices, raw).into_iter().collect()),
        Kind::Many(choices) => Input::Picked(all.iter().filter_map(|one| picked(choices, one)).collect()),
        Kind::User => Input::Picked(person(raw).into_iter().collect()),
        Kind::Users => Input::Picked(all.iter().filter_map(person).collect()),
        Kind::Labels => Input::Text(all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        Kind::Parent => Input::Text(string(raw, "key").to_owned()),
        Kind::Long if raw.is_object() => Input::Text(adf::to_text(raw)),
        Kind::Number => Input::Text(fields::text(raw)),
        _ => Input::Text(raw.as_str().unwrap_or_default().replace('\r', "")),
    }
}

pub fn labels(text: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for one in text.split([' ', ',', '\n', '，', '、']).map(str::trim).filter(|one| !one.is_empty()) {
        if !all.iter().any(|known| known == one) {
            all.push(one.to_owned());
        }
    }
    all
}

fn date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let number = |part: &str| part.parse::<u32>().ok();
    let [year, month, day] = parts[..] else {
        return false;
    };
    year.len() == 4
        && number(year).is_some()
        && month.len() == 2
        && number(month).is_some_and(|one| (1..=12).contains(&one))
        && day.len() == 2
        && number(day).is_some_and(|one| (1..=31).contains(&one))
}

impl Control {
    pub fn new(mut meta: Meta, input: Input) -> Self {
        // 網站上現在的值可能已經不在選項裡：留著，才看得到也不會被清掉
        if let (Kind::One(choices) | Kind::Many(choices), Input::Picked(all)) = (&mut meta.kind, &input) {
            for one in all {
                if !choices.contains(one) {
                    choices.push(one.clone());
                }
            }
        }
        Self { meta, input }
    }

    pub fn empty(meta: Meta) -> Self {
        let input = current(&meta, &Value::Null);
        Self::new(meta, input)
    }

    /// 從下拉選單選的（或舊版的 App 打的名稱）；認不得的留著原來的字，存的時候說
    pub fn choose(&mut self, text: &str) {
        let (Kind::One(choices) | Kind::Many(choices)) = &self.meta.kind else {
            self.input = Input::Text(text.to_owned());
            return;
        };
        let wanted: Vec<&str> = match self.meta.kind {
            Kind::Many(_) => text.split(',').map(str::trim).filter(|one| !one.is_empty()).collect(),
            _ => Some(text.trim()).filter(|one| !one.is_empty()).into_iter().collect(),
        };
        let names = ids(choices);
        let find = |name: &&str| choices.iter().zip(&names).find(|(_, id)| id == name).map(|(one, _)| one.clone());
        let found: Option<Vec<Choice>> = wanted.iter().map(find).collect();
        self.input = found.map_or_else(|| Input::Text(text.to_owned()), Input::Picked);
    }

    pub fn is_empty(&self) -> bool {
        match &self.input {
            Input::Text(one) => one.trim().is_empty(),
            Input::Picked(all) => all.is_empty(),
        }
    }

    /// 送給網站的值；空的是清掉（`null` 或 `[]`）
    pub fn encode(&self, cloud: bool) -> Result<Value, Bad> {
        if let Kind::Unsupported(_) | Kind::Sprint = self.meta.kind {
            return Err(Bad::Unsupported);
        }
        if self.is_empty() {
            if self.meta.required {
                return Err(Bad::Required);
            }
            return Ok(match self.meta.kind {
                Kind::Many(_) | Kind::Users | Kind::Labels => json!([]),
                Kind::Text if self.meta.id == "summary" => return Err(Bad::Required),
                _ => Value::Null,
            });
        }
        match &self.input {
            Input::Picked(all) => Ok(match self.meta.kind {
                Kind::Many(_) | Kind::Users => all.iter().map(|one| one.value.clone()).collect(),
                _ => all.first().map_or(Value::Null, |one| one.value.clone()),
            }),
            Input::Text(text) => {
                let text = text.trim();
                Ok(match self.meta.kind {
                    Kind::One(_) | Kind::Many(_) => return Err(Bad::Choice),
                    Kind::Long if cloud => adf::from_text(text),
                    Kind::Long => Value::String(text.replace('\r', "")),
                    Kind::Number => {
                        let number: f64 = text.parse().map_err(|_| Bad::Number)?;
                        serde_json::Number::from_f64(number).map(Value::Number).ok_or(Bad::Number)?
                    }
                    Kind::Date => {
                        if !date(text) {
                            return Err(Bad::Date);
                        }
                        text.into()
                    }
                    Kind::DateTime => {
                        // `2027-01-31 13:00`：時區照這台電腦要另外問，所以要整串寫好
                        if !text.contains('T') || !text.split_once('T').is_some_and(|(day, _)| date(day)) {
                            return Err(Bad::Date);
                        }
                        text.into()
                    }
                    Kind::Labels => labels(text).into(),
                    Kind::Parent => json!({ "key": text.to_ascii_uppercase() }),
                    _ => text.into(),
                })
            }
        }
    }

    /// 確認時給人看的
    pub fn shown(&self) -> String {
        match &self.input {
            Input::Text(text) => match self.meta.kind {
                Kind::Labels => labels(text).join(", "),
                _ => text.trim().to_owned(),
            },
            Input::Picked(all) => all.iter().map(|one| one.label.as_str()).collect::<Vec<_>>().join(", "),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Bad, Control, Input, Kind, current, meta};

    #[test]
    fn the_shape_of_a_field_decides_how_it_is_filled() {
        let cascading = meta(
            "customfield_1",
            &json!({ "name": "Area", "schema": { "type": "option-with-child" },
                "allowedValues": [{ "id": "1", "value": "Asia", "children": [{ "id": "2", "value": "Taipei" }] }] }),
        );
        let Kind::One(all) = &cascading.kind else { panic!("{cascading:?}") };
        assert_eq!(
            (all[0].label.as_str(), &all[0].value),
            ("Asia / Taipei", &json!({ "id": "1", "child": { "id": "2" } }))
        );
        let raw = json!({ "id": "1", "value": "Asia", "child": { "id": "2", "value": "Taipei" } });
        assert_eq!(current(&cascading, &raw), Input::Picked(vec![all[0].clone()]));
        let sprint = meta("customfield_2", &json!({ "schema": { "type": "array", "custom": "x:gh-sprint" } }));
        assert_eq!(sprint.kind, Kind::Sprint);
        let odd = meta("customfield_3", &json!({ "schema": { "type": "option2" } }));
        assert_eq!(Control::empty(odd).encode(false), Err(Bad::Unsupported));
    }

    #[test]
    fn a_choice_is_found_by_its_name_or_its_place() {
        let of = |kind: &str, names: &[&str]| {
            let allowed: Vec<_> =
                names.iter().enumerate().map(|(at, name)| json!({ "id": at.to_string(), "value": name })).collect();
            Control::empty(meta("customfield_1", &json!({ "schema": { "type": kind }, "allowedValues": allowed })))
        };
        let mut many = of("array", &["Web", "iOS"]);
        many.choose("iOS,Web");
        assert_eq!(many.encode(false), Ok(json!([{ "id": "1" }, { "id": "0" }])));
        many.choose("iOS,Wat");
        assert_eq!(many.encode(false), Err(Bad::Choice), "認不得的不會默默清掉");
        many.choose("");
        assert_eq!(many.encode(false), Ok(json!([])));
        // 名稱帶逗號：代號是第幾個
        let mut odd = of("option", &["A, B", "C"]);
        odd.choose("0");
        assert_eq!(odd.shown(), "A, B");
        // 網站上的值已經不在選項裡
        let gone = Control::new(of("option", &["C"]).meta, current(&odd.meta, &json!({ "id": "9", "value": "Old" })));
        assert!(matches!(&gone.meta.kind, Kind::One(all) if all.len() == 2) && gone.shown() == "Old");
    }

    #[test]
    fn typed_words_become_what_the_site_takes() {
        let control = |schema: Value, text: &str| {
            Control::new(meta("customfield_1", &json!({ "schema": schema })), Input::Text(text.to_owned()))
        };
        assert_eq!(control(json!({ "type": "number" }), " 5 ").encode(false), Ok(json!(5.0)));
        assert_eq!(control(json!({ "type": "number" }), "five").encode(false), Err(Bad::Number));
        assert_eq!(control(json!({ "type": "date" }), "2027-1-2").encode(false), Err(Bad::Date));
        assert_eq!(control(json!({ "type": "date" }), "").encode(false), Ok(Value::Null));
        let labels = control(json!({ "type": "array", "items": "string" }), "a, b a");
        assert_eq!(labels.encode(false), Ok(json!(["a", "b"])));
        let long = control(json!({ "type": "string", "custom": "x:textarea" }), "one");
        assert_eq!(long.encode(false), Ok(json!("one")));
        assert_eq!(long.encode(true).unwrap()["type"], "doc");
    }
}
