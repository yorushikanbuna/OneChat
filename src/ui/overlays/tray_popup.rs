use super::*;

// 系统托盘悬停未读浮层（方案 C）：无焦点展示各未读账号，支持单击/双击直达会话与光标移入保活。
const TRAY_POPUP_TIMER: usize = 1;
const TRAY_POPUP_POLL_MS: u32 = 75;
const TRAY_POPUP_GRACE_MS: u64 = 220;
const TRAY_POPUP_HEADER_H: f32 = 34.0;
const TRAY_POPUP_ROW_H: f32 = 48.0;
const TRAY_POPUP_FOOTER_H: f32 = 24.0;
const TRAY_POPUP_PAD_Y: f32 = 6.0;
const TRAY_POPUP_MAX_ROWS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepAliveAction {
    Keep,
    Close,
}

#[derive(Clone, Copy, Debug)]
pub struct PopupKeepAlive {
    pub leave_since_ms: Option<u64>,
    pub grace_ms: u64,
}

impl PopupKeepAlive {
    pub fn new(grace_ms: u64) -> Self {
        Self {
            leave_since_ms: None,
            grace_ms,
        }
    }
    pub fn reset(&mut self) {
        self.leave_since_ms = None;
    }
    pub fn step(&mut self, inside: bool, now_ms: u64) -> KeepAliveAction {
        if inside {
            self.leave_since_ms = None;
            KeepAliveAction::Keep
        } else {
            let since = *self.leave_since_ms.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) >= self.grace_ms {
                KeepAliveAction::Close
            } else {
                KeepAliveAction::Keep
            }
        }
    }
}

fn pt_in_rect_i(r: RECT, pt: POINT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

// 光标位于「托盘图标矩形 ∪ 浮层矩形 ∪ 两者间窄桥接带」时保活，确保移向浮层时不因 8px 间隙秒关。
pub fn point_in_keepalive_zone(pt: POINT, icon: Option<RECT>, popup: RECT) -> bool {
    if pt_in_rect_i(popup, pt) {
        return true;
    }
    let Some(ir) = icon else {
        return false;
    };
    if pt_in_rect_i(ir, pt) {
        return true;
    }
    let v_gap = if popup.bottom <= ir.top {
        ir.top - popup.bottom
    } else if ir.bottom <= popup.top {
        popup.top - ir.bottom
    } else {
        0
    };
    if v_gap > 0 && v_gap <= 48 {
        let bridge = RECT {
            left: ir.left.min(popup.left),
            right: ir.right.max(popup.right),
            top: popup.bottom.min(ir.bottom),
            bottom: popup.top.max(ir.top),
        };
        if pt_in_rect_i(bridge, pt) {
            return true;
        }
    }
    let h_gap = if popup.right <= ir.left {
        ir.left - popup.right
    } else if ir.right <= popup.left {
        popup.left - ir.right
    } else {
        0
    };
    if h_gap > 0 && h_gap <= 48 {
        let bridge = RECT {
            left: popup.right.min(ir.right),
            right: popup.left.max(ir.left),
            top: ir.top.min(popup.top),
            bottom: ir.bottom.max(popup.bottom),
        };
        if pt_in_rect_i(bridge, pt) {
            return true;
        }
    }
    false
}

pub fn compute_tray_popup_pos(
    icon: RECT,
    popup_w: i32,
    popup_h: i32,
    gap: i32,
    work: RECT,
) -> (i32, i32) {
    let margin = 8;
    let cx = (icon.left + icon.right) / 2;
    let raw_x = cx - popup_w / 2;
    let above_y = icon.top - popup_h - gap;
    let below_y = icon.bottom + gap;
    let raw_y = if above_y >= work.top + margin {
        above_y
    } else if below_y + popup_h <= work.bottom - margin {
        below_y
    } else {
        above_y
    };
    let x = raw_x.clamp(
        work.left + margin,
        (work.right - popup_w - margin).max(work.left + margin),
    );
    let y = raw_y.clamp(
        work.top + margin,
        (work.bottom - popup_h - margin).max(work.top + margin),
    );
    (x, y)
}

fn tray_popup_hit(visible_rows: usize, dip_y: f32) -> Option<usize> {
    let start = TRAY_POPUP_HEADER_H + TRAY_POPUP_PAD_Y;
    if dip_y < start {
        return None;
    }
    let idx = ((dip_y - start) / TRAY_POPUP_ROW_H).floor() as usize;
    (idx < visible_rows).then_some(idx)
}

struct TrayPopupData {
    host: HWND,
    dark: bool,
    shown: bool,
    activated: bool,
    items: Vec<ItemView>,
    hover: Option<usize>,
    icon_rect: Option<RECT>,
    keepalive: crate::ui::PopupKeepAlive,
    canvas: Canvas,
}

unsafe fn paint_tray_popup(w: HWND, dc: HDC, st: &mut TrayPopupData) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let s = 96.0 / dpi as f32;
    let (cw, ch) = (r.right as f32 * s, r.bottom as f32 * s);
    let p = palette(st.dark);
    st.canvas.clear(p.paper);
    if p.high_contrast {
        st.canvas
            .stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 14.0, 1.5, p.divider);
    } else if !p.dark {
        st.canvas
            .stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 14.0, 1.0, p.divider);
    }

    let head_title = format!("未读消息 · {}", st.items.len());
    st.canvas
        .text(&head_title, [14.0, 4.0, (cw - 28.0).max(0.0), TRAY_POPUP_HEADER_H - 6.0], F_SUB, p.minor);
    st.canvas
        .fill([12.0, TRAY_POPUP_HEADER_H - 1.0, (cw - 24.0).max(0.0), 1.0], 0.0, p.divider);

    let visible_count = st.items.len().min(TRAY_POPUP_MAX_ROWS);
    let mut y = TRAY_POPUP_HEADER_H + TRAY_POPUP_PAD_Y;
    for i in 0..visible_count {
        let item = st.items[i].clone();
        if st.hover == Some(i) {
            st.canvas
                .fill([6.0, y + 1.0, (cw - 12.0).max(0.0), TRAY_POPUP_ROW_H - 2.0], 10.0, p.hover);
        }
        let avatar_box = [14.0, y + (TRAY_POPUP_ROW_H - 30.0) / 2.0, 30.0, 30.0];
        st.canvas.draw_item_avatar(&item, avatar_box, 30.0, 1.0);
        st.canvas
            .draw_platform_badge(avatar_box[0] + 18.0, avatar_box[1] + 18.0, 14.0, item.kind);

        let badge_label = desktop::format_unread_badge(item.count);
        let bw = (st.canvas.measure_text(&badge_label, F_BADGE) + 14.0).clamp(22.0, 66.0);
        let bh = 20.0;
        let bx = cw - 14.0 - bw;
        let by = y + (TRAY_POPUP_ROW_H - bh) / 2.0;
        st.canvas.fill([bx, by, bw, bh], bh / 2.0, p.badge);
        st.canvas
            .text(&badge_label, [bx, by, bw, bh], F_BADGE, 0xFFFFFF);

        let tx = 54.0;
        let tw = (bx - tx - 10.0).max(0.0);
        let sub_text = item
            .preview
            .as_ref()
            .map(|pv| pv.summary())
            .unwrap_or_else(|| item.kind.label().to_owned());
        st.canvas
            .text(&item.name, [tx, y + 6.0, tw, 20.0], F_MENU, p.ink);
        st.canvas
            .text(&sub_text, [tx, y + 25.0, tw, 17.0], F_SUB, p.minor);

        y += TRAY_POPUP_ROW_H;
    }

    if st.items.len() > visible_count {
        let more = format!("另有 {} 个未读账号", st.items.len() - visible_count);
        st.canvas
            .text(&more, [14.0, y, (cw - 28.0).max(0.0), TRAY_POPUP_FOOTER_H], F_SUB, p.minor);
    }

    st.canvas.finish(w);
}

unsafe fn hide_tray_popup_window(w: HWND, st: &mut TrayPopupData) {
    st.shown = false;
    st.hover = None;
    st.keepalive.reset();
    KillTimer(w, TRAY_POPUP_TIMER);
    if IsWindowVisible(w) != 0 {
        ShowWindow(w, SW_HIDE);
    }
}

unsafe fn activate_tray_popup_row(w: HWND, st: &mut TrayPopupData, lp: isize) {
    if st.activated || !st.shown {
        return;
    }
    let dpi = GetDpiForWindow(w).max(96) as f32;
    let py = ((lp >> 16) as i16 as f32) * 96.0 / dpi;
    let visible = st.items.len().min(TRAY_POPUP_MAX_ROWS);
    if let Some(idx) = tray_popup_hit(visible, py) {
        if let Some(item) = st.items.get(idx) {
            let client_id = item.id;
            st.activated = true;
            hide_tray_popup_window(w, st);
            desktop::post_open_account(st.host, client_id);
        }
    }
}

unsafe extern "system" fn tray_popup_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut TrayPopupData;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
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
            paint_tray_popup(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_tray_popup(w, wp as HDC, st);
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
            st.keepalive.reset();
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let py = ((lp >> 16) as i16 as f32) * 96.0 / dpi;
            let hit = tray_popup_hit(st.items.len().min(TRAY_POPUP_MAX_ROWS), py);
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
        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
            activate_tray_popup_row(w, st, lp);
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            hide_tray_popup_window(w, st);
            return 0;
        }
        WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {
            hide_tray_popup_window(w, st);
            return 0;
        }
        WM_TIMER if wp == TRAY_POPUP_TIMER => {
            if !st.shown || IsWindowVisible(w) == 0 {
                KillTimer(w, TRAY_POPUP_TIMER);
                return 0;
            }
            if GetAsyncKeyState(VK_ESCAPE as i32) < 0 {
                hide_tray_popup_window(w, st);
                return 0;
            }
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt) != 0 {
                let mut pr = RECT::default();
                GetWindowRect(w, &mut pr);
                let live_icon = desktop::tray_icon_rect(st.host).or(st.icon_rect);
                let inside = crate::ui::point_in_keepalive_zone(pt, live_icon, pr);
                let outside_click = !inside
                    && (GetAsyncKeyState(VK_LBUTTON as i32) < 0
                        || GetAsyncKeyState(VK_RBUTTON as i32) < 0);
                if outside_click
                    || st.keepalive.step(inside, GetTickCount64()) == crate::ui::KeepAliveAction::Close
                {
                    hide_tray_popup_window(w, st);
                }
            }
            return 0;
        }
        WM_NCDESTROY => {
            KillTimer(w, TRAY_POPUP_TIMER);
            SetWindowLongPtrW(w, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub struct TrayUnreadPopup {
    hwnd: HWND,
    last_anchor: Option<RECT>,
}

impl TrayUnreadPopup {
    pub fn new() -> Self {
        Self {
            hwnd: null_mut(),
            last_anchor: None,
        }
    }

    pub unsafe fn is_visible(&self) -> bool {
        !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 && IsWindowVisible(self.hwnd) != 0
    }

    unsafe fn layout_and_position(
        w: HWND,
        host: HWND,
        st: &mut TrayPopupData,
        anchor: RECT,
        show_window: bool,
    ) {
        let ref_pt = POINT {
            x: (anchor.left + anchor.right) / 2,
            y: (anchor.top + anchor.bottom) / 2,
        };
        let mon = MonitorFromPoint(ref_pt, MONITOR_DEFAULTTONEAREST);
        let mut dpi = GetDpiForWindow(host).max(96) as i32;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(mon, &mut info) != 0 {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            }
        };
        if !w.is_null() {
            let wd = GetDpiForWindow(w);
            if wd >= 96 {
                dpi = wd as i32;
            }
        }
        let visible = st.items.len().min(TRAY_POPUP_MAX_ROWS);
        let mut dip_w = 248.0f32;
        for item in st.items.iter().take(visible) {
            let badge = desktop::format_unread_badge(item.count);
            let bw = (st.canvas.measure_text(&badge, F_BADGE) + 14.0).clamp(22.0, 66.0);
            let name_w = st.canvas.measure_text(&item.name, F_MENU);
            let sub_w = item
                .preview
                .as_ref()
                .map(|pv| st.canvas.measure_text(&pv.summary(), F_SUB))
                .unwrap_or(0.0);
            let max_w = if item.preview.is_some() { 340.0 } else { 320.0 };
            dip_w = dip_w.max((54.0 + name_w.max(sub_w) + 14.0 + bw + 14.0).min(max_w));
        }
        let footer_h = if st.items.len() > visible {
            TRAY_POPUP_FOOTER_H
        } else {
            0.0
        };
        let dip_h = TRAY_POPUP_HEADER_H
            + TRAY_POPUP_PAD_Y * 2.0
            + visible as f32 * TRAY_POPUP_ROW_H
            + footer_h;
        let pw = scale(dip_w.ceil() as i32, dpi);
        let ph = scale(dip_h.ceil() as i32, dpi);
        let gap = scale(8, dpi);
        let (x, y) = crate::ui::compute_tray_popup_pos(anchor, pw, ph, gap, work);
        let (x, y) = clamp_to_monitor(x, y, pw, ph, ref_pt);
        let mut flags = SWP_NOACTIVATE;
        if show_window {
            flags |= SWP_SHOWWINDOW;
        }
        SetWindowPos(w, HWND_TOPMOST, x, y, pw, ph, flags);
        InvalidateRect(w, null(), 0);
        UpdateWindow(w);
    }

    pub unsafe fn show(
        &mut self,
        host: HWND,
        dark: bool,
        items: Vec<ItemView>,
        icon_rect: Option<RECT>,
        fallback_pt: Option<POINT>,
    ) -> bool {
        if items.is_empty() {
            self.hide();
            return false;
        }
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            let Ok(canvas) = Canvas::new() else {
                return false;
            };
            let module = GetModuleHandleW(null());
            let cls = w!("OneChat.TrayUnreadPopup");
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                hInstance: module,
                lpfnWndProc: Some(tray_popup_proc),
                lpszClassName: cls,
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let data = Box::into_raw(Box::new(TrayPopupData {
                host,
                dark,
                shown: true,
                activated: false,
                items: Vec::new(),
                hover: None,
                icon_rect,
                keepalive: PopupKeepAlive::new(TRAY_POPUP_GRACE_MS),
                canvas,
            }));
            // 无 owner 的独立 TOPMOST 工具浮层，宿主隐藏到托盘或最小化时不受 WFHIDDENPOPUP 影响。
            let w = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls,
                w!("未读消息"),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            if w.is_null() {
                drop(Box::from_raw(data));
                return false;
            }
            SetWindowLongPtrW(w, GWLP_USERDATA, data as isize);
            apply_rounded_window(w, dark, palette(dark));
            self.hwnd = w;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TrayPopupData;
        if ptr.is_null() {
            return false;
        }
        let st = &mut *ptr;
        if st.dark != dark {
            st.dark = dark;
            apply_rounded_window(self.hwnd, dark, palette(dark));
        }
        let anchor = icon_rect.unwrap_or_else(|| {
            let pt = fallback_pt.unwrap_or_else(|| {
                let mut cur = POINT::default();
                GetCursorPos(&mut cur);
                cur
            });
            RECT {
                left: pt.x - 16,
                top: pt.y - 16,
                right: pt.x + 16,
                bottom: pt.y + 16,
            }
        });
        st.items = items;
        st.shown = true;
        st.activated = false;
        st.hover = None;
        st.icon_rect = Some(anchor);
        st.keepalive.reset();
        self.last_anchor = Some(anchor);
        Self::layout_and_position(self.hwnd, host, st, anchor, true);
        SetTimer(self.hwnd, TRAY_POPUP_TIMER, TRAY_POPUP_POLL_MS, None);
        true
    }

    pub unsafe fn update_items(&mut self, host: HWND, dark: bool, items: Vec<ItemView>) {
        if !self.is_visible() {
            return;
        }
        if items.is_empty() {
            self.hide();
            return;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TrayPopupData;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        if st.dark != dark {
            st.dark = dark;
            apply_rounded_window(self.hwnd, dark, palette(dark));
        }
        st.items = items;
        if st.hover.is_some_and(|h| h >= st.items.len().min(TRAY_POPUP_MAX_ROWS)) {
            st.hover = None;
        }
        if let Some(anchor) = desktop::tray_icon_rect(host).or(self.last_anchor) {
            st.icon_rect = Some(anchor);
            self.last_anchor = Some(anchor);
            Self::layout_and_position(self.hwnd, host, st, anchor, false);
        } else {
            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    pub unsafe fn notify_popup_close(&mut self) {
        if self.is_visible() {
            // 不立刻秒关，交由短延迟保活定时器判定光标是否已移入浮层。
            SetTimer(self.hwnd, TRAY_POPUP_TIMER, TRAY_POPUP_POLL_MS, None);
        }
    }

    pub unsafe fn hide(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        if IsWindow(self.hwnd) == 0 {
            self.hwnd = null_mut();
            return;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TrayPopupData;
        if !ptr.is_null() {
            hide_tray_popup_window(self.hwnd, &mut *ptr);
        } else {
            KillTimer(self.hwnd, TRAY_POPUP_TIMER);
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for TrayUnreadPopup {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

#[test]
fn tray_popup_keepalive_positioning_and_hit_testing() {
    let icon = RECT { left: 1760, top: 1044, right: 1792, bottom: 1076 };
    let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
    let (px, py) = compute_tray_popup_pos(icon, 260, 160, 8, work);
    assert!(px >= 8 && px + 260 <= 1912);
    assert!(py >= 8 && py + 160 <= 1032);
    let popup = RECT { left: px, top: py, right: px + 260, bottom: py + 160 };

    // 顶部任务栏时自动放图标下方
    let top_icon = RECT { left: 1760, top: 4, right: 1792, bottom: 36 };
    let top_work = RECT { left: 0, top: 40, right: 1920, bottom: 1080 };
    let (_, ty) = compute_tray_popup_pos(top_icon, 260, 160, 8, top_work);
    assert_eq!(ty, 48);

    // 托盘图标内、浮层内、以及 8px 桥接间隙内都算保活热区
    assert!(point_in_keepalive_zone(POINT { x: 1776, y: 1060 }, Some(icon), popup));
    assert!(point_in_keepalive_zone(POINT { x: px + 20, y: py + 20 }, Some(icon), popup));
    assert!(point_in_keepalive_zone(POINT { x: 1776, y: popup.bottom + 4 }, Some(icon), popup));
    assert!(!point_in_keepalive_zone(POINT { x: 100, y: 100 }, Some(icon), popup));

    // 状态机：离开热区在宽限期内保活，重新移入重置，持续超出宽限期后关闭
    let mut ka = PopupKeepAlive::new(220);
    assert_eq!(ka.step(true, 1000), KeepAliveAction::Keep);
    assert_eq!(ka.step(false, 1100), KeepAliveAction::Keep);
    assert_eq!(ka.step(false, 1250), KeepAliveAction::Keep);
    assert_eq!(ka.step(true, 1300), KeepAliveAction::Keep);
    assert_eq!(ka.leave_since_ms, None);
    assert_eq!(ka.step(false, 1400), KeepAliveAction::Keep);
    assert_eq!(ka.step(false, 1619), KeepAliveAction::Keep);
    assert_eq!(ka.step(false, 1620), KeepAliveAction::Close);

    // 行命中测试
    assert_eq!(tray_popup_hit(3, 10.0), None);
    assert_eq!(tray_popup_hit(3, TRAY_POPUP_HEADER_H + TRAY_POPUP_PAD_Y + 4.0), Some(0));
    assert_eq!(
        tray_popup_hit(3, TRAY_POPUP_HEADER_H + TRAY_POPUP_PAD_Y + TRAY_POPUP_ROW_H + 10.0),
        Some(1)
    );
    assert_eq!(
        tray_popup_hit(3, TRAY_POPUP_HEADER_H + TRAY_POPUP_PAD_Y + TRAY_POPUP_ROW_H * 3.0 + 2.0),
        None
    );
}
