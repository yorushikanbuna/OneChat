use super::*;
use crate::app::tray_badge::{should_ignore_tray_click, tray_dblclick_window_ms};

impl App {
    pub(super) unsafe fn event(&mut self, m: u32, wp: usize, lp: isize) -> Option<isize> {
        let w = self.host;
        if m != 0 && m == self.shell {
            self.wake_badge_timer();
        }
        match m {
            WM_HOTKEY if wp == BOSS_KEY_HOTKEY_ID as usize && self.boss_key_registered => {
                if IsWindowVisible(w) != 0 && IsIconic(w) == 0 {
                    PostMessageW(w, WM_CLOSE, BOSS_KEY_HOTKEY_ID as usize, 0);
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
            ui::RAIL_SELECT => {
                let vis = self.visible_indices();
                if let Some(&idx) = vis.get(wp) {
                    self.select_account(idx);
                }
            }
            ui::RAIL_RCLICK => {
                let pt = POINT {
                    x: (lp & 0xffff) as i16 as i32,
                    y: ((lp >> 16) & 0xffff) as i16 as i32,
                };
                let anchor = RECT {
                    left: pt.x,
                    top: pt.y,
                    right: pt.x,
                    bottom: pt.y,
                };
                if wp == usize::MAX {
                    self.queue_modal(PendingModal::RailMoreMenu(anchor));
                } else {
                    let vis = self.visible_indices();
                    if let Some(&idx) = vis.get(wp) {
                        let cid = self.clients[idx].id;
                        self.focused_id = Some(cid);
                        self.queue_modal(PendingModal::AccountMenu(cid, Some(anchor)));
                    }
                }
            }
            ui::RAIL_ADD => self.queue_modal(PendingModal::AddDialog),
            ui::RAIL_MORE => {
                let pt = POINT {
                    x: (lp & 0xffff) as i16 as i32,
                    y: ((lp >> 16) & 0xffff) as i16 as i32,
                };
                let anchor = RECT {
                    left: pt.x,
                    top: pt.y,
                    right: pt.x,
                    bottom: pt.y,
                };
                self.queue_modal(PendingModal::RailMoreMenu(anchor));
            }
            ui::RAIL_RESET_FILTER => {
                self.only_unread = false;
                self.redraw_host();
            }
            ui::RAIL_REORDER => {
                if !self.only_unread {
                    let vis = self.visible_indices();
                    if let (Some(&from_idx), Some(&to_idx)) = (vis.get(wp), vis.get(lp as usize)) {
                        if from_idx != to_idx {
                            let item = self.clients.remove(from_idx);
                            let id = item.id;
                            self.clients.insert(to_idx, item);
                            self.active_id = Some(id);
                            self.focused_id = Some(id);
                            self.settings.remember(&self.clients);
                            self.save();
                            self.refresh_list();
                            self.layout();
                        }
                    }
                }
            }
            ui::RAIL_HOVER => {
                self.rail_hover_vis = if wp == usize::MAX { None } else { Some(wp) };
                self.update_hover_card();
            }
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
                    5 => self.current_layout().side_px as isize,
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
                    10 => RENDER.with(|c| {
                        c.try_borrow()
                            .ok()
                            .and_then(|s| s.as_ref().map(|r| r.canvas.is_glass_host() as isize))
                            .unwrap_or(0)
                    }),
                    _ => 0,
                };
                return Some(res);
            }
            ui::QUERY_HIT_POINT => {
                let hit = match wp {
                    1 => ui::Hit::Account(lp as usize),
                    2 => ui::Hit::Add,
                    3 => ui::Hit::Filter,
                    4 => ui::Hit::NextUnread,
                    5 => ui::Hit::Settings,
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
                if self.client_drag.is_some() {
                    self.tick_client_drag();
                    return Some(0);
                }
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
                    if matches!(hit, ui::Hit::Account(_)) || !self.tile_scales.is_empty() {
                        self.start_anim();
                    }
                    self.redraw_host();
                    self.update_hover_card();
                }
            }
            WM_MOUSELEAVE => {
                self.hover_card.hide();
                if self.hover != ui::Hit::None {
                    self.hover = ui::Hit::None;
                    if !self.tile_scales.is_empty() {
                        self.start_anim();
                    }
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
                ShowWindow(
                    w,
                    if IsZoomed(w) != 0 {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
                return Some(0);
            }
            WM_NCRBUTTONUP if wp == HTCAPTION as usize => {
                let x = (lp & 0xffff) as i16 as i32;
                let y = ((lp >> 16) & 0xffff) as i16 as i32;
                let sys = GetSystemMenu(w, 0);
                if !sys.is_null() {
                    let zoomed = IsZoomed(w) != 0;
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
            WM_LBUTTONDOWN => {
                self.keyboard_focus = false;
                self.hover_card.hide();
                let hit = self.hit_at_lparam(lp);
                self.pressed = hit;
                if matches!(hit, ui::Hit::Account(_)) {
                    self.start_anim();
                }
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
                if self.client_drag.is_some() {
                    self.finish_client_drag();
                    return Some(0);
                }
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
                    if let ui::Hit::Account(_) = hit {
                        if let Some(idx) = self.index_of(drag_id) {
                            self.select_account(idx);
                            return Some(0);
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
                        if self.clients[idx].embedded.is_none() {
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
            WM_MOUSEWHEEL => {
                self.hover_card.hide();
                let delta = ((wp >> 16) as i16) as f32;
                let l = self.current_layout();
                if l.max_scroll > 0.0 {
                    self.scroll_y = (self.scroll_y - delta * 0.4).clamp(0.0, l.max_scroll);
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
            WM_TIMER if wp == ANIM_TIMER => self.tick_anim(),
            WM_TIMER if wp == CLIENT_DRAG_TIMER => self.tick_client_drag(),
            WM_TIMER if wp == DBLCLK_MAX_TIMER => self.finish_pane_dblclk_maximize(),
            WM_TIMER if wp == PARK_TIMER => {
                KillTimer(w, PARK_TIMER);
                if IsIconic(w) != 0 || IsWindowVisible(w) == 0 {
                    self.sync_surfaces();
                }
            }
            WM_TIMER if wp == FIT_TIMER => {
                self.refit_embedded();
                self.hide_qq_tabs();
            }
            WM_TIMER if wp == UPDATE_DELAY_TIMER => {
                KillTimer(w, UPDATE_DELAY_TIMER);
                if self.settings.auto_check_update {
                    self.start_update_check(false);
                }
            }
            WM_TIMER if wp == UPDATE_PERIOD_TIMER => {
                if self.settings.auto_check_update {
                    self.start_update_check(false);
                }
            }
            updater::UPDATE_EVENT => self.handle_update_events(),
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
                    self.clients[i].hide_qq_tab(&mut self.taskbar_badge, true);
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
                    if let Some(c) = self.clients.iter_mut().find(|c| c.number == num) {
                        if c.set_tray_flash(active) {
                            changed = true;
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
            WM_TIMER if wp == QQ_PULSE_TIMER => self.run_qq_tsf_pulse(),
            WM_TIMER if wp == QQ_CURTAIN_TIMER => self.clear_qq_curtain(),
            WM_TIMER if wp == RAIL_REVEAL_TIMER => {
                KillTimer(w, RAIL_REVEAL_TIMER);
                self.sync_rail_overlay();
            }
            QQ_TSF_PULSE => self.run_qq_tsf_pulse(),
            WM_ACTIVATE if self.in_qq_pulse => return Some(0),
            WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {
                self.clear_qq_curtain();
                self.hover_card.hide();
                self.deactivate_all();
                return None;
            }
            WM_ACTIVATE if (wp & 0xffff) as u32 != WA_INACTIVE && (wp >> 16) == 0 => {
                if self.current().is_some_and(|c| c.parked())
                    && IsWindowVisible(w) != 0
                    && IsIconic(w) == 0
                {
                    self.layout_inner(false);
                }
                if self.focus_current_client(true) {
                    self.schedule_qq_tsf_pulse();
                    return Some(0);
                }
                return None;
            }
            WM_SETFOCUS if self.in_qq_pulse => return Some(0),
            WM_SETFOCUS => {
                if self.focus_current_client(false) {
                    if self.current().is_some_and(|c| c.qq_tsf_dirty()) {
                        self.schedule_qq_tsf_pulse();
                    }
                    return Some(0);
                }
                return None;
            }
            badge::RESULT_READY => {
                let mut changed = false;
                while let Ok(res) = self.badge_rx.try_recv() {
                    if let Some(c) = self.clients.iter_mut().find(|c| {
                        c.kind == res.kind
                            && c.hwnd as usize == res.hwnd
                            && c.pid == res.pid
                            && c.generation == res.generation
                            && c.embedded.as_ref().is_some_and(|e| e.pane as usize == res.pane)
                            && c.valid()
                    }) {
                        let (c_changed, _) = c.set_badge(res.badge);
                        changed |= c_changed;
                    }
                }
                if changed {
                    self.update_badges();
                }
            }
            badge::READY | badge::QQ_READY => {
                let kind = if m == badge::QQ_READY {
                    Kind::Qq
                } else {
                    Kind::WeChat
                };
                if let Some(c) = self.clients.iter_mut().find(|c| {
                    c.kind == kind
                        && c.embedded.as_ref().is_some_and(|e| e.pane as usize == wp)
                        && c.valid()
                }) {
                    let (changed, _) = c.set_badge(badge::Badge::from_lparam(lp));
                    if changed {
                        self.update_badges();
                    }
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
            client::PANE_CLICK => self.handle_pane_click(wp as HWND, lp),
            client::PANE_INPUT => self.handle_pane_input(wp as HWND),
            ESC_BLOCKED => {
                let allow = self
                    .last_esc_toast
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(4));
                if allow {
                    self.last_esc_toast = Some(Instant::now());
                    self.show_toast("已拦截 Esc 防止窗口隐藏（关闭请点右上角 ×）");
                }
            }
            WM_SYSCOMMAND if (wp & 0xfff0) == SC_RESTORE as usize && IsIconic(w) != 0 => {
                KillTimer(w, PARK_TIMER);
                self.sync_surfaces_for_restore();
                self.mark_host_reveal();
                return None;
            }
            CLIENT_EVENT if self.in_qq_pulse => return Some(0),
            CLIENT_EVENT => self.client_event(wp as u32, lp as HWND),
            WM_ENTERSIZEMOVE => {
                self.clear_qq_curtain();
                self.resizing = true;
                badge::set_paused(true);
                KillTimer(w, FIT_TIMER);
            }
            WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                self.sync_badge_timer(IsWindowVisible(w) != 0, true, false);
                self.clear_host_reveal();
                self.clear_qq_curtain();
                KillTimer(w, FAST_BADGE_TIMER);
                self.clear_toast();
                self.hover_card.hide();
                self.rail_overlay.hide();
                if GetFocus() != w {
                    SetFocus(w);
                }
                self.deactivate_all();
                // 延迟 220ms 离屏停靠，避免最小化动画首帧就抽走 QQ/微信画面造成白壳闪烁。
                SetTimer(w, PARK_TIMER, 220, None);
                self.taskbar_badge.reapply(w, self.total_unread());
            }
            WM_SIZE if wp as u32 != SIZE_MINIMIZED => {
                self.sync_badge_timer(IsWindowVisible(w) != 0, false, false);
                self.clear_qq_curtain();
                KillTimer(w, PARK_TIMER);
                self.expire_toast_if_due();
                let restored = self.layout_inner(false);
                if !self.resizing && matches!(wp as u32, SIZE_MAXIMIZED | SIZE_RESTORED) {
                    self.save_window_rect();
                    if (restored || GetFocus() == w) && (GetActiveWindow() == w || GetFocus() == w) {
                        self.focus_current_client(true);
                        self.schedule_qq_tsf_pulse();
                    }
                }
            }
            WM_MOVE if !self.resizing && self.client_drag.is_none() && IsIconic(w) == 0 => {
                self.clear_qq_curtain();
                self.sync_client_positions();
                self.rail_overlay.sync_pos(w);
                return None;
            }
            WM_WINDOWPOSCHANGED => {
                self.rail_overlay.sync_pos(w);
                return None;
            }
            WM_SHOWWINDOW if wp == 0 => {
                self.sync_badge_timer(false, IsIconic(w) != 0, false);
                self.clear_host_reveal();
                self.clear_qq_curtain();
                KillTimer(w, FIT_TIMER);
                KillTimer(w, FAST_BADGE_TIMER);
                self.hover_card.hide();
                self.rail_overlay.hide();
                SetTimer(w, PARK_TIMER, 220, None);
                return None;
            }
            WM_SHOWWINDOW => {
                self.sync_badge_timer(true, IsIconic(w) != 0, true);
                KillTimer(w, PARK_TIMER);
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
                self.layout_inner(false);
                if let Some(c) = self.current() {
                    c.force_sync_screen_pos();
                }
            }
            RESIZE => {
                self.layout_inner(false);
            }
            WM_DPICHANGED => {
                self.clear_qq_curtain();
                let r = *(lp as *const RECT);
                SetWindowPos(
                    w,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                RENDER.with(|cell| {
                    if let Ok(mut s) = cell.try_borrow_mut() {
                        if let Some(r) = s.as_mut() {
                            r.canvas.mark_dcomp_monitor_dirty();
                        }
                    }
                });
                self.layout_inner(false);
                self.taskbar_badge.reapply(w, self.total_unread());
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED => self.theme(),
            WM_CLOSE => {
                self.clear_host_reveal();
                self.clear_qq_curtain();
                KillTimer(w, FAST_BADGE_TIMER);
                KillTimer(w, FIT_TIMER);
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
                    self.rail_overlay.hide();
                    let cur_focus = GetFocus();
                    let focus_hung = !cur_focus.is_null()
                        && (IsHungAppWindow(cur_focus) != 0
                            || self.clients.iter().any(|c| {
                                c.embedded.is_some()
                                    && c.valid()
                                    && (cur_focus == c.hwnd || IsChild(c.hwnd, cur_focus) != 0)
                                    && (c.hidden_by_close()
                                        || IsHungAppWindow(c.hwnd) != 0
                                        || !badge::pause_guard_for(
                                            c.hwnd as usize,
                                            Duration::ZERO,
                                        )
                                        .is_drained())
                            }));
                    if cur_focus != w && !focus_hung {
                        SetFocus(w);
                    }
                    self.deactivate_all();
                    let has_blocked_child = self.has_blocked_hidden_client();
                    self.control_guard = Some(Instant::now());
                    if has_blocked_child {
                        // 有子窗正卡在 PrintWindow 内时，同步 ShowWindow(SW_HIDE) 会经隐式输入队列等待该子窗。
                        SetWindowPos(
                            w,
                            null_mut(),
                            0,
                            0,
                            0,
                            0,
                            SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    } else {
                        ShowWindow(w, SW_HIDE);
                    }
                    self.sync_badge_timer(false, IsIconic(w) != 0, false);
                } else if wp == BOSS_KEY_HOTKEY_ID as usize {
                    ShowWindow(w, SW_MINIMIZE);
                    self.sync_badge_timer(true, true, false);
                } else {
                    self.command(desktop::EXIT, 0);
                }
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
                self.hide_qq_tabs();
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
                if let Some(c) = self.clients.iter().find(|c| c.hwnd == lp as HWND) {
                    c.hide_qq_tab(&mut self.taskbar_badge, true);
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
