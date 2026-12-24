// 浅色 Fluent 卡片风 UI 的 Win32 底层：圆角、GDI 绘制与布局命中。
use winapi::shared::minwindef::{DWORD, LPARAM, LRESULT, UINT, WPARAM};
use winapi::shared::windef::{HBRUSH, HDC, HFONT, HICON, HWND, RECT};
use winapi::um::dwmapi::DwmSetWindowAttribute;
use winapi::um::libloaderapi::GetModuleHandleW;
use winapi::um::shellapi::{
    Shell_NotifyIconW, NIF_GUID, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD,
    NIM_DELETE, NOTIFYICONDATAW,
};
use winapi::um::wingdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC,
    DeleteObject, GetStockObject, RoundRect, SelectObject, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, OUT_DEFAULT_PRECIS,
    SRCCOPY, TRANSPARENT,
};
use winapi::um::winuser::{
    CallWindowProcW, DefWindowProcW, GetWindowLongPtrW, LoadImageW, SendMessageW, SetWindowLongPtrW,
    GWLP_USERDATA, GWLP_WNDPROC, ICON_BIG, ICON_SMALL, IMAGE_ICON, WM_SETICON, WNDPROC,
};

pub const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

// 按 DPI 缩放像素常量
pub fn px(v: i32, scale: f32) -> i32 {
    (v as f32 * scale).round() as i32
}

// Claude Design 暖米白卡片风配色（#F6F3EC 底色 + #FFFFFF 卡片 + #C96442 陶土橙主色）
pub const BG: u32 = rgb(246, 243, 236);           // #F6F3EC
pub const SIDEBAR: u32 = rgb(239, 236, 228);      // #EFECE4
pub const CARD: u32 = rgb(255, 255, 255);         // #FFFFFF
pub const CARD_ALT: u32 = rgb(249, 247, 243);     // #F9F7F3
pub const CARD_BORDER: u32 = rgb(227, 221, 208);  // #E3DDD0
pub const CARD_SHADOW: u32 = rgb(232, 226, 214);  // soft warm shadow
pub const TEXT: u32 = rgb(28, 25, 23);            // #1C1917
pub const DIM: u32 = rgb(120, 113, 108);          // #78716C
pub const ACCENT: u32 = rgb(201, 100, 66);        // #C96442
pub const ACCENT_HOVER: u32 = rgb(177, 82, 51);   // #B15233
pub const ACCENT_SOFT: u32 = rgb(249, 236, 231);  // #F9ECE7
pub const ACCENT_TEXT: u32 = rgb(255, 255, 255);
pub const BTN2: u32 = rgb(255, 255, 255);
pub const BTN2_BORDER: u32 = rgb(207, 198, 180);  // #CFC6B4
pub const BTN2_TEXT: u32 = rgb(28, 25, 23);       // #1C1917
pub const HOVER: u32 = rgb(239, 236, 228);        // #EFECE4
pub const OK: u32 = rgb(21, 128, 61);             // #15803D
pub const WARN: u32 = rgb(180, 83, 9);            // #B45309
pub const DANGER: u32 = rgb(185, 28, 28);         // #B91C1C
pub const DANGER_HOVER: u32 = rgb(153, 27, 27);   // #991B1B
pub const DANGER_SOFT: u32 = rgb(254, 242, 242);  // #FEF2F2
pub const TERM_BG: u32 = rgb(31, 30, 28);         // #1F1E1C
pub const TERM_INK: u32 = rgb(234, 230, 223);     // #EAE6DF

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;

pub fn apply_round_corners(hwnd: HWND) {
    unsafe {
        let pref: u32 = DWMWCP_ROUND;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const _,
            4,
        );
    }
}

pub struct Fonts {
    pub title: HFONT,
    pub body: HFONT,
    pub bold: HFONT,
    pub small: HFONT,
}
impl Fonts {
    pub fn new(scale: f32) -> Fonts {
        unsafe {
            let face: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
            let mk = |h: i32, w: i32| {
                CreateFontW(
                    px(h, scale), 0, 0, 0, w, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH, face.as_ptr(),
                )
            };
            Fonts { title: mk(-18, 700), body: mk(-15, 400), bold: mk(-15, 600), small: mk(-13, 400) }
        }
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.title as *mut _);
            DeleteObject(self.body as *mut _);
            DeleteObject(self.bold as *mut _);
            DeleteObject(self.small as *mut _);
        }
    }
}

// 任意字号字体（调用方负责 DeleteObject）
pub unsafe fn font(size: i32, scale: f32, weight: i32) -> HFONT {
    font_face("Microsoft YaHei UI", size, scale, weight)
}

// 指定字体族的字体（调用方负责 DeleteObject）
pub unsafe fn font_face(face: &str, size: i32, scale: f32, weight: i32) -> HFONT {
    let face: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
    CreateFontW(
        px(size, scale), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH, face.as_ptr(),
    )
}

pub fn round_panel(hdc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen_color = border.unwrap_or(fill);
        let pen = winapi::um::wingdi::CreatePen(winapi::um::wingdi::PS_SOLID as i32, 1, pen_color);
        let ob = SelectObject(hdc, brush as *mut _);
        let op = SelectObject(hdc, pen as *mut _);
        RoundRect(hdc, r.left, r.top, r.right, r.bottom, rad, rad);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        DeleteObject(brush as *mut _);
        DeleteObject(pen as *mut _);
    }
}

pub fn draw_text(hdc: HDC, s: &str, r: &RECT, color: u32, font: HFONT, center: bool) {
    let align = if center {
        winapi::um::winuser::DT_CENTER
    } else {
        winapi::um::winuser::DT_LEFT
    };
    draw_text_align(hdc, s, r, color, font, align);
}

pub fn draw_text_right(hdc: HDC, s: &str, r: &RECT, color: u32, font: HFONT) {
    draw_text_align(hdc, s, r, color, font, winapi::um::winuser::DT_RIGHT);
}

fn draw_text_align(hdc: HDC, s: &str, r: &RECT, color: u32, font: HFONT, align: u32) {
    unsafe {
        let of = SelectObject(hdc, font as *mut _);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, color);
        let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let mut rr = *r;
        let flags = align
            | winapi::um::winuser::DT_SINGLELINE
            | winapi::um::winuser::DT_VCENTER
            | winapi::um::winuser::DT_END_ELLIPSIS;
        winapi::um::winuser::DrawTextW(hdc, wide.as_ptr(), -1, &mut rr, flags);
        SelectObject(hdc, of);
    }
}

pub fn in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

// 卡片下一层柔和阴影：比卡片略大、向下偏移的单色圆角，模拟 0 4px 24px rgba(0,0,0,.06)
pub fn card_shadow(hdc: HDC, r: &RECT, rad: i32) {
    let s = RECT { left: r.left - 1, top: r.top + 1, right: r.right + 1, bottom: r.bottom + 3 };
    round_panel(hdc, &s, rad + 2, CARD_SHADOW, None);
}

pub const fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

/// 裁掉 Win32 Edit 控件自带客户区边线，露出卡片白底
pub fn trim_edit_border(h: HWND, w: i32, hgt: i32) {
    unsafe {
        let rgn = winapi::um::wingdi::CreateRectRgn(2, 2, (w - 2).max(2), (hgt - 2).max(2));
        winapi::um::winuser::SetWindowRgn(h, rgn, 1);
    }
}

/// 矢量绘制圆点（替代易缺字的 Unicode 圆点）
pub fn draw_dot(hdc: HDC, cx: i32, cy: i32, radius: i32, color: u32) {
    unsafe {
        let br = CreateSolidBrush(color);
        let pen = winapi::um::wingdi::CreatePen(winapi::um::wingdi::PS_SOLID as i32, 1, color);
        let ob = SelectObject(hdc, br as *mut _);
        let op = SelectObject(hdc, pen as *mut _);
        winapi::um::wingdi::Ellipse(hdc, cx - radius, cy - radius, cx + radius, cy + radius);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        DeleteObject(br as *mut _);
        DeleteObject(pen as *mut _);
    }
}

/// 矢量绘制实心方块（用于“停止”图标）
pub fn draw_square(hdc: HDC, cx: i32, cy: i32, half: i32, color: u32) {
    unsafe {
        let br = CreateSolidBrush(color);
        let r = rect(cx - half, cy - half, cx + half, cy + half);
        winapi::um::winuser::FillRect(hdc, &r, br);
        DeleteObject(br as *mut _);
    }
}

/// 矢量绘制暂停双竖条
pub fn draw_pause_bars(hdc: HDC, cx: i32, cy: i32, half_h: i32, color: u32) {
    unsafe {
        let br = CreateSolidBrush(color);
        let r1 = rect(cx - 4, cy - half_h, cx - 1, cy + half_h);
        let r2 = rect(cx + 1, cy - half_h, cx + 4, cy + half_h);
        winapi::um::winuser::FillRect(hdc, &r1, br);
        winapi::um::winuser::FillRect(hdc, &r2, br);
        DeleteObject(br as *mut _);
    }
}

/// 矢量绘制对勾（替代 GDI Microsoft YaHei 易渲染成竖线的 ✓）
pub fn draw_check(hdc: HDC, cx: i32, cy: i32, size: i32, color: u32, thickness: i32) {
    unsafe {
        let pen = winapi::um::wingdi::CreatePen(winapi::um::wingdi::PS_SOLID as i32, thickness.max(1), color);
        let op = SelectObject(hdc, pen as *mut _);
        winapi::um::wingdi::MoveToEx(hdc, cx - size, cy, std::ptr::null_mut());
        winapi::um::wingdi::LineTo(hdc, cx - size / 4, cy + size * 3 / 4);
        winapi::um::wingdi::LineTo(hdc, cx + size, cy - size * 3 / 4);
        SelectObject(hdc, op);
        DeleteObject(pen as *mut _);
    }
}

/// 矢量绘制关闭叉号 ×
pub fn draw_close_x(hdc: HDC, cx: i32, cy: i32, half: i32, color: u32) {
    unsafe {
        let pen = winapi::um::wingdi::CreatePen(winapi::um::wingdi::PS_SOLID as i32, 1, color);
        let op = SelectObject(hdc, pen as *mut _);
        winapi::um::wingdi::MoveToEx(hdc, cx - half, cy - half, std::ptr::null_mut());
        winapi::um::wingdi::LineTo(hdc, cx + half + 1, cy + half + 1);
        winapi::um::wingdi::MoveToEx(hdc, cx + half, cy - half, std::ptr::null_mut());
        winapi::um::wingdi::LineTo(hdc, cx - half - 1, cy + half + 1);
        SelectObject(hdc, op);
        DeleteObject(pen as *mut _);
    }
}

/// 矢量绘制水平细分隔线
pub fn draw_hline(hdc: HDC, x0: i32, x1: i32, y: i32, color: u32) {
    unsafe {
        let pen = winapi::um::wingdi::CreatePen(winapi::um::wingdi::PS_SOLID as i32, 1, color);
        let op = SelectObject(hdc, pen as *mut _);
        winapi::um::wingdi::MoveToEx(hdc, x0, y, std::ptr::null_mut());
        winapi::um::wingdi::LineTo(hdc, x1, y);
        SelectObject(hdc, op);
        DeleteObject(pen as *mut _);
    }
}

/// 矢量绘制圆角复选框（绝不使用 Unicode ✓）
pub fn draw_checkbox(hdc: HDC, box_r: &RECT, checked: bool, hovered: bool, scale: f32) {
    let rad = px(4, scale);
    let (fill, border) = if checked {
        (if hovered { ACCENT_HOVER } else { ACCENT }, if hovered { ACCENT_HOVER } else { ACCENT })
    } else {
        (if hovered { HOVER } else { CARD }, if hovered { ACCENT } else { BTN2_BORDER })
    };
    round_panel(hdc, box_r, rad, fill, Some(border));
    if checked {
        let cx = (box_r.left + box_r.right) / 2;
        let cy = (box_r.top + box_r.bottom) / 2;
        let sz = px(4, scale).max(3);
        draw_check(hdc, cx, cy, sz, ACCENT_TEXT, px(2, scale).max(2));
    }
}

/// 矢量绘制胶囊开关（Toggle Switch）
pub fn draw_switch(hdc: HDC, r: &RECT, on: bool, scale: f32) {
    let h = r.bottom - r.top;
    let fill = if on { ACCENT } else { BTN2_BORDER };
    round_panel(hdc, r, h, fill, None);
    let pad = px(3, scale).max(2);
    let rad = (h / 2 - pad).max(4);
    let cx = if on { r.right - pad - rad } else { r.left + pad + rad };
    let cy = (r.top + r.bottom) / 2;
    draw_dot(hdc, cx, cy, rad, CARD);
}

#[derive(Clone, Copy)]
pub struct Layout {
    pub title: RECT,
    pub close: RECT,
    pub btn_menu: RECT,
    pub pill: RECT,
    pub btn_memory: RECT,
    pub src_card: RECT,
    pub src_edit: RECT,
    pub out_card: RECT,
    pub out_edit: RECT,
    pub btn_remove: RECT,
    pub btn_translate: RECT,
    pub btn_copy: RECT,
}

pub fn layout(w: i32, h: i32, scale: f32) -> Layout {
    let p = px(16, scale);
    let s = |v: i32| px(v, scale);
    let gap = s(8);
    let bh = s(34);
    let btn_top = (h - p - bh).max(s(324));
    let btn_bot = btn_top + bh;
    let out_bot = btn_top - s(10);
    let bw_rem = s(102);
    let rem_avail = (w - p * 2 - bw_rem - gap * 2).max(s(120));
    let bw_tr = rem_avail / 2;
    let x_tr = p + bw_rem + gap;
    let x_cp = x_tr + bw_tr + gap;
    Layout {
        title: rect(p, s(12), w - p, s(40)),
        close: rect(w - s(40), s(12), w - s(16), s(36)),
        btn_menu: rect(w - s(72), s(12), w - s(48), s(36)),
        pill: rect(s(86), s(46), s(242), s(74)),
        btn_memory: rect(w - p - s(108), s(46), w - p, s(74)),
        src_card: rect(p, s(84), w - p, s(172)),
        src_edit: rect(p + s(10), s(108), w - p - s(10), s(164)),
        out_card: rect(p, s(180), w - p, out_bot),
        out_edit: rect(p + s(10), s(206), w - p - s(10), out_bot - s(8)),
        btn_remove: rect(p, btn_top, p + bw_rem, btn_bot),
        btn_translate: rect(x_tr, btn_top, x_tr + bw_tr, btn_bot),
        btn_copy: rect(x_cp, btn_top, w - p, btn_bot),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Close,
    Menu,
    Pill,
    OpenMemory,
    RemoveMemory,
    Translate,
    Copy,
}

pub fn hit_test(l: &Layout, x: i32, y: i32) -> Option<Hit> {
    if in_rect(&l.close, x, y) {
        Some(Hit::Close)
    } else if in_rect(&l.btn_menu, x, y) {
        Some(Hit::Menu)
    } else if in_rect(&l.pill, x, y) {
        Some(Hit::Pill)
    } else if in_rect(&l.btn_memory, x, y) {
        Some(Hit::OpenMemory)
    } else if in_rect(&l.btn_remove, x, y) {
        Some(Hit::RemoveMemory)
    } else if in_rect(&l.btn_translate, x, y) {
        Some(Hit::Translate)
    } else if in_rect(&l.btn_copy, x, y) {
        Some(Hit::Copy)
    } else {
        None
    }
}

// ---- 子类化钩子：把捕获闭包挂到 GWLP_USERDATA ----
pub type Hook = dyn FnMut(HWND, UINT, WPARAM, LPARAM) -> LRESULT;

pub unsafe extern "system" fn trampoline(
    hwnd: HWND,
    msg: UINT,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Box<Hook>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    (*ptr)(hwnd, msg, w, l)
}

pub unsafe fn install_hook(hwnd: HWND, hook: Box<Hook>) -> isize {
    let orig = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(hook)) as isize);
    SetWindowLongPtrW(hwnd, GWLP_WNDPROC, trampoline as *const () as isize);
    orig
}

pub unsafe fn call_orig(orig: isize, hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM) -> LRESULT {
    CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(orig), hwnd, msg, w, l)
}

pub fn white_brush() -> HBRUSH {
    unsafe { CreateSolidBrush(CARD) }
}

pub fn bg_brush() -> HBRUSH {
    unsafe { CreateSolidBrush(BG) }
}

pub fn stock_null_brush() -> HBRUSH {
    unsafe { GetStockObject(winapi::um::wingdi::NULL_BRUSH as i32) as HBRUSH }
}

// 离屏绘制后一次 BitBlt，避免 FillRect+逐笔上屏造成的闪烁
pub unsafe fn double_buffer(hdc: HDC, w: i32, h: i32, draw: impl FnOnce(HDC)) {
    let mdc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let ob = SelectObject(mdc, bmp as *mut _);
    draw(mdc);
    BitBlt(hdc, 0, 0, w, h, mdc, 0, 0, SRCCOPY);
    SelectObject(mdc, ob);
    DeleteObject(bmp as *mut _);
    DeleteDC(mdc);
}

pub fn load_embed_icon(size: i32) -> HICON {
    unsafe {
        LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            1 as *const u16,
            IMAGE_ICON,
            size,
            size,
            0,
        ) as HICON
    }
}

// 任务栏/标题栏图标：显式 WM_SETICON，不依赖 nwg 的图标句柄
pub unsafe fn force_window_icons(hwnd: HWND) {
    let small = load_embed_icon(16);
    let big = load_embed_icon(32);
    if !small.is_null() {
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, small as LPARAM);
    }
    if !big.is_null() {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big as LPARAM);
    }
}

// 托盘图标：统一用 uID=1 自行注册与重建（避免与 nwg uID=0 及 NIF_GUID 冲突，
// 同时保持默认版本 0 以便 nwg 的 NWG_TRAY 正常分发 WM_LBUTTONUP / WM_RBUTTONUP）。
pub const NWG_TRAY_MSG: UINT = 0x0400 + 102;
const TRAY_UID: UINT = 1;

/// 旧版遗留的固定 GUID（仅在清理时顺带删除）
const TRAY_GUID: winapi::shared::guiddef::GUID = winapi::shared::guiddef::GUID {
    Data1: 0x7A3C91E4,
    Data2: 0x5B2D,
    Data3: 0x4F88,
    Data4: [0x9C, 0x21, 0x6D, 0x4E, 0x83, 0x0A, 0x15, 0xB7],
};

fn tray_tip(dst: &mut [u16; 128], tip: &str) {
    for (i, c) in tip.encode_utf16().take(127).enumerate() {
        dst[i] = c;
    }
}

pub fn log_tray(msg: &str) {
    let base = std::env::var("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join("RR");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("tray.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

/// 退出前移除托盘图标，避免留下幽灵图标
pub unsafe fn tray_remove(hwnd: HWND) {
    for uid in [0u32, TRAY_UID] {
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = uid;
        Shell_NotifyIconW(NIM_DELETE, &mut data);
    }
    let mut g: NOTIFYICONDATAW = std::mem::zeroed();
    g.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    g.hWnd = hwnd;
    g.uFlags = NIF_GUID;
    g.guidItem = TRAY_GUID;
    Shell_NotifyIconW(NIM_DELETE, &mut g);
}

/// 注册或重建托盘图标（uID=1 + 嵌入 16px ico）；返回 Shell_NotifyIconW(NIM_ADD) 是否成功
pub unsafe fn tray_recreate(hwnd: HWND, tip: &str) -> bool {
    let mut icon = load_embed_icon(16);
    if icon.is_null() {
        icon = winapi::um::winuser::LoadIconW(std::ptr::null_mut(), 32512 as *const u16);
    }
    if icon.is_null() {
        log_tray("tray_recreate: icon is null");
        return false;
    }

    let mut del: NOTIFYICONDATAW = std::mem::zeroed();
    del.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    del.hWnd = hwnd;
    del.uID = TRAY_UID;
    Shell_NotifyIconW(NIM_DELETE, &mut del);

    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_UID;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = NWG_TRAY_MSG;
    data.hIcon = icon;
    tray_tip(&mut data.szTip, tip);
    let ok = Shell_NotifyIconW(NIM_ADD, &mut data) != 0;
    let err = winapi::um::errhandlingapi::GetLastError();
    log_tray(&format!("tray_recreate(uid={TRAY_UID}): ok={ok} last_err={err:#x} hwnd={:?}", hwnd));
    ok
}

// 供 main 使用的消息常量 re-export
pub use winapi::um::winuser::{
    WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSELEAVE, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SIZE, WM_SETCURSOR, HTCAPTION,
    HTCLIENT,
};
pub type Msg = UINT;
pub type Wp = WPARAM;
pub type Lp = LPARAM;
pub type Lr = LRESULT;
pub type Dw = DWORD;