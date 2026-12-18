//! Ham Win32 arayüz: ilerleme penceresi, iletişim kutuları, ana pencere.
use crate::util::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

type Handler = dyn Fn(HWND, u32, WPARAM, LPARAM) -> Option<LRESULT>;

const BS_PUSHBUTTON: u32 = 0;
const BS_DEFPUSHBUTTON: u32 = 1;
const BS_AUTOCHECKBOX: u32 = 3;
const ES_AUTOHSCROLL: u32 = 0x80;
const ES_PASSWORD: u32 = 0x20;
const SS_NOPREFIX: u32 = 0x80;

fn wide(s: &str) -> Vec<u16> {
    alp_common::wide(s)
}
fn st(bits: u32) -> WINDOW_STYLE {
    WINDOW_STYLE(bits)
}
fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}
fn dpi() -> i32 {
    unsafe { GetDpiForSystem() as i32 }
}
fn sc(v: i32) -> i32 {
    v * dpi() / 96
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lp.0 as *const CREATESTRUCTW;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
        }
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Box<Handler>;
        let mut result = None;
        if !p.is_null() {
            result = (*p)(hwnd, msg, wp, lp);
        }
        if msg == WM_NCDESTROY {
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Box<Handler>;
            if !p.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(p));
            }
        }
        match result {
            Some(r) => r,
            None => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn register_class(name: &str, bg: HBRUSH, once: &'static Once) {
    once.call_once(|| unsafe {
        let hi = GetModuleHandleW(None).unwrap_or_default();
        let n = wide(name);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hi.into(),
            hIcon: LoadIconW(Some(hi.into()), PCWSTR(1 as *const u16)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: bg,
            lpszClassName: PCWSTR(n.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

fn create_window(class: &str, title: &str, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, w: i32, h: i32, handler: Box<Handler>) -> Option<HWND> {
    unsafe {
        let hi = GetModuleHandleW(None).unwrap_or_default();
        let c = wide(class);
        let t = wide(title);
        let raw = Box::into_raw(Box::new(handler));
        // İstemci alanı w x h olacak şekilde pencere boyutu
        let mut r = RECT { left: 0, top: 0, right: w, bottom: h };
        let _ = AdjustWindowRectEx(&mut r, style, false, ex);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let hwnd = CreateWindowExW(
            ex,
            PCWSTR(c.as_ptr()),
            PCWSTR(t.as_ptr()),
            style,
            (sx - ww) / 2,
            (sy - wh) / 3,
            ww,
            wh,
            None,
            None,
            Some(hi.into()),
            Some(raw as *const _),
        );
        match hwnd {
            Ok(h) => Some(h),
            Err(_) => {
                drop(Box::from_raw(raw));
                None
            }
        }
    }
}

fn make_font(px: i32, bold: bool) -> HFONT {
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            -sc(px),
            0,
            0,
            0,
            if bold { 700 } else { 400 },
            0,
            0,
            0,
            FONT_CHARSET(1),
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            FONT_QUALITY(5),
            0,
            PCWSTR(face.as_ptr()),
        )
    }
}

fn set_font(h: HWND, f: HFONT) {
    unsafe {
        SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
    }
}

#[allow(clippy::too_many_arguments)]
fn child(class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, parent: HWND, id: i32, font: HFONT) -> HWND {
    unsafe {
        let hi = GetModuleHandleW(None).unwrap_or_default();
        let c = wide(class);
        let t = wide(text);
        let hw = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(c.as_ptr()),
            PCWSTR(t.as_ptr()),
            st(WS_CHILD.0 | WS_VISIBLE.0 | style),
            sc(x),
            sc(y),
            sc(w),
            sc(h),
            Some(parent),
            Some(HMENU(id as usize as *mut _)),
            Some(hi.into()),
            None,
        )
        .unwrap_or_default();
        set_font(hw, font);
        hw
    }
}

fn pump(hwnd: HWND, on_escape: Option<&dyn Fn()>) {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE.0 as usize {
                if let Some(f) = on_escape {
                    f();
                    continue;
                }
            }
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

pub fn message_box(title: &str, text: &str, error: bool) {
    let t = wide(title);
    let m = wide(text);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | if error { MB_ICONERROR } else { MB_ICONINFORMATION } | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

pub fn fmt_time(t: Option<std::time::SystemTime>) -> String {
    if t.is_none() {
        return "-".into();
    }
    let (d, tm) = crate::compress::systime_to_dos(t);
    format!("{:02}.{:02}.{} {:02}:{:02}", d & 31, (d >> 5) & 15, 1980 + (d >> 9), tm >> 11, (tm >> 5) & 63)
}

// ======================= İlerleme penceresi =======================

struct Pv {
    last_t: Instant,
    last_b: u64,
    speed: f64,
    f_title: HFONT,
    f_body: HFONT,
    btn_pause: HWND,
    btn_cancel: HWND,
}

/// İşlem `delay_ms` içinde bitmezse ilerleme penceresini gösteren iş parçacığı.
pub fn spawn_progress(p: Arc<Progress>, delay_ms: u64) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(delay_ms) {
            if p.finished.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        if p.finished.load(Ordering::Relaxed) {
            return;
        }
        progress_window(p);
    })
}

fn progress_window(p: Arc<Progress>) {
    static ONCE: Once = Once::new();
    let bg = unsafe { CreateSolidBrush(rgb(30, 30, 34)) };
    register_class("AlpZipProgress", bg, &ONCE);
    let f_title = make_font(15, true);
    let f_body = make_font(12, false);
    let state = Rc::new(RefCell::new(Pv {
        last_t: Instant::now(),
        last_b: 0,
        speed: 0.0,
        f_title,
        f_body,
        btn_pause: HWND::default(),
        btn_cancel: HWND::default(),
    }));
    let paused_label = Rc::new(Cell::new(false));
    let st2 = state.clone();
    let p2 = p.clone();
    let pl = paused_label.clone();
    let handler: Box<Handler> = Box::new(move |hwnd, msg, wp, _lp| unsafe {
        match msg {
            WM_CREATE => {
                let mut s = st2.borrow_mut();
                let font = s.f_body;
                if p2.allow_pause {
                    s.btn_pause = child("BUTTON", "Duraklat", BS_PUSHBUTTON, 240, 132, 100, 28, hwnd, 1001, font);
                }
                s.btn_cancel = child("BUTTON", "İptal", BS_PUSHBUTTON, 350, 132, 90, 28, hwnd, 1002, font);
                let theme = wide("DarkMode_Explorer");
                let _ = windows::Win32::UI::Controls::SetWindowTheme(s.btn_cancel, PCWSTR(theme.as_ptr()), PCWSTR::null());
                if p2.allow_pause {
                    let _ = windows::Win32::UI::Controls::SetWindowTheme(s.btn_pause, PCWSTR(theme.as_ptr()), PCWSTR::null());
                }
                let dark = windows::core::BOOL(1);
                let _ = DwmSetWindowAttribute(hwnd, windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(20), &dark as *const _ as *const _, 4);
                SetTimer(Some(hwnd), 1, 120, None);
                Some(LRESULT(0))
            }
            WM_TIMER => {
                if p2.finished.load(Ordering::Relaxed) {
                    let _ = DestroyWindow(hwnd);
                    return Some(LRESULT(0));
                }
                let mut s = st2.borrow_mut();
                let now = Instant::now();
                let dt = now.duration_since(s.last_t).as_secs_f64();
                if dt >= 0.25 {
                    let b = p2.done_bytes.load(Ordering::Relaxed);
                    let inst = b.saturating_sub(s.last_b) as f64 / dt;
                    s.speed = if s.speed == 0.0 { inst } else { s.speed * 0.7 + inst * 0.3 };
                    s.last_b = b;
                    s.last_t = now;
                }
                let paused = p2.pause.load(Ordering::Relaxed);
                if paused != pl.get() {
                    pl.set(paused);
                    let t = wide(if paused { "Devam" } else { "Duraklat" });
                    if !s.btn_pause.0.is_null() {
                        let _ = SetWindowTextW(s.btn_pause, PCWSTR(t.as_ptr()));
                    }
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                match (wp.0 & 0xFFFF) as i32 {
                    1001 => {
                        let v = !p2.pause.load(Ordering::Relaxed);
                        p2.pause.store(v, Ordering::Relaxed);
                    }
                    1002 => p2.cancel.store(true, Ordering::Relaxed),
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                p2.cancel.store(true, Ordering::Relaxed);
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let (w, h) = (rc.right, rc.bottom);
                let mem = CreateCompatibleDC(Some(hdc));
                let bmp = CreateCompatibleBitmap(hdc, w, h);
                let old = SelectObject(mem, HGDIOBJ(bmp.0));
                paint_progress(mem, w, h, &p2, &st2.borrow());
                let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
                SelectObject(mem, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                let _ = DeleteDC(mem);
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                Some(LRESULT(0))
            }
            _ => None,
        }
    });
    let title = p.title.lock().map(|t| t.clone()).unwrap_or_default();
    let hwnd = create_window(
        "AlpZipProgress",
        &format!("AlpZip - {title}"),
        st(WS_CAPTION.0 | WS_SYSMENU.0),
        WS_EX_TOPMOST,
        sc(460),
        sc(176),
        handler,
    );
    if let Some(hwnd) = hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(hwnd);
        }
        pump(hwnd, None);
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(f_title.0));
        let _ = DeleteObject(HGDIOBJ(f_body.0));
    }
}

fn draw_text(hdc: HDC, text: &str, mut rc: RECT, flags: DRAW_TEXT_FORMAT) {
    let mut w: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        DrawTextW(hdc, &mut w, &mut rc, flags);
    }
}

fn paint_progress(hdc: HDC, w: i32, h: i32, p: &Progress, s: &Pv) {
    unsafe {
        let bg = CreateSolidBrush(rgb(30, 30, 34));
        FillRect(hdc, &RECT { left: 0, top: 0, right: w, bottom: h }, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        SetBkMode(hdc, TRANSPARENT);
        let m = sc(20);
        let title = p.title.lock().map(|t| t.clone()).unwrap_or_default();
        let cur = p.current.lock().map(|t| t.clone()).unwrap_or_default();
        let total = p.total_bytes.load(Ordering::Relaxed);
        let done = p.done_bytes.load(Ordering::Relaxed);
        let frac = if total > 0 { (done as f64 / total as f64).clamp(0.0, 1.0) } else { 0.0 };
        let cancelling = p.cancel.load(Ordering::Relaxed);

        let old = SelectObject(hdc, HGDIOBJ(s.f_title.0));
        SetTextColor(hdc, rgb(240, 240, 245));
        draw_text(
            hdc,
            if cancelling { "İptal ediliyor..." } else { &title },
            RECT { left: m, top: sc(14), right: w - m, bottom: sc(38) },
            DT_LEFT | DT_END_ELLIPSIS | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, HGDIOBJ(s.f_body.0));
        SetTextColor(hdc, rgb(165, 165, 178));
        draw_text(
            hdc,
            &cur,
            RECT { left: m, top: sc(40), right: w - m, bottom: sc(60) },
            DT_LEFT | DT_PATH_ELLIPSIS | DT_SINGLELINE | DT_NOPREFIX,
        );

        // ilerleme çubuğu
        let (bx, by, bw, bh) = (m, sc(68), w - 2 * m, sc(10));
        let track = CreateSolidBrush(rgb(58, 58, 66));
        let fill = CreateSolidBrush(if p.pause.load(Ordering::Relaxed) { rgb(230, 170, 60) } else { rgb(88, 166, 255) });
        let pen = CreatePen(PS_NULL, 0, COLORREF(0));
        let op = SelectObject(hdc, HGDIOBJ(pen.0));
        let ob = SelectObject(hdc, HGDIOBJ(track.0));
        let _ = RoundRect(hdc, bx, by, bx + bw, by + bh, sc(10), sc(10));
        let fw = (bw as f64 * frac) as i32;
        if fw > sc(4) {
            SelectObject(hdc, HGDIOBJ(fill.0));
            let _ = RoundRect(hdc, bx, by, bx + fw, by + bh, sc(10), sc(10));
        }
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(HGDIOBJ(track.0));
        let _ = DeleteObject(HGDIOBJ(fill.0));
        let _ = DeleteObject(HGDIOBJ(pen.0));

        SetTextColor(hdc, rgb(225, 225, 232));
        let spd = if s.speed > 0.0 { format!("{}/sn", fmt_size(s.speed as u64)) } else { "-- MB/sn".to_string() };
        let line1 = format!("%{}  ·  {}  ·  {} / {}", (frac * 100.0) as u32, spd, fmt_size(done), fmt_size(total));
        draw_text(hdc, &line1, RECT { left: m, top: sc(86), right: w - m, bottom: sc(106) }, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
        let eta = if s.speed > 1.0 && total > done { fmt_dur((total - done) as f64 / s.speed) } else { "--".into() };
        let ti = p.total_items.load(Ordering::Relaxed);
        let di = p.done_items.load(Ordering::Relaxed);
        let line2 = if ti > 0 { format!("Kalan süre: {eta}  ·  Öğe: {di} / {ti}") } else { format!("Kalan süre: {eta}") };
        SetTextColor(hdc, rgb(165, 165, 178));
        draw_text(hdc, &line2, RECT { left: m, top: sc(106), right: w - m, bottom: sc(126) }, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(hdc, old);
    }
}

// ======================= Genel iletişim kutusu =======================

pub struct Dlg {
    pub title: String,
    pub message: String,
    pub buttons: Vec<String>,
    pub edit: Option<bool>, // Some(parola_mı)
    pub check: Option<String>,
}

#[derive(Default, Clone, Debug)]
pub struct DlgRes {
    pub button: Option<usize>,
    pub text: String,
    pub checked: bool,
}

pub fn dialog(d: &Dlg) -> DlgRes {
    static ONCE: Once = Once::new();
    register_class("AlpZipDlg", HBRUSH((COLOR_BTNFACE.0 + 1) as usize as *mut _), &ONCE);
    let font = make_font(12, false);
    let res = Rc::new(RefCell::new(DlgRes::default()));
    let width = 440;
    // Mesaj yüksekliğini ölç
    let msg_h = unsafe {
        let hdc = GetDC(None);
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let mut rc = RECT { left: 0, top: 0, right: sc(width - 40), bottom: 0 };
        let mut w: Vec<u16> = d.message.encode_utf16().collect();
        DrawTextW(hdc, &mut w, &mut rc, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(hdc, old);
        ReleaseDC(None, hdc);
        rc.bottom * 96 / dpi() + 4
    };
    let mut y = 16 + msg_h + 12;
    let edit_y = y;
    if d.edit.is_some() {
        y += 28 + 10;
    }
    let check_y = y;
    if d.check.is_some() {
        y += 22 + 10;
    }
    let btn_y = y + 4;
    let height = btn_y + 28 + 16;

    let r2 = res.clone();
    let nbuttons = d.buttons.len();
    let has_edit = d.edit.is_some();
    let has_check = d.check.is_some();
    let handler: Box<Handler> = Box::new(move |hwnd, msg, wp, _lp| unsafe {
        match msg {
            WM_COMMAND => {
                let id = (wp.0 & 0xFFFF) as i32;
                let idx = if id == 1 {
                    Some(0)
                } else if (101..200).contains(&id) {
                    Some((id - 100) as usize)
                } else {
                    None
                };
                if let Some(i) = idx {
                    if i < nbuttons {
                        let mut r = r2.borrow_mut();
                        r.button = Some(i);
                        if has_edit {
                            if let Ok(e) = GetDlgItem(Some(hwnd), 90) {
                                let mut buf = [0u16; 512];
                                let n = GetWindowTextW(e, &mut buf);
                                r.text = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
                            }
                        }
                        if has_check {
                            if let Ok(c) = GetDlgItem(Some(hwnd), 91) {
                                r.checked = SendMessageW(c, BM_GETCHECK, None, None).0 == 1;
                            }
                        }
                        drop(r);
                        let _ = DestroyWindow(hwnd);
                    }
                } else if id == 2 {
                    let _ = DestroyWindow(hwnd);
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                Some(LRESULT(0))
            }
            _ => None,
        }
    });
    let hwnd = create_window(
        "AlpZipDlg",
        &d.title,
        st(WS_CAPTION.0 | WS_SYSMENU.0 | WS_POPUP.0),
        WS_EX_TOPMOST | WS_EX_DLGMODALFRAME,
        sc(width),
        sc(height),
        handler,
    );
    let Some(hwnd) = hwnd else {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
        return DlgRes::default();
    };
    child("STATIC", &d.message, SS_NOPREFIX, 20, 16, width - 40, msg_h, hwnd, 80, font);
    let mut focus = HWND::default();
    if let Some(pass) = d.edit {
        let e = child(
            "EDIT",
            "",
            WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL | if pass { ES_PASSWORD } else { 0 },
            20,
            edit_y,
            width - 40,
            26,
            hwnd,
            90,
            font,
        );
        focus = e;
    }
    if let Some(c) = &d.check {
        child("BUTTON", c, WS_TABSTOP.0 | BS_AUTOCHECKBOX, 20, check_y, width - 40, 22, hwnd, 91, font);
    }
    let n = d.buttons.len() as i32;
    let bw = 110;
    let mut x = width - 20 - n * bw - (n - 1) * 8;
    for (i, label) in d.buttons.iter().enumerate() {
        let id = if i == 0 { 1 } else { 100 + i as i32 };
        let b = child(
            "BUTTON",
            label,
            WS_TABSTOP.0 | if i == 0 { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON },
            x,
            btn_y,
            bw,
            28,
            hwnd,
            id,
            font,
        );
        if i == 0 && focus.0.is_null() {
            focus = b;
        }
        x += bw + 8;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        if !focus.0.is_null() {
            let _ = SetFocus(Some(focus));
        }
    }
    let esc = move || unsafe {
        let _ = DestroyWindow(hwnd);
    };
    pump(hwnd, Some(&esc));
    unsafe {
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
    let r = res.borrow().clone();
    r
}

/// Parola sorar. None: iptal.
pub fn ask_password(archive: &str, wrong: bool) -> Option<String> {
    let msg = if wrong {
        format!("Girilen parola yanlış.\n'{archive}' için parolayı tekrar girin:")
    } else {
        format!("'{archive}' parola korumalı.\nLütfen parolayı girin:")
    };
    let r = dialog(&Dlg {
        title: "AlpZip - Parola gerekli".into(),
        message: msg,
        buttons: vec!["Tamam".into(), "İptal".into()],
        edit: Some(true),
        check: None,
    });
    if r.button == Some(0) && !r.text.is_empty() { Some(r.text) } else { None }
}

pub struct ConflictAnswer {
    pub decision: Option<crate::copy::Decision>,
    pub apply_all: bool,
}

pub fn conflict_dialog(ci: &crate::copy::ConflictInfo) -> ConflictAnswer {
    use crate::copy::Decision;
    let name = file_name_str(&ci.dst);
    let msg = format!(
        "'{name}' hedefte zaten var.\n\nKaynak: {}  -  {}\nHedef:  {}  -  {}\n\nNe yapılsın?",
        fmt_size(ci.src_size),
        fmt_time(ci.src_time),
        fmt_size(ci.dst_size),
        fmt_time(ci.dst_time)
    );
    let r = dialog(&Dlg {
        title: "AlpZip - Dosya çakışması".into(),
        message: msg,
        buttons: vec!["Üzerine yaz".into(), "Atla".into(), "İkisini de tut".into()],
        edit: None,
        check: Some("Tümüne uygula".into()),
    });
    let decision = match r.button {
        Some(0) => Some(Decision::Overwrite),
        Some(1) => Some(Decision::Skip),
        Some(2) => Some(Decision::KeepBoth),
        _ => None,
    };
    ConflictAnswer { decision, apply_all: r.checked }
}

// ======================= Ana pencere =======================

pub fn run_main_window(version: &'static str, submit: Arc<dyn Fn(Vec<PathBuf>) + Send + Sync>) {
    static ONCE: Once = Once::new();
    register_class("AlpZipMain", HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _), &ONCE);
    let f_body = make_font(12, false);
    let f_big = make_font(24, true);
    let status = Rc::new(Cell::new(HWND::default()));
    let status2 = status.clone();
    let submit2 = submit.clone();
    let handler: Box<Handler> = Box::new(move |hwnd, msg, wp, _lp| unsafe {
        match msg {
            WM_CREATE => {
                let s = crate::settings::get();
                DragAcceptFiles(hwnd, true);
                child("STATIC", "AlpZip", SS_NOPREFIX, 20, 12, 400, 36, hwnd, 70, f_big);
                child("STATIC", "Hızlı arşiv ayıklama, sıkıştırma ve kopyalama", SS_NOPREFIX, 22, 50, 470, 20, hwnd, 71, f_body);
                child("BUTTON", "Dosya ilişkilendirmelerini kaydet", WS_TABSTOP.0 | BS_PUSHBUTTON, 20, 190, 235, 32, hwnd, 201, f_body);
                child("BUTTON", "Varsayılan ZIP uygulaması yap", WS_TABSTOP.0 | BS_PUSHBUTTON, 265, 190, 235, 32, hwnd, 202, f_body);
                let chk = |text: &str, y: i32, id: i32, on: bool| {
                    let h = child("BUTTON", text, WS_TABSTOP.0 | BS_AUTOCHECKBOX, 22, y, 480, 22, hwnd, id, f_body);
                    SendMessageW(h, BM_SETCHECK, Some(WPARAM(on as usize)), None);
                };
                chk("Ayıkladıktan sonra klasörü Gezgin'de aç", 238, 211, s.open_folder);
                chk("Ayıkladıktan sonra arşivi Geri Dönüşüm Kutusu'na taşı", 264, 212, s.recycle_archive);
                chk("Kopyalamayı xxh3 ile doğrula (daha yavaş)", 290, 213, s.verify_copy);
                chk("Maksimum sıkıştırma (daha küçük dosya, daha yavaş)", 316, 214, s.compress_level >= 9);
                let st_h = child("STATIC", "", SS_NOPREFIX, 22, 348, 480, 36, hwnd, 72, f_body);
                status2.set(st_h);
                child("BUTTON", "İlişkilendirmeleri kaldır", WS_TABSTOP.0 | BS_PUSHBUTTON, 20, 392, 170, 28, hwnd, 203, f_body);
                child("STATIC", &format!("Sürüm {version}"), SS_NOPREFIX, 205, 397, 120, 20, hwnd, 73, f_body);
                child("BUTTON", "Güncellemeleri denetle", WS_TABSTOP.0 | BS_PUSHBUTTON, 330, 392, 170, 28, hwnd, 221, f_body);
                Some(LRESULT(0))
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let zone = RECT { left: sc(20), top: sc(84), right: sc(500), bottom: sc(176) };
                let fill = CreateSolidBrush(rgb(240, 245, 252));
                let pen = CreatePen(PS_DASH, 1, rgb(110, 140, 190));
                let op = SelectObject(hdc, HGDIOBJ(pen.0));
                let ob = SelectObject(hdc, HGDIOBJ(fill.0));
                let _ = RoundRect(hdc, zone.left, zone.top, zone.right, zone.bottom, sc(14), sc(14));
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
                let _ = DeleteObject(HGDIOBJ(fill.0));
                let _ = DeleteObject(HGDIOBJ(pen.0));
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, rgb(50, 70, 110));
                let of = SelectObject(hdc, HGDIOBJ(f_body.0));
                draw_text(
                    hdc,
                    "Arşivleri buraya bırakın: hemen ayıklanır.\nDiğer dosya ve klasörler ZIP'e sıkıştırılır.",
                    RECT { left: zone.left, top: zone.top + (zone.bottom - zone.top) / 2 - sc(20), right: zone.right, bottom: zone.bottom },
                    DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
                );
                SelectObject(hdc, of);
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let hdc = HDC(wp.0 as *mut _);
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, rgb(20, 20, 24));
                Some(LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize))
            }
            WM_DROPFILES => {
                let hd = HDROP(wp.0 as *mut _);
                let n = DragQueryFileW(hd, 0xFFFF_FFFF, None);
                let mut paths = Vec::new();
                for i in 0..n {
                    let len = DragQueryFileW(hd, i, None) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let got = DragQueryFileW(hd, i, Some(&mut buf)) as usize;
                    paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..got])));
                }
                DragFinish(hd);
                if !paths.is_empty() {
                    submit2(paths);
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let id = (wp.0 & 0xFFFF) as i32;
                let set_status = |t: &str| {
                    let w = wide(t);
                    let _ = SetWindowTextW(status2.get(), PCWSTR(w.as_ptr()));
                };
                match id {
                    201 => match crate::shell::Reg::real().register(&display_path(&alp_common::paths::exe_path())) {
                        Ok(()) => set_status("İlişkilendirmeler ve sağ tık menüsü kaydedildi."),
                        Err(e) => set_status(&format!("Kayıt başarısız: {e}")),
                    },
                    202 => {
                        let r = crate::shell::Reg::real();
                        if !r.is_registered() {
                            let _ = r.register(&display_path(&alp_common::paths::exe_path()));
                        }
                        crate::shell::open_default_apps_settings();
                        set_status("Ayarlar açıldı: .zip için AlpZip'i seçin.");
                        message_box(
                            "AlpZip - Varsayılan uygulama",
                            "Windows, varsayılan uygulama seçimini yalnızca sizin yapmanıza izin verir.\n\nAçılan 'Varsayılan uygulamalar' sayfasında AlpZip'i bulun, '.zip' (ve isterseniz .7z, .rar) için AlpZip'i seçip 'Varsayılan yap'a tıklayın.\n\nAlpZip listede görünmüyorsa önce 'Dosya ilişkilendirmelerini kaydet' düğmesine basın.",
                            false,
                        );
                    }
                    203 => {
                        crate::shell::Reg::real().unregister();
                        set_status("İlişkilendirmeler ve sağ tık menüsü kaldırıldı.");
                    }
                    211..=214 => {
                        let on = GetDlgItem(Some(hwnd), id).map(|c| SendMessageW(c, BM_GETCHECK, None, None).0 == 1).unwrap_or(false);
                        crate::settings::update(|s| match id {
                            211 => s.open_folder = on,
                            212 => s.recycle_archive = on,
                            213 => s.verify_copy = on,
                            _ => s.compress_level = if on { 9 } else { 1 },
                        });
                    }
                    221 => {
                        set_status("Güncellemeler denetleniyor...");
                        let target = status2.get().0 as usize;
                        std::thread::spawn(move || {
                            let w = HWND(target as *mut _);
                            let text = match alp_common::update::check("alpzip", env!("CARGO_PKG_VERSION")) {
                                Some(info) => match alp_common::update::apply_self_update(&info, true) {
                                    Ok(true) => {
                                        message_box("AlpZip", &format!("Sürüm {} indirildi. AlpZip yeniden başlatılıyor.", info.latest_version), false);
                                        std::process::exit(0);
                                    }
                                    Ok(false) => "Güncelleme uygulanamadı (doğrulama veya indirme hatası).".to_string(),
                                    Err(e) => format!("Güncelleme hatası: {e}"),
                                },
                                None => "AlpZip güncel.".to_string(),
                            };
                            let t = wide(&text);
                            {
                                let _ = SetWindowTextW(w, PCWSTR(t.as_ptr()));
                            }
                        });
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                Some(LRESULT(0))
            }
            _ => None,
        }
    });
    let hwnd = create_window(
        "AlpZipMain",
        &format!("AlpZip {version}"),
        st(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0),
        WINDOW_EX_STYLE(0),
        sc(520),
        sc(436),
        handler,
    );
    if let Some(hwnd) = hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = UpdateWindow(hwnd);
        }
        pump(hwnd, None);
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(f_body.0));
        let _ = DeleteObject(HGDIOBJ(f_big.0));
    }
}
