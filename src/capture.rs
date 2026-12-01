// 截屏、窗口识别、剪贴板图像、马赛克等底层像素操作。
use image::{Rgba, RgbaImage};
use winapi::ctypes::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, copy_nonoverlapping};

use winapi::shared::minwindef::{BOOL, FALSE, LPARAM, TRUE};
use winapi::shared::windef::{HBITMAP, HDC, HWND, POINT, RECT};
use winapi::um::dwmapi::DwmGetWindowAttribute;
use winapi::um::winbase::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use winapi::um::wingdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use winapi::um::winuser::{
    CloseClipboard, EmptyClipboard, EnumWindows, GetClassNameW, GetDC, GetSystemMetrics,
    GetWindowRect, IsIconic, IsWindowVisible, OpenClipboard, PtInRect, ReleaseDC, SetClipboardData,
    CF_DIB, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_CLOAKED: u32 = 14;

pub fn virtual_screen_rect() -> RECT {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        RECT { left: x, top: y, right: x + w, bottom: y + h }
    }
}

/// 创建顶向下 32bpp DIB 段，返回 (HBITMAP, 像素指针 BGRA)。调用方负责 DeleteObject。
pub unsafe fn create_dib(w: i32, h: i32) -> (HBITMAP, *mut u8) {
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h; // 顶向下
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = null_mut();
    let hbmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    (hbmp, bits as *mut u8)
}

/// 抓取整个虚拟屏幕（物理像素，进程已 DPI-aware）。
pub fn capture_virtual_screen() -> Option<(RgbaImage, RECT)> {
    unsafe {
        let vr = virtual_screen_rect();
        let w = vr.right - vr.left;
        let h = vr.bottom - vr.top;
        if w <= 0 || h <= 0 {
            return None;
        }
        let sdc = GetDC(null_mut());
        let mdc = CreateCompatibleDC(sdc);
        let (hbmp, bits) = create_dib(w, h);
        if hbmp.is_null() || bits.is_null() {
            DeleteDC(mdc);
            ReleaseDC(null_mut(), sdc);
            return None;
        }
        let old = SelectObject(mdc, hbmp as *mut _);
        BitBlt(mdc, 0, 0, w, h, sdc, vr.left, vr.top, SRCCOPY);
        let img = dib_bits_to_rgba(bits, w, h);
        SelectObject(mdc, old);
        DeleteObject(hbmp as *mut _);
        DeleteDC(mdc);
        ReleaseDC(null_mut(), sdc);
        Some((img, vr))
    }
}

/// 顶向下 DIB 像素(BGRA) -> RgbaImage(RGBA)
pub unsafe fn dib_bits_to_rgba(bits: *const u8, w: i32, h: i32) -> RgbaImage {
    let n = (w * h * 4) as usize;
    let mut buf = vec![0u8; n];
    copy_nonoverlapping(bits, buf.as_mut_ptr(), n);
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    RgbaImage::from_raw(w as u32, h as u32, buf).expect("dib size")
}

/// RgbaImage -> 顶向下 HBITMAP（调用方 DeleteObject）。
pub fn rgba_to_hbitmap(img: &RgbaImage) -> HBITMAP {
    unsafe {
        let w = img.width() as i32;
        let h = img.height() as i32;
        let (hbmp, bits) = create_dib(w, h);
        if hbmp.is_null() || bits.is_null() {
            return hbmp;
        }
        let src = img.as_raw();
        let dst = std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize);
        for i in 0..(w * h) as usize {
            dst[i * 4] = src[i * 4 + 2];
            dst[i * 4 + 1] = src[i * 4 + 1];
            dst[i * 4 + 2] = src[i * 4];
            dst[i * 4 + 3] = src[i * 4 + 3];
        }
        hbmp
    }
}

/// 鼠标所在顶层窗口矩形（穿透自身 overlay，排除桌面/任务栏/挂起窗口）。屏幕坐标。
pub fn window_under_point(x: i32, y: i32, exclude: HWND) -> Option<RECT> {
    struct Ctx { pt: POINT, exclude: HWND, out: Option<RECT> }
    extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let c = &mut *(l as *mut Ctx);
            if c.out.is_some() { return FALSE; }
            if h == c.exclude || IsWindowVisible(h) == 0 || IsIconic(h) != 0 { return TRUE; }
            let mut cls = [0u16; 64];
            let n = GetClassNameW(h, cls.as_mut_ptr(), 64);
            let name = String::from_utf16_lossy(&cls[..n as usize]);
            if matches!(name.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
                return TRUE;
            }
            let mut cloaked: u32 = 0;
            if DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, size_of::<u32>() as u32) == 0 && cloaked != 0 {
                return TRUE;
            }
            let mut r: RECT = std::mem::zeroed();
            if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut c_void, size_of::<RECT>() as u32) != 0 {
                GetWindowRect(h, &mut r);
            }
            if r.right <= r.left || r.bottom <= r.top { return TRUE; }
            if PtInRect(&r, c.pt) != 0 { c.out = Some(r); return FALSE; }
            TRUE
        }
    }
    let mut ctx = Ctx { pt: POINT { x, y }, exclude, out: None };
    unsafe { EnumWindows(Some(cb), &mut ctx as *mut _ as LPARAM); }
    ctx.out
}

/// 把图像以 CF_DIB 放入剪贴板（bottom-up 32bpp，兼容画图/微信/QQ）。
pub fn set_clipboard_image(img: &RgbaImage) -> bool {
    unsafe {
        let w = img.width() as i32;
        let h = img.height() as i32;
        let header_size = size_of::<BITMAPINFOHEADER>();
        let pix_size = (w * h * 4) as usize;
        let total = header_size + pix_size;
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total);
        if hmem.is_null() {
            return false;
        }
        let p = GlobalLock(hmem) as *mut u8;
        if p.is_null() {
            GlobalFree(hmem);
            return false;
        }
        let hdr = &mut *(p as *mut BITMAPINFOHEADER);
        *hdr = std::mem::zeroed();
        hdr.biSize = header_size as u32;
        hdr.biWidth = w;
        hdr.biHeight = h; // bottom-up
        hdr.biPlanes = 1;
        hdr.biBitCount = 32;
        hdr.biCompression = BI_RGB;
        hdr.biSizeImage = pix_size as u32;
        let dst = std::slice::from_raw_parts_mut(p.add(header_size), pix_size);
        let src = img.as_raw();
        let stride = (w as usize) * 4;
        for y in 0..h as usize {
            let srow = &src[y * stride..(y + 1) * stride];
            let drow = &mut dst[(h as usize - 1 - y) * stride..(h as usize - y) * stride];
            for x in 0..w as usize {
                drow[x * 4] = srow[x * 4 + 2];
                drow[x * 4 + 1] = srow[x * 4 + 1];
                drow[x * 4 + 2] = srow[x * 4];
                drow[x * 4 + 3] = srow[x * 4 + 3];
            }
        }
        GlobalUnlock(hmem);
        if OpenClipboard(null_mut()) == 0 {
            GlobalFree(hmem);
            return false;
        }
        EmptyClipboard();
        let ok = !SetClipboardData(CF_DIB, hmem as *mut _).is_null();
        CloseClipboard();
        if !ok {
            GlobalFree(hmem);
        }
        ok
    }
}

/// 马赛克：选区内按 block 取平均色填充。
pub fn pixelate(img: &mut RgbaImage, r: &RECT, block: i32) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let l = r.left.max(0);
    let t = r.top.max(0);
    let rr = r.right.min(w);
    let b = r.bottom.min(h);
    if rr <= l || b <= t {
        return;
    }
    let block = block.max(2);
    let mut y = t;
    while y < b {
        let y2 = (y + block).min(b);
        let mut x = l;
        while x < rr {
            let x2 = (x + block).min(rr);
            let (mut sr, mut sg, mut sb, mut cnt) = (0u32, 0u32, 0u32, 0u32);
            for yy in y..y2 {
                for xx in x..x2 {
                    let p = img.get_pixel(xx as u32, yy as u32).0;
                    sr += p[0] as u32;
                    sg += p[1] as u32;
                    sb += p[2] as u32;
                    cnt += 1;
                }
            }
            let c = Rgba([(sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8, 255]);
            for yy in y..y2 {
                for xx in x..x2 {
                    img.put_pixel(xx as u32, yy as u32, c);
                }
            }
            x = x2;
        }
        y = y2;
    }
}

/// 调暗副本（用于选区外背景）。
pub fn dim_image(img: &RgbaImage, factor: f32) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels_mut() {
        p.0[0] = (p.0[0] as f32 * factor) as u8;
        p.0[1] = (p.0[1] as f32 * factor) as u8;
        p.0[2] = (p.0[2] as f32 * factor) as u8;
    }
    out
}

/// 从整图裁剪选区（选区为相对整图原点的坐标）。
pub fn crop(img: &RgbaImage, r: &RECT) -> RgbaImage {
    let l = r.left.max(0) as u32;
    let t = r.top.max(0) as u32;
    let w = ((r.right - r.left).max(1)) as u32;
    let h = ((r.bottom - r.top).max(1)) as u32;
    image::imageops::crop_imm(img, l, t, w, h).to_image()
}

#[allow(dead_code)]
pub type Dc = HDC;