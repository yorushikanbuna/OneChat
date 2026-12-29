use super::*;

fn should_handle_host_minimized(message: u32, host_iconic: bool) -> bool {
    message == WM_SIZE || (message == HOST_MINIMIZED && host_iconic)
}

#[test]
fn host_minimized_notification_is_ignored_after_restore() {
    assert!(should_handle_host_minimized(WM_SIZE, true));
    assert!(should_handle_host_minimized(HOST_MINIMIZED, true));
    assert!(!should_handle_host_minimized(HOST_MINIMIZED, false));
}
use crate::app::tray_badge::{should_ignore_tray_click, tray_dblclick_window_ms};

impl App {
    unsafe fn hide_to_tray(&mut self, from_boss_key: bool) {
        let w = self.host;
        KillTimer(w, FAST_BADGE_TIMER);
        self.save_window_rect();
        let unread = self.unread_items();
        if self.tray
            && desktop::tray(
                w,
                NIM_MODIFY,
                &unread,
                self.pulse.icon(),
                self.use_custom_tray_popup(),
            )
        {
            self.clear_toast();
            self.hover_card.hide();
            self.dock_pending_activate = false;
            self.host_minimize_pending = true;
            self.control_guard = Some(Instant::now());
            self.prepare_atomic_host_hide();
            self.reclaim_foreground_from_dock();
            ShowWindow(w, SW_HIDE);
            self.host_minimize_pending = false;
            self.park_all_native_docks();
            self.sync_badge_timer(false, IsIconic(w) != 0, false);
        } else if from_boss_key {
            self.request_host_minimize(false);
        } else {
            self.command(desktop::EXIT, 0);
        }
    }

    pub(super) unsafe fn event(&mut self, m: u32, wp: usize, lp: isize) -> Option<isize> {
        let w = self.host;
        if m != 0 && m == self.shell {
            self.wake_badge_timer();
        }
        match m {
            WM_HOTKEY if wp == BOSS_KEY_HOTKEY_ID as usize && self.boss_key_registered => {
                if IsWindowVisible(w) != 0 && IsIconic(w) == 0 {
                    self.hide_to_tray(true);
                } else {
                    self.show(None);
                }
            }
            QUICK_SWITCH_ACCOUNT => {
                if !self.modal_open {
                    self.quick_switch_account(wp);
                }
            }
            WM_COMMAND => self.command(wp & 0xffff, (wp >> 16) as u32),
            ui::SELECT => self.select_account(wp),
            ui::MOVE => {
                let to = lp as usize;
                if !self.only_unread && wp < self.clients.len() && to < self.clients.len() && wp != to {
                    let item = self.clients.remove(wp);
                    let id = item.id;
                    self.clients.insert(to, item);
                    self.active_id = Some(id);
                    self.focused_id = Some(id);
                    self.settings.remember(&self.clients);
                    self.save();
                    self.refresh_list();
                    self.layout();
                }
            }
            ui::QUERY_STATE => {
                let vis = self.visible_indices();
                let res = match wp {
                    0 => vis.len() as isize,
                    1 => self.active_index().map_or(-1, |i| i as isize),
                    2 => self
                        .focused_id
                        .and_then(|fid| vis.iter().position(|&i| self.clients[i].id == fid))
                        .map_or(-1, |i| i as isize),
                    3 => self.clients.len() as isize,
                    4 => {
                        ((self.only_unread as isize) << 1)
                            | ((self.dark as isize) << 2)
                            | ((self.toast.is_some() as isize) << 3)
                    }
                    5 => self.current_layout().embed.left as isize,
                    6 => self.current_layout().embed.top as isize,
                    7 => vis
                        .get(lp as usize)
                        .map_or(0, |&i| self.clients[i].hwnd as isize),
                    8 => RENDER.with(|c| {
                        c.try_borrow()
                            .ok()
                            .and_then(|s| s.as_ref().map(|r| r.canvas.is_dcomp_active() as isize))
                            .unwrap_or(0)
                    }),
                    9 => self.qq_classic_count as isize,
                    _ => 0,
                };
                return Some(res);
            }
            ui::QUERY_HIT_POINT => {
                let hit = match wp {
                    1 => ui::Hit::Account(lp as usize),
                    2 => ui::Hit::Add,
                    5 => ui::Hit::More,
                    6 => ui::Hit::WinMin,
                    7 => ui::Hit::WinMax,
                    8 => ui::Hit::WinClose,
                    9 => ui::Hit::HeroPrimary,
                    10 => ui::Hit::HeroSecondary,
                    11 => ui::Hit::HeroLink,
                    _ => ui::Hit::None,
                };
                let l = self.current_layout();
                if let Some(r) = l.hit_rect(hit) {
                    let px_r = ui::dip_to_px_rect(r, l.dpi);
                    let cx = (px_r.left + px_r.right) / 2;
                    let cy = (px_r.top + px_r.bottom) / 2;
                    return Some((((cy as u16) as isize) << 16) | ((cx as u16) as isize));
                }
                return Some(-1);
            }
            ui::QUERY_ITEM_CHAR => {
                let vis = self.visible_indices();
                let Some(&idx) = vis.get(wp) else {
                    return Some(0);
                };
                let name = self.clients[idx].name();
                let code = name.encode_utf16().nth(lp as usize).unwrap_or(0);
                return Some(code as isize);
            }
            WM_MOUSEMOVE => {
                let mut ev = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: w,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut ev);
                let hit = self.hit_at_lparam(lp);
                if let Some((drag_id, start_pt, _)) = self.drag_start {
                    if GetCapture() == w && !self.only_unread {
                        let pt = POINT {
                            x: (lp & 0xffff) as i16 as i32,
                            y: ((lp >> 16) & 0xffff) as i16 as i32,
                        };
                        if (pt.x - start_pt.x).abs() > 4 || (pt.y - start_pt.y).abs() > 4 {
                            if let ui::Hit::Account(target_vis) = hit {
                                if self.drag_active != Some((drag_id, target_vis)) {
                                    self.drag_active = Some((drag_id, target_vis));
                                    self.redraw_host();
                                }
                            }
                        }
                        return Some(0);
                    }
                }
                if self.hover != hit {
                    self.hover = hit;
                    self.redraw_host();
                    self.update_hover_card();
                }
            }
            WM_MOUSELEAVE => {
                self.hover_card.hide();
                if self.hover != ui::Hit::None {
                    self.hover = ui::Hit::None;
                    self.redraw_host();
                }
            }
            WM_NCMOUSEMOVE => {
                let mut ev = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: w,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut ev);
                let next_hover = if wp == HTMAXBUTTON as usize {
                    ui::Hit::WinMax
                } else {
                    ui::Hit::None
                };
                if self.hover != next_hover {
                    self.hover = next_hover;
                    self.redraw_host();
                }
                return None;
            }
            WM_NCMOUSELEAVE => {
                if self.hover == ui::Hit::WinMax || self.pressed == ui::Hit::WinMax {
                    self.hover = ui::Hit::None;
                    self.pressed = ui::Hit::None;
                    self.redraw_host();
                }
                return None;
            }
            WM_NCLBUTTONDOWN if wp == HTMAXBUTTON as usize => {
                self.pressed = ui::Hit::WinMax;
                self.redraw_host();
                return Some(0);
            }
            WM_NCLBUTTONUP if wp == HTMAXBUTTON as usize => {
                let was_max = self.pressed == ui::Hit::WinMax;
                self.pressed = ui::Hit::None;
                self.redraw_host();
                if was_max {
                    self.activate_hit(ui::Hit::WinMax);
                }
                return Some(0);
            }
            WM_NCLBUTTONDBLCLK if wp == HTCAPTION as usize => {
                self.toggle_stage_maximize();
                return Some(0);
            }
            WM_NCRBUTTONUP if wp == HTCAPTION as usize => {
                let x = (lp & 0xffff) as i16 as i32;
                let y = ((lp >> 16) & 0xffff) as i16 as i32;
                let sys = GetSystemMenu(w, 0);
                if !sys.is_null() {
                    let zoomed = if self.docked_bar_mode {
                        self.pseudo_maximized
                    } else {
                        IsZoomed(w) != 0
                    };
                    EnableMenuItem(sys, SC_RESTORE, if zoomed { MF_ENABLED } else { MF_GRAYED });
                    EnableMenuItem(sys, SC_MAXIMIZE, if zoomed { MF_GRAYED } else { MF_ENABLED });
                    EnableMenuItem(sys, SC_SIZE, if zoomed { MF_GRAYED } else { MF_ENABLED });
                    EnableMenuItem(sys, SC_MOVE, if zoomed { MF_GRAYED } else { MF_ENABLED });
                    let cmd = TrackPopupMenu(
                        sys,
                        TPM_RETURNCMD | TPM_RIGHTBUTTON,
                        x,
                        y,
                        0,
                        w,
                        null(),
                    );
                    if cmd != 0 {
                        PostMessageW(w, WM_SYSCOMMAND, cmd as usize, 0);
                    }
                }
                return Some(0);
            }
            WM_MOUSEACTIVATE => {
                if self.docked_bar_mode && !self.modal_open && (lp & 0xffff) as u32 == HTCLIENT {
                    // 停靠模式下点击页签或顶栏控件时保持聊天窗在顶栏之上，
                    // 避免宿主临时抢升为前台并向聊天窗标题栏投射向下 DWM 阴影。
                    return Some(MA_NOACTIVATE as isize);
                }
                return None;
            }
            WM_LBUTTONDOWN => {
                self.keyboard_focus = false;
                self.hover_card.hide();
                let hit = self.hit_at_lparam(lp);
                self.pressed = hit;
                if let ui::Hit::Account(vis_i) = hit {
                    let vis = self.visible_indices();
                    if let Some(&idx) = vis.get(vis_i) {
                        let pt = POINT {
                            x: (lp & 0xffff) as i16 as i32,
                            y: ((lp >> 16) & 0xffff) as i16 as i32,
                        };
                        self.drag_start = Some((self.clients[idx].id, pt, vis_i));
                        SetCapture(w);
                    }
                } else if hit != ui::Hit::None && hit != ui::Hit::Caption {
                    SetCapture(w);
                }
                self.redraw_host();
            }
            WM_LBUTTONUP => {
                let hit = self.hit_at_lparam(lp);
                let pressed = std::mem::replace(&mut self.pressed, ui::Hit::None);
                let drag_start = self.drag_start.take();
                let drag_active = self.drag_active.take();
                if GetCapture() == w {
                    ReleaseCapture();
                }
                if let Some((drag_id, target_vis)) = drag_active {
                    let vis = self.visible_indices();
                    if !self.only_unread {
                        if let (Some(from_idx), Some(&to_idx)) =
                            (self.index_of(drag_id), vis.get(target_vis))
                        {
                            if from_idx != to_idx {
                                let item = self.clients.remove(from_idx);
                                self.clients.insert(to_idx, item);
                                self.active_id = Some(drag_id);
                                self.focused_id = Some(drag_id);
                                self.settings.remember(&self.clients);
                                self.save();
                                self.refresh_list();
                                self.layout();
                                return Some(0);
                            }
                        }
                    }
                    self.redraw_host();
                    return Some(0);
                }
                if let Some((drag_id, _, _)) = drag_start {
                    if let ui::Hit::Account(vis_i) = hit {
                        if let Some(&idx) = self.visible_indices().get(vis_i) {
                            if self.clients[idx].id == drag_id {
                                self.select_account(idx);
                                return Some(0);
                            }
                        }
                    }
                }
                if pressed == hit && hit != ui::Hit::None && hit != ui::Hit::Caption {
                    self.activate_hit(hit);
                } else {
                    self.redraw_host();
                }
            }
            WM_LBUTTONDBLCLK => {
                let hit = self.hit_at_lparam(lp);
                if let ui::Hit::Account(vis_i) = hit {
                    let vis = self.visible_indices();
                    if let Some(&idx) = vis.get(vis_i) {
                        if !self.clients[idx].is_docked() {
                            let id = self.clients[idx].id;
                            self.dock_by_id(id);
                        }
                    }
                }
            }
            WM_RBUTTONUP => {
                let hit = self.hit_at_lparam(lp);
                if let ui::Hit::Account(vis_i) = hit {
                    let vis = self.visible_indices();
                    if let Some(&idx) = vis.get(vis_i) {
                        let cid = self.clients[idx].id;
                        self.focused_id = Some(cid);
                        let mut pt = POINT {
                            x: (lp & 0xffff) as i16 as i32,
                            y: ((lp >> 16) & 0xffff) as i16 as i32,
                        };
                        ClientToScreen(w, &mut pt);
                        let anchor = RECT {
                            left: pt.x,
                            top: pt.y,
                            right: pt.x,
                            bottom: pt.y,
                        };
                        self.queue_modal(PendingModal::AccountMenu(cid, Some(anchor)));
                    }
                }
            }
            WM_CAPTURECHANGED => {
                self.pressed = ui::Hit::None;
                self.drag_start = None;
                self.drag_active = None;
                self.redraw_host();
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                self.hover_card.hide();
                let delta = ((wp >> 16) as i16) as f32;
                let l = self.current_layout();
                if l.max_scroll > 0.0 {
                    let step = if m == WM_MOUSEHWHEEL { delta } else { -delta };
                    self.scroll_x = (self.scroll_x + step * 0.75).clamp(0.0, l.max_scroll);
                    self.redraw_host();
                }
            }
            WM_KEYDOWN => {
                if self.handle_keydown(wp as u16) {
                    return Some(0);
                }
                return None;
            }
            WM_SYSKEYDOWN => {
                if self.handle_keydown(wp as u16) {
                    return Some(0);
                }
                return None;
            }
            WM_TIMER if wp == SCAN_TIMER => {
                self.scan();
                self.native_tray.sync(
                    &self.clients,
                    self.settings.hide_client_tray,
                    self.qq_classic_count,
                );
            }
            WM_TIMER if wp == BADGE_TIMER => {
                self.sync_badge_timer(IsWindowVisible(w) != 0, IsIconic(w) != 0, false);
                self.expire_toast_if_due();
                self.sample();
            }
            WM_TIMER if wp == FAST_BADGE_TIMER => {
                KillTimer(w, FAST_BADGE_TIMER);
                self.sample_fast_badge();
            }
            WM_TIMER if wp == TOAST_TIMER => self.clear_toast(),
            WM_DWMSENDICONICTHUMBNAIL => {
                let max_w = ((lp as usize >> 16) & 0xffff) as i32;
                let max_h = (lp as usize & 0xffff) as i32;
                self.handle_dwm_iconic_thumbnail(max_w, max_h);
            }
            WM_DWMSENDICONICLIVEPREVIEWBITMAP => {
                self.handle_dwm_iconic_live_preview();
            }
            WM_TIMER if wp == DOCK_REFIT_TIMER => {
                self.handle_dock_refit_timer();
            }
            WM_TIMER if wp == DOCK_ZORDER_TIMER => {
                self.handle_dock_zorder_timer();
            }
            WM_TIMER if wp == notify::PULSE => {
                self.pulse.tick();
                let bits = self.pulse.state_bits() | ((self.total_unread() as isize) << 8);
                RENDER.with(|c| {
                    if let Ok(mut s) = c.try_borrow_mut() {
                        if let Some(r) = s.as_mut() {
                            r.pulse_bits = bits;
                        }
                    }
                });
                self.update_tray();
            }
            WM_TIMER if wp == notify::TRAY_INPUT => {
                if let Some(i) = self.native_click.poll(&self.clients, &self.tray_flash) {
                    let had_pending = self.clients[i].pending.is_some();
                    self.hide_native_dock_tabs();
                    self.show(Some(i));
                    if had_pending {
                        self.focus_unread(i, false);
                    }
                }
            }
            notify::TRAY_FLASH_READY => {
                self.wake_badge_timer();
                let updates = self.tray_flash.take_updates();
                let mut changed = false;
                for (num, active) in updates {
                    if let Some(i) = self.clients.iter().position(|c| c.number == num) {
                        changed |= self.clients[i].set_tray_flash(active);
                        if active {
                            self.sample_client_now(i);
                        }
                    }
                }
                if changed {
                    self.update_badges();
                }
            }
            notify::PULSE_STATE => {
                return Some(self.pulse.state_bits() | ((self.total_unread() as isize) << 8));
            }
            ui::SYNC_NATIVE_ZORDER => {
                self.sync_native_dock_zorder();
            }
            WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {
                self.hover_card.hide();
                return None;
            }
            WM_ACTIVATE if (wp & 0xffff) as u32 != WA_INACTIVE && (wp >> 16) == 0 => {
                let host_visible = IsWindowVisible(w) != 0;
                let host_iconic = IsIconic(w) != 0;
                if !host_visible || host_iconic {
                    return None;
                }
                let kind = (wp & 0xffff) as u32;
                if let Some(idx) = self.active_native_dock_index() {
                    let hwnd = self.clients[idx].hwnd;
                    let parked = self.clients[idx].parked();
                    let vis = IsWindowVisible(hwnd) != 0;
                    let iconic = IsIconic(hwnd) != 0;
                    let dock_visible_unparked = !parked && vis && !iconic;
                    if should_toggle_minimize_on_taskbar_activate(
                        self.docked_bar_mode,
                        self.modal_open,
                        kind,
                        host_visible,
                        host_iconic,
                        dock_visible_unparked
                            && !MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL).is_null(),
                        kind == WA_ACTIVE
                            && is_cursor_on_taskbar_buttons()
                            && !last_input_was_keyboard(),
                        LAST_FG_WAS_DOCK_PAIR.load(Ordering::Relaxed),
                        self.last_host_restore_at
                            .is_some_and(|t| t.elapsed() < HOST_RESTORE_GUARD),
                    ) || (iconic
                        && self.dock_refit_retries == 0
                        && !self.dock_restoring_from_iconic
                        && !self.modal_open
                        && !parked)
                    {
                        // 先收起聊天窗，等 DefWindowProc 完成激活再最小化宿主。
                        self.prepare_atomic_host_hide();
                        self.host_minimize_pending = true;
                        PostMessageW(w, MINIMIZE_HOST, 0, 0);
                        return None;
                    }
                    let want_activate = kind == WA_ACTIVE && !self.modal_open && !self.keyboard_focus;
                    if kind == WA_CLICKACTIVE || want_activate {
                        LAST_FG_WAS_DOCK_PAIR.store(true, Ordering::Relaxed);
                    }
                    if dock_visible_unparked {
                        self.sync_native_dock_zorder();
                        self.schedule_zorder_settle();
                        if want_activate {
                            self.dock_pending_activate = true;
                            PostMessageW(w, ACTIVATE_DOCK, 0, 0);
                        }
                    } else if parked && !self.host_minimize_pending {
                        self.show_native_dock(idx, false);
                        if want_activate {
                            self.dock_pending_activate = true;
                            PostMessageW(w, ACTIVATE_DOCK, 0, 0);
                        }
                    } else if self.dock_refit_retries > 0 {
                        if want_activate {
                            self.dock_pending_activate = true;
                        }
                        self.sync_native_dock_zorder();
                    }
                    self.redraw_host();
                    return None;
                }
                return None;
            }
            ACTIVATE_DOCK => {
                if self.dock_pending_activate
                    && !self.host_minimize_pending
                    && !self.modal_open
                    && !self.keyboard_focus
                    && IsWindowVisible(w) != 0
                    && IsIconic(w) == 0
                    && GetForegroundWindow() == w
                    && self.active_native_dock_index().is_some_and(|idx| {
                        let c = &self.clients[idx];
                        !c.parked() && IsWindowVisible(c.hwnd) != 0 && IsIconic(c.hwnd) == 0
                    })
                {
                    self.dock_pending_activate = false;
                    self.activate_active_native_dock();
                    self.schedule_zorder_settle();
                }
            }
            MINIMIZE_HOST if self.host_minimize_pending => {
                if IsIconic(w) != 0 {
                    self.handle_host_minimized();
                } else if IsWindowVisible(w) != 0 {
                    self.minimize_host_window();
                }
            }
            badge::RESULT_READY => {
                let mut changed = false;
                let fg = GetForegroundWindow();
                let viewing_active = IsWindowVisible(w) != 0
                    && IsIconic(w) == 0
                    && (fg == w || self.is_active_native_dock_window(fg));
                while let Ok(res) = self.badge_rx.try_recv() {
                    if let Some(c) = self.clients.iter_mut().find(|c| {
                        c.kind == res.kind
                            && c.hwnd as usize == res.hwnd
                            && c.pid == res.pid
                            && c.generation == res.generation
                            && c.native_dock.is_some()
                            && c.valid()
                    }) {
                        if res.badge == badge::Badge::None
                            && viewing_active
                            && self.active_id == Some(c.id)
                            && !c.parked()
                            && c.count == 0
                        {
                            changed |= c.tray_flash;
                            c.tray_flash = false;
                            self.tray_flash.acknowledge(c.number);
                        }
                        let (c_changed, _) = c.set_badge(res.badge);
                        changed |= c_changed;
                    }
                }
                if changed {
                    self.update_badges();
                }
            }
            client::NEXT_UNREAD_MISS => {
                let hwnd = wp;
                let gen = lp as u64;
                if let Some(cur) = self.active_index() {
                    let c = &self.clients[cur];
                    if c.hwnd as usize == hwnd && c.generation == gen {
                        self.next_unread_account_after(Some(cur));
                    }
                }
            }
            client::ACCOUNT_READY => self.apply_accounts(),
            ESC_BLOCKED => {
                let allow = self
                    .last_esc_toast
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(4));
                if allow {
                    self.last_esc_toast = Some(Instant::now());
                    self.show_toast("已拦截 Esc 防止窗口隐藏（关闭请点右上角 ×）");
                }
            }
            WM_SYSCOMMAND
                if self.docked_bar_mode && (wp & 0xfff0) == SC_MINIMIZE as usize && IsIconic(w) == 0 =>
            {
                self.prepare_atomic_host_hide();
                return None;
            }
            WM_SYSCOMMAND
                if self.docked_bar_mode && (wp & 0xfff0) == SC_RESTORE as usize && IsIconic(w) != 0 =>
            {
                self.mark_host_restored();
                self.host_minimize_pending = false;
                self.prewarm_iconic_native_dock();
                return None;
            }
            WM_SYSCOMMAND if self.docked_bar_mode && (wp & 0xfff0) == SC_MAXIMIZE as usize => {
                self.set_stage_maximized(true);
                return Some(0);
            }
            WM_SYSCOMMAND
                if self.docked_bar_mode
                    && (wp & 0xfff0) == SC_RESTORE as usize
                    && IsIconic(w) == 0
                    && self.pseudo_maximized =>
            {
                self.set_stage_maximized(false);
                return Some(0);
            }
            CLIENT_EVENT => self.client_event(wp as u32, lp as HWND),
            WM_ENTERSIZEMOVE => {
                self.resizing = true;
                badge::set_paused(true);
            }
            WM_MOVING => {
                if self.docked_bar_mode && !self.syncing_from_native_dock {
                    let proposed = &mut *(lp as *mut RECT);
                    self.handle_host_moving(proposed);
                    return Some(1);
                }
                return None;
            }
            WM_WINDOWPOSCHANGED => {
                let wp_info = &*(lp as *const WINDOWPOS);
                self.handle_host_pos_changed(wp_info);
                return None;
            }
            HOST_MINIMIZED | WM_SIZE if m == HOST_MINIMIZED || wp as u32 == SIZE_MINIMIZED => {
                if should_handle_host_minimized(m, IsIconic(w) != 0) {
                    self.handle_host_minimized();
                }
            }
            WM_SIZE if wp as u32 != SIZE_MINIMIZED => {
                self.sync_badge_timer(IsWindowVisible(w) != 0, false, false);
                self.expire_toast_if_due();
                if !self.syncing_from_native_dock && !self.host_minimize_pending {
                    let restoring_dock = self.active_native_dock_index().filter(|&idx| {
                        let c = &self.clients[idx];
                        IsWindowVisible(w) != 0
                            && self.dock_refit_retries == 0
                            && (c.parked() || IsIconic(c.hwnd) != 0 || IsWindowVisible(c.hwnd) == 0)
                    });
                    if let Some(idx) = restoring_dock {
                        self.mark_host_restored();
                        // 宿主已主动恢复，解除上一轮最小化的防回弹守卫。
                        self.control_guard = None;
                        self.sync_host_geometry_mode();
                        self.sync_render();
                        self.invalidate_host();
                        UpdateWindow(w);
                        self.show_native_dock(idx, false);
                        if GetForegroundWindow() == w && !self.modal_open && !self.keyboard_focus {
                            self.dock_pending_activate = true;
                            PostMessageW(w, ACTIVATE_DOCK, 0, 0);
                        }
                    } else {
                        self.layout();
                    }
                    if !self.resizing && matches!(wp as u32, SIZE_MAXIMIZED | SIZE_RESTORED) {
                        self.save_window_rect();
                    }
                }
            }
            WM_SHOWWINDOW if wp == 0 => {
                LAST_FG_WAS_DOCK_PAIR.store(false, Ordering::Relaxed);
                self.host_minimize_pending = false;
                self.seam.hide();
                self.cancel_zorder_settle();
                self.park_all_native_docks();
                self.sync_badge_timer(false, IsIconic(w) != 0, false);
                KillTimer(w, FAST_BADGE_TIMER);
                self.hover_card.hide();
                return None;
            }
            WM_SHOWWINDOW => {
                self.sync_badge_timer(true, IsIconic(w) != 0, true);
                PostMessageW(w, RESIZE, 0, 0);
                return None;
            }
            WM_DISPLAYCHANGE => {
                RENDER.with(|cell| {
                    if let Ok(mut s) = cell.try_borrow_mut() {
                        if let Some(r) = s.as_mut() {
                            r.canvas.mark_dcomp_monitor_dirty();
                        }
                    }
                });
                InvalidateRect(w, null(), 0);
                PostMessageW(w, RESIZE, 0, 0);
                return None;
            }
            WM_EXITSIZEMOVE => {
                self.resizing = false;
                badge::set_paused(false);
                self.save_window_rect();
                self.layout();
                self.sync_parked_native_dock_sizes();
                if self.docked_bar_mode && !self.modal_open && GetForegroundWindow() == w {
                    self.activate_active_native_dock();
                } else {
                    self.sync_native_dock_zorder();
                }
                if self.docked_bar_mode {
                    desktop::invalidate_host_iconic_thumbnail(w);
                }
            }
            RESIZE => {
                self.layout();
            }
            WM_DPICHANGED => {
                let r = *(lp as *const RECT);
                let dpi = (wp & 0xffff) as i32;
                let header_px = ui::scale(ui::HEADER_HEIGHT, dpi.max(96));
                if self.docked_bar_mode {
                    let old_dpi = GetDpiForWindow(w).max(96) as i32;
                    let scaled_h = (self.stage_rect.bottom - self.stage_rect.top) * dpi.max(96)
                        / old_dpi;
                    let min_h = ui::scale(ui::MIN_HOST_H, dpi.max(96));
                    self.stage_rect = RECT {
                        left: r.left,
                        top: r.top,
                        right: r.right,
                        bottom: r.top + scaled_h.max(min_h),
                    };
                    self.push_stage_state();
                    self.syncing_from_native_dock = true;
                    SetWindowPos(
                        w,
                        null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        header_px,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    self.syncing_from_native_dock = false;
                } else {
                    SetWindowPos(
                        w,
                        null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
                RENDER.with(|cell| {
                    if let Ok(mut s) = cell.try_borrow_mut() {
                        if let Some(r) = s.as_mut() {
                            r.canvas.mark_dcomp_monitor_dirty();
                        }
                    }
                });
                self.layout();
                self.taskbar_badge.reapply(w, self.total_unread());
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED => self.theme(),
            WM_CLOSE => {
                self.hide_to_tray(wp == BOSS_KEY_HOTKEY_ID as usize);
            }
            WM_ENDSESSION if wp != 0 => {
                self.release();
            }
            desktop::OPEN_ACCOUNT => {
                self.open_unread_account(desktop::decode_client_id(wp, lp));
            }
            desktop::TRAY => match desktop::parse_tray_callback(self.tray_v4, wp, lp) {
                desktop::TrayEvent::DoubleClick => {
                    self.tray_popup.hide();
                    let window_ms = tray_dblclick_window_ms(GetDoubleClickTime());
                    let _ = should_ignore_tray_click(
                        WM_LBUTTONDBLCLK,
                        Instant::now(),
                        &mut self.last_tray_open,
                        &mut self.skip_next_tray_up,
                        window_ms,
                    );
                    return Some(0);
                }
                desktop::TrayEvent::Select { from_nin_select } => {
                    self.tray_popup.hide();
                    let now = Instant::now();
                    // v4 下单次左键点击会连续发 WM_LBUTTONUP + NIN_SELECT，仅跳过紧随其后的 NIN_SELECT。
                    if from_nin_select {
                        let dup = self.last_tray_lbuttonup.is_some_and(|last| {
                            now.saturating_duration_since(last) < Duration::from_millis(80)
                        });
                        if dup {
                            return Some(0);
                        }
                    } else {
                        // 在双击防抖前记录时间戳，保证被吞掉的双击余振 UP 之后的配对 NIN_SELECT 也会被去重。
                        self.last_tray_lbuttonup = Some(now);
                    }
                    let window_ms = tray_dblclick_window_ms(GetDoubleClickTime());
                    if should_ignore_tray_click(
                        WM_LBUTTONUP,
                        now,
                        &mut self.last_tray_open,
                        &mut self.skip_next_tray_up,
                        window_ms,
                    ) {
                        return Some(0);
                    }
                    self.open_from_tray();
                }
                desktop::TrayEvent::ContextMenu => {
                    self.tray_popup.hide();
                    self.queue_modal(PendingModal::TrayMenu);
                }
                desktop::TrayEvent::PopupOpen(fallback_pt) => {
                    if self.modal_open {
                        self.tray_popup.hide();
                    } else {
                        let unread = self.unread_items();
                        if unread.is_empty() {
                            self.tray_popup.hide();
                        } else if !self.tray_popup.show(
                            w,
                            self.dark,
                            unread,
                            desktop::tray_icon_rect(w),
                            fallback_pt.map(|(x, y)| POINT { x, y }),
                        ) {
                            self.tray_popup_available = false;
                            self.update_tray();
                        }
                    }
                }
                desktop::TrayEvent::PopupClose => {
                    self.tray_popup.notify_popup_close();
                }
                desktop::TrayEvent::BalloonClick => {
                    if let Some(cid) = self.last_balloon_client_id {
                        self.open_unread_account(cid);
                    } else {
                        self.open_from_tray();
                    }
                }
                desktop::TrayEvent::Ignore => (),
            },
            _ if m == self.taskbar_btn && m != 0 => {
                self.taskbar_badge.reapply(w, self.total_unread());
            }
            _ if m == self.taskbar && m != 0 => {
                let unread = self.unread_items();
                // 重建托盘时先尝试修改现有图标，避免重复创建图标，也不抢占前台焦点。
                if desktop::tray(
                    w,
                    NIM_MODIFY,
                    &unread,
                    self.pulse.icon(),
                    self.use_custom_tray_popup(),
                ) {
                    self.tray = true;
                    self.tray_v4 = desktop::tray_set_version_v4(w);
                    if self.tray_v4 && !unread.is_empty() && self.tray_popup_available {
                        let _ = desktop::tray(w, NIM_MODIFY, &unread, self.pulse.icon(), true);
                    }
                } else {
                    let (added, v4) = desktop::tray_add(w, &unread, self.pulse.icon());
                    self.tray = added;
                    self.tray_v4 = v4;
                }
                self.hide_native_dock_tabs();
                self.native_tray.force_refresh();
                self.native_tray.sync(
                    &self.clients,
                    self.settings.hide_client_tray,
                    self.qq_classic_count,
                );
                self.taskbar_badge.reapply(w, self.total_unread());
                if !self.tray && IsWindowVisible(w) == 0 {
                    ShowWindow(w, SW_SHOWNOACTIVATE);
                    self.layout();
                    self.show_toast("系统托盘暂不可用，主窗口已保持可见");
                }
            }
            _ if m == self.shell && m != 0 && wp as u32 == HSHELL_WINDOWCREATED => {
                if self
                    .clients
                    .iter()
                    .any(|c| c.native_dock.is_some() && c.hwnd == lp as HWND)
                {
                    self.taskbar_badge.set_tab(lp as HWND, false);
                }
            }
            _ if m == self.shell && m != 0 && wp as u32 == (HSHELL_REDRAW | HSHELL_HIGHBIT) => {
                self.client_event(m, lp as HWND);
            }
            _ => return None,
        }
        Some(0)
    }
}
