mod edit_account;
mod tray_popup;

use super::*;
use super::canvas::F_BADGE;
pub use edit_account::{show_edit_account, validate_note, EditResult};
pub use tray_popup::{
    compute_tray_popup_pos, point_in_keepalive_zone, KeepAliveAction, PopupKeepAlive,
    TrayUnreadPopup,
};

// =========================================================================
// 统一模态遮罩：覆盖主窗，随弹窗创建/销毁；嵌套弹窗复用外层遮罩不叠加。
// =========================================================================
thread_local! {
    static ACTIVE_SCRIM: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn active_scrim_hwnd() -> HWND {
    ACTIVE_SCRIM.with(|c| c.get() as HWND)
}

fn scrim_alpha(dark: bool) -> u8 {
    if dark { 0x7A } else { 0x47 }
}

struct ScrimState {
    dlg: HWND,
    pressed: bool,
}

pub(crate) struct Scrim {
    hwnd: HWND,
    state: Option<Box<ScrimState>>,
}

unsafe extern "system" fn scrim_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut ScrimState;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
        WM_LBUTTONDOWN => {
            st.pressed = true;
            SetCapture(w);
            return 0;
        }
        WM_LBUTTONUP => {
            if st.pressed {
                st.pressed = false;
                ReleaseCapture();
                let mut cr = RECT::default();
                GetClientRect(w, &mut cr);
                let pt = POINT {
                    x: (lp & 0xffff) as i16 as i32,
                    y: ((lp >> 16) & 0xffff) as i16 as i32,
                };
                if PtInRect(&cr, pt) != 0
                    && !st.dlg.is_null()
                    && IsWindow(st.dlg) != 0
                    && IsWindowEnabled(st.dlg) != 0
                {
                    PostMessageW(st.dlg, WM_CLOSE, 0, 0);
                }
            }
            return 0;
        }
        WM_CAPTURECHANGED => {
            st.pressed = false;
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

impl Scrim {
    pub(crate) fn none() -> Self {
        Self {
            hwnd: null_mut(),
            state: None,
        }
    }

    pub(crate) unsafe fn create(host: HWND, dlg: HWND, dark: bool) -> Self {
        // 嵌套弹窗（如设置里的确认框）复用外层遮罩，绝不叠第二层。
        if ACTIVE_SCRIM.with(|c| c.get()) != 0 {
            return Self::none();
        }
        let module = GetModuleHandleW(null());
        let cls = w!("OneChat.Scrim");
        let wc = WNDCLASSW {
            hInstance: module,
            lpfnWndProc: Some(scrim_proc),
            lpszClassName: cls,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let mut r = host_stage_rect(host);
        let zoomed = is_host_stage_maximized(host);
        if zoomed {
            // 最大化时改用显示器工作区，避免溢出副屏/任务栏。
            let mon = MonitorFromWindow(host, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !mon.is_null() && GetMonitorInfoW(mon, &mut info) != 0 {
                r = info.rcWork;
            }
        }
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE,
            cls,
            w!(""),
            WS_POPUP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            host,
            null_mut(),
            module,
            null(),
        );
        if hwnd.is_null() {
            return Self::none();
        }
        SetLayeredWindowAttributes(hwnd, 0, scrim_alpha(dark), LWA_ALPHA);
        if !zoomed {
            apply_window_outline(hwnd, dark, None);
        }
        let mut state = Box::new(ScrimState {
            dlg,
            pressed: false,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut ScrimState) as isize);
        ACTIVE_SCRIM.with(|c| c.set(hwnd as usize));
        Self {
            hwnd,
            state: Some(state),
        }
    }

    pub(crate) unsafe fn show(&self) {
        if self.hwnd.is_null() {
            return;
        }
        SetWindowPos(
            self.hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        let owner = GetWindow(self.hwnd, GW_OWNER);
        if !owner.is_null() {
            PostMessageW(owner, SYNC_NATIVE_ZORDER, 0, 0);
        }
    }

    pub(crate) unsafe fn set_dark(&mut self, dark: bool) {
        if !self.hwnd.is_null() {
            SetLayeredWindowAttributes(self.hwnd, 0, scrim_alpha(dark), LWA_ALPHA);
        }
    }
}

impl Drop for Scrim {
    fn drop(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
        self.state = None;
        ACTIVE_SCRIM.with(|c| c.set(0));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PopoverIcon {
    None,
    Switch,
    Edit,
    Pin,
    Locate,
    Detach,
    Dock,
    Restore,
    Settings,
    ThemeSystem,
    ThemeLight,
    ThemeDark,
    Exit,
}

pub enum PopoverRow {
    Header(&'static str),
    Identity {
        title: String,
        subtitle: String,
    },
    Divider,
    Action {
        id: usize,
        label: &'static str,
        icon: PopoverIcon,
        checked: bool,
        toggle: Option<bool>,
        danger: bool,
    },
    UnreadAccount {
        id: usize,
        kind: Kind,
        label: String,
        badge: String,
    },
}

impl PopoverRow {
    fn height(&self) -> f32 {
        match self {
            Self::Header(_) => 26.0,
            Self::Identity { .. } => 56.0,
            Self::Divider => 9.0,
            Self::Action { .. } | Self::UnreadAccount { .. } => 36.0,
        }
    }
    fn action_id(&self) -> Option<usize> {
        match self {
            Self::Action { id, .. } | Self::UnreadAccount { id, .. } => Some(*id),
            _ => None,
        }
    }
}

struct PopoverState {
    rows: Vec<PopoverRow>,
    dark: bool,
    hover: Option<usize>,
    result: Option<usize>,
    done: bool,
    canvas: Canvas,
}

fn popover_hit(rows: &[PopoverRow], dip_y: f32) -> Option<usize> {
    let mut y = 6.0;
    for (i, row) in rows.iter().enumerate() {
        let h = row.height();
        if dip_y >= y && dip_y < y + h {
            return row.action_id().map(|_| i);
        }
        y += h;
    }
    None
}

unsafe fn paint_popover(w: HWND, dc: HDC, st: &mut PopoverState) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let scale_dip = 96.0 / dpi as f32;
    let cw = r.right as f32 * scale_dip;
    let p = palette(st.dark);
    st.canvas.clear(p.paper);
    let mut y = 6.0;
    for (i, row) in st.rows.iter().enumerate() {
        let h = row.height();
        match row {
            PopoverRow::Header(title) => {
                st.canvas.text(title, [12.0, y + 2.0, cw - 24.0, h - 2.0], F_SUB, p.minor);
            }
            PopoverRow::Identity { title, subtitle } => {
                st.canvas.text(title, [12.0, y + 7.0, cw - 24.0, 22.0], F_ACC, p.ink);
                st.canvas.text(subtitle, [12.0, y + 29.0, cw - 24.0, 18.0], F_SUB, p.minor);
                st.canvas.fill([12.0, y + h - 1.0, cw - 24.0, 1.0], 0.0, p.divider);
            }
            PopoverRow::Divider => {
                st.canvas.fill([12.0, y + 4.0, cw - 24.0, 1.0], 0.0, p.divider);
            }
            PopoverRow::Action {
                label,
                icon,
                checked,
                toggle,
                danger,
                ..
            } => {
                let hovered = st.hover == Some(i);
                if hovered {
                    st.canvas.fill([6.0, y + 1.0, cw - 12.0, h - 2.0], 10.0, p.hover);
                }
                let text_rgb = if *danger {
                    p.danger
                } else if *checked {
                    p.accent
                } else {
                    p.ink
                };
                let text_x = if *icon != PopoverIcon::None {
                    st.canvas.draw_menu_icon(*icon, 20.5, y + h / 2.0, text_rgb);
                    41.0 // 左边 12 + 图标 17 + 间距 12
                } else {
                    14.0
                };
                let right_pad = if toggle.is_some() { 56.0 } else { 14.0 };
                st.canvas.text(
                    label,
                    [text_x, y, (cw - text_x - right_pad).max(0.0), h],
                    F_MENU,
                    text_rgb,
                );
                if let Some(on) = *toggle {
                    let (tw, th) = (36.0, 20.0);
                    let tx = cw - 14.0 - tw;
                    let ty = y + (h - th) / 2.0;
                    st.canvas.fill([tx, ty, tw, th], th / 2.0, if on { p.accent } else { p.minor });
                    let knob_x = if on { tx + tw - 10.0 } else { tx + 10.0 };
                    st.canvas.dot(knob_x, ty + th / 2.0, 7.0, if on { p.on_accent } else { p.paper });
                } else if *checked {
                    st.canvas.dot(cw - 18.0, y + h / 2.0, 3.5, p.accent);
                }
            }
            PopoverRow::UnreadAccount {
                kind,
                label,
                badge,
                ..
            } => {
                let hovered = st.hover == Some(i);
                if hovered {
                    st.canvas.fill([6.0, y + 1.0, cw - 12.0, h - 2.0], 10.0, p.hover);
                }
                st.canvas
                    .draw_platform_badge(13.0, y + (h - 16.0) / 2.0, 16.0, *kind);
                let bw = (st.canvas.measure_text(badge, F_BADGE) + 12.0).clamp(20.0, 62.0);
                let bh = 18.0;
                let bx = cw - 12.0 - bw;
                let by = y + (h - bh) / 2.0;
                st.canvas.fill([bx, by, bw, bh], bh / 2.0, p.badge);
                st.canvas.text(badge, [bx, by, bw, bh], F_BADGE, 0xFFFFFF);
                let text_x = 37.0;
                let text_w = (bx - text_x - 8.0).max(0.0);
                st.canvas.text(label, [text_x, y, text_w, h], F_MENU, p.ink);
            }
        }
        y += h;
    }
    st.canvas.finish(w);
}

unsafe extern "system" fn popover_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut PopoverState;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_popover(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_popover(w, wp as HDC, st);
            return 0;
        }
        WM_MOUSEMOVE => {
            let mut ev = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: w,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut ev);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let py = ((lp >> 16) as i16 as f32) * 96.0 / dpi;
            let hit = popover_hit(&st.rows, py);
            if st.hover != hit {
                st.hover = hit;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            if st.hover.take().is_some() {
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let py = ((lp >> 16) as i16 as f32) * 96.0 / dpi;
            if let Some(idx) = popover_hit(&st.rows, py) {
                st.result = st.rows[idx].action_id();
            }
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_KEYDOWN => {
            let key = wp as u16;
            if key == VK_ESCAPE {
                st.done = true;
                PostMessageW(w, WM_NULL, 0, 0);
                return 0;
            }
            if key == VK_RETURN || key == VK_SPACE {
                if let Some(idx) = st.hover {
                    st.result = st.rows[idx].action_id();
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                return 0;
            }
            if key == VK_UP || key == VK_DOWN {
                let actions: Vec<usize> = st
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, r)| r.action_id().map(|_| i))
                    .collect();
                if !actions.is_empty() {
                    let next = match st.hover.and_then(|h| actions.iter().position(|&a| a == h)) {
                        Some(pos) if key == VK_DOWN => actions[(pos + 1) % actions.len()],
                        Some(pos) => actions[(pos + actions.len() - 1) % actions.len()],
                        None if key == VK_DOWN => actions[0],
                        None => *actions.last().unwrap(),
                    };
                    st.hover = Some(next);
                    InvalidateRect(w, null(), 0);
                }
                return 0;
            }
        }
        WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        _ => (),
    }
    DefWindowProcW(w, m, wp, lp)
}

fn compute_popover_y(
    anchor_top: i32,
    anchor_bottom: i32,
    pop_h: i32,
    gap_below: i32,
    gap_above: i32,
    work_top: i32,
    work_bottom: i32,
) -> i32 {
    let below_y = anchor_bottom + gap_below;
    let above_y = anchor_top - pop_h - gap_above;
    if below_y + pop_h > work_bottom && above_y >= work_top {
        above_y
    } else {
        below_y
    }
}

#[test]
fn popover_y_prefers_below_top_bar_and_flips_near_bottom() {
    assert_eq!(compute_popover_y(200, 240, 150, 4, 8, 0, 800), 244);
    assert_eq!(compute_popover_y(720, 760, 150, 4, 8, 0, 800), 562);
    assert_eq!(compute_popover_y(20, 60, 150, 4, 8, 0, 100), 64);
}

pub unsafe fn show_popover_sized(
    host: HWND,
    dark: bool,
    title: &str,
    rows: Vec<PopoverRow>,
    anchor: Option<RECT>,
    dip_width: i32,
    side_anchor: bool,
) -> Option<usize> {
    let Ok(canvas) = Canvas::new() else {
        return None;
    };
    let module = GetModuleHandleW(null());
    let cls = w!("OneChat.Popover");
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(popover_proc),
        lpszClassName: cls,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForWindow(host).max(96) as i32;
    let mut actual_dip_w = dip_width as f32;
    for row in &rows {
        match row {
            PopoverRow::Action { label, icon, toggle, .. } => {
                let extra = if *icon != PopoverIcon::None { 56.0 } else { 30.0 }
                    + if toggle.is_some() { 48.0 } else { 0.0 };
                actual_dip_w = actual_dip_w.max(canvas.measure_text(label, F_MENU) + extra);
            }
            PopoverRow::UnreadAccount { label, badge, .. } => {
                let bw = (canvas.measure_text(badge, F_BADGE) + 12.0).clamp(20.0, 62.0);
                let need = (37.0 + canvas.measure_text(label, F_MENU) + 12.0 + bw + 14.0).min(320.0);
                actual_dip_w = actual_dip_w.max(need);
            }
            _ => {}
        }
    }
    let total_dip_h: f32 = 12.0 + rows.iter().map(PopoverRow::height).sum::<f32>();
    let pw = scale(actual_dip_w.ceil() as i32, dpi);
    let ph = scale(total_dip_h.ceil() as i32, dpi);
    let (raw_x, raw_y, ref_pt) = if let Some(br) = anchor {
        let gap = scale(8, dpi);
        if side_anchor {
            (br.right + gap, br.top, POINT { x: br.right, y: br.top })
        } else {
            let mon = MonitorFromRect(&br, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let work = if GetMonitorInfoW(mon, &mut info) != 0 {
                info.rcWork
            } else {
                RECT {
                    left: i32::MIN / 2,
                    top: i32::MIN / 2,
                    right: i32::MAX / 2,
                    bottom: i32::MAX / 2,
                }
            };
            let y = compute_popover_y(br.top, br.bottom, ph, scale(4, dpi), gap, work.top, work.bottom);
            (br.left, y, POINT { x: br.left, y: br.top })
        }
    } else {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        (pt.x, pt.y - ph, pt)
    };
    let (x, y) = clamp_to_monitor(raw_x, raw_y, pw, ph, ref_pt);
    let mut state = PopoverState {
        rows,
        dark,
        hover: None,
        result: None,
        done: false,
        canvas,
    };
    let pop = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cls,
        wide(title).as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        pw,
        ph,
        host,
        null_mut(),
        module,
        null(),
    );
    if pop.is_null() {
        return None;
    }
    SetWindowLongPtrW(pop, GWLP_USERDATA, (&mut state as *mut PopoverState) as isize);
    apply_rounded_window(pop, dark, palette(dark));
    ShowWindow(pop, SW_SHOW);
    PostMessageW(host, SYNC_NATIVE_ZORDER, 0, 0);
    SetForegroundWindow(pop);
    SetFocus(pop);
    let mut msg = MSG::default();
    while !state.done && IsWindow(pop) != 0 && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if IsWindow(pop) != 0 {
        SetWindowLongPtrW(pop, GWLP_USERDATA, 0);
        DestroyWindow(pop);
    }
    state.result
}

pub unsafe fn show_popover(
    host: HWND,
    dark: bool,
    title: &str,
    rows: Vec<PopoverRow>,
    anchor: Option<RECT>,
) -> Option<usize> {
    show_popover_sized(host, dark, title, rows, anchor, 224, false)
}

// 页签悬停或键盘聚焦时在下方显示完整名称与状态，不转移焦点。
struct HoverCardData {
    dark: bool,
    shown: bool,
    title: String,
    subtitle: String,
    canvas: Canvas,
}

unsafe fn paint_hover_card(w: HWND, dc: HDC, st: &mut HoverCardData) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if st.canvas.begin(dc, r, dpi) {
        let s = 96.0 / dpi as f32;
        let cw = r.right as f32 * s;
        let p = palette(st.dark);
        st.canvas.clear(p.paper);
        st.canvas.text(&st.title, [14.0, 10.0, (cw - 28.0).max(0.0), 22.0], F_ACC, p.ink);
        st.canvas.text(&st.subtitle, [14.0, 32.0, (cw - 28.0).max(0.0), 20.0], F_SUB, p.minor);
        st.canvas.finish(w);
    }
}

unsafe extern "system" fn hover_card_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut HoverCardData;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_NCHITTEST => return HTTRANSPARENT as isize,
        WM_WINDOWPOSCHANGING => {
            if !st.shown {
                let pos = &mut *(lp as *mut WINDOWPOS);
                pos.flags = (pos.flags & !SWP_SHOWWINDOW) | SWP_HIDEWINDOW;
            }
            return 0;
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_hover_card(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_hover_card(w, wp as HDC, st);
            return 0;
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(w, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub struct HoverCard {
    hwnd: HWND,
    shown_key: Option<(u64, bool)>,
}

impl HoverCard {
    pub fn new() -> Self {
        Self {
            hwnd: null_mut(),
            shown_key: None,
        }
    }

    pub unsafe fn show(
        &mut self,
        host: HWND,
        dark: bool,
        account_id: u64,
        title: &str,
        subtitle: &str,
        anchor: RECT,
    ) {
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            let Ok(canvas) = Canvas::new() else { return };
            let module = GetModuleHandleW(null());
            let cls = w!("OneChat.HoverCard");
            let wc = WNDCLASSW {
                hInstance: module,
                lpfnWndProc: Some(hover_card_proc),
                lpszClassName: cls,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let data = Box::into_raw(Box::new(HoverCardData {
                dark,
                shown: true,
                title: title.to_owned(),
                subtitle: subtitle.to_owned(),
                canvas,
            }));
            let w = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                cls,
                w!("账号提示"),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                host,
                null_mut(),
                module,
                null(),
            );
            if w.is_null() {
                drop(Box::from_raw(data));
                return;
            }
            SetWindowLongPtrW(w, GWLP_USERDATA, data as isize);
            apply_rounded_window(w, dark, palette(dark));
            self.hwnd = w;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut HoverCardData;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        if st.dark != dark {
            st.dark = dark;
            apply_rounded_window(self.hwnd, dark, palette(dark));
        }
        let same = self.shown_key == Some((account_id, dark))
            && st.shown
            && st.title == title
            && st.subtitle == subtitle
            && IsWindowVisible(self.hwnd) != 0;
        if same {
            return;
        }
        st.shown = true;
        st.title = title.to_owned();
        st.subtitle = subtitle.to_owned();
        let dpi = GetDpiForWindow(host).max(96) as i32;
        let tw = st.canvas.measure_text(title, F_ACC);
        let sw = st.canvas.measure_text(subtitle, F_SUB);
        let dip_w = (tw.max(sw) + 32.0).clamp(132.0, 300.0);
        let pw = scale(dip_w.ceil() as i32, dpi);
        let ph = scale(62, dpi);
        let raw_x = anchor.left;
        let raw_y = anchor.bottom + scale(6, dpi);
        let (x, y) = clamp_to_monitor(raw_x, raw_y, pw, ph, POINT { x: anchor.right, y: anchor.top });
        SetWindowPos(
            self.hwnd,
            HWND_TOPMOST,
            x,
            y,
            pw,
            ph,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        InvalidateRect(self.hwnd, null(), 0);
        UpdateWindow(self.hwnd);
        self.shown_key = Some((account_id, dark));
    }

    pub unsafe fn hide(&mut self) {
        self.shown_key = None;
        if self.hwnd.is_null() {
            return;
        }
        if IsWindow(self.hwnd) == 0 {
            self.hwnd = null_mut();
            return;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut HoverCardData;
        if !ptr.is_null() {
            (*ptr).shown = false;
        }
        if IsWindowVisible(self.hwnd) != 0 {
            ShowWindow(self.hwnd, SW_HIDE);
        } else {
            // 与 ToastWindow 一致：宿主最小化置位 WFHIDDENPOPUP 时销毁句柄，防止还原后残留复活。
            DestroyWindow(self.hwnd);
            self.hwnd = null_mut();
        }
    }
}

impl Drop for HoverCard {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

// 独立无焦点底部提示条（即使右侧嵌入了微信/QQ 也能浮在上方可见，绝不夺焦点）。
struct ToastData {
    dark: bool,
    shown: bool,
    text: String,
    canvas: Canvas,
}

unsafe fn paint_toast(w: HWND, dc: HDC, st: &mut ToastData) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if st.canvas.begin(dc, r, dpi) {
        let s = 96.0 / dpi as f32;
        let (cw, ch) = (r.right as f32 * s, r.bottom as f32 * s);
        let p = palette(st.dark);
        st.canvas.clear(p.ink);
        st.canvas.text(&st.text, [16.0, 0.0, (cw - 32.0).max(0.0), ch], F_BTN, p.paper);
        st.canvas.finish(w);
    }
}

unsafe extern "system" fn toast_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut ToastData;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_NCHITTEST => return HTTRANSPARENT as isize,
        WM_WINDOWPOSCHANGING => {
            if !st.shown {
                let pos = &mut *(lp as *mut WINDOWPOS);
                pos.flags = (pos.flags & !SWP_SHOWWINDOW) | SWP_HIDEWINDOW;
            }
            return 0;
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_toast(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_toast(w, wp as HDC, st);
            return 0;
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(w, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub struct ToastWindow {
    hwnd: HWND,
}

impl ToastWindow {
    pub fn new() -> Self {
        Self { hwnd: null_mut() }
    }
    pub unsafe fn show(&mut self, host: HWND, dark: bool, text: &str) {
        if IsWindowVisible(host) == 0 || IsIconic(host) != 0 {
            self.hide();
            return;
        }
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            let Ok(canvas) = Canvas::new() else { return };
            let module = GetModuleHandleW(null());
            let cls = w!("OneChat.Toast");
            let wc = WNDCLASSW {
                hInstance: module,
                lpfnWndProc: Some(toast_proc),
                lpszClassName: cls,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let data = Box::into_raw(Box::new(ToastData {
                dark,
                shown: true,
                text: text.to_owned(),
                canvas,
            }));
            let w = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                cls,
                w!("提示"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                host,
                null_mut(),
                module,
                null(),
            );
            if w.is_null() {
                drop(Box::from_raw(data));
                return;
            }
            SetWindowLongPtrW(w, GWLP_USERDATA, data as isize);
            apply_rounded_window(w, dark, palette(dark));
            self.hwnd = w;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut ToastData;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        st.dark = dark;
        st.shown = true;
        st.text = text.to_owned();
        apply_rounded_window(self.hwnd, dark, palette(dark));
        let dpi = GetDpiForWindow(host).max(96) as i32;
        let tw = (st.canvas.measure_text(text, F_BTN) + 40.0).clamp(160.0, 520.0);
        let pw = scale(tw.ceil() as i32, dpi);
        let ph = scale(40, dpi);
        let hr = host_stage_rect(host);
        let raw_x = (hr.left + hr.right - pw) / 2;
        let raw_y = hr.bottom - ph - scale(28, dpi);
        let (x, y) = clamp_to_monitor(raw_x, raw_y, pw, ph, POINT { x: raw_x, y: raw_y });
        SetWindowPos(
            self.hwnd,
            HWND_TOPMOST,
            x,
            y,
            pw,
            ph,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        InvalidateRect(self.hwnd, null(), 0);
    }
    pub unsafe fn is_visible(&self) -> bool {
        !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 && IsWindowVisible(self.hwnd) != 0
    }
    pub unsafe fn hide(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        if IsWindow(self.hwnd) == 0 {
            self.hwnd = null_mut();
            return;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut ToastData;
        if !ptr.is_null() {
            (*ptr).shown = false;
        }
        if IsWindowVisible(self.hwnd) != 0 {
            ShowWindow(self.hwnd, SW_HIDE);
        } else {
            // 宿主最小化等场景会由内核给 owned popup 置位 WFHIDDENPOPUP 且清 WS_VISIBLE；
            // 此时 ShowWindow(SW_HIDE) 会早退不清除该标志，直接销毁句柄避免还原宿主后永久复活。
            DestroyWindow(self.hwnd);
            self.hwnd = null_mut();
        }
    }
}

impl Drop for ToastWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
    }
}
