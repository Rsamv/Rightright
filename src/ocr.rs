// 离线 OCR：Windows.Media.Ocr（系统内置中英引擎，无需联网/Key）。
//
// 识别质量的三处关键处理：
// 1. 预处理：灰度 + 2% 百分位自动对比度拉伸，压掉截图抗锯齿灰边；
// 2. 上采样：Windows OCR 对 20px 上下的小字不敏感，按最长边目标 3200px 放大；
// 3. 词间空格：原实现把 Word 直接首尾相连，导致 "Good evening" 变成
//    "Goodevening"，这里只在拉丁字母/数字交界处补空格，中文保持紧凑。
use image::{Rgba, RgbaImage};
use windows::core::{HSTRING, Result as WResult};
use windows::Globalization::Language;
use windows::Graphics::Imaging::BitmapDecoder;
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

/// 在后台线程调用：识别图像中的文字，按行拼接。
pub fn recognize(img: &RgbaImage) -> Result<String, String> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    run(img).map_err(|e| format!("OCR 失败: {e}"))
}

fn run(img: &RgbaImage) -> WResult<String> {
    let max_dim = OcrEngine::MaxImageDimension()?;

    // 1) 灰度 + 自动对比度
    let mut work = enhance(img);

    // 2) 上采样：实测文字被放大到 50px 上下时识别率最高，按最长边目标 3200px 推倍率
    let longest = work.width().max(work.height()) as f32;
    let target = 3200.0_f32;
    let mut up: f32 = if longest < target { (target / longest).clamp(1.0, 3.2) } else { 1.0 };
    // 不超过引擎边长上限
    let cap = max_dim as f32 / longest;
    if up > cap {
        up = cap;
    }
    if up > 1.02 {
        let nw = ((work.width() as f32 * up).round() as u32).max(1);
        let nh = ((work.height() as f32 * up).round() as u32).max(1);
        work = image::imageops::resize(&work, nw, nh, image::imageops::FilterType::CatmullRom);
    } else if longest > max_dim as f32 {
        let s = max_dim as f32 / longest;
        let nw = ((work.width() as f32 * s).round() as u32).max(1);
        let nh = ((work.height() as f32 * s).round() as u32).max(1);
        work = image::imageops::resize(&work, nw, nh, image::imageops::FilterType::Triangle);
    }

    let bmp = to_bmp(&work);
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(&bmp)?;
    writer.StoreAsync()?.get()?;
    writer.FlushAsync()?.get()?;
    stream.Seek(0)?;

    let decoder = BitmapDecoder::CreateAsync(&stream)?.get()?;
    let bitmap = decoder.GetSoftwareBitmapAsync()?.get()?;

    let engine = make_engine()?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;

    let mut out = String::new();
    for line in result.Lines()? {
        let mut line_text = String::new();
        for word in line.Words()? {
            let t = word.Text()?.to_string();
            if t.is_empty() {
                continue;
            }
            if !line_text.is_empty() && bridge_space(&line_text, &t) {
                line_text.push(' ');
            }
            line_text.push_str(&t);
        }
        if !line_text.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&normalize_line(&line_text));
        }
    }
    Ok(out)
}

/// 优先简体中文引擎（中英混排最稳），退化到用户配置语言、再退化到第一个可用语言。
fn make_engine() -> WResult<OcrEngine> {
    for tag in ["zh-Hans-CN", "zh-Hans", "zh-CN", "en-US"] {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
            if let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok(e);
            }
        }
    }
    OcrEngine::TryCreateFromUserProfileLanguages().or_else(|_| {
        let langs = OcrEngine::AvailableRecognizerLanguages()?;
        let lang = langs.GetAt(0)?;
        OcrEngine::TryCreateFromLanguage(&lang)
    })
}

/// 两个 Word 相邻时是否需要补空格：只在“拉丁字母/数字 … 拉丁字母/数字”交界补，
/// 中文之间、中文与拉丁之间保持原样，避免出现 "名称 卖" 这类多余空格。
fn bridge_space(prev: &str, next: &str) -> bool {
    let a = prev.chars().last().map(norm_char);
    let b = next.chars().next();
    match (a, b) {
        (Some(a), Some(b)) => {
            (is_wordy(a) && is_wordy(b))
                || (matches!(a, ',' | ';' | ':' | '!' | '?' | ')' | ']') && is_wordy(b))
        }
        _ => false,
    }
}

/// 单字符归一：全角标点 -> 半角，竖线 -> |
fn norm_char(c: char) -> char {
    match c {
        '丨' => '|',
        '，' => ',',
        '。' => '.',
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

fn is_wordy(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// 中文引擎会把纯拉丁行的半角标点认成全角，这里按行还原。
fn normalize_line(s: &str) -> String {
    // 纯拉丁行全部归一；含中文行只归一竖线，保留中文标点
    if s.chars().any(is_cjk) {
        s.chars().map(|c| if c == '丨' { '|' } else { c }).collect()
    } else {
        s.chars().map(norm_char).collect()
    }
}

fn is_cjk(c: char) -> bool {
    let u = c as u32;
    (0x4E00..=0x9FFF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x3000..=0x303F).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
}

/// 灰度 + 2% 百分位对比度拉伸；输出仍为 RGBA（OCR 引擎接受 32bpp）。
fn enhance(img: &RgbaImage) -> RgbaImage {
    let (w, h) = (img.width(), img.height());
    let n = (w as usize) * (h as usize);
    let mut lum = vec![0u8; n];
    let mut hist = [0u32; 256];
    for (i, p) in img.pixels().enumerate() {
        let l = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) as u8;
        lum[i] = l;
        hist[l as usize] += 1;
    }
    let cut = (n as u32 / 50).max(1); // 2% 分位
    let mut acc = 0u32;
    let mut lo = 0u8;
    for v in 0..256 {
        acc += hist[v];
        if acc >= cut {
            lo = v as u8;
            break;
        }
    }
    let mut acc = 0u32;
    let mut hi = 255u8;
    for v in (0..256).rev() {
        acc += hist[v];
        if acc >= cut {
            hi = v as u8;
            break;
        }
    }
    let span = (hi as i32 - lo as i32).max(1) as f32;
    let mut out = RgbaImage::new(w, h);
    for (i, px) in out.pixels_mut().enumerate() {
        let l = lum[i] as i32;
        let v = (((l - lo as i32) as f32 / span) * 255.0).clamp(0.0, 255.0) as u8;
        *px = Rgba([v, v, v, 255]);
    }
    out
}

/// RgbaImage -> 32bpp BMP 字节（bottom-up BGRA），供 BitmapDecoder 解码。
fn to_bmp(img: &RgbaImage) -> Vec<u8> {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let stride = (w as usize) * 4;
    let pix_size = stride * h as usize;
    let off_bits = 14 + 40;
    let total = off_bits + pix_size;
    let mut v = Vec::with_capacity(total);
    // BITMAPFILEHEADER
    v.extend_from_slice(b"BM");
    v.extend_from_slice(&(total as u32).to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(&(off_bits as u32).to_le_bytes());
    // BITMAPINFOHEADER
    v.extend_from_slice(&40u32.to_le_bytes());
    v.extend_from_slice(&w.to_le_bytes());
    v.extend_from_slice(&h.to_le_bytes()); // bottom-up
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&32u16.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&(pix_size as u32).to_le_bytes());
    v.extend_from_slice(&0i32.to_le_bytes());
    v.extend_from_slice(&0i32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    // pixels bottom-up BGRA
    let src = img.as_raw();
    for y in (0..h as usize).rev() {
        let row = &src[y * stride..(y + 1) * stride];
        for x in 0..w as usize {
            v.push(row[x * 4 + 2]);
            v.push(row[x * 4 + 1]);
            v.push(row[x * 4]);
            v.push(row[x * 4 + 3]);
        }
    }
    v
}
