// 跨应用共享划词记忆核心模块（Rightright / RR <-> Jadense in Zotero）。
// 对齐 D:\pyhtonproject\Rightright\reading-memory\INTEGRATION.md（schemaVersion: 1）：
// - 共享目录默认 D:\pyhtonproject\Rightright\reading-memory\
// - 维护 memory.json 与自动渲染的 划词记忆库.md
// - 每次写盘均在串行锁内重读最新磁盘副本 -> 确定性合并 -> 临时文件 + MoveFileExW 原子替换。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;

pub const SCHEMA_VERSION: u32 = 1;
pub const JSON_FILE: &str = "memory.json";
pub const MARKDOWN_FILE: &str = "划词记忆库.md";

static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryEntryKind {
    Word,
    Phrase,
    Sentence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemorySourceApp {
    Jadense,
    Rr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryMeaning {
    pub id: String,
    pub text: String,
    pub target_language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_key: Option<String>,
    pub source_app: MemorySourceApp,
    pub created_at: String,
    pub updated_at: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryExtractedTerm {
    pub source: String,
    pub target: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPattern {
    pub template: String,
    pub usage: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySentenceAnalysis {
    #[serde(default)]
    pub terms: Vec<MemoryExtractedTerm>,
    #[serde(default)]
    pub patterns: Vec<MemoryPattern>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub updated_at: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub id: String,
    pub normalized_key: String,
    pub text: String,
    pub kind: MemoryEntryKind,
    pub lookup_count: u64,
    #[serde(default)]
    pub jadense_lookup_count: u64,
    #[serde(default)]
    pub rr_lookup_count: u64,
    pub first_seen_at: String,
    pub last_seen_at: String,
    #[serde(default)]
    pub meanings: Vec<MemoryMeaning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<MemorySentenceAnalysis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom_kind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingMemoryStore {
    pub schema_version: u32,
    pub updated_at: String,
    #[serde(default)]
    pub entries: Vec<MemoryEntry>,
}

#[derive(Debug, Clone)]
pub struct MemoryLookupMeta {
    pub target_language: String,
    pub source_language: Option<String>,
    pub context: Option<String>,
    pub source_title: Option<String>,
    pub source_page: Option<String>,
    pub item_key: Option<String>,
    pub source_app: MemorySourceApp,
    pub now: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MemoryLookupHit {
    pub entry: MemoryEntry,
    pub meanings: Vec<MemoryMeaning>,
}

#[derive(Debug, Clone)]
pub struct RecordTranslationResult {
    pub store: ReadingMemoryStore,
    pub entry: MemoryEntry,
    pub matched: bool,
    pub is_new_meaning: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadingMemoryStats {
    pub total: usize,
    pub words: usize,
    pub phrases: usize,
    pub sentences: usize,
    pub total_lookups: u64,
}

/// 统一跨端语言代码（RR Bing 代码 <-> 共享标准代码）。
pub fn to_memory_lang(bing_or_lang: &str) -> String {
    let raw = bing_or_lang.trim();
    if raw.is_empty() {
        return "zh-CN".to_string();
    }
    match raw.to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-hans" | "zh_cn" => "zh-CN".to_string(),
        "zh-tw" | "zh-hk" | "zh-hant" | "zh_tw" => "zh-TW".to_string(),
        "auto" => "auto".to_string(),
        _ => raw.to_string(),
    }
}

fn replace_dash(c: char) -> char {
    match c {
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        _ => c,
    }
}

fn is_edge_punct(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '“' | '”' | '‘' | '’'
                | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '《' | '》' | '【' | '】'
                | '.' | ',' | ';' | ':' | '!' | '?'
                | '，' | '。' | '；' | '：' | '！' | '？' | '、' | '·' | '—' | '–' | '-'
        )
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for part in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

pub fn clean_display_text(text: &str) -> String {
    let normalized: String = text.nfkc().map(replace_dash).collect();
    collapse_spaces(&normalized)
}

/// 生成稳定归一化键：NFKC -> 破折号统一为 ASCII '-' -> 折叠空白 -> 去首尾标点 -> 小写。
pub fn normalize_key(text: &str) -> String {
    let cleaned = clean_display_text(text);
    let trimmed = cleaned.trim_matches(is_edge_punct);
    trimmed.to_lowercase()
}

/// FNV-1a 32-bit（按 UTF-16 code unit 计算，与 Jadense JS `charCodeAt` 完全一致）。
pub fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 2166136261;
    for unit in input.encode_utf16() {
        hash ^= unit as u32;
        hash = hash.wrapping_mul(16777619);
    }
    hash
}

pub fn memory_entry_id(normalized_key: &str) -> String {
    format!("mem:{:08x}", fnv1a_32(normalized_key))
}

pub fn memory_meaning_id(target_language: &str, text: &str) -> String {
    let norm = format!(
        "{}|{}",
        to_memory_lang(target_language),
        clean_display_text(text).to_lowercase()
    );
    format!("m:{:08x}", fnv1a_32(&norm))
}

fn is_han(c: char) -> bool {
    let u = c as u32;
    (0x4E00..=0x9FFF).contains(&u)
}

/// 自动分类：单 token -> word；2~5 词无句末标点 -> phrase；其余 -> sentence。
pub fn classify_kind(text: &str) -> MemoryEntryKind {
    let cleaned = clean_display_text(text);
    if cleaned.is_empty() {
        return MemoryEntryKind::Word;
    }
    let stripped = cleaned.trim_matches(is_edge_punct);
    let tokens: Vec<&str> = stripped.split_whitespace().filter(|s| !s.is_empty()).collect();
    if stripped
        .chars()
        .any(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | ';' | '；'))
        && tokens.len() >= 4
    {
        return MemoryEntryKind::Sentence;
    }
    if tokens.len() <= 1 {
        let has_han = stripped.chars().any(is_han);
        let len = stripped.chars().count();
        if has_han && len > 10 {
            return MemoryEntryKind::Sentence;
        }
        if has_han && len > 4 {
            return MemoryEntryKind::Phrase;
        }
        return MemoryEntryKind::Word;
    }
    if tokens.len() <= 5
        && !stripped
            .chars()
            .any(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？'))
    {
        return MemoryEntryKind::Phrase;
    }
    MemoryEntryKind::Sentence
}

pub fn now_iso() -> String {
    system_time_to_iso(SystemTime::now())
}

fn system_time_to_iso(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let total_secs = d.as_secs() as i64;
    let millis = d.subsec_millis();
    let days = total_secs.div_euclid(86400);
    let rem = total_secs.rem_euclid(86400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

/// 解析 ISO-8601 时间戳为 UTC 纪元毫秒，便于确定性排序与合并比较。
pub fn parse_iso_ms(iso: &str) -> Option<i64> {
    let s = iso.trim();
    if s.len() < 10 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut secs = days_from_civil(y, m, d) * 86400;
    if s.len() == 10 {
        return Some(secs * 1000);
    }
    let sep = b[10];
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    if s.len() < 19 || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let hh: i64 = s.get(11..13)?.parse().ok()?;
    let mm: i64 = s.get(14..16)?.parse().ok()?;
    let ss: i64 = s.get(17..19)?.parse().ok()?;
    secs += hh * 3600 + mm * 60 + ss;

    let mut idx = 19;
    let mut ms: i64 = 0;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac = &s[start..idx];
        let mut digits = [0u8; 3];
        for (i, ch) in frac.bytes().take(3).enumerate() {
            digits[i] = ch - b'0';
        }
        ms = (digits[0] as i64) * 100 + (digits[1] as i64) * 10 + (digits[2] as i64);
    }

    let mut tz_offset_secs: i64 = 0;
    if idx < b.len() {
        if b[idx] == b'Z' || b[idx] == b'z' {
            tz_offset_secs = 0;
        } else if (b[idx] == b'+' || b[idx] == b'-') && idx + 3 <= b.len() {
            let sign = if b[idx] == b'-' { -1 } else { 1 };
            let oh: i64 = s.get(idx + 1..idx + 3)?.parse().ok()?;
            let om: i64 = if idx + 6 <= b.len() && b[idx + 3] == b':' {
                s.get(idx + 4..idx + 6)?.parse().ok()?
            } else if idx + 5 <= b.len() {
                s.get(idx + 3..idx + 5)?.parse().ok()?
            } else {
                0
            };
            tz_offset_secs = sign * (oh * 3600 + om * 60);
        }
    }

    Some((secs - tz_offset_secs) * 1000 + ms)
}

fn as_iso(val: Option<&Value>, fallback: &str) -> String {
    if let Some(s) = val.and_then(|v| v.as_str()) {
        if parse_iso_ms(s).is_some() {
            return s.to_string();
        }
    }
    fallback.to_string()
}

fn as_u64(val: Option<&Value>, fallback: u64) -> u64 {
    match val {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64))
            .unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn non_empty_capped(val: Option<&Value>, max_chars: usize) -> Option<String> {
    let s = val.and_then(|v| v.as_str())?.trim();
    if s.is_empty() {
        return None;
    }
    if s.chars().count() > max_chars {
        Some(s.chars().take(max_chars).collect())
    } else {
        Some(s.to_string())
    }
}

pub fn create_empty_store(now: Option<&str>) -> ReadingMemoryStore {
    ReadingMemoryStore {
        schema_version: SCHEMA_VERSION,
        updated_at: now.map(str::to_string).unwrap_or_else(now_iso),
        entries: Vec::new(),
    }
}

fn sanitize_meaning(val: &Value, fallback_now: &str) -> Option<MemoryMeaning> {
    let obj = val.as_object()?;
    let text = obj.get("text").and_then(|v| v.as_str())?.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let target_language = to_memory_lang(
        obj.get("targetLanguage")
            .and_then(|v| v.as_str())
            .unwrap_or("zh-CN"),
    );
    let source_app = match obj.get("sourceApp").and_then(|v| v.as_str()) {
        Some("rr") => MemorySourceApp::Rr,
        _ => MemorySourceApp::Jadense,
    };
    let created_at = as_iso(obj.get("createdAt"), fallback_now);
    let updated_at = as_iso(obj.get("updatedAt"), &created_at);
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| memory_meaning_id(&target_language, &text));

    Some(MemoryMeaning {
        id,
        text,
        target_language,
        source_language: non_empty_capped(obj.get("sourceLanguage"), 32),
        context: non_empty_capped(obj.get("context"), 600),
        source_title: non_empty_capped(obj.get("sourceTitle"), 240),
        source_page: non_empty_capped(obj.get("sourcePage"), 32),
        item_key: non_empty_capped(obj.get("itemKey"), 64),
        source_app,
        created_at,
        updated_at,
        count: as_u64(obj.get("count"), 1).max(1),
    })
}

fn sanitize_analysis(val: Option<&Value>, fallback_now: &str) -> Option<MemorySentenceAnalysis> {
    let obj = val?.as_object()?;
    let mut terms = Vec::new();
    if let Some(arr) = obj.get("terms").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(rec) = item.as_object() else { continue };
            let source = clean_display_text(rec.get("source").and_then(|v| v.as_str()).unwrap_or(""));
            let target = clean_display_text(rec.get("target").and_then(|v| v.as_str()).unwrap_or(""));
            if source.is_empty() || target.is_empty() {
                continue;
            }
            let kind = match rec.get("kind").and_then(|v| v.as_str()) {
                Some("word") => "word".to_string(),
                Some("phrase") => "phrase".to_string(),
                _ => {
                    if classify_kind(&source) == MemoryEntryKind::Word {
                        "word".to_string()
                    } else {
                        "phrase".to_string()
                    }
                }
            };
            terms.push(MemoryExtractedTerm { source, target, kind });
        }
    }

    let mut patterns = Vec::new();
    if let Some(arr) = obj.get("patterns").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(rec) = item.as_object() else { continue };
            let template =
                clean_display_text(rec.get("template").and_then(|v| v.as_str()).unwrap_or(""));
            let usage = clean_display_text(rec.get("usage").and_then(|v| v.as_str()).unwrap_or(""));
            if !template.is_empty() && !usage.is_empty() {
                patterns.push(MemoryPattern { template, usage });
            }
        }
    }

    let summary = obj
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if terms.is_empty() && patterns.is_empty() && summary.is_none() {
        return None;
    }

    Some(MemorySentenceAnalysis {
        terms,
        patterns,
        summary,
        updated_at: as_iso(obj.get("updatedAt"), fallback_now),
    })
}

fn sanitize_entry(val: &Value, fallback_now: &str) -> Option<MemoryEntry> {
    let obj = val.as_object()?;
    let text = clean_display_text(obj.get("text").and_then(|v| v.as_str()).unwrap_or(""));
    let norm_src = obj
        .get("normalizedKey")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&text);
    let normalized_key = normalize_key(norm_src);
    if normalized_key.is_empty() || text.is_empty() {
        return None;
    }
    let first_seen_at = as_iso(obj.get("firstSeenAt"), fallback_now);
    let last_seen_at = as_iso(obj.get("lastSeenAt"), &first_seen_at);
    let meanings = obj
        .get("meanings")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| sanitize_meaning(m, &first_seen_at))
                .collect()
        })
        .unwrap_or_default();
    let jadense_lookup_count = as_u64(obj.get("jadenseLookupCount"), 0);
    let rr_lookup_count = as_u64(obj.get("rrLookupCount"), 0);
    let lookup_count = as_u64(obj.get("lookupCount"), 1)
        .max(jadense_lookup_count.saturating_add(rr_lookup_count))
        .max(1);
    let kind = match obj.get("kind").and_then(|v| v.as_str()) {
        Some("word") => MemoryEntryKind::Word,
        Some("phrase") => MemoryEntryKind::Phrase,
        Some("sentence") => MemoryEntryKind::Sentence,
        _ => classify_kind(&text),
    };
    let analysis = sanitize_analysis(obj.get("analysis"), &last_seen_at);
    let example_ids = obj.get("exampleIds").and_then(|v| v.as_array()).and_then(|arr| {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                let s = s.trim();
                if !s.is_empty() && seen.insert(s.to_string()) {
                    ids.push(s.to_string());
                }
            }
        }
        if ids.is_empty() { None } else { Some(ids) }
    });
    let custom_kind = obj
        .get("customKind")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| memory_entry_id(&normalized_key));

    Some(MemoryEntry {
        id,
        normalized_key,
        text,
        kind,
        lookup_count,
        jadense_lookup_count,
        rr_lookup_count,
        first_seen_at,
        last_seen_at,
        meanings,
        analysis,
        example_ids,
        custom_kind,
    })
}

/// 宽容解析磁盘 `memory.json`，损坏或缺失时回退为空库。
pub fn parse_store(raw_json: &str, now: Option<&str>) -> ReadingMemoryStore {
    let fallback_now = now.map(str::to_string).unwrap_or_else(now_iso);
    if raw_json.trim().is_empty() {
        return create_empty_store(Some(&fallback_now));
    }
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(raw_json) else {
        return create_empty_store(Some(&fallback_now));
    };
    let Some(entries_arr) = root.get("entries").and_then(|v| v.as_array()) else {
        return create_empty_store(Some(&fallback_now));
    };
    let entries = entries_arr
        .iter()
        .filter_map(|v| sanitize_entry(v, &fallback_now))
        .collect();
    let mut store = ReadingMemoryStore {
        schema_version: SCHEMA_VERSION,
        updated_at: as_iso(root.get("updatedAt"), &fallback_now),
        entries,
    };
    sort_entries(&mut store);
    store
}

fn sort_entries(store: &mut ReadingMemoryStore) {
    store.entries.sort_by(|a, b| {
        let ta = parse_iso_ms(&a.last_seen_at).unwrap_or(0);
        let tb = parse_iso_ms(&b.last_seen_at).unwrap_or(0);
        tb.cmp(&ta).then_with(|| b.lookup_count.cmp(&a.lookup_count))
    });
}

fn time_ge(a: &str, b: &str) -> bool {
    parse_iso_ms(a).unwrap_or(0) >= parse_iso_ms(b).unwrap_or(0)
}

fn time_le(a: &str, b: &str) -> bool {
    parse_iso_ms(a).unwrap_or(0) <= parse_iso_ms(b).unwrap_or(0)
}

fn merge_meanings(base: &[MemoryMeaning], incoming: &[MemoryMeaning]) -> Vec<MemoryMeaning> {
    let mut by_id: HashMap<String, MemoryMeaning> = HashMap::new();
    for item in base.iter().chain(incoming.iter()) {
        let key = memory_meaning_id(&item.target_language, &item.text);
        match by_id.get(&key) {
            None => {
                let mut m = item.clone();
                m.id = key.clone();
                by_id.insert(key, m);
            }
            Some(existing) => {
                let incoming_newer = time_ge(&item.updated_at, &existing.updated_at);
                let (newer, older) = if incoming_newer {
                    (item, existing)
                } else {
                    (existing, item)
                };
                let created_at = if time_le(&older.created_at, &newer.created_at) {
                    older.created_at.clone()
                } else {
                    newer.created_at.clone()
                };
                let merged = MemoryMeaning {
                    id: key.clone(),
                    text: newer.text.clone(),
                    target_language: newer.target_language.clone(),
                    source_language: newer.source_language.clone().or_else(|| older.source_language.clone()),
                    context: newer.context.clone().or_else(|| older.context.clone()),
                    source_title: newer.source_title.clone().or_else(|| older.source_title.clone()),
                    source_page: newer.source_page.clone().or_else(|| older.source_page.clone()),
                    item_key: newer.item_key.clone().or_else(|| older.item_key.clone()),
                    source_app: newer.source_app,
                    created_at,
                    updated_at: newer.updated_at.clone(),
                    count: older.count.max(newer.count),
                };
                by_id.insert(key, merged);
            }
        }
    }
    let mut out: Vec<MemoryMeaning> = by_id.into_values().collect();
    out.sort_by(|a, b| {
        let ta = parse_iso_ms(&a.updated_at).unwrap_or(0);
        let tb = parse_iso_ms(&b.updated_at).unwrap_or(0);
        tb.cmp(&ta)
    });
    out
}

fn merge_single_entry(a: &MemoryEntry, b: &MemoryEntry) -> MemoryEntry {
    let first_seen_at = if time_le(&a.first_seen_at, &b.first_seen_at) {
        a.first_seen_at.clone()
    } else {
        b.first_seen_at.clone()
    };
    let last_seen_at = if time_ge(&a.last_seen_at, &b.last_seen_at) {
        a.last_seen_at.clone()
    } else {
        b.last_seen_at.clone()
    };
    let jadense_lookup_count = a.jadense_lookup_count.max(b.jadense_lookup_count);
    let rr_lookup_count = a.rr_lookup_count.max(b.rr_lookup_count);
    let lookup_count = a
        .lookup_count
        .max(b.lookup_count)
        .max(jadense_lookup_count.saturating_add(rr_lookup_count));

    let b_newer = time_ge(&b.last_seen_at, &a.last_seen_at);
    let (newer, older) = if b_newer { (b, a) } else { (a, b) };

    let analysis = match (&a.analysis, &b.analysis) {
        (None, rhs) => rhs.clone(),
        (lhs, None) => lhs.clone(),
        (Some(la), Some(lb)) => {
            if time_ge(&lb.updated_at, &la.updated_at) {
                Some(lb.clone())
            } else {
                Some(la.clone())
            }
        }
    };

    let mut seen_examples = HashSet::new();
    let mut example_ids = Vec::new();
    for id in a
        .example_ids
        .iter()
        .flatten()
        .chain(b.example_ids.iter().flatten())
    {
        if seen_examples.insert(id.clone()) {
            example_ids.push(id.clone());
        }
    }

    let custom_kind = a.custom_kind || b.custom_kind;
    let kind = if b.custom_kind {
        b.kind
    } else if a.custom_kind {
        a.kind
    } else {
        newer.kind
    };

    let id = if !a.id.is_empty() {
        a.id.clone()
    } else if !b.id.is_empty() {
        b.id.clone()
    } else {
        memory_entry_id(&a.normalized_key)
    };

    let text = if !older.text.is_empty() {
        older.text.clone()
    } else {
        newer.text.clone()
    };

    MemoryEntry {
        id,
        normalized_key: a.normalized_key.clone(),
        text,
        kind,
        lookup_count,
        jadense_lookup_count,
        rr_lookup_count,
        first_seen_at,
        last_seen_at,
        meanings: merge_meanings(&a.meanings, &b.meanings),
        analysis,
        example_ids: if example_ids.is_empty() { None } else { Some(example_ids) },
        custom_kind,
    }
}

/// 跨进程确定性合并：写入前重读磁盘最新副本后合并，防止 Jadense 与 RR 互相覆盖丢失条目或计数。
pub fn merge_stores(base: &ReadingMemoryStore, incoming: &ReadingMemoryStore) -> ReadingMemoryStore {
    let mut by_key: HashMap<String, MemoryEntry> = HashMap::new();
    for entry in base.entries.iter().chain(incoming.entries.iter()) {
        by_key
            .entry(entry.normalized_key.clone())
            .and_modify(|existing| *existing = merge_single_entry(existing, entry))
            .or_insert_with(|| entry.clone());
    }
    let updated_at = if time_ge(&incoming.updated_at, &base.updated_at) {
        incoming.updated_at.clone()
    } else {
        base.updated_at.clone()
    };
    let mut merged = ReadingMemoryStore {
        schema_version: SCHEMA_VERSION,
        updated_at,
        entries: by_key.into_values().collect(),
    };
    sort_entries(&mut merged);
    merged
}

pub fn find_entry<'a>(store: &'a ReadingMemoryStore, text: &str) -> Option<&'a MemoryEntry> {
    let key = normalize_key(text);
    if key.is_empty() {
        return None;
    }
    store.entries.iter().find(|e| e.normalized_key == key)
}

pub fn find_meanings_for_language(entry: &MemoryEntry, target_language: &str) -> Vec<MemoryMeaning> {
    let lang = to_memory_lang(target_language);
    entry
        .meanings
        .iter()
        .filter(|m| to_memory_lang(&m.target_language) == lang)
        .cloned()
        .collect()
}

pub fn record_hit_view_in_store(
    store: &ReadingMemoryStore,
    text: &str,
    source_app: MemorySourceApp,
    now: Option<&str>,
) -> (ReadingMemoryStore, Option<MemoryEntry>) {
    let key = normalize_key(text);
    if key.is_empty() {
        return (store.clone(), None);
    }
    let mut next = store.clone();
    let ts = now.map(str::to_string).unwrap_or_else(now_iso);
    let Some(pos) = next.entries.iter().position(|e| e.normalized_key == key) else {
        return (next, None);
    };
    {
        let entry = &mut next.entries[pos];
        entry.lookup_count += 1;
        match source_app {
            MemorySourceApp::Jadense => entry.jadense_lookup_count += 1,
            MemorySourceApp::Rr => entry.rr_lookup_count += 1,
        }
        entry.last_seen_at = ts.clone();
    }
    let updated = next.entries[pos].clone();
    next.updated_at = ts;
    sort_entries(&mut next);
    (next, Some(updated))
}

pub fn record_translation_in_store(
    store: &ReadingMemoryStore,
    source_text: &str,
    translated_text: &str,
    meta: &MemoryLookupMeta,
) -> Result<RecordTranslationResult, String> {
    let now = meta.now.clone().unwrap_or_else(now_iso);
    let cleaned_source = clean_display_text(source_text);
    let cleaned_translation = translated_text.trim().to_string();
    let normalized_key = normalize_key(&cleaned_source);
    if normalized_key.is_empty() || cleaned_translation.is_empty() {
        return Err("划词记忆条目要求原文与译文均非空".into());
    }
    let target_language = to_memory_lang(&meta.target_language);
    let meaning_id = memory_meaning_id(&target_language, &cleaned_translation);
    let clip = |opt: &Option<String>, n: usize| -> Option<String> {
        let s = opt.as_deref()?.trim();
        if s.is_empty() {
            None
        } else if s.chars().count() > n {
            Some(s.chars().take(n).collect())
        } else {
            Some(s.to_string())
        }
    };

    let incoming_meaning = MemoryMeaning {
        id: meaning_id.clone(),
        text: cleaned_translation,
        target_language,
        source_language: meta.source_language.clone().filter(|s| !s.trim().is_empty()),
        context: clip(&meta.context, 600),
        source_title: clip(&meta.source_title, 240),
        source_page: clip(&meta.source_page, 32),
        item_key: clip(&meta.item_key, 64),
        source_app: meta.source_app,
        created_at: now.clone(),
        updated_at: now.clone(),
        count: 1,
    };

    let mut next = store.clone();
    next.updated_at = now.clone();
    if let Some(pos) = next.entries.iter().position(|e| e.normalized_key == normalized_key) {
        let entry = &mut next.entries[pos];
        let mut is_new_meaning = false;
        if let Some(midx) = entry.meanings.iter().position(|m| m.id == meaning_id) {
            let prev = &mut entry.meanings[midx];
            prev.updated_at = now.clone();
            prev.count += 1;
            if prev.source_title.is_none() {
                prev.source_title = incoming_meaning.source_title;
            }
            if prev.source_page.is_none() {
                prev.source_page = incoming_meaning.source_page;
            }
            if prev.context.is_none() {
                prev.context = incoming_meaning.context;
            }
            entry.meanings.sort_by(|a, b| {
                let ta = parse_iso_ms(&a.updated_at).unwrap_or(0);
                let tb = parse_iso_ms(&b.updated_at).unwrap_or(0);
                tb.cmp(&ta)
            });
        } else {
            is_new_meaning = true;
            entry.meanings.insert(0, incoming_meaning);
        }
        entry.lookup_count += 1;
        match meta.source_app {
            MemorySourceApp::Jadense => entry.jadense_lookup_count += 1,
            MemorySourceApp::Rr => entry.rr_lookup_count += 1,
        }
        entry.last_seen_at = now;
        let cloned_entry = entry.clone();
        sort_entries(&mut next);
        Ok(RecordTranslationResult {
            store: next,
            entry: cloned_entry,
            matched: true,
            is_new_meaning,
        })
    } else {
        let entry = MemoryEntry {
            id: memory_entry_id(&normalized_key),
            normalized_key,
            text: cleaned_source.clone(),
            kind: classify_kind(&cleaned_source),
            lookup_count: 1,
            jadense_lookup_count: if meta.source_app == MemorySourceApp::Jadense { 1 } else { 0 },
            rr_lookup_count: if meta.source_app == MemorySourceApp::Rr { 1 } else { 0 },
            first_seen_at: now.clone(),
            last_seen_at: now,
            meanings: vec![incoming_meaning],
            analysis: None,
            example_ids: None,
            custom_kind: false,
        };
        next.entries.insert(0, entry.clone());
        sort_entries(&mut next);
        Ok(RecordTranslationResult {
            store: next,
            entry,
            matched: false,
            is_new_meaning: true,
        })
    }
}

pub fn remove_entry_in_store(
    store: &ReadingMemoryStore,
    key_or_text: &str,
    now: Option<&str>,
) -> ReadingMemoryStore {
    let key = normalize_key(key_or_text);
    if key.is_empty() {
        return store.clone();
    }
    let orig_len = store.entries.len();
    let entries: Vec<MemoryEntry> = store
        .entries
        .iter()
        .filter(|e| e.normalized_key != key)
        .cloned()
        .collect();
    if entries.len() == orig_len {
        return store.clone();
    }
    ReadingMemoryStore {
        schema_version: SCHEMA_VERSION,
        updated_at: now.map(str::to_string).unwrap_or_else(now_iso),
        entries,
    }
}

pub fn stats(store: &ReadingMemoryStore) -> ReadingMemoryStats {
    let mut words = 0usize;
    let mut phrases = 0usize;
    let mut sentences = 0usize;
    let mut total_lookups = 0u64;
    for entry in &store.entries {
        match entry.kind {
            MemoryEntryKind::Word => words += 1,
            MemoryEntryKind::Phrase => phrases += 1,
            MemoryEntryKind::Sentence => sentences += 1,
        }
        total_lookups += entry.lookup_count;
    }
    ReadingMemoryStats {
        total: store.entries.len(),
        words,
        phrases,
        sentences,
        total_lookups,
    }
}

fn escape_md_inline(s: &str) -> String {
    s.replace("\r\n", " ").replace(['\r', '\n'], " ").trim().to_string()
}

fn format_date_short(iso: &str) -> &str {
    if parse_iso_ms(iso).is_some() && iso.len() >= 10 {
        &iso[..10]
    } else {
        iso
    }
}

fn format_source_tag(m: &MemoryMeaning) -> String {
    let mut parts = vec![match m.source_app {
        MemorySourceApp::Rr => "RR".to_string(),
        MemorySourceApp::Jadense => "Jadense".to_string(),
    }];
    if let Some(title) = m.source_title.as_deref().filter(|t| !t.trim().is_empty()) {
        parts.push(format!("《{}》", escape_md_inline(title)));
    }
    if let Some(page) = m.source_page.as_deref().filter(|p| !p.trim().is_empty()) {
        if page.starts_with("p.") {
            parts.push(page.to_string());
        } else {
            parts.push(format!("p.{page}"));
        }
    }
    parts.join(" · ")
}

/// 渲染可读的共享 Markdown 文档（分「单词 / 短语 / 句子（元学习）」）。
pub fn render_markdown(store: &ReadingMemoryStore) -> String {
    let st = stats(store);
    let by_id: HashMap<&str, &MemoryEntry> = store
        .entries
        .iter()
        .map(|e| (e.id.as_str(), e))
        .collect();
    let words: Vec<&MemoryEntry> = store
        .entries
        .iter()
        .filter(|e| e.kind == MemoryEntryKind::Word)
        .collect();
    let phrases: Vec<&MemoryEntry> = store
        .entries
        .iter()
        .filter(|e| e.kind == MemoryEntryKind::Phrase)
        .collect();
    let sentences: Vec<&MemoryEntry> = store
        .entries
        .iter()
        .filter(|e| e.kind == MemoryEntryKind::Sentence)
        .collect();

    let mut lines = vec![
        "# 划词记忆库（Jadense ↔ RR 共享）".to_string(),
        String::new(),
        format!(
            "> 最近更新：{} · 共 **{}** 条（单词 {} · 短语 {} · 句子 {}）· 累计查询 **{}** 次",
            format_date_short(&store.updated_at),
            st.total,
            st.words,
            st.phrases,
            st.sentences,
            st.total_lookups
        ),
        "> 本文件由 `memory.json` 自动生成，建议通过 Jadense 或 RR 修改以避免被自动重写覆盖。".to_string(),
        String::new(),
        "## 单词".to_string(),
        String::new(),
    ];

    let write_term_list = |out: &mut Vec<String>, items: &[&MemoryEntry]| {
        if items.is_empty() {
            out.push("_暂无记录_".to_string());
            out.push(String::new());
            return;
        }
        for entry in items {
            out.push(format!("### {}", escape_md_inline(&entry.text)));
            out.push(format!(
                "- 查询：**{}** 次（Jadense {} / RR {}） · 最近：{}",
                entry.lookup_count,
                entry.jadense_lookup_count,
                entry.rr_lookup_count,
                format_date_short(&entry.last_seen_at)
            ));
            for m in &entry.meanings {
                let count_suffix = if m.count > 1 {
                    format!(" · ×{}", m.count)
                } else {
                    String::new()
                };
                out.push(format!(
                    "- **{}**：{} _（{}{}）_",
                    m.target_language,
                    escape_md_inline(&m.text),
                    format_source_tag(m),
                    count_suffix
                ));
            }
            if let Some(ex_ids) = &entry.example_ids {
                for eid in ex_ids.iter().take(2) {
                    if let Some(example) = by_id.get(eid.as_str()) {
                        out.push(format!("- 例句：> {}", escape_md_inline(&example.text)));
                    }
                }
            }
            out.push(String::new());
        }
    };

    write_term_list(&mut lines, &words);
    lines.push("## 短语".to_string());
    lines.push(String::new());
    write_term_list(&mut lines, &phrases);
    lines.push("## 句子（元学习）".to_string());
    lines.push(String::new());
    if sentences.is_empty() {
        lines.push("_暂无记录_".to_string());
        lines.push(String::new());
    } else {
        for entry in &sentences {
            let char_count = entry.text.chars().count();
            let head: String = entry.text.chars().take(96).collect();
            let ellip = if char_count > 96 { "…" } else { "" };
            lines.push(format!("### {}{}", escape_md_inline(&head), ellip));
            lines.push(format!("- 原句：{}", escape_md_inline(&entry.text)));
            lines.push(format!(
                "- 查询：**{}** 次（Jadense {} / RR {}） · 最近：{}",
                entry.lookup_count,
                entry.jadense_lookup_count,
                entry.rr_lookup_count,
                format_date_short(&entry.last_seen_at)
            ));
            for m in &entry.meanings {
                lines.push(format!(
                    "- 译文（{}）：{} _（{}）_",
                    m.target_language,
                    escape_md_inline(&m.text),
                    format_source_tag(m)
                ));
            }
            if let Some(analysis) = &entry.analysis {
                if let Some(summary) = &analysis.summary {
                    lines.push(format!("- 结构小结：{}", escape_md_inline(summary)));
                }
                if !analysis.terms.is_empty() {
                    let term_str: Vec<String> = analysis
                        .terms
                        .iter()
                        .map(|t| {
                            format!(
                                "`{}`（{}）",
                                escape_md_inline(&t.source),
                                escape_md_inline(&t.target)
                            )
                        })
                        .collect();
                    lines.push(format!("- 拆解词/短语：{}", term_str.join("、")));
                }
                for p in &analysis.patterns {
                    lines.push(format!(
                        "- 可迁移句型：`{}` — {}",
                        escape_md_inline(&p.template),
                        escape_md_inline(&p.usage)
                    ));
                }
            }
            lines.push(String::new());
        }
    }

    lines.join("\n")
}

// ---------------------------------------------------------------------------
// 磁盘路径、并发合并与原子写入
// ---------------------------------------------------------------------------

pub fn memory_paths(dir: &Path) -> (PathBuf, PathBuf) {
    (dir.join(JSON_FILE), dir.join(MARKDOWN_FILE))
}

pub fn load_store_from_dir(dir: &Path) -> ReadingMemoryStore {
    let (json_path, _) = memory_paths(dir);
    match fs::read_to_string(&json_path) {
        Ok(raw) => parse_store(&raw, None),
        Err(_) => create_empty_store(None),
    }
}

fn atomic_replace_file(tmp: &Path, dst: &Path) -> Result<(), String> {
    use winapi::um::winbase::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let tmp_w: Vec<u16> = tmp
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut last_err = 0u32;
    for attempt in 0..8 {
        let ok = unsafe {
            MoveFileExW(
                tmp_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        last_err = unsafe { winapi::um::errhandlingapi::GetLastError() };
        if attempt < 7 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let _ = fs::remove_file(tmp);
    Err(format!("原子替换文件失败 ({} -> {}): win32 err={last_err}", tmp.display(), dst.display()))
}

fn write_text_atomically(dst: &Path, content: &str, nonce: &str) -> Result<(), String> {
    let file_name = dst
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "tmp".to_string());
    let tmp = dst.with_file_name(format!("{file_name}.tmp.{nonce}"));
    fs::write(&tmp, content.as_bytes())
        .map_err(|e| format!("写入临时文件 {} 失败: {e}", tmp.display()))?;
    atomic_replace_file(&tmp, dst)
}

pub fn persist_store_atomically(dir: &Path, store: &ReadingMemoryStore) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|e| format!("创建共享记忆目录 {} 失败: {e}", dir.display()))?;
    let (json_path, md_path) = memory_paths(dir);
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let nonce = format!("{}-{ts_ms}", std::process::id());
    let json_str = serde_json::to_string_pretty(store)
        .map_err(|e| format!("序列化 memory.json 失败: {e}"))?
        + "\n";
    let md_str = render_markdown(store);
    write_text_atomically(&json_path, &json_str, &nonce)?;
    write_text_atomically(&md_path, &md_str, &nonce)?;
    Ok(())
}

/// 查词前检查共享库：命中且目标语言已有记录时返回，不产生写入。
pub fn lookup(dir: &Path, text: &str, target_bing: &str) -> Option<MemoryLookupHit> {
    let store = load_store_from_dir(dir);
    let entry = find_entry(&store, text)?.clone();
    let meanings = find_meanings_for_language(&entry, target_bing);
    if meanings.is_empty() {
        return None;
    }
    Some(MemoryLookupHit { entry, meanings })
}

/// 命中缓存秒开后：加锁重读磁盘最新 `memory.json`，累加 `rrLookupCount` 与 `lookupCount`，合并并原子写盘。
pub fn touch_hit(dir: &Path, text: &str) -> Result<Option<MemoryEntry>, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let disk = load_store_from_dir(dir);
    let (next, updated) = record_hit_view_in_store(&disk, text, MemorySourceApp::Rr, None);
    let Some(entry) = updated else {
        return Ok(None);
    };
    let merged = merge_stores(&disk, &next);
    persist_store_atomically(dir, &merged)?;
    Ok(find_entry(&merged, text).cloned().or(Some(entry)))
}

/// 翻译成功后写入共享库（`sourceApp: "rr"`）：先重读最新磁盘，合并再原子写出 `memory.json` + `划词记忆库.md`。
pub fn record_translation(
    dir: &Path,
    source_text: &str,
    translated_text: &str,
    target_bing: &str,
    source_title: Option<&str>,
) -> Result<RecordTranslationResult, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let disk = load_store_from_dir(dir);
    let meta = MemoryLookupMeta {
        target_language: to_memory_lang(target_bing),
        source_language: None,
        context: None,
        source_title: source_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        source_page: None,
        item_key: None,
        source_app: MemorySourceApp::Rr,
        now: None,
    };
    let res = record_translation_in_store(&disk, source_text, translated_text, &meta)?;
    let merged = merge_stores(&disk, &res.store);
    persist_store_atomically(dir, &merged)?;
    let fresh = find_entry(&merged, source_text)
        .cloned()
        .unwrap_or(res.entry);
    Ok(RecordTranslationResult {
        store: merged,
        entry: fresh,
        matched: res.matched,
        is_new_meaning: res.is_new_meaning,
    })
}

/// 从共享库移出条目，并原子更新 `memory.json` 与 `划词记忆库.md`。
pub fn remove_entry(dir: &Path, key_or_text: &str) -> Result<bool, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let disk = load_store_from_dir(dir);
    let next = remove_entry_in_store(&disk, key_or_text, None);
    if next.entries.len() == disk.entries.len() {
        return Ok(false);
    }
    persist_store_atomically(dir, &next)?;
    Ok(true)
}

/// 确保目录、`memory.json` 和 `划词记忆库.md` 均存在（便于用户直接打开浏览）。
pub fn ensure_initialized(dir: &Path) -> Result<PathBuf, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (json_path, md_path) = memory_paths(dir);
    if !json_path.is_file() || !md_path.is_file() {
        let store = load_store_from_dir(dir);
        persist_store_atomically(dir, &store)?;
    }
    Ok(md_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(lang: &str, app: MemorySourceApp, now: &str, title: Option<&str>) -> MemoryLookupMeta {
        MemoryLookupMeta {
            target_language: lang.to_string(),
            source_language: None,
            context: None,
            source_title: title.map(str::to_string),
            source_page: None,
            item_key: None,
            source_app: app,
            now: Some(now.to_string()),
        }
    }

    #[test]
    fn normalizes_keys_langs_and_kinds() {
        assert_eq!(normalize_key("  Visually\u{2013}Grounded!  "), "visually-grounded");
        assert_eq!(normalize_key("（Eigenvalue）."), "eigenvalue");
        assert_eq!(to_memory_lang("zh-Hans"), "zh-CN");
        assert_eq!(to_memory_lang("zh-Hant"), "zh-TW");
        assert_eq!(to_memory_lang("en"), "en");
        assert_eq!(classify_kind("grounding"), MemoryEntryKind::Word);
        assert_eq!(classify_kind("sim-to-real"), MemoryEntryKind::Word);
        assert_eq!(classify_kind("whole-body control"), MemoryEntryKind::Phrase);
        assert_eq!(classify_kind("on the fly"), MemoryEntryKind::Phrase);
        assert_eq!(
            classify_kind("Most robot foundation models operate with short-history context."),
            MemoryEntryKind::Sentence
        );
        assert_eq!(classify_kind("神经网络"), MemoryEntryKind::Word);
        assert_eq!(classify_kind("视觉语义定位"), MemoryEntryKind::Phrase);
        assert_eq!(classify_kind("这是一个完整的长中文句子没有任何空格"), MemoryEntryKind::Sentence);
    }

    #[test]
    fn fnv1a_and_iso_timestamps_match_js() {
        assert_eq!(memory_entry_id("visually-grounded"), "mem:ff163fb7");
        assert_eq!(memory_meaning_id("zh-Hans", "视觉锚定"), "m:196addb4");
        assert_eq!(parse_iso_ms("2026-12-23T06:30:00.123Z"), Some(1798007400123));
        let t = UNIX_EPOCH + Duration::from_millis(1798007400123);
        assert_eq!(system_time_to_iso(t), "2026-12-23T06:30:00.123Z");
    }

    #[test]
    fn tracks_counts_and_preserves_multiple_meanings() {
        let store = create_empty_store(Some("2026-12-23T06:00:00.000Z"));
        let r1 = record_translation_in_store(
            &store,
            "grounding",
            "接地",
            &meta("zh-Hans", MemorySourceApp::Rr, "2026-12-23T06:01:00.000Z", Some("Paper A")),
        )
        .unwrap();
        assert!(!r1.matched);
        assert_eq!(r1.entry.lookup_count, 1);
        assert_eq!(r1.entry.rr_lookup_count, 1);
        assert_eq!(r1.entry.jadense_lookup_count, 0);

        let (s2, hit) =
            record_hit_view_in_store(&r1.store, "Grounding", MemorySourceApp::Jadense, Some("2026-12-23T06:02:00.000Z"));
        let hit = hit.unwrap();
        assert_eq!(hit.lookup_count, 2);
        assert_eq!(hit.jadense_lookup_count, 1);
        assert_eq!(hit.rr_lookup_count, 1);

        let r3 = record_translation_in_store(
            &s2,
            "grounding",
            "视觉锚定",
            &meta("zh-CN", MemorySourceApp::Jadense, "2026-12-23T06:03:00.000Z", Some("Reflex")),
        )
        .unwrap();
        assert!(r3.matched);
        assert!(r3.is_new_meaning);
        assert_eq!(r3.entry.lookup_count, 3);
        assert_eq!(r3.entry.jadense_lookup_count, 2);
        assert_eq!(r3.entry.rr_lookup_count, 1);
        let texts: Vec<&str> = r3.entry.meanings.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, vec!["视觉锚定", "接地"]);
    }

    #[test]
    fn merges_concurrent_stores_without_data_loss() {
        let base = record_translation_in_store(
            &create_empty_store(Some("2026-12-23T06:00:00.000Z")),
            "grounding",
            "锚定",
            &meta("zh-CN", MemorySourceApp::Jadense, "2026-12-23T06:01:00.000Z", None),
        )
        .unwrap()
        .store;

        let rr_store = record_translation_in_store(
            &base,
            "robust",
            "鲁棒的",
            &meta("zh-Hans", MemorySourceApp::Rr, "2026-12-23T06:02:00.000Z", None),
        )
        .unwrap()
        .store;

        let jadense_store = record_translation_in_store(
            &base,
            "grounding",
            "接地",
            &meta("zh-CN", MemorySourceApp::Jadense, "2026-12-23T06:03:00.000Z", None),
        )
        .unwrap()
        .store;

        let merged = merge_stores(&rr_store, &jadense_store);
        assert_eq!(merged.entries.len(), 2);
        let grounding = find_entry(&merged, "grounding").unwrap();
        assert_eq!(grounding.meanings.len(), 2);
        assert_eq!(find_entry(&merged, "robust").unwrap().rr_lookup_count, 1);

        let md = render_markdown(&merged);
        assert!(md.contains("## 单词"));
        assert!(md.contains("## 短语"));
        assert!(md.contains("## 句子（元学习）"));
        assert!(md.contains("### robust"));
        assert!(md.contains("**zh-CN**：鲁棒的 _（RR）_"));
    }

    #[test]
    fn disk_roundtrip_touch_and_remove() {
        let dir = std::env::temp_dir().join(format!("rr_mem_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let r1 = record_translation(&dir, "eigenvalue", "特征值", "zh-Hans", Some("Matrix Cookbook")).unwrap();
        assert_eq!(r1.entry.lookup_count, 1);
        assert_eq!(r1.entry.rr_lookup_count, 1);
        assert_eq!(r1.entry.jadense_lookup_count, 0);

        let hit = lookup(&dir, "Eigenvalue", "zh-Hans").unwrap();
        assert_eq!(hit.meanings[0].text, "特征值");

        let touched = touch_hit(&dir, "Eigenvalue").unwrap().unwrap();
        assert_eq!(touched.lookup_count, 2);
        assert_eq!(touched.rr_lookup_count, 2);

        let r2 = record_translation(&dir, "eigenvalue", "本征值", "zh-Hans", None).unwrap();
        assert_eq!(r2.entry.meanings.len(), 2);
        assert_eq!(r2.entry.lookup_count, 3);

        assert!(remove_entry(&dir, "eigenvalue").unwrap());
        assert!(lookup(&dir, "eigenvalue", "zh-Hans").is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
