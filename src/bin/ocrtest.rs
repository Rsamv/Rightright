// 控制台诊断：ocrtest.exe —— 抓取虚拟屏幕中心区域（或指定图片文件）做离线 OCR，验证识别效果。
use rr::{capture, ocr};
use std::time::Instant;
use winapi::shared::windef::RECT;

fn main() {
    unsafe { winapi::um::winuser::SetProcessDPIAware() };
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        for path in &args[1..] {
            let img = image::open(path).expect("读取图片失败").to_rgba8();
            let t = Instant::now();
            println!("=== {} ({}x{}) ===", path, img.width(), img.height());
            match ocr::recognize(&img) {
                Ok(txt) => println!("[{:?}]\n{txt}", t.elapsed()),
                Err(e) => println!("失败: {e}"),
            }
        }
        return;
    }
    let (img, vr) = match capture::capture_virtual_screen() {
        Some(x) => x,
        None => {
            println!("截屏失败");
            return;
        }
    };
    println!("captured {}x{} origin ({},{})", img.width(), img.height(), vr.left, vr.top);
    let w = img.width() as i32;
    let h = img.height() as i32;
    let r = RECT { left: w / 4, top: h / 4, right: 3 * w / 4, bottom: 3 * h / 4 };
    let crop = capture::crop(&img, &r);
    println!("OCR 中心区域 {}x{} ...", crop.width(), crop.height());
    match ocr::recognize(&crop) {
        Ok(t) => println!("OCR 结果:\n{t}"),
        Err(e) => println!("失败: {e}"),
    }
}
