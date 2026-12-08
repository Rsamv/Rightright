// 离线双语 OCR：主引擎使用纯 Rust (tract-onnx) PP-OCRv4（中英混排/URL/论文/代码），
// 模型按需惰性释放到 %APPDATA%\RR\models\ppocrv4\ 并缓存；若模型缺失则退化到 Windows.Media.Ocr。
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, Rgba, RgbaImage};
use pure_onnx_ocr_sync::preprocessing::Rotation;
use pure_onnx_ocr_sync::{
    DetInferenceSession, DetPolygonScaler, DetPolygonScalerConfig, DetPolygonUnclipper,
    DetPolygonUnclipperConfig, DetPostProcessor, DetPostProcessorConfig, DetPreProcessor,
    DetPreProcessorConfig, Polygon, RecDictionary, RecInferenceSession, RecPostProcessor,
    RecPostProcessorConfig, RecPreProcessor, RecPreProcessorConfig, RecTextRegion,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use windows::core::{HSTRING, Result as WResult};
use windows::Globalization::Language;
use windows::Graphics::Imaging::BitmapDecoder;
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

const DICT_BYTES: &[u8] = include_bytes!("../assets/ppocr_keys_v1.txt");

#[cfg(has_embedded_ocr)]
const DET_BYTES: &[u8] = include_bytes!("../models/det.onnx");
#[cfg(has_embedded_ocr)]
const REC_BYTES: &[u8] = include_bytes!("../models/rec.onnx");

struct PpOcr {
    det: DetInferenceSession,
    rec: RecInferenceSession,
    det_pre: DetPreProcessor,
    det_post: DetPostProcessor,
    det_unclip: DetPolygonUnclipper,
    det_scale: DetPolygonScaler,
    rec_post: RecPostProcessor,
}

static PP_OCR: OnceLock<Result<PpOcr, String>> = OnceLock::new();

/// 在后台线程调用：识别图像中的文字，按行拼接。
pub fn recognize(img: &RgbaImage) -> Result<String, String> {
    if img.width() == 0 || img.height() == 0 {
        return Ok(String::new());
    }
    match PP_OCR.get_or_init(init_ppocr) {
        Ok(engine) => match engine.recognize(img) {
            Ok(t) => Ok(t),
            Err(_) => recognize_winrt(img),
        },
        Err(_) => recognize_winrt(img),
    }
}

fn init_ppocr() -> Result<PpOcr, String> {
    let (det_p, rec_p, dict_p) = ensure_models()?;
    let det = DetInferenceSession::load(&det_p).map_err(|e| format!("加载 det 失败: {e}"))?;
    let rec = RecInferenceSession::load(&rec_p).map_err(|e| format!("加载 rec 失败: {e}"))?;
    let dict = Arc::new(
        RecDictionary::from_path(&dict_p).map_err(|e| format!("加载词典失败: {e}"))?,
    );
    Ok(PpOcr {
        det,
        rec,
        det_pre: DetPreProcessor::new(DetPreProcessorConfig { limit_side_len: 960 }),
        det_post: DetPostProcessor::new(DetPostProcessorConfig {
            threshold: 0.3,
            min_area: 12.0,
        }),
        det_unclip: DetPolygonUnclipper::new(DetPolygonUnclipperConfig {
            unclip_ratio: 1.7,
            ..Default::default()
        }),
        det_scale: DetPolygonScaler::new(DetPolygonScalerConfig::default()),
        rec_post: RecPostProcessor::new(dict, RecPostProcessorConfig::default()),
    })
}

fn model_cache_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("RR").join("models").join("ppocrv4")
}

fn write_if_mismatch(path: &Path, data: &[u8]) -> Result<(), String> {
    let ok = std::fs::metadata(path)
        .map(|m| m.len() == data.len() as u64)
        .unwrap_or(false);
    if ok {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建模型目录失败: {e}"))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).map_err(|e| format!("写入模型失败: {e}"))?;
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path).map_err(|e| format!("落盘模型失败: {e}"))?;
    Ok(())
}

fn ensure_models() -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let cache_dir = model_cache_dir();
    let dict_p = cache_dir.join("dict.txt");
    write_if_mismatch(&dict_p, DICT_BYTES)?;

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let d = dir.join("models").join("det.onnx");
            let r = dir.join("models").join("rec.onnx");
            if d.is_file() && r.is_file() {
                return Ok((d, r, dict_p));
            }
        }
    }

    let det_p = cache_dir.join("det.onnx");
    let rec_p = cache_dir.join("rec.onnx");

    #[cfg(has_embedded_ocr)]
    {
        write_if_mismatch(&det_p, DET_BYTES)?;
        write_if_mismatch(&rec_p, REC_BYTES)?;
        return Ok((det_p, rec_p, dict_p));
    }

    #[cfg(not(has_embedded_ocr))]
    {
        if det_p.is_file() && rec_p.is_file() {
            return Ok((det_p, rec_p, dict_p));
        }
        Err("未找到 PP-OCRv4 模型文件".into())
    }
}

impl PpOcr {
    fn recognize(&self, raw: &RgbaImage) -> Result<String, String> {
        let boosted = boost_ink(raw);
        let orig_dyn = DynamicImage::ImageRgba8(boosted.clone());
        let orig_dims = orig_dyn.dimensions();
        let (det_img, scale, pad) = prep_for_det(&boosted);
        let det_dims = det_img.dimensions();

        let prep = self.det_pre.process(&det_img).map_err(|e| format!("det预处理: {e}"))?;
        let dout = self.det.run(&prep).map_err(|e| format!("det推理: {e}"))?;
        let contours = self.det_post.process(&dout).map_err(|e| format!("det后处理: {e}"))?;
        let unclipped = self.det_unclip.unclip_contours(&contours);
        let polys = self
            .det_scale
            .scale_polygons(&unclipped, prep.scale_ratio, det_dims);

        let regions: Vec<RecTextRegion> = polys
            .iter()
            .map(|p| poly_to_region(p, scale, pad, orig_dims))
            .collect();
        if regions.is_empty() {
            return Ok(String::new());
        }

        let mut buckets: BTreeMap<u32, Vec<(usize, RecTextRegion)>> = BTreeMap::new();
        for (i, &r) in regions.iter().enumerate() {
            let req = ((r.width as f32 / r.height as f32) * 48.0).ceil() as u32;
            let bw = ((req.max(1) + 319) / 320 * 320).clamp(320, 2240);
            buckets.entry(bw).or_default().push((i, r));
        }

        let mut texts = vec![String::new(); regions.len()];
        for (bw, items) in buckets {
            let rec_pre = RecPreProcessor::new(RecPreProcessorConfig {
                max_width: bw,
                pad_value: [0.5, 0.5, 0.5],
                ..Default::default()
            });
            for (idx, r) in items {
                let batch = rec_pre
                    .process(&orig_dyn, &[r], &[Rotation::Deg0])
                    .map_err(|e| format!("rec预处理: {e}"))?;
                let rout = self.rec.run(&batch).map_err(|e| format!("rec推理: {e}"))?;
                let mut seqs = self.rec_post.process(&rout).map_err(|e| format!("rec解码: {e}"))?;
                if let Some(s) = seqs.pop() {
                    let chars = s.text.trim().chars().count();
                    if s.confidence >= 0.65 || (s.confidence >= 0.48 && chars >= 2) {
                        texts[idx] = s.text;
                    }
                }
            }
        }

        let paired = regions.into_iter().zip(texts).collect();
        Ok(format_lines(paired))
    }
}

fn poly_to_region(
    polygon: &Polygon<f64>,
    scale: f32,
    pad: u32,
    orig_dims: (u32, u32),
) -> RecTextRegion {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in polygon.exterior().points() {
        min_x = min_x.min((p.x() - pad as f64) / scale as f64);
        min_y = min_y.min((p.y() - pad as f64) / scale as f64);
        max_x = max_x.max((p.x() - pad as f64) / scale as f64);
        max_y = max_y.max((p.y() - pad as f64) / scale as f64);
    }
    let wlim = orig_dims.0.max(1) as f64;
    let hlim = orig_dims.1.max(1) as f64;
    let x1 = (min_x.floor() - 2.0).max(0.0).min(wlim - 1.0);
    let y1 = (min_y.floor() - 2.0).max(0.0).min(hlim - 1.0);
    let x2 = (max_x.ceil() + 2.0).max(x1 + 1.0).min(wlim);
    let y2 = (max_y.ceil() + 2.0).max(y1 + 1.0).min(hlim);
    RecTextRegion {
        x: x1 as u32,
        y: y1 as u32,
        width: ((x2 - x1).ceil() as u32).max(1),
        height: ((y2 - y1).ceil() as u32).max(1),
    }
}

/// 保留深色字迹清晰边缘，仅温和加深浅色/彩色字迹，并在深底图时自动反相。
fn boost_ink(img: &RgbaImage) -> RgbaImage {
    let (w, h) = (img.width(), img.height());
    let mut work = img.clone();
    let mut lums = Vec::with_capacity((w as usize) * 2);
    for x in 0..w {
        for y in [0, h.saturating_sub(1)] {
            let p = work.get_pixel(x, y);
            lums.push((0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) as u8);
        }
    }
    lums.sort_unstable();
    let bg = if !lums.is_empty() { lums[lums.len() / 2] } else { 255 };
    if bg < 110 {
        for p in work.pixels_mut() {
            p[0] = 255 - p[0];
            p[1] = 255 - p[1];
            p[2] = 255 - p[2];
            p[3] = 255;
        }
    } else {
        for p in work.pixels_mut() {
            let luma = 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
            let min_c = p[0].min(p[1]).min(p[2]) as f32;
            if luma < 235.0 && min_c > 55.0 {
                let sat = luma - min_c;
                let t = ((min_c - 55.0) / 185.0).clamp(0.0, 1.0);
                let pull = 0.35 + (sat / 255.0) * 0.30;
                let f = (1.0 - pull * (1.0 - t * t)).clamp(0.35, 1.0);
                p[0] = (p[0] as f32 * f).round().clamp(0.0, 255.0) as u8;
                p[1] = (p[1] as f32 * f).round().clamp(0.0, 255.0) as u8;
                p[2] = (p[2] as f32 * f).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    work
}

fn prep_for_det(boosted: &RgbaImage) -> (DynamicImage, f32, u32) {
    let (w, h) = (boosted.width(), boosted.height());
    let scale = if w.min(h) < 60 { 1.5 } else { 1.0 };
    let up = if scale > 1.05 {
        image::imageops::resize(
            boosted,
            (w as f32 * scale).round() as u32,
            (h as f32 * scale).round() as u32,
            FilterType::Lanczos3,
        )
    } else {
        boosted.clone()
    };
    let pad = 24u32;
    let mut padded = RgbaImage::from_pixel(
        up.width() + pad * 2,
        up.height() + pad * 2,
        Rgba([255, 255, 255, 255]),
    );
    image::imageops::overlay(&mut padded, &up, pad as i64, pad as i64);
    (DynamicImage::ImageRgba8(padded), scale, pad)
}

fn format_lines(mut items: Vec<(RecTextRegion, String)>) -> String {
    items.sort_by_key(|(r, _)| (r.y, r.x));
    let mut rows: Vec<(f32, f32, Vec<(RecTextRegion, String)>)> = Vec::new();
    for (r, t) in items {
        let trimmed = t.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let cy = r.y as f32 + r.height as f32 * 0.5;
        let h = r.height as f32;
        if let Some(row) = rows
            .iter_mut()
            .find(|(ry, rh, _)| (cy - *ry).abs() <= (*rh).max(h) * 0.55)
        {
            row.2.push((r, trimmed));
        } else {
            rows.push((cy, h, vec![(r, trimmed)]));
        }
    }
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    rows.into_iter()
        .filter_map(|(_, _, mut cols)| {
            cols.sort_by_key(|(r, _)| r.x);
            let mut line = String::new();
            for (i, (_, t)) in cols.iter().enumerate() {
                if i > 0 && !line.ends_with(' ') && !t.starts_with(' ') {
                    line.push(' ');
                }
                line.push_str(t);
            }
            let cleaned = clean_line(&line);
            if cleaned.is_empty() { None } else { Some(cleaned) }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 规范化 URL 与中英标点空格（保留正常英文句子与中文正文排版）。
fn clean_line(raw: &str) -> String {
    let mut s = normalize_line(raw);
    for pat in [":https://", ":http://"] {
        if let Some(idx) = s.find(pat) {
            if idx > 0 && s[..idx].chars().last().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false) {
                s.insert(idx + 1, ' ');
            }
        }
    }
    // 清除 URL 内部被误拆出的 ". " / " ." / "/ " 空格
    for scheme in ["https://", "http://"] {
        if let Some(start) = s.find(scheme) {
            let prefix = &s[..start];
            let rest = &s[start..];
            let mut fixed = String::with_capacity(rest.len());
            let chars: Vec<char> = rest.chars().collect();
            for i in 0..chars.len() {
                if chars[i] == ' ' {
                    let prev = fixed.chars().last();
                    let next = chars.get(i + 1).copied();
                    let in_url_join = matches!(prev, Some('.' | '/' | '-' | ':'))
                        || matches!(next, Some('.' | '/' | '-'));
                    if in_url_join {
                        continue;
                    }
                    // 若空格后不再是 URL 域名/路径则结束 URL 收紧
                    let mut out = String::with_capacity(s.len());
                    out.push_str(prefix);
                    out.push_str(&fixed);
                    out.push_str(&chars[i..].iter().collect::<String>());
                    return out;
                }
                fixed.push(chars[i]);
            }
            let mut out = String::with_capacity(s.len());
            out.push_str(prefix);
            out.push_str(&fixed);
            return out;
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Fallback: Windows.Media.Ocr
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct WordBox {
    text: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

fn recognize_winrt(img: &RgbaImage) -> Result<String, String> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    run_winrt(img).map_err(|e| format!("OCR 失败: {e}"))
}

fn run_winrt(img: &RgbaImage) -> WResult<String> {
    let max_dim = OcrEngine::MaxImageDimension()?;
    let boosted = boost_ink(img);
    let (w, h) = (boosted.width(), boosted.height());
    let pad = 28u32;
    let limit = (max_dim.min(3600)).saturating_sub(pad * 2).max(1) as f32;
    let desired = if h < 80 { 2.5_f32 } else if w.min(h) < 700 { 2.5_f32 } else { 1.5_f32 };
    let scale = desired.min(limit / w.max(h).max(1) as f32);
    let up = if scale > 1.05 {
        image::imageops::resize(
            &boosted,
            ((w as f32 * scale).round() as u32).max(1),
            ((h as f32 * scale).round() as u32).max(1),
            FilterType::Triangle,
        )
    } else {
        boosted
    };
    let mut padded = RgbaImage::from_pixel(up.width() + pad * 2, up.height() + pad * 2, Rgba([255, 255, 255, 255]));
    image::imageops::overlay(&mut padded, &up, pad as i64, pad as i64);

    let bmp = to_bmp(&padded);
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(&bmp)?;
    writer.StoreAsync()?.get()?;
    writer.FlushAsync()?.get()?;
    stream.Seek(0)?;

    let decoder = BitmapDecoder::CreateAsync(&stream)?.get()?;
    let bitmap = decoder.GetSoftwareBitmapAsync()?.get()?;
    let engine = make_winrt_engine()?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;

    let mut words: Vec<WordBox> = Vec::new();
    for line in result.Lines()? {
        for word in line.Words()? {
            let t = word.Text()?.to_string();
            if t.is_empty() {
                continue;
            }
            let r = word.BoundingRect()?;
            words.push(WordBox { text: t, x: r.X, y: r.Y, w: r.Width, h: r.Height });
        }
    }
    words.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal));
    let mut rows: Vec<(f32, f32, Vec<WordBox>)> = Vec::new();
    for wb in words {
        let cy = wb.y + wb.h * 0.5;
        if let Some(row) = rows
            .iter_mut()
            .find(|(ry, rh, _)| (cy - *ry).abs() <= (*rh).max(wb.h) * 0.55)
        {
            row.2.push(wb);
        } else {
            rows.push((cy, wb.h, vec![wb]));
        }
    }
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut out = String::new();
    for (_, _, mut row_words) in rows {
        row_words.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let mut line_text = String::new();
        let mut prev: Option<WordBox> = None;
        for wb in row_words {
            if let Some(ref p) = prev {
                if bridge_space(p, &wb, &line_text) {
                    line_text.push(' ');
                }
            }
            line_text.push_str(&wb.text);
            prev = Some(wb);
        }
        let cleaned = clean_line(&line_text);
        if !cleaned.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&cleaned);
        }
    }
    Ok(out)
}

fn make_winrt_engine() -> WResult<OcrEngine> {
    for tag in ["zh-Hans-CN", "zh-Hans", "zh-CN", "en-US"] {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
            if let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok(e);
            }
        }
    }
    OcrEngine::TryCreateFromUserProfileLanguages().or_else(|_| {
        let langs = OcrEngine::AvailableRecognizerLanguages()?;
        OcrEngine::TryCreateFromLanguage(&langs.GetAt(0)?)
    })
}

fn bridge_space(prev: &WordBox, next: &WordBox, joined: &str) -> bool {
    let gap = next.x - (prev.x + prev.w);
    let h = prev.h.max(next.h).max(8.0);
    let a = joined.chars().last().map(norm_char);
    let b = next.text.chars().next().map(norm_char);
    match (a, b) {
        (Some(a), Some(b)) => {
            if matches!(a, '/' | '.' | '-') || matches!(b, '/' | '.' | '-' | ':' | ',' | ';' | ')' | ']') {
                return false;
            }
            if a == ':' && b == '/' {
                return false;
            }
            if is_cjk(a) && is_cjk(b) {
                return gap > h * 0.6;
            }
            if (a.is_ascii_alphanumeric() || matches!(a, ':' | ',' | ';' | '!' | '?' | ')' | ']'))
                && b.is_ascii_alphanumeric()
            {
                return gap > h * 0.14;
            }
            gap > h * 0.35
        }
        _ => false,
    }
}

fn norm_char(c: char) -> char {
    match c {
        '丨' => '|',
        '—' | '–' | '－' | '\u{2015}' | '\u{2500}' | '\u{2212}' => '-',
        '·' | '．' | '•' | '。' => '.',
        '／' => '/',
        '，' => ',',
        '：' => ':',
        '；' => ';',
        '！' => '!',
        '？' => '?',
        '（' => '(',
        '）' => ')',
        '“' | '”' => '"',
        '‘' | '’' => '\'',
        other => other,
    }
}

fn normalize_line(s: &str) -> String {
    let base = if !s.chars().any(is_cjk) {
        s.chars().map(norm_char).collect::<String>()
    } else {
        let chars: Vec<char> = s.chars().collect();
        let mut out = String::with_capacity(s.len());
        for i in 0..chars.len() {
            let c = chars[i];
            let prev_ascii = i > 0 && chars[i - 1].is_ascii_alphanumeric();
            let next_ascii = i + 1 < chars.len()
                && (chars[i + 1].is_ascii_alphanumeric() || chars[i + 1] == '/');
            let mapped = match c {
                '丨' => '|',
                '一' if prev_ascii && next_ascii => '-',
                '—' | '–' | '－' | '\u{2015}' | '\u{2500}' | '\u{2212}' if prev_ascii || next_ascii => '-',
                '·' | '．' | '•' if prev_ascii && next_ascii => '.',
                '／' if prev_ascii || next_ascii => '/',
                '：' if prev_ascii && i + 2 < chars.len() && chars[i + 1] == '/' && chars[i + 2] == '/' => ':',
                _ => c,
            };
            out.push(mapped);
        }
        out
    };
    base.replace(": / /", "://").replace(": //", "://")
}

fn is_cjk(c: char) -> bool {
    let u = c as u32;
    (0x4E00..=0x9FFF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x3000..=0x303F).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
}

fn to_bmp(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = (img.width(), img.height());
    let stride = (w * 3 + 3) & !3;
    let img_sz = stride * h;
    let mut buf = Vec::with_capacity((54 + img_sz) as usize);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&(54 + img_sz).to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(w as i32).to_le_bytes());
    buf.extend_from_slice(&(-(h as i32)).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&img_sz.to_le_bytes());
    buf.extend_from_slice(&[0u8; 16]);
    for y in 0..h {
        for x in 0..w {
            let p = img.get_pixel(x, y);
            buf.push(p[2]);
            buf.push(p[1]);
            buf.push(p[0]);
        }
        buf.resize(buf.len() + (stride - w * 3) as usize, 0);
    }
    buf
}
