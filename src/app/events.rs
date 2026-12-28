mod dispatch;

use super::*;

impl App {
    pub(super) unsafe fn client_event(&mut self, event: u32, hwnd: HWND) {
        if hwnd.is_null() || self.native_dock_event(event, hwnd) {
            return;
        }
        if event == self.shell {
            if let Some(i) = notify::tray_owner(&self.clients, hwnd) {
                let c = &mut self.clients[i];
                if !c.flash {
                    c.flash = true;
                    c.notify();
                    self.update_badges();
                }
            }
        }
    }

    pub(super) unsafe fn activate_hit(&mut self, hit: ui::Hit) {
        match hit {
            ui::Hit::Account(vis_i) => {
                let vis = self.visible_indices();
                if let Some(&idx) = vis.get(vis_i) {
                    self.select_account(idx);
                }
            }
            ui::Hit::NoUnreadReset => {
                self.only_unread = false;
                self.redraw_host();
            }
            ui::Hit::Add => self.queue_modal(PendingModal::AddDialog),
            ui::Hit::More => {
                if let Some(anchor) = self.screen_rect_for(ui::Hit::More) {
                    self.queue_modal(PendingModal::TabMoreMenu(anchor));
                }
            }
            ui::Hit::ScrollBack | ui::Hit::ScrollForward => {
                let step = if hit == ui::Hit::ScrollBack { -1.0 } else { 1.0 };
                self.scroll_x = (self.scroll_x + step * ui::ACCOUNT_TAB_WIDTH)
                    .clamp(0.0, self.current_layout().max_scroll);
                self.redraw_host();
            }
            ui::Hit::WinMin => {
                self.request_host_minimize(false);
            }
            ui::Hit::WinMax => {
                self.toggle_stage_maximize();
            }
            ui::Hit::WinClose => {
                PostMessageW(self.host, WM_CLOSE, 0, 0);
            }
            ui::Hit::HeroPrimary => {
                if self.current().is_some() {
                    if let Some(id) = self.active_id {
                        self.dock_by_id(id);
                    }
                } else {
                    self.queue_modal(PendingModal::AddDialog);
                }
            }
            ui::Hit::HeroSecondary => {
                if self.current().is_some() {
                    self.dock_all();
                } else {
                    self.manual_scan();
                }
            }
            ui::Hit::HeroLink => {
                if let Some(id) = self.active_id {
                    self.locate_by_id(id);
                }
            }
            ui::Hit::None | ui::Hit::Caption => {}
        }
    }

    pub(super) unsafe fn command(&mut self, id: usize, _code: u32) {
        let host = self.host;
        match id {
            ui::DOCK_ALL => self.dock_all(),
            ui::LAUNCH => self.queue_modal(PendingModal::AddDialog),
            ui::SCAN => self.manual_scan(),
            ui::MENU => self.queue_modal(PendingModal::SettingsDialog),
            ui::MANAGE_WINDOWS => self.queue_modal(PendingModal::ManageDialog),
            ui::SHORTCUTS => self.queue_modal(PendingModal::ShortcutsDialog),
            ui::NOTE => {
                if let Some(cid) = self.focused_id.or(self.active_id) {
                    self.queue_modal(PendingModal::RenameAccount(cid));
                }
            }
            ui::LOCATE => {
                if let Some(cid) = self.active_id {
                    self.locate_by_id(cid);
                }
            }
            ui::DOCK => {
                if let Some(cid) = self.active_id {
                    self.dock_by_id(cid);
                }
            }
            ui::POP => {
                if let Some(cid) = self.active_id {
                    self.pop_by_id(cid);
                }
            }
            ui::PIN_FIRST => {
                if let Some(cid) = self.focused_id.or(self.active_id) {
                    self.pin_first_by_id(cid);
                }
            }
            ui::FILTER_UNREAD => {
                self.only_unread = !self.only_unread;
                self.redraw_host();
                self.show_toast(if self.only_unread {
                    "仅显示有未读的账号"
                } else {
                    "已显示全部账号"
                });
            }
            ui::NEXT_UNREAD => self.trigger_next_unread(),
            ui::WIN_MIN => {
                self.request_host_minimize(false);
            }
            ui::WIN_MAX => {
                self.toggle_stage_maximize();
            }
            ui::WIN_CLOSE => {
                PostMessageW(host, WM_CLOSE, 0, 0);
            }
            desktop::OPEN => self.open_from_tray(),
            desktop::RESTORE_NORMAL => self.show(None),
            desktop::RESTORE_NATIVE_TRAYS => {
                self.native_tray.restore_all();
                self.settings.hide_client_tray = false;
                self.save();
                if IsWindowVisible(host) != 0 && IsIconic(host) == 0 {
                    self.show_toast("已恢复全部原生托盘图标并关闭自动隐藏");
                }
            }
            desktop::OPEN_UNREAD => self.open_unread_explicit(),
            desktop::EXIT => {
                self.save_window_rect();
                if self.release() {
                    DeregisterShellHookWindow(host);
                    self.pulse.sync(host, false);
                    self.taskbar_badge.sync(host, 0);
                    self.tray_popup.hide();
                    if self.tray {
                        desktop::tray(host, NIM_DELETE, &[], self.pulse.icon(), false);
                    }
                    DestroyWindow(host);
                }
            }
            desktop::AUTOSTART => {
                if let Err(e) = desktop::toggle_startup() {
                    self.show_toast(format!("自启设置未更改：{e}"));
                }
            }
            desktop::SYSTEM..=desktop::DARK => {
                self.settings.theme = id;
                self.theme();
                self.save();
            }
            _ => (),
        }
    }

    fn tab_stops(&self) -> Vec<ui::Hit> {
        let mut stops = Vec::new();
        stops.push(ui::Hit::More);
        let vis = self.visible_indices();
        if !vis.is_empty() {
            let focus_vis = self
                .focused_id
                .and_then(|fid| vis.iter().position(|&i| self.clients[i].id == fid))
                .unwrap_or(0);
            stops.push(ui::Hit::Account(focus_vis));
        } else if self.only_unread {
            stops.push(ui::Hit::NoUnreadReset);
        }
        stops.push(ui::Hit::Add);
        if self.current().is_none_or(|c| !c.is_docked()) {
            stops.push(ui::Hit::HeroPrimary);
            if self.current().is_none()
                || self.clients.iter().filter(|c| !c.is_docked()).count() > 1
            {
                stops.push(ui::Hit::HeroSecondary);
            }
            if self.current().is_some() {
                stops.push(ui::Hit::HeroLink);
            }
        }
        stops
    }

    unsafe fn quick_switch_account(&mut self, vis_index: usize) -> bool {
        if let Some(&idx) = self.visible_indices().get(vis_index) {
            self.select_account(idx);
            true
        } else {
            false
        }
    }

    unsafe fn handle_keydown(&mut self, vk: u16) -> bool {
        let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
        let shift = GetKeyState(VK_SHIFT as i32) < 0;
        let alt = GetKeyState(VK_MENU as i32) < 0;
        let win = GetKeyState(VK_LWIN as i32) < 0 || GetKeyState(VK_RWIN as i32) < 0;
        if let Some(idx) = quick_switch_index(u32::from(vk), ctrl, alt || shift || win) {
            return self.quick_switch_account(idx);
        }
        if alt {
            match vk {
                0x55 /* 'U' */ => {
                    self.command(ui::FILTER_UNREAD, 0);
                    return true;
                }
                VK_DOWN => {
                    self.command(ui::NEXT_UNREAD, 0);
                    return true;
                }
                _ => {}
            }
        }
        match vk {
            VK_TAB => {
                self.keyboard_focus = true;
                let stops = self.tab_stops();
                if let Some(pos) = stops.iter().position(|&h| h == self.focus) {
                    let next = if shift {
                        (pos + stops.len() - 1) % stops.len()
                    } else {
                        (pos + 1) % stops.len()
                    };
                    self.focus = stops[next];
                } else if let Some(&first) = stops.first() {
                    self.focus = first;
                }
                self.redraw_host();
                true
            }
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => {
                self.keyboard_focus = true;
                let vis = self.visible_indices();
                if vis.is_empty() {
                    return false;
                }
                let cur_vis = match self.focus {
                    ui::Hit::Account(i) if i < vis.len() => i,
                    _ => self
                        .focused_id
                        .and_then(|fid| vis.iter().position(|&idx| self.clients[idx].id == fid))
                        .unwrap_or(0),
                };
                let next_vis = if matches!(vk, VK_LEFT | VK_UP) {
                    cur_vis.saturating_sub(1)
                } else {
                    (cur_vis + 1).min(vis.len() - 1)
                };
                if ctrl && !self.only_unread && next_vis != cur_vis {
                    let from = vis[cur_vis];
                    let to = vis[next_vis];
                    let item = self.clients.remove(from);
                    let id = item.id;
                    self.clients.insert(to, item);
                    self.focused_id = Some(id);
                    self.focus = ui::Hit::Account(next_vis);
                    self.ensure_visible_tab(next_vis);
                    self.settings.remember(&self.clients);
                    self.save();
                    self.refresh_list();
                    self.layout();
                    return true;
                }
                // 方向键仅移动焦点，绝不自动切换当前账号。
                self.focused_id = Some(self.clients[vis[next_vis]].id);
                self.focus = ui::Hit::Account(next_vis);
                self.ensure_visible_tab(next_vis);
                self.redraw_host();
                self.update_hover_card();
                true
            }
            VK_RETURN | VK_SPACE => {
                self.keyboard_focus = true;
                let target = self.focus;
                self.activate_hit(target);
                true
            }
            VK_F2 => {
                if let Some(cid) = self.focused_id.or(self.active_id) {
                    self.queue_modal(PendingModal::RenameAccount(cid));
                    return true;
                }
                false
            }
            VK_F5 => {
                self.manual_scan();
                true
            }
            VK_F10 if shift => {
                if let ui::Hit::Account(vis_i) = self.focus {
                    let vis = self.visible_indices();
                    if let Some(&idx) = vis.get(vis_i) {
                        let cid = self.clients[idx].id;
                        let anchor = self.screen_rect_for(ui::Hit::Account(vis_i));
                        self.queue_modal(PendingModal::AccountMenu(cid, anchor));
                        return true;
                    }
                }
                false
            }
            VK_ESCAPE => {
                if self.keyboard_focus {
                    self.keyboard_focus = false;
                    self.redraw_host();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    unsafe fn hit_at_lparam(&self, lp: isize) -> ui::Hit {
        let l = self.current_layout();
        let x = (lp & 0xffff) as i16 as f32 * 96.0 / l.dpi as f32;
        let y = ((lp >> 16) & 0xffff) as i16 as f32 * 96.0 / l.dpi as f32;
        l.hit_test_dip(x, y)
    }
}

unsafe fn handle_nchittest(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let _ = DefWindowProcW(w, m, wp, lp);
    let zoomed = IsZoomed(w) != 0;
    let bar_mode = ui::is_host_bar_mode();
    let pseudo_max = ui::is_host_pseudo_maximized();
    let mut pt = POINT {
        x: (lp & 0xffff) as i16 as i32,
        y: ((lp >> 16) & 0xffff) as i16 as i32,
    };
    ScreenToClient(w, &mut pt);
    let cr = ui::rect(w);
    let dpi = GetDpiForWindow(w).max(96) as i32;
    let border = ui::scale(6, dpi).max(6);
    let corner = ui::scale(12, dpi).max(12);

    if bar_mode {
        // 40 DIP 顶栏高度固定：仅在非伪最大化时允许左右边缘调宽，上下/四角缩放交给聊天窗边框。
        if !pseudo_max && !zoomed {
            if pt.x >= 0 && pt.x < border {
                return HTLEFT as isize;
            }
            if pt.x >= cr.right - border && pt.x < cr.right {
                return HTRIGHT as isize;
            }
        }
    } else if !zoomed {
        let left = pt.x >= 0 && pt.x < border;
        let right = pt.x >= cr.right - border && pt.x < cr.right;
        let top = pt.y >= 0 && pt.y < border;
        let bottom = pt.y >= cr.bottom - border && pt.y < cr.bottom;
        if top && pt.x < corner {
            return HTTOPLEFT as isize;
        }
        if top && pt.x >= cr.right - corner {
            return HTTOPRIGHT as isize;
        }
        if bottom && pt.x < corner {
            return HTBOTTOMLEFT as isize;
        }
        if bottom && pt.x >= cr.right - corner {
            return HTBOTTOMRIGHT as isize;
        }
        if top {
            return HTTOP as isize;
        }
        if bottom {
            return HTBOTTOM as isize;
        }
        if left {
            return if pt.y < corner {
                HTTOPLEFT
            } else if pt.y >= cr.bottom - corner {
                HTBOTTOMLEFT
            } else {
                HTLEFT
            } as isize;
        }
        if right {
            return if pt.y < corner {
                HTTOPRIGHT
            } else if pt.y >= cr.bottom - corner {
                HTBOTTOMRIGHT
            } else {
                HTRIGHT
            } as isize;
        }
    }

    let hit = RENDER.with(|cell| {
        if let Ok(state) = cell.try_borrow() {
            if let Some(r) = state.as_ref() {
                let x = pt.x as f32 * 96.0 / r.layout.dpi.max(96) as f32;
                let y = pt.y as f32 * 96.0 / r.layout.dpi.max(96) as f32;
                return r.layout.hit_test_dip(x, y);
            }
        }
        ui::Hit::None
    });

    match hit {
        ui::Hit::WinMax => HTMAXBUTTON as isize,
        ui::Hit::Caption => HTCAPTION as isize,
        _ => HTCLIENT as isize,
    }
}

pub(crate) unsafe extern "system" fn winproc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    match m {
        WM_DESTROY => {
            UnregisterHotKey(w, BOSS_KEY_HOTKEY_ID);
            PostQuitMessage(0);
            return 0;
        }
        WM_ERASEBKGND | WM_QUERYENDSESSION => return 1,
        WM_NCCALCSIZE if wp != 0 => {
            let params = &mut *(lp as *mut NCCALCSIZE_PARAMS);
            let dpi = GetDpiForWindow(w).max(96);
            if IsZoomed(w) != 0 {
                let fx = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi)
                    + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                let fy = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
                    + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                params.rgrc[0].left += fx;
                params.rgrc[0].right -= fx;
                params.rgrc[0].top += fy;
                params.rgrc[0].bottom -= fy;
            }
            return 0;
        }
        WM_NCPAINT => {
            UpdateWindow(w);
            return 0;
        }
        WM_NCACTIVATE if IsIconic(w) == 0 => return 1,
        WM_SETTEXT => {
            let style = GetWindowLongW(w, GWL_STYLE) as u32;
            if style & WS_VISIBLE != 0 {
                SetWindowLongW(w, GWL_STYLE, (style & !WS_VISIBLE) as i32);
                let res = DefWindowProcW(w, m, wp, lp);
                SetWindowLongW(w, GWL_STYLE, style as i32);
                return res;
            }
            return DefWindowProcW(w, m, wp, lp);
        }
        WM_NCHITTEST => return handle_nchittest(w, m, wp, lp),
        WM_GETMINMAXINFO => {
            let dpi = GetDpiForWindow(w).max(96) as i32;
            let fx = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi as u32)
                + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi as u32);
            let fy = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi as u32)
                + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi as u32);
            let info = &mut *(lp as *mut MINMAXINFO);
            let min_w = ui::scale(ui::min_host_width(), dpi);
            if ui::is_host_bar_mode() {
                let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
                info.ptMinTrackSize = POINT {
                    x: min_w,
                    y: header_px,
                };
                info.ptMaxTrackSize.y = header_px;
            } else {
                info.ptMinTrackSize = POINT {
                    x: min_w,
                    y: ui::scale(ui::MIN_HOST_H, dpi),
                };
            }
            let mon = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                let work = mi.rcWork;
                let full = mi.rcMonitor;
                info.ptMaxPosition = POINT {
                    x: (work.left - full.left) - fx,
                    y: (work.top - full.top) - fy,
                };
                info.ptMaxSize = POINT {
                    x: (work.right - work.left) + fx * 2,
                    y: (work.bottom - work.top) + fy * 2,
                };
            }
            return 0;
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            RENDER.with(|cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    if let Some(r) = state.as_mut() {
                        let view = r.view.clone();
                        let layout = r.layout.clone();
                        let header_only =
                            !layout.show_vacant || ps.rcPaint.bottom <= layout.embed.top;
                        r.canvas.paint_host(w, dc, &view, &layout, header_only);
                    }
                }
            });
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            RENDER.with(|cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    if let Some(r) = state.as_mut() {
                        let view = r.view.clone();
                        let layout = r.layout.clone();
                        r.canvas
                            .paint_host_dc(w, wp as _, &view, &layout, !layout.show_vacant);
                    }
                }
            });
            return 0;
        }
        MODAL_TRIGGER => {
            run_pending_modal(w);
            return 0;
        }
        _ => (),
    }
    let result = APP.with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            state.as_mut()?.event(m, wp, lp)
        } else {
            match m {
                WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                    PostMessageW(w, HOST_MINIMIZED, 0, 0);
                    Some(0)
                }
                WM_SIZE => {
                    PostMessageW(w, RESIZE, 0, 0);
                    Some(0)
                }
                ui::QUERY_STATE => RENDER.with(|c| {
                    let s = c.try_borrow().ok()?;
                    let r = s.as_ref()?;
                    let v = match wp {
                        0 => r.vis_hwnds.len() as isize,
                        1 => r.active_idx,
                        2 => r.focused_vis,
                        3 => r.total_clients as isize,
                        4 => {
                            ((r.view.only_unread as isize) << 1)
                                | ((r.view.dark as isize) << 2)
                                | ((r.toast_active as isize) << 3)
                        }
                        5 => r.layout.embed.left as isize,
                        6 => r.layout.embed.top as isize,
                        7 => r.vis_hwnds.get(lp as usize).copied().unwrap_or(0) as isize,
                        8 => r.canvas.is_dcomp_active() as isize,
                        9 => r.view.qq_classic_count as isize,
                        _ => 0,
                    };
                    Some(v)
                }),
                ui::QUERY_HIT_POINT => RENDER.with(|c| {
                    let s = c.try_borrow().ok()?;
                    let r = s.as_ref()?;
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
                    if let Some(rect) = r.layout.hit_rect(hit) {
                        let px_r = ui::dip_to_px_rect(rect, r.layout.dpi);
                        let cx = (px_r.left + px_r.right) / 2;
                        let cy = (px_r.top + px_r.bottom) / 2;
                        Some((((cy as u16) as isize) << 16) | ((cx as u16) as isize))
                    } else {
                        Some(-1)
                    }
                }),
                ui::QUERY_ITEM_CHAR => RENDER.with(|c| {
                    let s = c.try_borrow().ok()?;
                    let r = s.as_ref()?;
                    let item = r.view.visible_items.get(wp)?;
                    Some(item.name.encode_utf16().nth(lp as usize).unwrap_or(0) as isize)
                }),
                notify::PULSE_STATE => RENDER.with(|c| {
                    let s = c.try_borrow().ok()?;
                    Some(s.as_ref()?.pulse_bits)
                }),
                desktop::TRAY
                | desktop::OPEN_ACCOUNT
                | ui::SELECT
                | ui::MOVE
                | CLIENT_EVENT
                | badge::RESULT_READY
                | notify::TRAY_FLASH_READY
                | client::ACCOUNT_READY
                | client::NEXT_UNREAD_MISS
                | QUICK_SWITCH_ACCOUNT
                | WM_HOTKEY => {
                    PostMessageW(w, m, wp, lp);
                    Some(0)
                }
                WM_COMMAND if lp == 0 => {
                    PostMessageW(w, m, wp, lp);
                    Some(0)
                }
                _ if m != 0 && m == SHELL_MSG.load(Ordering::Relaxed) => {
                    PostMessageW(w, m, wp, lp);
                    Some(0)
                }
                WM_CLOSE => {
                    PostMessageW(w, m, wp, lp);
                    Some(0)
                }
                WM_COMMAND | WM_ENDSESSION => Some(0),
                _ => None,
            }
        }
    });
    result.unwrap_or_else(|| DefWindowProcW(w, m, wp, lp))
}
