use super::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Graphics::Dwm::{
    DwmFlush, DwmSetWindowAttribute, DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static FOCUS_CANCEL_GEN: AtomicU64 = AtomicU64::new(0);
static PANE_DARK: AtomicBool = AtomicBool::new(false);
static PANE_GLASS: AtomicBool = AtomicBool::new(false);
static PANE_MODAL_OPEN: AtomicBool = AtomicBool::new(false);
static PANE_CLIENT_DRAG: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Copy)]
struct SynthClick {
    pane: usize,
    x: i32,
    y: i32,
    cancel_gen: u64,
    expire_ms: u64,
}

static SYNTH_CLICK: Mutex<Option<SynthClick>> = Mutex::new(None);
const SYNTH_CLICK_TTL_MS: u64 = 80;

unsafe fn primary_mouse_down() -> bool {
    let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
        VK_RBUTTON
    } else {
        VK_LBUTTON
    };
    GetAsyncKeyState(button as i32) < 0
}

fn record_synth_click_at(pane: usize, x: i32, y: i32, cancel_gen: u64, now_ms: u64) {
    if let Ok(mut slot) = SYNTH_CLICK.lock() {
        *slot = Some(SynthClick {
            pane,
            x,
            y,
            cancel_gen,
            expire_ms: now_ms.saturating_add(SYNTH_CLICK_TTL_MS),
        });
    }
}

fn clear_synth_click(pane: usize, x: i32, y: i32, cancel_gen: u64) {
    if let Ok(mut slot) = SYNTH_CLICK.lock() {
        if slot.is_some_and(|s| s.pane == pane && s.x == x && s.y == y && s.cancel_gen == cancel_gen)
        {
            *slot = None;
        }
    }
}

fn take_matching_synth_click_at(
    pane: usize,
    x: i32,
    y: i32,
    now_ms: u64,
    cur_cancel_gen: u64,
    physical_primary_down: bool,
) -> bool {
    let Ok(mut slot) = SYNTH_CLICK.lock() else {
        return false;
    };
    let Some(s) = *slot else {
        return false;
    };
    if now_ms > s.expire_ms || s.cancel_gen != cur_cancel_gen {
        *slot = None;
        return false;
    }
    if physical_primary_down {
        return false;
    }
    if s.pane == pane && (x - s.x).abs() <= 2 && (y - s.y).abs() <= 2 {
        *slot = None;
        return true;
    }
    false
}

pub fn set_pane_modal_open(open: bool) {
    PANE_MODAL_OPEN.store(open, Ordering::Relaxed);
}

pub fn set_pane_client_drag(dragging: bool) {
    PANE_CLIENT_DRAG.store(dragging, Ordering::Relaxed);
}

fn should_focus_on_pane_click(
    modal_open: bool,
    client_drag: bool,
    cur_equals_child: bool,
    cur_is_descendant: bool,
) -> bool {
    !modal_open && !client_drag && !cur_equals_child && !cur_is_descendant
}

pub fn cancel_focus_unread() -> u64 {
    FOCUS_CANCEL_GEN.fetch_add(1, Ordering::SeqCst) + 1
}

fn focus_gen_active(expected: u64) -> bool {
    FOCUS_CANCEL_GEN.load(Ordering::SeqCst) == expected
}

fn sleep_until_cancel(total_ms: u64, cancel_gen: u64) -> bool {
    let mut left = total_ms;
    while left > 0 {
        if !focus_gen_active(cancel_gen) {
            return false;
        }
        let step = left.min(20);
        std::thread::sleep(Duration::from_millis(step));
        left -= step;
    }
    focus_gen_active(cancel_gen)
}

pub fn set_pane_theme(dark: bool) {
    PANE_DARK.store(dark, Ordering::Relaxed);
}

pub fn set_pane_glass(enabled: bool) {
    PANE_GLASS.store(enabled, Ordering::Relaxed);
}

const PANE_KIND_WECHAT: isize = 1;
const PANE_KIND_QQ: isize = 2;

fn pane_uses_glass_brush(pane_kind: isize, glass_host: bool) -> bool {
    glass_host && pane_kind == PANE_KIND_WECHAT
}

unsafe fn fill_pane_bg(w: HWND, dc: HDC, r: &RECT) {
    let kind = GetWindowLongPtrW(w, GWLP_USERDATA);
    if pane_uses_glass_brush(kind, PANE_GLASS.load(Ordering::Relaxed)) {
        // DWM 玻璃宿主上纯黑刷 = alpha 0 透明，让宿主 Mica 透给微信半透明边框/导航栏。
        FillRect(dc, r, GetStockObject(BLACK_BRUSH) as HBRUSH);
        return;
    }
    let rgb = if PANE_DARK.load(Ordering::Relaxed) {
        0x141414
    } else {
        0xFAFAFA
    };
    let brush = CreateSolidBrush(ui::colorref(rgb));
    FillRect(dc, r, brush);
    DeleteObject(brush as _);
}

pub unsafe fn disable_window_ime_tsf(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    windows_sys::Win32::UI::Input::Ime::ImmAssociateContext(hwnd, null_mut());
    thread_local! {
        static TSF_MGR: Option<windows::Win32::UI::TextServices::ITfThreadMgr> = unsafe {
            use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
            use windows::Win32::UI::TextServices::CLSID_TF_ThreadMgr;
            CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).ok()
        };
    }
    TSF_MGR.with(|opt| {
        if let Some(mgr) = opt {
            let _ = mgr.AssociateFocus(
                windows::Win32::Foundation::HWND(hwnd),
                None::<&windows::Win32::UI::TextServices::ITfDocumentMgr>,
            );
        }
    });
}

// 微信 4.2.x 与 QQ NT 效率模式客户区右上角关闭按钮实测几何（96 DPI，贴右边界与顶边）。
const WECHAT_CLOSE_BTN_W_DIP: i32 = 44;
const WECHAT_CLOSE_BTN_H_DIP: i32 = 40;
const QQ_CLOSE_BTN_W_DIP: i32 = 34;
const QQ_CLOSE_BTN_H_DIP: i32 = 38;

fn close_overlay_size_dip(kind: Kind) -> (i32, i32) {
    match kind {
        Kind::WeChat => (WECHAT_CLOSE_BTN_W_DIP, WECHAT_CLOSE_BTN_H_DIP),
        Kind::Qq => (QQ_CLOSE_BTN_W_DIP, QQ_CLOSE_BTN_H_DIP),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QqPulseOutcome {
    NotNeeded,
    Busy,
    Pulsed,
    Skipped,
}

const CURTAIN_CLASS: *const u16 = w!("OneChat.Curtain");

struct CurtainPaint {
    dc: HDC,
    w: i32,
    h: i32,
}

unsafe extern "system" fn curtain_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    match m {
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_NCHITTEST => HTTRANSPARENT as isize,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *const CurtainPaint;
            if !ptr.is_null() {
                let st = &*ptr;
                BitBlt(dc, 0, 0, st.w, st.h, st.dc, 0, 0, SRCCOPY);
            }
            EndPaint(w, &ps);
            0
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut CurtainPaint;
            if !ptr.is_null() {
                SetWindowLongPtrW(w, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            0
        }
        _ => DefWindowProcW(w, m, wp, lp),
    }
}

pub struct ScreenCurtain {
    hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
}

fn curtain_cover_rect(pane_r: RECT, top_r: RECT) -> RECT {
    RECT {
        left: pane_r.left.min(top_r.left),
        top: pane_r.top.min(top_r.top),
        right: pane_r.right.max(top_r.right),
        bottom: pane_r.bottom.max(top_r.bottom),
    }
}

impl ScreenCurtain {
    unsafe fn capture_rect(owner: HWND, r: RECT) -> Option<Self> {
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w <= 16 || h <= 16 {
            return None;
        }
        static REGISTERED: std::sync::Once = std::sync::Once::new();
        let inst = GetModuleHandleW(null());
        REGISTERED.call_once(|| {
            let wc = WNDCLASSW {
                hInstance: inst,
                lpfnWndProc: Some(curtain_proc),
                lpszClassName: CURTAIN_CLASS,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        let _ = DwmFlush();
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(screen);
        if dc.is_null() {
            ReleaseDC(null_mut(), screen);
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() {
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
            return None;
        }
        let old = SelectObject(dc, bmp as _);
        let copied = BitBlt(dc, 0, 0, w, h, screen, r.left, r.top, SRCCOPY) != 0 && GdiFlush() != 0;
        ReleaseDC(null_mut(), screen);
        if !copied {
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
            return None;
        }
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            CURTAIN_CLASS,
            null(),
            WS_POPUP,
            r.left,
            r.top,
            w,
            h,
            owner,
            null_mut(),
            inst,
            null(),
        );
        if hwnd.is_null() {
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
            return None;
        }
        let paint_state = Box::into_raw(Box::new(CurtainPaint { dc, w, h }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, paint_state as isize);
        disable_window_ime_tsf(hwnd);
        for (attr, value) in [
            (DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED),
            (DWMWA_TRANSITIONS_FORCEDISABLED, 1),
            (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND),
        ] {
            DwmSetWindowAttribute(hwnd, attr as u32, (&value as *const i32).cast(), 4);
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        UpdateWindow(hwnd);
        let _ = DwmFlush();
        Some(Self { hwnd, dc, bmp, old })
    }

    pub unsafe fn demote_below_rail(&self, rail_hwnd: HWND) {
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            return;
        }
        SetWindowPos(
            self.hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        if !rail_hwnd.is_null() && IsWindow(rail_hwnd) != 0 && IsWindowVisible(rail_hwnd) != 0 {
            SetWindowPos(
                self.hwnd,
                rail_hwnd,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for ScreenCurtain {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp as _);
            DeleteDC(self.dc);
        }
    }
}
const OVERLAY_CLASS: *const u16 = w!("OneChat.CloseOverlay");
const OVERLAY_HOST_PROP: *const u16 = w!("OneChat.CloseOverlayHost");
const OVERLAY_LAYERED_PROP: *const u16 = w!("OneChat.CloseOverlayLayered");
const EDGE_OVERLAY_CLASS: *const u16 = w!("OneChat.EdgeOverlay");
const EDGE_BORDER_DIP: i32 = 6;
const EDGE_CORNER_DIP: i32 = 12;

// 嵌入区铺满宿主客户区，覆盖四条 6 DIP 外边缘与四个 12 DIP 角落缩放热区。
fn edge_resize_code(x: i32, y: i32, width: i32, height: i32, dpi: i32) -> Option<usize> {
    if x < 0 || y < 0 || x >= width || y >= height || width <= 0 || height <= 0 {
        return None;
    }
    let border = ui::scale(EDGE_BORDER_DIP, dpi).max(EDGE_BORDER_DIP);
    let corner = ui::scale(EDGE_CORNER_DIP, dpi).max(EDGE_CORNER_DIP);
    let top = y < border;
    let bottom = y >= height - border;
    let left = x < border;
    let right = x >= width - border;
    if top && x < corner {
        return Some(HTTOPLEFT as usize);
    }
    if top && x >= width - corner {
        return Some(HTTOPRIGHT as usize);
    }
    if bottom && x < corner {
        return Some(HTBOTTOMLEFT as usize);
    }
    if bottom && x >= width - corner {
        return Some(HTBOTTOMRIGHT as usize);
    }
    if left {
        return Some(if y < corner {
            HTTOPLEFT
        } else if y >= height - corner {
            HTBOTTOMLEFT
        } else {
            HTLEFT
        } as usize);
    }
    if right {
        return Some(if y < corner {
            HTTOPRIGHT
        } else if y >= height - corner {
            HTBOTTOMRIGHT
        } else {
            HTRIGHT
        } as usize);
    }
    if top {
        return Some(HTTOP as usize);
    }
    if bottom {
        return Some(HTBOTTOM as usize);
    }
    None
}

fn edge_resize_cursor(ht: u32) -> Option<*const u16> {
    match ht {
        HTLEFT | HTRIGHT => Some(IDC_SIZEWE),
        HTTOP | HTBOTTOM => Some(IDC_SIZENS),
        HTTOPLEFT | HTBOTTOMRIGHT => Some(IDC_SIZENWSE),
        HTTOPRIGHT | HTBOTTOMLEFT => Some(IDC_SIZENESW),
        _ => None,
    }
}

unsafe fn edge_overlay_ht(w: HWND, lp: isize) -> Option<usize> {
    let pane = GetParent(w);
    if pane.is_null() {
        return None;
    }
    let host = GetParent(pane);
    if host.is_null() || IsZoomed(host) != 0 {
        return None;
    }
    let mut pt = POINT {
        x: (lp & 0xffff) as i16 as i32,
        y: ((lp >> 16) & 0xffff) as i16 as i32,
    };
    if ScreenToClient(pane, &mut pt) == 0 {
        return None;
    }
    let mut cr = RECT::default();
    if GetClientRect(pane, &mut cr) == 0 {
        return None;
    }
    let dpi = GetDpiForWindow(pane).max(96) as i32;
    edge_resize_code(pt.x, pt.y, cr.right, cr.bottom, dpi)
}

unsafe fn edge_overlay_nclbuttondown(w: HWND, wp: usize, lp: isize) -> Option<isize> {
    if edge_resize_cursor(wp as u32).is_none() {
        return None;
    }
    let pane = GetParent(w);
    let host = GetParent(pane);
    if host.is_null() || IsWindow(host) == 0 {
        return None;
    }
    // 走宿主原生 DefWindowProc 缩放循环，保留系统尺寸约束与贴边行为。
    SendMessageW(host, WM_NCLBUTTONDOWN, wp, lp);
    Some(0)
}

unsafe fn paint_close_overlay_fallback(w: HWND, dc: HDC) {
    let dark = PANE_DARK.load(Ordering::Relaxed);
    let mut r = RECT::default();
    GetClientRect(w, &mut r);
    let bg = CreateSolidBrush(ui::colorref(if dark { 0x1F1F1F } else { 0xF3F3F3 }));
    FillRect(dc, &r, bg);
    DeleteObject(bg as _);
    let fg = if dark { 0xD0D0D0 } else { 0x3A3A3A };
    let pen = CreatePen(PS_SOLID, 1, ui::colorref(fg));
    let old = SelectObject(dc, pen as _);
    let cx = (r.left + r.right) / 2;
    let cy = (r.top + r.bottom) / 2;
    let d = 5;
    MoveToEx(dc, cx - d, cy - d, null_mut());
    LineTo(dc, cx + d, cy + d);
    MoveToEx(dc, cx + d, cy - d, null_mut());
    LineTo(dc, cx - d, cy + d);
    SelectObject(dc, old);
    DeleteObject(pen as _);
}

unsafe extern "system" fn close_overlay_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    match m {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            // 有 DWM 时用近透明 layered 子窗透出微信原生 ×；无 DWM 的隔离桌面回退自绘匹配 ×。
            if GetPropW(w, OVERLAY_LAYERED_PROP).is_null() {
                paint_close_overlay_fallback(w, dc);
            }
            EndPaint(w, &ps);
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_NCHITTEST => edge_overlay_ht(w, lp).unwrap_or(HTCLIENT as usize) as isize,
        WM_SETCURSOR => {
            if let Some(cursor) = edge_resize_cursor((lp & 0xffff) as u32) {
                SetCursor(LoadCursorW(null_mut(), cursor));
                return 1;
            }
            DefWindowProcW(w, m, wp, lp)
        }
        WM_NCLBUTTONDOWN => {
            if let Some(res) = edge_overlay_nclbuttondown(w, wp, lp) {
                return res;
            }
            DefWindowProcW(w, m, wp, lp)
        }
        WM_LBUTTONUP => {
            // 命中微信自带 × 区域：仅通知宿主自身收至 OneChat 托盘，绝不把点击透传给微信。
            let host = GetPropW(w, OVERLAY_HOST_PROP) as HWND;
            if !host.is_null() && IsWindow(host) != 0 {
                PostMessageW(host, WM_CLOSE, 0, 0);
            }
            0
        }
        WM_LBUTTONDOWN
        | WM_LBUTTONDBLCLK
        | WM_RBUTTONDOWN
        | WM_RBUTTONUP
        | WM_MBUTTONDOWN
        | WM_MBUTTONUP => 0,
        _ => DefWindowProcW(w, m, wp, lp),
    }
}

unsafe extern "system" fn edge_overlay_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    match m {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(w, &mut ps);
            EndPaint(w, &ps);
            0
        }
        WM_PRINTCLIENT | WM_PRINT => 0,
        WM_NCHITTEST => edge_overlay_ht(w, lp).unwrap_or(HTCLIENT as usize) as isize,
        WM_SETCURSOR => {
            if let Some(cursor) = edge_resize_cursor((lp & 0xffff) as u32) {
                SetCursor(LoadCursorW(null_mut(), cursor));
                return 1;
            }
            DefWindowProcW(w, m, wp, lp)
        }
        WM_NCLBUTTONDOWN => {
            if let Some(res) = edge_overlay_nclbuttondown(w, wp, lp) {
                return res;
            }
            DefWindowProcW(w, m, wp, lp)
        }
        _ => DefWindowProcW(w, m, wp, lp),
    }
}

unsafe fn ensure_edge_overlay_class() -> *const u16 {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        let wc = WNDCLASSW {
            hInstance: GetModuleHandleW(null()),
            lpfnWndProc: Some(edge_overlay_proc),
            lpszClassName: EDGE_OVERLAY_CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
    EDGE_OVERLAY_CLASS
}

unsafe fn create_edge_overlay(pane: HWND) -> HWND {
    let class = ensure_edge_overlay_class();
    let inst = GetModuleHandleW(null());
    let mut overlay = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_NOACTIVATE,
        class,
        null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        1,
        1,
        pane,
        null_mut(),
        inst,
        null(),
    );
    if !overlay.is_null() && SetLayeredWindowAttributes(overlay, 0, 1, LWA_ALPHA) == 0 {
        DestroyWindow(overlay);
        overlay = null_mut();
    }
    // 应用 manifest 声明 Windows 10/11 supportedOS 后 layered 子窗可用；
    // 若仍不可用则不创建普通子窗，避免遮挡客户端像素形成灰/黑边（此时仅缺少边缘缩放热区）。
    if !overlay.is_null() {
        disable_window_ime_tsf(overlay);
        SetWindowPos(
            overlay,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    overlay
}

unsafe fn ensure_overlay_class() -> *const u16 {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        let wc = WNDCLASSW {
            hInstance: GetModuleHandleW(null()),
            lpfnWndProc: Some(close_overlay_proc),
            lpszClassName: OVERLAY_CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
    OVERLAY_CLASS
}

unsafe fn create_close_overlay(pane: HWND, host: HWND) -> HWND {
    let class = ensure_overlay_class();
    let inst = GetModuleHandleW(null());
    let mut overlay = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_NOACTIVATE,
        class,
        null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        1,
        1,
        pane,
        null_mut(),
        inst,
        null(),
    );
    let mut layered = !overlay.is_null();
    if overlay.is_null() {
        // 隔离桌面等无 DWM 环境不支持 layered 子窗，回退普通子窗自绘 ×。
        overlay = CreateWindowExW(
            WS_EX_NOACTIVATE,
            class,
            null(),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            pane,
            null_mut(),
            inst,
            null(),
        );
        layered = false;
    }
    if overlay.is_null() {
        return null_mut();
    }
    if layered && SetLayeredWindowAttributes(overlay, 0, 1, LWA_ALPHA) != 0 {
        SetPropW(overlay, OVERLAY_LAYERED_PROP, 1 as HANDLE);
    }
    disable_window_ime_tsf(overlay);
    SetPropW(overlay, OVERLAY_HOST_PROP, host as HANDLE);
    overlay
}

unsafe fn find_child_class(pane: HWND, wanted: &str) -> HWND {
    let mut child = GetWindow(pane, GW_CHILD);
    while !child.is_null() {
        let mut class = [0u16; 64];
        let n = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32);
        if n > 0 {
            let name = String::from_utf16_lossy(&class[..n as usize]);
            if name == wanted {
                return child;
            }
        }
        child = GetWindow(child, GW_HWNDNEXT);
    }
    null_mut()
}

unsafe fn find_close_overlay(pane: HWND) -> HWND {
    find_child_class(pane, "OneChat.CloseOverlay")
}

unsafe fn find_edge_overlay(pane: HWND) -> HWND {
    find_child_class(pane, "OneChat.EdgeOverlay")
}

// 取 pane 下真正的客户端子窗（跳过关闭覆盖窗），供点击聚焦判断使用。
unsafe fn pane_client_child(pane: HWND) -> HWND {
    let mut child = GetWindow(pane, GW_CHILD);
    while !child.is_null() {
        let mut class = [0u16; 64];
        let n = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32);
        if n > 0 {
            let name = String::from_utf16_lossy(&class[..n as usize]);
            if name != "OneChat.CloseOverlay" && name != "OneChat.EdgeOverlay" {
                return child;
            }
        }
        child = GetWindow(child, GW_HWNDNEXT);
    }
    null_mut()
}

unsafe fn overlay_hit_click(pane: HWND, lp: isize) -> bool {
    let px = (lp & 0xffff) as i16 as i32;
    let py = ((lp >> 16) & 0xffff) as i16 as i32;
    let overlay = find_close_overlay(pane);
    if !overlay.is_null() && IsWindowVisible(overlay) != 0 {
        let mut pt = POINT { x: px, y: py };
        if ClientToScreen(pane, &mut pt) != 0 {
            let mut r = RECT::default();
            if GetWindowRect(overlay, &mut r) != 0
                && pt.x >= r.left
                && pt.x < r.right
                && pt.y >= r.top
                && pt.y < r.bottom
            {
                return true;
            }
        }
    }
    // 边缘缩放覆盖层命中同样不触发 pane 聚焦/PANE_CLICK。
    let edge = find_edge_overlay(pane);
    if edge.is_null() || IsWindowVisible(edge) == 0 {
        return false;
    }
    let mut cr = RECT::default();
    if GetClientRect(pane, &mut cr) == 0 {
        return false;
    }
    let dpi = GetDpiForWindow(pane).max(96) as i32;
    edge_resize_code(px, py, cr.right, cr.bottom, dpi).is_some()
}

unsafe extern "system" fn pane_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    match m {
        WM_ERASEBKGND => {
            let dc = wp as HDC;
            let mut r = RECT::default();
            if !dc.is_null() && GetClientRect(w, &mut r) != 0 {
                fill_pane_bg(w, dc, &r);
            }
            return 1;
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            fill_pane_bg(w, dc, &ps.rcPaint);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PARENTNOTIFY => {
            let ev = (wp & 0xffff) as u32;
            if matches!(ev, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                if ev == WM_LBUTTONDOWN {
                    let px = (lp & 0xffff) as i16 as i32;
                    let py = ((lp >> 16) & 0xffff) as i16 as i32;
                    let cur_gen = FOCUS_CANCEL_GEN.load(Ordering::SeqCst);
                    if take_matching_synth_click_at(
                        w as usize,
                        px,
                        py,
                        GetTickCount64(),
                        cur_gen,
                        primary_mouse_down(),
                    ) {
                        // 忽略 post_client_click 自己冒泡的 WM_PARENTNOTIFY，避免自杀取消 FocusUnread。
                        return DefWindowProcW(w, m, wp, lp);
                    }
                }
                let parent = GetParent(w);
                if !parent.is_null() {
                    // 关闭覆盖窗命中时由覆盖窗自行通知宿主收托盘，不触发 pane 聚焦/PANE_CLICK。
                    if overlay_hit_click(w, lp) {
                        return DefWindowProcW(w, m, wp, lp);
                    }
                    if IsWindowVisible(w) != 0
                        && IsWindowVisible(parent) != 0
                        && IsIconic(parent) == 0
                        && IsWindowEnabled(parent) != 0
                        && GetWindowLongW(parent, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE == 0
                    {
                        let child = pane_client_child(w);
                        if !child.is_null()
                            && IsWindowVisible(child) != 0
                            && IsHungAppWindow(child) == 0
                        {
                            let cur = GetFocus();
                            let modal_open = PANE_MODAL_OPEN.load(Ordering::Relaxed);
                            let client_drag = PANE_CLIENT_DRAG.load(Ordering::Relaxed);
                            let cur_is_descendant = !cur.is_null() && IsChild(child, cur) != 0;
                            if should_focus_on_pane_click(
                                modal_open,
                                client_drag,
                                cur == child,
                                cur_is_descendant,
                            ) && badge::pause_guard_for(child as usize, Duration::ZERO).is_drained()
                            {
                                SetFocus(child);
                            }
                        }
                    }
                    let msg = if ev == WM_LBUTTONDOWN {
                        PANE_CLICK
                    } else {
                        PANE_INPUT
                    };
                    PostMessageW(parent, msg, w as usize, lp);
                }
            }
            DefWindowProcW(w, m, wp, lp)
        }
        _ => DefWindowProcW(w, m, wp, lp),
    }
}

unsafe fn ensure_pane_class() -> *const u16 {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    let cls = w!("OneChat.Pane");
    REGISTERED.call_once(|| {
        let wc = WNDCLASSW {
            hInstance: GetModuleHandleW(null()),
            lpfnWndProc: Some(pane_proc),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
    cls
}

pub fn next_client_id() -> u64 {
    NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::*;

pub const ACCOUNT_READY: u32 = WM_APP + 9;
pub const NEXT_UNREAD_MISS: u32 = WM_APP + 15;
pub const PANE_CLICK: u32 = WM_APP + 16;
pub const PANE_INPUT: u32 = WM_APP + 18;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    WeChat,
    Qq,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceSync {
    Unchanged,
    Restored,
    Deferred,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::WeChat => "微信",
            Self::Qq => "QQ",
        }
    }

    pub fn matches_path(self, path: &std::path::Path) -> bool {
        path.file_name().is_some_and(|n| match self {
            Self::WeChat => {
                n.eq_ignore_ascii_case("Weixin.exe") || n.eq_ignore_ascii_case("WeChat.exe")
            }
            Self::Qq => n.eq_ignore_ascii_case("QQ.exe"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadPreview {
    pub sender: String,
    pub snippet: String,
}

impl UnreadPreview {
    pub fn summary(&self) -> String {
        let s = self.sender.trim();
        let m = self.snippet.trim();
        if m.is_empty() {
            s.to_owned()
        } else if s.is_empty() {
            m.to_owned()
        } else {
            format!("{s}：{m}")
        }
    }
}

pub struct Client {
    #[allow(dead_code)]
    pub id: u64,
    pub generation: u64,
    pub kind: Kind,
    pub hwnd: HWND,
    pub pid: u32,
    pub start_time: u64,
    pub key: String,
    pub account: Option<String>,
    pub account_probes: u8,
    pub number: usize,
    pub note: String,
    pub tone: Option<usize>,
    pub badge_mode: desktop::BadgeMode,
    pub avatar_path: Option<String>,
    pub account_avatar: Option<Arc<Avatar>>,
    pub avatar_probe_at: Option<Instant>,
    pub avatar_rechecks_left: u8,
    pub focus: HWND,
    pub badge: bool,
    pub badge_count: u32,
    pub flash: bool,
    pub tray_flash: bool,
    pub count: u32,
    // 按窗口记录本次尚未查看的提醒，拖拽改变顺序不会改变目标。
    pub pending: Option<Instant>,
    pub failed: Option<&'static str>,
    pub embedded: Option<Embedded>,
    pub unread_preview: Option<UnreadPreview>,
    pub preview_probe_at: Option<Instant>,
    pub preview_sig: Option<(u32, u32, bool, bool)>,
    pub preview_empty_retries: u8,
    pub last_notified_preview: Option<(String, String)>,
}

pub struct Embedded {
    pub pane: HWND,
    pub surface: HWND,
    pub overlay: HWND,
    pub edge_overlay: HWND,
    pub parked: bool,
    pub hidden_by_close: bool,
    pub last_badge_sample: Option<Instant>,
    gpu_child_missing_since: Option<(Instant, u8)>,
    pub attached_at: u64,
    orig_parent: HWND,
    was_visible: bool,
    placement: WINDOWPLACEMENT,
    style: u32,
    exstyle: u32,
    last_screen_pos: Cell<Option<(i32, i32)>>,
    // 首次接入后同步状态机：同尺寸再接入时通过真实异步 1px 宽扰动再恢复，
    // 迫使 Chromium/Electron 产生真实不同宽度的 resize 并重建跨进程 DComp/Viz 表面，避免白屏。
    post_attach_sync: Cell<PostAttachSync>,
    qq_tsf_dirty: Cell<bool>,
}

const POST_ATTACH_NUDGE_TIMEOUT_MS: u64 = 350;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostAttachSync {
    None,
    Pending,
    Nudging {
        nudge_w: i32,
        target_w: i32,
        target_h: i32,
        started_at: Instant,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostAttachStep {
    Normal,
    StartNudge { nudge_w: i32, target_h: i32 },
    WaitNudge,
    RestoreTarget { target_w: i32, target_h: i32 },
}

fn step_post_attach_sync(
    state: PostAttachSync,
    cur_w: i32,
    cur_h: i32,
    target_w: i32,
    target_h: i32,
    now: Instant,
) -> (PostAttachSync, PostAttachStep) {
    match state {
        PostAttachSync::None => (PostAttachSync::None, PostAttachStep::Normal),
        PostAttachSync::Pending => {
            if cur_w != target_w || cur_h != target_h {
                (PostAttachSync::None, PostAttachStep::Normal)
            } else {
                let nudge_w = (target_w - 1).max(1);
                (
                    PostAttachSync::Nudging {
                        nudge_w,
                        target_w,
                        target_h,
                        started_at: now,
                    },
                    PostAttachStep::StartNudge { nudge_w, target_h },
                )
            }
        }
        PostAttachSync::Nudging {
            nudge_w,
            target_w: nudged_w,
            target_h: nudged_h,
            started_at,
        } => {
            if target_w != nudged_w || target_h != nudged_h {
                (PostAttachSync::None, PostAttachStep::Normal)
            } else if cur_w == nudge_w
                || now.saturating_duration_since(started_at)
                    >= Duration::from_millis(POST_ATTACH_NUDGE_TIMEOUT_MS)
            {
                (
                    PostAttachSync::None,
                    PostAttachStep::RestoreTarget { target_w, target_h },
                )
            } else {
                (state, PostAttachStep::WaitNudge)
            }
        }
    }
}

const GPU_MISSING_DEBOUNCE_COUNT: u8 = 3;
const GPU_MISSING_DEBOUNCE_MS: u64 = 1500;

fn should_unpark_on_missing_gpu_child(
    missing_state: &mut Option<(Instant, u8)>,
    now: Instant,
) -> bool {
    let (since, count) = match missing_state {
        Some((since, count)) => {
            *count = count.saturating_add(1);
            (*since, *count)
        }
        None => {
            *missing_state = Some((now, 1));
            (now, 1)
        }
    };
    count >= GPU_MISSING_DEBOUNCE_COUNT
        || now.saturating_duration_since(since) >= Duration::from_millis(GPU_MISSING_DEBOUNCE_MS)
}

fn parse_title(kind: Kind, s: &str) -> Option<u32> {
    let s = s.to_lowercase().replace(char::is_whitespace, "");
    let bases: &[&str] = match kind {
        Kind::WeChat => &["微信", "wechat", "weixin"],
        Kind::Qq => &["qq"],
    };
    for &base in bases {
        let Some(extra) = s.strip_prefix(base).or_else(|| s.strip_suffix(base)) else {
            continue;
        };
        if extra.is_empty() {
            return Some(0);
        }
        for (a, b) in [('(', ')'), ('[', ']'), ('（', '）'), ('【', '】')] {
            if let Some(n) = extra.strip_prefix(a).and_then(|n| n.strip_suffix(b)) {
                let n = n.strip_suffix('+').unwrap_or(n);
                if n.bytes().all(|b| b.is_ascii_digit()) {
                    return n.parse().ok();
                }
            }
        }
    }
    None
}

// 直接从内核读取窗口标题缓冲（绝不跨进程发 WM_GETTEXT），不可用时再走带超时的非阻塞回退。
unsafe fn read_window_text_nonblocking(w: HWND, buf: &mut [u16]) -> usize {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    type InternalGetWindowTextFn = unsafe extern "system" fn(HWND, *mut u16, i32) -> i32;
    static INTERNAL_GET_TEXT: std::sync::OnceLock<Option<InternalGetWindowTextFn>> =
        std::sync::OnceLock::new();
    let func = *INTERNAL_GET_TEXT.get_or_init(|| {
        let module = GetModuleHandleW(w!("user32.dll"));
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, b"InternalGetWindowText\0".as_ptr())
            .map(|p| std::mem::transmute::<_, InternalGetWindowTextFn>(p))
    });
    if let Some(f) = func {
        SetLastError(0);
        let len = f(w, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            return (len as usize).min(buf.len());
        }
        if GetLastError() == 0 {
            return 0;
        }
    }
    let mut copied = 0usize;
    if SendMessageTimeoutW(
        w,
        WM_GETTEXT,
        buf.len(),
        buf.as_mut_ptr() as isize,
        SMTO_ABORTIFHUNG | SMTO_NOTIMEOUTIFNOTHUNG,
        15,
        &mut copied,
    ) != 0
    {
        return copied.min(buf.len());
    }
    0
}

unsafe fn window_count(kind: Kind, w: HWND) -> Option<u32> {
    let mut buf = [0u16; 96];
    let len = read_window_text_nonblocking(w, &mut buf);
    parse_title(kind, &String::from_utf16_lossy(&buf[..len]))
}

#[test]
fn titles_and_paths() {
    for (s, n) in [
        ("微信", 0),
        ("[18] 微信", 18),
        ("WeChat (3)", 3),
        ("微信（99+）", 99),
        ("【6】Weixin", 6),
    ] {
        assert_eq!(parse_title(Kind::WeChat, s), Some(n));
        assert_eq!(parse_title(Kind::Qq, s), None);
    }
    for s in [
        "微信登录",
        "WeChat Login",
        "文件传输助手",
        "微信读书",
        "微信(1) 来信",
    ] {
        assert!(parse_title(Kind::WeChat, s).is_none());
    }
    for (s, n) in [("QQ", 0), ("[7] QQ", 7), ("QQ (99+)", 99), ("（4）QQ", 4)] {
        assert_eq!(parse_title(Kind::Qq, s), Some(n));
        assert_eq!(parse_title(Kind::WeChat, s), None);
    }
    for s in [
        "QQ 登录",
        "QQ音乐",
        "QQ (1) 设置",
        "QQ浏览器",
        "QQ (x)",
        "QQ (2++)",
        "QQ (99999999999)",
    ] {
        assert!(parse_title(Kind::Qq, s).is_none());
    }
    assert!(Kind::WeChat.matches_path(std::path::Path::new(r"C:\Program Files\Tencent\Weixin.exe")));
    assert!(!Kind::WeChat.matches_path(std::path::Path::new(r"C:\FakeWeixin.exe")));
    assert!(Kind::Qq.matches_path(std::path::Path::new(r"D:\QQ\qq.EXE")));
    assert!(!Kind::Qq.matches_path(std::path::Path::new(r"D:\QQ\QQMusic.exe")));
}

// 只查询程序路径和启动时间，不请求读取进程内存的权限。
unsafe fn identity(kind: Kind, w: HWND, pid: u32) -> Option<(String, u64)> {
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return None;
    }
    let mut path = [0; 1024];
    let mut len = path.len() as u32;
    let mut start = FILETIME::default();
    let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) != 0
        && GetProcessTimes(
            process,
            &mut start,
            &mut FILETIME::default(),
            &mut FILETIME::default(),
            &mut FILETIME::default(),
        ) != 0;
    CloseHandle(process);
    if !ok || !kind.matches_path(&PathBuf::from(OsString::from_wide(&path[..len as usize]))) {
        return None;
    }
    let ts = ((start.dwHighDateTime as u64) << 32) | start.dwLowDateTime as u64;
    // 保留旧微信配置键。QQ 的不同主窗口可以共用同一个进程和线程。
    let key = match kind {
        Kind::WeChat => format!("{pid}-{ts:016x}"),
        Kind::Qq => format!("qq-{pid}-{ts:016x}-{w:p}"),
    };
    Some((key, ts))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QqWindowMode {
    Efficiency,
    Classic,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowMatch {
    Client(Kind),
    QqClassic,
}

fn classify_qq_window(style: u32, width: i32, height: i32, dpi: i32) -> Option<QqWindowMode> {
    if style & WS_THICKFRAME == 0 {
        return None;
    }
    let dpi = dpi.max(96);
    if height < 350 * dpi / 96 {
        return None;
    }
    if style & WS_MAXIMIZEBOX != 0 && width >= 540 * dpi / 96 {
        return Some(QqWindowMode::Efficiency);
    }
    (width >= 260 * dpi / 96).then_some(QqWindowMode::Classic)
}

unsafe fn classify_window_raw(w: HWND, require_visible: bool) -> Option<WindowMatch> {
    let style = GetWindowLongW(w, GWL_STYLE) as u32;
    if (require_visible && IsWindowVisible(w) == 0)
        || !GetWindow(w, GW_OWNER).is_null()
        || style & WS_CHILD != 0
        || GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
    {
        return None;
    }
    let mut class = [0; 128];
    let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32);
    let class = String::from_utf16_lossy(&class[..n as usize]);
    let is_wechat = (class.starts_with("Qt") && class.ends_with("QWindowIcon"))
        || class == "WeChatMainWndForPC";
    let is_qq = !is_wechat
        && class == "Chrome_WidgetWin_1"
        && (style & WS_THICKFRAME != 0)
        && !FindWindowExW(w, null_mut(), w!("Chrome_RenderWidgetHostHWND"), null()).is_null();
    if !is_wechat && !is_qq {
        return None;
    }
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as _,
        ..Default::default()
    };
    if GetWindowPlacement(w, &mut wp) == 0 {
        return None;
    }
    let mut r = wp.rcNormalPosition;
    if IsZoomed(w) != 0 {
        GetWindowRect(w, &mut r);
    }
    let dpi = GetDpiForWindow(w).max(96) as i32;
    let (width, height) = (r.right - r.left, r.bottom - r.top);
    if is_wechat {
        (width >= 540 * dpi / 96 && height >= 350 * dpi / 96)
            .then_some(WindowMatch::Client(Kind::WeChat))
    } else {
        match classify_qq_window(style, width, height, dpi)? {
            QqWindowMode::Efficiency => Some(WindowMatch::Client(Kind::Qq)),
            QqWindowMode::Classic => Some(WindowMatch::QqClassic),
        }
    }
}

unsafe fn classify_window(w: HWND) -> Option<WindowMatch> {
    classify_window_raw(w, true)
}

unsafe fn window_kind(w: HWND) -> Option<Kind> {
    match classify_window(w) {
        Some(WindowMatch::Client(kind)) => Some(kind),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QqWindowObs {
    pid: u32,
    mode: QqWindowMode,
    visible: bool,
}

fn count_qq_classic_windows(obs: &[QqWindowObs], embedded_qq_pids: &[u32]) -> usize {
    let mut visible_classic = 0usize;
    let mut excluded_hidden_pids = std::collections::HashSet::with_capacity(embedded_qq_pids.len());
    for &pid in embedded_qq_pids {
        excluded_hidden_pids.insert(pid);
    }
    for item in obs {
        if item.visible {
            match item.mode {
                QqWindowMode::Efficiency => {
                    excluded_hidden_pids.insert(item.pid);
                }
                QqWindowMode::Classic => {
                    visible_classic += 1;
                    excluded_hidden_pids.insert(item.pid);
                }
            }
        }
    }
    let mut hidden_classic_pids = std::collections::HashSet::new();
    for item in obs {
        if !item.visible
            && item.mode == QqWindowMode::Classic
            && !excluded_hidden_pids.contains(&item.pid)
        {
            hidden_classic_pids.insert(item.pid);
        }
    }
    visible_classic + hidden_classic_pids.len()
}

pub unsafe fn discover_qq_classic_count(embedded_qq_pids: &[u32]) -> usize {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        let visible = IsWindowVisible(w) != 0;
        let mode = match classify_window_raw(w, false) {
            Some(WindowMatch::QqClassic) => QqWindowMode::Classic,
            Some(WindowMatch::Client(Kind::Qq)) if visible => QqWindowMode::Efficiency,
            _ => return 1,
        };
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        if identity(Kind::Qq, w, pid).is_some() && window_count(Kind::Qq, w).is_some() {
            let obs = &mut *(data as *mut Vec<QqWindowObs>);
            obs.push(QqWindowObs { pid, mode, visible });
        }
        1
    }
    let mut obs = Vec::new();
    EnumWindows(Some(visit), &mut obs as *mut Vec<QqWindowObs> as _);
    count_qq_classic_windows(&obs, embedded_qq_pids)
}

pub unsafe fn discover() -> Vec<Client> {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        if let Some(kind) = window_kind(w) {
            let mut pid = 0;
            GetWindowThreadProcessId(w, &mut pid);
            if let Some((key, start_time)) = identity(kind, w, pid) {
                // Chrome 类名也用于浏览器等程序，先确认可执行文件再检查标题。
                if window_count(kind, w).is_none() {
                    return 1;
                }
                let found = &mut *(data as *mut Vec<Client>);
                found.push(Client {
                    id: next_client_id(),
                    generation: next_generation(),
                    kind,
                    hwnd: w,
                    pid,
                    start_time,
                    key,
                    account: None,
                    account_probes: 0,
                    number: 0,
                    note: String::new(),
                    tone: None,
                    badge_mode: desktop::BadgeMode::Account,
                    avatar_path: None,
                    account_avatar: None,
                    avatar_probe_at: None,
                    avatar_rechecks_left: 0,
                    focus: null_mut(),
                    count: 0,
                    badge: false,
                    badge_count: 0,
                    flash: false,
                    tray_flash: false,
                    pending: None,
                    failed: None,
                    embedded: None,
                    unread_preview: None,
                    preview_probe_at: None,
                    preview_sig: None,
                    preview_empty_retries: 0,
                    last_notified_preview: None,
                });
            }
        }
        1
    }
    let mut found = Vec::new();
    EnumWindows(Some(visit), &mut found as *mut Vec<Client> as _);
    found
}

unsafe fn set_style(w: HWND, index: i32, value: u32) -> bool {
    SetLastError(0);
    SetWindowLongW(w, index, value as i32) != 0 || GetLastError() == 0
}

pub unsafe fn nc_insets(w: HWND) -> RECT {
    let (mut wr, mut cr) = (RECT::default(), RECT::default());
    let mut origin = POINT::default();
    if GetWindowRect(w, &mut wr) == 0
        || GetClientRect(w, &mut cr) == 0
        || ClientToScreen(w, &mut origin) == 0
    {
        return RECT::default();
    }
    RECT {
        left: (origin.x - wr.left).clamp(0, 32),
        top: (origin.y - wr.top).clamp(0, 32),
        right: (wr.right - (origin.x + cr.right)).clamp(0, 32),
        bottom: (wr.bottom - (origin.y + cr.bottom)).clamp(0, 32),
    }
}

unsafe fn client_screen_rect(w: HWND) -> Option<RECT> {
    let mut cr = RECT::default();
    let mut origin = POINT::default();
    if GetClientRect(w, &mut cr) == 0 || ClientToScreen(w, &mut origin) == 0 {
        return None;
    }
    Some(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + cr.right,
        bottom: origin.y + cr.bottom,
    })
}

fn restore_placement(
    mut placement: WINDOWPLACEMENT,
    reveal_if_minimized: bool,
) -> WINDOWPLACEMENT {
    if reveal_if_minimized
        && matches!(
            placement.showCmd as i32,
            SW_SHOWMINIMIZED | SW_MINIMIZE | SW_SHOWMINNOACTIVE | SW_FORCEMINIMIZE | SW_HIDE
        )
    {
        placement.showCmd = if placement.flags & WPF_RESTORETOMAXIMIZED != 0 {
            SW_SHOWMAXIMIZED as u32
        } else {
            SW_SHOWNORMAL as u32
        };
    }
    placement
}

impl Embedded {
    unsafe fn restore(&self, w: HWND, reveal_if_minimized: bool) {
        if IsWindow(w) == 0 {
            return;
        }
        if GetParent(w) != self.orig_parent {
            SetParent(w, self.orig_parent);
        }
        let policy = 0i32; // DWMNCRP_USEWINDOWSTYLE
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            w,
            2,
            (&policy as *const i32).cast(),
            4,
        );
        set_style(w, GWL_STYLE, self.style);
        set_style(w, GWL_EXSTYLE, self.exstyle);
        SetWindowPos(
            w,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let placement = restore_placement(self.placement, reveal_if_minimized);
        let want_visible = self.was_visible || reveal_if_minimized;
        if SetWindowPlacement(w, &placement) == 0 && want_visible {
            ShowWindow(w, SW_SHOW);
        } else if want_visible && IsWindowVisible(w) == 0 && IsIconic(w) == 0 {
            ShowWindow(w, SW_SHOWNA);
        }
        if reveal_if_minimized && IsIconic(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    Minimize,
    Maximize,
    Close,
    Refit,
}

impl Client {
    pub fn name(&self) -> String {
        if self.note.is_empty() {
            format!("{} {}", self.kind.label(), self.number)
        } else {
            self.note.clone()
        }
    }
    pub unsafe fn title_count(&self) -> Option<u32> {
        window_count(self.kind, self.hwnd)
    }
    pub fn unread_count(&self) -> u32 {
        if self.embedded.is_some() {
            self.count.max(self.badge_count)
        } else {
            0
        }
    }
    pub fn unread(&self) -> bool {
        self.embedded.is_some()
            && (self.unread_count() > 0 || self.flash || self.badge || self.tray_flash)
    }
    pub fn effective_unread_count(&self) -> u32 {
        let n = self.unread_count();
        if n > 0 {
            n
        } else if self.unread() {
            // 宿主最小化无法采样具体数字或仅有红点/托盘闪动时，该账号至少保底计 1。
            1
        } else {
            0
        }
    }
    pub fn notify(&mut self) {
        if self.embedded.is_some() {
            self.pending = Some(Instant::now());
            if self.kind == Kind::Qq {
                self.preview_probe_at = None;
            }
        }
    }
    pub fn acknowledge(&mut self) {
        self.pending = None;
        self.flash = false;
        self.tray_flash = false;
        self.clear_preview();
    }
    pub fn clear_preview(&mut self) {
        self.unread_preview = None;
        self.preview_probe_at = None;
        self.preview_sig = None;
        self.preview_empty_retries = 0;
        self.last_notified_preview = None;
    }
    pub fn set_count(&mut self, count: u32) -> bool {
        if self.count == count {
            return false;
        }
        if count > self.count {
            self.notify();
        } else if count == 0 && !self.badge && self.badge_count == 0 && !self.tray_flash {
            self.acknowledge();
        }
        self.count = count;
        true
    }
    pub fn set_badge(&mut self, value: badge::Badge) -> (bool, bool) {
        let (red, n) = match value {
            badge::Badge::None => (false, 0),
            // 已有精确数字时，单帧偶发识别为纯红点不清空数字，避免侧栏数字闪烁跳动。
            badge::Badge::Dot => (true, self.badge_count),
            badge::Badge::Count(k) => (true, k),
        };
        if self.badge == red && self.badge_count == n {
            return (false, false);
        }
        let mut notify = false;
        if n > self.badge_count || (red && !self.unread()) {
            self.notify();
            notify = true;
        } else if !red && self.count == 0 && !self.tray_flash {
            self.acknowledge();
        }
        self.badge = red;
        self.badge_count = n;
        (true, notify)
    }
    pub fn set_tray_flash(&mut self, active: bool) -> bool {
        if self.tray_flash == active {
            return false;
        }
        if active {
            self.notify();
        } else if self.unread_count() == 0 && !self.badge && !self.flash {
            self.acknowledge();
        }
        self.tray_flash = active;
        true
    }
    pub unsafe fn valid(&self) -> bool {
        let mut pid = 0;
        GetWindowThreadProcessId(self.hwnd, &mut pid) != 0
            && pid == self.pid
            && match &self.embedded {
                Some(e) => GetParent(self.hwnd) == e.pane,
                None => window_kind(self.hwnd) == Some(self.kind) && self.title_count().is_some(),
            }
    }
    // 已嵌入的 QQ 主窗若被 QQ 切回经典模式（丢失 attach 强制的 WS_MAXIMIZEBOX，或原地收窄到经典窄面板），
    // 需脱离嵌入并按经典模式窗口处理，避免被强行拉回嵌入尺寸或白屏。
    pub unsafe fn classic_mode_while_embedded(&self) -> bool {
        if self.kind != Kind::Qq {
            return false;
        }
        let Some(e) = &self.embedded else {
            return false;
        };
        if GetParent(self.hwnd) != e.pane {
            return false;
        }
        let style = GetWindowLongW(self.hwnd, GWL_STYLE) as u32;
        if style & WS_MAXIMIZEBOX == 0 {
            return true;
        }
        let mut r = RECT::default();
        if GetWindowRect(self.hwnd, &mut r) == 0 {
            return false;
        }
        let dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
        let pad = self.frame_padding();
        let width = (r.right - r.left) - 2 * pad;
        let height = (r.bottom - r.top) - pad;
        width < 500 * dpi / 96 && height >= 350 * dpi / 96
    }
    pub unsafe fn attach(&mut self, host: HWND) -> Result<(), &'static str> {
        let w = self.hwnd;
        if self.embedded.is_some() {
            return Ok(());
        }
        if !self.valid()
            || identity(self.kind, w, self.pid).map(|(k, _)| k).as_ref() != Some(&self.key)
            || IsHungAppWindow(w) != 0
        {
            let msg = "接入失败，窗口暂时没有响应。请确认客户端可用后重试。";
            self.failed = Some(msg);
            return Err(msg);
        }
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as _,
            ..Default::default()
        };
        if GetWindowPlacement(w, &mut placement) == 0 {
            let msg = "无法记录窗口位置，已保持独立窗口。";
            self.failed = Some(msg);
            return Err(msg);
        }
        // QQ NT 通常为 PMv1。只在创建本进程的容器时临时切换线程上下文。
        let dpi = GetWindowDpiAwarenessContext(w);
        let previous = if self.kind == Kind::Qq
            && AreDpiAwarenessContextsEqual(dpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) != 0
            && AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(host),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            ) != 0
        {
            SetThreadDpiAwarenessContext(dpi)
        } else {
            null_mut()
        };
        let pane = CreateWindowExW(
            0,
            ensure_pane_class(),
            null(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            host,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if !previous.is_null() {
            SetThreadDpiAwarenessContext(previous);
        }
        if pane.is_null() {
            let msg = "无法创建窗口容器。";
            self.failed = Some(msg);
            return Err(msg);
        }
        // 容器本身不接管输入法上下文（IMM32 + TSF），避免输入法候选框漂移到容器原点。
        disable_window_ime_tsf(pane);
        if AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(pane), dpi) == 0 {
            DestroyWindow(pane);
            let msg = "窗口与容器的 DPI 模式不一致，已保留独立窗口。请检查应用兼容性设置。";
            self.failed = Some(msg);
            return Err(msg);
        }
        SetWindowLongPtrW(
            pane,
            GWLP_USERDATA,
            match self.kind {
                Kind::WeChat => PANE_KIND_WECHAT,
                Kind::Qq => PANE_KIND_QQ,
            },
        );
        let orig_parent = GetParent(w);
        let was_visible = IsWindowVisible(w) != 0;
        let style = GetWindowLongW(w, GWL_STYLE) as u32 & !(WS_MINIMIZE | WS_MAXIMIZE);
        let exstyle = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let mut saved = Embedded {
            pane,
            surface: null_mut(),
            overlay: null_mut(),
            edge_overlay: null_mut(),
            parked: false,
            hidden_by_close: false,
            last_badge_sample: None,
            gpu_child_missing_since: None,
            attached_at: 0,
            orig_parent,
            was_visible,
            placement,
            style,
            exstyle,
            last_screen_pos: Cell::new(None),
            post_attach_sync: Cell::new(if self.kind == Kind::Qq {
                PostAttachSync::Pending
            } else {
                PostAttachSync::None
            }),
            qq_tsf_dirty: Cell::new(false),
        };
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as _,
            ..Default::default()
        };
        if self.kind != Kind::Qq
            && GetGUIThreadInfo(GetWindowThreadProcessId(w, null_mut()), &mut gui) != 0
            && IsChild(w, gui.hwndFocus) != 0
        {
            self.focus = gui.hwndFocus;
        }
        if IsIconic(w) != 0 || IsZoomed(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
        // Chromium (QQ NT) 仅对顶层窗口处理 WM_ACTIVATE；接入加上 WS_CHILD 后再发会被忽略。
        // 趁 QQ 仍是顶层窗口且宿主（或其弹窗）持有前台时，借助临时 AttachThreadInput + SetActiveWindow
        // 同步完成一次真实顶层激活（此时 GetActiveWindow() == w），使 InputMethodWinTSF::OnFocus 恢复。
        let mut top_activated = false;
        let prev_fg = if self.kind == Kind::Qq
            && IsWindowVisible(host) != 0
            && IsIconic(host) == 0
            && IsWindowVisible(w) != 0
        {
            let tid = GetWindowThreadProcessId(w, null_mut());
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as _,
                ..Default::default()
            };
            let already_active = GetGUIThreadInfo(tid, &mut info) != 0 && info.hwndActive == w;
            top_activated = already_active;
            let fg = GetForegroundWindow();
            let active = GetActiveWindow();
            let host_owns_fg = fg.is_null()
                || fg == host
                || GetWindow(fg, GW_OWNER) == host
                || active == host;
            if !already_active && host_owns_fg && fg != w {
                let cur_tid = GetCurrentThreadId();
                let attached = tid != 0 && tid != cur_tid && AttachThreadInput(cur_tid, tid, 1) != 0;
                if attached || tid == cur_tid {
                    SetActiveWindow(w);
                    top_activated = GetActiveWindow() == w;
                    if top_activated && GetFocus() != w {
                        SetFocus(w);
                    }
                    if attached {
                        AttachThreadInput(cur_tid, tid, 0);
                    }
                    Some(if !fg.is_null() { fg } else { active })
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        // 保留 WS_MAXIMIZEBOX（无 WS_CAPTION/WS_THICKFRAME 不会绘任何标题栏或边框），
        // 使微信 Qt 与 QQ Chromium 原生支持双击顶部标题栏触发最大化/还原联动。
        let child = (style
            & !(WS_POPUP
                | WS_CAPTION
                | WS_THICKFRAME
                | WS_SYSMENU
                | WS_MINIMIZEBOX
                | WS_BORDER
                | WS_DLGFRAME))
            | WS_CHILD
            | WS_VISIBLE
            | WS_MAXIMIZEBOX;
        emergency::record_embedded(
            w,
            self.pid,
            orig_parent,
            style,
            exstyle,
            placement.rcNormalPosition,
        );
        if set_style(w, GWL_STYLE, child)
            && set_style(
                w,
                GWL_EXSTYLE,
                exstyle
                    & !(WS_EX_APPWINDOW
                        | WS_EX_WINDOWEDGE
                        | WS_EX_CLIENTEDGE
                        | WS_EX_DLGMODALFRAME
                        | WS_EX_STATICEDGE),
            )
        {
            SetParent(w, pane);
            if GetParent(w) == pane {
                let policy = 1i32; // DWMNCRP_DISABLED
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                    w,
                    2,
                    (&policy as *const i32).cast(),
                    4,
                );
                SetWindowPos(
                    w,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                saved.attached_at = GetTickCount64();
                saved.edge_overlay = create_edge_overlay(pane);
                saved.overlay = create_close_overlay(pane, host);
                saved.qq_tsf_dirty.set(self.kind == Kind::Qq && !top_activated);
                self.generation = next_generation();
                self.failed = None;
                self.embedded = Some(saved);
                if let Some(fg) = prev_fg {
                    if !fg.is_null() && IsWindow(fg) != 0 {
                        SetForegroundWindow(fg);
                        if fg == host || GetWindow(fg, GW_OWNER) == host {
                            SetActiveWindow(fg);
                        }
                    }
                }
                return Ok(());
            }
        }
        if let Some(fg) = prev_fg {
            if !fg.is_null() && IsWindow(fg) != 0 {
                SetForegroundWindow(fg);
                if fg == host || GetWindow(fg, GW_OWNER) == host {
                    SetActiveWindow(fg);
                }
            }
        }
        saved.restore(w, false);
        emergency::forget_embedded(w);
        DestroyWindow(pane);
        let msg = "接入失败。请确认两个程序以相同权限运行，且窗口已从其他管理器弹出。";
        self.failed = Some(msg);
        Err(msg)
    }
    pub unsafe fn hide_qq_tab(&self, taskbar: &mut notify::TaskbarBadge, force: bool) {
        if self.kind != Kind::Qq || self.embedded.is_none() || !self.valid() {
            return;
        }
        let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
        let docked = (ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
        if ex != docked && IsHungAppWindow(self.hwnd) == 0 {
            set_style(self.hwnd, GWL_EXSTYLE, docked);
        }
        if force || ex != docked {
            taskbar.set_tab(self.hwnd, false);
        }
    }
    pub unsafe fn detach(
        &mut self,
        taskbar: &mut notify::TaskbarBadge,
        reveal_if_minimized: bool,
    ) -> bool {
        self.detach_inner(taskbar, reveal_if_minimized, false)
    }
    pub unsafe fn detach_keep_hidden(&mut self, taskbar: &mut notify::TaskbarBadge) -> bool {
        self.detach_inner(taskbar, false, true)
    }
    unsafe fn detach_inner(
        &mut self,
        taskbar: &mut notify::TaskbarBadge,
        reveal_if_minimized: bool,
        keep_hidden: bool,
    ) -> bool {
        let Some(e) = &self.embedded else { return true };
        let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
        if !pause.is_drained() {
            return false;
        }
        if self.valid() {
            let hung = IsHungAppWindow(self.hwnd) != 0;
            if !hung {
                PostMessageW(self.hwnd, WM_CANCELMODE, 0, 0);
            }
            ShowWindow(e.pane, SW_HIDE);
            let target_parent = if !e.orig_parent.is_null() && IsWindow(e.orig_parent) != 0 {
                e.orig_parent
            } else {
                null_mut()
            };
            SetParent(self.hwnd, target_parent);
            // 有外部窗口仍在容器内时，绝不能销毁容器或离屏 surface（避免误杀 owned 弹窗）。
            if GetParent(self.hwnd) == e.pane {
                if !e.parked {
                    ShowWindow(e.pane, SW_SHOWNA);
                }
                return false;
            }
            // 目标窗口无响应时跳过同步还原与重绘，避免拖死全局弹出/退出。
            if !hung {
                if keep_hidden {
                    let policy = 0i32; // DWMNCRP_USEWINDOWSTYLE
                    windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                        self.hwnd,
                        2,
                        (&policy as *const i32).cast(),
                        4,
                    );
                    let cur_visible =
                        GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE != 0;
                    let style = if cur_visible {
                        e.style | WS_VISIBLE
                    } else {
                        e.style & !WS_VISIBLE
                    };
                    set_style(self.hwnd, GWL_EXSTYLE, e.exstyle);
                    set_style(self.hwnd, GWL_STYLE, style);
                    SetWindowPos(
                        self.hwnd,
                        null_mut(),
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
                    e.restore(self.hwnd, reveal_if_minimized);
                    if IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0 {
                        if let Some(cr) = client_screen_rect(self.hwnd) {
                            PostMessageW(
                                self.hwnd,
                                WM_MOVE,
                                0,
                                pack_screen_point(cr.left, cr.top),
                            );
                        }
                        let mut cr = RECT::default();
                        if GetClientRect(self.hwnd, &mut cr) != 0 && cr.right > 0 && cr.bottom > 0 {
                            let size_type = if IsZoomed(self.hwnd) != 0 {
                                SIZE_MAXIMIZED
                            } else {
                                SIZE_RESTORED
                            };
                            PostMessageW(
                                self.hwnd,
                                WM_SIZE,
                                size_type as usize,
                                pack_size(cr.right, cr.bottom),
                            );
                        }
                        RedrawWindow(
                            self.hwnd,
                            null(),
                            null_mut(),
                            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
                        );
                    }
                    if self.kind == Kind::Qq && IsWindowVisible(self.hwnd) != 0 {
                        taskbar.set_tab(self.hwnd, true);
                    }
                }
            }
        }
        emergency::forget_embedded(self.hwnd);
        DestroyWindow(e.pane);
        if !e.surface.is_null() && IsWindow(e.surface) != 0 {
            DestroyWindow(e.surface);
        }
        self.generation = next_generation();
        self.failed = None;
        self.embedded = None;
        self.count = 0;
        self.badge_count = 0;
        self.badge = false;
        self.acknowledge();
        true
    }
    // 将已切为经典模式的 QQ 窗口以独立顶层经典窗口形式弹出（不恢复旧的效率模式样式/几何），
    // 随后由 discover_qq_classic_count 识别并引导切回效率模式。
    pub unsafe fn detach_classic(&mut self, taskbar: &mut notify::TaskbarBadge) -> bool {
        let Some(e) = &self.embedded else { return true };
        let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
        if !pause.is_drained() {
            return false;
        }
        let mut wr = RECT::default();
        GetWindowRect(self.hwnd, &mut wr);
        // 停靠在离屏 surface 时当前屏幕坐标为负，改按接入前的原始顶层位置弹出。
        let (out_x, out_y) = if e.parked {
            (e.placement.rcNormalPosition.left, e.placement.rcNormalPosition.top)
        } else {
            (wr.left, wr.top)
        };
        ShowWindow(e.pane, SW_HIDE);
        let policy = 0i32; // DWMNCRP_USEWINDOWSTYLE
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            self.hwnd,
            2,
            (&policy as *const i32).cast(),
            4,
        );
        let classic_style = (e.style & !(WS_MAXIMIZEBOX | WS_CHILD | WS_MINIMIZE | WS_MAXIMIZE))
            | WS_VISIBLE;
        // 先恢复顶层经典样式再解绑父容器，避免 WS_CHILD 窗口被 SetParent 到桌面后随容器销毁。
        set_style(self.hwnd, GWL_EXSTYLE, e.exstyle);
        set_style(self.hwnd, GWL_STYLE, classic_style);
        let target_parent = if !e.orig_parent.is_null() && IsWindow(e.orig_parent) != 0 {
            e.orig_parent
        } else {
            null_mut()
        };
        SetParent(self.hwnd, target_parent);
        if IsChild(e.pane, self.hwnd) != 0 || GetParent(self.hwnd) == e.pane {
            ShowWindow(e.pane, SW_SHOWNA);
            return false;
        }
        SetWindowPos(
            self.hwnd,
            null_mut(),
            out_x,
            out_y,
            wr.right - wr.left,
            wr.bottom - wr.top,
            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if self.kind == Kind::Qq && IsWindowVisible(self.hwnd) != 0 {
            taskbar.set_tab(self.hwnd, true);
        }
        emergency::forget_embedded(self.hwnd);
        DestroyWindow(e.pane);
        if !e.surface.is_null() && IsWindow(e.surface) != 0 {
            DestroyWindow(e.surface);
        }
        self.generation = next_generation();
        self.failed = None;
        self.embedded = None;
        self.count = 0;
        self.badge_count = 0;
        self.badge = false;
        self.acknowledge();
        true
    }
    pub fn parked(&self) -> bool {
        self.embedded.as_ref().is_some_and(|e| e.parked)
    }
    pub fn hidden_by_close(&self) -> bool {
        self.embedded.as_ref().is_some_and(|e| e.hidden_by_close)
    }
    pub fn set_hidden_by_close(&mut self, hidden: bool) {
        if let Some(e) = &mut self.embedded {
            e.hidden_by_close = hidden;
            if hidden {
                e.last_screen_pos.set(None);
            }
        }
    }
    // 硬件渲染子窗或最小化的子窗可能不响应 WM_PRINT。给它们独立的合成表面，
    // 只移动本进程的容器，客户端的直接父窗口不变。返回是否需要重新布局。
    pub unsafe fn sync_surface(
        &mut self,
        host: HWND,
        live: bool,
        selected: bool,
        area: RECT,
    ) -> SurfaceSync {
        let Some(e) = &mut self.embedded else {
            return SurfaceSync::Unchanged;
        };
        // 新接入的 QQ 先在当前账号后方按实际尺寸显示一次，初始化 D3D 子窗。
        // 等下一次采样再移入独立表面，不激活 QQ，也不改变选中的账号。
        if self.kind == Kind::Qq
            && live
            && !selected
            && !e.parked
            && GetWindowLongW(e.pane, GWL_STYLE) as u32 & WS_VISIBLE == 0
        {
            return SurfaceSync::Unchanged;
        }
        let has_child = |class| !FindWindowExW(self.hwnd, null_mut(), class, null()).is_null();
        let park = if live && selected {
            e.gpu_child_missing_since = None;
            false
        } else {
            match self.kind {
                Kind::Qq => {
                    if has_child(w!("Intermediate D3D Window")) {
                        e.gpu_child_missing_since = None;
                        true
                    } else if e.parked {
                        if !should_unpark_on_missing_gpu_child(
                            &mut e.gpu_child_missing_since,
                            Instant::now(),
                        ) {
                            return SurfaceSync::Unchanged;
                        }
                        false
                    } else {
                        false
                    }
                }
                Kind::WeChat => {
                    has_child(w!("MMUIRenderSubWindowHW"))
                        || (!live && has_child(w!("MMUIRenderSubWindow")))
                }
            }
        };
        if !park {
            if !e.parked {
                return SurfaceSync::Unchanged;
            }
            let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
            if !pause.is_drained() {
                return SurfaceSync::Deferred;
            }
            // 屏幕外容器的原点是 (0,0)，先隐藏再换父窗口，避免短暂盖住侧栏。
            ShowWindow(e.pane, SW_HIDE);
            SetParent(e.pane, host);
            if GetParent(e.pane) != host {
                ShowWindow(e.pane, SW_SHOWNA);
                return SurfaceSync::Unchanged;
            }
            // 持久化复用 per-client e.surface，仅隐藏而不销毁，仅在 detach 时销毁。
            if !e.surface.is_null() && IsWindow(e.surface) != 0 {
                ShowWindow(e.surface, SW_HIDE);
            }
            e.parked = false;
            e.gpu_child_missing_since = None;
            e.last_screen_pos.set(None);
            if self.kind == Kind::Qq {
                e.qq_tsf_dirty.set(true);
            } else {
                RedrawWindow(
                    self.hwnd,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
            }
            return SurfaceSync::Restored;
        }
        let mut r = RECT::default();
        if GetClientRect(self.hwnd, &mut r) == 0 || r.right < 100 || r.bottom < 100 {
            return SurfaceSync::Unchanged;
        }
        let (width, height) = if self.kind == Kind::Qq {
            // 直接最小化时宿主客户区为零，保留已排好的大小。隐藏自启则取正常布局。
            let mut pane = RECT::default();
            GetClientRect(e.pane, &mut pane);
            if pane.right >= 100 && pane.bottom >= 100 {
                (pane.right, pane.bottom)
            } else if area.right - area.left >= 100 && area.bottom - area.top >= 100 {
                (area.right - area.left, area.bottom - area.top)
            } else {
                (r.right, r.bottom)
            }
        } else {
            (r.right, r.bottom)
        };
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) - width - 64;
        let dpi = GetWindowDpiAwarenessContext(e.pane);
        let valid_reuse = !e.surface.is_null()
            && IsWindow(e.surface) != 0
            && AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(e.surface), dpi) != 0;
        if valid_reuse && e.parked {
            // 显示器增减或位置变化后保持在虚拟桌面之外。
            let mut pos = RECT::default();
            if GetWindowRect(e.surface, &mut pos) != 0 && pos.left != x {
                SetWindowPos(e.surface, HWND_BOTTOM, x, 0, width, height, SWP_NOACTIVATE);
            }
            return SurfaceSync::Unchanged;
        }
        let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
        if !pause.is_drained() {
            return SurfaceSync::Deferred;
        }
        if !e.surface.is_null() && !valid_reuse {
            if IsWindow(e.surface) != 0 {
                DestroyWindow(e.surface);
            }
            e.surface = null_mut();
        }
        let created_new = e.surface.is_null();
        let surface = if created_new {
            // 后台宿主也必须与 QQ 的 PMv1 容器同模式，否则 SetParent 会失败。
            let previous = SetThreadDpiAwarenessContext(dpi);
            if previous.is_null() {
                return SurfaceSync::Unchanged;
            }
            let created = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                null(),
                WS_POPUP | WS_CLIPCHILDREN,
                x,
                0,
                width,
                height,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            SetThreadDpiAwarenessContext(previous);
            if created.is_null() {
                return SurfaceSync::Unchanged;
            }
            disable_window_ime_tsf(created);
            if AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(created), dpi) == 0 {
                DestroyWindow(created);
                return SurfaceSync::Unchanged;
            }
            created
        } else {
            e.surface
        };
        SetParent(e.pane, surface);
        if GetParent(e.pane) != surface {
            if created_new {
                DestroyWindow(surface);
            }
            return SurfaceSync::Unchanged;
        }
        e.surface = surface;
        e.parked = true;
        e.gpu_child_missing_since = None;
        e.last_screen_pos.set(None);
        SetWindowPos(
            e.pane,
            null_mut(),
            0,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
        SetWindowPos(
            surface,
            HWND_BOTTOM,
            x,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if self.kind == Kind::Qq {
            self.fit_child();
            RedrawWindow(
                self.hwnd,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
        SurfaceSync::Unchanged
    }
    // QQ NT 的左、右、下三边各有 4 DIP 的客户区内边框，不在 Win32 非客户区中。
    unsafe fn frame_padding(&self) -> i32 {
        if self.kind == Kind::Qq {
            ui::scale(4, GetDpiForWindow(self.hwnd).max(96) as i32)
        } else {
            0
        }
    }
    unsafe fn content_rect(&self) -> Option<RECT> {
        let mut r = client_screen_rect(self.hwnd)?;
        let pad = self.frame_padding();
        r.left += pad;
        r.right -= pad;
        r.bottom -= pad;
        Some(r)
    }
    // 跨进程 SetParent 后宿主移动、侧栏伸缩或离屏迁回均不会向 WS_CHILD 补发 WM_MOVE，
    // 导致微信(Qt)与 QQ(Electron/Chromium)内部缓存的屏幕坐标失步；按需异步补发真实客户区屏幕坐标。
    pub unsafe fn sync_screen_pos(&self) {
        let Some(e) = &self.embedded else { return };
        if self.parked() || !self.valid() || IsHungAppWindow(self.hwnd) != 0 {
            return;
        }
        let root = GetAncestor(self.hwnd, GA_ROOT);
        if root.is_null() || IsIconic(root) != 0 || IsWindowVisible(root) == 0 {
            return;
        }
        let Some(cr) = client_screen_rect(self.hwnd) else {
            return;
        };
        let pos = (cr.left, cr.top);
        if e.last_screen_pos.get() == Some(pos) {
            return;
        }
        e.last_screen_pos.set(Some(pos));
        PostMessageW(self.hwnd, WM_MOVE, 0, pack_screen_point(pos.0, pos.1));
    }
    pub unsafe fn force_sync_screen_pos(&self) {
        if let Some(e) = &self.embedded {
            e.last_screen_pos.set(None);
        }
        self.sync_screen_pos();
    }
    // 异步缩放晚于 FIT_TIMER 重试预算时，sample() 兜底补发一次真实客户区屏幕坐标 WM_MOVE。
    pub unsafe fn sync_pending_screen_pos(&self) {
        let Some(e) = &self.embedded else { return };
        if self.parked()
            || e.last_screen_pos.get().is_some()
            || !self.valid()
            || IsHungAppWindow(self.hwnd) != 0
        {
            return;
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) != 0
            && pane_r.right - pane_r.left > 1
            && pane_r.bottom - pane_r.top > 1
            && self
                .content_rect()
                .is_some_and(|cr| EqualRect(&cr, &pane_r) != 0)
        {
            self.sync_screen_pos();
        }
    }
    // 返回 true 表示已对齐并完成同步（或无需重试）；false 表示刚投递异步缩放，需 FIT_TIMER 继续确认。
    pub unsafe fn fit_child(&self) -> bool {
        let Some(e) = &self.embedded else {
            return true;
        };
        let mut pane_r = RECT::default();
        // 新容器在首次布局前为 1×1 占位尺寸，禁止按占位尺寸缩放客户端。
        if e.hidden_by_close
            || (self.parked() && self.kind != Kind::Qq)
            || !self.valid()
            || GetWindowRect(e.pane, &mut pane_r) == 0
            || pane_r.right - pane_r.left <= 1
            || pane_r.bottom - pane_r.top <= 1
            || IsHungAppWindow(self.hwnd) != 0
        {
            return true;
        }
        // 已嵌入 QQ 若已切为经典模式，停止强行拉回嵌入尺寸，交由主循环脱离并引导用户切回效率模式。
        if self.kind == Kind::Qq && self.classic_mode_while_embedded() {
            return true;
        }
        // 兜底：若微信自身清除了 WS_VISIBLE（非覆盖窗路径），宿主可见时异步恢复显示，避免恢复宿主后空白。
        if self.kind == Kind::WeChat
            && GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE == 0
        {
            ShowWindowAsync(self.hwnd, SW_SHOW);
        }
        if IsIconic(self.hwnd) != 0 || IsZoomed(self.hwnd) != 0 {
            ShowWindowAsync(self.hwnd, SW_RESTORE);
        }
        let (width, height) = (pane_r.right - pane_r.left, pane_r.bottom - pane_r.top);
        let ins = nc_insets(self.hwnd);
        let pad = self.frame_padding();
        let (target_w, target_h) = (
            width + ins.left + ins.right + 2 * pad,
            height + ins.top + ins.bottom + pad,
        );
        let mut cur = RECT::default();
        let (cur_w, cur_h) = if GetWindowRect(self.hwnd, &mut cur) != 0 {
            (cur.right - cur.left, cur.bottom - cur.top)
        } else {
            (0, 0)
        };
        let (next_sync, step) = step_post_attach_sync(
            e.post_attach_sync.get(),
            cur_w,
            cur_h,
            target_w,
            target_h,
            Instant::now(),
        );
        e.post_attach_sync.set(next_sync);
        match step {
            PostAttachStep::StartNudge { nudge_w, target_h } => {
                e.last_screen_pos.set(None);
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    -ins.left - pad,
                    -ins.top,
                    nudge_w,
                    target_h,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                );
                return false;
            }
            PostAttachStep::WaitNudge => return false,
            PostAttachStep::RestoreTarget { target_w, target_h } => {
                e.last_screen_pos.set(None);
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    -ins.left - pad,
                    -ins.top,
                    target_w,
                    target_h,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                );
                RedrawWindow(
                    self.hwnd,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
                return false;
            }
            PostAttachStep::Normal => {}
        }
        if self
            .content_rect()
            .is_some_and(|cr| EqualRect(&cr, &pane_r) != 0)
        {
            self.sync_screen_pos();
            return true;
        }
        e.last_screen_pos.set(None);
        // 永远使用纯异步 SWP_ASYNCWINDOWPOS 且不传 SWP_FRAMECHANGED，彻底杜绝跨进程 SetParent 缩放死锁。
        // 异步调用后不立即读取过期坐标，交由有限次 FIT_TIMER / sample() 兜底 / EqualRect 成立路径补发真实 WM_MOVE。
        SetWindowPos(
            self.hwnd,
            null_mut(),
            -ins.left - pad,
            -ins.top,
            target_w,
            target_h,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
        );
        false
    }
    // 判断已嵌入子窗口是否相对父容器发生了纯平移（宽高不变），用于识别拖动客户端标题栏。
    pub unsafe fn move_offset(&self) -> Option<(i32, i32)> {
        let e = self.embedded.as_ref()?;
        if self.parked() || !self.valid() || IsHungAppWindow(self.hwnd) != 0 {
            return None;
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) == 0 {
            return None;
        }
        let cr = self.content_rect()?;
        let dw = (cr.right - cr.left) - (pane_r.right - pane_r.left);
        let dh = (cr.bottom - cr.top) - (pane_r.bottom - pane_r.top);
        let dx = cr.left - pane_r.left;
        let dy = cr.top - pane_r.top;
        if dw.abs() <= 2 && dh.abs() <= 2 && (dx != 0 || dy != 0) {
            Some((dx, dy))
        } else {
            None
        }
    }
    // 中止跨进程子窗口的内部拖动循环并将其异步归位回容器原点。
    pub unsafe fn cancel_drag_and_fit(&self) {
        if self.embedded.is_some() && self.valid() && IsHungAppWindow(self.hwnd) == 0 {
            PostMessageW(self.hwnd, WM_CANCELMODE, 0, 0);
            self.fit_child();
        }
    }
    pub unsafe fn inspect_control(&self, resizing: bool) -> Option<ControlAction> {
        let e = self.embedded.as_ref()?;
        if resizing || !self.valid() || IsHungAppWindow(self.hwnd) != 0 {
            return None;
        }
        if IsIconic(self.hwnd) != 0 {
            return Some(ControlAction::Minimize);
        }
        if IsZoomed(self.hwnd) != 0 {
            return Some(ControlAction::Maximize);
        }
        if GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE == 0 {
            return Some(ControlAction::Close);
        }
        // 用户按住鼠标左键拖动微信边缘时不抢尺寸，松手后再自动贴合容器。
        if primary_mouse_down() {
            return None;
        }
        // 同尺寸接入 1px 扰动期间跳过 Refit，由 FIT_TIMER 正常驱动恢复目标尺寸。
        if matches!(e.post_attach_sync.get(), PostAttachSync::Nudging { .. }) {
            return None;
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) != 0
            && (pane_r.right - pane_r.left) > 1
            && (pane_r.bottom - pane_r.top) > 1
            && self
                .content_rect()
                .is_some_and(|cr| EqualRect(&cr, &pane_r) == 0)
        {
            return Some(ControlAction::Refit);
        }
        None
    }
    pub unsafe fn place(
        &self,
        area: RECT,
        active: bool,
        visible: bool,
        resizing: bool,
        reorder: bool,
    ) {
        let Some(e) = &self.embedded else { return };
        if e.hidden_by_close || self.parked() || !self.valid() {
            self.sync_close_overlay(false);
            self.sync_edge_overlay(false, false);
            return;
        }
        if resizing && !active {
            self.sync_edge_overlay(false, false);
            return;
        }
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        if !visible {
            if badge::pause_guard_for(self.hwnd as usize, Duration::ZERO).is_drained() {
                ShowWindow(e.pane, SW_HIDE);
            } else {
                // 子窗正卡在 PrintWindow 内时，同步 ShowWindow(SW_HIDE) 会经隐式输入队列等待该子窗。
                SetWindowPos(
                    e.pane,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.sync_close_overlay(false);
            self.sync_edge_overlay(false, false);
            return;
        }
        // 缩放期间不改 Z-order；仅在连续拖拽缩放时传 SWP_NOCOPYBITS，避免还原/切换时刷白已缓存画面。
        let copy_flag = if resizing { SWP_NOCOPYBITS } else { 0 };
        let z_flags = if reorder && !resizing {
            SWP_NOACTIVATE
        } else {
            SWP_NOACTIVATE | SWP_NOZORDER
        };
        let show_flag = if GetWindowLongW(e.pane, GWL_STYLE) as u32 & WS_VISIBLE == 0 {
            SWP_SHOWWINDOW
        } else {
            0
        };
        SetWindowPos(
            e.pane,
            if active { HWND_TOP } else { HWND_BOTTOM },
            area.left,
            area.top,
            width,
            height,
            z_flags | show_flag | copy_flag,
        );
        self.sync_edge_overlay(active, visible);
        self.fit_child();
        self.sync_close_overlay(true);
    }
    // 嵌入区边缘缩放覆盖层：覆盖宿主上/右/下外边缘 6 DIP 环（含右上/右下角 12 DIP 识别），
    // 位于微信关闭覆盖窗之下、客户端之上，仅当前活动客户端可见且宿主非最大化时显示。
    unsafe fn sync_edge_overlay(&self, active: bool, visible: bool) {
        let Some(e) = &self.embedded else { return };
        if e.edge_overlay.is_null() || IsWindow(e.edge_overlay) == 0 {
            return;
        }
        let host = GetAncestor(e.pane, GA_ROOT);
        let show = active
            && visible
            && !e.parked
            && !e.hidden_by_close
            && self.valid()
            && IsWindowVisible(e.pane) != 0
            && !host.is_null()
            && IsWindowVisible(host) != 0
            && IsIconic(host) == 0
            && IsZoomed(host) == 0;
        if !show {
            if IsWindowVisible(e.edge_overlay) != 0 {
                SetWindowPos(
                    e.edge_overlay,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return;
        }
        let mut cr = RECT::default();
        if GetClientRect(e.pane, &mut cr) == 0 || cr.right <= 0 || cr.bottom <= 0 {
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        let dpi = GetDpiForWindow(e.pane).max(96) as i32;
        let border = ui::scale(EDGE_BORDER_DIP, dpi).max(EDGE_BORDER_DIP);
        if cr.right <= border * 2 || cr.bottom <= border * 2 {
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        let outer = CreateRectRgn(0, 0, cr.right, cr.bottom);
        if outer.is_null() {
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        let inner = CreateRectRgn(border, border, cr.right - border, cr.bottom - border);
        if inner.is_null() || CombineRgn(outer, outer, inner, RGN_DIFF) == 0 {
            if !inner.is_null() {
                DeleteObject(inner);
            }
            DeleteObject(outer);
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        DeleteObject(inner);
        if SetWindowRgn(e.edge_overlay, outer, 0) == 0 {
            DeleteObject(outer);
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        // 客户端可能原生把自身提升到兄弟顶层；每次布局恢复边缘层在客户窗之上，
        // 微信关闭层随后由 sync_close_overlay 置顶，保持 关闭层 > 边缘层 > 客户窗。
        SetWindowPos(
            e.edge_overlay,
            HWND_TOP,
            0,
            0,
            cr.right,
            cr.bottom,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    // 关闭覆盖窗：贴在 pane 客户区右上角 × 区域之上（微信 44×40 / QQ 34×38 DIP），仅在宿主可见且未停靠时显示。
    unsafe fn sync_close_overlay(&self, visible: bool) {
        let Some(e) = &self.embedded else { return };
        if e.overlay.is_null() || IsWindow(e.overlay) == 0 {
            return;
        }
        let hide_overlay = || {
            if IsWindowVisible(e.overlay) != 0 {
                SetWindowPos(
                    e.overlay,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        };
        let show = visible
            && !e.parked
            && !e.hidden_by_close
            && self.valid()
            && IsWindowVisible(e.pane) != 0;
        if !show {
            hide_overlay();
            return;
        }
        let mut pane_client = RECT::default();
        if GetClientRect(e.pane, &mut pane_client) == 0 {
            return;
        }
        let (width, height) = (pane_client.right, pane_client.bottom);
        let dpi = GetDpiForWindow(e.pane).max(96) as i32;
        let (w_dip, h_dip) = close_overlay_size_dip(self.kind);
        let bw = ui::scale(w_dip, dpi);
        let bh = ui::scale(h_dip, dpi);
        if width <= bw || height <= bh {
            hide_overlay();
            return;
        }
        SetWindowPos(
            e.overlay,
            HWND_TOP,
            width - bw,
            0,
            bw,
            bh,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    pub fn qq_tsf_dirty(&self) -> bool {
        self.kind == Kind::Qq
            && self
                .embedded
                .as_ref()
                .is_some_and(|e| e.qq_tsf_dirty.get())
    }
    pub unsafe fn pulse_qq_top_level_activation(
        &self,
        host: HWND,
        taskbar: &mut notify::TaskbarBadge,
    ) -> (QqPulseOutcome, Option<ScreenCurtain>) {
        if self.kind != Kind::Qq || !self.qq_tsf_dirty() {
            return (QqPulseOutcome::NotNeeded, None);
        }
        let Some(e) = &self.embedded else {
            return (QqPulseOutcome::NotNeeded, None);
        };
        let w = self.hwnd;
        if e.parked
            || e.hidden_by_close
            || !self.valid()
            || IsWindowVisible(w) == 0
            || IsWindowVisible(host) == 0
            || IsIconic(host) != 0
            || GetForegroundWindow() != host
            || GetParent(w) != e.pane
        {
            return (QqPulseOutcome::Skipped, None);
        }
        if IsHungAppWindow(w) != 0 {
            return (QqPulseOutcome::Busy, None);
        }
        let pause = badge::pause_guard_for(w as usize, Duration::from_millis(80));
        if !pause.is_drained() {
            return (QqPulseOutcome::Busy, None);
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) == 0 {
            return (QqPulseOutcome::Skipped, None);
        }
        if pane_r.right - pane_r.left <= 1 || pane_r.bottom - pane_r.top <= 1 {
            return (QqPulseOutcome::Busy, None);
        }
        let cur_style = GetWindowLongW(w, GWL_STYLE) as u32;
        let cur_ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let ins = nc_insets(w);
        let pad = self.frame_padding();
        let top_ex = (cur_ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
        let top_style = (cur_style & !WS_CHILD) | WS_POPUP | WS_VISIBLE;
        let top_x = pane_r.left - ins.left - pad;
        let top_y = pane_r.top - ins.top;
        let top_w = (pane_r.right - pane_r.left) + ins.left + ins.right + 2 * pad;
        let top_h = (pane_r.bottom - pane_r.top) + ins.top + ins.bottom + pad;
        let top_r = RECT {
            left: top_x,
            top: top_y,
            right: top_x + top_w,
            bottom: top_y + top_h,
        };
        UpdateWindow(host);
        let curtain = ScreenCurtain::capture_rect(host, curtain_cover_rect(pane_r, top_r));

        // 先清除 WS_CHILD 恢复为无任务栏按钮的顶层 popup 再脱离父容器，避免子窗被错误销毁或错序失焦。
        set_style(w, GWL_EXSTYLE, top_ex);
        set_style(w, GWL_STYLE, top_style);
        SetParent(w, null_mut());
        if GetParent(w) == e.pane {
            set_style(w, GWL_STYLE, cur_style);
            set_style(w, GWL_EXSTYLE, cur_ex);
            return (QqPulseOutcome::Busy, None);
        }
        SetWindowPos(
            w,
            HWND_TOP,
            top_x,
            top_y,
            top_w,
            top_h,
            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_NOREDRAW,
        );

        let qq_tid = GetWindowThreadProcessId(w, null_mut());
        let cur_tid = GetCurrentThreadId();
        let attached =
            qq_tid != 0 && qq_tid != cur_tid && AttachThreadInput(cur_tid, qq_tid, 1) != 0;
        let mut activated_ok = false;
        if attached || qq_tid == cur_tid {
            // 确保先在顶层态完成一次真实 WA_INACTIVE（触发 Chromium StoreFocusedView +
            // DetachTextInputClient + InputMethodWinTSF::OnBlur），并保证当前活动窗不是 w，
            // 随后的 SetActiveWindow(w) 才能触发 RestoreFocusedView -> TSFBridge::SetFocusedClient -> SetFocus(text_doc_mgr)。
            if GetActiveWindow() == w {
                SetActiveWindow(host);
            } else {
                let mut res = 0usize;
                SendMessageTimeoutW(
                    w,
                    WM_ACTIVATE,
                    WA_INACTIVE as usize,
                    0,
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    150,
                    &mut res,
                );
            }
            SetActiveWindow(w);
            activated_ok = GetActiveWindow() == w;
            if activated_ok {
                SetFocus(w);
            }
            if attached {
                AttachThreadInput(cur_tid, qq_tid, 0);
            }
        }

        // 先恢复 WS_CHILD 再迁回 pane（与 attach 一致），避免顶层窗 SetParent 触发额外 WA_INACTIVE。
        set_style(w, GWL_STYLE, cur_style);
        SetParent(w, e.pane);
        let mut pane_cr = RECT::default();
        GetClientRect(e.pane, &mut pane_cr);
        let target_w = pane_cr.right + ins.left + ins.right + 2 * pad;
        let target_h = pane_cr.bottom + ins.top + ins.bottom + pad;
        SetWindowPos(
            w,
            null_mut(),
            -ins.left - pad,
            -ins.top,
            target_w,
            target_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_NOREDRAW,
        );

        SetForegroundWindow(host);
        SetActiveWindow(host);
        SetFocus(w);
        self.hide_qq_tab(taskbar, true);
        self.sync_edge_overlay(true, true);
        self.sync_close_overlay(true);
        self.force_sync_screen_pos();
        if activated_ok {
            e.qq_tsf_dirty.set(false);
            (QqPulseOutcome::Pulsed, curtain)
        } else {
            (QqPulseOutcome::Busy, None)
        }
    }
    pub unsafe fn focus_embedded(&self) -> bool {
        let Some(e) = &self.embedded else {
            return false;
        };
        if self.parked()
            || !self.valid()
            || IsHungAppWindow(self.hwnd) != 0
            || IsWindowVisible(e.pane) == 0
            || IsWindowVisible(self.hwnd) == 0
            || !badge::pause_guard_for(self.hwnd as usize, Duration::ZERO).is_drained()
        {
            return false;
        }
        let cur = GetFocus();
        if self.kind == Kind::Qq {
            if cur == self.hwnd || (!cur.is_null() && IsChild(self.hwnd, cur) != 0) {
                return true;
            }
            SetFocus(self.hwnd);
            let after = GetFocus();
            after == self.hwnd || (!after.is_null() && IsChild(self.hwnd, after) != 0)
        } else {
            if cur == self.hwnd || (!cur.is_null() && IsChild(self.hwnd, cur) != 0) {
                return true;
            }
            let target = if IsChild(self.hwnd, self.focus) != 0 && IsWindowVisible(self.focus) != 0 {
                self.focus
            } else {
                self.hwnd
            };
            SetFocus(target);
            let after = GetFocus();
            after == target
                || after == self.hwnd
                || (!after.is_null() && IsChild(self.hwnd, after) != 0)
        }
    }
    pub unsafe fn deactivate(&self) {
        if self.embedded.is_some() && self.valid() && IsHungAppWindow(self.hwnd) == 0 {
            // 微信需要显式失活才能恢复未读提醒。QQ 的 TSF 由正常的焦点消息处理。
            PostMessageW(self.hwnd, WM_NCACTIVATE, 0, 0);
            if self.kind != Kind::Qq {
                PostMessageW(self.hwnd, WM_ACTIVATE, WA_INACTIVE as usize, 0);
            }
        }
    }
    pub unsafe fn activate(&mut self) {
        if !self.valid() || self.hidden_by_close() {
            return;
        }
        // 已嵌入客户端自身清除了 WS_VISIBLE（如点自带 × 藏入原生托盘锁态），严禁强拉外壳。
        if self.embedded.is_some()
            && GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE == 0
        {
            return;
        }
        self.acknowledge();
        if IsIconic(self.hwnd) != 0 || (self.embedded.is_some() && IsZoomed(self.hwnd) != 0) {
            ShowWindow(self.hwnd, SW_RESTORE);
        }
        if self.embedded.is_none() {
            SetForegroundWindow(self.hwnd);
            return;
        }
        if IsHungAppWindow(self.hwnd) != 0 {
            return;
        }
        let focused = self.focus_embedded();
        if self.kind == Kind::Qq {
            // Chromium 对 WS_CHILD 忽略 WA_ACTIVE；仅刷非客户区与真实坐标，TSF 恢复交由顶层激活脉冲处理。
            if focused {
                PostMessageW(self.hwnd, WM_NCACTIVATE, 1, 0);
                self.force_sync_screen_pos();
            }
        } else {
            PostMessageW(self.hwnd, WM_NCACTIVATE, 1, 0);
            PostMessageW(self.hwnd, WM_ACTIVATE, WA_ACTIVE as usize, 0);
            self.force_sync_screen_pos();
        }
    }
}

pub fn parse_account_name(kind: Kind, raw: &str) -> Option<String> {
    let mut name = raw.trim();
    if kind == Kind::Qq {
        for suffix in ["的头像", "的个人头像", " avatar", "'s avatar"] {
            if let Some(stripped) = name.strip_suffix(suffix) {
                name = stripped.trim();
                break;
            }
        }
    }
    if name.is_empty() {
        return None;
    }
    let prefix = match kind {
        Kind::WeChat => "wechat:account:",
        Kind::Qq => "qq:account:",
    };
    Some(format!("{prefix}{name}"))
}

pub enum UiaRequest {
    ProbeAccount {
        id: u64,
        avatar_at: Option<Instant>,
        allow_screen: bool,
        hwnd: usize,
        pid: u32,
        kind: Kind,
    },
    ProbePreview {
        id: u64,
        hwnd: usize,
        pid: u32,
        kind: Kind,
    },
    FocusUnread {
        hwnd: usize,
        pid: u32,
        generation: u64,
        cancel_gen: u64,
        kind: Kind,
        pane: usize,
        after_current: bool,
    },
}

pub struct AccountResult {
    pub id: u64,
    pub avatar_at: Option<Instant>,
    pub hwnd: usize,
    pub pid: u32,
    pub account: Option<String>,
    pub avatar: Option<Avatar>,
    pub preview: Option<Option<UnreadPreview>>,
}

impl AccountResult {
    pub fn matches(&self, c: &Client) -> bool {
        c.id == self.id && c.hwnd as usize == self.hwnd && c.pid == self.pid
            && (self.avatar_at.is_none() || self.avatar_at == c.avatar_probe_at)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WeChatCellStatus {
    Muted,
    NormalUnread,
    NormalRead,
}

fn class_has_token(class_name: &str, token: &str) -> bool {
    class_name.split_whitespace().any(|t| t == token)
}

// 匹配独立未读标注（如 "1条未读"、"99+条未读"、"3 unread"），避免把摘要里的 "[3条]" 误当普通未读。
fn parse_unread_label(text: &str) -> bool {
    let s = text.trim();
    if s.is_empty() {
        return false;
    }
    if let Some(prefix) = s
        .strip_suffix("条未读")
        .or_else(|| s.strip_suffix("条新消息"))
    {
        let num = prefix.trim().strip_suffix('+').unwrap_or(prefix.trim());
        return !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
            && num.bytes().any(|b| b != b'0');
    }
    let lower = s.to_ascii_lowercase();
    if let Some(prefix) = lower
        .strip_suffix("unread messages")
        .or_else(|| lower.strip_suffix("unread message"))
        .or_else(|| lower.strip_suffix("unread"))
    {
        let num = prefix.trim().strip_suffix('+').unwrap_or(prefix.trim());
        return !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
            && num.bytes().any(|b| b != b'0');
    }
    false
}

fn wechat_cell_status(name: &str) -> WeChatCellStatus {
    let mut unread = false;
    for raw in name.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line == "消息免打扰"
            || line == "免打扰"
            || line.eq_ignore_ascii_case("muted")
            || line.contains("消息免打扰")
        {
            return WeChatCellStatus::Muted;
        }
        if parse_unread_label(line) {
            unread = true;
        }
    }
    if unread {
        WeChatCellStatus::NormalUnread
    } else {
        WeChatCellStatus::NormalRead
    }
}

fn qq_item_is_normal_unread(
    has_red_badge: bool,
    has_grey_badge: bool,
    has_unread_label: bool,
    has_no_disturb: bool,
) -> bool {
    has_red_badge || (has_unread_label && !has_grey_badge && !has_no_disturb)
}

unsafe fn variant_bstr(text: &str) -> windows::Win32::System::Variant::VARIANT {
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR};
    let mut v = VARIANT::default();
    v.Anonymous.Anonymous = ManuallyDrop::new(VARIANT_0_0 {
        vt: VT_BSTR,
        wReserved1: 0,
        wReserved2: 0,
        wReserved3: 0,
        Anonymous: VARIANT_0_0_0 {
            bstrVal: ManuallyDrop::new(windows::core::BSTR::from(text)),
        },
    });
    v
}

unsafe fn variant_i4(val: i32) -> windows::Win32::System::Variant::VARIANT {
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
    let mut v = VARIANT::default();
    v.Anonymous.Anonymous = ManuallyDrop::new(VARIANT_0_0 {
        vt: VT_I4,
        wReserved1: 0,
        wReserved2: 0,
        wReserved3: 0,
        Anonymous: VARIANT_0_0_0 { lVal: val },
    });
    v
}

#[inline]
fn lanczos3(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1e-5 {
        1.0
    } else if ax >= 3.0 {
        0.0
    } else {
        let px = std::f32::consts::PI * ax;
        (px.sin() / px) * ((px / 3.0).sin() / (px / 3.0))
    }
}

// 仅保留头像内的原始像素，绘制时直接采样到当前 DPI 的物理尺寸。
#[derive(PartialEq)]
pub struct Avatar {
    side: usize,
    pixels: Vec<u8>,
}

pub(crate) fn extract_avatar(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    ox: usize,
    oy: usize,
    rw: usize,
    rh: usize,
    kind: Kind,
) -> Option<Avatar> {
    if rw < 12 || rh < 12 || ox + rw > src_w || oy + rh > src_h || src.len() < src_w * src_h * 4 {
        return None;
    }
    let sample_px = |x: usize, y: usize| -> [u8; 3] {
        let p = (y * src_w + x) * 4;
        [src[p], src[p + 1], src[p + 2]]
    };
    let (mut l, mut t, mut r, mut b) = (ox, oy, ox + rw, oy + rh);
    // 仅对微信矩形圆角头像按外侧导航栏底色去除均匀 padding 外边；QQ 头像本身为圆形，避免深色边缘误裁偏心。
    if kind == Kind::WeChat {
        let nav_bg = sample_px(ox, oy);
        let is_bg = |x: usize, y: usize| -> bool {
            let c = sample_px(x, y);
            c[0].abs_diff(nav_bg[0]) <= 10
                && c[1].abs_diff(nav_bg[1]) <= 10
                && c[2].abs_diff(nav_bg[2]) <= 10
        };
        let max_tx = (rw * 22) / 100;
        let max_ty = (rh * 22) / 100;
        while l - ox < max_tx && r - l > 12 && (t..b).all(|y| is_bg(l, y)) {
            l += 1;
        }
        while (ox + rw) - r < max_tx && r - l > 12 && (t..b).all(|y| is_bg(r - 1, y)) {
            r -= 1;
        }
        while t - oy < max_ty && b - t > 12 && (l..r).all(|x| is_bg(x, t)) {
            t += 1;
        }
        while (oy + rh) - b < max_ty && b - t > 12 && (l..r).all(|x| is_bg(x, b - 1)) {
            b -= 1;
        }
    }
    let cw = r - l;
    let ch = b - t;

    // 内部有效像素方差检查，过滤未渲染黑块或纯色空白
    let (mut min_l, mut max_l, mut any_nonzero) = (255u8, 0u8, false);
    let pad_x = (cw / 5).max(1);
    let pad_y = (ch / 5).max(1);
    for y in (t + pad_y)..(b - pad_y).max(t + pad_y + 1) {
        for x in (l + pad_x)..(r - pad_x).max(l + pad_x + 1) {
            let c = sample_px(x, y);
            if (c[0] | c[1] | c[2]) != 0 {
                any_nonzero = true;
            }
            let luma = ((c[2] as u32 * 77 + c[1] as u32 * 150 + c[0] as u32 * 29) >> 8) as u8;
            min_l = min_l.min(luma);
            max_l = max_l.max(luma);
        }
    }
    if !any_nonzero || max_l.saturating_sub(min_l) < 12 {
        return None;
    }

    let side = cw.min(ch);
    l += (cw - side) / 2;
    t += (ch - side) / 2;
    let mut pixels = Vec::with_capacity(side * side * 4);
    for y in 0..side {
        let start = ((t + y) * src_w + l) * 4;
        pixels.extend_from_slice(&src[start..start + side * 4]);
    }
    if kind == Kind::Qq {
        // 24px 顶栏头像的状态圆点中心约 (20,20)，直径 10px。
        // 用左上方已有效的相邻像素均值柔化填补遮挡区，避免硬复制条纹或混入状态色。
        let center = side as f32 * (20.0 / 24.0);
        let radius = side as f32 * (5.0 / 24.0) + 0.8;
        let in_dot = |x: usize, y: usize| -> bool {
            (x as f32 + 0.5 - center).hypot(y as f32 + 0.5 - center) <= radius
        };
        for y in side / 2..side {
            for x in side / 2..side {
                if in_dot(x, y) {
                    let diag = ((y - 1) * side + (x - 1)) * 4;
                    let left = (y * side + (x - 1)) * 4;
                    let top = ((y - 1) * side + x) * 4;
                    let dst = (y * side + x) * 4;
                    for ch_i in 0..3 {
                        let sum = pixels[diag + ch_i] as u32 * 2
                            + pixels[left + ch_i] as u32
                            + pixels[top + ch_i] as u32;
                        pixels[dst + ch_i] = ((sum + 2) / 4) as u8;
                    }
                    pixels[dst + 3] = pixels[diag + 3];
                }
            }
        }
    }
    Some(Avatar { side, pixels })
}

impl Avatar {
    pub fn is_achromatic(&self) -> bool {
        if self.side == 0 || self.pixels.len() < self.side * self.side * 4 {
            return true;
        }
        let pad = (self.side / 5).max(1).min(self.side / 2);
        let end = self.side.saturating_sub(pad).max(pad + 1).min(self.side);
        let (mut total, mut colorful) = (0usize, 0usize);
        for y in pad..end {
            for x in pad..end {
                let p = (y * self.side + x) * 4;
                let b = self.pixels[p];
                let g = self.pixels[p + 1];
                let r = self.pixels[p + 2];
                total += 1;
                if r.max(g).max(b) - r.min(g).min(b) > 14 {
                    colorful += 1;
                }
            }
        }
        total == 0 || colorful * 20 <= total
    }

    pub fn rounded_square(&self, dim: usize, radius_ratio: f32) -> Vec<u8> {
        let src_w = self.side;
        let src = &self.pixels;
        // 24px 等小尺寸 QQ 头像不额外裁边以免损失细节；微信 36px+ 继续轻裁 4% 去除原生圆角底边。
        let side = if src_w <= 28 {
            src_w as f32
        } else {
            src_w as f32 * 0.96
        };
        let inset = (src_w as f32 - side) * 0.5;
        let center = dim as f32 * 0.5;
        let half = center - 0.5;
        let r = (dim as f32 * radius_ratio).clamp(2.0, half);
        let inner_half = (half - r).max(0.0);
        let last = src_w as isize - 1;
        let mut rgb_buf = vec![[0.0f32; 3]; dim * dim];
        let mut masks = vec![0.0f32; dim * dim];

        for y in 0..dim {
            let sy = inset + (y as f32 + 0.5) * side / dim as f32 - 0.5;
            let iy = sy.floor() as isize;
            let mut wy = [0.0f32; 6];
            let mut wy_sum = 0.0f32;
            for k in -2..=3 {
                let w = lanczos3(sy - (iy + k) as f32);
                wy[(k + 2) as usize] = w;
                wy_sum += w;
            }
            if wy_sum.abs() > 1e-6 {
                for w in &mut wy {
                    *w /= wy_sum;
                }
            }
            for x in 0..dim {
                let qx = (x as f32 + 0.5 - center).abs() - inner_half;
                let qy = (y as f32 + 0.5 - center).abs() - inner_half;
                let sdf = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
                let mask = (0.5 - sdf).clamp(0.0, 1.0);
                masks[y * dim + x] = mask;
                if mask <= 0.0 {
                    continue;
                }
                let sx = inset + (x as f32 + 0.5) * side / dim as f32 - 0.5;
                let ix = sx.floor() as isize;
                let mut wx = [0.0f32; 6];
                let mut wx_sum = 0.0f32;
                for k in -2..=3 {
                    let w = lanczos3(sx - (ix + k) as f32);
                    wx[(k + 2) as usize] = w;
                    wx_sum += w;
                }
                if wx_sum.abs() > 1e-6 {
                    for w in &mut wx {
                        *w /= wx_sum;
                    }
                }
                let mut acc = [0.0f32; 3];
                for dy in 0..6usize {
                    let yy = (iy + dy as isize - 2).clamp(0, last) as usize;
                    let w_row = wy[dy];
                    let mut row_acc = [0.0f32; 3];
                    for dx in 0..6usize {
                        let xx = (ix + dx as isize - 2).clamp(0, last) as usize;
                        let p = (yy * src_w + xx) * 4;
                        let w_col = wx[dx];
                        row_acc[0] += src[p] as f32 * w_col;
                        row_acc[1] += src[p + 1] as f32 * w_col;
                        row_acc[2] += src[p + 2] as f32 * w_col;
                    }
                    acc[0] += row_acc[0] * w_row;
                    acc[1] += row_acc[1] * w_row;
                    acc[2] += row_acc[2] * w_row;
                }
                let x0 = ix.clamp(0, last) as usize;
                let x1 = (ix + 1).clamp(0, last) as usize;
                let y0 = iy.clamp(0, last) as usize;
                let y1 = (iy + 1).clamp(0, last) as usize;
                for ch_i in 0..3 {
                    let s00 = src[(y0 * src_w + x0) * 4 + ch_i] as f32;
                    let s10 = src[(y0 * src_w + x1) * 4 + ch_i] as f32;
                    let s01 = src[(y1 * src_w + x0) * 4 + ch_i] as f32;
                    let s11 = src[(y1 * src_w + x1) * 4 + ch_i] as f32;
                    let lo = s00.min(s10).min(s01).min(s11) - 4.0;
                    let hi = s00.max(s10).max(s01).max(s11) + 4.0;
                    acc[ch_i] = acc[ch_i].clamp(lo, hi).clamp(0.0, 255.0);
                }
                rgb_buf[y * dim + x] = acc;
            }
        }

        // 小图放大时（如 QQ 24→30px）叠加轻量抗振铃锐化，按亮度差调制以保留肤色与线条质感。
        let upscale = dim > src_w;
        let mut out = vec![0u8; dim * dim * 4];
        for y in 0..dim {
            for x in 0..dim {
                let idx = y * dim + x;
                let mask = masks[idx];
                if mask <= 0.0 {
                    continue;
                }
                let mut rgb = rgb_buf[idx];
                if upscale {
                    let luma_of = |c: [f32; 3]| c[2] * 0.299 + c[1] * 0.587 + c[0] * 0.114;
                    let c_luma = luma_of(rgb);
                    let mut blur_luma = 0.0f32;
                    let mut w_sum = 0.0f32;
                    let mut lo = [255.0f32; 3];
                    let mut hi = [0.0f32; 3];
                    for dy in -1isize..=1 {
                        let ny = (y as isize + dy).clamp(0, dim as isize - 1) as usize;
                        for dx in -1isize..=1 {
                            let nx = (x as isize + dx).clamp(0, dim as isize - 1) as usize;
                            let ni = ny * dim + nx;
                            if masks[ni] <= 0.0 {
                                continue;
                            }
                            let nc = rgb_buf[ni];
                            let w = match (dx == 0, dy == 0) {
                                (true, true) => 4.0,
                                (true, false) | (false, true) => 2.0,
                                _ => 1.0,
                            };
                            blur_luma += luma_of(nc) * w;
                            w_sum += w;
                            for ch_i in 0..3 {
                                lo[ch_i] = lo[ch_i].min(nc[ch_i]);
                                hi[ch_i] = hi[ch_i].max(nc[ch_i]);
                            }
                        }
                    }
                    if w_sum > 0.0 {
                        let diff = c_luma - blur_luma / w_sum;
                        if diff.abs() >= 3.0 {
                            let delta = diff * 0.38;
                            for ch_i in 0..3 {
                                rgb[ch_i] = (rgb[ch_i] + delta)
                                    .clamp(lo[ch_i] - 8.0, hi[ch_i] + 8.0)
                                    .clamp(0.0, 255.0);
                            }
                        }
                    }
                }
                let dst = idx * 4;
                out[dst] = (rgb[0] * mask).round().clamp(0.0, 255.0) as u8;
                out[dst + 1] = (rgb[1] * mask).round().clamp(0.0, 255.0) as u8;
                out[dst + 2] = (rgb[2] * mask).round().clamp(0.0, 255.0) as u8;
                out[dst + 3] = (mask * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        out
    }
}

// 仅在内存中采集左上角头像按钮小矩形。
unsafe fn capture_avatar_from_rect(
    hwnd: HWND,
    kind: Kind,
    br: windows::Win32::Foundation::RECT,
    allow_screen: bool,
) -> Option<Avatar> {
    use windows_sys::Win32::Storage::Xps::{PrintWindow, PW_CLIENTONLY};
    let sw = br.right - br.left;
    let sh = br.bottom - br.top;
    if !(16..=128).contains(&sw) || !(16..=128).contains(&sh) {
        return None;
    }
    if sw.max(sh) * 10 > sw.min(sh) * 16 {
        return None;
    }
    let mut tl = POINT { x: br.left, y: br.top };
    let mut rb = POINT { x: br.right, y: br.bottom };
    if ScreenToClient(hwnd, &mut tl) == 0 || ScreenToClient(hwnd, &mut rb) == 0 {
        return None;
    }
    let mut cr = RECT::default();
    if GetClientRect(hwnd, &mut cr) == 0 || cr.right < 120 || cr.bottom < 120 {
        return None;
    }
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let max_x = (if kind == Kind::WeChat { 96 } else { 260 } * dpi + 48) / 96;
    let max_y = (160 * dpi + 48) / 96;
    if tl.x < 0 || tl.y < 0 || rb.x > max_x || rb.y > max_y || rb.x <= tl.x || rb.y <= tl.y {
        return None;
    }

    let make_dib = |w: i32, h: i32| -> Option<(HDC, HBITMAP, HGDIOBJ, *mut u8)> {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp as _);
        Some((dc, bmp, old, bits.cast::<u8>()))
    };

    // 嵌入的微信共享同一块屏幕位置。采集前后核对窗口和矩形，拒收切号期间的旧帧。
    let root = GetAncestor(hwnd, GA_ROOT);
    let pane = GetParent(hwnd);
    let stable = || {
        let mut pt = tl;
        ClientToScreen(hwnd, &mut pt) != 0 && pt.x == br.left && pt.y == br.top
            && GetAncestor(hwnd, GA_ROOT) == root && GetParent(hwnd) == pane
            && IsWindowVisible(hwnd) != 0 && IsIconic(root) == 0
    };
    let exposed = || {
        let belongs = |x, y| {
            let hit = WindowFromPoint(POINT { x, y });
            hit == hwnd || (!hit.is_null() && IsChild(hwnd, hit) != 0)
        };
        stable() && belongs(br.left + sw / 2, br.top + sh / 2)
            && [br.left, br.right - 1].into_iter().all(|x| {
                belongs(x, br.top) && belongs(x, br.bottom - 1)
            })
    };
    // 优先取已确认归属的可见帧，避免合成窗口的 PrintWindow 返回旧内容。
    if allow_screen && exposed() {
        let screen = GetDC(null_mut());
        if !screen.is_null() {
            let result = make_dib(sw, sh).and_then(|(dc, bmp, old, bits)| {
                let ok = BitBlt(dc, 0, 0, sw, sh, screen, br.left, br.top, SRCCOPY) != 0
                    && GdiFlush() != 0 && exposed();
                let result = if ok {
                    let pixels = std::slice::from_raw_parts(bits, (sw * sh * 4) as usize);
                    extract_avatar(pixels, sw as usize, sh as usize, 0, 0, sw as usize, sh as usize, kind)
                } else {
                    None
                };
                SelectObject(dc, old);
                DeleteObject(bmp as _);
                DeleteDC(dc);
                result
            });
            ReleaseDC(null_mut(), screen);
            if result.is_some() {
                return result;
            }
        }
    }
    if !stable() || rb.x > cr.right || rb.y > cr.bottom {
        return None;
    }
    if kind == Kind::WeChat && root == hwnd {
        let hit = WindowFromPoint(POINT { x: br.left + sw / 2, y: br.top + sh / 2 });
        let front = GetAncestor(hit, GA_ROOT);
        if !front.is_null() && front != GetAncestor(hwnd, GA_ROOT) && window_kind(front) == Some(kind) {
            return None;
        }
    }
    // 完整合成帧可能包含上层账号。只有独立窗口或所在容器的最上层客户端可用。
    // 离屏停靠的 QQ/微信各有独立容器，同样按头像坐标核对前后归属。
    let front_in_root = || {
        if root == hwnd {
            return true;
        }
        let mut pt = POINT { x: br.left + sw / 2, y: br.top + sh / 2 };
        !pane.is_null() && ScreenToClient(root, &mut pt) != 0
            && ChildWindowFromPointEx(root, pt, CWP_SKIPINVISIBLE) == pane
    };
    let capture = |target: HWND, ox: i32, oy: i32, flags: u32| {
        let (left, top, right, bottom) = (tl.x - ox, tl.y - oy, rb.x - ox, rb.y - oy);
        if left < 0 || top < 0 || right > cr.right.min(max_x) || bottom > cr.bottom.min(max_y) {
            return None;
        }
        let valid = || {
            let mut origin = POINT { x: left, y: top };
            stable() && (target == hwnd || target == pane || IsChild(hwnd, target) != 0)
                && ClientToScreen(target, &mut origin) != 0
                && origin.x == br.left && origin.y == br.top
                && (flags == PW_CLIENTONLY || front_in_root())
        };
        if !valid() {
            return None;
        }
        let (dc, bmp, old, bits) = make_dib(right, bottom)?;
        let len = right as usize * bottom as usize * 4;
        std::ptr::write_bytes(bits, 0, len);
        let result = if IntersectClipRect(dc, left, top, right, bottom) > 1 {
            let printed = if let Some(_pw) = badge::try_enter_print_window_for(hwnd as usize) {
                PrintWindow(target, dc, flags) != 0 && GdiFlush() != 0
            } else {
                false
            };
            if printed && valid() {
                extract_avatar(
                    std::slice::from_raw_parts(bits, len), right as usize, bottom as usize,
                    left as usize, top as usize, (right - left) as usize, (bottom - top) as usize, kind,
                )
            } else {
                None
            }
        } else {
            None
        };
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
        result
    };
    if kind == Kind::WeChat && !allow_screen {
        if let Some((sub, ox, oy, is_hw)) = badge::find_render_subwindow(hwnd) {
            if !is_hw {
                if let Some(avatar) = capture(sub, ox, oy, PW_CLIENTONLY) {
                    return Some(avatar);
                }
            }
        }
    }
    // QQ 嵌入时左右各有 4 DIP 藏在容器外。合成帧按可见容器原点取图。
    if kind == Kind::Qq && root != hwnd && front_in_root() {
        let mut origin = POINT::default();
        if ClientToScreen(pane, &mut origin) != 0 && ScreenToClient(hwnd, &mut origin) != 0 {
            return capture(pane, origin.x, origin.y, PW_CLIENTONLY | PW_RENDERFULLCONTENT)
                .or_else(|| capture(hwnd, 0, 0, PW_CLIENTONLY));
        }
    }
    capture(hwnd, 0, 0, PW_CLIENTONLY | PW_RENDERFULLCONTENT)
        .or_else(|| capture(hwnd, 0, 0, PW_CLIENTONLY))
}

// 在微信左栏纯色顶部区域（57x92 DIP）定位圆角方形头像矩形，兜底适配 UIA 树被关闭的微信 4.x。
pub(crate) fn detect_wechat_rail_avatar_rect(
    bgra: &[u8],
    w: usize,
    h: usize,
    dpi: usize,
) -> Option<(usize, usize, usize, usize)> {
    if w < 24 || h < 32 || bgra.len() < w * h * 4 {
        return None;
    }
    let dpi = dpi.max(96);
    let px = |n: usize| (n * dpi + 48) / 96;
    let sample_rgb = |x: usize, y: usize| -> [u8; 3] {
        let p = (y * w + x) * 4;
        [bgra[p], bgra[p + 1], bgra[p + 2]]
    };
    let s1 = sample_rgb(2.min(w - 1), 2.min(h - 1));
    let s2 = sample_rgb(2.min(w - 1), h.saturating_sub(3));
    let s3 = sample_rgb(w.saturating_sub(3), 2.min(h - 1));
    let med = |a: u8, b: u8, c: u8| -> u8 {
        let mut arr = [a, b, c];
        arr.sort_unstable();
        arr[1]
    };
    let bg = [
        med(s1[0], s2[0], s3[0]),
        med(s1[1], s2[1], s3[1]),
        med(s1[2], s2[2], s3[2]),
    ];

    let x_start = px(4).min(w);
    let x_end = w.saturating_sub(px(3)).max(x_start);
    let y_start = px(8).min(h);
    let y_end = h.saturating_sub(px(2)).max(y_start);
    let min_row_diff = px(12).max(6);
    let min_side = px(22).max(16);
    let max_side = px(48).max(min_side);

    let mut band_start: Option<usize> = None;
    let (mut band_min_x, mut band_max_x) = (w, 0usize);
    let check_band = |sy: usize, ey: usize, lx: usize, rx: usize| -> Option<(usize, usize, usize, usize)> {
        if rx < lx {
            return None;
        }
        let bw = rx - lx + 1;
        let bh = ey - sy + 1;
        if (min_side..=max_side).contains(&bw)
            && (min_side..=max_side).contains(&bh)
            && bw.max(bh) * 10 <= bw.min(bh) * 13
        {
            Some((lx, sy, bw, bh))
        } else {
            None
        }
    };

    for y in y_start..y_end {
        let mut diff = 0usize;
        let (mut r_min_x, mut r_max_x) = (w, 0usize);
        for x in x_start..x_end {
            let c = sample_rgb(x, y);
            let dist = c[0].abs_diff(bg[0]) as u16
                + c[1].abs_diff(bg[1]) as u16
                + c[2].abs_diff(bg[2]) as u16;
            if dist > 24 {
                diff += 1;
                r_min_x = r_min_x.min(x);
                r_max_x = r_max_x.max(x);
            }
        }
        if diff >= min_row_diff {
            if band_start.is_none() {
                band_start = Some(y);
                band_min_x = r_min_x;
                band_max_x = r_max_x;
            } else {
                band_min_x = band_min_x.min(r_min_x);
                band_max_x = band_max_x.max(r_max_x);
            }
        } else if let Some(sy) = band_start.take() {
            if let Some(found) = check_band(sy, y - 1, band_min_x, band_max_x) {
                return Some(found);
            }
        }
    }
    if let Some(sy) = band_start {
        return check_band(sy, y_end.saturating_sub(1), band_min_x, band_max_x);
    }
    None
}

unsafe fn probe_wechat_rail_avatar(hwnd: HWND, allow_screen: bool) -> Option<Avatar> {
    use windows_sys::Win32::Storage::Xps::{PrintWindow, PW_CLIENTONLY};
    let mut cr = RECT::default();
    if GetClientRect(hwnd, &mut cr) == 0 || cr.right < 120 || cr.bottom < 120 {
        return None;
    }
    let dpi = GetDpiForWindow(hwnd).clamp(96, 480) as i32;
    let rw = ((57 * dpi + 48) / 96).min(cr.right);
    let rh = ((92 * dpi + 48) / 96).min(cr.bottom);
    if rw < 32 || rh < 48 {
        return None;
    }
    let root = GetAncestor(hwnd, GA_ROOT);
    let pane = GetParent(hwnd);
    let stable = || {
        GetAncestor(hwnd, GA_ROOT) == root
            && GetParent(hwnd) == pane
            && IsWindowVisible(hwnd) != 0
            && IsIconic(root) == 0
    };
    let mut origin = POINT::default();
    if ClientToScreen(hwnd, &mut origin) == 0 {
        return None;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as _,
            biWidth: rw,
            biHeight: -rh,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = null_mut();
    let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        DeleteDC(dc);
        return None;
    }
    let old = SelectObject(dc, bmp as _);
    let len = (rw * rh * 4) as usize;
    let mut result = None;

    if allow_screen && stable() {
        let belongs = |x, y| {
            let hit = WindowFromPoint(POINT { x, y });
            hit == hwnd || (!hit.is_null() && IsChild(hwnd, hit) != 0)
        };
        if belongs(origin.x + rw / 2, origin.y + rh / 2)
            && belongs(origin.x + 8, origin.y + 8)
            && belongs(origin.x + rw - 8, origin.y + rh - 8)
        {
            let screen = GetDC(null_mut());
            if !screen.is_null() {
                std::ptr::write_bytes(bits.cast::<u8>(), 0, len);
                let ok = BitBlt(dc, 0, 0, rw, rh, screen, origin.x, origin.y, SRCCOPY) != 0
                    && GdiFlush() != 0
                    && stable();
                ReleaseDC(null_mut(), screen);
                if ok {
                    let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), len);
                    if let Some((ax, ay, aw, ah)) =
                        detect_wechat_rail_avatar_rect(pixels, rw as usize, rh as usize, dpi as usize)
                    {
                        result = extract_avatar(
                            pixels,
                            rw as usize,
                            rh as usize,
                            ax,
                            ay,
                            aw,
                            ah,
                            Kind::WeChat,
                        );
                    }
                }
            }
        }
    }

    if result.is_none() && stable() {
        let front_in_root = root == hwnd || {
            let mut pt = POINT {
                x: origin.x + rw / 2,
                y: origin.y + rh / 2,
            };
            !pane.is_null()
                && ScreenToClient(root, &mut pt) != 0
                && ChildWindowFromPointEx(root, pt, CWP_SKIPINVISIBLE) == pane
        };
        if front_in_root {
            std::ptr::write_bytes(bits.cast::<u8>(), 0, len);
            let printed = if IntersectClipRect(dc, 0, 0, rw, rh) > 1 {
                if let Some(_pw) = badge::try_enter_print_window_for(hwnd as usize) {
                    PrintWindow(hwnd, dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT) != 0
                        && GdiFlush() != 0
                } else {
                    false
                }
            } else {
                false
            };
            if printed && stable() {
                let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), len);
                if let Some((ax, ay, aw, ah)) =
                    detect_wechat_rail_avatar_rect(pixels, rw as usize, rh as usize, dpi as usize)
                {
                    result = extract_avatar(
                        pixels,
                        rw as usize,
                        rh as usize,
                        ax,
                        ay,
                        aw,
                        ah,
                        Kind::WeChat,
                    );
                }
            }
        }
    }

    SelectObject(dc, old);
    DeleteObject(bmp as _);
    DeleteDC(dc);
    result
}

// 仅通过 Windows 标准 UIA 读取窗口左上角头像按钮的公开 Name 与头像小区域，绝不读进程内存或聊天内容。
unsafe fn probe_account(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    hwnd: HWND,
    kind: Kind,
    want_avatar: bool,
    allow_screen: bool,
) -> Option<(Option<String>, Option<Avatar>)> {
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::{
        TreeScope_Descendants, UIA_ButtonControlTypeId, UIA_ClassNamePropertyId,
        UIA_ControlTypePropertyId, UIA_ImageControlTypeId,
    };
    let root = uia
        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd))
        .ok()?;
    let find_by_class = |el: &windows::Win32::UI::Accessibility::IUIAutomationElement,
                         class_name: &str| {
        let mut val = variant_bstr(class_name);
        let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
        let _ = VariantClear(&mut val);
        cond.ok()
            .and_then(|c| el.FindFirst(TreeScope_Descendants, &c).ok())
    };
    let target = match kind {
        Kind::WeChat => find_by_class(&root, "mmui::ContactHeadView"),
        Kind::Qq => find_by_class(&root, "avatar user-avatar user-avatar--clip").or_else(|| {
            let card = find_by_class(&root, "user-profile-card topbar-profile")?;
            let val = variant_i4(UIA_ButtonControlTypeId.0);
            let cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &val)
                .ok()?;
            card.FindFirst(TreeScope_Descendants, &cond).ok()
        }),
    };
    let Some(target) = target else {
        if kind == Kind::WeChat && want_avatar {
            let avatar = probe_wechat_rail_avatar(hwnd, allow_screen);
            if avatar.is_some() {
                return Some((None, avatar));
            }
        }
        return None;
    };
    if kind == Kind::WeChat && target.CurrentProcessId().ok()? != root.CurrentProcessId().ok()? {
        return None;
    }
    let account = target
        .CurrentName()
        .ok()
        .and_then(|s| parse_account_name(kind, &s.to_string()));
    if !want_avatar {
        return Some((account, None));
    }
    // QQ 优先定位头像容器内的纯图像子元素，避开外层容器角落的状态图标；微信直接取 ContactHeadView。
    let avatar_rect = if kind == Kind::Qq {
        let img_el = find_by_class(&target, "avatar-span").or_else(|| {
            let val = variant_i4(UIA_ImageControlTypeId.0);
            let cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &val)
                .ok()?;
            target.FindFirst(TreeScope_Descendants, &cond).ok()
        });
        img_el
            .and_then(|el| el.CurrentBoundingRectangle().ok())
            .filter(|r| (r.right - r.left) >= 18 && (r.bottom - r.top) >= 18)
            .or_else(|| target.CurrentBoundingRectangle().ok())
    } else {
        target.CurrentBoundingRectangle().ok()
    };
    let mut avatar = avatar_rect.and_then(|br| capture_avatar_from_rect(hwnd, kind, br, allow_screen));
    if avatar.is_some() && kind == Kind::WeChat
        && (target.CurrentBoundingRectangle().ok() != avatar_rect
            || parse_account_name(kind, &target.CurrentName().ok()?.to_string()) != account)
    {
        return None;
    }
    if avatar.is_none() && kind == Kind::WeChat {
        avatar = probe_wechat_rail_avatar(hwnd, allow_screen);
    }
    if account.is_none() && avatar.is_none() {
        return None;
    }
    Some((account, avatar))
}

unsafe fn find_by_str_prop(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    el: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    prop: windows::Win32::UI::Accessibility::UIA_PROPERTY_ID,
    value: &str,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::TreeScope_Descendants;
    let mut val = variant_bstr(value);
    let cond = uia.CreatePropertyCondition(prop, &val);
    let _ = VariantClear(&mut val);
    cond.ok()
        .and_then(|c| el.FindFirst(TreeScope_Descendants, &c).ok())
}

#[derive(Clone, Copy)]
struct ClickScope {
    host: HWND,
    pane: HWND,
    hwnd: HWND,
    pid: u32,
}

fn allow_post_click_release(
    cancel_active: bool,
    window_alive: bool,
    window_visible: bool,
    parent_unchanged: bool,
    still_active_embedded: bool,
) -> bool {
    cancel_active && window_alive && window_visible && parent_unchanged && still_active_embedded
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PostClickAction {
    cancel_mode: bool,
    button_up: bool,
    ok: bool,
}

fn decide_post_click_cleanup(
    cancel_active: bool,
    window_alive: bool,
    window_visible: bool,
    parent_unchanged: bool,
    still_active_embedded: bool,
) -> PostClickAction {
    if !window_alive {
        return PostClickAction {
            cancel_mode: false,
            button_up: false,
            ok: false,
        };
    }
    let ok = allow_post_click_release(
        cancel_active,
        window_alive,
        window_visible,
        parent_unchanged,
        still_active_embedded,
    );
    PostClickAction {
        cancel_mode: !parent_unchanged || !still_active_embedded || !window_visible,
        button_up: true,
        ok,
    }
}

// 向目标窗口异步投递客户区坐标点击（不移动用户物理鼠标指针），解决微信 4.x Qt UIA Invoke/Select 为空实现的问题。
unsafe fn post_client_click(
    target: HWND,
    br: windows::Win32::Foundation::RECT,
    cancel_gen: u64,
    scope: ClickScope,
) -> bool {
    if !focus_gen_active(cancel_gen)
        || br.right <= br.left
        || br.bottom <= br.top
        || IsWindow(target) == 0
        || IsWindowVisible(target) == 0
        || !is_active_embedded(scope.host, scope.pane, scope.hwnd, scope.pid)
    {
        return false;
    }
    let expected_parent = GetParent(target);
    let mut pt = POINT {
        x: (br.left + br.right) / 2,
        y: (br.top + br.bottom) / 2,
    };
    if ScreenToClient(target, &mut pt) == 0 {
        return false;
    }
    let mut cr = RECT::default();
    if GetClientRect(target, &mut cr) == 0
        || pt.x < 0
        || pt.y < 0
        || pt.x >= cr.right
        || pt.y >= cr.bottom
    {
        return false;
    }
    let lp = (((pt.y as u16) as usize) << 16 | (pt.x as u16) as usize) as isize;
    let mut pane_pt = POINT {
        x: (br.left + br.right) / 2,
        y: (br.top + br.bottom) / 2,
    };
    let recorded = if ScreenToClient(scope.pane, &mut pane_pt) != 0 {
        record_synth_click_at(
            scope.pane as usize,
            pane_pt.x,
            pane_pt.y,
            cancel_gen,
            GetTickCount64(),
        );
        Some((scope.pane as usize, pane_pt.x, pane_pt.y))
    } else {
        None
    };
    PostMessageW(target, WM_MOUSEMOVE, 0, lp);
    if PostMessageW(target, WM_LBUTTONDOWN, 1, lp) == 0 {
        if let Some((pane, x, y)) = recorded {
            clear_synth_click(pane, x, y, cancel_gen);
        }
        return false;
    }
    let slept_ok = sleep_until_cancel(25, cancel_gen);
    let cancel_active = slept_ok && focus_gen_active(cancel_gen);
    let window_alive = IsWindow(target) != 0;
    let window_visible = window_alive && IsWindowVisible(target) != 0;
    let parent_unchanged = window_alive && GetParent(target) == expected_parent;
    let still_active_embedded =
        window_alive && is_active_embedded(scope.host, scope.pane, scope.hwnd, scope.pid);
    let action = decide_post_click_cleanup(
        cancel_active,
        window_alive,
        window_visible,
        parent_unchanged,
        still_active_embedded,
    );
    if action.cancel_mode {
        PostMessageW(target, WM_CANCELMODE, 0, 0);
    }
    if action.button_up {
        PostMessageW(target, WM_LBUTTONUP, 0, lp);
    }
    if let Some((pane, x, y)) = recorded {
        clear_synth_click(pane, x, y, cancel_gen);
    }
    action.ok
}

unsafe fn activate_uia_element(
    scope: ClickScope,
    kind: Kind,
    el: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> bool {
    let hwnd = scope.hwnd;
    use windows::Win32::UI::Accessibility::{
        IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
        IUIAutomationSelectionItemPattern, UIA_InvokePatternId, UIA_LegacyIAccessiblePatternId,
        UIA_SelectionItemPatternId,
    };
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    let sel = el
        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        .ok();
    let is_selected = || {
        sel.as_ref()
            .and_then(|p| p.CurrentIsSelected().ok())
            .is_some_and(|b| b.as_bool())
    };
    if is_selected() {
        return true;
    }
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    let invoked = el
        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        .ok()
        .is_some_and(|p| p.Invoke().is_ok());
    if invoked {
        if kind == Kind::WeChat {
            // 真实微信 4.x Qt 的 Invoke/Select 对外返回 S_OK 但不切换会话，校验未选中则改走客户区坐标点击。
            if sel.is_some() {
                if !sleep_until_cancel(45, cancel_gen) {
                    return false;
                }
                if is_selected() {
                    return true;
                }
                if let Some(ref p) = sel {
                    if !focus_gen_active(cancel_gen) {
                        return false;
                    }
                    let _ = p.Select();
                    if !sleep_until_cancel(45, cancel_gen) {
                        return false;
                    }
                    if is_selected() {
                        return true;
                    }
                }
                if let Ok(br) = el.CurrentBoundingRectangle() {
                    if post_client_click(hwnd, br, cancel_gen, scope) {
                        return true;
                    }
                }
            }
            return true;
        }
        return true;
    }
    if let Some(ref p) = sel {
        if !focus_gen_active(cancel_gen) {
            return false;
        }
        if p.Select().is_ok() {
            if !sleep_until_cancel(45, cancel_gen) {
                return false;
            }
            if is_selected() {
                return true;
            }
        }
    }
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    if let Ok(br) = el.CurrentBoundingRectangle() {
        let click_target = if kind == Kind::Qq {
            let sub = FindWindowExW(hwnd, null_mut(), w!("Chrome_RenderWidgetHostHWND"), null());
            if sub.is_null() {
                hwnd
            } else {
                sub
            }
        } else {
            hwnd
        };
        if post_client_click(click_target, br, cancel_gen, scope) {
            return true;
        }
    }
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
        .ok()
        .is_some_and(|p| p.DoDefaultAction().is_ok())
}

unsafe fn is_active_embedded(host: HWND, pane: HWND, hwnd: HWND, pid: u32) -> bool {
    let mut cur_pid = 0;
    if GetWindowThreadProcessId(hwnd, &mut cur_pid) == 0
        || cur_pid != pid
        || IsHungAppWindow(hwnd) != 0
        || GetParent(hwnd) != pane
        || GetParent(pane) != host
        || IsWindowVisible(host) == 0
        || IsIconic(host) != 0
        || IsWindowVisible(pane) == 0
    {
        return false;
    }
    let mut r = RECT::default();
    if GetClientRect(pane, &mut r) == 0 || r.right <= 2 || r.bottom <= 2 {
        return false;
    }
    let mut pt = POINT {
        x: r.right / 2,
        y: r.bottom / 2,
    };
    ClientToScreen(pane, &mut pt) != 0
        && ScreenToClient(host, &mut pt) != 0
        && ChildWindowFromPointEx(host, pt, CWP_SKIPINVISIBLE) == pane
}

fn pack_screen_point(x: i32, y: i32) -> isize {
    (((y as i16 as u16) as usize) << 16 | (x as i16 as u16) as usize) as isize
}

fn pack_size(w: i32, h: i32) -> isize {
    (((h.clamp(0, u16::MAX as i32) as u16) as usize) << 16
        | (w.clamp(0, u16::MAX as i32) as u16) as usize) as isize
}

fn is_wechat_chat_tab_name(name: &str) -> bool {
    let t = name.trim();
    t.starts_with("微信")
        || t.starts_with("聊天")
        || t.to_ascii_lowercase().starts_with("chats")
        || t.eq_ignore_ascii_case("wechat")
}

unsafe fn wechat_table_has_session_cells(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    table: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> bool {
    let Ok(walker) = uia.ControlViewWalker() else {
        return false;
    };
    let mut cur = walker.GetFirstChildElement(table).ok();
    let mut checked = 0usize;
    while let Some(el) = cur {
        if checked >= 12 {
            break;
        }
        checked += 1;
        if el
            .CurrentClassName()
            .is_ok_and(|s| s.to_string() == "mmui::ChatSessionCell")
        {
            return true;
        }
        cur = walker.GetNextSiblingElement(&el).ok();
    }
    false
}

unsafe fn ensure_wechat_session_list(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    root: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    scope: ClickScope,
    cancel_gen: u64,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    let hwnd = scope.hwnd;
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::{
        TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId,
    };
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    let has_valid_rect = |el: &windows::Win32::UI::Accessibility::IUIAutomationElement| {
        el.CurrentBoundingRectangle()
            .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
    };
    let find_list = || {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if let Some(list) =
            find_by_str_prop(uia, root, UIA_AutomationIdPropertyId, "session_list")
                .filter(&has_valid_rect)
        {
            return Some(list);
        }
        // 回退匹配 mmui::XTableView 时必须校验子项为 ChatSessionCell，避免误命中「发现」「通讯录」页的列表。
        let mut val = variant_bstr("mmui::XTableView");
        let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
        let _ = VariantClear(&mut val);
        let all = cond
            .ok()
            .and_then(|c| root.FindAll(TreeScope_Descendants, &c).ok())?;
        let len = all.Length().unwrap_or(0).min(8);
        for idx in 0..len {
            if !focus_gen_active(cancel_gen) {
                return None;
            }
            let Ok(table) = all.GetElement(idx) else {
                continue;
            };
            if has_valid_rect(&table) && wechat_table_has_session_cells(uia, &table) {
                return Some(table);
            }
        }
        None
    };
    if let Some(list) = find_list() {
        return Some(list);
    }
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    // 当前可能停在发现/通讯录/收藏等非消息页，先点左侧「微信/聊天」导航项切回会话列表。
    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr) == 0 {
        return None;
    }
    let max_x = wr.left + (100 * GetDpiForWindow(hwnd).clamp(96, 480) as i32 + 48) / 96;
    let mut val = variant_bstr("mmui::XTabBarItem");
    let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
    let _ = VariantClear(&mut val);
    let click_and_wait = |btn: &windows::Win32::UI::Accessibility::IUIAutomationElement,
                          br: windows::Win32::Foundation::RECT| {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if !post_client_click(hwnd, br, cancel_gen, scope) {
            activate_uia_element(scope, Kind::WeChat, btn, cancel_gen);
        }
        // 热态切页约 80ms，从离屏恢复略慢；按 40ms 步进轮询至多 320ms 等待 session_list 就绪。
        for _ in 0..8 {
            if !sleep_until_cancel(40, cancel_gen) {
                return None;
            }
            if let Some(list) = find_list() {
                return Some(list);
            }
        }
        None
    };
    if let Ok(all) = cond
        .ok()
        .and_then(|c| root.FindAll(TreeScope_Descendants, &c).ok())
        .ok_or(())
    {
        let len = all.Length().unwrap_or(0).min(12);
        let mut fallback = None;
        let mut best_y = i32::MAX;
        for idx in 0..len {
            if !focus_gen_active(cancel_gen) {
                return None;
            }
            let Ok(btn) = all.GetElement(idx) else {
                continue;
            };
            let Ok(br) = btn.CurrentBoundingRectangle() else {
                continue;
            };
            if br.right <= br.left || br.bottom <= br.top || br.left >= max_x {
                continue;
            }
            let name = btn.CurrentName().map(|s| s.to_string()).unwrap_or_default();
            if is_wechat_chat_tab_name(&name) {
                return click_and_wait(&btn, br);
            }
            if br.top < best_y {
                best_y = br.top;
                fallback = Some((btn, br));
            }
        }
        if let Some((btn, br)) = fallback {
            return click_and_wait(&btn, br);
        }
    }
    None
}

unsafe fn uia_is_selected(el: &windows::Win32::UI::Accessibility::IUIAutomationElement) -> bool {
    use windows::Win32::UI::Accessibility::{
        IUIAutomationSelectionItemPattern, UIA_SelectionItemPatternId,
    };
    el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        .ok()
        .and_then(|p| p.CurrentIsSelected().ok())
        .is_some_and(|b| b.as_bool())
}

unsafe fn focus_wechat_unread(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    scope: ClickScope,
    after_current: bool,
    last_pos: Option<usize>,
    templates: &mut Option<badge::Templates>,
    cancel_gen: u64,
) -> Option<usize> {
    let hwnd = scope.hwnd;
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    let list = uia
        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd))
        .ok()
        .and_then(|root| ensure_wechat_session_list(uia, &root, scope, cancel_gen));
    let Some(list) = list else {
        if (after_current && last_pos.is_some())
            || !focus_gen_active(cancel_gen)
            || !is_active_embedded(scope.host, scope.pane, hwnd, scope.pid)
        {
            return None;
        }
        let tmpl = templates.get_or_insert_with(|| badge::Templates::build());
        let r = badge::locate_wechat_first_unread_click_rect(hwnd, tmpl)?;
        let screen_rect = windows::Win32::Foundation::RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        return post_client_click(hwnd, screen_rect, cancel_gen, scope).then_some(0);
    };
    let Ok(list_rect) = list.CurrentBoundingRectangle() else {
        return None;
    };
    let Ok(walker) = uia.ControlViewWalker() else {
        return None;
    };
    let mut items = Vec::new();
    let mut cur = walker.GetFirstChildElement(&list).ok();
    while let Some(el) = cur {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if items.len() >= 40 {
            break;
        }
        if let Ok(br) = el.CurrentBoundingRectangle() {
            if br.right > br.left
                && br.bottom > br.top
                && br.bottom > list_rect.top
                && br.top < list_rect.bottom
            {
                items.push((br.top, br, el.clone()));
            }
        }
        cur = walker.GetNextSiblingElement(&el).ok();
    }
    items.sort_by_key(|(top, _, _)| *top);

    let start_pos = if after_current {
        items
            .iter()
            .position(|(_, _, el)| uia_is_selected(el))
            .or(last_pos)
            .map(|p| p + 1)
            .unwrap_or(0)
    } else {
        0
    };

    let mut fallback_els = Vec::new();
    let mut fallback_pos = Vec::new();
    let mut fallback_rects = Vec::new();
    for (pos, (_, br, el)) in items.into_iter().enumerate().skip(start_pos) {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        let name = el.CurrentName().map(|s| s.to_string()).unwrap_or_default();
        match wechat_cell_status(&name) {
            WeChatCellStatus::Muted => continue,
            WeChatCellStatus::NormalUnread => {
                return activate_uia_element(scope, Kind::WeChat, &el, cancel_gen).then_some(pos);
            }
            WeChatCellStatus::NormalRead => {
                let mut tl = POINT {
                    x: br.left,
                    y: br.top,
                };
                let mut rb = POINT {
                    x: br.right,
                    y: br.bottom,
                };
                if ScreenToClient(hwnd, &mut tl) != 0 && ScreenToClient(hwnd, &mut rb) != 0 {
                    fallback_els.push(el);
                    fallback_pos.push(pos);
                    fallback_rects.push((tl.x, tl.y, rb.x, rb.y));
                }
            }
        }
    }
    if fallback_rects.is_empty() || !focus_gen_active(cancel_gen) {
        return None;
    }
    let tmpl = templates.get_or_insert_with(|| badge::Templates::build());
    let idx = badge::find_wechat_badge_row(hwnd, &fallback_rects, tmpl)?;
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    activate_uia_element(scope, Kind::WeChat, &fallback_els[idx], cancel_gen)
        .then_some(fallback_pos[idx])
}

unsafe fn find_qq_session_list(
    walker: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    scope: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    let mut q = VecDeque::new();
    q.push_back(scope.clone());
    let mut visited = 0usize;
    while let Some(cur) = q.pop_front() {
        if !focus_gen_active(cancel_gen) || visited >= 2000 {
            break;
        }
        visited += 1;
        if let Ok(cls) = cur.CurrentClassName() {
            let s = cls.to_string();
            if class_has_token(&s, "recent-contact-list")
                && cur
                    .CurrentBoundingRectangle()
                    .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
            {
                return Some(cur);
            }
            if class_has_token(&s, "ml-list") || class_has_token(&s, "chat-msg-area") {
                continue;
            }
        }
        let mut child = walker.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            if !focus_gen_active(cancel_gen) {
                return None;
            }
            q.push_back(ch.clone());
            child = walker.GetNextSiblingElement(&ch).ok();
        }
    }
    None
}

unsafe fn switch_qq_to_messages_tab(
    click_scope: ClickScope,
    walker: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    scope: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> bool {
    use windows::Win32::UI::Accessibility::{
        IUIAutomationTogglePattern, ToggleState_On, UIA_ButtonControlTypeId, UIA_TogglePatternId,
    };
    let mut q = VecDeque::new();
    q.push_back(scope.clone());
    let mut visited = 0usize;
    while let Some(cur) = q.pop_front() {
        if !focus_gen_active(cancel_gen) || visited >= 1200 {
            break;
        }
        visited += 1;
        let is_btn = cur
            .CurrentControlType()
            .is_ok_and(|t| t == UIA_ButtonControlTypeId);
        if is_btn {
            let cls = cur
                .CurrentClassName()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let name = cur.CurrentName().map(|s| s.to_string()).unwrap_or_default();
            if class_has_token(&cls, "nav-item")
                && (name.contains("消息") || name.to_ascii_lowercase().contains("message"))
            {
                if !focus_gen_active(cancel_gen) {
                    return false;
                }
                if let Ok(tp) =
                    cur.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                {
                    if tp.CurrentToggleState().ok() != Some(ToggleState_On) && tp.Toggle().is_ok() {
                        return true;
                    }
                }
                return activate_uia_element(click_scope, Kind::Qq, &cur, cancel_gen);
            }
        }
        let mut child = walker.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            if !focus_gen_active(cancel_gen) {
                return false;
            }
            q.push_back(ch.clone());
            child = walker.GetNextSiblingElement(&ch).ok();
        }
    }
    false
}

fn is_timestamp_like(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if t == "刚刚" {
        return true;
    }
    for prefix in [
        "昨天", "前天", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日",
        "星期天", "周一", "周二", "周三", "周四", "周五", "周六", "周日", "周天",
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.starts_with(char::is_whitespace)
                || rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
                || rest.starts_with("上午")
                || rest.starts_with("下午")
                || rest.starts_with("晚上")
                || rest.starts_with("凌晨")
            {
                return true;
            }
        }
    }
    if let Some((h, m)) = t.split_once(':') {
        if (1..=2).contains(&h.len())
            && m.len() == 2
            && h.bytes().all(|b| b.is_ascii_digit())
            && m.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    let slash_parts: Vec<&str> = t.split('/').collect();
    if (2..=3).contains(&slash_parts.len())
        && slash_parts
            .iter()
            .all(|p| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    false
}

fn is_badge_count_token(s: &str) -> bool {
    let t = s.trim();
    let num = t.strip_suffix('+').unwrap_or(t);
    !num.is_empty() && num.len() <= 4 && num.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn parse_wechat_cell_preview(name: &str) -> Option<UnreadPreview> {
    if wechat_cell_status(name) != WeChatCellStatus::NormalUnread {
        return None;
    }
    let mut sender: Option<String> = None;
    let mut snippet = String::new();
    for raw in name.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if sender.is_none() {
            sender = Some(line.to_owned());
            continue;
        }
        if parse_unread_label(line) || is_timestamp_like(line) || line.contains("免打扰") {
            continue;
        }
        if snippet.is_empty() {
            snippet = line.to_owned();
            break;
        }
    }
    Some(UnreadPreview {
        sender: sender?,
        snippet,
    })
}

pub(crate) fn format_qq_preview_parts(parts: &[String]) -> Option<UnreadPreview> {
    let mut cleaned: Vec<&str> = parts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let sender = cleaned.remove(0).to_owned();
    while cleaned.last().is_some_and(|s| is_badge_count_token(s)) {
        cleaned.pop();
    }
    let mut snippet = String::new();
    for part in cleaned {
        if parse_unread_label(part)
            || is_timestamp_like(part)
            || part == "免打扰"
            || part == "消息免打扰"
        {
            continue;
        }
        let no_space_before = snippet.is_empty()
            || snippet.ends_with('[')
            || snippet.ends_with('：')
            || snippet.ends_with(':')
            || part == "]"
            || part == "："
            || part == ":";
        if !no_space_before && snippet.ends_with(']') {
            snippet.push(' ');
        }
        snippet.push_str(part);
    }
    Some(UnreadPreview { sender, snippet })
}

unsafe fn find_wechat_session_list_ro(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    root: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::{
        TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId,
    };
    let has_valid_rect = |el: &windows::Win32::UI::Accessibility::IUIAutomationElement| {
        el.CurrentBoundingRectangle()
            .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
    };
    if let Some(list) =
        find_by_str_prop(uia, root, UIA_AutomationIdPropertyId, "session_list")
            .filter(&has_valid_rect)
    {
        return Some(list);
    }
    let mut val = variant_bstr("mmui::XTableView");
    let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
    let _ = VariantClear(&mut val);
    let all = cond
        .ok()
        .and_then(|c| root.FindAll(TreeScope_Descendants, &c).ok())?;
    let len = all.Length().unwrap_or(0).min(8);
    for idx in 0..len {
        let Ok(table) = all.GetElement(idx) else {
            continue;
        };
        if has_valid_rect(&table) && wechat_table_has_session_cells(uia, &table) {
            return Some(table);
        }
    }
    None
}

unsafe fn qq_contact_item_unread_inner(
    raw: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    item: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: Option<u64>,
) -> bool {
    let mut q = VecDeque::new();
    q.push_back(item.clone());
    let (mut visited, mut has_red, mut has_grey, mut has_label, mut has_no_disturb) =
        (0usize, false, false, false, false);
    while let Some(cur) = q.pop_front() {
        if cancel_gen.is_some_and(|g| !focus_gen_active(g)) {
            return false;
        }
        if visited >= 80 {
            break;
        }
        visited += 1;
        let cls = cur
            .CurrentClassName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let name = cur.CurrentName().map(|s| s.to_string()).unwrap_or_default();
        if class_has_token(&cls, "q-badge__grey") || class_has_token(&cls, "q-badge__gray") {
            has_grey = true;
        } else if class_has_token(&cls, "q-badge__red") || class_has_token(&cls, "red-dot") {
            has_red = true;
        }
        if class_has_token(&cls, "no-disturb-icon") || name.trim() == "免打扰" {
            has_no_disturb = true;
        }
        if parse_unread_label(&name) {
            has_label = true;
        }
        let mut child = raw.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            if cancel_gen.is_some_and(|g| !focus_gen_active(g)) {
                return false;
            }
            q.push_back(ch.clone());
            child = raw.GetNextSiblingElement(&ch).ok();
        }
    }
    qq_item_is_normal_unread(has_red, has_grey, has_label, has_no_disturb)
}

unsafe fn qq_contact_item_unread(
    raw: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    item: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> bool {
    qq_contact_item_unread_inner(raw, item, Some(cancel_gen))
}

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn is_cjk_or_punct(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '！'
            | '？'
            | '：'
            | '；'
            | '（'
            | '）'
            | '【'
            | '】'
            | '「'
            | '」'
            | '、'
            | '·'
            | '…'
            | '['
            | ']'
            | '('
            | ')'
            | '.'
            | ','
            | '!'
            | '?'
            | ':'
            | ';'
    ) || ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{3000}'..='\u{303F}').contains(&c)
        || ('\u{FF00}'..='\u{FFEF}').contains(&c)
}

fn is_closing_punct(c: char) -> bool {
    matches!(c, ']' | ')' | '】' | '）' | '」' | '，' | '。' | '！' | '？' | '：' | '；' | ':' | ';')
}

fn join_cjk_words(words: &[&str]) -> String {
    let mut out = String::new();
    for raw in words {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        if let (Some(prev), Some(next)) = (out.chars().last(), tok.chars().next()) {
            if is_ascii_word_char(prev) && is_ascii_word_char(next) {
                out.push(' ');
            } else if prev == ']' && !is_closing_punct(next) && (!is_cjk_or_punct(next) || ('\u{4E00}'..='\u{9FFF}').contains(&next)) {
                out.push(' ');
            }
        }
        out.push_str(tok);
    }
    out
}

fn normalize_ocr_timestamp(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if ch == '：' {
            out.push(':');
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_hhmm_digits(s: &str) -> bool {
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let hh = s[0..2].parse::<u32>().unwrap_or(99);
    let mm = s[2..4].parse::<u32>().unwrap_or(99);
    hh <= 23 && mm <= 59
}

fn is_ocr_timestamp(raw: &str, start_x: f32, crop_w_px: f32) -> bool {
    let norm = normalize_ocr_timestamp(raw);
    if is_timestamp_like(&norm) {
        return true;
    }
    if start_x >= crop_w_px * 0.55 {
        for prefix in [
            "昨天", "前天", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日",
            "星期天", "周一", "周二", "周三", "周四", "周五", "周六", "周日", "周天",
        ] {
            if let Some(rest) = norm.strip_prefix(prefix) {
                if is_hhmm_digits(rest) {
                    return true;
                }
            }
        }
    }
    start_x >= crop_w_px * 0.65 && is_hhmm_digits(&norm)
}

fn is_mute_icon_artifact(tok: &str, x: f32, crop_w_px: f32) -> bool {
    if x < crop_w_px * 0.85 {
        return false;
    }
    let t = tok.trim();
    let mut chars = t.chars();
    let Some(ch) = chars.next() else {
        return true;
    };
    chars.next().is_none()
        && !ch.is_alphanumeric()
        && !('\u{4E00}'..='\u{9FFF}').contains(&ch)
        && !('\u{3400}'..='\u{4DBF}').contains(&ch)
}

fn cluster_ocr_words_into_lines(
    mut words: Vec<(String, f32, f32, f32, f32)>,
    crop_h_px: f32,
) -> Vec<Vec<(String, f32, f32)>> {
    if words.is_empty() {
        return Vec::new();
    }
    let tol = (crop_h_px * 0.22).max(6.0);
    words.sort_by(|a, b| {
        let ay = a.2 + a.4 * 0.5;
        let by = b.2 + b.4 * 0.5;
        ay.partial_cmp(&by).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut groups: Vec<(f32, Vec<(String, f32, f32)>)> = Vec::new();
    for (text, x, y, w, h) in words {
        let cy = y + h * 0.5;
        if let Some((center, row)) = groups.iter_mut().find(|(c, _)| (cy - *c).abs() <= tol) {
            let n = row.len() as f32;
            *center = (*center * n + cy) / (n + 1.0);
            row.push((text, x, w));
        } else {
            groups.push((cy, vec![(text, x, w)]));
        }
    }
    groups.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    groups
        .into_iter()
        .map(|(_, mut row)| {
            row.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            row
        })
        .collect()
}

pub(crate) fn parse_wechat_ocr_row(
    lines: &[Vec<(String, f32, f32)>],
    crop_w_px: f32,
) -> Option<UnreadPreview> {
    let top_line = lines.first()?;
    let mut top_words: Vec<(&str, f32)> = top_line
        .iter()
        .map(|(t, x, _)| (t.as_str(), *x))
        .filter(|(t, _)| !t.trim().is_empty())
        .collect();
    if top_words.is_empty() {
        return None;
    }
    top_words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut cut = top_words.len();
    for k in 0..top_words.len() {
        if top_words[k].1 >= crop_w_px * 0.50 {
            let suffix: String = top_words[k..].iter().map(|(t, _)| *t).collect();
            if is_ocr_timestamp(&suffix, top_words[k].1, crop_w_px) {
                cut = k;
                break;
            }
        }
    }
    let sender_tokens: Vec<&str> = top_words[..cut].iter().map(|(t, _)| *t).collect();
    let sender = join_cjk_words(&sender_tokens);
    let sender_norm = normalize_ocr_timestamp(&sender);
    if sender.trim().is_empty() || is_timestamp_like(&sender_norm) {
        return None;
    }
    let snippet = if lines.len() >= 2 {
        let mut bot_tokens: Vec<&str> = Vec::new();
        for line in lines.iter().skip(1) {
            let mut sorted: Vec<(&str, f32)> = line
                .iter()
                .map(|(t, x, _)| (t.as_str(), *x))
                .collect();
            sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            for (tok, x) in sorted {
                if !is_mute_icon_artifact(tok, x, crop_w_px) {
                    bot_tokens.push(tok);
                }
            }
        }
        join_cjk_words(&bot_tokens)
    } else {
        String::new()
    };
    Some(UnreadPreview { sender, snippet })
}

fn median_u8(mut vals: Vec<u8>) -> u8 {
    if vals.is_empty() {
        return 255;
    }
    vals.sort_unstable();
    vals[vals.len() / 2]
}

fn preprocess_row_for_ocr(
    pixels: &[u32],
    w: usize,
    h: usize,
    scale: usize,
) -> (Vec<u8>, usize, usize) {
    let scale = scale.max(1);
    if w == 0 || h == 0 || pixels.len() < w * h {
        return (Vec::new(), 0, 0);
    }
    let mut rs = Vec::with_capacity(w * 2 + h * 4);
    let mut gs = Vec::with_capacity(w * 2 + h * 4);
    let mut bs = Vec::with_capacity(w * 2 + h * 4);
    for x in 0..w {
        for y in [0, h - 1] {
            let [b, g, r, _] = pixels[y * w + x].to_le_bytes();
            rs.push(r);
            gs.push(g);
            bs.push(b);
        }
    }
    let right_x0 = w.saturating_sub(4);
    for y in 0..h {
        for x in right_x0..w {
            let [b, g, r, _] = pixels[y * w + x].to_le_bytes();
            rs.push(r);
            gs.push(g);
            bs.push(b);
        }
    }
    let (bg_r, bg_g, bg_b) = (median_u8(rs), median_u8(gs), median_u8(bs));
    let mut gray = vec![255u8; w * h];
    for (i, &px) in pixels[..w * h].iter().enumerate() {
        let [b, g, r, _] = px.to_le_bytes();
        let dist = r.abs_diff(bg_r).max(g.abs_diff(bg_g)).max(b.abs_diff(bg_b)) as f32;
        let dark = ((dist - 12.0) * 2.2).clamp(0.0, 255.0);
        gray[i] = (255.0 - dark).round() as u8;
    }
    let uw = w * scale;
    let uh = h * scale;
    let mut out = vec![255u8; uw * uh * 4];
    for ty in 0..uh {
        let sy = ((ty as f32 + 0.5) / scale as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(h - 1);
        let fy = sy - y0 as f32;
        for tx in 0..uw {
            let sx = ((tx as f32 + 0.5) / scale as f32 - 0.5).clamp(0.0, (w - 1) as f32);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(w - 1);
            let fx = sx - x0 as f32;
            let v00 = gray[y0 * w + x0] as f32;
            let v10 = gray[y0 * w + x1] as f32;
            let v01 = gray[y1 * w + x0] as f32;
            let v11 = gray[y1 * w + x1] as f32;
            let top = v00 * (1.0 - fx) + v10 * fx;
            let bot = v01 * (1.0 - fx) + v11 * fx;
            let v = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            let idx = (ty * uw + tx) * 4;
            out[idx] = v;
            out[idx + 1] = v;
            out[idx + 2] = v;
            out[idx + 3] = 255;
        }
    }
    (out, uw, uh)
}

unsafe fn run_ocr_bgra(
    engine: &mut Option<windows::Media::Ocr::OcrEngine>,
    bgra: &[u8],
    w: i32,
    h: i32,
) -> Option<Vec<Vec<(String, f32, f32)>>> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    if bgra.is_empty() || w <= 0 || h <= 0 {
        return None;
    }
    if engine.is_none() {
        let zh = Language::CreateLanguage(&windows::core::HSTRING::from("zh-Hans-CN"))
            .ok()
            .and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok());
        *engine = zh.or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok());
    }
    let eng = engine.as_ref()?;
    let writer = DataWriter::new().ok()?;
    writer.WriteBytes(bgra).ok()?;
    let buffer = writer.DetachBuffer().ok()?;
    let bitmap =
        SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w, h).ok()?;
    let res = eng.RecognizeAsync(&bitmap).ok()?.join().ok()?;
    let lines = res.Lines().ok()?;
    let mut words = Vec::new();
    for line in lines {
        let Ok(line_words) = line.Words() else {
            continue;
        };
        for wd in line_words {
            let (Ok(text), Ok(rect)) = (wd.Text(), wd.BoundingRect()) else {
                continue;
            };
            let s = text.to_string();
            if !s.trim().is_empty() {
                words.push((s, rect.X, rect.Y, rect.Width, rect.Height));
            }
        }
    }
    Some(cluster_ocr_words_into_lines(words, h as f32))
}

unsafe fn probe_wechat_preview_visual(
    hwnd: HWND,
    templates: &mut Option<badge::Templates>,
    ocr_engine: &mut Option<windows::Media::Ocr::OcrEngine>,
) -> Option<UnreadPreview> {
    let tmpl = templates.get_or_insert_with(|| badge::Templates::build());
    let cap = badge::capture_wechat_first_unread_row(hwnd, tmpl)?;
    let scale = if cap.dpi < 144 { 3 } else { 2 };
    let (bgra, uw, uh) = preprocess_row_for_ocr(&cap.pixels, cap.width, cap.height, scale);
    let lines = run_ocr_bgra(ocr_engine, &bgra, uw as i32, uh as i32)?;
    parse_wechat_ocr_row(&lines, uw as f32)
}

unsafe fn probe_unread_preview(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    hwnd: HWND,
    kind: Kind,
    templates: &mut Option<badge::Templates>,
    ocr_engine: &mut Option<windows::Media::Ocr::OcrEngine>,
) -> Option<UnreadPreview> {
    use windows::Win32::UI::Accessibility::{UIA_AutomationIdPropertyId, UIA_TextControlTypeId};
    let root = uia
        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd))
        .ok()?;
    let walker = uia.ControlViewWalker().ok()?;
    match kind {
        Kind::WeChat => {
            if let Some(list) = find_wechat_session_list_ro(uia, &root) {
                if let Ok(list_rect) = list.CurrentBoundingRectangle() {
                    let mut items = Vec::new();
                    let mut cur = walker.GetFirstChildElement(&list).ok();
                    while let Some(el) = cur {
                        if items.len() >= 15 {
                            break;
                        }
                        if let Ok(br) = el.CurrentBoundingRectangle() {
                            if br.right > br.left
                                && br.bottom > br.top
                                && br.bottom > list_rect.top
                                && br.top < list_rect.bottom
                            {
                                items.push((br.top, el.clone()));
                            }
                        }
                        cur = walker.GetNextSiblingElement(&el).ok();
                    }
                    items.sort_by_key(|(top, _)| *top);
                    for (_, el) in items {
                        let name = el.CurrentName().map(|s| s.to_string()).unwrap_or_default();
                        if let Some(preview) = parse_wechat_cell_preview(&name) {
                            return Some(preview);
                        }
                    }
                    return None;
                }
            }
            // 微信 4.x 未开启读屏时禁用 Qt UIA，回退至单行角标定位 + 系统离线 Windows.Media.Ocr。
            probe_wechat_preview_visual(hwnd, templates, ocr_engine)
        }
        Kind::Qq => {
            let raw = uia.RawViewWalker().ok()?;
            let scope =
                find_by_str_prop(uia, &root, UIA_AutomationIdPropertyId, "RootWebArea")
                    .unwrap_or(root);
            let mut q = VecDeque::new();
            q.push_back(scope);
            let mut visited = 0usize;
            let mut list = None;
            while let Some(cur) = q.pop_front() {
                if visited >= 2000 {
                    break;
                }
                visited += 1;
                if let Ok(cls) = cur.CurrentClassName() {
                    let s = cls.to_string();
                    if class_has_token(&s, "recent-contact-list")
                        && cur
                            .CurrentBoundingRectangle()
                            .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
                    {
                        list = Some(cur);
                        break;
                    }
                    if class_has_token(&s, "ml-list") || class_has_token(&s, "chat-msg-area") {
                        continue;
                    }
                }
                let mut child = walker.GetFirstChildElement(&cur).ok();
                while let Some(ch) = child {
                    q.push_back(ch.clone());
                    child = walker.GetNextSiblingElement(&ch).ok();
                }
            }
            let list = list?;
            let list_rect = list.CurrentBoundingRectangle().ok()?;
            let mut items = Vec::new();
            let mut lq = VecDeque::new();
            lq.push_back(list);
            let mut lv = 0usize;
            while let Some(cur) = lq.pop_front() {
                if lv >= 400 || items.len() >= 15 {
                    break;
                }
                lv += 1;
                let cls = cur
                    .CurrentClassName()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if class_has_token(&cls, "recent-contact-item") {
                    if let Ok(br) = cur.CurrentBoundingRectangle() {
                        if br.right > br.left
                            && br.bottom > br.top
                            && br.bottom > list_rect.top
                            && br.top < list_rect.bottom
                        {
                            items.push((br.top, cur));
                        }
                    }
                    continue;
                }
                let mut child = walker.GetFirstChildElement(&cur).ok();
                while let Some(ch) = child {
                    lq.push_back(ch.clone());
                    child = walker.GetNextSiblingElement(&ch).ok();
                }
            }
            items.sort_by_key(|(top, _)| *top);
            for (_, item) in items {
                if !qq_contact_item_unread_inner(&raw, &item, None) {
                    continue;
                }
                let mut parts = Vec::new();
                let mut tq = VecDeque::new();
                tq.push_back(item);
                let mut tv = 0usize;
                while let Some(cur) = tq.pop_front() {
                    if tv >= 80 {
                        break;
                    }
                    tv += 1;
                    let cls = cur
                        .CurrentClassName()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    if class_has_token(&cls, "q-badge-sub")
                        || class_has_token(&cls, "q-badge-num")
                        || class_has_token(&cls, "q-badge__red")
                        || class_has_token(&cls, "q-badge__grey")
                        || class_has_token(&cls, "q-badge__gray")
                    {
                        continue;
                    }
                    if cur
                        .CurrentControlType()
                        .is_ok_and(|t| t == UIA_TextControlTypeId)
                    {
                        if let Ok(nm) = cur.CurrentName() {
                            let s = nm.to_string();
                            if !s.trim().is_empty() {
                                parts.push(s);
                            }
                        }
                    }
                    let mut child = raw.GetFirstChildElement(&cur).ok();
                    while let Some(ch) = child {
                        tq.push_back(ch.clone());
                        child = raw.GetNextSiblingElement(&ch).ok();
                    }
                }
                if let Some(preview) = format_qq_preview_parts(&parts) {
                    return Some(preview);
                }
            }
            None
        }
    }
}

unsafe fn focus_qq_unread(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    click_scope: ClickScope,
    after_current: bool,
    last_pos: Option<usize>,
    cancel_gen: u64,
) -> Option<usize> {
    let hwnd = click_scope.hwnd;
    use windows::Win32::UI::Accessibility::UIA_AutomationIdPropertyId;
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    let Ok(root) = uia.ElementFromHandle(windows::Win32::Foundation::HWND(hwnd)) else {
        return None;
    };
    let scope =
        find_by_str_prop(uia, &root, UIA_AutomationIdPropertyId, "RootWebArea").unwrap_or(root);
    let Ok(walker) = uia.ControlViewWalker() else {
        return None;
    };
    let Ok(raw) = uia.RawViewWalker() else {
        return None;
    };
    let list = match find_qq_session_list(&walker, &scope, cancel_gen) {
        Some(el) => el,
        None => {
            if !switch_qq_to_messages_tab(click_scope, &walker, &scope, cancel_gen) {
                return None;
            }
            if !sleep_until_cancel(120, cancel_gen) {
                return None;
            }
            let Some(el) = find_qq_session_list(&walker, &scope, cancel_gen) else {
                return None;
            };
            el
        }
    };
    let Ok(list_rect) = list.CurrentBoundingRectangle() else {
        return None;
    };
    let mut items = Vec::new();
    let mut q = VecDeque::new();
    q.push_back(list);
    let mut visited = 0usize;
    while let Some(cur) = q.pop_front() {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if visited >= 400 || items.len() >= 40 {
            break;
        }
        visited += 1;
        let cls = cur
            .CurrentClassName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        if class_has_token(&cls, "recent-contact-item") {
            if let Ok(br) = cur.CurrentBoundingRectangle() {
                if br.right > br.left
                    && br.bottom > br.top
                    && br.bottom > list_rect.top
                    && br.top < list_rect.bottom
                {
                    items.push((br.top, cls, cur));
                }
            }
            continue;
        }
        let mut child = walker.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            q.push_back(ch.clone());
            child = walker.GetNextSiblingElement(&ch).ok();
        }
    }
    items.sort_by_key(|(top, _, _)| *top);
    let start_pos = if after_current {
        items
            .iter()
            .position(|(_, cls, _)| class_has_token(cls, "recent-contact-item--selected"))
            .or(last_pos)
            .map(|p| p + 1)
            .unwrap_or(0)
    } else {
        0
    };
    for (pos, (_, cls, item)) in items.into_iter().enumerate().skip(start_pos) {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if qq_contact_item_unread(&raw, &item, cancel_gen) {
            if class_has_token(&cls, "recent-contact-item--selected") {
                return (!after_current).then_some(pos);
            }
            if activate_uia_element(click_scope, Kind::Qq, &item, cancel_gen) {
                if !sleep_until_cancel(60, cancel_gen) {
                    return Some(pos);
                }
                let selected_now = item
                    .CurrentClassName()
                    .map(|s| class_has_token(&s.to_string(), "recent-contact-item--selected"))
                    .unwrap_or(true);
                if !selected_now && focus_gen_active(cancel_gen) {
                    if let Ok(br) = item.CurrentBoundingRectangle() {
                        let sub = FindWindowExW(
                            hwnd,
                            null_mut(),
                            w!("Chrome_RenderWidgetHostHWND"),
                            null(),
                        );
                        post_client_click(
                            if sub.is_null() { hwnd } else { sub },
                            br,
                            cancel_gen,
                            click_scope,
                        );
                    }
                }
                return Some(pos);
            }
            return None;
        }
    }
    None
}

unsafe fn focus_unread_with_retry(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    host: HWND,
    pane: HWND,
    hwnd: HWND,
    pid: u32,
    kind: Kind,
    after_current: bool,
    last_pos: Option<usize>,
    templates: &mut Option<badge::Templates>,
    cancel_gen: u64,
) -> Option<Option<usize>> {
    let delays: &[u64] = if after_current {
        &[30]
    } else {
        &[100, 180, 260]
    };
    for &delay_ms in delays {
        if !sleep_until_cancel(delay_ms, cancel_gen) {
            return Some(None); // 已被用户点击对话或新切号取消，立即中止
        }
        if !is_active_embedded(host, pane, hwnd, pid) {
            return Some(None); // 用户已切走或弹出，直接放弃不再回退
        }
        let scope = ClickScope {
            host,
            pane,
            hwnd,
            pid,
        };
        let found = match kind {
            Kind::WeChat => {
                focus_wechat_unread(uia, scope, after_current, last_pos, templates, cancel_gen)
            }
            Kind::Qq => focus_qq_unread(uia, scope, after_current, last_pos, cancel_gen),
        };
        if let Some(pos) = found {
            return Some(Some(pos));
        }
        if !focus_gen_active(cancel_gen) {
            return Some(None);
        }
    }
    None
}

pub fn account_worker(host: HWND) -> (SyncSender<UiaRequest>, Receiver<AccountResult>) {
    let owner = host as usize;
    let (tx, rx) = mpsc::sync_channel::<UiaRequest>(32);
    let (out_tx, out_rx) = mpsc::channel::<AccountResult>();
    std::thread::spawn(move || unsafe {
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        };
        use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let uia =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        let mut templates: Option<badge::Templates> = None;
        let mut ocr_engine: Option<windows::Media::Ocr::OcrEngine> = None;
        let mut last_focused: std::collections::HashMap<(usize, u64), usize> =
            std::collections::HashMap::new();
        while let Ok(job) = rx.recv() {
            let Some(ref uia) = uia else {
                continue;
            };
            match job {
                UiaRequest::ProbeAccount {
                    id,
                    avatar_at,
                    allow_screen,
                    hwnd,
                    pid,
                    kind,
                } => {
                    let hwnd_ptr = hwnd as HWND;
                    let mut cur_pid = 0;
                    if GetWindowThreadProcessId(hwnd_ptr, &mut cur_pid) == 0
                        || cur_pid != pid
                        || IsHungAppWindow(hwnd_ptr) != 0
                    {
                        continue;
                    }
                    if let Some((account, avatar)) =
                        probe_account(uia, hwnd_ptr, kind, avatar_at.is_some(), allow_screen)
                    {
                        if out_tx
                            .send(AccountResult {
                                id,
                                avatar_at,
                                hwnd,
                                pid,
                                account,
                                avatar,
                                preview: None,
                            })
                            .is_ok()
                        {
                            PostMessageW(owner as _, ACCOUNT_READY, 0, 0);
                        }
                    }
                }
                UiaRequest::ProbePreview {
                    id,
                    hwnd,
                    pid,
                    kind,
                } => {
                    let hwnd_ptr = hwnd as HWND;
                    let mut cur_pid = 0;
                    if GetWindowThreadProcessId(hwnd_ptr, &mut cur_pid) == 0
                        || cur_pid != pid
                        || IsHungAppWindow(hwnd_ptr) != 0
                    {
                        continue;
                    }
                    let preview =
                        probe_unread_preview(uia, hwnd_ptr, kind, &mut templates, &mut ocr_engine);
                    if out_tx
                        .send(AccountResult {
                            id,
                            avatar_at: None,
                            hwnd,
                            pid,
                            account: None,
                            avatar: None,
                            preview: Some(preview),
                        })
                        .is_ok()
                    {
                        PostMessageW(owner as _, ACCOUNT_READY, 0, 0);
                    }
                }
                UiaRequest::FocusUnread {
                    hwnd,
                    pid,
                    generation,
                    cancel_gen,
                    kind,
                    pane,
                    after_current,
                } => {
                    if !focus_gen_active(cancel_gen) {
                        continue;
                    }
                    let prev = last_focused.get(&(hwnd, generation)).copied();
                    match focus_unread_with_retry(
                        uia,
                        owner as HWND,
                        pane as HWND,
                        hwnd as HWND,
                        pid,
                        kind,
                        after_current,
                        prev,
                        &mut templates,
                        cancel_gen,
                    ) {
                        Some(Some(pos)) => {
                            last_focused.insert((hwnd, generation), pos);
                        }
                        Some(None) => {}
                        None => {
                            last_focused.remove(&(hwnd, generation));
                            if after_current && focus_gen_active(cancel_gen) {
                                PostMessageW(owner as _, NEXT_UNREAD_MISS, hwnd, generation as isize);
                            }
                        }
                    }
                }
            }
        }
        if init {
            CoUninitialize();
        }
    });
    (tx, out_rx)
}

#[test]
fn account_name_parsing_and_platform_isolation() {
    assert_eq!(
        parse_account_name(Kind::WeChat, "Alice").as_deref(),
        Some("wechat:account:Alice")
    );
    assert_eq!(
        parse_account_name(Kind::Qq, "Alice的头像").as_deref(),
        Some("qq:account:Alice")
    );
    assert_eq!(
        parse_account_name(Kind::Qq, "Carol的个人头像").as_deref(),
        Some("qq:account:Carol")
    );
    assert_eq!(
        parse_account_name(Kind::Qq, "Bob avatar").as_deref(),
        Some("qq:account:Bob")
    );
    assert_ne!(
        parse_account_name(Kind::WeChat, "Alice"),
        parse_account_name(Kind::Qq, "Alice的头像")
    );
    assert_eq!(parse_account_name(Kind::WeChat, "   "), None);
    assert_eq!(parse_account_name(Kind::Qq, "的头像"), None);
}

#[test]
fn avatar_circle_extraction_fills_wechat_and_excludes_qq_status() {
    let (w, h) = (80usize, 80usize);
    // 1) 模拟微信 36x36 正方形头像 + 2px 导航栏底色 padding (38,37,37) + 4px 圆角
    let mut wx_buf = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let p = (y * w + x) * 4;
            wx_buf[p] = 38;
            wx_buf[p + 1] = 37;
            wx_buf[p + 2] = 37;
            wx_buf[p + 3] = 255;
        }
    }
    for y in 14..50 {
        for x in 14..50 {
            let (lx, ly) = (x - 14, y - 14);
            let corner = (lx < 3 || lx >= 33) && (ly < 3 || ly >= 33);
            if !corner {
                let p = (y * w + x) * 4;
                wx_buf[p] = (80 + lx * 4) as u8;
                wx_buf[p + 1] = (140 + ly * 2) as u8;
                wx_buf[p + 2] = 220;
            }
        }
    }
    // 传入带 2px 外边距的 40x40 按钮矩形 (12..52)
    let wx_out = extract_avatar(&wx_buf, w, h, 12, 12, 40, 40, Kind::WeChat)
        .expect("wechat avatar should extract").rounded_square(80, 0.20);
    // 圆角方形四角透明，直边中点与中心不透明，且边缘不含导航栏灰底
    assert_eq!(wx_out[3], 0, "rounded-square top-left corner should be transparent");
    assert_eq!(wx_out[(79 * 80 + 79) * 4 + 3], 0, "rounded-square bottom-right corner should be transparent");
    assert_eq!(wx_out[(40 * 80 + 40) * 4 + 3], 255, "center should be opaque");
    assert_eq!(wx_out[(40 * 80 + 1) * 4 + 3], 255, "left edge midpoint should be opaque");
    let mut nav_leaks = 0;
    for deg in (0..360).step_by(10) {
        let rad = (deg as f32).to_radians();
        let x = (40.0 + 36.5 * rad.cos()).round() as usize;
        let y = (40.0 + 36.5 * rad.sin()).round() as usize;
        let p = (y * 80 + x) * 4;
        if wx_out[p + 2] < 120 {
            nav_leaks += 1;
        }
    }
    assert_eq!(nav_leaks, 0, "wechat rounded-square fill leaked nav background");

    // 2) 模拟 QQ 36x36 圆形头像（蓝紫渐变）+ 右下角纯亮绿在线状态点 (B=0,G=255,R=0)
    let mut qq_buf = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let p = (y * w + x) * 4;
            qq_buf[p] = 30;
            qq_buf[p + 1] = 30;
            qq_buf[p + 2] = 30;
            qq_buf[p + 3] = 255;
        }
    }
    for y in 12..48 {
        for x in 12..48 {
            let (lx, ly) = (x as f32 - 12.0, y as f32 - 12.0);
            let p = (y * w + x) * 4;
            if (lx - 18.0).hypot(ly - 18.0) <= 17.5 {
                qq_buf[p] = 220;
                qq_buf[p + 1] = (40.0 + ly * 2.0) as u8;
                qq_buf[p + 2] = (120.0 + lx * 2.0) as u8;
            }
            // 右下角状态圆点：中心在 (30.5, 30.5) ≈ 85%，半径 4.2px
            if (lx - 30.5).hypot(ly - 30.5) <= 4.2 {
                qq_buf[p] = 0;
                qq_buf[p + 1] = 255;
                qq_buf[p + 2] = 0;
            }
        }
    }
    let qq_out = extract_avatar(&qq_buf, w, h, 12, 12, 36, 36, Kind::Qq)
        .expect("qq avatar should extract").rounded_square(80, 0.20);
    let green_status_pixels = qq_out
        .chunks_exact(4)
        .filter(|px| px[3] > 200 && px[1] > 200 && px[0] < 80 && px[2] < 80)
        .count();
    assert_eq!(green_status_pixels, 0, "qq status dot leaked into avatar");

    // 3) 模拟实机 QQ NT 顶栏 24x24 头像 + (15..25, 15..25) 10x10 右下角在线状态圆点
    let (w24, h24) = (104usize, 48usize);
    let mut qq24 = vec![0u8; w24 * h24 * 4];
    for y in 0..h24 {
        for x in 0..w24 {
            let p = (y * w24 + x) * 4;
            qq24[p] = 4;
            qq24[p + 1] = 4;
            qq24[p + 2] = 4;
            qq24[p + 3] = 255;
        }
    }
    for y in 8..32 {
        for x in 68..92 {
            let (lx, ly) = ((x - 68) as f32, (y - 8) as f32);
            let p = (y * w24 + x) * 4;
            if (lx - 12.0).hypot(ly - 12.0) <= 11.5 {
                qq24[p] = 210;
                qq24[p + 1] = (50.0 + ly * 3.0) as u8;
                qq24[p + 2] = (110.0 + lx * 3.0) as u8;
            }
            if (lx - 20.0).hypot(ly - 20.0) <= 5.0 {
                qq24[p] = 0;
                qq24[p + 1] = 255;
                qq24[p + 2] = 0;
            }
        }
    }
    let avatar = extract_avatar(&qq24, w24, h24, 68, 8, 24, 24, Kind::Qq)
        .expect("qq 24x24 avatar should extract");
    let qq24_out = avatar.rounded_square(40, 0.20);
    // 中心仍是源图中心，右侧细节未被旧的 76% 偏左裁剪框切掉。
    assert_eq!(qq24_out.len(), 40 * 40 * 4);
    assert!(qq24_out[(20 * 40 + 20) * 4 + 2].abs_diff(146) <= 1);
    assert!(qq24_out[(20 * 40 + 36) * 4 + 2] >= 171);
    let green24 = qq24_out
        .chunks_exact(4)
        .filter(|px| px[3] > 200 && px[1] > 200 && px[0] < 80 && px[2] < 80)
        .count();
    assert_eq!(green24, 0, "qq 24x24 status dot leaked into avatar");
}

#[test]
fn unread_session_filtering_rules() {
    assert!(parse_unread_label("1条未读"));
    assert!(parse_unread_label("99+条未读"));
    assert!(parse_unread_label("2条新消息"));
    assert!(parse_unread_label("3 unread"));
    assert!(parse_unread_label("1 unread message"));
    assert!(!parse_unread_label("0条未读"));
    assert!(!parse_unread_label("[3条] 通知内容"));
    assert!(!parse_unread_label("明天开会未读"));

    assert_eq!(
        wechat_cell_status("工作群\n[4条] 收到\n11:22\n消息免打扰\n"),
        WeChatCellStatus::Muted
    );
    assert_eq!(
        wechat_cell_status("通知群\n2条未读\n11:22\n消息免打扰"),
        WeChatCellStatus::Muted
    );
    assert_eq!(
        wechat_cell_status("Alice\n2条未读\n你好\n11:23"),
        WeChatCellStatus::NormalUnread
    );
    // 服务号摘要带 [3条] 但无独立未读行，交由后续头像红数字角标判定，避免误切纯红点服务号。
    assert_eq!(
        wechat_cell_status("服务号\n[3条] 账单提醒\n00:03"),
        WeChatCellStatus::NormalRead
    );

    assert!(qq_item_is_normal_unread(true, false, true, false));
    assert!(qq_item_is_normal_unread(true, false, false, false));
    assert!(qq_item_is_normal_unread(false, false, true, false));
    assert!(!qq_item_is_normal_unread(false, true, true, false));
    assert!(!qq_item_is_normal_unread(false, false, true, true));
    assert!(!qq_item_is_normal_unread(false, false, false, false));

    assert!(class_has_token(
        "q-badge-sub q-badge-num q-badge__red",
        "q-badge__red"
    ));
    assert!(!class_has_token(
        "q-badge-sub q-badge-num q-badge__grey",
        "q-badge__red"
    ));
    assert!(class_has_token(
        "recent-contact-item recent-contact-item--selected",
        "recent-contact-item"
    ));

    assert!(is_wechat_chat_tab_name("微信"));
    assert!(is_wechat_chat_tab_name("微信 3"));
    assert!(is_wechat_chat_tab_name("微信(99+)"));
    assert!(is_wechat_chat_tab_name("聊天 1"));
    assert!(is_wechat_chat_tab_name("Chats (2)"));
    assert!(is_wechat_chat_tab_name("WeChat"));
    assert!(!is_wechat_chat_tab_name("通讯录"));
    assert!(!is_wechat_chat_tab_name("发现"));

    for (x, y) in [(589, 184), (3225, 674), (-1920, -40), (0, 0)] {
        let lp = pack_screen_point(x, y);
        assert_eq!((lp & 0xffff) as i16 as i32, x);
        assert_eq!(((lp >> 16) & 0xffff) as i16 as i32, y);
    }
}

#[test]
fn wechat_rail_avatar_detection_light_and_dark() {
    let make_rail = |bg: [u8; 3], ax: usize, ay: usize, side: usize| {
        let (w, h) = (57usize, 92usize);
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                let inside = x >= ax && x < ax + side && y >= ay && y < ay + side;
                let c = if inside { [60, 180, 220] } else { bg };
                buf[p] = c[0];
                buf[p + 1] = c[1];
                buf[p + 2] = c[2];
                buf[p + 3] = 255;
            }
        }
        (buf, w, h)
    };
    let (light, w, h) = make_rail([224, 224, 224], 12, 42, 36);
    assert_eq!(
        detect_wechat_rail_avatar_rect(&light, w, h, 96),
        Some((12, 42, 36, 36))
    );
    let (dark, w, h) = make_rail([38, 38, 38], 10, 14, 36);
    assert_eq!(
        detect_wechat_rail_avatar_rect(&dark, w, h, 96),
        Some((10, 14, 36, 36))
    );
}

#[test]
fn unread_preview_parsers() {
    assert_eq!(
        parse_wechat_cell_preview("工作群\n[4条] 收到\n11:22\n消息免打扰\n"),
        None
    );
    assert_eq!(
        parse_wechat_cell_preview("服务号\n[3条] 账单提醒\n00:03"),
        None
    );
    assert_eq!(
        parse_wechat_cell_preview("张三\n2条未读\n晚上一起吃饭吗\n11:23"),
        Some(UnreadPreview {
            sender: "张三".into(),
            snippet: "晚上一起吃饭吗".into(),
        })
    );
    let qq_parts: Vec<String> = [
        "励行测试仪",
        "1条未读",
        "11:27",
        "[",
        "有新文件",
        "]",
        "肖迪：",
        "不是这么问的",
        "14",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        format_qq_preview_parts(&qq_parts),
        Some(UnreadPreview {
            sender: "励行测试仪".into(),
            snippet: "[有新文件] 肖迪：不是这么问的".into(),
        })
    );
    let qq_dot: Vec<String> = ["张三", "昨天23:56", "好的", "99+"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        format_qq_preview_parts(&qq_dot),
        Some(UnreadPreview {
            sender: "张三".into(),
            snippet: "好的".into(),
        })
    );
    assert_eq!(
        UnreadPreview {
            sender: "张三".into(),
            snippet: "收到".into(),
        }
        .summary(),
        "张三：收到"
    );
    // 防止“周报发你了”“周杰伦”等正文被时间戳过滤误伤，同时仍过滤真实星期/日期前缀。
    assert!(!is_timestamp_like("周报发你了"));
    assert!(!is_timestamp_like("周杰伦"));
    assert!(is_timestamp_like("周三"));
    assert!(is_timestamp_like("周一 09:30"));
    assert!(is_timestamp_like("昨天 15:34"));
    assert_eq!(
        parse_wechat_cell_preview("李四\n1条未读\n周报发你了\n周三"),
        Some(UnreadPreview {
            sender: "李四".into(),
            snippet: "周报发你了".into(),
        })
    );
    let qq_zhou: Vec<String> = ["王五", "1条未读", "周一 09:30", "周杰伦", "1"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        format_qq_preview_parts(&qq_zhou),
        Some(UnreadPreview {
            sender: "王五".into(),
            snippet: "周杰伦".into(),
        })
    );
}

#[test]
fn nonblocking_window_count_reads_titles_accurately() {
    unsafe {
        let w = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("微信"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        assert!(!w.is_null());
        for (title, kind, expected) in [
            ("微信", Kind::WeChat, Some(0)),
            ("[18] 微信", Kind::WeChat, Some(18)),
            ("WeChat (3)", Kind::WeChat, Some(3)),
            ("微信（99+）", Kind::WeChat, Some(99)),
            ("微信登录", Kind::WeChat, None),
            ("QQ", Kind::Qq, Some(0)),
            ("[7] QQ", Kind::Qq, Some(7)),
            ("QQ (99+)", Kind::Qq, Some(99)),
            ("QQ音乐", Kind::Qq, None),
        ] {
            let t = wide(title);
            assert_ne!(SetWindowTextW(w, t.as_ptr()), 0);
            assert_eq!(window_count(kind, w), expected, "title={title}");
        }
        DestroyWindow(w);
    }
}

#[cfg(test)]
static CLICK_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn pane_focus_gpu_debounce_and_post_click_release_guards() {
    let _serial = CLICK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 焦点已在子窗、等于 child、模态打开或拖动期间均不抢焦；正常点击首次获焦仍放行。
    assert!(should_focus_on_pane_click(false, false, false, false));
    assert!(!should_focus_on_pane_click(false, false, true, false));
    assert!(!should_focus_on_pane_click(false, false, false, true));
    assert!(!should_focus_on_pane_click(true, false, false, false));
    assert!(!should_focus_on_pane_click(false, true, false, false));

    // GPU 子窗短暂消失防抖：连续 3 次或 >=1.5s 才允许解除 park。
    let t0 = Instant::now();
    let mut state = None;
    assert!(!should_unpark_on_missing_gpu_child(&mut state, t0));
    assert!(!should_unpark_on_missing_gpu_child(
        &mut state,
        t0 + Duration::from_millis(450)
    ));
    assert!(should_unpark_on_missing_gpu_child(
        &mut state,
        t0 + Duration::from_millis(900)
    ));
    let mut state2 = None;
    assert!(!should_unpark_on_missing_gpu_child(&mut state2, t0));
    assert!(should_unpark_on_missing_gpu_child(
        &mut state2,
        t0 + Duration::from_millis(GPU_MISSING_DEBOUNCE_MS)
    ));

    // post_client_click 投递 WM_LBUTTONUP 前五项复查及 DOWN 后配对释放决策。
    assert!(allow_post_click_release(true, true, true, true, true));
    assert!(!allow_post_click_release(false, true, true, true, true));
    assert!(!allow_post_click_release(true, false, true, true, true));
    assert!(!allow_post_click_release(true, true, false, true, true));
    assert!(!allow_post_click_release(true, true, true, false, true));
    assert!(!allow_post_click_release(true, true, true, true, false));
    assert_eq!(
        decide_post_click_cleanup(true, true, true, true, true),
        PostClickAction {
            cancel_mode: false,
            button_up: true,
            ok: true,
        }
    );
    assert_eq!(
        decide_post_click_cleanup(false, true, true, true, true),
        PostClickAction {
            cancel_mode: false,
            button_up: true,
            ok: false,
        }
    );
    for (visible, parent_ok, embedded_ok) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        assert_eq!(
            decide_post_click_cleanup(true, true, visible, parent_ok, embedded_ok),
            PostClickAction {
                cancel_mode: true,
                button_up: true,
                ok: false,
            }
        );
    }
    assert_eq!(
        decide_post_click_cleanup(false, false, false, false, false),
        PostClickAction {
            cancel_mode: false,
            button_up: false,
            ok: false,
        }
    );

    // 自发合成点击严格受 cancel_gen、80ms TTL、物理主键未按下与返回清理约束，不误吞真实用户点击。
    record_synth_click_at(100, 50, 80, 7, 1000);
    assert!(!take_matching_synth_click_at(200, 50, 80, 1010, 7, false));
    assert!(!take_matching_synth_click_at(100, 60, 80, 1010, 7, false));
    assert!(!take_matching_synth_click_at(100, 50, 80, 1010, 7, true));
    assert!(take_matching_synth_click_at(100, 51, 79, 1050, 7, false));
    assert!(!take_matching_synth_click_at(100, 51, 79, 1060, 7, false));
    record_synth_click_at(100, 50, 80, 7, 1000);
    assert!(!take_matching_synth_click_at(100, 50, 80, 1010, 8, false));
    record_synth_click_at(100, 50, 80, 7, 1000);
    assert!(!take_matching_synth_click_at(
        100,
        50,
        80,
        1000 + SYNTH_CLICK_TTL_MS + 1,
        7,
        false
    ));
    record_synth_click_at(100, 50, 80, 7, 1000);
    clear_synth_click(100, 50, 80, 8);
    assert!(take_matching_synth_click_at(100, 50, 80, 1010, 7, false));
    record_synth_click_at(100, 50, 80, 7, 1000);
    clear_synth_click(100, 50, 80, 7);
    assert!(!take_matching_synth_click_at(100, 50, 80, 1010, 7, false));
}

#[test]
fn post_client_click_pairs_button_up_on_normal_and_cancel_paths() {
    let _serial = CLICK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let host = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            240,
            240,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let pane = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            200,
            200,
            host,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let child = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            200,
            200,
            pane,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let mut rect = RECT::default();
        GetWindowRect(child, &mut rect);
        let br = windows::Win32::Foundation::RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let scope = ClickScope {
            host,
            pane,
            hwnd: child,
            pid: GetCurrentProcessId(),
        };
        let drain_msgs = |w: HWND| -> Vec<u32> {
            let mut out = Vec::new();
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, w, 0, 0, PM_REMOVE) != 0 {
                if matches!(
                    msg.message,
                    WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_CANCELMODE
                ) {
                    out.push(msg.message);
                }
            }
            out
        };

        // 1) 正常放行：MOVE -> DOWN -> UP，返回 true，且退出时清理 SYNTH_CLICK 槽位。
        let g1 = cancel_focus_unread();
        assert!(post_client_click(child, br, g1, scope));
        assert_eq!(drain_msgs(child), vec![WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert!(SYNTH_CLICK.lock().unwrap().is_none());

        // 2) DOWN 后 cancel_gen 失效：仍配对补发 UP 且返回 false，并清理 SYNTH_CLICK 槽位。
        let g2 = cancel_focus_unread();
        let canceller = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(5));
            cancel_focus_unread();
        });
        assert!(!post_client_click(child, br, g2, scope));
        canceller.join().unwrap();
        assert_eq!(drain_msgs(child), vec![WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert!(SYNTH_CLICK.lock().unwrap().is_none());

        // 3) 窗口销毁后：不发无效消息并返回 false。
        DestroyWindow(host);
        let g3 = cancel_focus_unread();
        assert!(!post_client_click(child, br, g3, scope));
    }
}

#[test]
fn avatar_is_achromatic_distinguishes_grayscale_and_color() {
    let make_bgra = |bg: [u8; 3], fg: [u8; 3]| -> Avatar {
        let side = 36usize;
        let mut buf = vec![0u8; side * side * 4];
        for y in 0..side {
            for x in 0..side {
                let p = (y * side + x) * 4;
                let head = (x as i32 - 18).pow(2) + (y as i32 - 13).pow(2) <= 25;
                let body = y >= 22 && (9..27).contains(&x);
                let c = if head || body { fg } else { bg };
                buf[p] = c[0];
                buf[p + 1] = c[1];
                buf[p + 2] = c[2];
                buf[p + 3] = 255;
            }
        }
        extract_avatar(&buf, side, side, 0, 0, side, side, Kind::WeChat)
            .expect("avatar should extract")
    };
    // 微信默认灰色人像占位图：纯灰底 + 浅灰/白人像剪影
    let gray_placeholder = make_bgra([212, 212, 212], [250, 250, 250]);
    assert!(gray_placeholder.is_achromatic());
    // 略带轻微偏色的灰阶占位（最大通道差 <= 14）仍判为灰阶
    let warm_gray = make_bgra([205, 210, 215], [140, 144, 148]);
    assert!(warm_gray.is_achromatic());
    // 真实彩色头像（BGR 红色/蓝色等，通道差 > 14）判为非灰阶
    let color_avatar = make_bgra([24, 24, 237], [255, 255, 255]);
    assert!(!color_avatar.is_achromatic());
}

#[test]
fn restore_placement_reveals_minimized_only_when_requested() {
    let make = |cmd: SHOW_WINDOW_CMD, flags: u32| WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags,
        showCmd: cmd as u32,
        ..Default::default()
    };
    for cmd in [
        SW_SHOWMINIMIZED,
        SW_MINIMIZE,
        SW_SHOWMINNOACTIVE,
        SW_FORCEMINIMIZE,
        SW_HIDE,
    ] {
        // 退出释放（reveal = false）保留原始最小化/隐藏态
        assert_eq!(restore_placement(make(cmd, 0), false).showCmd, cmd as u32);
        // 主动弹出（reveal = true）普通最小化还原为 SW_SHOWNORMAL
        assert_eq!(
            restore_placement(make(cmd, 0), true).showCmd,
            SW_SHOWNORMAL as u32
        );
        // 带 WPF_RESTORETOMAXIMIZED 还原为 SW_SHOWMAXIMIZED
        assert_eq!(
            restore_placement(make(cmd, WPF_RESTORETOMAXIMIZED), true).showCmd,
            SW_SHOWMAXIMIZED as u32
        );
    }
    // 正常态与最大化态保持不变
    assert_eq!(
        restore_placement(make(SW_SHOWNORMAL, 0), true).showCmd,
        SW_SHOWNORMAL as u32
    );
    assert_eq!(
        restore_placement(make(SW_SHOWMAXIMIZED, 0), true).showCmd,
        SW_SHOWMAXIMIZED as u32
    );
}

#[test]
fn classify_qq_window_distinguishes_efficiency_classic_and_ignored() {
    // 1) 真机实测经典模式：style=0x14C60000（含 WS_THICKFRAME，无 WS_MAXIMIZEBOX），400×1173 @ 96 DPI
    let classic_real_style = 0x14C6_0000u32;
    assert_ne!(classic_real_style & WS_THICKFRAME, 0);
    assert_eq!(classic_real_style & WS_MAXIMIZEBOX, 0);
    assert_eq!(
        classify_qq_window(classic_real_style, 400, 1173, 96),
        Some(QqWindowMode::Classic)
    );
    // 缺 WS_MAXIMIZEBOX 但宽度较宽仍属于非效率模式 -> Classic
    assert_eq!(
        classify_qq_window(classic_real_style, 640, 720, 96),
        Some(QqWindowMode::Classic)
    );
    // 2) 有 WS_MAXIMIZEBOX 但正常宽 < 540 DIP（如 400×1173）-> Classic
    let eff_style = WS_THICKFRAME | WS_MAXIMIZEBOX | WS_VISIBLE;
    assert_eq!(
        classify_qq_window(eff_style, 400, 1173, 96),
        Some(QqWindowMode::Classic)
    );
    assert_eq!(
        classify_qq_window(eff_style, 539, 350, 96),
        Some(QqWindowMode::Classic)
    );
    // 3) 效率模式不误报为经典模式
    assert_eq!(
        classify_qq_window(eff_style, 540, 350, 96),
        Some(QqWindowMode::Efficiency)
    );
    assert_eq!(
        classify_qq_window(eff_style, 860, 620, 96),
        Some(QqWindowMode::Efficiency)
    );
    // 4) 缺少 WS_THICKFRAME 或尺寸过小不误报
    assert_eq!(classify_qq_window(WS_VISIBLE | WS_MAXIMIZEBOX, 400, 800, 96), None);
    assert_eq!(classify_qq_window(classic_real_style, 259, 600, 96), None);
    assert_eq!(classify_qq_window(classic_real_style, 260, 349, 96), None);
    assert_eq!(classify_qq_window(classic_real_style, 260, 350, 96), Some(QqWindowMode::Classic));
    // 5) 高 DPI 缩放边界（125%/150%/200%）
    for dpi in [120, 144, 192] {
        let min_classic_w = 260 * dpi / 96;
        let min_eff_w = 540 * dpi / 96;
        let min_h = 350 * dpi / 96;
        assert_eq!(classify_qq_window(classic_real_style, min_classic_w - 1, min_h, dpi), None);
        assert_eq!(
            classify_qq_window(classic_real_style, min_classic_w, min_h, dpi),
            Some(QqWindowMode::Classic)
        );
        assert_eq!(classify_qq_window(classic_real_style, min_classic_w, min_h - 1, dpi), None);
        assert_eq!(
            classify_qq_window(eff_style, min_eff_w - 1, min_h, dpi),
            Some(QqWindowMode::Classic)
        );
        assert_eq!(
            classify_qq_window(eff_style, min_eff_w, min_h, dpi),
            Some(QqWindowMode::Efficiency)
        );
        assert_eq!(classify_qq_window(eff_style, min_eff_w, min_h - 1, dpi), None);
    }
}

#[test]
fn count_qq_classic_windows_handles_hidden_and_dedup() {
    let obs = |pid, mode, visible| QqWindowObs { pid, mode, visible };

    // 1) 收起到托盘/靠边隐藏的经典模式 QQ 仍被检出；同进程隐藏的 800x600 辅助窗不屏蔽它
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, false),
                obs(100, QqWindowMode::Efficiency, false),
            ],
            &[]
        ),
        1
    );

    // 2) 同一 PID 多个隐藏经典窗不重复误算
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, false),
                obs(100, QqWindowMode::Classic, false),
            ],
            &[]
        ),
        1
    );

    // 3) 同一 PID 已有可见经典窗时，附加隐藏经典窗不重复计入
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, true),
                obs(100, QqWindowMode::Classic, false),
            ],
            &[]
        ),
        1
    );

    // 4) 同一 PID 存在可见效率模式 QQ 时，隐藏经典特征窗不误报
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(200, QqWindowMode::Efficiency, true),
                obs(200, QqWindowMode::Classic, false),
            ],
            &[]
        ),
        0
    );

    // 5) 同一 PID 存在已嵌入效率模式 QQ 时，隐藏经典特征窗不误报
    assert_eq!(
        count_qq_classic_windows(&[obs(300, QqWindowMode::Classic, false)], &[300]),
        0
    );

    // 6) 多 PID 混合：已嵌入 PID 300 忽略，可见效率 PID 200 忽略，隐藏经典 PID 100/101 各计 1，可见经典 PID 102 计 1
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, false),
                obs(100, QqWindowMode::Classic, false),
                obs(101, QqWindowMode::Classic, false),
                obs(102, QqWindowMode::Classic, true),
                obs(200, QqWindowMode::Efficiency, true),
                obs(200, QqWindowMode::Classic, false),
                obs(300, QqWindowMode::Classic, false),
            ],
            &[300]
        ),
        3
    );
}

#[test]
fn step_post_attach_sync_transitions() {
    let t0 = Instant::now();

    // 1) None 状态直通
    assert_eq!(
        step_post_attach_sync(PostAttachSync::None, 1490, 949, 1490, 949, t0),
        (PostAttachSync::None, PostAttachStep::Normal)
    );

    // 2) Pending 且宽高不同 -> 直接置 None 走常规贴合
    assert_eq!(
        step_post_attach_sync(PostAttachSync::Pending, 860, 620, 1490, 949, t0),
        (PostAttachSync::None, PostAttachStep::Normal)
    );
    assert_eq!(
        step_post_attach_sync(PostAttachSync::Pending, 1490, 948, 1490, 949, t0),
        (PostAttachSync::None, PostAttachStep::Normal)
    );

    // 3) Pending 且同尺寸 -> 进入 Nudging 并减 1px 宽
    let (nudging, step) =
        step_post_attach_sync(PostAttachSync::Pending, 1490, 949, 1490, 949, t0);
    assert_eq!(
        nudging,
        PostAttachSync::Nudging {
            nudge_w: 1489,
            target_w: 1490,
            target_h: 949,
            started_at: t0,
        }
    );
    assert_eq!(
        step,
        PostAttachStep::StartNudge {
            nudge_w: 1489,
            target_h: 949,
        }
    );
    // 宽度边界保底 >= 1
    assert_eq!(
        step_post_attach_sync(PostAttachSync::Pending, 1, 100, 1, 100, t0).1,
        PostAttachStep::StartNudge {
            nudge_w: 1,
            target_h: 100,
        }
    );

    // 4) 超时窗内未观测到 nudge_w -> WaitNudge 不抢跑恢复
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1490,
            949,
            1490,
            949,
            t0 + Duration::from_millis(5)
        ),
        (nudging, PostAttachStep::WaitNudge)
    );
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1490,
            949,
            1490,
            949,
            t0 + Duration::from_millis(POST_ATTACH_NUDGE_TIMEOUT_MS - 1)
        ),
        (nudging, PostAttachStep::WaitNudge)
    );

    // 5) 观测到 cur_w == nudge_w -> 立刻置 None 并恢复 target_w
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1489,
            949,
            1490,
            949,
            t0 + Duration::from_millis(12)
        ),
        (
            PostAttachSync::None,
            PostAttachStep::RestoreTarget {
                target_w: 1490,
                target_h: 949,
            }
        )
    );

    // 6) 达到 350ms 超时未观测到 nudge_w -> 兜底置 None 并恢复 target_w
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1490,
            949,
            1490,
            949,
            t0 + Duration::from_millis(POST_ATTACH_NUDGE_TIMEOUT_MS)
        ),
        (
            PostAttachSync::None,
            PostAttachStep::RestoreTarget {
                target_w: 1490,
                target_h: 949,
            }
        )
    );

    // 7) 目标尺寸变更（宽或高变化） -> 取消 nudge，置 None 走常规贴合
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1489,
            949,
            1500,
            949,
            t0 + Duration::from_millis(20)
        ),
        (PostAttachSync::None, PostAttachStep::Normal)
    );
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1489,
            949,
            1490,
            960,
            t0 + Duration::from_millis(20)
        ),
        (PostAttachSync::None, PostAttachStep::Normal)
    );
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn edge_resize_code_scales_with_dpi() {
        for dpi in [96, 120, 144, 192] {
            let (w, h) = (800, 600);
            let border = ui::scale(EDGE_BORDER_DIP, dpi).max(EDGE_BORDER_DIP);
            let corner = ui::scale(EDGE_CORNER_DIP, dpi).max(EDGE_CORNER_DIP);
            // 正文内部不拦截
            assert_eq!(edge_resize_code(border, h / 2, w, h, dpi), None);
            assert_eq!(edge_resize_code(w / 2, h / 2, w, h, dpi), None);
            // 左侧条带与左上/左下角按 DPI 缩放
            assert_eq!(
                edge_resize_code(0, h / 2, w, h, dpi),
                Some(HTLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(border - 1, h / 2, w, h, dpi),
                Some(HTLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(0, 0, w, h, dpi),
                Some(HTTOPLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(corner - 1, border - 1, w, h, dpi),
                Some(HTTOPLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(corner, border - 1, w, h, dpi),
                Some(HTTOP as usize)
            );
            assert_eq!(
                edge_resize_code(border - 1, corner - 1, w, h, dpi),
                Some(HTTOPLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(border - 1, corner, w, h, dpi),
                Some(HTLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(corner - 1, h - border, w, h, dpi),
                Some(HTBOTTOMLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(corner, h - border, w, h, dpi),
                Some(HTBOTTOM as usize)
            );
            assert_eq!(
                edge_resize_code(border - 1, h - corner, w, h, dpi),
                Some(HTBOTTOMLEFT as usize)
            );
            assert_eq!(
                edge_resize_code(border - 1, h - corner - 1, w, h, dpi),
                Some(HTLEFT as usize)
            );
            // 右侧条带按 DPI 缩放
            assert_eq!(
                edge_resize_code(w - border, h / 2, w, h, dpi),
                Some(HTRIGHT as usize)
            );
            assert_eq!(edge_resize_code(w - border - 1, h / 2, w, h, dpi), None);
            // 顶部条带
            assert_eq!(
                edge_resize_code(w / 2, border - 1, w, h, dpi),
                Some(HTTOP as usize)
            );
            assert_eq!(edge_resize_code(w / 2, border, w, h, dpi), None);
            // 底部条带
            assert_eq!(
                edge_resize_code(w / 2, h - border, w, h, dpi),
                Some(HTBOTTOM as usize)
            );
            assert_eq!(edge_resize_code(w / 2, h - border - 1, w, h, dpi), None);
            // 右上/右下角沿边 12 DIP 随 DPI 缩放
            assert_eq!(
                edge_resize_code(w - corner, border - 1, w, h, dpi),
                Some(HTTOPRIGHT as usize)
            );
            assert_eq!(
                edge_resize_code(w - corner - 1, border - 1, w, h, dpi),
                Some(HTTOP as usize)
            );
            assert_eq!(
                edge_resize_code(w - border, corner - 1, w, h, dpi),
                Some(HTTOPRIGHT as usize)
            );
            assert_eq!(
                edge_resize_code(w - border, corner, w, h, dpi),
                Some(HTRIGHT as usize)
            );
            assert_eq!(
                edge_resize_code(w - corner, h - border, w, h, dpi),
                Some(HTBOTTOMRIGHT as usize)
            );
            assert_eq!(
                edge_resize_code(w - corner - 1, h - border, w, h, dpi),
                Some(HTBOTTOM as usize)
            );
            assert_eq!(
                edge_resize_code(w - border, h - corner, w, h, dpi),
                Some(HTBOTTOMRIGHT as usize)
            );
            assert_eq!(
                edge_resize_code(w - border, h - corner - 1, w, h, dpi),
                Some(HTRIGHT as usize)
            );
            assert_eq!(edge_resize_code(-1, 0, w, h, dpi), None);
            assert_eq!(edge_resize_code(w, 0, w, h, dpi), None);
        }
    }

    #[test]
    fn pane_glass_brush_routing_and_render() {
        assert!(pane_uses_glass_brush(PANE_KIND_WECHAT, true));
        assert!(!pane_uses_glass_brush(PANE_KIND_WECHAT, false));
        assert!(!pane_uses_glass_brush(PANE_KIND_QQ, true));
        assert!(!pane_uses_glass_brush(PANE_KIND_QQ, false));
        assert!(!pane_uses_glass_brush(0, true));

        unsafe {
            let host = CreateWindowExW(
                0,
                w!("STATIC"),
                w!("PaneGlassHost"),
                WS_POPUP,
                0,
                0,
                64,
                64,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!host.is_null());
            let cls = ensure_pane_class();
            let mk_pane = |kind: isize| {
                let p = CreateWindowExW(
                    0,
                    cls,
                    null(),
                    WS_CHILD,
                    0,
                    0,
                    16,
                    16,
                    host,
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!p.is_null());
                SetWindowLongPtrW(p, GWLP_USERDATA, kind);
                p
            };
            let wx_pane = mk_pane(PANE_KIND_WECHAT);
            let qq_pane = mk_pane(PANE_KIND_QQ);

            let dc = CreateCompatibleDC(null_mut());
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 16,
                    biHeight: -16,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!dib.is_null() && !bits.is_null());
            let old = SelectObject(dc, dib as _);
            let rc = RECT {
                left: 0,
                top: 0,
                right: 16,
                bottom: 16,
            };
            let sample_rgb = || -> u32 {
                GdiFlush();
                *(bits.cast::<u32>().add(8 * 16 + 8)) & 0x00ff_ffff
            };

            let prev_glass = PANE_GLASS.load(Ordering::Relaxed);
            let prev_dark = PANE_DARK.load(Ordering::Relaxed);

            // 1) 玻璃宿主开启 + 浅色：微信 pane 刷纯黑(玻璃透明)，QQ pane 保持浅色实体刷
            set_pane_glass(true);
            set_pane_theme(false);
            fill_pane_bg(wx_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0x000000);
            fill_pane_bg(qq_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0xFAFAFA);

            // 2) 玻璃宿主开启 + 深色：微信仍刷纯黑，QQ 保持深色实体刷
            set_pane_theme(true);
            fill_pane_bg(wx_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0x000000);
            fill_pane_bg(qq_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0x141414);

            // 3) 玻璃宿主关闭（无 DWM / 隔离桌面 / Win10 降级）：微信恢复实体刷
            set_pane_glass(false);
            set_pane_theme(false);
            fill_pane_bg(wx_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0xFAFAFA);

            set_pane_glass(prev_glass);
            set_pane_theme(prev_dark);
            SelectObject(dc, old);
            DeleteObject(dib as _);
            DeleteDC(dc);
            DestroyWindow(wx_pane);
            DestroyWindow(qq_pane);
            DestroyWindow(host);
        }
    }

    #[test]
    fn qq_and_wechat_close_overlay_geometry() {
        assert_eq!(close_overlay_size_dip(Kind::WeChat), (44, 40));
        assert_eq!(close_overlay_size_dip(Kind::Qq), (34, 38));
        // QQ 最大化按钮右缘在 1168 - 40 = 1128 (距右 40 DIP)，34 DIP 宽度不遮挡最大化按钮。
        assert!(close_overlay_size_dip(Kind::Qq).0 < 40);
    }

    #[test]
    fn wechat_ocr_row_parser_handles_cjk_timestamps_and_split_lines() {
        // 1) 同行 CJK 分词 + 全角冒号时间戳剥离 + 第二行摘要
        let lines = vec![
            vec![
                ("谢".into(), 12.0, 20.0),
                ("雨".into(), 36.0, 20.0),
                ("菲".into(), 60.0, 20.0),
                ("昨".into(), 260.0, 18.0),
                ("天".into(), 280.0, 18.0),
                ("23".into(), 304.0, 24.0),
                ("：".into(), 328.0, 10.0),
                ("34".into(), 338.0, 24.0),
            ],
            vec![
                ("[".into(), 12.0, 8.0),
                ("链".into(), 22.0, 18.0),
                ("接".into(), 40.0, 18.0),
                ("]".into(), 58.0, 8.0),
                ("夺".into(), 68.0, 18.0),
                ("冠".into(), 86.0, 18.0),
            ],
        ];
        assert_eq!(
            parse_wechat_ocr_row(&lines, 380.0),
            Some(UnreadPreview {
                sender: "谢雨菲".into(),
                snippet: "[链接] 夺冠".into(),
            })
        );

        // 2) 中英混排 + 拆成独立 OcrLine 的右侧时间戳经 Y 聚类后合并至顶行
        let clustered = cluster_ocr_words_into_lines(
            vec![
                ("小".into(), 12.0, 20.0, 20.0, 24.0),
                ("林".into(), 34.0, 20.0, 20.0, 24.0),
                ("Lin".into(), 56.0, 21.0, 32.0, 22.0),
                ("13".into(), 300.0, 22.0, 24.0, 20.0),
                ("：".into(), 324.0, 24.0, 10.0, 18.0),
                ("38".into(), 334.0, 22.0, 24.0, 20.0),
                ("hello".into(), 12.0, 66.0, 48.0, 20.0),
                ("world".into(), 68.0, 66.0, 48.0, 20.0),
            ],
            120.0,
        );
        assert_eq!(
            parse_wechat_ocr_row(&clustered, 380.0),
            Some(UnreadPreview {
                sender: "小林Lin".into(),
                snippet: "hello world".into(),
            })
        );

        // 3) 仅时间戳或空行应返回 None
        let only_ts = vec![vec![("星期三".into(), 260.0, 60.0)]];
        assert_eq!(parse_wechat_ocr_row(&only_ts, 380.0), None);
        assert_eq!(parse_wechat_ocr_row(&[], 380.0), None);

        // 4) 星期前缀 4 位 HHMM 时间戳剥离
        let day_hhmm = vec![vec![
            ("tetetetetoteto".into(), 12.0, 120.0),
            ("昨".into(), 260.0, 18.0),
            ("天".into(), 278.0, 18.0),
            ("1150".into(), 300.0, 48.0),
        ]];
        assert_eq!(
            parse_wechat_ocr_row(&day_hhmm, 380.0),
            Some(UnreadPreview {
                sender: "tetetetetoteto".into(),
                snippet: String::new(),
            })
        );
    }

    #[test]
    fn preprocess_row_for_ocr_normalizes_light_dark_and_selected_green() {
        for (bg, fg) in [
            (0x00F7_F7F7u32, 0x0019_1919u32), // 浅色
            (0x0019_1919u32, 0x00E6_E6E6u32), // 深色
            (0x0007_C160u32, 0x00FF_FFFFu32), // 微信绿选中态
        ] {
            let (w, h) = (20usize, 12usize);
            let mut img = vec![bg; w * h];
            // 中央放置 2×2 高对比文字笔画，避免 1×1 孤立像素经双线性 2× 放大被背景过度冲淡
            for gy in 6..=7 {
                for gx in 6..=7 {
                    img[gy * w + gx] = fg;
                }
            }
            let (bgra, uw, uh) = preprocess_row_for_ocr(&img, w, h, 2);
            assert_eq!((uw, uh), (40, 24));
            assert_eq!(bgra.len(), 40 * 24 * 4);
            // 角落背景映射为白色，笔画中心映射为深色
            let corner_luma = bgra[0];
            let glyph_idx = ((13 * uw) + 13) * 4;
            let glyph_luma = bgra[glyph_idx];
            assert!(corner_luma >= 250, "bg={bg:#x} corner={corner_luma}");
            assert!(glyph_luma <= 40, "bg={bg:#x} glyph={glyph_luma}");
        }
    }
}

#[test]
fn qq_curtain_covers_the_pane_and_protruding_top_level_window() {
    let pane = RECT {
        left: -100,
        top: 20,
        right: 200,
        bottom: 500,
    };
    let top = RECT {
        left: -104,
        top: 21,
        right: 204,
        bottom: 504,
    };
    let cover = curtain_cover_rect(pane, top);
    assert_eq!(
        (cover.left, cover.top, cover.right, cover.bottom),
        (-104, 20, 204, 504)
    );
}

#[test]
fn qq_deactivate_preserves_existing_tsf_dirty_state() {
    let mut c = super::test_client(1);
    c.kind = Kind::Qq;
    c.embedded = Some(Embedded {
        pane: null_mut(),
        surface: null_mut(),
        overlay: null_mut(),
        edge_overlay: null_mut(),
        parked: false,
        hidden_by_close: false,
        last_badge_sample: None,
        gpu_child_missing_since: None,
        attached_at: 0,
        orig_parent: null_mut(),
        was_visible: true,
        placement: WINDOWPLACEMENT::default(),
        style: 0,
        exstyle: 0,
        last_screen_pos: Cell::new(None),
        post_attach_sync: Cell::new(PostAttachSync::None),
        qq_tsf_dirty: Cell::new(false),
    });
    unsafe {
        c.deactivate();
    }
    assert!(!c.qq_tsf_dirty());
    c.embedded.as_ref().unwrap().qq_tsf_dirty.set(true);
    unsafe {
        c.deactivate();
    }
    assert!(c.qq_tsf_dirty());
}
