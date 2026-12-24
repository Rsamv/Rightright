// 右键翻译 —— 全局快捷键划词翻译 + 链接跳转 + 共享划词记忆，浅色 Fluent 原生 Win32 界面，托盘常驻。
#![windows_subsystem = "windows"]

use rr::{config, glass, hkcap, memory, prompt, recui, snip, translate};

use config::{Config, LANGS};
use glass::{Hit, Layout};
use native_windows_gui as nwg;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use winapi::shared::minwindef::{FALSE, HKEY, LPARAM, LRESULT, TRUE, UINT, WPARAM};
use winapi::shared::windef::{HDC, HICON, HWND, RECT};
use winapi::shared::winerror::ERROR_ALREADY_EXISTS;
use winapi::um::uxtheme::SetWindowTheme;
use winapi::um::wingdi::{CreateRectRgn, SetBkColor, SetTextColor};
use winapi::um::winnt::{KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ};
use winapi::um::winreg::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER,
};
use winapi::um::winuser::{
    BeginPaint, DrawIconEx, EndPaint, FillRect, GetClientRect, GetDpiForSystem,
    GetForegroundWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW, InvalidateRect,
    KillTimer, LoadCursorW, MoveWindow, RegisterHotKey, ReleaseCapture, ScreenToClient,
    SendMessageW, SetCapture, SetCursor, SetForegroundWindow, SetProcessDPIAware, SetTimer,
    SetWindowLongW, SetWindowPos, SetWindowRgn, ShowWindow, TrackMouseEvent, UnregisterHotKey,
    GWL_EXSTYLE, GWL_STYLE, IDC_HAND, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, PAINTSTRUCT,
    SWP_FRAMECHANGED, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, TRACKMOUSEEVENT, TME_LEAVE,
    VK_ESCAPE, VK_F1, VK_RETURN, VK_SPACE, VK_TAB, WM_HOTKEY, WM_SETFONT, WM_SETTEXT, WM_TIMER,
    WS_BORDER, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_MINIMIZEBOX, WS_POPUP,
};

const DI_NORMAL: u32 = 0x0003;
const HOTKEY_ID: i32 = 1;
const DEFAULT_HOTKEY: &str = "ctrl+shift+t";
const HOTKEY_ID_SNIP: i32 = 2;
const DEFAULT_SNIP_HOTKEY: &str = "ctrl+shift+a";
const HOTKEY_ID_REC: i32 = 3;
const DEFAULT_REC_HOTKEY: &str = "ctrl+shift+r";
const HOTKEY_ID_SHOW: i32 = 4;
const HOTKEY_ID_SETTINGS: i32 = 5;
const EN_CHANGE_CODE: u16 = 0x0300;
const EM_GETSEL_MSG: UINT = 0x00B0;

struct State {
    cfg: Config,
    latest_id: u64,
    hover: Option<Hit>,
    press: Option<Hit>,
    displayed_key: Option<String>,
    displayed_lang: Option<String>,
    last_source_title: Option<String>,
    primary_out: String,
    in_memory: bool,
    mem_badge: String,
}

enum NoticePayload {
    Translation {
        id: u64,
        norm_key: String,
        target_lang: String,
        res: Result<
            (
                String,
                Option<(memory::MemoryEntry, Vec<memory::MemoryMeaning>)>,
            ),
            String,
        >,
    },
    TouchDone {
        id: u64,
        norm_key: String,
        target_lang: String,
        entry: memory::MemoryEntry,
        meanings: Vec<memory::MemoryMeaning>,
    },
}

struct Shared {
    queue: Mutex<Vec<NoticePayload>>,
    next_id: AtomicU64,
}

impl Shared {
    fn push(&self, item: NoticePayload) {
        self.queue.lock().unwrap().push(item);
    }

    fn drain(&self) -> Vec<NoticePayload> {
        let mut g = self.queue.lock().unwrap();
        std::mem::take(&mut *g)
    }
}

fn detect_url(t: &str) -> Option<String> {
    // 纯链接才弹确认窗：前后有空格或杂字符一律不算
    let s = t;
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        Some(s.to_string())
    } else if s.starts_with("www.") && s.contains('.') {
        Some(format!("https://{s}"))
    } else {
        None
    }
}

fn lang_name(code: &str) -> &'static str {
    LANGS.iter().find(|(_, c)| *c == code).map(|(n, _)| *n).unwrap_or("简体中文")
}

fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut vk = 0u32;
    for part in s.split('+') {
        let p = part.trim().to_ascii_lowercase();
        match p.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL as u32,
            "shift" => mods |= MOD_SHIFT as u32,
            "alt" => mods |= MOD_ALT as u32,
            "win" | "meta" | "super" => mods |= MOD_WIN as u32,
            "" => {}
            _ => {
                if vk != 0 {
                    return None;
                }
                vk = match p.as_str() {
                    "space" => VK_SPACE as u32,
                    "tab" => VK_TAB as u32,
                    "enter" | "return" => VK_RETURN as u32,
                    "esc" | "escape" => VK_ESCAPE as u32,
                    _ => {
                        if p.len() == 1 {
                            let c = p.chars().next().unwrap();
                            if c.is_ascii_alphabetic() {
                                c.to_ascii_uppercase() as u32
                            } else if c.is_ascii_digit() {
                                c as u32
                            } else {
                                return None;
                            }
                        } else if p.starts_with('f') {
                            let n: u32 = p[1..].parse().ok()?;
                            if (1..=12).contains(&n) {
                                VK_F1 as u32 + n - 1
                            } else {
                                return None;
                            }
                        } else {
                            return None;
                        }
                    }
                };
            }
        }
    }
    if vk == 0 {
        None
    } else {
        Some((mods, vk))
    }
}

// 编辑框自带客户区边线，用内缩 2px 的窗口区域裁掉，露出卡片白底
fn trim_edit_border(h: HWND, w: i32, hgt: i32) {
    unsafe {
        let rgn = CreateRectRgn(2, 2, w - 2, hgt - 2);
        SetWindowRgn(h, rgn, TRUE);
    }
}

fn window_text(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h);
        if n <= 0 {
            return String::new();
        }
        let mut buf: Vec<u16> = vec![0; (n + 1) as usize];
        let got = GetWindowTextW(h, buf.as_mut_ptr(), n + 1);
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

fn foreground_window_title(self_hwnd: HWND) -> Option<String> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == self_hwnd {
            return None;
        }
        let title = window_text(fg);
        let trimmed = title.trim();
        if trimmed.is_empty() || trimmed == "RR" {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

fn set_edit_text(h: HWND, s: &str) {
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { SendMessageW(h, WM_SETTEXT, 0, w.as_ptr() as LPARAM) };
}

fn to_crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n")
}

fn copy_text_from_output(h_out: HWND, primary_out: &str) -> String {
    let mut start: u32 = 0;
    let mut end: u32 = 0;
    unsafe {
        SendMessageW(
            h_out,
            EM_GETSEL_MSG,
            &mut start as *mut u32 as WPARAM,
            &mut end as *mut u32 as LPARAM,
        );
    }
    let full = window_text(h_out);
    if end > start {
        let units: Vec<u16> = full.encode_utf16().collect();
        let s = (start as usize).min(units.len());
        let e = (end as usize).min(units.len());
        if e > s {
            return String::from_utf16_lossy(&units[s..e]);
        }
    }
    if !primary_out.trim().is_empty() {
        to_crlf(primary_out)
    } else {
        full
    }
}

fn format_badge(entry: &memory::MemoryEntry) -> String {
    format!(
        "已记忆 · 第 {} 次查询（J:{} / RR:{}）",
        entry.lookup_count, entry.jadense_lookup_count, entry.rr_lookup_count
    )
}

fn format_meaning_tag(m: &memory::MemoryMeaning) -> String {
    let mut parts = vec![match m.source_app {
        memory::MemorySourceApp::Jadense => "Jadense".to_string(),
        memory::MemorySourceApp::Rr => "RR".to_string(),
    }];
    if let Some(title) = m.source_title.as_deref().filter(|t| !t.trim().is_empty()) {
        let short: String = title.chars().take(28).collect();
        let ellip = if title.chars().count() > 28 { "…" } else { "" };
        parts.push(format!("《{short}{ellip}》"));
    }
    if let Some(page) = m.source_page.as_deref().filter(|p| !p.trim().is_empty()) {
        if page.starts_with("p.") {
            parts.push(page.to_string());
        } else {
            parts.push(format!("p.{page}"));
        }
    }
    if m.count > 1 {
        parts.push(format!("×{}", m.count));
    }
    parts.join(" · ")
}

fn format_memory_display(
    meanings: &[memory::MemoryMeaning],
    entry: &memory::MemoryEntry,
) -> (String, String) {
    let primary = meanings
        .first()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    if meanings.len() <= 1 && entry.analysis.is_none() {
        return (primary.clone(), to_crlf(&primary));
    }

    let mut out = to_crlf(&primary);
    if meanings.len() > 1 {
        out.push_str(&format!("\r\n\r\n──── 多义项（共 {} 条）────", meanings.len()));
        for (i, m) in meanings.iter().enumerate() {
            out.push_str(&format!(
                "\r\n{}. {}  [{}]",
                i + 1,
                to_crlf(&m.text),
                format_meaning_tag(m)
            ));
        }
    }
    if let Some(analysis) = &entry.analysis {
        out.push_str("\r\n\r\n──── 句子拆解 ────");
        if let Some(summary) = &analysis.summary {
            out.push_str(&format!("\r\n小结：{}", to_crlf(summary)));
        }
        if !analysis.terms.is_empty() {
            let terms: Vec<String> = analysis
                .terms
                .iter()
                .map(|t| format!("{}（{}）", t.source, t.target))
                .collect();
            out.push_str(&format!("\r\n词汇：{}", terms.join("、")));
        }
        for p in &analysis.patterns {
            out.push_str(&format!("\r\n句型：{} — {}", p.template, p.usage));
        }
    }
    (primary, out)
}

fn paint(hdc: HDC, st: &State, l: &Layout, f: &glass::Fonts, hicon: HICON, scale: f32) {
    let s = |v: i32| glass::px(v, scale);
    let ib = s(18);
    let io = (ib - 24) / 2;
    unsafe { DrawIconEx(hdc, s(16) + io, s(14) + io, hicon, 24, 24, 0, std::ptr::null_mut(), DI_NORMAL) };
    let title_r = glass::rect(s(42), s(12), l.btn_menu.left - s(4), s(40));
    glass::draw_text(hdc, "RR", &title_r, glass::TEXT, f.title, false);
    if st.hover == Some(Hit::Close) {
        glass::round_panel(hdc, &l.close, s(8), glass::HOVER, None);
    }
    glass::draw_close_x(
        hdc,
        (l.close.left + l.close.right) / 2,
        (l.close.top + l.close.bottom) / 2,
        s(5),
        glass::DIM,
    );
    if st.hover == Some(Hit::Menu) {
        glass::round_panel(hdc, &l.btn_menu, s(8), glass::HOVER, None);
    }
    glass::draw_text(hdc, "⋯", &l.btn_menu, glass::DIM, f.bold, true);

    let lbl_r = glass::rect(s(16), s(46), s(86), s(74));
    glass::draw_text(hdc, "目标语言", &lbl_r, glass::DIM, f.small, false);
    let pill_fill = if st.hover == Some(Hit::Pill) { glass::HOVER } else { glass::CARD };
    glass::round_panel(hdc, &l.pill, s(14), pill_fill, Some(glass::CARD_BORDER));
    let pill_text = format!("{}  ▾", lang_name(&st.cfg.target_lang));
    let pill_inner = glass::rect(l.pill.left + s(12), l.pill.top, l.pill.right - s(12), l.pill.bottom);
    glass::draw_text(hdc, &pill_text, &pill_inner, glass::TEXT, f.body, false);

    let mem_fill = if st.hover == Some(Hit::OpenMemory) { glass::HOVER } else { glass::CARD };
    let mem_color = if st.cfg.reading_memory_enabled { glass::ACCENT } else { glass::DIM };
    glass::round_panel(hdc, &l.btn_memory, s(14), mem_fill, Some(glass::CARD_BORDER));
    glass::draw_text(hdc, "记忆库 ↗", &l.btn_memory, mem_color, f.small, true);

    glass::card_shadow(hdc, &l.src_card, s(10));
    glass::round_panel(hdc, &l.src_card, s(10), glass::CARD, Some(glass::CARD_BORDER));
    let src_lbl = glass::rect(l.src_card.left + s(12), l.src_card.top + s(6), l.src_card.right - s(12), l.src_card.top + s(24));
    glass::draw_text(hdc, "原文", &src_lbl, glass::DIM, f.small, false);

    glass::card_shadow(hdc, &l.out_card, s(10));
    glass::round_panel(hdc, &l.out_card, s(10), glass::CARD, Some(glass::CARD_BORDER));
    let out_lbl = glass::rect(l.out_card.left + s(12), l.out_card.top + s(6), l.out_card.left + s(58), l.out_card.top + s(24));
    glass::draw_text(hdc, "译文", &out_lbl, glass::DIM, f.small, false);
    if !st.mem_badge.is_empty() {
        let badge_r = glass::rect(l.out_card.left + s(58), l.out_card.top + s(6), l.out_card.right - s(12), l.out_card.top + s(24));
        let badge_color = if st.in_memory { glass::ACCENT } else { glass::DIM };
        glass::draw_text_right(hdc, &st.mem_badge, &badge_r, badge_color, f.small);
    }

    let (rem_fill, rem_border, rem_text) = if st.in_memory {
        let hovered = st.hover == Some(Hit::RemoveMemory);
        let pressed = st.press == Some(Hit::RemoveMemory);
        let fill = if pressed {
            glass::DANGER_SOFT
        } else if hovered {
            glass::HOVER
        } else {
            glass::BTN2
        };
        let txt = if hovered || pressed { glass::DANGER } else { glass::BTN2_TEXT };
        (fill, glass::BTN2_BORDER, txt)
    } else {
        (glass::BG, glass::CARD_BORDER, glass::rgb(180, 174, 165))
    };
    glass::round_panel(hdc, &l.btn_remove, s(8), rem_fill, Some(rem_border));
    glass::draw_text(hdc, "移出记忆", &l.btn_remove, rem_text, f.small, true);

    let tr_fill = if st.hover == Some(Hit::Translate) { glass::HOVER } else { glass::BTN2 };
    let tr_label = if st.in_memory || !st.primary_out.is_empty() {
        "重新翻译"
    } else {
        "翻译"
    };
    glass::round_panel(hdc, &l.btn_translate, s(8), tr_fill, Some(glass::BTN2_BORDER));
    glass::draw_text(hdc, tr_label, &l.btn_translate, glass::BTN2_TEXT, f.bold, true);

    let copy_fill = if st.press == Some(Hit::Copy) {
        glass::ACCENT_HOVER
    } else if st.hover == Some(Hit::Copy) {
        glass::rgb(190, 92, 58)
    } else {
        glass::ACCENT
    };
    glass::round_panel(hdc, &l.btn_copy, s(8), copy_fill, None);
    glass::draw_text(hdc, "复制译文", &l.btn_copy, glass::ACCENT_TEXT, f.bold, true);
}

const AUTOSTART_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_NAME: &str = "RR";
const WM_APP_SHOW: UINT = 0x0400 + 200;
const TIMER_TRAY_RETRY: usize = 9001;

fn open_run_key(write: bool) -> Option<HKEY> {
    unsafe {
        let sub: Vec<u16> = AUTOSTART_KEY.encode_utf16().chain(std::iter::once(0)).collect();
        let mut h: HKEY = std::ptr::null_mut();
        let access = if write { KEY_SET_VALUE } else { KEY_QUERY_VALUE };
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut h) == 0 {
            Some(h)
        } else {
            None
        }
    }
}

fn autostart_enabled() -> bool {
    unsafe {
        let Some(h) = open_run_key(false) else { return false; };
        let name: Vec<u16> = AUTOSTART_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ty = 0u32;
        let mut buf = [0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            h,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut len,
        );
        RegCloseKey(h);
        rc == 0 && ty == REG_SZ
    }
}

fn set_autostart(on: bool) {
    unsafe {
        let Some(h) = open_run_key(true) else { return; };
        let name: Vec<u16> = AUTOSTART_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let val = format!("\"{}\" --silent", exe.display());
                let wide: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
                RegSetValueExW(
                    h,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr() as *const u8,
                    (wide.len() * 2) as u32,
                );
            }
        } else {
            RegDeleteValueW(h, name.as_ptr());
        }
        RegCloseKey(h);
    }
}

fn main() {
    let silent = std::env::args().any(|a| a == "--silent");
    unsafe {
        let mname: Vec<u16> = "Local\\RR_SingleInstance\0".encode_utf16().collect();
        let _mutex = winapi::um::synchapi::CreateMutexW(std::ptr::null_mut(), TRUE, mname.as_ptr());
        if winapi::um::errhandlingapi::GetLastError() == ERROR_ALREADY_EXISTS {
            if !silent {
                let title: Vec<u16> = "RR\0".encode_utf16().collect();
                let prev = winapi::um::winuser::FindWindowW(std::ptr::null(), title.as_ptr());
                if !prev.is_null() {
                    winapi::um::winuser::PostMessageW(prev, WM_APP_SHOW, 0, 0);
                }
            }
            return;
        }
    }

    unsafe { SetProcessDPIAware() };
    let scale = unsafe { GetDpiForSystem() } as f32 / 96.0;
    nwg::init().expect("初始化 Win32 GUI 失败");
    let _ = nwg::Font::set_global_family("Microsoft YaHei UI");

    let cfg = config::load();

    let mut window = nwg::Window::default();
    let mut icon = nwg::Icon::default();
    let mut tray_menu = nwg::Menu::default();
    let mut mi_show = nwg::MenuItem::default();
    let mut mi_snip = nwg::MenuItem::default();
    let mut mi_rec_region = nwg::MenuItem::default();
    let mut mi_rec_full = nwg::MenuItem::default();
    let mut mi_mem_open = nwg::MenuItem::default();
    let mut mi_rec_dir = nwg::MenuItem::default();
    let mut mi_settings = nwg::MenuItem::default();
    let mut mi_exit = nwg::MenuItem::default();
    let mut sep1 = nwg::MenuSeparator::default();
    let mut sep2 = nwg::MenuSeparator::default();
    let mut sep3 = nwg::MenuSeparator::default();
    let mut sep4 = nwg::MenuSeparator::default();
    let mut notice = nwg::Notice::default();
    let mut txt_src = nwg::TextBox::default();
    let mut txt_out = nwg::TextBox::default();
    let mut lang_menu = nwg::Menu::default();
    let mut lang_items: Vec<nwg::MenuItem> = (0..LANGS.len()).map(|_| nwg::MenuItem::default()).collect();

    if nwg::Icon::builder().source_embed_id(1).build(&mut icon).is_err() {
        nwg::Icon::builder().source_system(Some(nwg::OemIcon::Sample)).build(&mut icon).unwrap();
    }

    nwg::Window::builder()
        .flags(nwg::WindowFlags::WINDOW)
        .size((glass::px(500, scale), glass::px(388, scale)))
        .position((500, 320))
        .title("RR")
        .icon(Some(&icon))
        .build(&mut window)
        .unwrap();

    let hwnd = window.handle.hwnd().unwrap();
    unsafe {
        SetWindowLongW(hwnd, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN | WS_MINIMIZEBOX) as i32);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(hwnd, GWL_EXSTYLE, (ex | WS_EX_APPWINDOW) as i32);
        SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOZORDER | 0x0002 | 0x0001);
        glass::force_window_icons(hwnd);
        if silent {
            ShowWindow(hwnd, SW_HIDE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }
    }
    glass::apply_round_corners(hwnd);

    let tb_flags = nwg::TextBoxFlags::VISIBLE | nwg::TextBoxFlags::VSCROLL;
    nwg::TextBox::builder().parent(&window).position((0, 0)).size((10, 10)).flags(tb_flags).text("").build(&mut txt_src).unwrap();
    nwg::TextBox::builder().parent(&window).position((0, 0)).size((10, 10)).flags(tb_flags).readonly(true).text("").build(&mut txt_out).unwrap();
    let h_src = txt_src.handle.hwnd().unwrap();
    let h_out = txt_out.handle.hwnd().unwrap();

    let fonts = glass::Fonts::new(scale);
    let no_theme: Vec<u16> = vec![0];
    unsafe {
        for h in [h_src, h_out] {
            let s = GetWindowLongW(h, GWL_STYLE);
            SetWindowLongW(h, GWL_STYLE, s & !(WS_BORDER as i32));
            let e = GetWindowLongW(h, GWL_EXSTYLE);
            SetWindowLongW(h, GWL_EXSTYLE, e & !(WS_EX_CLIENTEDGE as i32));
            SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOZORDER | 0x0002 | 0x0001);
            SetWindowTheme(h, no_theme.as_ptr(), no_theme.as_ptr());
            SendMessageW(h, WM_SETFONT, fonts.body as WPARAM, TRUE as LPARAM);
        }
    }

    let tray_ok = unsafe { glass::tray_recreate(hwnd, "RR · 快捷键翻译 / 截图 / 录屏") };
    if !tray_ok {
        unsafe { SetTimer(hwnd, TIMER_TRAY_RETRY, 2000, None) };
    }
    nwg::Menu::builder().parent(&window).popup(true).build(&mut tray_menu).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("显示主窗口").build(&mut mi_show).unwrap();
    nwg::MenuSeparator::builder().parent(&tray_menu).build(&mut sep1).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("截图 / OCR").build(&mut mi_snip).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("区域录屏").build(&mut mi_rec_region).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("全屏录屏").build(&mut mi_rec_full).unwrap();
    nwg::MenuSeparator::builder().parent(&tray_menu).build(&mut sep2).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("打开划词记忆库.md").build(&mut mi_mem_open).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("打开录屏目录").build(&mut mi_rec_dir).unwrap();
    nwg::MenuSeparator::builder().parent(&tray_menu).build(&mut sep3).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("设置与快捷键…").build(&mut mi_settings).unwrap();
    nwg::MenuSeparator::builder().parent(&tray_menu).build(&mut sep4).unwrap();
    nwg::MenuItem::builder().parent(&tray_menu).text("退出").build(&mut mi_exit).unwrap();

    nwg::Menu::builder().parent(&window).popup(true).build(&mut lang_menu).unwrap();
    for (i, item) in lang_items.iter_mut().enumerate() {
        nwg::MenuItem::builder().parent(&lang_menu).text(LANGS[i].0).build(item).unwrap();
    }
    let lang_handles: Vec<nwg::ControlHandle> = lang_items.iter().map(|m| m.handle).collect();
    let tray_menu_rc = Rc::new(RefCell::new(Some(tray_menu)));

    nwg::Notice::builder().parent(&window).build(&mut notice).unwrap();

    let (mods, vk) = parse_hotkey(&cfg.hotkey).unwrap_or(((MOD_CONTROL | MOD_SHIFT) as u32, 'T' as u32));
    unsafe { RegisterHotKey(hwnd, HOTKEY_ID, mods, vk) };
    let (smods, svk) = parse_hotkey(&cfg.snip_hotkey).or_else(|| parse_hotkey(DEFAULT_SNIP_HOTKEY)).unwrap();
    unsafe { RegisterHotKey(hwnd, HOTKEY_ID_SNIP, smods, svk) };
    let (rmods, rvk) = parse_hotkey(&cfg.rec_hotkey).or_else(|| parse_hotkey(DEFAULT_REC_HOTKEY)).unwrap();
    unsafe { RegisterHotKey(hwnd, HOTKEY_ID_REC, rmods, rvk) };
    if let Some((m, v)) = parse_hotkey(&cfg.show_hotkey) {
        unsafe { RegisterHotKey(hwnd, HOTKEY_ID_SHOW, m, v) };
    }
    if let Some((m, v)) = parse_hotkey(&cfg.settings_hotkey) {
        unsafe { RegisterHotKey(hwnd, HOTKEY_ID_SETTINGS, m, v) };
    }

    let link_prompt = prompt::Prompt::new(scale, &icon);
    let state = Rc::new(RefCell::new(State {
        cfg,
        latest_id: 0,
        hover: None,
        press: None,
        displayed_key: None,
        displayed_lang: None,
        last_source_title: None,
        primary_out: String::new(),
        in_memory: false,
        mem_badge: String::new(),
    }));
    let shared = Arc::new(Shared {
        queue: Mutex::new(Vec::new()),
        next_id: AtomicU64::new(0),
    });
    let notice_sender = notice.sender();

    let h_window = window.handle;
    let h_notice = notice.handle;
    let h_show = mi_show.handle;
    let h_snip = mi_snip.handle;
    let h_rec_region = mi_rec_region.handle;
    let h_rec_full = mi_rec_full.handle;
    let h_mem_open = mi_mem_open.handle;
    let h_rec_dir = mi_rec_dir.handle;
    let h_settings = mi_settings.handle;
    let h_exit = mi_exit.handle;

    let mut cr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut cr) };
    let l0 = glass::layout(cr.right, cr.bottom, scale);
    unsafe {
        MoveWindow(h_src, l0.src_edit.left, l0.src_edit.top, l0.src_edit.right - l0.src_edit.left, l0.src_edit.bottom - l0.src_edit.top, TRUE);
        MoveWindow(h_out, l0.out_edit.left, l0.out_edit.top, l0.out_edit.right - l0.out_edit.left, l0.out_edit.bottom - l0.out_edit.top, TRUE);
        trim_edit_border(h_src, l0.src_edit.right - l0.src_edit.left, l0.src_edit.bottom - l0.src_edit.top);
        trim_edit_border(h_out, l0.out_edit.right - l0.out_edit.left, l0.out_edit.bottom - l0.out_edit.top);
    }

    let redraw = move || unsafe { InvalidateRect(hwnd, std::ptr::null(), FALSE) };

    let open_memory_md: Rc<dyn Fn(bool)> = {
        let om_state = state.clone();
        Rc::new(move |dir_only: bool| {
            let dir = om_state.borrow().cfg.effective_reading_memory_dir();
            if let Ok(md_path) = memory::ensure_initialized(&dir) {
                let target = if dir_only { &dir } else { &md_path };
                let _ = open::that(target);
            } else {
                let _ = open::that(&dir);
            }
        })
    };

    // 查词/翻译核心流程：(原文, 是否强制重新翻译, 可选来源窗口标题)
    let tt_state = state.clone();
    let tt_shared = shared.clone();
    let tt_sender = notice_sender.clone();
    let translate_text: Rc<dyn Fn(String, bool, Option<String>)> =
        Rc::new(move |text: String, force_refresh: bool, source_title: Option<String>| {
            if text.trim().is_empty() {
                return;
            }
            let norm_key = memory::normalize_key(&text);
            let id = tt_shared.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let (lang, mem_enabled, mem_dir) = {
                let mut s = tt_state.borrow_mut();
                s.latest_id = id;
                s.displayed_key = Some(norm_key.clone());
                s.displayed_lang = Some(s.cfg.target_lang.clone());
                s.last_source_title = source_title.clone();
                (
                    s.cfg.target_lang.clone(),
                    s.cfg.reading_memory_enabled,
                    s.cfg.effective_reading_memory_dir(),
                )
            };

            if mem_enabled && !force_refresh {
                if let Some(hit) = memory::lookup(&mem_dir, &text, &lang) {
                    let mut optimistic = hit.entry.clone();
                    optimistic.lookup_count += 1;
                    optimistic.rr_lookup_count += 1;
                    let (primary, disp) = format_memory_display(&hit.meanings, &optimistic);
                    {
                        let mut s = tt_state.borrow_mut();
                        s.primary_out = primary;
                        s.in_memory = true;
                        s.mem_badge = format_badge(&optimistic);
                    }
                    set_edit_text(h_out, &disp);
                    unsafe {
                        InvalidateRect(hwnd, std::ptr::null(), FALSE);
                        ShowWindow(hwnd, SW_SHOW);
                        SetForegroundWindow(hwnd);
                    }
                    let sh = tt_shared.clone();
                    let sender = tt_sender.clone();
                    let text_bg = text;
                    let lang_bg = lang;
                    let key_bg = norm_key;
                    std::thread::spawn(move || {
                        if let Ok(Some(updated)) = memory::touch_hit(&mem_dir, &text_bg) {
                            let meanings = memory::find_meanings_for_language(&updated, &lang_bg);
                            sh.push(NoticePayload::TouchDone {
                                id,
                                norm_key: key_bg,
                                target_lang: lang_bg,
                                entry: updated,
                                meanings,
                            });
                            sender.notice();
                        }
                    });
                    return;
                }
            }

            {
                let mut s = tt_state.borrow_mut();
                s.primary_out.clear();
                s.in_memory = false;
                s.mem_badge = if force_refresh {
                    "重新翻译中…".to_string()
                } else {
                    String::new()
                };
            }
            set_edit_text(h_out, "翻译中…");
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), FALSE);
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
            }

            let sh = tt_shared.clone();
            let sender = tt_sender.clone();
            std::thread::spawn(move || {
                let res = match translate::translate(&text, &lang) {
                    Ok(translated) => {
                        let mem_rec = if mem_enabled {
                            memory::record_translation(
                                &mem_dir,
                                &text,
                                &translated,
                                &lang,
                                source_title.as_deref(),
                            )
                            .ok()
                            .map(|r| {
                                let ms = memory::find_meanings_for_language(&r.entry, &lang);
                                (r.entry, ms)
                            })
                        } else {
                            None
                        };
                        Ok((translated, mem_rec))
                    }
                    Err(e) => Err(e),
                };
                sh.push(NoticePayload::Translation {
                    id,
                    norm_key,
                    target_lang: lang,
                    res,
                });
                sender.notice();
            });
        });

    // 快捷键动作：抓取当前前台窗口标题，读剪贴板；纯链接弹确认窗，否则翻译
    let ca_tt = translate_text.clone();
    let clipboard_action: Rc<dyn Fn()> = Rc::new(move || {
        let win_title = foreground_window_title(hwnd);
        let text = match nwg::Clipboard::data_text(h_window) {
            Some(t) => t,
            None => return,
        };
        if text.trim().is_empty() {
            return;
        }
        if let Some(url) = detect_url(&text) {
            link_prompt.show(&url);
            return;
        }
        link_prompt.hide();
        set_edit_text(h_src, &text);
        ca_tt(text, false, win_title);
    });

    let snip = Rc::new(snip::Snip::new(scale, &icon));

    // 先准备五个热键捕获窗引用槽，供统一设置页调用
    let tr_hk_rc: Rc<RefCell<Option<Rc<hkcap::HkCap>>>> = Rc::new(RefCell::new(None));
    let snip_hk_rc: Rc<RefCell<Option<Rc<hkcap::HkCap>>>> = Rc::new(RefCell::new(None));
    let rec_hk_rc: Rc<RefCell<Option<Rc<hkcap::HkCap>>>> = Rc::new(RefCell::new(None));
    let show_hk_rc: Rc<RefCell<Option<Rc<hkcap::HkCap>>>> = Rc::new(RefCell::new(None));
    let settings_hk_rc: Rc<RefCell<Option<Rc<hkcap::HkCap>>>> = Rc::new(RefCell::new(None));

    let rec_cfg_state = state.clone();
    let rec_cfg_redraw = redraw.clone();
    let on_rec_cfg_save: Rc<dyn Fn(Config, bool)> = Rc::new(move |new_cfg, autostart| {
        {
            let mut s = rec_cfg_state.borrow_mut();
            s.cfg = new_cfg;
            config::save(&s.cfg);
        }
        set_autostart(autostart);
        rec_cfg_redraw();
    });
    let on_rec_hk_open: Rc<dyn Fn(recui::HotkeyTarget)> = {
        let tr = tr_hk_rc.clone();
        let sn = snip_hk_rc.clone();
        let rc_h = rec_hk_rc.clone();
        let sh_h = show_hk_rc.clone();
        let st_h = settings_hk_rc.clone();
        Rc::new(move |target| {
            let slot = match target {
                recui::HotkeyTarget::Translate => &tr,
                recui::HotkeyTarget::Snip => &sn,
                recui::HotkeyTarget::Record => &rc_h,
                recui::HotkeyTarget::ShowMain => &sh_h,
                recui::HotkeyTarget::OpenSettings => &st_h,
            };
            if let Some(ref hk) = *slot.borrow() {
                hk.show();
            }
        })
    };
    let on_clear_hk: Rc<dyn Fn(recui::HotkeyTarget)> = {
        let clr_state = state.clone();
        Rc::new(move |target| {
            let mut s = clr_state.borrow_mut();
            match target {
                recui::HotkeyTarget::ShowMain => {
                    unsafe { UnregisterHotKey(hwnd, HOTKEY_ID_SHOW) };
                    s.cfg.show_hotkey.clear();
                    config::save(&s.cfg);
                }
                recui::HotkeyTarget::OpenSettings => {
                    unsafe { UnregisterHotKey(hwnd, HOTKEY_ID_SETTINGS) };
                    s.cfg.settings_hotkey.clear();
                    config::save(&s.cfg);
                }
                _ => {}
            }
        })
    };
    let on_reset_tr_hk: Rc<dyn Fn() -> String> = {
        let rst_state = state.clone();
        Rc::new(move || {
            unsafe { UnregisterHotKey(hwnd, HOTKEY_ID) };
            if let Some((m, v)) = parse_hotkey(DEFAULT_HOTKEY) {
                unsafe { RegisterHotKey(hwnd, HOTKEY_ID, m, v) };
            }
            let mut s = rst_state.borrow_mut();
            s.cfg.hotkey = DEFAULT_HOTKEY.to_string();
            config::save(&s.cfg);
            DEFAULT_HOTKEY.to_string()
        })
    };
    let rec_ui = recui::RecUi::new(
        scale,
        &icon,
        recui::SettingsCallbacks {
            on_save_cfg: on_rec_cfg_save,
            on_edit_hotkey: on_rec_hk_open,
            on_clear_hotkey: on_clear_hk,
            on_reset_translate_hk: on_reset_tr_hk,
            on_open_memory: open_memory_md.clone(),
            get_autostart: Rc::new(autostart_enabled),
        },
    );

    let hs_state = state.clone();
    let hs_ui = rec_ui.clone();
    let on_hk_save: Rc<dyn Fn(u32, u32)> = Rc::new(move |m, v| {
        unsafe {
            UnregisterHotKey(hwnd, HOTKEY_ID);
            RegisterHotKey(hwnd, HOTKEY_ID, m, v);
        }
        let hk_str = hkcap::hotkey_string(m, v);
        {
            let mut s = hs_state.borrow_mut();
            s.cfg.hotkey = hk_str.clone();
            config::save(&s.cfg);
        }
        hs_ui.sync_hotkey(recui::HotkeyTarget::Translate, &hk_str);
    });
    *tr_hk_rc.borrow_mut() = Some(Rc::new(hkcap::HkCap::new(scale, &icon, on_hk_save)));

    let snip_state = state.clone();
    let snip_ui = rec_ui.clone();
    let on_snip_hk_save: Rc<dyn Fn(u32, u32)> = Rc::new(move |m, v| {
        unsafe {
            UnregisterHotKey(hwnd, HOTKEY_ID_SNIP);
            RegisterHotKey(hwnd, HOTKEY_ID_SNIP, m, v);
        }
        let hk_str = hkcap::hotkey_string(m, v);
        {
            let mut s = snip_state.borrow_mut();
            s.cfg.snip_hotkey = hk_str.clone();
            config::save(&s.cfg);
        }
        snip_ui.sync_hotkey(recui::HotkeyTarget::Snip, &hk_str);
    });
    *snip_hk_rc.borrow_mut() = Some(Rc::new(hkcap::HkCap::new(scale, &icon, on_snip_hk_save)));

    let rec_hk_state = state.clone();
    let rec_hk_ui = rec_ui.clone();
    let on_rec_hk_save: Rc<dyn Fn(u32, u32)> = Rc::new(move |m, v| {
        unsafe {
            UnregisterHotKey(hwnd, HOTKEY_ID_REC);
            RegisterHotKey(hwnd, HOTKEY_ID_REC, m, v);
        }
        let hk_str = hkcap::hotkey_string(m, v);
        {
            let mut s = rec_hk_state.borrow_mut();
            s.cfg.rec_hotkey = hk_str.clone();
            config::save(&s.cfg);
        }
        rec_hk_ui.sync_hotkey(recui::HotkeyTarget::Record, &hk_str);
    });
    *rec_hk_rc.borrow_mut() = Some(Rc::new(hkcap::HkCap::new(scale, &icon, on_rec_hk_save)));

    let show_hk_state = state.clone();
    let show_hk_ui = rec_ui.clone();
    let on_show_hk_save: Rc<dyn Fn(u32, u32)> = Rc::new(move |m, v| {
        unsafe {
            UnregisterHotKey(hwnd, HOTKEY_ID_SHOW);
            RegisterHotKey(hwnd, HOTKEY_ID_SHOW, m, v);
        }
        let hk_str = hkcap::hotkey_string(m, v);
        {
            let mut s = show_hk_state.borrow_mut();
            s.cfg.show_hotkey = hk_str.clone();
            config::save(&s.cfg);
        }
        show_hk_ui.sync_hotkey(recui::HotkeyTarget::ShowMain, &hk_str);
    });
    *show_hk_rc.borrow_mut() = Some(Rc::new(hkcap::HkCap::new(scale, &icon, on_show_hk_save)));

    let settings_hk_state = state.clone();
    let settings_hk_ui = rec_ui.clone();
    let on_settings_hk_save: Rc<dyn Fn(u32, u32)> = Rc::new(move |m, v| {
        unsafe {
            UnregisterHotKey(hwnd, HOTKEY_ID_SETTINGS);
            RegisterHotKey(hwnd, HOTKEY_ID_SETTINGS, m, v);
        }
        let hk_str = hkcap::hotkey_string(m, v);
        {
            let mut s = settings_hk_state.borrow_mut();
            s.cfg.settings_hotkey = hk_str.clone();
            config::save(&s.cfg);
        }
        settings_hk_ui.sync_hotkey(recui::HotkeyTarget::OpenSettings, &hk_str);
    });
    *settings_hk_rc.borrow_mut() = Some(Rc::new(hkcap::HkCap::new(scale, &icon, on_settings_hk_save)));

    let handler_menu = tray_menu_rc.clone();
    let handler_state = state.clone();
    let handler_shared = shared.clone();
    let handler_redraw = redraw.clone();
    let handler_tt = translate_text.clone();
    let handler_snip = snip.clone();
    let handler_rec = rec_ui.clone();
    let handler_open_mem = open_memory_md.clone();
    let handler = nwg::full_bind_event_handler(&h_window, move |evt, _data, handle| {
        let st = &handler_state;
        match evt {
            nwg::Event::OnWindowClose => {
                if handle == h_window {
                    unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
            }
            nwg::Event::OnMousePress(nwg::MousePressEvent::MousePressLeftUp) => {
                if let nwg::ControlHandle::SystemTray(_) = handle {
                    unsafe {
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                        InvalidateRect(hwnd, std::ptr::null(), FALSE);
                    }
                }
            }
            nwg::Event::OnNotice => {
                if handle != h_notice {
                    return;
                }
                for payload in handler_shared.drain() {
                    match payload {
                        NoticePayload::Translation {
                            id,
                            norm_key,
                            target_lang,
                            res,
                        } => {
                            if id != st.borrow().latest_id {
                                continue;
                            }
                            match res {
                                Ok((primary, Some((entry, meanings)))) => {
                                    let (p, disp) = if meanings.is_empty() {
                                        (primary.clone(), to_crlf(&primary))
                                    } else {
                                        format_memory_display(&meanings, &entry)
                                    };
                                    {
                                        let mut s = st.borrow_mut();
                                        s.displayed_key = Some(norm_key);
                                        s.displayed_lang = Some(target_lang);
                                        s.primary_out = p;
                                        s.in_memory = true;
                                        s.mem_badge = format_badge(&entry);
                                    }
                                    set_edit_text(h_out, &disp);
                                }
                                Ok((primary, None)) => {
                                    {
                                        let mut s = st.borrow_mut();
                                        s.displayed_key = Some(norm_key);
                                        s.displayed_lang = Some(target_lang);
                                        s.primary_out = primary.clone();
                                        s.in_memory = false;
                                        s.mem_badge.clear();
                                    }
                                    set_edit_text(h_out, &to_crlf(&primary));
                                }
                                Err(e) => {
                                    {
                                        let mut s = st.borrow_mut();
                                        s.primary_out.clear();
                                        s.in_memory = false;
                                        s.mem_badge.clear();
                                    }
                                    set_edit_text(h_out, &format!("翻译失败：{e}"));
                                }
                            }
                            handler_redraw();
                        }
                        NoticePayload::TouchDone {
                            id,
                            norm_key,
                            target_lang,
                            entry,
                            meanings,
                        } => {
                            let same = {
                                let s = st.borrow();
                                s.latest_id == id
                                    && s.displayed_key.as_deref() == Some(norm_key.as_str())
                                    && s.displayed_lang.as_deref() == Some(target_lang.as_str())
                            };
                            if !same {
                                continue;
                            }
                            let mut changed = false;
                            let next_badge = format_badge(&entry);
                            {
                                let mut s = st.borrow_mut();
                                if s.mem_badge != next_badge {
                                    s.mem_badge = next_badge;
                                    changed = true;
                                }
                            }
                            if !meanings.is_empty() {
                                let (p, disp) = format_memory_display(&meanings, &entry);
                                if window_text(h_out) != disp {
                                    st.borrow_mut().primary_out = p;
                                    set_edit_text(h_out, &disp);
                                    changed = true;
                                }
                            }
                            if changed {
                                handler_redraw();
                            }
                        }
                    }
                }
            }
            nwg::Event::OnMenuItemSelected => {
                if handle == h_show {
                    unsafe {
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                    }
                } else if handle == h_snip {
                    handler_snip.start();
                } else if handle == h_rec_region {
                    let c = st.borrow().cfg.clone();
                    handler_rec.toggle_select_or_stop(c);
                } else if handle == h_rec_full {
                    let c = st.borrow().cfg.clone();
                    handler_rec.start_fullscreen(c);
                } else if handle == h_mem_open {
                    handler_open_mem(false);
                } else if handle == h_rec_dir {
                    let dir = st.borrow().cfg.effective_rec_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = open::that(&dir);
                } else if handle == h_settings {
                    let c = st.borrow().cfg.clone();
                    handler_rec.open_settings(c);
                } else if handle == h_exit {
                    handler_rec.stop_if_recording();
                    unsafe { glass::tray_remove(hwnd) };
                    nwg::stop_thread_dispatch();
                } else if let Some(idx) = lang_handles.iter().position(|h| *h == handle) {
                    let code = LANGS[idx].1.to_string();
                    let prev_title = {
                        let mut s = st.borrow_mut();
                        s.cfg.target_lang = code.clone();
                        config::save(&s.cfg);
                        s.last_source_title.clone()
                    };
                    handler_redraw();
                    let src = window_text(h_src);
                    handler_tt(src, false, prev_title);
                }
            }
            nwg::Event::OnContextMenu => {
                let (x, y) = nwg::GlobalCursor::position();
                unsafe { SetForegroundWindow(hwnd) };
                if let Some(m) = handler_menu.borrow().as_ref() {
                    m.popup(x, y);
                }
            }
            _ => {}
        }
    });

    let hook_state = state.clone();
    let hook_tt = translate_text.clone();
    let hook_ca = clipboard_action.clone();
    let hook_snip = snip.clone();
    let hook_rec = rec_ui.clone();
    let hook_open_mem = open_memory_md.clone();
    let orig = Rc::new(Cell::new(0isize));
    let hook_orig = orig.clone();
    let white = glass::white_brush();
    let bg = glass::bg_brush();
    let hicon = glass::load_embed_icon(24);
    let taskbar_created: UINT = {
        let name: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
        unsafe { winapi::um::winuser::RegisterWindowMessageW(name.as_ptr()) }
    };
    let hwnd_tray = hwnd;
    let tray_retries = Cell::new(0u8);
    let hook_menu = tray_menu_rc.clone();
    let hook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
        let st = &hook_state;
        let mut cr: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(h, &mut cr) };
        let lay = glass::layout(cr.right, cr.bottom, scale);
        let mut cx = (l as i32) & 0xFFFF;
        let mut cy = ((l as i32) >> 16) & 0xFFFF;
        if cx > 32767 { cx -= 65536; }
        if cy > 32767 { cy -= 65536; }
        match msg {
            glass::WM_ERASEBKGND => 1,
            WM_HOTKEY => {
                if w as i32 == HOTKEY_ID {
                    hook_ca();
                } else if w as i32 == HOTKEY_ID_SNIP {
                    hook_snip.start();
                } else if w as i32 == HOTKEY_ID_REC {
                    let c = st.borrow().cfg.clone();
                    hook_rec.toggle_select_or_stop(c);
                } else if w as i32 == HOTKEY_ID_SHOW {
                    unsafe {
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                        InvalidateRect(hwnd, std::ptr::null(), FALSE);
                    }
                } else if w as i32 == HOTKEY_ID_SETTINGS {
                    let c = st.borrow().cfg.clone();
                    hook_rec.open_settings(c);
                }
                0
            }
            glass::WM_COMMAND => {
                let code = ((w >> 16) & 0xFFFF) as u16;
                if (l as HWND) == h_src && code == EN_CHANGE_CODE {
                    let cur_key = memory::normalize_key(&window_text(h_src));
                    let reset = {
                        let mut s = st.borrow_mut();
                        if s.displayed_key.as_deref() != Some(cur_key.as_str()) {
                            s.displayed_key = None;
                            s.displayed_lang = None;
                            s.last_source_title = None;
                            s.primary_out.clear();
                            s.in_memory = false;
                            s.mem_badge.clear();
                            true
                        } else {
                            false
                        }
                    };
                    if reset {
                        unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    }
                }
                unsafe { glass::call_orig(hook_orig.get(), h, msg, w, l) }
            }
            glass::WM_SIZE => unsafe {
                MoveWindow(h_src, lay.src_edit.left, lay.src_edit.top, lay.src_edit.right - lay.src_edit.left, lay.src_edit.bottom - lay.src_edit.top, TRUE);
                MoveWindow(h_out, lay.out_edit.left, lay.out_edit.top, lay.out_edit.right - lay.out_edit.left, lay.out_edit.bottom - lay.out_edit.top, TRUE);
                trim_edit_border(h_src, lay.src_edit.right - lay.src_edit.left, lay.src_edit.bottom - lay.src_edit.top);
                trim_edit_border(h_out, lay.out_edit.right - lay.out_edit.left, lay.out_edit.bottom - lay.out_edit.top);
                glass::call_orig(hook_orig.get(), h, msg, w, l)
            },
            glass::WM_CTLCOLOREDIT | glass::WM_CTLCOLORSTATIC => {
                unsafe {
                    SetTextColor(w as HDC, glass::TEXT);
                    SetBkColor(w as HDC, glass::CARD);
                }
                white as LRESULT
            }
            glass::WM_NCHITTEST => {
                let mut pt = winapi::shared::windef::POINT { x: cx, y: cy };
                unsafe { ScreenToClient(h, &mut pt) };
                if glass::in_rect(&lay.title, pt.x, pt.y)
                    && !glass::in_rect(&lay.close, pt.x, pt.y)
                    && !glass::in_rect(&lay.btn_menu, pt.x, pt.y)
                {
                    glass::HTCAPTION as LRESULT
                } else {
                    glass::HTCLIENT as LRESULT
                }
            }
            glass::WM_MOUSEMOVE => {
                let hit = glass::hit_test(&lay, cx, cy);
                if st.borrow().hover != hit {
                    st.borrow_mut().hover = hit;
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
                st.borrow_mut().hover = None;
                unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                0
            }
            glass::WM_SETCURSOR => {
                let active_hover = {
                    let s = st.borrow();
                    s.hover.is_some() && (s.hover != Some(Hit::RemoveMemory) || s.in_memory)
                };
                if active_hover {
                    unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND)) };
                    1
                } else {
                    unsafe { glass::call_orig(hook_orig.get(), h, msg, w, l) }
                }
            }
            glass::WM_LBUTTONDOWN => {
                let hit = glass::hit_test(&lay, cx, cy);
                st.borrow_mut().press = hit;
                unsafe { SetCapture(h) };
                unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                0
            }
            glass::WM_LBUTTONUP => {
                unsafe { ReleaseCapture() };
                let hit = glass::hit_test(&lay, cx, cy);
                let pressed = st.borrow().press;
                st.borrow_mut().press = None;
                if pressed == hit {
                    match hit {
                        Some(Hit::Close) => {
                            unsafe { ShowWindow(h, SW_HIDE); }
                        }
                        Some(Hit::Menu) => {
                            let (x, y) = nwg::GlobalCursor::position();
                            if let Some(m) = hook_menu.borrow().as_ref() {
                                m.popup(x, y);
                            }
                        }
                        Some(Hit::Pill) => {
                            let (x, y) = nwg::GlobalCursor::position();
                            lang_menu.popup(x, y);
                        }
                        Some(Hit::OpenMemory) => {
                            hook_open_mem(false);
                        }
                        Some(Hit::RemoveMemory) => {
                            let (can_remove, dir) = {
                                let s = st.borrow();
                                (s.in_memory, s.cfg.effective_reading_memory_dir())
                            };
                            if can_remove {
                                let src = window_text(h_src);
                                match memory::remove_entry(&dir, &src) {
                                    Ok(true) => {
                                        let mut s = st.borrow_mut();
                                        s.in_memory = false;
                                        s.mem_badge = "已移出记忆".to_string();
                                    }
                                    Ok(false) => {
                                        let mut s = st.borrow_mut();
                                        s.in_memory = false;
                                        s.mem_badge.clear();
                                    }
                                    Err(e) => {
                                        let mut s = st.borrow_mut();
                                        s.mem_badge = format!("移出失败：{e}");
                                    }
                                }
                            }
                        }
                        Some(Hit::Translate) => {
                            let src = window_text(h_src);
                            let src_key = memory::normalize_key(&src);
                            let (force_refresh, prev_title) = {
                                let s = st.borrow();
                                let same = s.displayed_key.as_deref() == Some(src_key.as_str())
                                    && s.displayed_lang.as_deref() == Some(s.cfg.target_lang.as_str())
                                    && (s.in_memory || !s.primary_out.is_empty());
                                (same, if same { s.last_source_title.clone() } else { None })
                            };
                            hook_tt(src, force_refresh, prev_title);
                        }
                        Some(Hit::Copy) => {
                            let primary = st.borrow().primary_out.clone();
                            let out = copy_text_from_output(h_out, &primary);
                            if !out.is_empty() {
                                nwg::Clipboard::set_data_text(h_window, &out);
                            }
                        }
                        None => {}
                    }
                }
                unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                0
            }
            glass::WM_PAINT => {
                let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                let hdc = unsafe { BeginPaint(h, &mut ps) };
                unsafe {
                    glass::double_buffer(hdc, cr.right, cr.bottom, |mdc| {
                        FillRect(mdc, &cr, bg);
                        paint(mdc, &st.borrow(), &lay, &fonts, hicon, scale);
                    });
                    EndPaint(h, &mut ps);
                }
                0
            }
            _ => {
                if msg == WM_TIMER && w == TIMER_TRAY_RETRY {
                    let n = tray_retries.get().saturating_add(1);
                    tray_retries.set(n);
                    if unsafe { glass::tray_recreate(hwnd_tray, "RR · 快捷键翻译 / 截图 / 录屏") } || n >= 15 {
                        unsafe { KillTimer(hwnd_tray, TIMER_TRAY_RETRY) };
                    }
                    return 0;
                }
                if msg == taskbar_created {
                    unsafe { glass::tray_recreate(hwnd_tray, "RR · 快捷键翻译 / 截图 / 录屏") };
                    return 0;
                }
                if msg == WM_APP_SHOW {
                    unsafe {
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                        InvalidateRect(hwnd, std::ptr::null(), FALSE);
                    }
                    return 0;
                }
                unsafe { glass::call_orig(hook_orig.get(), h, msg, w, l) }
            }
        }
    });
    let o = unsafe { glass::install_hook(hwnd, hook) };
    orig.set(o);

    nwg::dispatch_thread_events();
    nwg::unbind_event_handler(&handler);
}
