// OCR 结果小窗：只读多行文本框显示识别文字，可复制/关闭。
use crate::glass;
use native_windows_gui as nwg;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use winapi::shared::minwindef::{FALSE, LPARAM, LRESULT, TRUE, UINT, WPARAM};
use winapi::shared::windef::{HFONT, HWND, RECT};
use winapi::um::wingdi::DeleteObject;
use winapi::um::winuser::{
    BeginPaint, EndPaint, FillRect, GetClientRect, GetSystemMetrics, InvalidateRect, LoadCursorW,
    MoveWindow, ReleaseCapture, ScreenToClient, SendMessageW, SetCapture, SetCursor,
    SetForegroundWindow, SetWindowPos, ShowWindow, TrackMouseEvent, IDC_HAND, PAINTSTRUCT,
    SWP_NOZORDER, SW_HIDE, TRACKMOUSEEVENT, TME_LEAVE, WM_CLOSE, WM_SETFONT,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum OHit {
    Close,
    Copy,
    CloseBtn,
}

struct OState {
    text: String,
    hover: Option<OHit>,
    press: Option<OHit>,
}

pub struct OcrWin {
    window: nwg::Window,
    hwnd: HWND,
    state: Rc<RefCell<OState>>,
    edit: nwg::TextBox,
    edit_font: HFONT,
}

impl Drop for OcrWin {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.edit_font as *mut _);
        }
    }
}

fn play(w: i32, h: i32, scale: f32) -> (RECT, RECT, RECT, RECT, RECT, RECT) {
    let s = |v: i32| glass::px(v, scale);
    let p = s(20);
    let gap = s(10);
    let bw_main = s(116);
    let bw_sub = s(84);
    let bh = s(36);
    let card = glass::rect(p, s(48), w - p, h - s(76));
    let edit = glass::rect(card.left + s(12), card.top + s(12), card.right - s(12), card.bottom - s(12));
    let copy = glass::rect(w - p - bw_main, h - s(20) - bh, w - p, h - s(20));
    let closebtn = glass::rect(copy.left - gap - bw_sub, copy.top, copy.left - gap, copy.bottom);
    (
        glass::rect(p, s(12), w - s(44), s(36)),                       // title
        glass::rect(w - s(44), s(12), w - p, s(36)),                   // close
        card,
        edit,
        copy,       // 主操作：复制
        closebtn,   // 次操作：关闭
    )
}

fn ohit(w: i32, h: i32, scale: f32, x: i32, y: i32) -> Option<OHit> {
    let (_, close, _, _, copy, closebtn) = play(w, h, scale);
    if glass::in_rect(&close, x, y) {
        Some(OHit::Close)
    } else if glass::in_rect(&copy, x, y) {
        Some(OHit::Copy)
    } else if glass::in_rect(&closebtn, x, y) {
        Some(OHit::CloseBtn)
    } else {
        None
    }
}

impl OcrWin {
    pub fn new(scale: f32, icon: &nwg::Icon) -> OcrWin {
        let mut window = nwg::Window::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::WINDOW)
            .size((glass::px(520, scale), glass::px(400, scale)))
            .position((600, 300))
            .title("提取文字")
            .icon(Some(icon))
            .build(&mut window)
            .unwrap();
        let hwnd = window.handle.hwnd().unwrap();
        unsafe {
            winapi::um::winuser::SetWindowLongW(
                hwnd,
                winapi::um::winuser::GWL_STYLE,
                (winapi::um::winuser::WS_POPUP | winapi::um::winuser::WS_CLIPCHILDREN) as i32,
            );
            let ex = winapi::um::winuser::GetWindowLongW(hwnd, winapi::um::winuser::GWL_EXSTYLE);
            winapi::um::winuser::SetWindowLongW(hwnd, winapi::um::winuser::GWL_EXSTYLE, ex | winapi::um::winuser::WS_EX_TOPMOST as i32);
            SetWindowPos(hwnd, winapi::um::winuser::HWND_TOPMOST, 0, 0, 0, 0, winapi::um::winuser::SWP_FRAMECHANGED | 0x0002 | 0x0001);
            glass::force_window_icons(hwnd);
        }
        glass::apply_round_corners(hwnd);

        let mut edit = nwg::TextBox::default();
        nwg::TextBox::builder()
            .parent(&window)
            .position((0, 0))
            .size((10, 10))
            .flags(nwg::TextBoxFlags::VISIBLE | nwg::TextBoxFlags::VSCROLL)
            .readonly(true)
            .text("")
            .build(&mut edit)
            .unwrap();
        let h_edit = edit.handle.hwnd().unwrap();
        let fonts = Rc::new(glass::Fonts::new(scale));
        let edit_font = unsafe { glass::font_face("Microsoft YaHei UI", 17, scale, 400) };
        unsafe {
            let st = winapi::um::winuser::GetWindowLongW(h_edit, winapi::um::winuser::GWL_STYLE);
            winapi::um::winuser::SetWindowLongW(h_edit, winapi::um::winuser::GWL_STYLE, st & !(winapi::um::winuser::WS_BORDER as i32));
            let ex = winapi::um::winuser::GetWindowLongW(h_edit, winapi::um::winuser::GWL_EXSTYLE);
            winapi::um::winuser::SetWindowLongW(h_edit, winapi::um::winuser::GWL_EXSTYLE, ex & !(winapi::um::winuser::WS_EX_CLIENTEDGE as i32));
            SetWindowPos(h_edit, std::ptr::null_mut(), 0, 0, 0, 0, winapi::um::winuser::SWP_FRAMECHANGED | SWP_NOZORDER | 0x0002 | 0x0001);
            SendMessageW(h_edit, WM_SETFONT, edit_font as WPARAM, TRUE as LPARAM);
            // 左右内边距 10px，避免文字贴住控件边缘
            let pad = glass::px(10, scale);
            let margins = ((pad as u32) & 0xFFFF) | (((pad as u32) & 0xFFFF) << 16);
            SendMessageW(h_edit, winapi::um::winuser::EM_SETMARGINS as u32, 0x0001 | 0x0002, margins as LPARAM);
        }

        let state = Rc::new(RefCell::new(OState { text: String::new(), hover: None, press: None }));
        let bg = glass::bg_brush();
        let white = glass::white_brush();
        let orig = Rc::new(Cell::new(0isize));
        let hook_orig = orig.clone();
        let hs = state.clone();
        let h_window = window.handle;

        let hook_fonts = fonts.clone();
        let hook = Box::new(move |h: HWND, msg: UINT, w: WPARAM, l: LPARAM| -> LRESULT {
            let fonts = &hook_fonts;
            let st = &hs;
            let mut cr: RECT = unsafe { std::mem::zeroed() };
            unsafe { GetClientRect(h, &mut cr) };
            let (title, close, card, _editr, copy, closebtn) = play(cr.right, cr.bottom, scale);
            let mut cx = (l as i32) & 0xFFFF;
            let mut cy = ((l as i32) >> 16) & 0xFFFF;
            if cx > 32767 { cx -= 65536; }
            if cy > 32767 { cy -= 65536; }
            match msg {
                glass::WM_ERASEBKGND => 1,
                WM_CLOSE => { unsafe { ShowWindow(h, SW_HIDE); } 0 }
                glass::WM_CTLCOLOREDIT | glass::WM_CTLCOLORSTATIC => {
                    unsafe {
                        winapi::um::wingdi::SetTextColor(w as winapi::shared::windef::HDC, glass::TEXT);
                        winapi::um::wingdi::SetBkColor(w as winapi::shared::windef::HDC, glass::CARD);
                    }
                    white as LRESULT
                }
                glass::WM_NCHITTEST => {
                    let mut pt = winapi::shared::windef::POINT { x: cx, y: cy };
                    unsafe { ScreenToClient(h, &mut pt) };
                    if ohit(cr.right, cr.bottom, scale, pt.x, pt.y).is_none()
                        && !glass::in_rect(&card, pt.x, pt.y)
                    {
                        glass::HTCAPTION as LRESULT
                    } else {
                        glass::HTCLIENT as LRESULT
                    }
                }
                glass::WM_MOUSEMOVE => {
                    let hit = ohit(cr.right, cr.bottom, scale, cx, cy);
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
                    if st.borrow().hover.is_some() {
                        unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND)) };
                        1
                    } else {
                        unsafe { glass::call_orig(hook_orig.get(), h, msg, w, l) }
                    }
                }
                glass::WM_LBUTTONDOWN => {
                    st.borrow_mut().press = ohit(cr.right, cr.bottom, scale, cx, cy);
                    unsafe { SetCapture(h) };
                    unsafe { InvalidateRect(h, std::ptr::null(), FALSE) };
                    0
                }
                glass::WM_LBUTTONUP => {
                    unsafe { ReleaseCapture() };
                    let hit = ohit(cr.right, cr.bottom, scale, cx, cy);
                    let pressed = st.borrow().press;
                    st.borrow_mut().press = None;
                    if pressed == hit {
                        match hit {
                            Some(OHit::Copy) => {
                                let t = st.borrow().text.replace('\n', "\r\n");
                                if !t.is_empty() {
                                    nwg::Clipboard::set_data_text(h_window, &t);
                                }
                                unsafe { ShowWindow(h, SW_HIDE); }
                            }
                            Some(OHit::Close) | Some(OHit::CloseBtn) => { unsafe { ShowWindow(h, SW_HIDE); } }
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
                            let s = |v: i32| glass::px(v, scale);
                            glass::draw_text(mdc, "提取文字", &title, glass::TEXT, fonts.title, false);
                            if st.borrow().hover == Some(OHit::Close) {
                                glass::round_panel(mdc, &close, s(8), glass::HOVER, None);
                            }
                            glass::draw_text(mdc, "×", &close, glass::DIM, fonts.body, true);
                            glass::card_shadow(mdc, &card, s(10));
                            glass::round_panel(mdc, &card, s(10), glass::CARD, Some(glass::CARD_BORDER));
                            // 主操作：复制（实心蓝，按下加深）
                            let cfill = if st.borrow().press == Some(OHit::Copy) {
                                glass::ACCENT_HOVER
                            } else {
                                glass::ACCENT
                            };
                            glass::round_panel(mdc, &copy, s(10), cfill, None);
                            glass::draw_text(mdc, "复制并关闭", &copy, glass::ACCENT_TEXT, fonts.bold, true);
                            // 次操作：关闭（白底发丝描边，悬停/按下有反馈）
                            let xfill = if st.borrow().press == Some(OHit::CloseBtn) {
                                glass::rgb(238, 236, 231)
                            } else if st.borrow().hover == Some(OHit::CloseBtn) {
                                glass::HOVER
                            } else {
                                glass::BTN2
                            };
                            glass::round_panel(mdc, &closebtn, s(10), xfill, Some(glass::BTN2_BORDER));
                            glass::draw_text(mdc, "关闭", &closebtn, glass::BTN2_TEXT, fonts.body, true);
                        });
                        EndPaint(h, &mut ps);
                    }
                    0
                }
                _ => unsafe { glass::call_orig(hook_orig.get(), h, msg, w, l) },
            }
        });
        let o = unsafe { glass::install_hook(hwnd, hook) };
        orig.set(o);

        // 定位文本框
        let mut cr: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(hwnd, &mut cr) };
        let (_, _, _, editr, _, _) = play(cr.right, cr.bottom, scale);
        unsafe {
            MoveWindow(h_edit, editr.left, editr.top, editr.right - editr.left, editr.bottom - editr.top, TRUE);
        }

        OcrWin { window, hwnd, state, edit, edit_font }
    }

    pub fn show(&self, text: &str) {
        {
            let mut s = self.state.borrow_mut();
            s.text = text.to_string();
            s.hover = None;
            s.press = None;
        }
        let h_edit = self.edit.handle.hwnd().unwrap();
        // Windows EDIT 只认 CRLF，纯 \n 会被当成可忽略字符导致行结构丢失
        let mut disp = String::with_capacity(text.len() + 16);
        for c in text.chars() {
            match c {
                '\r' => {}
                '\n' => disp.push_str("\r\n"),
                _ => disp.push(c),
            }
        }
        let wide: Vec<u16> = disp.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { SendMessageW(h_edit, winapi::um::winuser::WM_SETTEXT, 0, wide.as_ptr() as LPARAM) };
        let (cx, cy) = nwg::GlobalCursor::position();
        let sw = unsafe { GetSystemMetrics(0) };
        let sh = unsafe { GetSystemMetrics(1) };
        let mut cr: RECT = unsafe { std::mem::zeroed() };
        unsafe { winapi::um::winuser::GetWindowRect(self.hwnd, &mut cr) };
        let w = cr.right - cr.left;
        let h = cr.bottom - cr.top;
        let x = (cx + 12).min(sw - w - 8).max(8);
        let y = (cy + 12).min(sh - h - 8).max(8);
        unsafe {
            MoveWindow(self.hwnd, x, y, w, h, TRUE);
            InvalidateRect(self.hwnd, std::ptr::null(), TRUE);
        }
        self.window.set_visible(true);
        unsafe { SetForegroundWindow(self.hwnd) };
    }
}