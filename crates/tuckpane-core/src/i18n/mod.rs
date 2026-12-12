//! Trilingual localization (`zh-CN`, `en-US`, `ja-JP`) embedded from JSON tables.

use crate::models::AppLanguage;
use std::collections::BTreeMap;
use std::sync::OnceLock;
static ZH: OnceLock<BTreeMap<String, String>> = OnceLock::new();
static EN: OnceLock<BTreeMap<String, String>> = OnceLock::new();
static JA: OnceLock<BTreeMap<String, String>> = OnceLock::new();
fn load(raw: &str) -> BTreeMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
}
pub fn locale_table(language: AppLanguage) -> &'static BTreeMap<String, String> {
    match language {
        AppLanguage::ChineseSimplified => {
            ZH.get_or_init(|| load(include_str!("../../assets/locales/zh-CN.json")))
        }
        AppLanguage::English => {
            EN.get_or_init(|| load(include_str!("../../assets/locales/en-US.json")))
        }
        AppLanguage::Japanese => {
            JA.get_or_init(|| load(include_str!("../../assets/locales/ja-JP.json")))
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct I18n {
    language: AppLanguage,
}
impl Default for I18n {
    fn default() -> Self {
        Self::new(AppLanguage::ChineseSimplified)
    }
}
impl I18n {
    pub const EXPECTED_KEY_COUNT: usize = 535;
    pub const fn new(language: AppLanguage) -> Self {
        Self { language }
    }
    pub const fn all_languages() -> [AppLanguage; 3] {
        [
            AppLanguage::ChineseSimplified,
            AppLanguage::English,
            AppLanguage::Japanese,
        ]
    }
    pub fn set_language(&mut self, language: AppLanguage) {
        self.language = language;
    }
    getters! {
        pub const fn language(&self) -> AppLanguage = self.language;
        pub fn get_exact(&self, key: &str) -> Option<&'static str> = locale_table(self.language).get(key).map(String::as_str);
        pub fn format(&self, key: &str, args: &[&str]) -> String = Self::format_for(self.language, key, args);
        pub fn default_organizer_name(&self) -> &'static str = locale_table(self.language).get("DefaultOrganizerName").map(String::as_str).unwrap_or("收纳窗");
        pub fn format_for(language: AppLanguage, key: &str, args: &[&str]) -> String = format_indexed(Self::lookup(language, key), args);
    }
    pub fn get<'a>(&self, key: &'a str) -> &'a str {
        Self::lookup(self.language, key)
    }
    pub fn lookup(language: AppLanguage, key: &str) -> &str {
        locale_table(language)
            .get(key)
            .or_else(|| {
                (language != AppLanguage::ChineseSimplified)
                    .then(|| locale_table(AppLanguage::ChineseSimplified).get(key))
                    .flatten()
            })
            .map_or(key, String::as_str)
    }
}
pub fn format_indexed(template: &str, args: &[&str]) -> String {
    let mut out =
        String::with_capacity(template.len() + args.iter().map(|a| a.len()).sum::<usize>());
    let (b, mut i) = (template.as_bytes(), 0);
    while i < b.len() {
        match b[i] {
            b'{' => {
                if b.get(i + 1) == Some(&b'{') {
                    out.push('{');
                    i += 2;
                    continue;
                }
                if let Some(rel) = template[i + 1..].find('}') {
                    let idx_part = template[i + 1..i + 1 + rel].split(':').next().unwrap_or("");
                    if let Ok(idx) = idx_part.parse::<usize>()
                        && let Some(arg) = args.get(idx)
                    {
                        out.push_str(arg);
                        i += rel + 2;
                        continue;
                    }
                }
                out.push('{');
                i += 1;
            }
            b'}' => {
                out.push('}');
                i += if b.get(i + 1) == Some(&b'}') { 2 } else { 1 };
            }
            _ => {
                let Some(ch) = template[i..].chars().next() else {
                    break;
                };
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}
