//! 翻譯與帶資料的句子。

use std::collections::BTreeMap;
use std::path::Path;

pub struct Say(pub BTreeMap<String, String>);

impl Say {
    pub fn tr(&self, source: &str) -> String {
        self.0.get(source).map_or(source, String::as_str).to_owned()
    }

    /// `{名稱}` 換成值；一次換完，值裡的大括號不會再被換
    pub fn with(&self, source: &str, values: &[(&str, &str)]) -> String {
        let text = self.tr(source);
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(start) = rest.find('{') {
            let (before, from) = rest.split_at(start);
            out.push_str(before);
            let known = values.iter().find(|(name, _)| from[1..].strip_prefix(name).is_some_and(|one| one.starts_with('}')));
            match known {
                Some((name, value)) => {
                    out.push_str(value);
                    rest = &from[name.len() + 2..];
                }
                None => {
                    out.push('{');
                    rest = &from[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }
}

/// 資料夾名稱；沒有名稱的（根目錄）是整個路徑
pub fn folder(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}
