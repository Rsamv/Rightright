use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;

pub const DEFAULT_READING_MEMORY_DIR: &str = r"D:\pyhtonproject\Rightright\reading-memory";

fn default_hotkey() -> String {
    "ctrl+shift+t".to_string()
}

fn default_snip_hotkey() -> String {
    "ctrl+shift+a".to_string()
}

fn default_reading_memory_enabled() -> bool {
    true
}

fn default_reading_memory_dir() -> String {
    DEFAULT_READING_MEMORY_DIR.to_string()
}

fn deserialize_reading_memory_dir<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(default_reading_memory_dir))
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    /// Bing 语言代码，例如 zh-Hans / en / ja
    pub target_lang: String,
    /// 全局翻译快捷键，例如 ctrl+shift+t
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    /// 全局截图快捷键，例如 ctrl+shift+a
    #[serde(default = "default_snip_hotkey")]
    pub snip_hotkey: String,
    /// 是否启用与 Jadense 共享的划词记忆库
    #[serde(default = "default_reading_memory_enabled")]
    pub reading_memory_enabled: bool,
    /// 共享划词记忆库目录，默认 D:\pyhtonproject\Rightright\reading-memory
    #[serde(
        default = "default_reading_memory_dir",
        deserialize_with = "deserialize_reading_memory_dir"
    )]
    pub reading_memory_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            target_lang: "zh-Hans".to_string(),
            hotkey: default_hotkey(),
            snip_hotkey: default_snip_hotkey(),
            reading_memory_enabled: default_reading_memory_enabled(),
            reading_memory_dir: default_reading_memory_dir(),
        }
    }
}

impl Config {
    /// 返回有效的共享划词记忆库目录路径
    pub fn effective_reading_memory_dir(&self) -> PathBuf {
        let trimmed = self.reading_memory_dir.trim();
        if trimmed.is_empty() {
            PathBuf::from(DEFAULT_READING_MEMORY_DIR)
        } else {
            PathBuf::from(trimmed)
        }
    }
}

fn config_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join("RR").join("config.json")
}

/// 旧版 Rightright 配置路径，仅用于一次性迁移
fn legacy_config_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join("Rightright").join("config.json")
}

pub fn load() -> Config {
    let path = config_path();
    if let Ok(s) = std::fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<Config>(&s) {
            return cfg;
        }
    }
    // 新路径不存在/损坏：尝试迁移旧 Rightright 配置（保留用户自定义快捷键/语言）
    if let Ok(s) = std::fs::read_to_string(legacy_config_path()) {
        if let Ok(cfg) = serde_json::from_str::<Config>(&s) {
            save(&cfg);
            return cfg;
        }
    }
    Config::default()
}

pub fn save(cfg: &Config) {
    let path = config_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string_pretty(cfg) {
        let _ = std::fs::write(&path, s);
    }
}

/// (显示名, Bing 代码) —— 顺序即下拉框顺序
pub const LANGS: &[(&str, &str)] = &[
    ("简体中文", "zh-Hans"),
    ("繁體中文", "zh-Hant"),
    ("English", "en"),
    ("日本語", "ja"),
    ("한국어", "ko"),
    ("Français", "fr"),
    ("Deutsch", "de"),
    ("Español", "es"),
    ("Русский", "ru"),
    ("Português", "pt"),
    ("Italiano", "it"),
    ("ไทย", "th"),
    ("Tiếng Việt", "vi"),
    ("العربية", "ar"),
];

/// Bing 代码 -> Google 网页端点代码
pub fn to_google_code(bing: &str) -> &str {
    match bing {
        "zh-Hans" => "zh-CN",
        "zh-Hant" => "zh-TW",
        other => other,
    }
}

/// Bing 代码 -> 有道 demo 端点代码
pub fn to_youdao_code(bing: &str) -> &str {
    match bing {
        "zh-Hans" => "zh-CHS",
        "zh-Hant" => "zh-CHT",
        other => other,
    }
}

/// Bing 代码 -> MyMemory 目标代码
pub fn to_mymemory_code(bing: &str) -> &str {
    match bing {
        "zh-Hans" => "zh-CN",
        "zh-Hant" => "zh-TW",
        other => other,
    }
}
