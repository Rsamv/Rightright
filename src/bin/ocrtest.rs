// 控制台诊断：ocrtest.exe —— 抓取虚拟屏幕并对中心区域做离线 OCR，验证截屏与 WinRT 链接。
use rr::{capture, ocr};
use winapi::shared::windef::RECT;

fn main() {
    unsafe { winapi::um::winuser::SetProcessDPIAware() };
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