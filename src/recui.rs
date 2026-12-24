// 统一 Claude Design 风格的录屏与设置界面：
// 1) 区域/全屏选择浮层（窗口自动吸附、拖拽框选、一键全屏、清晰中文标签悬浮条、纯矢量图标）
// 2) 录制中悬浮控制条 + 选区边界框（启用 WDA_EXCLUDEFROMCAPTURE，绝不被录进成片）
// 3) 整合「设置与快捷键」单页窗口（划词/截图/录屏热键、自启动、划词记忆库 + 录屏全部参数）

use crate::{
    capture,
    config::Config,
    glass,
    recorder::{self, RecHandle, RecRegion},
};
use image::RgbaImage;
use native_windows_gui as nwg;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use winapi::shared::minwindef::{FALSE, LPARAM, LRESULT, TRUE, UINT, WPARAM};
use winapi::shared::windef::{HBITMAP, HDC, HWND, POINT, RECT};
use winapi::um::commdlg::{GetOpenFileNameW, OPENFILENAMEW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST};
use winapi::um::wingdi::{
    BitBlt, CreateCompatibleDC, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject,
    GetStockObject, Rectangle, SelectObject, NULL_BRUSH, PS_SOLID, SRCCOPY,
};
use winapi::um::winuser::{
    BeginPaint, EndPaint, FillRect, GetClientRect, GetCursorPos, GetMonitorInfoW, InvalidateRect,
    KillTimer, LoadCursorW, MonitorFromPoint, MoveWindow, ReleaseCapture, ScreenToClient,
    SendMessageW, SetCapture, SetCursor, SetForegroundWindow, SetLayeredWindowAttributes,
    SetTimer, SetWindowLongW, SetWindowPos, ShowWindow, TrackMouseEvent, GWL_STYLE, HWND_TOPMOST,
    IDC_CROSS, IDC_HAND, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZEWE, IDC_SIZENWSE,
    LWA_COLORKEY, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
    VK_RETURN, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_SETFONT, WM_SETTEXT, WM_TIMER,
    WS_BORDER, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::Win32::Foundation::HWND as WinHwnd;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};

const TIMER_HUD_POLL: usize = 9201;

fn exclude_from_capture(hwnd: HWND) {
    unsafe {
        let _ = SetWindowDisplayAffinity(WinHwnd(hwnd as *mut _), WDA_EXCLUDEFROMCAPTURE);
    }
}

fn monitor_rect_under_cursor() -> RECT {
    unsafe {
        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            mi.rcMonitor
        } else {
            capture::virtual_screen_rect()
        }
    }
}

fn open_explorer_select(path: &PathBuf) {
    let arg = format!("/select,\"{}\"", path.display());
    let _ = std::process::Command::new("explorer.exe").arg(arg).spawn();
}

fn show_error_box(hwnd: HWND, title: &str, msg: &str) {
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let m: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        winapi::um::winuser::MessageBoxW(
            hwnd,
            m.as_ptr(),
            t.as_ptr(),
            winapi::um::winuser::MB_OK
                | winapi::um::winuser::MB_ICONERROR
                | winapi::um::winuser::MB_TOPMOST,
        );
    }
}

fn set_edit_text(hwnd: HWND, s: &str) {
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        SendMessageW(hwnd, WM_SETTEXT, 0, wide.as_ptr() as LPARAM);
    }
}

fn get_edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = winapi::um::winuser::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = winapi::um::winuser::GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn browse_exe_dialog(owner: HWND) -> Option<String> {
    unsafe {
        let mut file_buf = [0u16; 1024];
        let filter: Vec<u16> = "可执行文件 (*.exe)\0*.exe\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "选择外部录屏程序 (如 ffmpeg.exe)\0".encode_utf16().collect();
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
        if GetOpenFileNameW(&mut ofn) != 0 {
            let len = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            Some(String::from_utf16_lossy(&file_buf[..len]))
        } else {
            None
        }
    }
}

fn browse_folder_dialog(owner: HWND) -> Option<String> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dlg.GetOptions().ok()?;
        let _ = dlg.SetOptions(opts | FOS_PICKFOLDERS);
        if dlg.Show(Some(WinHwnd(owner as *mut _))).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pw.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(pw.0 as *const _));
        s
    }
}

fn quality_label(q: &str) -> &'static str {
    match q {
        "ultra" => "原画",
        "high" => "超清",
        "medium" => "高清",
        "low" => "流畅",
        _ => "超清",
    }
}

fn scale_label(s: &str) -> &'static str {
    match s {
        "1080p" => "1080p",
        "720p" => "720p",
        _ => "原尺寸",
    }
}

fn audio_label(a: &str) -> &'static str {
    match a {
        "system" => "系统声",
        "mic" => "麦克风",
        "both" => "系统+麦",
        "none" => "静音",
        _ => "系统声",
    }
}

fn engine_short_label(e: &str) -> &'static str {
    if e.eq_ignore_ascii_case("external") {
        "外部引擎"
    } else {
        "内置引擎"
    }
}

/// 统一绘制次级/分段按钮（Claude Design 风格）
fn draw_seg_btn(
    hdc: HDC,
    r: &RECT,
    label: &str,
    selected: bool,
    hovered: bool,
    font: winapi::shared::windef::HFONT,
    scale: f32,
) {
    let rad = glass::px(7, scale);
    let (fill, border, tc) = if selected {
        (glass::ACCENT_SOFT, glass::ACCENT, glass::ACCENT)
    } else if hovered {
        (glass::HOVER, glass::BTN2_BORDER, glass::TEXT)
    } else {
        (glass::CARD, glass::CARD_BORDER, glass::BTN2_TEXT)
    };
    glass::round_panel(hdc, r, rad, fill, Some(border));
    glass::draw_text(hdc, label, r, tc, font, true);
}

// ============================================================================
// 1. 选区浮层（拖拽选区 / 点击吸附窗口 / 一键全屏 / 清晰中文标签悬浮条）
// ============================================================================

struct GdiSnap {
    dc: HDC,
    bmp: HBITMAP,
}
impl GdiSnap {
    fn empty() -> Self {
        Self {
            dc: std::ptr::null_mut(),
            bmp: std::ptr::null_mut(),
        }
    }
    unsafe fn set(&mut self, img: &RgbaImage) {
        self.clear();
        let bmp = capture::rgba_to_hbitmap(img);
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        SelectObject(dc, bmp as *mut _);
        self.dc = dc;
        self.bmp = bmp;
    }
    unsafe fn clear(&mut self) {
        if !self.dc.is_null() {
            DeleteDC(self.dc);
            self.dc = std::ptr::null_mut();
        }
        if !self.bmp.is_null() {
            DeleteObject(self.bmp as *mut _);
            self.bmp = std::ptr::null_mut();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SPhase {
    Selecting,
    Selected,
}

#[derive(Clone, Copy)]
enum SDrag {
    Select { start: POINT, cur: POINT },
    Move { start: POINT, orig: RECT },
    Resize { handle: usize, start: POINT, orig: RECT },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarHit {
    Fullscreen,
    Fps,
    Quality,
    Scale,
    Audio,
    Cursor,
    Engine,
    Settings,
    Start,
    Cancel,
}

struct SelectState {
    active: bool,
    vw: i32,
    vh: i32,
    vx: i32,
    vy: i32,
    base: GdiSnap,
    dim: GdiSnap,
    phase: SPhase,
    hover: Option<RECT>,
    sel: Option<RECT>,
    drag: Option<SDrag>,
    bar_hover: Option<BarHit>,
    bar_press: Option<BarHit>,
    cfg: Config,
}

fn norm_rect(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

fn clamp_rect_to(r: &RECT, w: i32, h: i32) -> RECT {
    let mut r = *r;
    let rw = (r.right - r.left).min(w);
    let rh = (r.bottom - r.top).min(h);
    if r.left < 0 {
        r.left = 0;
        r.right = rw;
    }
    if r.top < 0 {
        r.top = 0;
        r.bottom = rh;
    }
    if r.right > w {
        r.right = w;
        r.left = (w - rw).max(0);
    }
    if r.bottom > h {
        r.bottom = h;
        r.top = (h - rh).max(0);
    }
    r
}

fn make_dim_image(src: &RgbaImage) -> RgbaImage {
    let mut out = src.clone();
    for px in out.as_mut().chunks_exact_mut(4) {
        px[0] = (px[0] as u16 * 12 / 25) as u8;
        px[1] = (px[1] as u16 * 12 / 25) as u8;
        px[2] = (px[2] as u16 * 12 / 25) as u8;
    }
    out
}

fn handle_points(r: &RECT) -> [POINT; 8] {
    let mx = (r.left + r.right) / 2;
    let my = (r.top + r.bottom) / 2;
    [
        POINT { x: r.left, y: r.top },
        POINT { x: mx, y: r.top },
        POINT { x: r.right, y: r.top },
        POINT { x: r.right, y: my },
        POINT { x: r.right, y: r.bottom },
        POINT { x: mx, y: r.bottom },
        POINT { x: r.left, y: r.bottom },
        POINT { x: r.left, y: my },
    ]
}

fn handle_hit(r: &RECT, x: i32, y: i32, scale: f32) -> Option<usize> {
    let tol = glass::px(7, scale);
    for (i, p) in handle_points(r).iter().enumerate() {
        if (x - p.x).abs() <= tol && (y - p.y).abs() <= tol {
            return Some(i);
        }
    }
    None
}

fn handle_cursor(idx: usize) -> *const u16 {
    match idx {
        0 | 4 => IDC_SIZENWSE,
        2 | 6 => IDC_SIZENESW,
        1 | 5 => IDC_SIZENS,
        _ => IDC_SIZEWE,
    }
}

fn apply_resize(orig: RECT, hi: usize, dx: i32, dy: i32, w: i32, h: i32) -> RECT {
    let mut r = orig;
    if matches!(hi, 0 | 6 | 7) {
        r.left = (orig.left + dx).clamp(0, orig.right - 16);
    }
    if matches!(hi, 2 | 3 | 4) {
        r.right = (orig.right + dx).clamp(orig.left + 16, w);
    }
    if matches!(hi, 0 | 1 | 2) {
        r.top = (orig.top + dy).clamp(0, orig.bottom - 16);
    }
    if matches!(hi, 4 | 5 | 6) {
        r.bottom = (orig.bottom + dy).clamp(orig.top + 16, h);
    }
    r
}

/// 选区下方清晰标注的 Claude Design 工具条
fn bar_layout(s: &SelectState, scale: f32) -> Option<(RECT, Vec<(BarHit, RECT, String)>)> {
    let sp = |v: i32| glass::px(v, scale);
    let sel = s.sel?;
    let items: Vec<(BarHit, i32, String)> = vec![
        (BarHit::Fullscreen, sp(56), "全屏".into()),
        (BarHit::Fps, sp(76), format!("{} fps", s.cfg.rec_fps)),
        (BarHit::Quality, sp(60), quality_label(&s.cfg.rec_quality).into()),
        (BarHit::Scale, sp(68), scale_label(&s.cfg.rec_scale).into()),
        (BarHit::Audio, sp(72), audio_label(&s.cfg.rec_audio).into()),
        (BarHit::Cursor, sp(78), "鼠标".into()),
        (BarHit::Engine, sp(78), engine_short_label(&s.cfg.rec_engine).into()),
        (BarHit::Settings, sp(54), "设置".into()),
        (BarHit::Start, sp(104), "开始录制".into()),
        (BarHit::Cancel, sp(54), "取消".into()),
    ];
    let gap = sp(6);
    let pad = sp(8);
    let bh = sp(34);
    let total_w: i32 = pad * 2
        + items.iter().map(|x| x.1).sum::<i32>()
        + gap * (items.len().saturating_sub(1) as i32);
    let bar_h = bh + pad * 2;
    let margin = sp(10);

    let mut bx = sel.right - total_w;
    if bx < margin {
        bx = sel.left.max(margin);
    }
    if bx + total_w > s.vw - margin {
        bx = (s.vw - total_w - margin).max(margin);
    }
    let by = if sel.bottom + margin + bar_h <= s.vh {
        sel.bottom + margin
    } else if sel.top - margin - bar_h >= 0 {
        sel.top - margin - bar_h
    } else {
        (sel.bottom - bar_h - margin).max(margin)
    };
    let bar_r = glass::rect(bx, by, bx + total_w, by + bar_h);
    let mut x = bx + pad;
    let y0 = by + pad;
    let y1 = y0 + bh;
    let mut rects = Vec::with_capacity(items.len());
    for (hit, w, txt) in items {
        rects.push((hit, glass::rect(x, y0, x + w, y1), txt));
        x += w + gap;
    }
    Some((bar_r, rects))
}

/// Selecting 阶段顶部居中的操作提示条（清晰中文按钮，无易缺字图标）
fn top_hint_layout(s: &SelectState, scale: f32) -> (RECT, RECT, RECT, RECT) {
    let sp = |v: i32| glass::px(v, scale);
    let mr = monitor_rect_under_cursor();
    let cx = ((mr.left + mr.right) / 2) - s.vx;
    let top = (mr.top - s.vy) + sp(20);
    let tw = sp(462);
    let th = sp(44);
    let box_r = glass::rect(cx - tw / 2, top, cx + tw / 2, top + th);
    let btn_close = glass::rect(
        box_r.right - sp(58),
        box_r.top + sp(7),
        box_r.right - sp(8),
        box_r.bottom - sp(7),
    );
    let btn_cfg = glass::rect(
        btn_close.left - sp(56),
        box_r.top + sp(7),
        btn_close.left - sp(6),
        box_r.bottom - sp(7),
    );
    let btn_fs = glass::rect(
        btn_cfg.left - sp(90),
        box_r.top + sp(7),
        btn_cfg.left - sp(6),
        box_r.bottom - sp(7),
    );
    (box_r, btn_fs, btn_cfg, btn_close)
}

// ============================================================================
// 2. 录制中悬浮 HUD + 选区边框（均设 WDA_EXCLUDEFROMCAPTURE）
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum HudHit {
    Pause,
    Stop,
}

struct HudState {
    handle: Option<RecHandle>,
    hover: Option<HudHit>,
    press: Option<HudHit>,
    open_after: bool,
}

fn hud_rects(w: i32, h: i32, supports_pause: bool, scale: f32) -> (RECT, RECT, RECT) {
    let sp = |v: i32| glass::px(v, scale);
    let stop_r = glass::rect(w - sp(78), sp(6), w - sp(8), h - sp(6));
    let pause_r = if supports_pause {
        glass::rect(stop_r.left - sp(72), sp(6), stop_r.left - sp(6), h - sp(6))
    } else {
        glass::rect(stop_r.left, sp(6), stop_r.left, sp(6))
    };
    let info_r = glass::rect(sp(12), sp(4), pause_r.left - sp(6), h - sp(4));
    (info_r, pause_r, stop_r)
}

// ============================================================================
// 3. 统一「设置与快捷键」单页（Claude Design 暖米白双卡片）
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum CfgBtn {
    Close,
    HkTransEdit,
    HkTransDefault,
    HkSnipEdit,
    HkRecEdit,
    HkShowEdit,
    HkShowClear,
    HkSettingsEdit,
    HkSettingsClear,
    ToggleAutostart,
    ToggleMemory,
    OpenMemMd,
    OpenMemDir,
    EngineBuiltin,
    EngineExternal,
    BrowseExe,
    Fps24,
    Fps30,
    Fps60,
    QualUltra,
    QualHigh,
    QualMedium,
    QualLow,
    ScaleNative,
    Scale1080,
    Scale720,
    AudioSystem,
    AudioMic,
    AudioBoth,
    AudioNone,
    ToggleCursor,
    ToggleOpenAfter,
    BrowseDir,
    OpenDir,
    Cancel,
    Save,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTarget {
    Translate,
    Snip,
    Record,
    ShowMain,
    OpenSettings,
}

struct SettingsState {
    draft: Config,
    autostart: bool,
    hover: Option<CfgBtn>,
    press: Option<CfgBtn>,
}

struct SettingsControls {
    ext_path_edit: HWND,
    ext_args_edit: HWND,
    dir_edit: HWND,
}

/// 统一设置窗尺寸常量（逻辑像素）
const CFG_W: i32 = 596;
const CFG_H: i32 = 696;

fn settings_hit_rects(w: i32, scale: f32) -> Vec<(CfgBtn, RECT, String)> {
    let sp = |v: i32| glass::px(v, scale);
    let pad = sp(18);
    let inner_l = pad + sp(16);
    let inner_r = w - pad - sp(16);
    let ctrl_l = inner_l + sp(96);
    let cw = inner_r - ctrl_l;
    let bh = sp(26);
    let mut out = Vec::new();

    out.push((
        CfgBtn::Close,
        glass::rect(w - sp(44), sp(10), w - sp(16), sp(36)),
        String::new(),
    ));

    // ---- Card 1: 快捷键与常规 (y=44..278) ----
    out.push((CfgBtn::ToggleAutostart, glass::rect(inner_r - sp(44), sp(50), inner_r, sp(68)), String::new()));

    let r1 = sp(76);
    out.push((CfgBtn::HkTransDefault, glass::rect(inner_r - sp(56), r1, inner_r, r1 + bh), "默认".into()));
    out.push((CfgBtn::HkTransEdit, glass::rect(inner_r - sp(118), r1, inner_r - sp(62), r1 + bh), "修改".into()));

    let r2 = sp(108);
    out.push((CfgBtn::HkSnipEdit, glass::rect(inner_r - sp(56), r2, inner_r, r2 + bh), "修改".into()));

    let r3 = sp(140);
    out.push((CfgBtn::HkRecEdit, glass::rect(inner_r - sp(56), r3, inner_r, r3 + bh), "修改".into()));

    let r4 = sp(172);
    out.push((CfgBtn::HkShowClear, glass::rect(inner_r - sp(56), r4, inner_r, r4 + bh), "清空".into()));
    out.push((CfgBtn::HkShowEdit, glass::rect(inner_r - sp(118), r4, inner_r - sp(62), r4 + bh), "修改".into()));

    let r5 = sp(204);
    out.push((CfgBtn::HkSettingsClear, glass::rect(inner_r - sp(56), r5, inner_r, r5 + bh), "清空".into()));
    out.push((CfgBtn::HkSettingsEdit, glass::rect(inner_r - sp(118), r5, inner_r - sp(62), r5 + bh), "修改".into()));

    let r6 = sp(242);
    out.push((CfgBtn::ToggleMemory, glass::rect(ctrl_l, r6 + sp(2), ctrl_l + sp(46), r6 + sp(24)), String::new()));
    out.push((CfgBtn::OpenMemDir, glass::rect(inner_r - sp(56), r6, inner_r, r6 + bh), "目录".into()));
    out.push((CfgBtn::OpenMemMd, glass::rect(inner_r - sp(128), r6, inner_r - sp(62), r6 + bh), "打开文档".into()));

    // ---- Card 2: 录屏参数 (y=288..636) ----
    let y_eng = sp(324);
    let ew = (cw - sp(8)) / 2;
    out.push((CfgBtn::EngineBuiltin, glass::rect(ctrl_l, y_eng, ctrl_l + ew, y_eng + bh), "内置原生 (单EXE·2K60)".into()));
    out.push((CfgBtn::EngineExternal, glass::rect(ctrl_l + ew + sp(8), y_eng, inner_r, y_eng + bh), "调用外部 (ffmpeg.exe)".into()));

    let y_ext = sp(358);
    out.push((CfgBtn::BrowseExe, glass::rect(inner_r - sp(62), y_ext, inner_r, y_ext + bh), "浏览…".into()));

    let y_fps = sp(426);
    let fw = sp(82);
    out.push((CfgBtn::Fps24, glass::rect(ctrl_l, y_fps, ctrl_l + fw, y_fps + bh), "24 fps".into()));
    out.push((CfgBtn::Fps30, glass::rect(ctrl_l + fw + sp(8), y_fps, ctrl_l + fw * 2 + sp(8), y_fps + bh), "30 fps".into()));
    out.push((CfgBtn::Fps60, glass::rect(ctrl_l + fw * 2 + sp(16), y_fps, ctrl_l + fw * 3 + sp(16), y_fps + bh), "60 fps".into()));

    let y_qual = sp(460);
    let qw = (cw - sp(18)) / 4;
    out.push((CfgBtn::QualUltra, glass::rect(ctrl_l, y_qual, ctrl_l + qw, y_qual + bh), "原画 24M".into()));
    out.push((CfgBtn::QualHigh, glass::rect(ctrl_l + qw + sp(6), y_qual, ctrl_l + qw * 2 + sp(6), y_qual + bh), "超清 16M".into()));
    out.push((CfgBtn::QualMedium, glass::rect(ctrl_l + (qw + sp(6)) * 2, y_qual, ctrl_l + qw * 3 + sp(12), y_qual + bh), "高清 8M".into()));
    out.push((CfgBtn::QualLow, glass::rect(ctrl_l + (qw + sp(6)) * 3, y_qual, inner_r, y_qual + bh), "流畅 4M".into()));

    let y_sc = sp(494);
    let sw = sp(86);
    out.push((CfgBtn::ScaleNative, glass::rect(ctrl_l, y_sc, ctrl_l + sw, y_sc + bh), "原尺寸".into()));
    out.push((CfgBtn::Scale1080, glass::rect(ctrl_l + sw + sp(8), y_sc, ctrl_l + sw * 2 + sp(8), y_sc + bh), "1080p".into()));
    out.push((CfgBtn::Scale720, glass::rect(ctrl_l + (sw + sp(8)) * 2, y_sc, ctrl_l + sw * 3 + sp(16), y_sc + bh), "720p".into()));

    let y_au = sp(528);
    let aw = (cw - sp(18)) / 4;
    out.push((CfgBtn::AudioSystem, glass::rect(ctrl_l, y_au, ctrl_l + aw, y_au + bh), "系统声音".into()));
    out.push((CfgBtn::AudioMic, glass::rect(ctrl_l + aw + sp(6), y_au, ctrl_l + aw * 2 + sp(6), y_au + bh), "麦克风".into()));
    out.push((CfgBtn::AudioBoth, glass::rect(ctrl_l + (aw + sp(6)) * 2, y_au, ctrl_l + aw * 3 + sp(12), y_au + bh), "系统+麦".into()));
    out.push((CfgBtn::AudioNone, glass::rect(ctrl_l + (aw + sp(6)) * 3, y_au, inner_r, y_au + bh), "静音".into()));

    let y_opt = sp(562);
    let ow = (cw - sp(10)) / 2;
    out.push((CfgBtn::ToggleCursor, glass::rect(ctrl_l, y_opt, ctrl_l + ow, y_opt + bh), "录制鼠标指针".into()));
    out.push((CfgBtn::ToggleOpenAfter, glass::rect(ctrl_l + ow + sp(10), y_opt, inner_r, y_opt + bh), "录完定位文件".into()));

    let y_dir = sp(596);
    out.push((CfgBtn::OpenDir, glass::rect(inner_r - sp(56), y_dir, inner_r, y_dir + bh), "打开".into()));
    out.push((CfgBtn::BrowseDir, glass::rect(inner_r - sp(124), y_dir, inner_r - sp(62), y_dir + bh), "浏览…".into()));

    let y_foot = sp(648);
    let bw = sp(98);
    out.push((CfgBtn::Save, glass::rect(w - pad - bw, y_foot, w - pad, y_foot + sp(34)), "保存设置".into()));
    out.push((CfgBtn::Cancel, glass::rect(w - pad - bw * 2 - sp(10), y_foot, w - pad - bw - sp(10), y_foot + sp(34)), "取消".into()));

    out
}

fn cfg_btn_selected(b: CfgBtn, d: &Config) -> bool {
    match b {
        CfgBtn::EngineBuiltin => !d.rec_engine.eq_ignore_ascii_case("external"),
        CfgBtn::EngineExternal => d.rec_engine.eq_ignore_ascii_case("external"),
        CfgBtn::Fps24 => d.rec_fps == 24,
        CfgBtn::Fps30 => d.rec_fps == 30,
        CfgBtn::Fps60 => d.rec_fps == 60,
        CfgBtn::QualUltra => d.rec_quality == "ultra",
        CfgBtn::QualHigh => d.rec_quality == "high",
        CfgBtn::QualMedium => d.rec_quality == "medium",
        CfgBtn::QualLow => d.rec_quality == "low",
        CfgBtn::ScaleNative => d.rec_scale == "native",
        CfgBtn::Scale1080 => d.rec_scale == "1080p",
        CfgBtn::Scale720 => d.rec_scale == "720p",
        CfgBtn::AudioSystem => d.rec_audio == "system",
        CfgBtn::AudioMic => d.rec_audio == "mic",
        CfgBtn::AudioBoth => d.rec_audio == "both",
        CfgBtn::AudioNone => d.rec_audio == "none",
        CfgBtn::ToggleCursor => d.rec_cursor,
        CfgBtn::ToggleOpenAfter => d.rec_open_after,
        _ => false,
    }
}

pub struct SettingsCallbacks {
    pub on_save_cfg: Rc<dyn Fn(Config, bool)>,
    pub on_edit_hotkey: Rc<dyn Fn(HotkeyTarget)>,
    pub on_clear_hotkey: Rc<dyn Fn(HotkeyTarget)>,
    pub on_reset_translate_hk: Rc<dyn Fn() -> String>,
    pub on_open_memory: Rc<dyn Fn(bool)>,
    pub get_autostart: Rc<dyn Fn() -> bool>,
}

// ============================================================================
// 对外暴露的统一控制器 RecUi
// ============================================================================

#[allow(dead_code)]
pub struct RecUi {
    select_win: nwg::Window,
    select_hwnd: HWND,
    select_state: Rc<RefCell<SelectState>>,
    border_win: nwg::Window,
    border_hwnd: HWND,
    hud_win: nwg::Window,
    hud_hwnd: HWND,
    hud_state: Rc<RefCell<HudState>>,
    cfg_win: nwg::Window,
    cfg_hwnd: HWND,
    cfg_state: Rc<RefCell<SettingsState>>,
    _cfg_edits: [nwg::TextBox; 3],
    _fonts: Rc<glass::Fonts>,
    cfg_ctrls: SettingsControls,
    get_autostart: Rc<dyn Fn() -> bool>,
    start_rec_fn: Rc<dyn Fn(RecRegion, Config)>,
}

impl RecUi {
    pub fn new(scale: f32, icon: &nwg::Icon, cbs: SettingsCallbacks) -> Rc<Self> {
        let fonts = Rc::new(glass::Fonts::new(scale));
        let bg = glass::bg_brush();
        let white = glass::white_brush();
        let hicon = glass::load_embed_icon(24);
        let sp = |v: i32| glass::px(v, scale);

        // ---- Border window (click-through transparent overlay excluded from capture) ----
        let mut border_win = nwg::Window::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::WINDOW)
            .size((100, 100))
            .position((0, 0))
            .title("RRRecBorder")
            .build(&mut border_win)
            .unwrap();
        let border_hwnd = border_win.handle.hwnd().unwrap();
        unsafe {
            SetWindowLongW(border_hwnd, GWL_STYLE, WS_POPUP as i32);
            SetWindowLongW(
                border_hwnd,
                winapi::um::winuser::GWL_EXSTYLE,
                (WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT) as i32,
            );
            SetLayeredWindowAttributes(border_hwnd, glass::rgb(255, 0, 255), 0, LWA_COLORKEY);
            ShowWindow(border_hwnd, SW_HIDE);
        }
        exclude_from_capture(border_hwnd);

        let b_orig = Rc::new(Cell::new(0isize));
        let bo = b_orig.clone();
        let b_hook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
            if msg == glass::WM_ERASEBKGND {
                return 1;
            }
            if msg == glass::WM_PAINT {
                let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                let hdc = unsafe { BeginPaint(h, &mut ps) };
                let mut cr: RECT = unsafe { std::mem::zeroed() };
                unsafe {
                    GetClientRect(h, &mut cr);
                    let key_br = CreateSolidBrush(glass::rgb(255, 0, 255));
                    FillRect(hdc, &cr, key_br);
                    DeleteObject(key_br as *mut _);
                    let pen = CreatePen(PS_SOLID as i32, 2, glass::ACCENT);
                    let old_p = SelectObject(hdc, pen as *mut _);
                    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH as i32));
                    Rectangle(hdc, 0, 0, cr.right, cr.bottom);
                    SelectObject(hdc, old_b);
                    SelectObject(hdc, old_p);
                    DeleteObject(pen as *mut _);
                    EndPaint(h, &mut ps);
                }
                return 0;
            }
            unsafe { glass::call_orig(bo.get(), h, msg, w, l) }
        });
        b_orig.set(unsafe { glass::install_hook(border_hwnd, b_hook) });

        // ---- HUD floating bar (Claude Design dark terminal pill, excluded from capture) ----
        let mut hud_win = nwg::Window::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::WINDOW)
            .size((sp(396), sp(42)))
            .position((200, 20))
            .title("RRRecHud")
            .icon(Some(icon))
            .build(&mut hud_win)
            .unwrap();
        let hud_hwnd = hud_win.handle.hwnd().unwrap();
        unsafe {
            SetWindowLongW(hud_hwnd, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN) as i32);
            SetWindowLongW(
                hud_hwnd,
                winapi::um::winuser::GWL_EXSTYLE,
                (WS_EX_TOPMOST | WS_EX_TOOLWINDOW) as i32,
            );
            SetWindowPos(
                hud_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | 0x0002 | 0x0001 | SWP_NOACTIVATE,
            );
            ShowWindow(hud_hwnd, SW_HIDE);
        }
        glass::apply_round_corners(hud_hwnd);
        exclude_from_capture(hud_hwnd);

        let hud_state = Rc::new(RefCell::new(HudState {
            handle: None,
            hover: None,
            press: None,
            open_after: true,
        }));

        let finish_hud = {
            let hs = hud_state.clone();
            let hh = hud_hwnd;
            let bh = border_hwnd;
            Rc::new(move || {
                unsafe {
                    KillTimer(hh, TIMER_HUD_POLL);
                    ShowWindow(hh, SW_HIDE);
                    ShowWindow(bh, SW_HIDE);
                }
                let (handle_opt, open_after) = {
                    let mut s = hs.borrow_mut();
                    (s.handle.take(), s.open_after)
                };
                if let Some(handle) = handle_opt {
                    match handle.stop_and_wait() {
                        Ok(path) => {
                            if open_after {
                                open_explorer_select(&path);
                            }
                        }
                        Err(e) => show_error_box(hh, "RR 录屏失败", &e),
                    }
                }
            })
        };

        let hud_orig = Rc::new(Cell::new(0isize));
        let ho = hud_orig.clone();
        let h_st = hud_state.clone();
        let h_finish = finish_hud.clone();
        let hf_rc = fonts.clone();
        let h_hook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
            let hf = &hf_rc;
            let mut cr: RECT = unsafe { std::mem::zeroed() };
            unsafe { GetClientRect(h, &mut cr) };
            let (supports_pause, paused, status_txt) = {
                let s = h_st.borrow();
                if let Some(ref handle) = s.handle {
                    let st = handle.status();
                    let secs = st.elapsed_ms / 1000;
                    let mm = secs / 60;
                    let ss = secs % 60;
                    let fps_disp = if st.actual_fps > 1.0 {
                        st.actual_fps.round() as u32
                    } else {
                        st.target_fps
                    };
                    let tag = if st.paused { "暂停" } else { "REC" };
                    (
                        st.supports_pause,
                        st.paused,
                        format!(
                            "{tag}  {:02}:{:02}  {}×{} · {}fps",
                            mm, ss, st.out_w, st.out_h, fps_disp
                        ),
                    )
                } else {
                    (true, false, "准备中…".into())
                }
            };
            let (info_r, pause_r, stop_r) = hud_rects(cr.right, cr.bottom, supports_pause, scale);
            let mut cx = (l as i32) & 0xFFFF;
            let mut cy = ((l as i32) >> 16) & 0xFFFF;
            if cx > 32767 {
                cx -= 65536;
            }
            if cy > 32767 {
                cy -= 65536;
            }
            let hit_at = |x: i32, y: i32| -> Option<HudHit> {
                if glass::in_rect(&stop_r, x, y) {
                    Some(HudHit::Stop)
                } else if supports_pause && glass::in_rect(&pause_r, x, y) {
                    Some(HudHit::Pause)
                } else {
                    None
                }
            };
            match msg {
                glass::WM_ERASEBKGND => 1,
                glass::WM_NCHITTEST => {
                    let mut pt = POINT { x: cx, y: cy };
                    unsafe { ScreenToClient(h, &mut pt) };
                    if hit_at(pt.x, pt.y).is_some() {
                        glass::HTCLIENT as LRESULT
                    } else {
                        glass::HTCAPTION as LRESULT
                    }
                }
                glass::WM_MOUSEMOVE => {
                    let hit = hit_at(cx, cy);
                    if h_st.borrow().hover != hit {
                        h_st.borrow_mut().hover = hit;
                        unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    }
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut tme) };
                    0
                }
                glass::WM_MOUSELEAVE => {
                    h_st.borrow_mut().hover = None;
                    unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    0
                }
                glass::WM_SETCURSOR => {
                    if h_st.borrow().hover.is_some() {
                        unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND)) };
                        1
                    } else {
                        unsafe { glass::call_orig(ho.get(), h, msg, w, l) }
                    }
                }
                glass::WM_LBUTTONDOWN => {
                    h_st.borrow_mut().press = hit_at(cx, cy);
                    unsafe {
                        SetCapture(h);
                        InvalidateRect(h, std::ptr::null(), FALSE);
                    }
                    0
                }
                glass::WM_LBUTTONUP => {
                    unsafe { ReleaseCapture() };
                    let hit = hit_at(cx, cy);
                    let press = h_st.borrow().press;
                    h_st.borrow_mut().press = None;
                    if press == hit {
                        match hit {
                            Some(HudHit::Pause) => {
                                if let Some(ref handle) = h_st.borrow().handle {
                                    handle.toggle_pause();
                                }
                                unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                            }
                            Some(HudHit::Stop) => {
                                h_finish();
                                return 0;
                            }
                            None => {}
                        }
                    }
                    unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    0
                }
                WM_TIMER if w == TIMER_HUD_POLL => {
                    let exited = {
                        let s = h_st.borrow();
                        s.handle.as_ref().map(|handle| !handle.status().active).unwrap_or(false)
                    };
                    if exited {
                        h_finish();
                    } else {
                        unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    }
                    0
                }
                glass::WM_PAINT => {
                    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                    let hdc = unsafe { BeginPaint(h, &mut ps) };
                    let sp = |v: i32| glass::px(v, scale);
                    unsafe {
                        glass::double_buffer(hdc, cr.right, cr.bottom, |mdc| {
                            let br = CreateSolidBrush(glass::TERM_BG);
                            FillRect(mdc, &cr, br);
                            DeleteObject(br as *mut _);
                            let dot_c = if paused {
                                glass::rgb(245, 158, 11)
                            } else {
                                glass::rgb(239, 68, 68)
                            };
                            glass::draw_dot(mdc, sp(16), cr.bottom / 2, sp(4).max(3), dot_c);
                            let txt_r = glass::rect(sp(28), info_r.top, info_r.right, info_r.bottom);
                            glass::draw_text(mdc, &status_txt, &txt_r, glass::TERM_INK, hf.small, false);

                            let s = h_st.borrow();
                            if supports_pause {
                                let pf = if s.hover == Some(HudHit::Pause) {
                                    glass::rgb(68, 64, 58)
                                } else {
                                    glass::rgb(49, 46, 42)
                                };
                                glass::round_panel(mdc, &pause_r, sp(6), pf, None);
                                let plabel = if paused { "继续" } else { "暂停" };
                                glass::draw_text(mdc, plabel, &pause_r, glass::TERM_INK, hf.small, true);
                            }
                            let sf = if s.press == Some(HudHit::Stop) {
                                glass::ACCENT_HOVER
                            } else if s.hover == Some(HudHit::Stop) {
                                glass::rgb(218, 115, 80)
                            } else {
                                glass::ACCENT
                            };
                            glass::round_panel(mdc, &stop_r, sp(6), sf, None);
                            glass::draw_square(mdc, stop_r.left + sp(15), (stop_r.top + stop_r.bottom) / 2, sp(4).max(3), glass::ACCENT_TEXT);
                            let sr_txt = glass::rect(stop_r.left + sp(22), stop_r.top, stop_r.right - sp(4), stop_r.bottom);
                            glass::draw_text(mdc, "停止", &sr_txt, glass::ACCENT_TEXT, hf.small, true);
                        });
                        EndPaint(h, &mut ps);
                    }
                    0
                }
                _ => unsafe { glass::call_orig(ho.get(), h, msg, w, l) },
            }
        });
        hud_orig.set(unsafe { glass::install_hook(hud_hwnd, h_hook) });

        // ---- Start recording helper ----
        let start_rec_fn: Rc<dyn Fn(RecRegion, Config)> = {
            let hs = hud_state.clone();
            let hh = hud_hwnd;
            let bh = border_hwnd;
            Rc::new(move |region: RecRegion, cfg: Config| {
                let mut cfg_save = cfg.clone();
                if let Some(ref mut prev) = hs.borrow_mut().handle.take() {
                    prev.request_stop();
                }
                cfg_save.rec_fps = cfg_save.rec_fps.clamp(15, 120);
                let handle = match recorder::start_recording(&cfg_save, region, None) {
                    Ok(h) => h,
                    Err(e) => {
                        show_error_box(hh, "无法开始录屏", &e);
                        return;
                    }
                };
                let st = handle.status();
                {
                    let mut s = hs.borrow_mut();
                    s.handle = Some(handle);
                    s.open_after = cfg_save.rec_open_after;
                }
                unsafe {
                    SetWindowPos(
                        bh,
                        HWND_TOPMOST,
                        region.vx - 2,
                        region.vy - 2,
                        region.vw + 4,
                        region.vh + 4,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    let hud_w = glass::px(if st.supports_pause { 408 } else { 338 }, scale);
                    let hud_h = glass::px(42, scale);
                    let vr = capture::virtual_screen_rect();
                    let hx = (region.vx + (region.vw - hud_w) / 2)
                        .clamp(vr.left + 8, (vr.right - hud_w - 8).max(vr.left + 8));
                    let hy = if region.vy - hud_h - 8 >= vr.top {
                        region.vy - hud_h - 8
                    } else if region.vy + region.vh + 8 + hud_h <= vr.bottom {
                        region.vy + region.vh + 8
                    } else {
                        region.vy + 12
                    };
                    SetWindowPos(
                        hud_hwnd,
                        HWND_TOPMOST,
                        hx,
                        hy,
                        hud_w,
                        hud_h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    InvalidateRect(hh, std::ptr::null(), FALSE);
                    SetTimer(hh, TIMER_HUD_POLL, 200, None);
                }
            })
        };

        // ---- Unified Settings & Hotkeys Window (Claude Design) ----
        let mut cfg_win = nwg::Window::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::WINDOW)
            .size((sp(CFG_W), sp(CFG_H)))
            .position((460, 140))
            .title("设置与快捷键")
            .icon(Some(icon))
            .build(&mut cfg_win)
            .unwrap();
        let cfg_hwnd = cfg_win.handle.hwnd().unwrap();
        unsafe {
            SetWindowLongW(cfg_hwnd, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN) as i32);
            SetWindowPos(
                cfg_hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOZORDER | 0x0002 | 0x0001,
            );
            glass::force_window_icons(cfg_hwnd);
            ShowWindow(cfg_hwnd, SW_HIDE);
        }
        glass::apply_round_corners(cfg_hwnd);

        let mut e_ext = nwg::TextBox::default();
        let mut e_args = nwg::TextBox::default();
        let mut e_dir = nwg::TextBox::default();
        let tb_flags = nwg::TextBoxFlags::VISIBLE;
        nwg::TextBox::builder()
            .parent(&cfg_win)
            .position((0, 0))
            .size((10, 10))
            .flags(tb_flags)
            .text("")
            .build(&mut e_ext)
            .unwrap();
        nwg::TextBox::builder()
            .parent(&cfg_win)
            .position((0, 0))
            .size((10, 10))
            .flags(tb_flags)
            .text("")
            .build(&mut e_args)
            .unwrap();
        nwg::TextBox::builder()
            .parent(&cfg_win)
            .position((0, 0))
            .size((10, 10))
            .flags(tb_flags)
            .text("")
            .build(&mut e_dir)
            .unwrap();
        let h_ext = e_ext.handle.hwnd().unwrap();
        let h_args = e_args.handle.hwnd().unwrap();
        let h_dir = e_dir.handle.hwnd().unwrap();
        let no_theme: Vec<u16> = vec![0];
        unsafe {
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(cfg_hwnd, &mut cr);
            let pad = sp(18);
            let inner_l = pad + sp(16);
            let inner_r = cr.right - pad - sp(16);
            let ctrl_l = inner_l + sp(96);
            let layouts = [
                (h_ext, ctrl_l + sp(4), sp(360), inner_r - sp(68) - (ctrl_l + sp(4)), sp(22)),
                (h_args, ctrl_l + sp(4), sp(394), inner_r - sp(4) - (ctrl_l + sp(4)), sp(22)),
                (h_dir, ctrl_l + sp(4), sp(598), inner_r - sp(130) - (ctrl_l + sp(4)), sp(22)),
            ];
            for (h, lx, ly, lw, lh) in layouts {
                let s = winapi::um::winuser::GetWindowLongW(h, GWL_STYLE);
                SetWindowLongW(h, GWL_STYLE, s & !(WS_BORDER as i32));
                let e = winapi::um::winuser::GetWindowLongW(h, winapi::um::winuser::GWL_EXSTYLE);
                SetWindowLongW(
                    h,
                    winapi::um::winuser::GWL_EXSTYLE,
                    e & !(WS_EX_CLIENTEDGE as i32),
                );
                SetWindowPos(
                    h,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOZORDER | 0x0002 | 0x0001,
                );
                winapi::um::uxtheme::SetWindowTheme(h, no_theme.as_ptr(), no_theme.as_ptr());
                SendMessageW(h, WM_SETFONT, fonts.small as WPARAM, TRUE as LPARAM);
                MoveWindow(h, lx, ly, lw.max(10), lh, TRUE);
                glass::trim_edit_border(h, lw.max(10), lh);
            }
        }

        let cfg_state = Rc::new(RefCell::new(SettingsState {
            draft: Config::default(),
            autostart: (cbs.get_autostart)(),
            hover: None,
            press: None,
        }));
        let cfg_ctrls = SettingsControls {
            ext_path_edit: h_ext,
            ext_args_edit: h_args,
            dir_edit: h_dir,
        };

        // ---- Selection Window ----
        let mut select_win = nwg::Window::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::WINDOW)
            .size((400, 300))
            .position((0, 0))
            .title("RRRecSelect")
            .icon(Some(icon))
            .build(&mut select_win)
            .unwrap();
        let select_hwnd = select_win.handle.hwnd().unwrap();
        unsafe {
            SetWindowLongW(select_hwnd, GWL_STYLE, WS_POPUP as i32);
            SetWindowLongW(
                select_hwnd,
                winapi::um::winuser::GWL_EXSTYLE,
                (WS_EX_TOPMOST | WS_EX_TOOLWINDOW) as i32,
            );
            ShowWindow(select_hwnd, SW_HIDE);
        }
        let select_state = Rc::new(RefCell::new(SelectState {
            active: false,
            vw: 0,
            vh: 0,
            vx: 0,
            vy: 0,
            base: GdiSnap::empty(),
            dim: GdiSnap::empty(),
            phase: SPhase::Selecting,
            hover: None,
            sel: None,
            drag: None,
            bar_hover: None,
            bar_press: None,
            cfg: Config::default(),
        }));

        // ---- Settings Hook ----
        let cfg_orig = Rc::new(Cell::new(0isize));
        let co = cfg_orig.clone();
        let cs = cfg_state.clone();
        let ss_for_cfg = select_state.clone();
        let save_cfg_cb = cbs.on_save_cfg.clone();
        let edit_hk_cb = cbs.on_edit_hotkey.clone();
        let clear_hk_cb = cbs.on_clear_hotkey.clone();
        let reset_tr_hk_cb = cbs.on_reset_translate_hk.clone();
        let open_mem_cb = cbs.on_open_memory.clone();
        let get_auto_cb = cbs.get_autostart.clone();
        let cf_rc = fonts.clone();

        let cfg_hook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
            let cf = &cf_rc;
            let mut cr: RECT = unsafe { std::mem::zeroed() };
            unsafe { GetClientRect(h, &mut cr) };
            let btns = settings_hit_rects(cr.right, scale);
            let mut cx = (l as i32) & 0xFFFF;
            let mut cy = ((l as i32) >> 16) & 0xFFFF;
            if cx > 32767 {
                cx -= 65536;
            }
            if cy > 32767 {
                cy -= 65536;
            }
            let hit_at = |x: i32, y: i32| -> Option<CfgBtn> {
                btns.iter()
                    .find(|(_, r, _)| glass::in_rect(r, x, y))
                    .map(|(b, _, _)| *b)
            };
            match msg {
                glass::WM_ERASEBKGND => 1,
                WM_CLOSE => {
                    unsafe { ShowWindow(h, SW_HIDE) };
                    0
                }
                glass::WM_CTLCOLOREDIT | glass::WM_CTLCOLORSTATIC => {
                    unsafe {
                        winapi::um::wingdi::SetTextColor(w as HDC, glass::TEXT);
                        winapi::um::wingdi::SetBkColor(w as HDC, glass::CARD);
                    }
                    white as LRESULT
                }
                glass::WM_NCHITTEST => {
                    let mut pt = POINT { x: cx, y: cy };
                    unsafe { ScreenToClient(h, &mut pt) };
                    let title_r = glass::rect(0, 0, cr.right - glass::px(48, scale), glass::px(44, scale));
                    if glass::in_rect(&title_r, pt.x, pt.y) {
                        glass::HTCAPTION as LRESULT
                    } else {
                        glass::HTCLIENT as LRESULT
                    }
                }
                glass::WM_MOUSEMOVE => {
                    let hit = hit_at(cx, cy);
                    if cs.borrow().hover != hit {
                        cs.borrow_mut().hover = hit;
                        unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    }
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut tme) };
                    0
                }
                glass::WM_MOUSELEAVE => {
                    cs.borrow_mut().hover = None;
                    unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    0
                }
                glass::WM_SETCURSOR => {
                    if cs.borrow().hover.is_some() {
                        unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND)) };
                        1
                    } else {
                        unsafe { glass::call_orig(co.get(), h, msg, w, l) }
                    }
                }
                glass::WM_LBUTTONDOWN => {
                    cs.borrow_mut().press = hit_at(cx, cy);
                    unsafe {
                        SetCapture(h);
                        InvalidateRect(h, std::ptr::null(), FALSE);
                    }
                    0
                }
                glass::WM_LBUTTONUP => {
                    unsafe { ReleaseCapture() };
                    let hit = hit_at(cx, cy);
                    let press = cs.borrow().press;
                    cs.borrow_mut().press = None;
                    if press == hit {
                        if let Some(btn) = hit {
                            match btn {
                                CfgBtn::Close | CfgBtn::Cancel => unsafe {
                                    ShowWindow(h, SW_HIDE);
                                }
                                CfgBtn::HkTransEdit => edit_hk_cb(HotkeyTarget::Translate),
                                CfgBtn::HkTransDefault => {
                                    let def_hk = reset_tr_hk_cb();
                                    cs.borrow_mut().draft.hotkey = def_hk;
                                }
                                CfgBtn::HkSnipEdit => edit_hk_cb(HotkeyTarget::Snip),
                                CfgBtn::HkRecEdit => edit_hk_cb(HotkeyTarget::Record),
                                CfgBtn::HkShowEdit => edit_hk_cb(HotkeyTarget::ShowMain),
                                CfgBtn::HkShowClear => {
                                    clear_hk_cb(HotkeyTarget::ShowMain);
                                    cs.borrow_mut().draft.show_hotkey.clear();
                                }
                                CfgBtn::HkSettingsEdit => edit_hk_cb(HotkeyTarget::OpenSettings),
                                CfgBtn::HkSettingsClear => {
                                    clear_hk_cb(HotkeyTarget::OpenSettings);
                                    cs.borrow_mut().draft.settings_hotkey.clear();
                                }
                                CfgBtn::ToggleAutostart => {
                                    let mut s = cs.borrow_mut();
                                    s.autostart = !s.autostart;
                                }
                                CfgBtn::ToggleMemory => {
                                    let mut s = cs.borrow_mut();
                                    s.draft.reading_memory_enabled = !s.draft.reading_memory_enabled;
                                }
                                CfgBtn::OpenMemMd => open_mem_cb(false),
                                CfgBtn::OpenMemDir => open_mem_cb(true),
                                CfgBtn::EngineBuiltin => cs.borrow_mut().draft.rec_engine = "builtin".into(),
                                CfgBtn::EngineExternal => cs.borrow_mut().draft.rec_engine = "external".into(),
                                CfgBtn::Fps24 => cs.borrow_mut().draft.rec_fps = 24,
                                CfgBtn::Fps30 => cs.borrow_mut().draft.rec_fps = 30,
                                CfgBtn::Fps60 => cs.borrow_mut().draft.rec_fps = 60,
                                CfgBtn::QualUltra => cs.borrow_mut().draft.rec_quality = "ultra".into(),
                                CfgBtn::QualHigh => cs.borrow_mut().draft.rec_quality = "high".into(),
                                CfgBtn::QualMedium => cs.borrow_mut().draft.rec_quality = "medium".into(),
                                CfgBtn::QualLow => cs.borrow_mut().draft.rec_quality = "low".into(),
                                CfgBtn::ScaleNative => cs.borrow_mut().draft.rec_scale = "native".into(),
                                CfgBtn::Scale1080 => cs.borrow_mut().draft.rec_scale = "1080p".into(),
                                CfgBtn::Scale720 => cs.borrow_mut().draft.rec_scale = "720p".into(),
                                CfgBtn::AudioSystem => cs.borrow_mut().draft.rec_audio = "system".into(),
                                CfgBtn::AudioMic => cs.borrow_mut().draft.rec_audio = "mic".into(),
                                CfgBtn::AudioBoth => cs.borrow_mut().draft.rec_audio = "both".into(),
                                CfgBtn::AudioNone => cs.borrow_mut().draft.rec_audio = "none".into(),
                                CfgBtn::ToggleCursor => {
                                    let mut s = cs.borrow_mut();
                                    s.draft.rec_cursor = !s.draft.rec_cursor;
                                }
                                CfgBtn::ToggleOpenAfter => {
                                    let mut s = cs.borrow_mut();
                                    s.draft.rec_open_after = !s.draft.rec_open_after;
                                }
                                CfgBtn::BrowseExe => {
                                    if let Some(p) = browse_exe_dialog(h) {
                                        set_edit_text(h_ext, &p);
                                        let mut s = cs.borrow_mut();
                                        s.draft.rec_external_path = p;
                                        s.draft.rec_engine = "external".into();
                                    }
                                }
                                CfgBtn::BrowseDir => {
                                    if let Some(d) = browse_folder_dialog(h) {
                                        set_edit_text(h_dir, &d);
                                        cs.borrow_mut().draft.rec_dir = d;
                                    }
                                }
                                CfgBtn::OpenDir => {
                                    let mut d = cs.borrow().draft.clone();
                                    d.rec_dir = get_edit_text(h_dir).trim().to_string();
                                    let dir = d.effective_rec_dir();
                                    let _ = std::fs::create_dir_all(&dir);
                                    let _ = open::that(&dir);
                                }
                                CfgBtn::Save => {
                                    let (new_cfg, autostart) = {
                                        let mut s = cs.borrow_mut();
                                        s.draft.rec_external_path = get_edit_text(h_ext).trim().to_string();
                                        s.draft.rec_external_args = get_edit_text(h_args).trim().to_string();
                                        s.draft.rec_dir = get_edit_text(h_dir).trim().to_string();
                                        (s.draft.clone(), s.autostart)
                                    };
                                    ss_for_cfg.borrow_mut().cfg = new_cfg.clone();
                                    save_cfg_cb(new_cfg, autostart);
                                    unsafe { ShowWindow(h, SW_HIDE) };
                                }
                            }
                        }
                    }
                    unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    0
                }
                glass::WM_PAINT => {
                    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                    let hdc = unsafe { BeginPaint(h, &mut ps) };
                    let sp = |v: i32| glass::px(v, scale);
                    let pad = sp(18);
                    let inner_l = pad + sp(16);
                    let inner_r = cr.right - pad - sp(16);
                    let ctrl_l = inner_l + sp(96);

                    unsafe {
                        glass::double_buffer(hdc, cr.right, cr.bottom, |mdc| {
                            FillRect(mdc, &cr, bg);

                            // Header
                            let ib = sp(18);
                            let io = (ib - 24) / 2;
                            winapi::um::winuser::DrawIconEx(
                                mdc,
                                pad + io,
                                sp(12) + io,
                                hicon,
                                24,
                                24,
                                0,
                                std::ptr::null_mut(),
                                0x0003,
                            );
                            let title_r = glass::rect(pad + sp(28), sp(8), cr.right - sp(56), sp(38));
                            glass::draw_text(mdc, "设置与快捷键", &title_r, glass::TEXT, cf.title, false);

                            // Card 1: 快捷键与常规
                            let card1 = glass::rect(pad, sp(44), cr.right - pad, sp(278));
                            glass::card_shadow(mdc, &card1, sp(10));
                            glass::round_panel(mdc, &card1, sp(10), glass::CARD, Some(glass::CARD_BORDER));
                            glass::draw_text(
                                mdc,
                                "快捷键与常规",
                                &glass::rect(inner_l, sp(48), inner_l + sp(150), sp(70)),
                                glass::DIM,
                                cf.small,
                                false,
                            );
                            glass::draw_text_right(
                                mdc,
                                "开机自启动",
                                &glass::rect(inner_r - sp(148), sp(48), inner_r - sp(52), sp(70)),
                                glass::DIM,
                                cf.small,
                            );
                            glass::draw_hline(mdc, inner_l, inner_r, sp(71), glass::SIDEBAR);

                            let s = cs.borrow();

                            let hk_rows = [
                                (sp(76), "划词翻译", &s.draft.hotkey, inner_r - sp(126)),
                                (sp(108), "截图 OCR", &s.draft.snip_hotkey, inner_r - sp(64)),
                                (sp(140), "区域录屏", &s.draft.rec_hotkey, inner_r - sp(64)),
                                (sp(172), "打开主页面", &s.draft.show_hotkey, inner_r - sp(126)),
                                (sp(204), "打开设置页", &s.draft.settings_hotkey, inner_r - sp(126)),
                            ];
                            for (ry, lbl, key_str, pill_r) in hk_rows {
                                glass::draw_text(
                                    mdc,
                                    lbl,
                                    &glass::rect(inner_l, ry, ctrl_l - sp(8), ry + sp(26)),
                                    glass::TEXT,
                                    cf.small,
                                    false,
                                );
                                let kr = glass::rect(ctrl_l, ry, pill_r, ry + sp(26));
                                glass::round_panel(mdc, &kr, sp(6), glass::CARD_ALT, Some(glass::CARD_BORDER));
                                let (kt, kc) = if key_str.trim().is_empty() {
                                    ("未设置", glass::DIM)
                                } else {
                                    (key_str.as_str(), glass::TEXT)
                                };
                                glass::draw_text(
                                    mdc,
                                    kt,
                                    &glass::rect(kr.left + sp(10), kr.top, kr.right - sp(10), kr.bottom),
                                    kc,
                                    cf.small,
                                    false,
                                );
                            }
                            glass::draw_hline(mdc, inner_l, inner_r, sp(236), glass::SIDEBAR);
                            glass::draw_text(
                                mdc,
                                "划词记忆库",
                                &glass::rect(inner_l, sp(242), ctrl_l - sp(8), sp(268)),
                                glass::TEXT,
                                cf.small,
                                false,
                            );
                            glass::draw_text(
                                mdc,
                                if s.draft.reading_memory_enabled {
                                    "已启用（与 Jadense 共享）"
                                } else {
                                    "已暂停记录"
                                },
                                &glass::rect(ctrl_l + sp(56), sp(242), inner_r - sp(136), sp(268)),
                                glass::DIM,
                                cf.small,
                                false,
                            );

                            // Card 2: 录屏参数
                            let card2 = glass::rect(pad, sp(288), cr.right - pad, sp(636));
                            glass::card_shadow(mdc, &card2, sp(10));
                            glass::round_panel(mdc, &card2, sp(10), glass::CARD, Some(glass::CARD_BORDER));
                            glass::draw_text(
                                mdc,
                                "录屏参数",
                                &glass::rect(inner_l, sp(294), inner_l + sp(110), sp(316)),
                                glass::DIM,
                                cf.small,
                                false,
                            );
                            let ext_cur = get_edit_text(h_ext);
                            let probe = recorder::resolve_external_ffmpeg(&ext_cur);
                            let (ext_hint, ext_col) = if !ext_cur.trim().is_empty() {
                                if probe.is_some() {
                                    ("外部程序路径有效".to_string(), glass::OK)
                                } else {
                                    ("指定外部程序不存在".to_string(), glass::DANGER)
                                }
                            } else if let Some(ref fp) = probe {
                                (
                                    format!("已自动检测 {}", fp.file_name().unwrap_or_default().to_string_lossy()),
                                    glass::OK,
                                )
                            } else {
                                ("未检测到 ffmpeg.exe（内置引擎无需外部文件）".to_string(), glass::DIM)
                            };
                            glass::draw_text_right(
                                mdc,
                                &ext_hint,
                                &glass::rect(inner_l + sp(80), sp(294), inner_r, sp(316)),
                                ext_col,
                                cf.small,
                            );
                            glass::draw_hline(mdc, inner_l, inner_r, sp(317), glass::SIDEBAR);

                            let rec_labels = [
                                (sp(324), "录制引擎"),
                                (sp(358), "外部程序"),
                                (sp(392), "附加参数"),
                                (sp(426), "帧率 FPS"),
                                (sp(460), "视频画质"),
                                (sp(494), "输出尺寸"),
                                (sp(528), "音频来源"),
                                (sp(562), "录制选项"),
                                (sp(596), "保存目录"),
                            ];
                            for (ly, lbl) in rec_labels {
                                glass::draw_text(
                                    mdc,
                                    lbl,
                                    &glass::rect(inner_l, ly, ctrl_l - sp(8), ly + sp(26)),
                                    glass::TEXT,
                                    cf.small,
                                    false,
                                );
                            }

                            let box_ext = glass::rect(ctrl_l, sp(358), inner_r - sp(68), sp(384));
                            let box_args = glass::rect(ctrl_l, sp(392), inner_r, sp(418));
                            let box_dir = glass::rect(ctrl_l, sp(596), inner_r - sp(130), sp(622));
                            for rc in [box_ext, box_args, box_dir] {
                                glass::round_panel(mdc, &rc, sp(6), glass::CARD, Some(glass::CARD_BORDER));
                            }

                            // Draw all buttons / toggles / checkboxes
                            for (btn, rc, txt) in &btns {
                                let hovered = s.hover == Some(*btn);
                                let pressed = s.press == Some(*btn);
                                let selected = cfg_btn_selected(*btn, &s.draft);
                                match btn {
                                    CfgBtn::Close => {
                                        if hovered {
                                            glass::round_panel(mdc, rc, sp(7), glass::HOVER, None);
                                        }
                                        let cx0 = (rc.left + rc.right) / 2;
                                        let cy0 = (rc.top + rc.bottom) / 2;
                                        glass::draw_close_x(mdc, cx0, cy0, sp(5), glass::DIM);
                                    }
                                    CfgBtn::ToggleAutostart => {
                                        glass::draw_switch(mdc, rc, s.autostart, scale);
                                    }
                                    CfgBtn::ToggleMemory => {
                                        glass::draw_switch(mdc, rc, s.draft.reading_memory_enabled, scale);
                                    }
                                    CfgBtn::ToggleCursor | CfgBtn::ToggleOpenAfter => {
                                        let fill = if hovered { glass::HOVER } else { glass::CARD };
                                        let border = if selected { glass::ACCENT } else { glass::CARD_BORDER };
                                        glass::round_panel(mdc, rc, sp(7), fill, Some(border));
                                        let csize = sp(15);
                                        let bx = rc.left + sp(12);
                                        let by = (rc.top + rc.bottom - csize) / 2;
                                        let chk_r = glass::rect(bx, by, bx + csize, by + csize);
                                        glass::draw_checkbox(mdc, &chk_r, selected, hovered, scale);
                                        let tc = if selected { glass::TEXT } else { glass::DIM };
                                        glass::draw_text(
                                            mdc,
                                            txt,
                                            &glass::rect(chk_r.right + sp(8), rc.top, rc.right - sp(8), rc.bottom),
                                            tc,
                                            cf.small,
                                            false,
                                        );
                                    }
                                    CfgBtn::Save => {
                                        let fill = if pressed {
                                            glass::ACCENT_HOVER
                                        } else if hovered {
                                            glass::rgb(190, 92, 58)
                                        } else {
                                            glass::ACCENT
                                        };
                                        glass::round_panel(mdc, rc, sp(8), fill, None);
                                        glass::draw_text(mdc, txt, rc, glass::ACCENT_TEXT, cf.bold, true);
                                    }
                                    CfgBtn::Cancel => {
                                        let fill = if hovered { glass::HOVER } else { glass::CARD };
                                        glass::round_panel(mdc, rc, sp(8), fill, Some(glass::BTN2_BORDER));
                                        glass::draw_text(mdc, txt, rc, glass::TEXT, cf.body, true);
                                    }
                                    _ => {
                                        draw_seg_btn(mdc, rc, txt, selected, hovered, cf.small, scale);
                                    }
                                }
                            }

                            // Footer hint
                            glass::draw_text(
                                mdc,
                                "热键即时生效 · 其余设置点击「保存设置」生效",
                                &glass::rect(pad, sp(648), cr.right - sp(232), sp(682)),
                                glass::DIM,
                                cf.small,
                                false,
                            );
                        });
                        EndPaint(h, &mut ps);
                    }
                    0
                }
                _ => unsafe { glass::call_orig(co.get(), h, msg, w, l) },
            }
        });
        cfg_orig.set(unsafe { glass::install_hook(cfg_hwnd, cfg_hook) });

        // ---- Selection Overlay Hook ----
        let sel_orig = Rc::new(Cell::new(0isize));
        let so = sel_orig.clone();
        let ss = select_state.clone();
        let sf_rc = fonts.clone();
        let sel_start_cb = start_rec_fn.clone();
        let sel_save_cfg = cbs.on_save_cfg.clone();
        let sel_cfg_hwnd = cfg_hwnd;
        let sel_cfg_state = cfg_state.clone();
        let sel_cfg_ext = h_ext;
        let sel_cfg_args = h_args;
        let sel_cfg_dir = h_dir;

        let hide_select = |s: &mut SelectState, h: HWND| unsafe {
            s.active = false;
            s.drag = None;
            s.sel = None;
            s.hover = None;
            s.bar_hover = None;
            s.bar_press = None;
            ShowWindow(h, SW_HIDE);
            s.base.clear();
            s.dim.clear();
        };

        let get_auto_for_open = get_auto_cb.clone();
        let open_cfg_from_sel = move |c: Config| {
            set_edit_text(sel_cfg_ext, &c.rec_external_path);
            set_edit_text(sel_cfg_args, &c.rec_external_args);
            set_edit_text(sel_cfg_dir, &c.rec_dir);
            {
                let mut cs_b = sel_cfg_state.borrow_mut();
                cs_b.draft = c;
                cs_b.autostart = get_auto_for_open();
            }
            unsafe {
                let mr = monitor_rect_under_cursor();
                let mut wr: RECT = std::mem::zeroed();
                winapi::um::winuser::GetWindowRect(sel_cfg_hwnd, &mut wr);
                let w = wr.right - wr.left;
                let h = wr.bottom - wr.top;
                let x = mr.left + ((mr.right - mr.left) - w) / 2;
                let y = mr.top + ((mr.bottom - mr.top) - h) / 2;
                SetWindowPos(
                    sel_cfg_hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    0,
                    0,
                    0x0001 | SWP_SHOWWINDOW,
                );
                SetForegroundWindow(sel_cfg_hwnd);
                InvalidateRect(sel_cfg_hwnd, std::ptr::null(), FALSE);
            }
        };

        let sel_hook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
            let sf = &sf_rc;
            let mut cx = (l as i32) & 0xFFFF;
            let mut cy = ((l as i32) >> 16) & 0xFFFF;
            if cx > 32767 {
                cx -= 65536;
            }
            if cy > 32767 {
                cy -= 65536;
            }
            match msg {
                glass::WM_ERASEBKGND => 1,
                WM_CLOSE => {
                    let mut s = ss.borrow_mut();
                    hide_select(&mut s, h);
                    0
                }
                WM_KEYDOWN => {
                    let key = w as i32;
                    if key == VK_ESCAPE {
                        let mut s = ss.borrow_mut();
                        hide_select(&mut s, h);
                        return 0;
                    }
                    if key == VK_RETURN {
                        let launch = {
                            let mut s = ss.borrow_mut();
                            if let Some(sel) = s.sel {
                                let reg = RecRegion {
                                    vx: sel.left + s.vx,
                                    vy: sel.top + s.vy,
                                    vw: sel.right - sel.left,
                                    vh: sel.bottom - sel.top,
                                };
                                let c = s.cfg.clone();
                                hide_select(&mut s, h);
                                Some((reg, c))
                            } else {
                                None
                            }
                        };
                        if let Some((reg, c)) = launch {
                            sel_start_cb(reg, c);
                        }
                        return 0;
                    }
                    unsafe { glass::call_orig(so.get(), h, msg, w, l) }
                }
                glass::WM_MOUSEMOVE => {
                    let mut s = ss.borrow_mut();
                    if !s.active {
                        return unsafe { glass::call_orig(so.get(), h, msg, w, l) };
                    }
                    let mut cur_icon = IDC_CROSS;
                    match s.phase {
                        SPhase::Selecting => {
                            let (_, bfs, bcfg, bcls) = top_hint_layout(&s, scale);
                            if let Some(SDrag::Select { start, .. }) = s.drag {
                                s.drag = Some(SDrag::Select {
                                    start,
                                    cur: POINT { x: cx, y: cy },
                                });
                            } else if glass::in_rect(&bfs, cx, cy) {
                                s.bar_hover = Some(BarHit::Fullscreen);
                                cur_icon = IDC_HAND;
                            } else if glass::in_rect(&bcfg, cx, cy) {
                                s.bar_hover = Some(BarHit::Settings);
                                cur_icon = IDC_HAND;
                            } else if glass::in_rect(&bcls, cx, cy) {
                                s.bar_hover = Some(BarHit::Cancel);
                                cur_icon = IDC_HAND;
                            } else {
                                s.bar_hover = None;
                                let sp = POINT { x: cx + s.vx, y: cy + s.vy };
                                let hov = capture::window_under_point(sp.x, sp.y, h).map(|wr| {
                                    clamp_rect_to(
                                        &glass::rect(
                                            wr.left - s.vx,
                                            wr.top - s.vy,
                                            wr.right - s.vx,
                                            wr.bottom - s.vy,
                                        ),
                                        s.vw,
                                        s.vh,
                                    )
                                });
                                s.hover = hov;
                            }
                        }
                        SPhase::Selected => {
                            if let Some(drag) = s.drag {
                                match drag {
                                    SDrag::Move { start, orig } => {
                                        let r = glass::rect(
                                            orig.left + (cx - start.x),
                                            orig.top + (cy - start.y),
                                            orig.right + (cx - start.x),
                                            orig.bottom + (cy - start.y),
                                        );
                                        s.sel = Some(clamp_rect_to(&r, s.vw, s.vh));
                                        cur_icon = IDC_SIZEALL;
                                    }
                                    SDrag::Resize { handle, start, orig } => {
                                        let r = apply_resize(
                                            orig,
                                            handle,
                                            cx - start.x,
                                            cy - start.y,
                                            s.vw,
                                            s.vh,
                                        );
                                        s.sel = Some(r);
                                        cur_icon = handle_cursor(handle);
                                    }
                                    _ => {}
                                }
                            } else {
                                let bar_hit = bar_layout(&s, scale).and_then(|(_, items)| {
                                    items
                                        .into_iter()
                                        .find(|(_, r, _)| glass::in_rect(r, cx, cy))
                                        .map(|(hi, _, _)| hi)
                                });
                                s.bar_hover = bar_hit;
                                if bar_hit.is_some() {
                                    cur_icon = IDC_HAND;
                                } else if let Some(hi) = s.sel.and_then(|r| handle_hit(&r, cx, cy, scale)) {
                                    cur_icon = handle_cursor(hi);
                                } else if s.sel.map(|r| glass::in_rect(&r, cx, cy)).unwrap_or(false) {
                                    cur_icon = IDC_SIZEALL;
                                }
                            }
                        }
                    }
                    unsafe {
                        SetCursor(LoadCursorW(std::ptr::null_mut(), cur_icon));
                        InvalidateRect(h, std::ptr::null(), FALSE);
                    }
                    0
                }
                glass::WM_LBUTTONDOWN => {
                    let mut s = ss.borrow_mut();
                    if !s.active {
                        return unsafe { glass::call_orig(so.get(), h, msg, w, l) };
                    }
                    unsafe { SetCapture(h) };
                    match s.phase {
                        SPhase::Selecting => {
                            let (_, bfs, bcfg, bcls) = top_hint_layout(&s, scale);
                            if glass::in_rect(&bfs, cx, cy) {
                                s.bar_press = Some(BarHit::Fullscreen);
                            } else if glass::in_rect(&bcfg, cx, cy) {
                                s.bar_press = Some(BarHit::Settings);
                            } else if glass::in_rect(&bcls, cx, cy) {
                                s.bar_press = Some(BarHit::Cancel);
                            } else {
                                s.drag = Some(SDrag::Select {
                                    start: POINT { x: cx, y: cy },
                                    cur: POINT { x: cx, y: cy },
                                });
                            }
                        }
                        SPhase::Selected => {
                            if let Some(hit) = bar_layout(&s, scale).and_then(|(_, items)| {
                                items
                                    .into_iter()
                                    .find(|(_, r, _)| glass::in_rect(r, cx, cy))
                                    .map(|(hi, _, _)| hi)
                            }) {
                                s.bar_press = Some(hit);
                            } else if let Some(sel) = s.sel {
                                if let Some(hi) = handle_hit(&sel, cx, cy, scale) {
                                    s.drag = Some(SDrag::Resize {
                                        handle: hi,
                                        start: POINT { x: cx, y: cy },
                                        orig: sel,
                                    });
                                } else if glass::in_rect(&sel, cx, cy) {
                                    s.drag = Some(SDrag::Move {
                                        start: POINT { x: cx, y: cy },
                                        orig: sel,
                                    });
                                } else {
                                    s.phase = SPhase::Selecting;
                                    s.sel = None;
                                    s.drag = Some(SDrag::Select {
                                        start: POINT { x: cx, y: cy },
                                        cur: POINT { x: cx, y: cy },
                                    });
                                }
                            }
                        }
                    }
                    unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    0
                }
                glass::WM_LBUTTONUP => {
                    unsafe { ReleaseCapture() };
                    let mut action_start: Option<(RecRegion, Config)> = None;
                    let mut action_open_cfg: Option<Config> = None;
                    {
                        let mut s = ss.borrow_mut();
                        if !s.active {
                            return 0;
                        }
                        match s.phase {
                            SPhase::Selecting => {
                                if let Some(press) = s.bar_press.take() {
                                    let (_, bfs, bcfg, bcls) = top_hint_layout(&s, scale);
                                    if press == BarHit::Fullscreen && glass::in_rect(&bfs, cx, cy) {
                                        let mr = monitor_rect_under_cursor();
                                        s.sel = Some(glass::rect(
                                            mr.left - s.vx,
                                            mr.top - s.vy,
                                            mr.right - s.vx,
                                            mr.bottom - s.vy,
                                        ));
                                        s.phase = SPhase::Selected;
                                    } else if press == BarHit::Settings && glass::in_rect(&bcfg, cx, cy) {
                                        let c = s.cfg.clone();
                                        hide_select(&mut s, h);
                                        action_open_cfg = Some(c);
                                    } else if press == BarHit::Cancel && glass::in_rect(&bcls, cx, cy) {
                                        hide_select(&mut s, h);
                                    }
                                } else if let Some(SDrag::Select { start, cur }) = s.drag.take() {
                                    let mut r = norm_rect(start, cur);
                                    if r.right - r.left < 8 && r.bottom - r.top < 8 {
                                        let sp = POINT { x: cx + s.vx, y: cy + s.vy };
                                        if let Some(wr) = capture::window_under_point(sp.x, sp.y, h) {
                                            r = glass::rect(
                                                wr.left - s.vx,
                                                wr.top - s.vy,
                                                wr.right - s.vx,
                                                wr.bottom - s.vy,
                                            );
                                        }
                                    }
                                    let r = clamp_rect_to(&r, s.vw, s.vh);
                                    if r.right - r.left >= 16 && r.bottom - r.top >= 16 {
                                        s.sel = Some(r);
                                        s.phase = SPhase::Selected;
                                    }
                                }
                            }
                            SPhase::Selected => {
                                s.drag = None;
                                if let Some(press) = s.bar_press.take() {
                                    let up_hit = bar_layout(&s, scale).and_then(|(_, items)| {
                                        items
                                            .into_iter()
                                            .find(|(_, r, _)| glass::in_rect(r, cx, cy))
                                            .map(|(hi, _, _)| hi)
                                    });
                                    if up_hit == Some(press) {
                                        let auto_cur = get_auto_cb();
                                        match press {
                                            BarHit::Fullscreen => {
                                                let mr = monitor_rect_under_cursor();
                                                s.sel = Some(glass::rect(
                                                    mr.left - s.vx,
                                                    mr.top - s.vy,
                                                    mr.right - s.vx,
                                                    mr.bottom - s.vy,
                                                ));
                                            }
                                            BarHit::Fps => {
                                                s.cfg.rec_fps = match s.cfg.rec_fps {
                                                    60 => 30,
                                                    30 => 24,
                                                    _ => 60,
                                                };
                                                sel_save_cfg(s.cfg.clone(), auto_cur);
                                            }
                                            BarHit::Quality => {
                                                s.cfg.rec_quality = match s.cfg.rec_quality.as_str() {
                                                    "ultra" => "high",
                                                    "high" => "medium",
                                                    "medium" => "low",
                                                    _ => "ultra",
                                                }
                                                .into();
                                                sel_save_cfg(s.cfg.clone(), auto_cur);
                                            }
                                            BarHit::Scale => {
                                                s.cfg.rec_scale = match s.cfg.rec_scale.as_str() {
                                                    "native" => "1080p",
                                                    "1080p" => "720p",
                                                    _ => "native",
                                                }
                                                .into();
                                                sel_save_cfg(s.cfg.clone(), auto_cur);
                                            }
                                            BarHit::Audio => {
                                                s.cfg.rec_audio = match s.cfg.rec_audio.as_str() {
                                                    "system" => "mic",
                                                    "mic" => "both",
                                                    "both" => "none",
                                                    _ => "system",
                                                }
                                                .into();
                                                sel_save_cfg(s.cfg.clone(), auto_cur);
                                            }
                                            BarHit::Cursor => {
                                                s.cfg.rec_cursor = !s.cfg.rec_cursor;
                                                sel_save_cfg(s.cfg.clone(), auto_cur);
                                            }
                                            BarHit::Engine => {
                                                s.cfg.rec_engine =
                                                    if s.cfg.rec_engine.eq_ignore_ascii_case("external") {
                                                        "builtin".into()
                                                    } else {
                                                        "external".into()
                                                    };
                                                sel_save_cfg(s.cfg.clone(), auto_cur);
                                            }
                                            BarHit::Settings => {
                                                let c = s.cfg.clone();
                                                hide_select(&mut s, h);
                                                action_open_cfg = Some(c);
                                            }
                                            BarHit::Cancel => {
                                                hide_select(&mut s, h);
                                            }
                                            BarHit::Start => {
                                                if let Some(sel) = s.sel {
                                                    let reg = RecRegion {
                                                        vx: sel.left + s.vx,
                                                        vy: sel.top + s.vy,
                                                        vw: sel.right - sel.left,
                                                        vh: sel.bottom - sel.top,
                                                    };
                                                    let c = s.cfg.clone();
                                                    hide_select(&mut s, h);
                                                    action_start = Some((reg, c));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    if let Some((reg, c)) = action_start {
                        sel_start_cb(reg, c);
                    } else if let Some(c) = action_open_cfg {
                        open_cfg_from_sel(c);
                    }
                    0
                }
                WM_LBUTTONDBLCLK => {
                    let launch = {
                        let mut s = ss.borrow_mut();
                        if s.phase == SPhase::Selected {
                            if let Some(sel) = s.sel {
                                let reg = RecRegion {
                                    vx: sel.left + s.vx,
                                    vy: sel.top + s.vy,
                                    vw: sel.right - sel.left,
                                    vh: sel.bottom - sel.top,
                                };
                                let c = s.cfg.clone();
                                hide_select(&mut s, h);
                                Some((reg, c))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some((reg, c)) = launch {
                        sel_start_cb(reg, c);
                    }
                    0
                }
                glass::WM_PAINT => {
                    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                    let hdc = unsafe { BeginPaint(h, &mut ps) };
                    let s = ss.borrow();
                    if s.active && !s.dim.dc.is_null() {
                        let sp = |v: i32| glass::px(v, scale);
                        unsafe {
                            glass::double_buffer(hdc, s.vw, s.vh, |mdc| {
                                BitBlt(mdc, 0, 0, s.vw, s.vh, s.dim.dc, 0, 0, SRCCOPY);
                                let show_r = match s.phase {
                                    SPhase::Selecting => match s.drag {
                                        Some(SDrag::Select { start, cur }) => Some(norm_rect(start, cur)),
                                        _ => s.hover,
                                    },
                                    SPhase::Selected => s.sel,
                                };
                                if let Some(r) = show_r {
                                    if r.right > r.left && r.bottom > r.top {
                                        BitBlt(
                                            mdc,
                                            r.left,
                                            r.top,
                                            r.right - r.left,
                                            r.bottom - r.top,
                                            s.base.dc,
                                            r.left,
                                            r.top,
                                            SRCCOPY,
                                        );
                                        let pen = CreatePen(PS_SOLID as i32, 2, glass::ACCENT);
                                        let op = SelectObject(mdc, pen as *mut _);
                                        let ob = SelectObject(mdc, GetStockObject(NULL_BRUSH as i32));
                                        Rectangle(mdc, r.left, r.top, r.right, r.bottom);
                                        SelectObject(mdc, op);
                                        SelectObject(mdc, ob);
                                        DeleteObject(pen as *mut _);

                                        // 尺寸角标（Claude 深色终端胶囊）
                                        let rw = (r.right - r.left) & !1;
                                        let rh = (r.bottom - r.top) & !1;
                                        let (ow, oh) = recorder::compute_output_size(
                                            rw.max(16) as u32,
                                            rh.max(16) as u32,
                                            &s.cfg.rec_scale,
                                        );
                                        let badge = if ow != rw as u32 || oh != rh as u32 {
                                            format!("{rw}×{rh} → {ow}×{oh} · {}fps · {}", s.cfg.rec_fps, engine_short_label(&s.cfg.rec_engine))
                                        } else {
                                            format!("{ow}×{oh} · {}fps · {}", s.cfg.rec_fps, engine_short_label(&s.cfg.rec_engine))
                                        };
                                        let bw = sp(250);
                                        let bh = sp(26);
                                        let by = if r.top >= bh + 6 { r.top - bh - 4 } else { r.top + 6 };
                                        let br = glass::rect(r.left, by, r.left + bw, by + bh);
                                        glass::round_panel(mdc, &br, sp(6), glass::TERM_BG, None);
                                        glass::draw_text(mdc, &badge, &br, glass::TERM_INK, sf.small, true);

                                        if s.phase == SPhase::Selected {
                                            let hb = CreateSolidBrush(glass::ACCENT);
                                            for p in handle_points(&r) {
                                                let hr = glass::rect(p.x - 4, p.y - 4, p.x + 4, p.y + 4);
                                                FillRect(mdc, &hr, hb);
                                            }
                                            DeleteObject(hb as *mut _);
                                        }
                                    }
                                }

                                if s.phase == SPhase::Selecting {
                                    let (box_r, bfs, bcfg, bcls) = top_hint_layout(&s, scale);
                                    glass::card_shadow(mdc, &box_r, sp(10));
                                    glass::round_panel(mdc, &box_r, sp(10), glass::BG, Some(glass::CARD_BORDER));
                                    let tr = glass::rect(box_r.left + sp(14), box_r.top, bfs.left - sp(8), box_r.bottom);
                                    glass::draw_text(mdc, "拖拽框选或点击窗口选择录屏区域", &tr, glass::TEXT, sf.small, false);

                                    let fs_fill = if s.bar_hover == Some(BarHit::Fullscreen) {
                                        glass::ACCENT_HOVER
                                    } else {
                                        glass::ACCENT
                                    };
                                    glass::round_panel(mdc, &bfs, sp(7), fs_fill, None);
                                    glass::draw_text(mdc, "全屏录制", &bfs, glass::ACCENT_TEXT, sf.small, true);
                                    draw_seg_btn(mdc, &bcfg, "设置", false, s.bar_hover == Some(BarHit::Settings), sf.small, scale);
                                    draw_seg_btn(mdc, &bcls, "取消", false, s.bar_hover == Some(BarHit::Cancel), sf.small, scale);
                                } else if let Some((bar_r, items)) = bar_layout(&s, scale) {
                                    glass::card_shadow(mdc, &bar_r, sp(10));
                                    glass::round_panel(mdc, &bar_r, sp(10), glass::BG, Some(glass::CARD_BORDER));
                                    for (hi, rc, txt) in items {
                                        let hovered = s.bar_hover == Some(hi);
                                        match hi {
                                            BarHit::Start => {
                                                let fill = if hovered {
                                                    glass::ACCENT_HOVER
                                                } else {
                                                    glass::ACCENT
                                                };
                                                glass::round_panel(mdc, &rc, sp(7), fill, None);
                                                glass::draw_dot(
                                                    mdc,
                                                    rc.left + sp(17),
                                                    (rc.top + rc.bottom) / 2,
                                                    sp(4).max(3),
                                                    glass::ACCENT_TEXT,
                                                );
                                                glass::draw_text(
                                                    mdc,
                                                    &txt,
                                                    &glass::rect(rc.left + sp(24), rc.top, rc.right - sp(6), rc.bottom),
                                                    glass::ACCENT_TEXT,
                                                    sf.small,
                                                    true,
                                                );
                                            }
                                            BarHit::Fullscreen => {
                                                let fill = if hovered {
                                                    glass::ACCENT_SOFT
                                                } else {
                                                    glass::CARD
                                                };
                                                glass::round_panel(mdc, &rc, sp(7), fill, Some(glass::ACCENT));
                                                glass::draw_text(mdc, &txt, &rc, glass::ACCENT, sf.small, true);
                                            }
                                            BarHit::Cursor => {
                                                let on = s.cfg.rec_cursor;
                                                let fill = if on {
                                                    glass::ACCENT_SOFT
                                                } else if hovered {
                                                    glass::HOVER
                                                } else {
                                                    glass::CARD
                                                };
                                                let border = if on {
                                                    glass::ACCENT
                                                } else {
                                                    glass::CARD_BORDER
                                                };
                                                glass::round_panel(mdc, &rc, sp(7), fill, Some(border));
                                                let csz = sp(14);
                                                let bx = rc.left + sp(10);
                                                let by = (rc.top + rc.bottom - csz) / 2;
                                                glass::draw_checkbox(
                                                    mdc,
                                                    &glass::rect(bx, by, bx + csz, by + csz),
                                                    on,
                                                    hovered,
                                                    scale,
                                                );
                                                glass::draw_text(
                                                    mdc,
                                                    &txt,
                                                    &glass::rect(bx + csz + sp(6), rc.top, rc.right - sp(6), rc.bottom),
                                                    if on { glass::ACCENT } else { glass::DIM },
                                                    sf.small,
                                                    false,
                                                );
                                            }
                                            _ => {
                                                draw_seg_btn(mdc, &rc, &txt, false, hovered, sf.small, scale);
                                            }
                                        }
                                    }
                                }
                            });
                        }
                    }
                    unsafe { EndPaint(h, &mut ps) };
                    0
                }
                _ => unsafe { glass::call_orig(so.get(), h, msg, w, l) },
            }
        });
        sel_orig.set(unsafe { glass::install_hook(select_hwnd, sel_hook) });

        Rc::new(Self {
            select_win,
            select_hwnd,
            select_state,
            border_win,
            border_hwnd,
            hud_win,
            hud_hwnd,
            hud_state,
            cfg_win,
            cfg_hwnd,
            cfg_state,
            _cfg_edits: [e_ext, e_args, e_dir],
            _fonts: fonts,
            cfg_ctrls,
            get_autostart: cbs.get_autostart,
            start_rec_fn,
        })
    }

    pub fn is_recording(&self) -> bool {
        self.hud_state.borrow().handle.is_some()
    }

    pub fn stop_if_recording(&self) {
        if !self.is_recording() {
            return;
        }
        unsafe {
            KillTimer(self.hud_hwnd, TIMER_HUD_POLL);
            ShowWindow(self.hud_hwnd, SW_HIDE);
            ShowWindow(self.border_hwnd, SW_HIDE);
        }
        let (handle_opt, open_after) = {
            let mut s = self.hud_state.borrow_mut();
            (s.handle.take(), s.open_after)
        };
        if let Some(handle) = handle_opt {
            match handle.stop_and_wait() {
                Ok(path) => {
                    if open_after {
                        open_explorer_select(&path);
                    }
                }
                Err(e) => show_error_box(self.hud_hwnd, "RR 录屏失败", &e),
            }
        }
    }

    /// 热键或菜单触发：正在录屏则停止保存；选区开着则关闭；否则弹出区域录屏选区
    pub fn toggle_select_or_stop(&self, cfg: Config) {
        if self.is_recording() {
            self.stop_if_recording();
            return;
        }
        if self.select_state.borrow().active {
            let mut s = self.select_state.borrow_mut();
            s.active = false;
            unsafe {
                ShowWindow(self.select_hwnd, SW_HIDE);
                s.base.clear();
                s.dim.clear();
            }
            return;
        }
        let Some((img, vr)) = capture::capture_virtual_screen() else {
            return;
        };
        let dim = make_dim_image(&img);
        {
            let mut s = self.select_state.borrow_mut();
            s.vx = vr.left;
            s.vy = vr.top;
            s.vw = vr.right - vr.left;
            s.vh = vr.bottom - vr.top;
            unsafe {
                s.base.set(&img);
                s.dim.set(&dim);
            }
            s.phase = SPhase::Selecting;
            s.hover = None;
            s.sel = None;
            s.drag = None;
            s.bar_hover = None;
            s.bar_press = None;
            s.cfg = cfg;
            s.active = true;
        }
        unsafe {
            SetWindowPos(
                self.select_hwnd,
                HWND_TOPMOST,
                vr.left,
                vr.top,
                vr.right - vr.left,
                vr.bottom - vr.top,
                SWP_SHOWWINDOW,
            );
            SetForegroundWindow(self.select_hwnd);
            InvalidateRect(self.select_hwnd, std::ptr::null(), FALSE);
        }
    }

    /// 直接录制鼠标所在显示器的完整屏幕（例如 2560×1440）
    pub fn start_fullscreen(&self, cfg: Config) {
        if self.is_recording() {
            self.stop_if_recording();
            return;
        }
        let mr = monitor_rect_under_cursor();
        let region = RecRegion {
            vx: mr.left,
            vy: mr.top,
            vw: mr.right - mr.left,
            vh: mr.bottom - mr.top,
        };
        (self.start_rec_fn)(region, cfg);
    }

    /// 打开统一「设置与快捷键」单页
    pub fn open_settings(&self, cfg: Config) {
        set_edit_text(self.cfg_ctrls.ext_path_edit, &cfg.rec_external_path);
        set_edit_text(self.cfg_ctrls.ext_args_edit, &cfg.rec_external_args);
        set_edit_text(self.cfg_ctrls.dir_edit, &cfg.rec_dir);
        {
            let mut s = self.cfg_state.borrow_mut();
            s.draft = cfg;
            s.autostart = (self.get_autostart)();
        }
        unsafe {
            let mr = monitor_rect_under_cursor();
            let mut wr: RECT = std::mem::zeroed();
            winapi::um::winuser::GetWindowRect(self.cfg_hwnd, &mut wr);
            let w = wr.right - wr.left;
            let h = wr.bottom - wr.top;
            let x = mr.left + ((mr.right - mr.left) - w) / 2;
            let y = mr.top + ((mr.bottom - mr.top) - h) / 2;
            SetWindowPos(
                self.cfg_hwnd,
                HWND_TOPMOST,
                x,
                y,
                0,
                0,
                0x0001 | SWP_SHOWWINDOW,
            );
            SetForegroundWindow(self.cfg_hwnd);
            InvalidateRect(self.cfg_hwnd, std::ptr::null(), FALSE);
        }
    }

    pub fn sync_hotkey(&self, target: HotkeyTarget, hk: &str) {
        {
            let mut s = self.cfg_state.borrow_mut();
            match target {
                HotkeyTarget::Translate => s.draft.hotkey = hk.to_string(),
                HotkeyTarget::Snip => s.draft.snip_hotkey = hk.to_string(),
                HotkeyTarget::Record => s.draft.rec_hotkey = hk.to_string(),
                HotkeyTarget::ShowMain => s.draft.show_hotkey = hk.to_string(),
                HotkeyTarget::OpenSettings => s.draft.settings_hotkey = hk.to_string(),
            }
        }
        if target == HotkeyTarget::Record {
            self.select_state.borrow_mut().cfg.rec_hotkey = hk.to_string();
        }
        unsafe {
            InvalidateRect(self.cfg_hwnd, std::ptr::null(), FALSE);
        }
    }
}
