use super::*;
use std::sync::Mutex;

static PANE_DARK: AtomicBool = AtomicBool::new(false);
static PANE_GLASS: AtomicBool = AtomicBool::new(false);
static PANE_MODAL_OPEN: AtomicBool = AtomicBool::new(false);
static PANE_CLIENT_DRAG: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Copy)]
pub(super) struct SynthClick {
    pane: usize,
    x: i32,
    y: i32,
    cancel_gen: u64,
    expire_ms: u64,
}

pub(super) static SYNTH_CLICK: Mutex<Option<SynthClick>> = Mutex::new(None);
pub(super) const SYNTH_CLICK_TTL_MS: u64 = 80;

unsafe fn primary_mouse_down() -> bool {
    let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
        VK_RBUTTON
    } else {
        VK_LBUTTON
    };
    GetAsyncKeyState(button as i32) < 0
}

pub(super) fn record_synth_click_at(pane: usize, x: i32, y: i32, cancel_gen: u64, now_ms: u64) {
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

pub(super) fn clear_synth_click(pane: usize, x: i32, y: i32, cancel_gen: u64) {
    if let Ok(mut slot) = SYNTH_CLICK.lock() {
        if slot.is_some_and(|s| s.pane == pane && s.x == x && s.y == y && s.cancel_gen == cancel_gen)
        {
            *slot = None;
        }
    }
}

pub(super) fn take_matching_synth_click_at(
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

pub(super) fn should_focus_on_pane_click(
    modal_open: bool,
    client_drag: bool,
    cur_equals_child: bool,
    cur_is_descendant: bool,
) -> bool {
    !modal_open && !client_drag && !cur_equals_child && !cur_is_descendant
}

pub fn set_pane_theme(dark: bool) {
    PANE_DARK.store(dark, Ordering::Relaxed);
}

pub fn set_pane_glass(enabled: bool) {
    PANE_GLASS.store(enabled, Ordering::Relaxed);
}

pub(super) const PANE_KIND_WECHAT: isize = 1;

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

// 微信 4.2.x 客户区右上角关闭按钮实测几何（96 DPI，贴右边界与顶边）。
const WECHAT_CLOSE_BTN_W_DIP: i32 = 44;
const WECHAT_CLOSE_BTN_H_DIP: i32 = 40;

pub(super) fn close_overlay_size_dip(kind: Kind) -> (i32, i32) {
    match kind {
        Kind::WeChat => (WECHAT_CLOSE_BTN_W_DIP, WECHAT_CLOSE_BTN_H_DIP),
        Kind::Qq | Kind::WeCom => (30, 24),
    }
}

const OVERLAY_CLASS: *const u16 = w!("OneChat.CloseOverlay");
const OVERLAY_HOST_PROP: *const u16 = w!("OneChat.CloseOverlayHost");
const OVERLAY_LAYERED_PROP: *const u16 = w!("OneChat.CloseOverlayLayered");
const EDGE_OVERLAY_CLASS: *const u16 = w!("OneChat.EdgeOverlay");
pub(super) const EDGE_BORDER_DIP: i32 = 6;
const EDGE_CORNER_DIP: i32 = 12;

// 嵌入区铺满宿主客户区，命中宿主窗口的边缘缩放热区。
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
    if ScreenToClient(host, &mut pt) == 0 {
        return None;
    }
    let cr = ui::rect(host);
    let dpi = GetDpiForWindow(host).max(96) as i32;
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

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct CloseOverlayState {
    hover: bool,
    pressed: bool,
}

impl CloseOverlayState {
    fn alpha(&self) -> u8 {
        if self.hover || self.pressed {
            255
        } else {
            1
        }
    }

    fn bg_rgb(&self) -> Option<u32> {
        if self.pressed {
            Some(0xB22417)
        } else if self.hover {
            Some(0xC42B1C)
        } else {
            None
        }
    }
}

unsafe fn sync_close_overlay_visual(w: HWND, st: CloseOverlayState) {
    if !GetPropW(w, OVERLAY_LAYERED_PROP).is_null() {
        SetLayeredWindowAttributes(w, 0, st.alpha(), LWA_ALPHA);
    }
    InvalidateRect(w, null(), 0);
    UpdateWindow(w);
}

unsafe fn paint_close_overlay_active(w: HWND, dc: HDC, bg_rgb: u32) {
    let mut r = RECT::default();
    GetClientRect(w, &mut r);
    let bg = CreateSolidBrush(ui::colorref(bg_rgb));
    FillRect(dc, &r, bg);
    DeleteObject(bg as _);
    let dpi = GetDpiForWindow(w).max(96) as i32;
    let d = ui::scale(5, dpi).max(4);
    let pen_w = (dpi / 96).max(1);
    let pen = CreatePen(PS_SOLID, pen_w, ui::colorref(0xFFFFFF));
    let old = SelectObject(dc, pen as _);
    let cx = (r.left + r.right) / 2;
    let cy = (r.top + r.bottom) / 2;
    MoveToEx(dc, cx - d, cy - d, null_mut());
    LineTo(dc, cx + d + 1, cy + d + 1);
    MoveToEx(dc, cx + d, cy - d, null_mut());
    LineTo(dc, cx - d - 1, cy + d + 1);
    SelectObject(dc, old);
    DeleteObject(pen as _);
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

unsafe fn cursor_in_client(w: HWND) -> bool {
    let mut pt = POINT::default();
    let mut cr = RECT::default();
    GetCursorPos(&mut pt) != 0
        && ScreenToClient(w, &mut pt) != 0
        && GetClientRect(w, &mut cr) != 0
        && PtInRect(&cr, pt) != 0
}

unsafe extern "system" fn close_overlay_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut CloseOverlayState;
    match m {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            if let Some(bg_rgb) = (!ptr.is_null()).then(|| (*ptr).bg_rgb()).flatten() {
                paint_close_overlay_active(w, dc, bg_rgb);
            } else if GetPropW(w, OVERLAY_LAYERED_PROP).is_null() {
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
        WM_NCMOUSEMOVE => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.hover || st.pressed {
                    st.hover = false;
                    st.pressed = false;
                    sync_close_overlay_visual(w, *st);
                }
            }
            DefWindowProcW(w, m, wp, lp)
        }
        WM_NCLBUTTONDOWN => {
            if let Some(res) = edge_overlay_nclbuttondown(w, wp, lp) {
                return res;
            }
            DefWindowProcW(w, m, wp, lp)
        }
        WM_MOUSEMOVE => {
            let mut ev = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: w,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut ev);
            if !ptr.is_null() {
                let st = &mut *ptr;
                if !st.hover {
                    st.hover = true;
                    sync_close_overlay_visual(w, *st);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.hover || st.pressed {
                    st.hover = false;
                    st.pressed = false;
                    sync_close_overlay_visual(w, *st);
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.hover = true;
                st.pressed = true;
                SetCapture(w);
                sync_close_overlay_visual(w, *st);
            }
            0
        }
        WM_LBUTTONUP => {
            let mut inside = false;
            if GetCapture() == w {
                ReleaseCapture();
            }
            let mut cr = RECT::default();
            let pt = POINT {
                x: (lp & 0xffff) as i16 as i32,
                y: ((lp >> 16) & 0xffff) as i16 as i32,
            };
            if GetClientRect(w, &mut cr) != 0 && PtInRect(&cr, pt) != 0 {
                inside = true;
            }
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.hover = false;
                st.pressed = false;
                sync_close_overlay_visual(w, *st);
            }
            if inside {
                // 命中微信自带 × 区域：仅通知宿主自身收至 OneChat 托盘，绝不把点击透传给微信。
                let host = GetPropW(w, OVERLAY_HOST_PROP) as HWND;
                if !host.is_null() && IsWindow(host) != 0 {
                    PostMessageW(host, WM_CLOSE, 0, 0);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let next_hover = cursor_in_client(w);
                if st.pressed || st.hover != next_hover {
                    st.pressed = false;
                    st.hover = next_hover;
                    sync_close_overlay_visual(w, *st);
                }
            }
            0
        }
        WM_NCDESTROY => {
            if !ptr.is_null() {
                SetWindowLongPtrW(w, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            0
        }
        WM_LBUTTONDBLCLK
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

pub(super) unsafe fn create_edge_overlay(pane: HWND) -> HWND {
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

pub(super) unsafe fn create_close_overlay(pane: HWND, host: HWND) -> HWND {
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
    let state = Box::into_raw(Box::new(CloseOverlayState::default()));
    SetWindowLongPtrW(overlay, GWLP_USERDATA, state as isize);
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

pub(super) unsafe fn find_close_overlay(pane: HWND) -> HWND {
    find_child_class(pane, "OneChat.CloseOverlay")
}

pub(super) unsafe fn find_edge_overlay(pane: HWND) -> HWND {
    find_child_class(pane, "OneChat.EdgeOverlay")
}

// 取 pane 下真正的客户端子窗（跳过关闭覆盖窗），供点击聚焦判断使用。
pub(super) unsafe fn pane_client_child(pane: HWND) -> HWND {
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

pub(super) unsafe fn ensure_pane_class() -> *const u16 {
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
            let plain_pane = mk_pane(0);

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

            // 1) 玻璃宿主开启 + 浅色：微信 pane 刷纯黑(玻璃透明)，普通 pane 保持浅色实体刷
            set_pane_glass(true);
            set_pane_theme(false);
            fill_pane_bg(wx_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0x000000);
            fill_pane_bg(plain_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0xFAFAFA);

            // 2) 玻璃宿主开启 + 深色：微信仍刷纯黑，普通 pane 保持深色实体刷
            set_pane_theme(true);
            fill_pane_bg(wx_pane, dc, &rc);
            assert_eq!(sample_rgb(), 0x000000);
            fill_pane_bg(plain_pane, dc, &rc);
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
            DestroyWindow(plain_pane);
            DestroyWindow(host);
        }
    }

    #[test]
    fn wechat_close_overlay_geometry_and_states() {
        assert_eq!(close_overlay_size_dip(Kind::WeChat), (44, 40));
        let idle = CloseOverlayState::default();
        assert_eq!(idle.alpha(), 1);
        assert_eq!(idle.bg_rgb(), None);
        let hovered = CloseOverlayState {
            hover: true,
            pressed: false,
        };
        assert_eq!(hovered.alpha(), 255);
        assert_eq!(hovered.bg_rgb(), Some(0xC42B1C));
        let pressed = CloseOverlayState {
            hover: true,
            pressed: true,
        };
        assert_eq!(pressed.alpha(), 255);
        assert_eq!(pressed.bg_rgb(), Some(0xB22417));
    }
}
