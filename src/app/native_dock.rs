use super::*;
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_TRANSITIONS_FORCEDISABLED,
};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};

const SELF_MOVE_GUARD_MS: u64 = 180;
const SELF_HIDE_GUARD_MS: u64 = 500;
const FIT_MOVE_GUARD_MS: u64 = 250;
pub(super) const DOCK_REFIT_MS: u32 = 90;

#[inline]
fn rect_eq(a: RECT, b: RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

pub(super) fn bar_rect_from_stage(stage: RECT, header_px: i32) -> RECT {
    RECT {
        left: stage.left,
        top: stage.top,
        right: stage.right,
        bottom: stage.top + header_px,
    }
}

pub(super) fn native_dock_rect_for_stage(
    stage: RECT,
    header_px: i32,
    ins: client::FrameInsets,
) -> RECT {
    RECT {
        left: stage.left - ins.left,
        top: stage.top + header_px - ins.top,
        right: stage.right + ins.right,
        bottom: stage.bottom + ins.bottom,
    }
}

pub(super) fn stage_rect_from_native_dock(
    dock_wr: RECT,
    ins: client::FrameInsets,
    header_px: i32,
    min_w: i32,
    min_h: i32,
) -> RECT {
    let vis_l = dock_wr.left + ins.left;
    let vis_t = dock_wr.top + ins.top;
    let vis_r = dock_wr.right - ins.right;
    let vis_b = dock_wr.bottom - ins.bottom;
    let width = (vis_r - vis_l).max(min_w);
    let height = (vis_b - vis_t + header_px).max(min_h);
    RECT {
        left: vis_l,
        top: vis_t - header_px,
        right: vis_l + width,
        bottom: vis_t - header_px + height,
    }
}

pub(super) unsafe fn measure_frame_insets(w: HWND, kind: Kind) -> Option<client::FrameInsets> {
    if IsWindowVisible(w) == 0 || IsIconic(w) != 0 || IsZoomed(w) != 0 {
        return None;
    }
    let mut wr = RECT::default();
    if GetWindowRect(w, &mut wr) == 0
        || wr.right - wr.left < 100
        || wr.bottom - wr.top < 100
        || wr.right <= GetSystemMetrics(SM_XVIRTUALSCREEN)
    {
        return None;
    }
    let mut ins = client::FrameInsets::default();
    let mut dwm_r = RECT::default();
    if DwmGetWindowAttribute(
        w,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        (&mut dwm_r as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    ) == 0
        && dwm_r.right > dwm_r.left
        && dwm_r.bottom > dwm_r.top
    {
        ins.left = (dwm_r.left - wr.left).clamp(0, 24);
        ins.top = (dwm_r.top - wr.top).clamp(0, 24);
        ins.right = (wr.right - dwm_r.right).clamp(0, 24);
        ins.bottom = (wr.bottom - dwm_r.bottom).clamp(0, 24);
    }
    if kind == Kind::Qq && client::nc_insets(w).top <= 8 {
        let pad = ui::scale(4, GetDpiForWindow(w).max(96) as i32);
        ins.left += pad;
        ins.right += pad;
        ins.bottom += pad;
    }
    Some(ins)
}

unsafe fn default_frame_insets(w: HWND, kind: Kind) -> client::FrameInsets {
    if kind == Kind::Qq && client::nc_insets(w).top <= 8 {
        let pad = ui::scale(4, GetDpiForWindow(w).max(96) as i32);
        return client::FrameInsets {
            left: pad,
            top: 0,
            right: pad,
            bottom: pad,
        };
    }
    client::FrameInsets::default()
}

unsafe fn set_exstyle(w: HWND, exstyle: u32) {
    SetLastError(0);
    let _ = SetWindowLongW(w, GWL_EXSTYLE, exstyle as i32);
}

unsafe fn set_transitions_disabled(w: HWND, disabled: bool) {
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

unsafe fn monitor_work_area_for(w: HWND) -> Option<RECT> {
    let mon = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
    if mon.is_null() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    (GetMonitorInfoW(mon, &mut mi) != 0).then_some(mi.rcWork)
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
    pub(super) fn header_px(&self) -> i32 {
        let dpi = unsafe { GetDpiForWindow(self.host).max(96) as i32 };
        ui::scale(ui::HEADER_HEIGHT, dpi)
    }

    pub(super) unsafe fn push_stage_state(&self) {
        ui::set_host_stage_state(
            self.host,
            self.stage_rect,
            self.docked_bar_mode,
            self.pseudo_maximized,
        );
    }

    pub(super) fn active_native_dock_index(&self) -> Option<usize> {
        let i = self.active_index()?;
        self.clients.get(i)?.native_dock.as_ref()?;
        Some(i)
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

    pub(crate) unsafe fn is_active_unparked_dock_main(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        let Some(i) = self.active_native_dock_index() else {
            return false;
        };
        let c = &self.clients[i];
        c.hwnd == hwnd && c.native_dock.as_ref().is_some_and(|d| !d.parked)
    }

    pub(crate) unsafe fn has_native_dock_window(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        self.clients.iter().any(|c| {
            c.native_dock.is_some() && (hwnd == c.hwnd || GetWindow(hwnd, GW_OWNER) == c.hwnd)
        })
    }

    pub(super) unsafe fn sync_host_geometry_mode(&mut self) {
        let want_bar = self.active_native_dock_index().is_some();
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        if !self.docked_bar_mode && want_bar {
            if IsZoomed(self.host) != 0 {
                let mut wp = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(self.host, &mut wp) != 0 {
                    let r = wp.rcNormalPosition;
                    if r.right - r.left >= min_w && r.bottom - r.top >= min_h {
                        self.restore_stage_rect = Some(r);
                    }
                }
                if let Some(work) = monitor_work_area_for(self.host) {
                    self.stage_rect = work;
                }
                self.pseudo_maximized = true;
            } else {
                let mut hr = RECT::default();
                if GetWindowRect(self.host, &mut hr) != 0 && hr.bottom - hr.top >= min_h {
                    self.stage_rect = RECT {
                        left: hr.left,
                        top: hr.top,
                        right: hr.left + (hr.right - hr.left).max(min_w),
                        bottom: hr.top + (hr.bottom - hr.top).max(min_h),
                    };
                }
                self.pseudo_maximized = false;
            }
            self.docked_bar_mode = true;
            self.push_stage_state();
            desktop::set_host_corner_preference(self.host, false);

            let bar = bar_rect_from_stage(self.stage_rect, header_px);
            self.syncing_from_native_dock = true;
            if IsZoomed(self.host) != 0 {
                ShowWindow(self.host, SW_RESTORE);
            }
            SetWindowPos(
                self.host,
                null_mut(),
                bar.left,
                bar.top,
                bar.right - bar.left,
                bar.bottom - bar.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            self.syncing_from_native_dock = false;
        } else if self.docked_bar_mode && !want_bar {
            self.park_all_native_docks();
            self.docked_bar_mode = false;
            let was_max = self.pseudo_maximized;
            self.pseudo_maximized = false;
            if self.stage_rect.bottom - self.stage_rect.top < min_h {
                self.stage_rect.bottom = self.stage_rect.top + min_h;
            }
            if self.stage_rect.right - self.stage_rect.left < min_w {
                self.stage_rect.right = self.stage_rect.left + min_w;
            }
            self.push_stage_state();
            desktop::set_host_corner_preference(self.host, true);

            let target = if was_max {
                self.restore_stage_rect.take().unwrap_or(self.stage_rect)
            } else {
                self.stage_rect
            };
            self.syncing_from_native_dock = true;
            SetWindowPos(
                self.host,
                null_mut(),
                target.left,
                target.top,
                (target.right - target.left).max(min_w),
                (target.bottom - target.top).max(min_h),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            if was_max {
                ShowWindow(self.host, SW_MAXIMIZE);
            }
            self.syncing_from_native_dock = false;
        } else if self.docked_bar_mode && IsIconic(self.host) == 0 && IsWindowVisible(self.host) != 0
        {
            let bar = bar_rect_from_stage(self.stage_rect, header_px);
            let mut cur = RECT::default();
            if GetWindowRect(self.host, &mut cur) == 0
                || cur.bottom - cur.top != header_px
                || IsZoomed(self.host) != 0
            {
                self.syncing_from_native_dock = true;
                if IsZoomed(self.host) != 0 {
                    ShowWindow(self.host, SW_RESTORE);
                }
                SetWindowPos(
                    self.host,
                    null_mut(),
                    bar.left,
                    bar.top,
                    bar.right - bar.left,
                    bar.bottom - bar.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                self.syncing_from_native_dock = false;
            }
            self.push_stage_state();
        }
    }

    pub(super) unsafe fn set_stage_maximized(&mut self, maximize: bool) {
        if !self.docked_bar_mode {
            ShowWindow(self.host, if maximize { SW_MAXIMIZE } else { SW_RESTORE });
            return;
        }
        if self.pseudo_maximized == maximize {
            return;
        }
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        if maximize {
            let Some(work) = monitor_work_area_for(self.host) else {
                return;
            };
            self.restore_stage_rect = Some(self.stage_rect);
            self.pseudo_maximized = true;
            self.stage_rect = work;
        } else {
            self.pseudo_maximized = false;
            let mut rest = self.restore_stage_rect.take().unwrap_or(RECT {
                left: self.stage_rect.left + ui::scale(40, dpi),
                top: self.stage_rect.top + ui::scale(40, dpi),
                right: self.stage_rect.left + ui::scale(40 + 1160, dpi),
                bottom: self.stage_rect.top + ui::scale(40 + 770, dpi),
            });
            if rest.right - rest.left < min_w {
                rest.right = rest.left + min_w;
            }
            if rest.bottom - rest.top < min_h {
                rest.bottom = rest.top + min_h;
            }
            self.stage_rect = rest;
        }
        self.push_stage_state();
        let bar = bar_rect_from_stage(self.stage_rect, header_px);
        self.syncing_from_native_dock = true;
        SetWindowPos(
            self.host,
            null_mut(),
            bar.left,
            bar.top,
            bar.right - bar.left,
            bar.bottom - bar.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        self.syncing_from_native_dock = false;
        self.fit_native_dock();
        self.sync_native_dock_zorder();
        self.save_window_rect();
    }

    pub(super) unsafe fn toggle_stage_maximize(&mut self) {
        let next = if self.docked_bar_mode {
            !self.pseudo_maximized
        } else {
            IsZoomed(self.host) == 0
        };
        self.set_stage_maximized(next);
    }

    pub(super) unsafe fn handle_host_moving(&mut self, proposed: &mut RECT) {
        if !self.docked_bar_mode || self.syncing_from_native_dock {
            return;
        }
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        if self.pseudo_maximized {
            let mut cur_bar = RECT::default();
            GetWindowRect(self.host, &mut cur_bar);
            if proposed.left == cur_bar.left && proposed.top == cur_bar.top {
                return;
            }
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            let old_w = (cur_bar.right - cur_bar.left).max(1) as f32;
            let ratio = ((pt.x - cur_bar.left) as f32 / old_w).clamp(0.1, 0.9);
            let rest = self.restore_stage_rect.take().unwrap_or(self.stage_rect);
            let rw = (rest.right - rest.left).max(min_w);
            let rh = (rest.bottom - rest.top).max(min_h);
            let nx = pt.x - (rw as f32 * ratio).round() as i32;
            let ny = proposed.top;
            self.pseudo_maximized = false;
            self.stage_rect = RECT {
                left: nx,
                top: ny,
                right: nx + rw,
                bottom: ny + rh,
            };
            *proposed = bar_rect_from_stage(self.stage_rect, header_px);
            self.push_stage_state();
            self.fit_native_dock();
            return;
        }

        let stage_h = (self.stage_rect.bottom - self.stage_rect.top).max(min_h);
        let stage_w = (proposed.right - proposed.left).max(min_w);
        self.stage_rect = RECT {
            left: proposed.left,
            top: proposed.top,
            right: proposed.left + stage_w,
            bottom: proposed.top + stage_h,
        };
        proposed.bottom = proposed.top + header_px;
        self.push_stage_state();

        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let stage = self.stage_rect;
        let c = &mut self.clients[i];
        if !c.valid() || IsHungAppWindow(c.hwnd) != 0 {
            return;
        }
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        if d.parked {
            return;
        }
        let target = native_dock_rect_for_stage(stage, header_px, d.cached_insets);
        d.last_target_rect = Some(target);
        d.self_move_until = Some(Instant::now() + Duration::from_millis(SELF_MOVE_GUARD_MS));
        // 纯平移不改尺寸：同步移动与 DWM 同帧合成，消除顶栏拖动延迟与白边露出。
        SetWindowPos(
            c.hwnd,
            null_mut(),
            target.left,
            target.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }

    pub(super) unsafe fn handle_host_pos_changed(&mut self, wp_info: &WINDOWPOS) {
        if self.syncing_from_native_dock || !self.docked_bar_mode {
            return;
        }
        if IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        if (wp_info.flags & (SWP_NOMOVE | SWP_NOSIZE)) != (SWP_NOMOVE | SWP_NOSIZE) {
            let dpi = GetDpiForWindow(self.host).max(96) as i32;
            let min_w = ui::scale(ui::min_host_width(), dpi);
            let min_h = ui::scale(ui::MIN_HOST_H, dpi);
            let mut hr = RECT::default();
            if GetWindowRect(self.host, &mut hr) != 0 && hr.right - hr.left >= 100 {
                let stage_h = (self.stage_rect.bottom - self.stage_rect.top).max(min_h);
                self.stage_rect = RECT {
                    left: hr.left,
                    top: hr.top,
                    right: hr.left + (hr.right - hr.left).max(min_w),
                    bottom: hr.top + stage_h,
                };
                self.push_stage_state();
            }
            self.fit_native_dock();
        }
        if (wp_info.flags & SWP_NOZORDER) == 0 {
            self.sync_native_dock_zorder();
        }
    }

    pub(super) unsafe fn hide_native_dock_tabs(&mut self) {
        for c in &self.clients {
            let Some(d) = &c.native_dock else {
                continue;
            };
            if !c.valid() {
                continue;
            }
            if c.kind != Kind::WeCom && d.parked && IsHungAppWindow(c.hwnd) == 0 {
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
        let disable_transitions = c.kind != Kind::WeCom;
        let cached_insets =
            measure_frame_insets(w, c.kind).unwrap_or_else(|| default_frame_insets(w, c.kind));
        emergency::record_native_dock(w, c.pid, disable_transitions, orig_exstyle, placement);
        if disable_transitions {
            set_transitions_disabled(w, true);
        }
        self.taskbar_badge.set_tab(w, false);
        c.generation = client::next_generation();
        c.failed = None;
        c.native_dock = Some(client::NativeDock {
            placement,
            orig_exstyle,
            was_visible,
            parked: false,
            cached_insets,
            last_target_rect: None,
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
        d.last_target_rect = None;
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
            // 微信与 QQ 保持 WS_VISIBLE 并移到虚拟屏左外侧，确保后台 PrintWindow、OCR 与 UIA 预览继续工作。
            let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            let parked_ex = (ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
            if ex != parked_ex {
                set_exstyle(w, parked_ex);
            }
            let mut wr = RECT::default();
            let (cur_w, cur_y) = if GetWindowRect(w, &mut wr) != 0 && wr.right - wr.left >= 100 {
                (wr.right - wr.left, wr.top)
            } else {
                ((self.stage_rect.right - self.stage_rect.left).max(540), 0)
            };
            let target_x = offscreen_x_for_width(cur_w);
            if IsIconic(w) != 0 {
                ShowWindowAsync(w, SW_SHOWNOACTIVATE);
            }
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
        self.sync_host_geometry_mode();
        let header_px = self.header_px();
        let stage = self.stage_rect;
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
        d.self_move_until = Some(now + Duration::from_millis(SELF_MOVE_GUARD_MS));
        d.self_hide_until = Some(now + Duration::from_millis(SELF_HIDE_GUARD_MS));

        if IsHungAppWindow(w) != 0 {
            return;
        }
        if kind != Kind::WeCom {
            // 先在屏外恢复原始 exstyle（保留原生圆角），再迁回目标位置，杜绝闪烁。
            let cur_ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            if cur_ex != orig_exstyle {
                set_exstyle(w, orig_exstyle);
            }
        }
        let need_unzoom = IsIconic(w) != 0 || IsZoomed(w) != 0;
        if need_unzoom {
            ShowWindowAsync(w, SW_SHOWNOACTIVATE);
            SetTimer(self.host, DOCK_REFIT_TIMER, DOCK_REFIT_MS, None);
        }
        let target = native_dock_rect_for_stage(stage, header_px, d.cached_insets);
        d.last_target_rect = Some(target);
        let tw = target.right - target.left;
        let th = target.bottom - target.top;
        let was_hidden = IsWindowVisible(w) == 0;
        SetWindowPos(
            w,
            self.host,
            target.left,
            target.top,
            tw,
            th,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
        );
        if was_hidden {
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
        if let Some(fresh) = measure_frame_insets(w, kind) {
            if let Some(d) = self.clients[idx].native_dock.as_mut() {
                if fresh != d.cached_insets {
                    d.cached_insets = fresh;
                    self.fit_native_dock();
                }
            }
        }
    }

    pub(super) unsafe fn fit_native_dock(&mut self) {
        if self.syncing_from_native_dock
            || !self.docked_bar_mode
            || IsIconic(self.host) != 0
            || IsWindowVisible(self.host) == 0
        {
            return;
        }
        let header_px = self.header_px();
        let stage = self.stage_rect;
        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let c = &mut self.clients[i];
        if !c.valid() || IsHungAppWindow(c.hwnd) != 0 {
            return;
        }
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        if d.parked {
            return;
        }
        if let Some(fresh) = measure_frame_insets(c.hwnd, c.kind) {
            d.cached_insets = fresh;
        }
        let target = native_dock_rect_for_stage(stage, header_px, d.cached_insets);
        let mut current = RECT::default();
        if GetWindowRect(c.hwnd, &mut current) != 0 && rect_eq(current, target) {
            d.last_target_rect = Some(target);
            return;
        }
        d.last_target_rect = Some(target);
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

    pub(super) unsafe fn activate_active_native_dock(&self) {
        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let c = &self.clients[i];
        if !c.valid() || c.native_dock.as_ref().is_none_or(|d| d.parked) {
            return;
        }
        activate_native_dock_window(c.hwnd);
        self.sync_native_dock_zorder();
    }

    pub(super) unsafe fn sync_native_dock_zorder(&self) {
        if !self.docked_bar_mode || IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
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
                // Dialog > Scrim > chat > bar（bar 仅 40 DIP 高，位于 Scrim 下方不遮挡聊天窗）
                SetWindowPos(dock_hwnd, scrim, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
                SetWindowPos(self.host, dock_hwnd, 0, 0, 0, 0, flags);
            } else {
                SetWindowPos(dock_hwnd, self.host, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
            }
            return;
        }
        let fg = GetForegroundWindow();
        if fg == dock_hwnd || (!fg.is_null() && GetWindow(fg, GW_OWNER) == dock_hwnd) {
            SetWindowPos(self.host, dock_hwnd, 0, 0, 0, 0, flags);
        } else if fg == self.host {
            // host 仅 40 DIP 高，把聊天窗紧排在 host 之后，两者均高于其他软件且绝不互遮。
            SetWindowPos(dock_hwnd, self.host, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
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
        let disable_transitions = c.kind != Kind::WeCom;
        emergency::forget_native_dock(w);
        if IsWindow(w) != 0 && GetAncestor(w, GA_ROOT) == w && IsHungAppWindow(w) == 0 {
            if disable_transitions {
                set_transitions_disabled(w, false);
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

    unsafe fn sync_bar_from_dock_rect(&mut self, i: usize, clamp_to_work: bool) {
        let hwnd = self.clients[i].hwnd;
        let kind = self.clients[i].kind;
        let mut dock_wr = RECT::default();
        if GetWindowRect(hwnd, &mut dock_wr) == 0
            || dock_wr.right - dock_wr.left < 100
            || dock_wr.bottom - dock_wr.top < 100
        {
            return;
        }
        let ins = if let Some(fresh) = measure_frame_insets(hwnd, kind) {
            if let Some(d) = self.clients[i].native_dock.as_mut() {
                d.cached_insets = fresh;
            }
            fresh
        } else {
            self.clients[i]
                .native_dock
                .as_ref()
                .map_or(client::FrameInsets::default(), |d| d.cached_insets)
        };
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        let mut stage = stage_rect_from_native_dock(dock_wr, ins, header_px, min_w, min_h);
        let mut need_fit_back = false;
        if clamp_to_work {
            if let Some(work) = monitor_work_area_for(hwnd) {
                if stage.top < work.top {
                    let dy = work.top - stage.top;
                    stage.top += dy;
                    stage.bottom += dy;
                    need_fit_back = true;
                }
            }
            if (dock_wr.right - ins.right) - (dock_wr.left + ins.left) < min_w {
                need_fit_back = true;
            }
        }
        if self.pseudo_maximized {
            self.pseudo_maximized = false;
        }
        self.stage_rect = stage;
        self.push_stage_state();
        let bar = bar_rect_from_stage(stage, header_px);
        let mut cur_bar = RECT::default();
        if GetWindowRect(self.host, &mut cur_bar) == 0 || !rect_eq(cur_bar, bar) {
            self.syncing_from_native_dock = true;
            SetWindowPos(
                self.host,
                hwnd,
                bar.left,
                bar.top,
                bar.right - bar.left,
                bar.bottom - bar.top,
                SWP_NOACTIVATE,
            );
            self.syncing_from_native_dock = false;
        }
        if need_fit_back {
            self.fit_native_dock();
        }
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
        let (parked, self_move_active, self_hide_active, last_target) = {
            let Some(d) = self.clients[i].native_dock.as_ref() else {
                return true;
            };
            (
                d.parked,
                d.self_move_until.is_some_and(|t| now < t),
                d.self_hide_until.is_some_and(|t| now < t),
                d.last_target_rect,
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
                                Some(now + Duration::from_millis(400));
                        }
                        ShowWindowAsync(hwnd, SW_RESTORE);
                        self.toggle_stage_maximize();
                        SetTimer(self.host, DOCK_REFIT_TIMER, DOCK_REFIT_MS, None);
                    }
                    return true;
                }
                let mut dock_wr = RECT::default();
                if GetWindowRect(hwnd, &mut dock_wr) == 0
                    || last_target.is_some_and(|t| rect_eq(t, dock_wr))
                {
                    return true;
                }
                // 拖动聊天窗时不拦截在 self_move_until 内，避免 500ms 延迟；仅对非拖动程序移动守卫。
                if (primary_mouse_down() && !control_guarded)
                    || (!self_move_active && !control_guarded)
                {
                    self.sync_bar_from_dock_rect(i, false);
                }
            }
            EVENT_SYSTEM_MOVESIZEEND if is_main && !parked && is_active && host_live => {
                if !self.resizing && !self.syncing_from_native_dock {
                    self.sync_bar_from_dock_rect(i, true);
                    self.sync_native_dock_zorder();
                    self.save_window_rect();
                }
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
fn native_dock_geometry_round_trips_all_clients_and_bar_height() {
    let stage = RECT {
        left: 200,
        top: 100,
        right: 1100,
        bottom: 840,
    };
    let bar = bar_rect_from_stage(stage, 40);
    assert_eq!((bar.left, bar.top, bar.right, bar.bottom), (200, 100, 1100, 140));

    // 企业微信 (0,0,0,0)
    let wecom_ins = client::FrameInsets::default();
    let wecom = native_dock_rect_for_stage(stage, 40, wecom_ins);
    assert_eq!((wecom.left, wecom.top, wecom.right, wecom.bottom), (200, 140, 1100, 840));
    assert!(rect_eq(stage_rect_from_native_dock(wecom, wecom_ins, 40, 696, 560), stage));

    // 微信 (7,0,7,7) DWM 隐形边框
    let wx_ins = client::FrameInsets {
        left: 7,
        top: 0,
        right: 7,
        bottom: 7,
    };
    let wx = native_dock_rect_for_stage(stage, 40, wx_ins);
    assert_eq!((wx.left, wx.top, wx.right, wx.bottom), (193, 140, 1107, 847));
    assert!(rect_eq(stage_rect_from_native_dock(wx, wx_ins, 40, 696, 560), stage));

    // QQ (4,0,4,4) 内部边框
    let qq_ins = client::FrameInsets {
        left: 4,
        top: 0,
        right: 4,
        bottom: 4,
    };
    let qq = native_dock_rect_for_stage(stage, 40, qq_ins);
    assert_eq!((qq.left, qq.top, qq.right, qq.bottom), (196, 140, 1104, 844));
    assert!(rect_eq(stage_rect_from_native_dock(qq, qq_ins, 40, 696, 560), stage));
}
