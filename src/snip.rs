// 快捷键截图 overlay：冻结屏幕、窗口悬停识别、框选、标注(框/圈/码/字)、OCR、保存、剪贴板。
use crate::{capture, glass, ocr, ocrwin::OcrWin};
use image::RgbaImage;
use native_windows_gui as nwg;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use winapi::shared::minwindef::{FALSE, LPARAM, LRESULT, TRUE, UINT, WPARAM};
use winapi::shared::windef::{HBITMAP, HDC, HFONT, HWND, POINT, RECT};
use winapi::um::wingdi::{
    BitBlt, CreateCompatibleDC, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, Ellipse,
    GetStockObject, LineTo, MoveToEx, Rectangle, SelectObject, SetBkMode, SetTextColor, NULL_BRUSH,
    PS_SOLID, SRCCOPY, TRANSPARENT,
};
use winapi::um::winuser::{
    AttachThreadInput, BeginPaint, BringWindowToTop, EndPaint, FillRect, GetClientRect,
    GetForegroundWindow, GetWindowThreadProcessId, InvalidateRect, LoadCursorW,
    MoveWindow, ReleaseCapture, SendMessageW, SetCapture, SetCursor,
    SetForegroundWindow, SetWindowPos, ShowWindow, TrackMouseEvent, IDC_CROSS, IDC_HAND,
    IDC_SIZEALL, IDC_SIZENWSE, IDC_SIZENESW, IDC_SIZEWE, IDC_SIZENS,
    PAINTSTRUCT, SW_HIDE, SW_SHOW, TRACKMOUSEEVENT, TME_LEAVE, VK_ESCAPE, VK_RETURN,
    WM_CLOSE, WM_KEYDOWN, WM_SETFONT, WS_EX_TOPMOST, WS_EX_TOOLWINDOW,
    WS_POPUP, WS_CLIPCHILDREN, WS_VSCROLL, ES_MULTILINE, ES_AUTOVSCROLL, HWND_TOPMOST,
};
use winapi::um::processthreadsapi::GetCurrentThreadId;

pub const COLORS: [u32; 6] = [
    glass::rgb(239, 68, 68),  // 红
    glass::rgb(34, 197, 94),  // 绿
    glass::rgb(59, 130, 246), // 蓝
    glass::rgb(234, 179, 8),  // 黄
    glass::rgb(17, 17, 17),   // 黑
    glass::rgb(255, 255, 255),// 白
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool { None, Rect, Ellipse, Mosaic, Text }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Selecting, Selected }

#[derive(Clone)]
enum Anno {
    Rect { r: RECT, color: u32 },
    Ellipse { r: RECT, color: u32 },
    Mosaic { r: RECT },
    Text { pos: POINT, text: String, color: u32, size: i32 },
}

#[derive(Clone, Copy)]
enum Drag {
    Select { start: POINT, cur: POINT },
    Draw { start: POINT, cur: POINT },
    Move { start: POINT, orig: RECT },
    Resize { handle: usize, start: POINT, orig: RECT },
    MoveText { idx: usize, start: POINT, orig: POINT },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TbHit { Tool(Tool), Color(usize), Undo, Ocr, Save, Finish, Cancel, SizeMinus, SizeVal, SizePlus }

struct Gdi { dc: HDC, bmp: HBITMAP }
impl Gdi {
    fn empty() -> Gdi { Gdi { dc: std::ptr::null_mut(), bmp: std::ptr::null_mut() } }
    unsafe fn set(&mut self, img: &RgbaImage) {
        self.clear();
        let bmp = capture::rgba_to_hbitmap(img);
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        SelectObject(dc, bmp as *mut _);
        self.dc = dc; self.bmp = bmp;
    }
    unsafe fn clear(&mut self) {
        if !self.dc.is_null() { DeleteDC(self.dc); self.dc = std::ptr::null_mut(); }
        if !self.bmp.is_null() { DeleteObject(self.bmp as *mut _); self.bmp = std::ptr::null_mut(); }
    }
}

struct SState {
    active: bool,
    vw: i32, vh: i32, vx: i32, vy: i32,
    base_img: Option<RgbaImage>,
    base: Gdi, dim: Gdi, flat: Gdi,
    phase: Phase,
    hover: Option<RECT>,
    sel: Option<RECT>,
    drag: Option<Drag>,
    tool: Tool,
    color: usize,
    annos: Vec<Anno>,
    tb_hover: Option<TbHit>,
    tb_press: Option<TbHit>,
    text_pos: Option<POINT>,
    text_size: i32,
    edit_font: HFONT,
}

#[allow(dead_code)]
pub struct Snip {
    window: nwg::Window,
    hwnd: HWND,
    state: Rc<RefCell<SState>>,
    edit: nwg::TextBox,
    ocrwin: Rc<OcrWin>,
    shared: Arc<Mutex<Option<Result<String, String>>>>,
}

const WM_APP_OCR: UINT = winapi::um::winuser::WM_APP + 100;

fn norm(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
}
fn clamp_rect(r: &RECT, w: i32, h: i32) -> RECT {
    let mut r = *r;
    let rw = r.right - r.left; let rh = r.bottom - r.top;
    if r.left < 0 { r.left = 0; r.right = rw; }
    if r.top < 0 { r.top = 0; r.bottom = rh; }
    if r.right > w { r.right = w; r.left = w - rw; }
    if r.bottom > h { r.bottom = h; r.top = h - rh; }
    r
}

// 8 手柄矩形，顺序 [TL,T,TR,L,R,BL,B,BR]
fn handle_rects(sel: &RECT, scale: f32) -> [RECT; 8] {
    let sz = glass::px(7, scale);
    let mx = (sel.left + sel.right) / 2; let my = (sel.top + sel.bottom) / 2;
    let pts = [(sel.left, sel.top), (mx, sel.top), (sel.right, sel.top), (sel.left, my),
               (sel.right, my), (sel.left, sel.bottom), (mx, sel.bottom), (sel.right, sel.bottom)];
    let mut out = [glass::rect(0, 0, 0, 0); 8];
    for (i, (x, y)) in pts.iter().enumerate() {
        out[i] = glass::rect(x - sz / 2, y - sz / 2, x + sz / 2, y + sz / 2);
    }
    out
}

fn handle_hit(sel: &RECT, x: i32, y: i32, scale: f32) -> Option<usize> {
    let pad = glass::px(4, scale);
    for (i, r) in handle_rects(sel, scale).iter().enumerate() {
        let rr = glass::rect(r.left - pad, r.top - pad, r.right + pad, r.bottom + pad);
        if glass::in_rect(&rr, x, y) { return Some(i); }
    }
    None
}

fn handle_cursor(i: usize) -> *const u16 {
    match i { 0 | 7 => IDC_SIZENWSE, 2 | 5 => IDC_SIZENESW, 3 | 4 => IDC_SIZEWE, _ => IDC_SIZENS }
}

fn resize_rect(orig: &RECT, handle: usize, dx: i32, dy: i32, vw: i32, vh: i32) -> RECT {
    let (mut l, mut t, mut r, mut b) = (orig.left, orig.top, orig.right, orig.bottom);
    match handle {
        0 => { l += dx; t += dy; }
        1 => { t += dy; }
        2 => { r += dx; t += dy; }
        3 => { l += dx; }
        4 => { r += dx; }
        5 => { l += dx; b += dy; }
        6 => { b += dy; }
        _ => { r += dx; b += dy; }
    }
    let l = l.clamp(0, vw); let r = r.clamp(0, vw);
    let t = t.clamp(0, vh); let b = b.clamp(0, vh);
    let mut nr = norm(POINT { x: l, y: t }, POINT { x: r, y: b });
    let w = (nr.right - nr.left).max(8); let h = (nr.bottom - nr.top).max(8);
    nr.right = nr.left + w; nr.bottom = nr.top + h;
    clamp_rect(&nr, vw, vh)
}

// 选区移动/缩放后，把标注几何从 old 选区空间仿射映射到 new（Move 时 sx=sy=1）
fn transform_annos(annos: &mut [Anno], old: &RECT, new: &RECT) {
    let ow = (old.right - old.left).max(1) as f64;
    let oh = (old.bottom - old.top).max(1) as f64;
    let sx = (new.right - new.left) as f64 / ow;
    let sy = (new.bottom - new.top) as f64 / oh;
    let mx = |x: i32| new.left + ((x - old.left) as f64 * sx).round() as i32;
    let my = |y: i32| new.top + ((y - old.top) as f64 * sy).round() as i32;
    for a in annos.iter_mut() {
        match a {
            Anno::Rect { r, .. } | Anno::Ellipse { r, .. } | Anno::Mosaic { r } => {
                *r = glass::rect(mx(r.left), my(r.top), mx(r.right), my(r.bottom));
            }
            Anno::Text { pos, .. } => { pos.x = mx(pos.x); pos.y = my(pos.y); }
        }
    }
}

// 工具栏：返回面板矩形与各按钮矩形
fn toolbar(sel: &RECT, vw: i32, vh: i32, scale: f32, tool: Tool) -> (RECT, Vec<(TbHit, RECT)>) {
    let s = |v: i32| glass::px(v, scale);
    let pad = s(8);
    let gap = s(4);
    let bh = s(36);
    let tw = s(36);
    let cw = s(20);
    let cgap = s(8);
    let group_gap = s(12);
    let mut items: Vec<(TbHit, RECT)> = Vec::new();
    let mut x = pad;
    let cy = pad;

    for t in [Tool::Rect, Tool::Ellipse, Tool::Mosaic, Tool::Text] {
        items.push((TbHit::Tool(t), glass::rect(x, cy, x + tw, cy + bh)));
        x += tw + gap;
    }
    x += group_gap - gap;

    let col_top = cy + (bh - cw) / 2;
    for i in 0..COLORS.len() {
        items.push((TbHit::Color(i), glass::rect(x, col_top, x + cw, col_top + cw)));
        x += cw + cgap;
    }
    x += group_gap - cgap;

    if tool == Tool::Text {
        for h in [TbHit::SizeMinus, TbHit::SizeVal, TbHit::SizePlus] {
            items.push((h, glass::rect(x, cy, x + tw, cy + bh)));
            x += tw + gap;
        }
        x += group_gap - gap;
    }

    for a in [TbHit::Undo, TbHit::Ocr, TbHit::Save, TbHit::Finish, TbHit::Cancel] {
        items.push((a, glass::rect(x, cy, x + tw, cy + bh)));
        x += tw + gap;
    }

    let width = x - gap + pad;
    let height = bh + pad * 2;
    let mut tx = sel.left;
    if tx + width > vw - s(8) { tx = vw - s(8) - width; }
    if tx < s(8) { tx = s(8); }
    let mut ty = sel.bottom + s(10);
    if ty + height > vh - s(8) { ty = sel.top - height - s(10); }
    if ty < s(8) { ty = s(8); }
    let panel = glass::rect(tx, ty, tx + width, ty + height);
    let items = items.into_iter().map(|(h, r)| (h, glass::rect(r.left + tx, r.top + ty, r.right + tx, r.bottom + ty))).collect();
    (panel, items)
}

unsafe fn stroke(m: HDC, pts: &[(i32, i32)], color: u32, w: i32) {
    let pen = CreatePen(PS_SOLID as i32, w, color);
    let op = SelectObject(m, pen as *mut _);
    MoveToEx(m, pts[0].0, pts[0].1, std::ptr::null_mut());
    for p in &pts[1..] { LineTo(m, p.0, p.1); }
    SelectObject(m, op);
    DeleteObject(pen as *mut _);
}

unsafe fn draw_action_icon(m: HDC, hit: TbHit, r: &RECT, color: u32, scale: f32) {
    let s = |v: i32| glass::px(v, scale);
    let cx = (r.left + r.right) / 2; let cy = (r.top + r.bottom) / 2;
    let h = s(9);
    let w = s(2);
    match hit {
        TbHit::Undo => {
            // 直角回转箭头，比圆弧更易辨认
            let h2 = s(8);
            let ty = cy - s(4);
            stroke(m, &[(cx + h2, ty), (cx - h2, ty)], color, w);
            stroke(m, &[(cx + h2, ty), (cx + h2, ty + s(9))], color, w);
            let ah = s(4);
            stroke(m, &[(cx - h2, ty), (cx - h2 + ah, ty - ah)], color, w);
            stroke(m, &[(cx - h2, ty), (cx - h2 + ah, ty + ah)], color, w);
        }
        TbHit::Ocr => {
            let h2 = s(8);
            let c = s(3);
            let (l, t, r2, b2) = (cx - h2, cy - h2, cx + h2, cy + h2);
            // 四角取景框
            stroke(m, &[(l, t + c), (l, t), (l + c, t)], color, w);
            stroke(m, &[(r2 - c, t), (r2, t), (r2, t + c)], color, w);
            stroke(m, &[(l, b2 - c), (l, b2), (l + c, b2)], color, w);
            stroke(m, &[(r2 - c, b2), (r2, b2), (r2, b2 - c)], color, w);
            // 中间两行文字线
            stroke(m, &[(l + s(3), cy - s(2)), (r2 - s(3), cy - s(2))], color, w);
            stroke(m, &[(l + s(3), cy + s(2)), (r2 - s(3), cy + s(2))], color, w);
        }
        TbHit::Save => {
            stroke(m, &[(cx, cy - h), (cx, cy + h - s(4))], color, w);
            stroke(m, &[(cx - s(5), cy + h - s(9)), (cx, cy + h - s(4)), (cx + s(5), cy + h - s(9))], color, w);
            stroke(m, &[(cx - h, cy + h - s(4)), (cx - h, cy + h), (cx + h, cy + h), (cx + h, cy + h - s(4))], color, w);
        }
        TbHit::Finish => {
            stroke(m, &[(cx - h, cy), (cx - s(2), cy + h - s(2)), (cx + h, cy - h + s(1))], color, s(3));
        }
        TbHit::Cancel => {
            stroke(m, &[(cx - h, cy - h), (cx + h, cy + h)], color, w);
            stroke(m, &[(cx + h, cy - h), (cx - h, cy + h)], color, w);
        }
        TbHit::SizeMinus => {
            stroke(m, &[(cx - s(6), cy), (cx + s(6), cy)], color, w);
        }
        TbHit::SizePlus => {
            stroke(m, &[(cx - s(6), cy), (cx + s(6), cy)], color, w);
            stroke(m, &[(cx, cy - s(6)), (cx, cy + s(6))], color, w);
        }
        _ => {}
    }
}

// 把矢量标注画到 DC（ox/oy 为偏移，用于导出时裁剪选区）
unsafe fn draw_annos(dc: HDC, annos: &[Anno], ox: i32, oy: i32, _fonts: &glass::Fonts) {
    for a in annos {
        match a {
            Anno::Rect { r, color } => {
                let pen = CreatePen(PS_SOLID as i32, 3, *color);
                let op = SelectObject(dc, pen as *mut _);
                let ob = SelectObject(dc, GetStockObject(NULL_BRUSH as i32));
                Rectangle(dc, r.left + ox, r.top + oy, r.right + ox, r.bottom + oy);
                SelectObject(dc, op); SelectObject(dc, ob); DeleteObject(pen as *mut _);
            }
            Anno::Ellipse { r, color } => {
                let pen = CreatePen(PS_SOLID as i32, 3, *color);
                let op = SelectObject(dc, pen as *mut _);
                let ob = SelectObject(dc, GetStockObject(NULL_BRUSH as i32));
                Ellipse(dc, r.left + ox, r.top + oy, r.right + ox, r.bottom + oy);
                SelectObject(dc, op); SelectObject(dc, ob); DeleteObject(pen as *mut _);
            }
            Anno::Text { pos, text, color, size } => {
                let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                let f = glass::font(*size, 1.0, 400);
                let of = SelectObject(dc, f as *mut _);
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(dc, *color);
                let mut rr = glass::rect(pos.x + ox, pos.y + oy, pos.x + ox + 4000, pos.y + oy + 4000);
                winapi::um::winuser::DrawTextW(dc, wide.as_ptr(), -1, &mut rr,
                    winapi::um::winuser::DT_LEFT | winapi::um::winuser::DT_TOP | winapi::um::winuser::DT_NOPREFIX);
                SelectObject(dc, of);
                DeleteObject(f as *mut _);
            }
            Anno::Mosaic { .. } => {} // 已 baked 进 flat_img
        }
    }
}

// 计算文字标注包围盒（size 为物理像素），用于命中/移动
unsafe fn text_bbox(pos: POINT, text: &str, size: i32) -> RECT {
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    let f = glass::font(size, 1.0, 400);
    let of = SelectObject(dc, f as *mut _);
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut rr = glass::rect(0, 0, 4000, 4000);
    winapi::um::winuser::DrawTextW(dc, wide.as_ptr(), -1, &mut rr,
        winapi::um::winuser::DT_LEFT | winapi::um::winuser::DT_TOP | winapi::um::winuser::DT_NOPREFIX | winapi::um::winuser::DT_CALCRECT);
    SelectObject(dc, of);
    DeleteObject(f as *mut _);
    DeleteDC(dc);
    glass::rect(pos.x, pos.y, pos.x + rr.right, pos.y + rr.bottom)
}

// 导出选区（flat 底图 + 矢量标注）为 RgbaImage
unsafe fn flatten(st: &SState, fonts: &glass::Fonts) -> Option<RgbaImage> {
    let sel = st.sel?;
    let w = sel.right - sel.left; let h = sel.bottom - sel.top;
    if w <= 0 || h <= 0 { return None; }
    let (bmp, bits) = capture::create_dib(w, h);
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    let old = SelectObject(dc, bmp as *mut _);
    BitBlt(dc, 0, 0, w, h, st.flat.dc, sel.left, sel.top, SRCCOPY);
    draw_annos(dc, &st.annos, -sel.left, -sel.top, fonts);
    let img = capture::dib_bits_to_rgba(bits, w, h);
    SelectObject(dc, old);
    DeleteDC(dc);
    DeleteObject(bmp as *mut _);
    Some(img)
}

fn timestamp() -> String {
    unsafe {
        let mut t: winapi::um::minwinbase::SYSTEMTIME = std::mem::zeroed();
        winapi::um::sysinfoapi::GetLocalTime(&mut t);
        format!("{:04}{:02}{:02}_{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
}

// 保存 PNG（GetSaveFileNameW）
unsafe fn save_png(img: &RgbaImage, owner: HWND) -> bool {
    use winapi::um::commdlg::{GetSaveFileNameW, OPENFILENAMEW};
    let name = format!("RR_{}.png", timestamp());
    let mut file: Vec<u16> = name.encode_utf16().chain(std::iter::repeat(0).take(260)).collect();
    let filter: Vec<u16> = "PNG 图片\0*.png\0\0".encode_utf16().collect();
    let mut init: Vec<u16> = std::env::var("USERPROFILE").unwrap_or_default().encode_utf16().collect();
    init.extend("\\Pictures\0".encode_utf16());
    let defext: Vec<u16> = "png\0".encode_utf16().collect();
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = 260;
    ofn.lpstrInitialDir = init.as_ptr();
    ofn.lpstrDefExt = defext.as_ptr();
    ofn.Flags = 0x00000002 | 0x00000800; // OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST
    if GetSaveFileNameW(&mut ofn) == 0 { return false; }
    let end = file.iter().position(|c| *c == 0).unwrap_or(file.len());
    let path = String::from_utf16_lossy(&file[..end]);
    img.save(&path).is_ok()
}

unsafe fn draw_border(m: HDC, r: &RECT, scale: f32) {
    let pen = CreatePen(PS_SOLID as i32, glass::px(2, scale), glass::ACCENT);
    let op = SelectObject(m, pen as *mut _);
    let ob = SelectObject(m, GetStockObject(NULL_BRUSH as i32));
    Rectangle(m, r.left, r.top, r.right, r.bottom);
    SelectObject(m, op); SelectObject(m, ob); DeleteObject(pen as *mut _);
}

unsafe fn draw_handles(m: HDC, r: &RECT, scale: f32) {
    let br = CreateSolidBrush(glass::ACCENT);
    for hr in handle_rects(r, scale) {
        FillRect(m, &hr, br);
    }
    DeleteObject(br as *mut _);
}

unsafe fn size_label(m: HDC, r: &RECT, fonts: &glass::Fonts, scale: f32) {
    let s = |v: i32| glass::px(v, scale);
    let txt = format!("{}*{}", r.right - r.left, r.bottom - r.top);
    let tw = s(7) * txt.len() as i32 + s(14);
    let th = s(22);
    let y = if r.top - th - s(4) < s(2) { r.top + s(4) } else { r.top - th - s(4) };
    let panel = glass::rect(r.left, y, r.left + tw, y + th);
    glass::round_panel(m, &panel, s(5), glass::rgb(20, 20, 20), None);
    glass::draw_text(m, &txt, &panel, glass::rgb(255, 255, 255), fonts.small, true);
}

unsafe fn draw_preview(m: HDC, tool: Tool, r: &RECT, color: u32) {
    let pen = CreatePen(PS_SOLID as i32, 3, color);
    let op = SelectObject(m, pen as *mut _);
    let ob = SelectObject(m, GetStockObject(NULL_BRUSH as i32));
    match tool {
        Tool::Ellipse => { Ellipse(m, r.left, r.top, r.right, r.bottom); }
        Tool::Rect | Tool::Mosaic => { Rectangle(m, r.left, r.top, r.right, r.bottom); }
        Tool::None | Tool::Text => {}
    }
    SelectObject(m, op); SelectObject(m, ob); DeleteObject(pen as *mut _);
}

unsafe fn draw_tool_icon(m: HDC, tool: Tool, r: &RECT, color: u32, scale: f32) {
    let s = |v: i32| glass::px(v, scale);
    let cx = (r.left + r.right) / 2; let cy = (r.top + r.bottom) / 2;
    let half = s(9);
    let b = glass::rect(cx - half, cy - half, cx + half, cy + half);
    match tool {
        Tool::Rect | Tool::Ellipse => {
            let pen = CreatePen(PS_SOLID as i32, s(2), color);
            let op = SelectObject(m, pen as *mut _);
            let ob = SelectObject(m, GetStockObject(NULL_BRUSH as i32));
            if tool == Tool::Rect { Rectangle(m, b.left, b.top, b.right, b.bottom); }
            else { Ellipse(m, b.left, b.top, b.right, b.bottom); }
            SelectObject(m, op); SelectObject(m, ob); DeleteObject(pen as *mut _);
        }
        Tool::Mosaic => {
            let br = CreateSolidBrush(color);
            let cell = (half * 2) / 3;
            for iy in 0..3 {
                for ix in 0..3 {
                    if (ix + iy) % 2 == 0 {
                        let rr = glass::rect(b.left + ix * cell, b.top + iy * cell, b.left + (ix + 1) * cell, b.top + (iy + 1) * cell);
                        FillRect(m, &rr, br);
                    }
                }
            }
            DeleteObject(br as *mut _);
        }
        Tool::Text => {
            let br = CreateSolidBrush(color);
            let bh = s(2);
            let top = glass::rect(cx - half, cy - half, cx + half, cy - half + bh);
            FillRect(m, &top, br);
            let sw = s(2);
            let stem = glass::rect(cx - sw / 2, cy - half, cx + sw / 2, cy + half);
            FillRect(m, &stem, br);
            DeleteObject(br as *mut _);
        }
        Tool::None => {}
    }
}

unsafe fn draw_toolbar(m: HDC, st: &SState, fonts: &glass::Fonts, scale: f32) {
    let sel = match st.sel { Some(s) => s, None => return };
    let (panel, items) = toolbar(&sel, st.vw, st.vh, scale, st.tool);
    let s = |v: i32| glass::px(v, scale);
    let panel_bg = glass::rgb(24, 24, 27);
    let panel_bd = glass::rgb(66, 66, 71);
    let hover_bg = glass::rgb(48, 48, 53);
    let icon_fg = glass::rgb(238, 238, 241);
    let blue = glass::rgb(10, 132, 255);
    let green = glass::rgb(52, 211, 88);
    let white = glass::rgb(255, 255, 255);
    let divider = glass::rgb(70, 70, 76);
    let rad = s(24);

    // 双层柔和阴影
    let sh1 = glass::rect(panel.left - s(2), panel.top + s(3), panel.right + s(2), panel.bottom + s(8));
    glass::round_panel(m, &sh1, rad, glass::rgb(8, 8, 10), None);
    let sh2 = glass::rect(panel.left - s(1), panel.top + s(1), panel.right + s(1), panel.bottom + s(4));
    glass::round_panel(m, &sh2, rad, glass::rgb(14, 14, 16), None);
    glass::round_panel(m, &panel, rad, panel_bg, Some(panel_bd));

    // 分组分隔线：相邻按钮间隙明显变大处画一条竖线
    let mut prev_right = i32::MIN;
    for (_, r) in &items {
        if prev_right != i32::MIN && r.left - prev_right > s(8) {
            let gx = (r.left + prev_right) / 2;
            let ln = glass::rect(gx, panel.top + s(10), gx + s(1), panel.bottom - s(10));
            let br = CreateSolidBrush(divider);
            FillRect(m, &ln, br);
            DeleteObject(br as *mut _);
        }
        prev_right = r.right;
    }

    for (hit, r) in &items {
        let hov = st.tb_hover == Some(*hit) || st.tb_press == Some(*hit);
        match hit {
            TbHit::Color(i) => {
                let selected = st.color == *i;
                if selected {
                    let outer = glass::rect(r.left - s(3), r.top - s(3), r.right + s(3), r.bottom + s(3));
                    let pen = CreatePen(PS_SOLID as i32, s(2), white);
                    let op = SelectObject(m, pen as *mut _);
                    let ob = SelectObject(m, GetStockObject(NULL_BRUSH as i32));
                    Ellipse(m, outer.left, outer.top, outer.right, outer.bottom);
                    SelectObject(m, op); SelectObject(m, ob); DeleteObject(pen as *mut _);
                } else if hov {
                    let outer = glass::rect(r.left - s(2), r.top - s(2), r.right + s(2), r.bottom + s(2));
                    let pen = CreatePen(PS_SOLID as i32, s(1), glass::rgb(140, 140, 148));
                    let op = SelectObject(m, pen as *mut _);
                    let ob = SelectObject(m, GetStockObject(NULL_BRUSH as i32));
                    Ellipse(m, outer.left, outer.top, outer.right, outer.bottom);
                    SelectObject(m, op); SelectObject(m, ob); DeleteObject(pen as *mut _);
                }
                let br = CreateSolidBrush(COLORS[*i]);
                let c = COLORS[*i];
                let lum = ((c & 0xFF) * 3 + ((c >> 8) & 0xFF) * 6 + ((c >> 16) & 0xFF)) / 10;
                let inner = if selected {
                    panel_bg
                } else if lum < 60 {
                    glass::rgb(132, 132, 140)
                } else {
                    glass::rgb(90, 90, 96)
                };
                let pen = CreatePen(PS_SOLID as i32, s(1), inner);
                let ob = SelectObject(m, br as *mut _);
                let op = SelectObject(m, pen as *mut _);
                Ellipse(m, r.left, r.top, r.right, r.bottom);
                SelectObject(m, ob); SelectObject(m, op);
                DeleteObject(br as *mut _); DeleteObject(pen as *mut _);
            }
            TbHit::Tool(t) => {
                let active = st.tool == *t;
                if active {
                    glass::round_panel(m, r, s(18), blue, None);
                } else if hov {
                    glass::round_panel(m, r, s(18), hover_bg, None);
                }
                let ic = if active { white } else { icon_fg };
                draw_tool_icon(m, *t, r, ic, scale);
            }
            TbHit::SizeVal => {
                let txt = format!("{}", st.text_size);
                glass::draw_text(m, &txt, r, icon_fg, fonts.body, true);
            }
            _ => {
                if *hit == TbHit::Finish {
                    glass::round_panel(m, r, s(18), green, None);
                } else if hov {
                    glass::round_panel(m, r, s(18), hover_bg, None);
                }
                let ic = if *hit == TbHit::Finish { white } else { icon_fg };
                draw_action_icon(m, *hit, r, ic, scale);
            }
        }
    }
}

unsafe fn paint(hwnd: HWND, st: &SState, fonts: &glass::Fonts, scale: f32) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let w = cr.right; let h = cr.bottom;
    glass::double_buffer(hdc, w, h, |m| {
        if st.dim.dc.is_null() { return; }
        BitBlt(m, 0, 0, w, h, st.dim.dc, 0, 0, SRCCOPY);
        match st.phase {
            Phase::Selecting => {
                let r = match st.drag {
                    Some(Drag::Select { start, cur }) => Some(norm(start, cur)),
                    _ => st.hover,
                };
                if let Some(r) = r {
                    let r = clamp_rect(&r, st.vw, st.vh);
                    let rw = r.right - r.left; let rh = r.bottom - r.top;
                    if rw > 0 && rh > 0 {
                        BitBlt(m, r.left, r.top, rw, rh, st.base.dc, r.left, r.top, SRCCOPY);
                        draw_border(m, &r, scale);
                        size_label(m, &r, fonts, scale);
                    }
                }
            }
            Phase::Selected => {
                if let Some(sel) = st.sel {
                    let sw = sel.right - sel.left; let sh = sel.bottom - sel.top;
                    BitBlt(m, sel.left, sel.top, sw, sh, st.flat.dc, sel.left, sel.top, SRCCOPY);
                    draw_annos(m, &st.annos, 0, 0, fonts);
                    if let Some(Drag::Draw { start, cur }) = st.drag {
                        draw_preview(m, st.tool, &norm(start, cur), COLORS[st.color]);
                    }
                    draw_border(m, &sel, scale);
                    draw_handles(m, &sel, scale);
                    size_label(m, &sel, fonts, scale);
                    draw_toolbar(m, st, fonts, scale);
                }
            }
        }
    });
    EndPaint(hwnd, &ps);
}

use winapi::um::winuser::{
    GetKeyState, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, PostMessageW, SetFocus,
    SetWindowLongPtrW, SetWindowTextW, VK_CONTROL, GWL_EXSTYLE, GWL_STYLE, WM_LBUTTONDBLCLK,
    WS_BORDER, WS_EX_CLIENTEDGE,
};

unsafe fn rebuild_flat(st: &mut SState) {
    if let Some(base) = st.base_img.clone() {
        let mut img = base;
        for a in &st.annos {
            if let Anno::Mosaic { r } = a {
                capture::pixelate(&mut img, r, 12);
            }
        }
        st.flat.set(&img);
    }
}

fn crop_sel(st: &SState) -> Option<RgbaImage> {
    let sel = st.sel?;
    let base = st.base_img.as_ref()?;
    let w = sel.right - sel.left; let h = sel.bottom - sel.top;
    if w <= 0 || h <= 0 { return None; }
    Some(image::imageops::crop_imm(base, sel.left as u32, sel.top as u32, w as u32, h as u32).to_image())
}

unsafe fn commit_text(st: &mut SState, edit: HWND, parent: HWND, scale: f32) {
    if st.text_pos.is_none() { return; }
    let mut buf = [0u16; 1024];
    let n = GetWindowTextW(edit, buf.as_mut_ptr(), 1024);
    let text = String::from_utf16_lossy(&buf[..n as usize]).replace("\r\n", "\n").replace('\r', "\n");
    let pos = st.text_pos.unwrap();
    st.text_pos = None;
    ShowWindow(edit, SW_HIDE);
    let empty: Vec<u16> = vec![0];
    SetWindowTextW(edit, empty.as_ptr());
    if !text.trim().is_empty() {
        st.annos.push(Anno::Text { pos, text, color: COLORS[st.color], size: glass::px(st.text_size, scale) });
    }
    InvalidateRect(parent, std::ptr::null(), FALSE);
}

unsafe fn apply_edit_font(st: &mut SState, edit: HWND, scale: f32) {
    if !st.edit_font.is_null() { DeleteObject(st.edit_font as *mut _); }
    st.edit_font = glass::font(st.text_size, scale, 400);
    SendMessageW(edit, WM_SETFONT, st.edit_font as WPARAM, FALSE as LPARAM);
    InvalidateRect(edit, std::ptr::null(), FALSE);
}

unsafe fn show_text_edit(st: &mut SState, edit: HWND, pt: POINT, scale: f32) {
    let s = |v: i32| glass::px(v, scale);
    st.text_pos = Some(pt);
    let w = s(260); let h = s(80);
    let x = pt.x.min(st.vw - w - s(4)).max(0);
    let y = pt.y.min(st.vh - h - s(4)).max(0);
    let style = GetWindowLongPtrW(edit, GWL_STYLE) as u32;
    SetWindowLongPtrW(edit, GWL_STYLE, (style & !WS_BORDER) as isize);
    let ex = GetWindowLongPtrW(edit, GWL_EXSTYLE) as u32;
    SetWindowLongPtrW(edit, GWL_EXSTYLE, (ex & !WS_EX_CLIENTEDGE) as isize);
    MoveWindow(edit, x, y, w, h, TRUE);
    apply_edit_font(st, edit, scale);
    let empty: Vec<u16> = vec![0];
    SetWindowTextW(edit, empty.as_ptr());
    ShowWindow(edit, SW_SHOW);
    SetFocus(edit);
}

unsafe fn hide_overlay(st: &mut SState, hwnd: HWND, edit: HWND) {
    st.active = false;
    st.drag = None;
    st.tb_hover = None;
    st.tb_press = None;
    st.text_pos = None;
    ShowWindow(edit, SW_HIDE);
    ShowWindow(hwnd, SW_HIDE);
}

unsafe fn finish(st: &mut SState, fonts: &glass::Fonts, hwnd: HWND, edit: HWND) {
    if let Some(img) = flatten(st, fonts) {
        capture::set_clipboard_image(&img);
    }
    hide_overlay(st, hwnd, edit);
}

unsafe fn do_ocr(st: &SState, shared: &Arc<Mutex<Option<Result<String, String>>>>, hwnd: HWND) {
    if let Some(img) = crop_sel(st) {
        let sh = shared.clone();
        let h = hwnd as usize;
        std::thread::spawn(move || {
            let r = ocr::recognize(&img);
            *sh.lock().unwrap() = Some(r);
            PostMessageW(h as HWND, WM_APP_OCR, 0, 0);
        });
    }
}

unsafe fn undo(st: &mut SState, hwnd: HWND) {
    if st.annos.pop().is_some() {
        rebuild_flat(st);
        InvalidateRect(hwnd, std::ptr::null(), FALSE);
    }
}

fn tb_hit(st: &SState, x: i32, y: i32, scale: f32) -> Option<TbHit> {
    let sel = st.sel?;
    let (_, items) = toolbar(&sel, st.vw, st.vh, scale, st.tool);
    items.into_iter().find(|(_, r)| glass::in_rect(r, x, y)).map(|(h, _)| h)
}

impl Snip {
    pub fn new(scale: f32, icon: &nwg::Icon) -> Snip {
        let mut window = nwg::Window::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::from_bits_truncate(WS_POPUP | WS_CLIPCHILDREN))
            .ex_flags(WS_EX_TOPMOST | WS_EX_TOOLWINDOW)
            .position((0, 0))
            .size((200, 200))
            .title("RR-Snip")
            .build(&mut window)
            .unwrap();
        let hwnd = window.handle.hwnd().unwrap();
        window.set_visible(false);

        let mut edit = nwg::TextBox::default();
        nwg::TextBox::builder()
            .parent(&window)
            .position((0, 0))
            .size((220, 60))
            .flags(nwg::TextBoxFlags::from_bits_truncate(ES_MULTILINE | ES_AUTOVSCROLL | WS_VSCROLL))
            .text("")
            .build(&mut edit)
            .unwrap();
        let edit_hwnd = edit.handle.hwnd().unwrap();
        let fonts = Rc::new(glass::Fonts::new(scale));
        unsafe {
            ShowWindow(edit_hwnd, SW_HIDE);
            SendMessageW(edit_hwnd, WM_SETFONT, fonts.body as WPARAM, TRUE as LPARAM);
        }

        let ocrwin = Rc::new(OcrWin::new(scale, icon));
        let shared: Arc<Mutex<Option<Result<String, String>>>> = Arc::new(Mutex::new(None));
        let state = Rc::new(RefCell::new(SState {
            active: false, vw: 0, vh: 0, vx: 0, vy: 0,
            base_img: None, base: Gdi::empty(), dim: Gdi::empty(), flat: Gdi::empty(),
            phase: Phase::Selecting, hover: None, sel: None, drag: None,
            tool: Tool::None, color: 0, annos: Vec::new(),
            tb_hover: None, tb_press: None, text_pos: None, text_size: 18, edit_font: std::ptr::null_mut(),
        }));
        install_snip_hook(hwnd, edit_hwnd, state.clone(), fonts.clone(), shared.clone(), ocrwin.clone(), scale);
        Snip { window, hwnd, state, edit, ocrwin, shared }
    }

    pub fn start(&self) {
        let (img, vr) = match capture::capture_virtual_screen() { Some(x) => x, None => return };
        let vw = vr.right - vr.left; let vh = vr.bottom - vr.top;
        let mut dim = img.clone();
        for p in dim.pixels_mut() {
            p[0] = (p[0] as f32 * 0.45) as u8;
            p[1] = (p[1] as f32 * 0.45) as u8;
            p[2] = (p[2] as f32 * 0.45) as u8;
            p[3] = 255;
        }
        {
            let mut st = self.state.borrow_mut();
            st.vw = vw; st.vh = vh; st.vx = vr.left; st.vy = vr.top;
            unsafe { st.base.set(&img); st.dim.set(&dim); st.flat.set(&img); }
            st.base_img = Some(img);
            st.phase = Phase::Selecting;
            st.hover = None; st.sel = None; st.drag = None;
            st.tool = Tool::None; st.color = 0; st.annos.clear();
            st.tb_hover = None; st.tb_press = None; st.text_pos = None;
            st.active = true;
        }
        unsafe {
            MoveWindow(self.hwnd, vr.left, vr.top, vw, vh, TRUE);
            ShowWindow(self.hwnd, SW_SHOW);
            SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, 0x0002 | 0x0001);
            let fg = GetForegroundWindow();
            let ft = GetWindowThreadProcessId(fg, std::ptr::null_mut());
            let ct = GetCurrentThreadId();
            AttachThreadInput(ct, ft, TRUE);
            BringWindowToTop(self.hwnd);
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
            AttachThreadInput(ct, ft, FALSE);
            InvalidateRect(self.hwnd, std::ptr::null(), FALSE);
        }
    }
}

unsafe fn do_action(
    st: &mut SState, hit: TbHit, fonts: &glass::Fonts, hwnd: HWND, edit: HWND,
    shared: &Arc<Mutex<Option<Result<String, String>>>>, scale: f32,
) {
    match hit {
        TbHit::Tool(t) => st.tool = if st.tool == t { Tool::None } else { t },
        TbHit::Color(i) => st.color = i,
        TbHit::Undo => undo(st, hwnd),
        TbHit::Ocr => do_ocr(st, shared, hwnd),
        TbHit::Save => {}
        TbHit::Finish => finish(st, fonts, hwnd, edit),
        TbHit::Cancel => hide_overlay(st, hwnd, edit),
        TbHit::SizeMinus => {
            st.text_size = (st.text_size - 2).max(10);
            if st.text_pos.is_some() { apply_edit_font(st, edit, scale); }
        }
        TbHit::SizePlus => {
            st.text_size = (st.text_size + 2).min(72);
            if st.text_pos.is_some() { apply_edit_font(st, edit, scale); }
        }
        TbHit::SizeVal => {}
    }
}

fn install_snip_hook(
    hwnd: HWND, edit_hwnd: HWND, st: Rc<RefCell<SState>>, fonts: Rc<glass::Fonts>,
    shared: Arc<Mutex<Option<Result<String, String>>>>, ocrwin: Rc<OcrWin>, scale: f32,
) {
    let orig = Rc::new(Cell::new(0isize));
    let ho = orig.clone();
    let hs = st.clone();
    let hf = fonts.clone();
    let hsh = shared.clone();
    let how = ocrwin.clone();
    let hook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
        let mut cx = (l as i32) & 0xFFFF;
        let mut cy = ((l as i32) >> 16) & 0xFFFF;
        if cx > 32767 { cx -= 65536; }
        if cy > 32767 { cy -= 65536; }
        match msg {
            glass::WM_ERASEBKGND => 1,
            winapi::um::winuser::WM_CTLCOLOREDIT => {
                let s = hs.borrow();
                unsafe {
                    SetTextColor(w as HDC, COLORS[s.color]);
                    SetBkMode(w as HDC, TRANSPARENT as i32);
                    GetStockObject(NULL_BRUSH as i32) as LRESULT
                }
            }
            WM_CLOSE => { let mut s = hs.borrow_mut(); unsafe { hide_overlay(&mut s, h, edit_hwnd); } 0 }
            glass::WM_PAINT => { let s = hs.borrow(); unsafe { paint(h, &s, &hf, scale); } 0 }
            WM_APP_OCR => {
                let r = hsh.lock().unwrap().take();
                match r {
                    Some(Ok(t)) => {
                        {
                            let mut s = hs.borrow_mut();
                            unsafe { hide_overlay(&mut s, h, edit_hwnd); }
                        }
                        how.show(&t);
                    }
                    Some(Err(e)) => how.show(&format!("识别失败：{e}")),
                    None => {}
                }
                0
            }
            glass::WM_MOUSEMOVE => {
                let mut s = hs.borrow_mut();
                if !s.active { return unsafe { glass::call_orig(ho.get(), h, msg, w, l) }; }
                let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                unsafe { TrackMouseEvent(&mut tme); }
                match s.phase {
                    Phase::Selecting => {
                        unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_CROSS)); }
                        if let Some(Drag::Select { start, .. }) = s.drag {
                            s.drag = Some(Drag::Select { start, cur: POINT { x: cx, y: cy } });
                        } else {
                            let sp = POINT { x: cx + s.vx, y: cy + s.vy };
                            let hr = capture::window_under_point(sp.x, sp.y, h)
                                .map(|r| glass::rect(r.left - s.vx, r.top - s.vy, r.right - s.vx, r.bottom - s.vy));
                            s.hover = hr;
                        }
                        unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                    }
                    Phase::Selected => {
                        match s.drag {
                            Some(Drag::Draw { start, .. }) => {
                                s.drag = Some(Drag::Draw { start, cur: POINT { x: cx, y: cy } });
                                unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                            }
                            Some(Drag::Move { start, orig }) => {
                                let dx = cx - start.x; let dy = cy - start.y;
                                let nr = glass::rect(orig.left + dx, orig.top + dy, orig.right + dx, orig.bottom + dy);
                                s.sel = Some(clamp_rect(&nr, s.vw, s.vh));
                                unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                            }
                            Some(Drag::Resize { handle, start, orig }) => {
                                s.sel = Some(resize_rect(&orig, handle, cx - start.x, cy - start.y, s.vw, s.vh));
                                unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                            }
                            Some(Drag::MoveText { idx, start, orig }) => {
                                let dx = cx - start.x; let dy = cy - start.y;
                                if let Some(Anno::Text { pos, .. }) = s.annos.get_mut(idx) {
                                    pos.x = orig.x + dx; pos.y = orig.y + dy;
                                }
                                unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                            }
                            _ => {
                                let hit = tb_hit(&s, cx, cy, scale);
                                if s.tb_hover != hit { s.tb_hover = hit; unsafe { InvalidateRect(h, std::ptr::null(), FALSE); } }
                                let cur = if hit.is_some() { IDC_HAND }
                                    else if let Some(hi) = s.sel.and_then(|r| handle_hit(&r, cx, cy, scale)) { handle_cursor(hi) }
                                    else if s.tool == Tool::None && s.sel.map(|r| glass::in_rect(&r, cx, cy)).unwrap_or(false) { IDC_SIZEALL }
                                    else { IDC_CROSS };
                                unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), cur)); }
                            }
                        }
                    }
                }
                0
            }
            glass::WM_MOUSELEAVE => {
                let mut s = hs.borrow_mut();
                s.hover = None; s.tb_hover = None;
                unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                0
            }
            glass::WM_LBUTTONDOWN => {
                let pending = { let s = hs.borrow(); s.active && s.text_pos.is_some() };
                if pending { unsafe { SetFocus(h); } }
                let mut s = hs.borrow_mut();
                if !s.active { return unsafe { glass::call_orig(ho.get(), h, msg, w, l) }; }
                unsafe { SetCapture(h); }
                match s.phase {
                    Phase::Selecting => {
                        s.drag = Some(Drag::Select { start: POINT { x: cx, y: cy }, cur: POINT { x: cx, y: cy } });
                        s.hover = None;
                    }
                    Phase::Selected => {
                        if let Some(hit) = tb_hit(&s, cx, cy, scale) {
                            s.tb_press = Some(hit);
                            unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                            return 0;
                        }
                        if let Some(sel) = s.sel {
                            if let Some(hi) = handle_hit(&sel, cx, cy, scale) {
                                s.drag = Some(Drag::Resize { handle: hi, start: POINT { x: cx, y: cy }, orig: sel });
                                return 0;
                            }
                            if s.tool == Tool::None {
                                let mut hit_text = None;
                                for (idx, a) in s.annos.iter().enumerate().rev() {
                                    if let Anno::Text { pos, text, size, .. } = a {
                                        let bb = unsafe { text_bbox(*pos, text, *size) };
                                        if glass::in_rect(&bb, cx, cy) { hit_text = Some((idx, *pos)); break; }
                                    }
                                }
                                if let Some((idx, orig)) = hit_text {
                                    s.drag = Some(Drag::MoveText { idx, start: POINT { x: cx, y: cy }, orig });
                                    return 0;
                                }
                            }
                            if glass::in_rect(&sel, cx, cy) {
                                if s.tool == Tool::None {
                                    s.drag = Some(Drag::Move { start: POINT { x: cx, y: cy }, orig: sel });
                                } else if s.tool == Tool::Text {
                                    unsafe { show_text_edit(&mut s, edit_hwnd, POINT { x: cx, y: cy }, scale); }
                                } else {
                                    s.drag = Some(Drag::Draw { start: POINT { x: cx, y: cy }, cur: POINT { x: cx, y: cy } });
                                }
                            }
                        }
                    }
                }
                0
            }
            glass::WM_LBUTTONUP => {
                let mut pending_save: Option<RgbaImage> = None;
                {
                    let mut s = hs.borrow_mut();
                    if !s.active { return 0; }
                    unsafe { ReleaseCapture(); }
                    match s.phase {
                        Phase::Selecting => {
                            if let Some(Drag::Select { start, cur }) = s.drag {
                                let mut r = norm(start, cur);
                                if r.right - r.left < 6 && r.bottom - r.top < 6 {
                                    let sp = POINT { x: cx + s.vx, y: cy + s.vy };
                                    if let Some(hr) = capture::window_under_point(sp.x, sp.y, h) {
                                        r = glass::rect(hr.left - s.vx, hr.top - s.vy, hr.right - s.vx, hr.bottom - s.vy);
                                    }
                                }
                                let r = clamp_rect(&r, s.vw, s.vh);
                                s.drag = None;
                                if r.right - r.left > 2 && r.bottom - r.top > 2 {
                                    s.sel = Some(r); s.phase = Phase::Selected; s.tool = Tool::None; s.annos.clear();
                                    unsafe { rebuild_flat(&mut s); }
                                }
                            }
                            unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                        }
                        Phase::Selected => {
                            if let Some(hit) = s.tb_press {
                                s.tb_press = None;
                                if hit == TbHit::Save {
                                    pending_save = unsafe { flatten(&s, &hf) };
                                } else {
                                    unsafe { do_action(&mut s, hit, &hf, h, edit_hwnd, &hsh, scale); }
                                }
                            } else {
                                match s.drag {
                                    Some(Drag::Move { orig, .. }) | Some(Drag::Resize { orig, .. }) => {
                                        s.drag = None;
                                        if let Some(new) = s.sel {
                                            if new.left != orig.left || new.top != orig.top || new.right != orig.right || new.bottom != orig.bottom {
                                                transform_annos(&mut s.annos, &orig, &new);
                                                unsafe { rebuild_flat(&mut s); }
                                            }
                                        }
                                    }
                                    Some(Drag::Draw { start, cur }) => {
                                        let r = norm(start, cur);
                                        s.drag = None;
                                        if r.right - r.left > 2 && r.bottom - r.top > 2 {
                                            let c = COLORS[s.color];
                                            match s.tool {
                                                Tool::Rect => s.annos.push(Anno::Rect { r, color: c }),
                                                Tool::Ellipse => s.annos.push(Anno::Ellipse { r, color: c }),
                                                Tool::Mosaic => { s.annos.push(Anno::Mosaic { r }); unsafe { rebuild_flat(&mut s); } }
                                                _ => {}
                                            }
                                        }
                                    }
                                    Some(Drag::MoveText { .. }) => { s.drag = None; }
                                    _ => {}
                                }
                            }
                            unsafe { InvalidateRect(h, std::ptr::null(), FALSE); }
                        }
                    }
                }
                if let Some(img) = pending_save {
                    if unsafe { save_png(&img, h) } {
                        let mut s = hs.borrow_mut();
                        unsafe { hide_overlay(&mut s, h, edit_hwnd); }
                    }
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                let mut s = hs.borrow_mut();
                if s.phase == Phase::Selected { unsafe { finish(&mut s, &hf, h, edit_hwnd); } }
                0
            }
            WM_KEYDOWN => {
                let key = w as i32;
                let mut s = hs.borrow_mut();
                if key == VK_ESCAPE { unsafe { hide_overlay(&mut s, h, edit_hwnd); } return 0; }
                if key == VK_RETURN && s.phase == Phase::Selected { unsafe { finish(&mut s, &hf, h, edit_hwnd); } return 0; }
                if key == 0x5A && (unsafe { GetKeyState(VK_CONTROL) } as u16 & 0x8000) != 0 { unsafe { undo(&mut s, h); } return 0; }
                unsafe { glass::call_orig(ho.get(), h, msg, w, l) }
            }
            _ => unsafe { glass::call_orig(ho.get(), h, msg, w, l) },
        }
    });
    let o = unsafe { glass::install_hook(hwnd, hook) };
    orig.set(o);

    let eorig = Rc::new(Cell::new(0isize));
    let eo = eorig.clone();
    let es = st.clone();
    let ehook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
        if msg == WM_KEYDOWN {
            let key = w as i32;
            if key == VK_ESCAPE {
                if let Ok(mut s) = es.try_borrow_mut() {
                    s.text_pos = None;
                    unsafe { ShowWindow(h, SW_HIDE); InvalidateRect(hwnd, std::ptr::null(), FALSE); }
                }
                return 0;
            }
        }
        if msg == winapi::um::winuser::WM_KILLFOCUS {
            if let Ok(mut s) = es.try_borrow_mut() {
                unsafe { commit_text(&mut s, h, hwnd, scale); }
            }
        }
        if msg == glass::WM_ERASEBKGND {
            if let Ok(s) = es.try_borrow() {
                if !s.flat.dc.is_null() {
                    unsafe {
                        let mut wr: RECT = std::mem::zeroed();
                        GetWindowRect(h, &mut wr);
                        let mut cr: RECT = std::mem::zeroed();
                        GetClientRect(h, &mut cr);
                        BitBlt(w as HDC, 0, 0, cr.right, cr.bottom, s.flat.dc, wr.left - s.vx, wr.top - s.vy, SRCCOPY);
                    }
                }
            }
            return 1;
        }
        unsafe { glass::call_orig(eo.get(), h, msg, w, l) }
    });
    let eo2 = unsafe { glass::install_hook(edit_hwnd, ehook) };
    eorig.set(eo2);
}