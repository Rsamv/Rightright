use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;

pub const DEFAULT_READING_MEMORY_DIR: &str = r"D:\pyhtonproject\Rightright\reading-memory";

fn default_hotkey() -> String {
    "ctrl+shift+t".to_string()
}

fn default_snip_hotkey() -> String {
    "ctrl+shift+a".to_string()
}

fn default_rec_hotkey() -> String {
    "ctrl+shift+r".to_string()
}

fn default_rec_engine() -> String {
    "builtin".to_string()
}

fn default_rec_fps() -> u32 {
    60
}

fn default_rec_quality() -> String {
    "high".to_string()
}

fn default_rec_scale() -> String {
    "native".to_string()
}

fn default_rec_audio() -> String {
    "system".to_string()
}

fn default_true() -> bool {
    true
}

fn default_empty() -> String {
    String::new()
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
    /// 全局录屏快捷键，例如 ctrl+shift+r
    #[serde(default = "default_rec_hotkey")]
    pub rec_hotkey: String,
    /// 打开主页面快捷键（默认留空，不设置）
    #[serde(default = "default_empty")]
    pub show_hotkey: String,
    /// 打开设置页快捷键（默认留空，不设置）
    #[serde(default = "default_empty")]
    pub settings_hotkey: String,
    /// 录屏引擎："builtin"(单EXE内置2K60) | "external"(调用外部ffmpeg)
    #[serde(default = "default_rec_engine")]
    pub rec_engine: String,
    /// 外部录屏程序路径（如 ffmpeg.exe；空串则自动探测同目录或 PATH）
    #[serde(default = "default_empty")]
    pub rec_external_path: String,
    /// 外部程序自定义附加输出参数（留空按画质/FPS自动生成）
    #[serde(default = "default_empty")]
    pub rec_external_args: String,
    /// 录屏帧率：24 / 30 / 60
    #[serde(default = "default_rec_fps")]
    pub rec_fps: u32,
    /// 录屏画质："ultra"(原画) | "high"(超清) | "medium"(高清) | "low"(流畅)
    #[serde(default = "default_rec_quality")]
    pub rec_quality: String,
    /// 输出分辨率档位："native"(原尺寸) | "1080p" | "720p"
    #[serde(default = "default_rec_scale")]
    pub rec_scale: String,
    /// 音频录制："system"(系统声音) | "mic"(麦克风) | "both"(系统+麦克风) | "none"(静音)
    #[serde(default = "default_rec_audio")]
    pub rec_audio: String,
    /// 是否录制鼠标指针
    #[serde(default = "default_true")]
    pub rec_cursor: bool,
    /// 录屏保存目录（空串使用默认 %USERPROFILE%\Videos\RR录屏）
    #[serde(default = "default_empty")]
    pub rec_dir: String,
    /// 录屏完成后自动打开目录定位文件
    #[serde(default = "default_true")]
    pub rec_open_after: bool,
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
            rec_hotkey: default_rec_hotkey(),
            show_hotkey: String::new(),
            settings_hotkey: String::new(),
            rec_engine: default_rec_engine(),
            rec_external_path: String::new(),
            rec_external_args: String::new(),
            rec_fps: default_rec_fps(),
            rec_quality: default_rec_quality(),
            rec_scale: default_rec_scale(),
            rec_audio: default_rec_audio(),
            rec_cursor: true,
            rec_dir: String::new(),
            rec_open_after: true,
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

    /// 返回有效的录屏输出目录（默认 %USERPROFILE%\Videos\RR录屏）
    pub fn effective_rec_dir(&self) -> PathBuf {
        let trimmed = self.rec_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
        if let Ok(up) = std::env::var("USERPROFILE") {
            let videos = PathBuf::from(&up).join("Videos");
            if videos.exists() {
                return videos.join("RR录屏");
            }
            let desktop = PathBuf::from(&up).join("Desktop");
            if desktop.exists() {
                return desktop.join("RR录屏");
            }
            return PathBuf::from(up).join("RR录屏");
        }
        std::env::temp_dir().join("RR录屏")
    }

    /// 根据输出分辨率、帧率与 Bandicam/QQ 风格画质档位估算 H.264 目标码率 (bps)
    pub fn rec_bitrate_bps(&self, out_w: u32, out_h: u32) -> u32 {
        let pixels = (out_w as f64) * (out_h as f64);
        let ref_2k = 2560.0 * 1440.0;
        let area_factor = (pixels / ref_2k).clamp(0.15, 2.5);
        let fps = self.rec_fps.clamp(15, 120) as f64;
        let fps_factor = (fps / 60.0).powf(0.75);
        let base_2k60 = match self.rec_quality.as_str() {
            "ultra" => 24_000_000.0,
            "high" => 16_000_000.0,
            "medium" => 8_000_000.0,
            "low" => 4_000_000.0,
            _ => 16_000_000.0,
        };
        let bps = (base_2k60 * area_factor * fps_factor).round() as u32;
        bps.clamp(1_000_000, 50_000_000)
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
