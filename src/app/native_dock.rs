use super::*;
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};

const SELF_MOVE_GUARD_MS: u64 = 500;
const SELF_HIDE_GUARD_MS: u64 = 500;
const FIT_MOVE_GUARD_MS: u64 = 350;

pub(super) unsafe fn native_dock_padding(w: HWND, kind: Kind) -> i32 {
    if kind == Kind::Qq && client::nc_insets(w).top <= 8 {
        ui::scale(4, GetDpiForWindow(w).max(96) as i32)
    } else {
        0
    }
}

pub(super) fn native_dock_rect_for_visible(vis: RECT, pad: i32) -> RECT {
    RECT {
        left: vis.left - pad,
        top: vis.top,
        right: vis.right + pad,
        bottom: vis.bottom + pad,
    }
}

pub(super) fn host_rect_from_native_dock(
    dock_wr: RECT,
    pad: i32,
    header_px: i32,
    min_w: i32,
    min_h: i32,
) -> RECT {
    let vis_l = dock_wr.left + pad;
    let vis_t = dock_wr.top;
    let vis_r = dock_wr.right - pad;
    let vis_b = dock_wr.bottom - pad;
    let width = (vis_r - vis_l).max(min_w);
    let height = (vis_b - vis_t + header_px).max(min_h);
    RECT {
        left: vis_l,
        top: vis_t - header_px,
        right: vis_l + width,
        bottom: vis_t - header_px + height,
    }
}

pub(super) unsafe fn native_dock_target_rect(host: HWND, w: HWND, kind: Kind) -> Option<RECT> {
    let area = ui::embed_area(host);
    let mut origin = POINT {
        x: area.left,
        y: area.top,
    };
    if ClientToScreen(host, &mut origin) == 0 {
        return None;
    }
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    let vis = RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + width,
        bottom: origin.y + height,
    };
    let pad = native_dock_padding(w, kind);
    Some(native_dock_rect_for_visible(vis, pad))
}

unsafe fn set_exstyle(w: HWND, exstyle: u32) {
    SetLastError(0);
    let _ = SetWindowLongW(w, GWL_EXSTYLE, exstyle as i32);
}

unsafe fn set_qq_transitions_disabled(w: HWND, disabled: bool) {
    let val = i32::from(disabled);
    DwmSetWindowAttribute(
        w,
        DWMWA_TRANSITIONS_FORCEDISABLED as u32,
        (&val as *const i32).cast(),
        4,
    );
}

unsafe fn offscreen_x_for_width(width: i32) -> i32 {
    GetSystemMetrics(SM_XVIRTUALSCREEN) - width.max(100) - 64
}

unsafe fn activate_native_dock_window(w: HWND) {
    SetForegroundWindow(w);
    let target_tid = GetWindowThreadProcessId(w, null_mut());
    if target_tid == 0 {
        return;
    }
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if GetGUIThreadInfo(target_tid, &mut gui) != 0 && gui.hwndActive == w {
        return;
    }
    if IsWindowVisible(w) == 0 {
        return;
    }
    let cur_tid = GetCurrentThreadId();
    let attached = target_tid != cur_tid && AttachThreadInput(cur_tid, target_tid, 1) != 0;
    if attached || target_tid == cur_tid {
        SetForegroundWindow(w);
        SetActiveWindow(w);
        let cur_focus = GetFocus();
        if cur_focus != w && (cur_focus.is_null() || IsChild(w, cur_focus) == 0) {
            SetFocus(w);
        }
        if attached {
            AttachThreadInput(cur_tid, target_tid, 0);
        }
    }
}

impl App {
    pub(super) fn active_native_dock_index(&self) -> Option<usize> {
        let i = self.active_index()?;
        self.clients.get(i)?.native_dock.as_ref()?;
        Some(i)
    }

    pub(super) fn native_dock_active(&self) -> bool {
        self.active_native_dock_index().is_some()
    }

    pub(crate) unsafe fn is_active_native_dock_window(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        let Some(i) = self.active_native_dock_index() else {
            return false;
        };
        let c = &self.clients[i];
        c.native_dock.as_ref().is_some_and(|d| !d.parked)
            && (hwnd == c.hwnd || GetWindow(hwnd, GW_OWNER) == c.hwnd)
    }

    pub(crate) unsafe fn has_native_dock_window(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        self.clients.iter().any(|c| {
            c.native_dock.is_some() && (hwnd == c.hwnd || GetWindow(hwnd, GW_OWNER) == c.hwnd)
        })
    }

    pub(super) unsafe fn hide_native_dock_tabs(&mut self) {
        for c in &self.clients {
            let Some(d) = &c.native_dock else {
                continue;
            };
            if !c.valid() {
                continue;
            }
            if c.kind == Kind::Qq && d.parked && IsHungAppWindow(c.hwnd) == 0 {
                let ex = GetWindowLongW(c.hwnd, GWL_EXSTYLE) as u32;
                let parked_ex = (ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
                if ex != parked_ex {
                    set_exstyle(c.hwnd, parked_ex);
                }
            }
            self.taskbar_badge.set_tab(c.hwnd, false);
        }
    }

    pub(super) unsafe fn attach_native_dock(&mut self, idx: usize, start_parked: bool) -> bool {
        let Some(c) = self.clients.get_mut(idx) else {
            return false;
        };
        if c.native_dock.is_some() {
            return true;
        }
        let w = c.hwnd;
        if !c.valid() || IsHungAppWindow(w) != 0 {
            let msg = "接入失败，窗口暂时没有响应。请确认客户端可用后重试。";
            c.failed = Some(msg);
            return false;
        }
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(w, &mut placement) == 0 {
            let msg = "无法记录窗口位置，已保持独立窗口。";
            c.failed = Some(msg);
            return false;
        }
        let orig_exstyle = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let was_visible = IsWindowVisible(w) != 0;
        let is_qq = c.kind == Kind::Qq;
        emergency::record_native_dock(w, c.pid, is_qq, orig_exstyle, placement);
        if is_qq {
            set_qq_transitions_disabled(w, true);
        }
        self.taskbar_badge.set_tab(w, false);
        c.generation = client::next_generation();
        c.failed = None;
        c.native_dock = Some(client::NativeDock {
            placement,
            orig_exstyle,
            was_visible,
            parked: false,
            hidden_by_close: false,
            last_badge_sample: None,
            self_move_until: Some(Instant::now() + Duration::from_millis(SELF_MOVE_GUARD_MS)),
            self_hide_until: Some(Instant::now() + Duration::from_millis(SELF_HIDE_GUARD_MS)),
        });
        if start_parked {
            self.park_native_dock(idx);
        }
        true
    }

    pub(super) unsafe fn park_native_dock(&mut self, idx: usize) {
        let Some(c) = self.clients.get_mut(idx) else {
            return;
        };
        let w = c.hwnd;
        let kind = c.kind;
        let valid = c.valid();
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        if !valid {
            d.parked = true;
            return;
        }
        let now = Instant::now();
        d.parked = true;
        d.self_move_until = Some(now + Duration::from_millis(SELF_MOVE_GUARD_MS));
        d.self_hide_until = Some(now + Duration::from_millis(SELF_HIDE_GUARD_MS));
        if IsHungAppWindow(w) != 0 {
            return;
        }
        if kind == Kind::WeCom {
            // 安全隐藏企业微信主窗及其 owned 标题栏/阴影窗，不修改其样式或 DWM 属性。
            if IsWindowVisible(w) != 0 {
                ShowWindowAsync(w, SW_HIDE);
            }
        } else {
            // QQ 保持 WS_VISIBLE 并移到虚拟屏左外侧，确保后台 PrintWindow 与 UIA 预览继续工作。
            let mut wr = RECT::default();
            let (cur_w, cur_y) = if GetWindowRect(w, &mut wr) != 0 && wr.right - wr.left >= 100 {
                (wr.right - wr.left, wr.top)
            } else {
                let area = ui::embed_area(self.host);
                ((area.right - area.left).max(540), 0)
            };
            let target_x = offscreen_x_for_width(cur_w);
            if GetWindowRect(w, &mut wr) == 0 || wr.right > GetSystemMetrics(SM_XVIRTUALSCREEN) {
                SetWindowPos(
                    w,
                    HWND_BOTTOM,
                    target_x,
                    cur_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
                );
            }
            let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            let parked_ex = (ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
            if ex != parked_ex {
                set_exstyle(w, parked_ex);
            }
            self.taskbar_badge.set_tab(w, false);
        }
    }

    pub(super) unsafe fn park_all_native_docks(&mut self) {
        for i in 0..self.clients.len() {
            if self.clients[i].native_dock.is_some() {
                self.park_native_dock(i);
            }
        }
    }

    pub(super) unsafe fn park_other_native_docks(&mut self, keep_idx: usize) {
        for i in 0..self.clients.len() {
            if i != keep_idx && self.clients[i].native_dock.is_some() {
                self.park_native_dock(i);
            }
        }
    }

    pub(super) unsafe fn show_native_dock(&mut self, idx: usize, activate: bool) {
        if self.modal_open && activate {
            return;
        }
        if IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        let Some(c) = self.clients.get_mut(idx) else {
            return;
        };
        if !c.valid() {
            return;
        }
        let w = c.hwnd;
        let kind = c.kind;
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        let now = Instant::now();
        let orig_exstyle = d.orig_exstyle;
        d.parked = false;
        d.hidden_by_close = false;
        d.self_move_until = Some(now + Duration::from_millis(SELF_MOVE_GUARD_MS));
        d.self_hide_until = Some(now + Duration::from_millis(SELF_HIDE_GUARD_MS));

        if IsHungAppWindow(w) != 0 {
            return;
        }
        if kind == Kind::Qq {
            // 先在屏外恢复原始 exstyle（保留原生 Win11 圆角），再迁回目标位置，杜绝闪烁。
            let cur_ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            if cur_ex != orig_exstyle {
                set_exstyle(w, orig_exstyle);
            }
        }
        if IsIconic(w) != 0 || IsZoomed(w) != 0 {
            ShowWindowAsync(w, SW_SHOWNOACTIVATE);
        }
        if let Some(target) = native_dock_target_rect(self.host, w, kind) {
            let tw = target.right - target.left;
            let th = target.bottom - target.top;
            let was_hidden = IsWindowVisible(w) == 0;
            if was_hidden {
                SetWindowPos(
                    w,
                    HWND_TOP,
                    target.left,
                    target.top,
                    tw,
                    th,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
                );
                ShowWindowAsync(
                    w,
                    if activate && !self.modal_open {
                        SW_SHOW
                    } else {
                        SW_SHOWNOACTIVATE
                    },
                );
            } else {
                SetWindowPos(
                    w,
                    HWND_TOP,
                    target.left,
                    target.top,
                    tw,
                    th,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
                );
            }
        } else if IsWindowVisible(w) == 0 {
            ShowWindowAsync(
                w,
                if activate && !self.modal_open {
                    SW_SHOW
                } else {
                    SW_SHOWNOACTIVATE
                },
            );
        }
        self.taskbar_badge.set_tab(w, false);
        if activate && !self.modal_open {
            activate_native_dock_window(w);
        }
        self.sync_native_dock_zorder();
        // 先显新窗、后藏旧窗，切换过程零露底帧。
        self.park_other_native_docks(idx);
    }

    pub(super) unsafe fn fit_native_dock(&mut self) {
        if self.syncing_from_native_dock
            || IsIconic(self.host) != 0
            || IsWindowVisible(self.host) == 0
        {
            return;
        }
        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let host = self.host;
        let c = &mut self.clients[i];
        if !c.valid() || IsHungAppWindow(c.hwnd) != 0 {
            return;
        }
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        if d.parked || d.hidden_by_close {
            return;
        }
        let Some(target) = native_dock_target_rect(host, c.hwnd, c.kind) else {
            return;
        };
        let mut current = RECT::default();
        if GetWindowRect(c.hwnd, &mut current) != 0
            && (current.left, current.top, current.right, current.bottom)
                == (target.left, target.top, target.right, target.bottom)
        {
            return;
        }
        d.self_move_until = Some(Instant::now() + Duration::from_millis(FIT_MOVE_GUARD_MS));
        SetWindowPos(
            c.hwnd,
            null_mut(),
            target.left,
            target.top,
            target.right - target.left,
            target.bottom - target.top,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
        );
    }

    pub(super) unsafe fn sync_native_dock_zorder(&self) {
        if IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let c = &self.clients[i];
        if !c.valid() || c.native_dock.as_ref().is_none_or(|d| d.parked) {
            return;
        }
        let dock_hwnd = c.hwnd;
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        if self.modal_open {
            let scrim = ui::active_scrim_hwnd();
            if !scrim.is_null() && IsWindow(scrim) != 0 && IsWindowVisible(scrim) != 0 {
                SetWindowPos(dock_hwnd, scrim, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
                SetWindowPos(self.host, dock_hwnd, 0, 0, 0, 0, flags);
            } else {
                // Popover 为 WS_EX_TOPMOST，非置顶 HWND_TOP 自动落在 Popover 之下、host 之上。
                SetWindowPos(dock_hwnd, HWND_TOP, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
            }
            return;
        }
        let fg = GetForegroundWindow();
        if fg == dock_hwnd || (!fg.is_null() && GetWindow(fg, GW_OWNER) == dock_hwnd) {
            SetWindowPos(self.host, dock_hwnd, 0, 0, 0, 0, flags);
        } else if fg == self.host {
            SetWindowPos(dock_hwnd, HWND_TOP, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
        }
    }

    pub(super) unsafe fn detach_native_dock(&mut self, idx: usize, reveal: bool) -> bool {
        let Some(c) = self.clients.get_mut(idx) else {
            return true;
        };
        let Some(d) = c.native_dock.take() else {
            return true;
        };
        let w = c.hwnd;
        let kind = c.kind;
        emergency::forget_native_dock(w);
        if IsWindow(w) != 0
            && GetAncestor(w, GA_ROOT) == w
            && IsHungAppWindow(w) == 0
        {
            if kind == Kind::Qq {
                set_qq_transitions_disabled(w, false);
            }
            set_exstyle(w, d.orig_exstyle);
            let mut placement = client::restore_placement(d.placement, reveal);
            placement.flags |= WPF_ASYNCWINDOWPLACEMENT;
            let mut wr = RECT::default();
            let offscreen = GetWindowRect(w, &mut wr) != 0
                && wr.right <= GetSystemMetrics(SM_XVIRTUALSCREEN);
            if offscreen {
                let r = placement.rcNormalPosition;
                if r.right - r.left >= 100 && r.bottom - r.top >= 100 {
                    SetWindowPos(
                        w,
                        null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                    );
                }
            }
            let _ = SetWindowPlacement(w, &placement);
            if reveal || d.was_visible {
                ShowWindowAsync(w, SW_SHOWNA);
            }
            self.taskbar_badge.set_tab(w, true);
            if reveal {
                SetForegroundWindow(w);
            }
        }
        c.generation = client::next_generation();
        c.failed = None;
        c.count = 0;
        c.badge_count = 0;
        c.badge = false;
        c.acknowledge();
        true
    }

    pub(super) unsafe fn native_dock_event(&mut self, event: u32, hwnd: HWND) -> bool {
        let Some(i) = self.clients.iter().position(|c| {
            c.native_dock.is_some() && (hwnd == c.hwnd || GetWindow(hwnd, GW_OWNER) == c.hwnd)
        }) else {
            return false;
        };
        let is_main = self.clients[i].hwnd == hwnd;
        let is_active = self.active_index() == Some(i);
        let host_live = IsWindowVisible(self.host) != 0 && IsIconic(self.host) == 0;
        let now = Instant::now();
        let (parked, self_move_active, self_hide_active) = {
            let Some(d) = self.clients[i].native_dock.as_ref() else {
                return true;
            };
            (
                d.parked,
                d.self_move_until.is_some_and(|t| now < t),
                d.self_hide_until.is_some_and(|t| now < t),
            )
        };
        let control_guarded = self
            .control_guard
            .is_some_and(|t| t.elapsed() < Duration::from_millis(400));

        if event == self.shell {
            let c = &mut self.clients[i];
            if !c.flash {
                c.flash = true;
                c.notify();
                self.update_badges();
            }
            return true;
        }
        match event {
            EVENT_SYSTEM_FOREGROUND => {
                if parked && is_main {
                    if !self_hide_active && !control_guarded && GetForegroundWindow() == hwnd {
                        self.show(Some(i));
                    }
                } else if is_active {
                    self.sync_native_dock_zorder();
                    self.wake_badge_timer();
                    self.schedule_fast_badge();
                }
            }
            EVENT_OBJECT_NAMECHANGE if is_main => {
                self.wake_badge_timer();
                if let Some(n) = self.clients[i].title_count() {
                    if self.clients[i].set_count(n) {
                        self.update_badges();
                    }
                }
            }
            EVENT_OBJECT_LOCATIONCHANGE if is_main && !parked && is_active && !self.resizing => {
                if !host_live || self.syncing_from_native_dock {
                    return true;
                }
                if IsZoomed(hwnd) != 0 {
                    if !control_guarded && !self_move_active {
                        self.control_guard = Some(now);
                        if let Some(d) = self.clients[i].native_dock.as_mut() {
                            d.self_move_until =
                                Some(now + Duration::from_millis(SELF_MOVE_GUARD_MS));
                        }
                        ShowWindowAsync(hwnd, SW_RESTORE);
                        ShowWindow(
                            self.host,
                            if IsZoomed(self.host) != 0 {
                                SW_RESTORE
                            } else {
                                SW_MAXIMIZE
                            },
                        );
                    }
                } else if !self_move_active && !control_guarded && primary_mouse_down() {
                    let mut dock_wr = RECT::default();
                    if GetWindowRect(hwnd, &mut dock_wr) != 0
                        && dock_wr.right - dock_wr.left >= 100
                        && dock_wr.bottom - dock_wr.top >= 100
                    {
                        let kind = self.clients[i].kind;
                        let pad = native_dock_padding(hwnd, kind);
                        let dpi = GetDpiForWindow(self.host).max(96) as i32;
                        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
                        let min_w = ui::scale(ui::min_host_width(), dpi);
                        let min_h = ui::scale(ui::MIN_HOST_H, dpi);
                        let target = host_rect_from_native_dock(
                            dock_wr, pad, header_px, min_w, min_h,
                        );
                        let mut host_wr = RECT::default();
                        if GetWindowRect(self.host, &mut host_wr) == 0
                            || (host_wr.left, host_wr.top, host_wr.right, host_wr.bottom)
                                != (target.left, target.top, target.right, target.bottom)
                        {
                            self.syncing_from_native_dock = true;
                            if IsZoomed(self.host) != 0 {
                                ShowWindow(self.host, SW_RESTORE);
                            }
                            SetWindowPos(
                                self.host,
                                hwnd,
                                target.left,
                                target.top,
                                target.right - target.left,
                                target.bottom - target.top,
                                SWP_NOACTIVATE,
                            );
                            self.syncing_from_native_dock = false;
                        }
                    }
                }
            }
            EVENT_SYSTEM_MOVESIZEEND if is_main && !parked && is_active && host_live => {
                self.fit_native_dock();
                self.sync_native_dock_zorder();
                self.save_window_rect();
            }
            EVENT_SYSTEM_MINIMIZESTART if is_main && !parked && is_active => {
                if !control_guarded && host_live {
                    self.control_guard = Some(now);
                    ShowWindow(self.host, SW_MINIMIZE);
                }
            }
            EVENT_OBJECT_HIDE if is_main && !parked && is_active => {
                if !self_hide_active && !control_guarded && host_live {
                    if let Some(d) = self.clients[i].native_dock.as_mut() {
                        d.parked = true;
                        d.self_hide_until = Some(now + Duration::from_millis(SELF_HIDE_GUARD_MS));
                    }
                    self.control_guard = Some(now);
                    PostMessageW(self.host, WM_CLOSE, 0, 0);
                }
            }
            EVENT_OBJECT_SHOW if is_main => {
                self.taskbar_badge.set_tab(hwnd, false);
                if parked && !self_hide_active && !control_guarded {
                    let had_pending = self.clients[i].pending.is_some();
                    self.show(Some(i));
                    if had_pending {
                        self.focus_unread(i, false);
                    }
                }
            }
            _ => {}
        }
        true
    }
}

#[test]
fn native_dock_geometry_round_trips_qq_padding_and_wecom_exact() {
    let vis = RECT {
        left: 200,
        top: 140,
        right: 1100,
        bottom: 840,
    };
    let wecom = native_dock_rect_for_visible(vis, 0);
    assert_eq!((wecom.left, wecom.top, wecom.right, wecom.bottom), (200, 140, 1100, 840));
    let host_wecom = host_rect_from_native_dock(wecom, 0, 40, 696, 560);
    assert_eq!(
        (host_wecom.left, host_wecom.top, host_wecom.right, host_wecom.bottom),
        (200, 100, 1100, 840)
    );

    let qq = native_dock_rect_for_visible(vis, 4);
    assert_eq!((qq.left, qq.top, qq.right, qq.bottom), (196, 140, 1104, 844));
    let host_qq = host_rect_from_native_dock(qq, 4, 40, 696, 560);
    assert_eq!(
        (host_qq.left, host_qq.top, host_qq.right, host_qq.bottom),
        (200, 100, 1100, 840)
    );
}
