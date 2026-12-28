mod dispatch;

use super::*;

impl App {
    unsafe fn client_event(&mut self, event: u32, hwnd: HWND) {
        if hwnd.is_null() || self.native_dock_event(event, hwnd) {
            return;
        }
        let matched = self.clients.iter().position(|c| {
            c.embedded.is_some() && (c.hwnd == hwnd || IsChild(c.hwnd, hwnd) != 0) && c.valid()
        });
        let Some(i) = matched.or_else(|| {
            if event == self.shell {
                notify::tray_owner(&self.clients, hwnd)
            } else {
                None
            }
        }) else {
            return;
        };
        if event == EVENT_OBJECT_NAMECHANGE && self.clients[i].hwnd == hwnd {
            self.wake_badge_timer();
        }
        let c = &mut self.clients[i];
        if event == self.shell {
            if !c.flash {
                c.flash = true;
                c.notify();
                self.update_badges();
            }
            return;
        }
        if event == EVENT_OBJECT_NAMECHANGE {
            if c.hwnd == hwnd {
                if let Some(n) = c.title_count() {
                    if c.set_count(n) {
                        self.update_badges();
                    }
                }
            }
            return;
        }
        if matches!(event, EVENT_SYSTEM_MOVESIZESTART | EVENT_OBJECT_LOCATIONCHANGE) {
            if c.hwnd == hwnd {
                // 0ms 即时响应客户端最大化/最小化按钮，绝不等待 450ms 定时器轮询。
                if IsIconic(c.hwnd) != 0 || IsZoomed(c.hwnd) != 0 {
                    let _ = self.sync_client_control(i);
                } else {
                    self.handle_client_drag_event(i, event);
                }
            }
            return;
        }
        if matches!(event, EVENT_SYSTEM_MINIMIZESTART | EVENT_OBJECT_HIDE) {
            if c.hwnd == hwnd {
                let _ = self.sync_client_control(i);
            }
            return;
        }
        let self_triggered = self
            .control_guard
            .is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        if event == EVENT_OBJECT_SHOW {
            if c.hwnd != hwnd {
                return;
            }
            // 用户真点原生托盘恢复时即便仍在 400ms self_triggered 窗内也要立即复位 hidden_by_close。
            let cleared_hidden = c.hidden_by_close()
                && GetWindowLongW(c.hwnd, GWL_STYLE) as u32 & WS_VISIBLE != 0;
            if cleared_hidden {
                c.set_hidden_by_close(false);
                self.pending_close_toast = None;
            }
            if self_triggered || c.parked() {
                return;
            }
            if IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0 {
                let had_pending = self.clients[i].pending.is_some();
                self.show(Some(i));
                if had_pending {
                    self.focus_unread(i, false);
                }
            } else if cleared_hidden {
                c.fit_child();
                self.schedule_fit_retry(true);
            }
            return;
        }
        if event == EVENT_OBJECT_FOCUS {
            if c.parked()
                || (self_triggered
                    && (IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0))
            {
                return;
            }
            // 宿主可见且未最小化时，丢弃已隐藏旧账号的滞后焦点事件，防止切到失败/独立页或切号后被旧窗口抢回。
            if IsWindowVisible(self.host) != 0
                && IsIconic(self.host) == 0
                && c.embedded
                    .as_ref()
                    .is_some_and(|e| IsWindowVisible(e.pane) == 0)
            {
                return;
            }
            let mut gui = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as _,
                ..Default::default()
            };
            if GetGUIThreadInfo(GetWindowThreadProcessId(hwnd, null_mut()), &mut gui) == 0
                || (gui.hwndFocus != hwnd && IsChild(hwnd, gui.hwndFocus) == 0)
            {
                return;
            }
            let is_qq = c.kind == Kind::Qq;
            if !is_qq && hwnd != c.hwnd {
                c.focus = hwnd;
            }
            if self.active_index() == Some(i)
                && IsIconic(self.host) == 0
                && IsWindowVisible(self.host) != 0
            {
                // 微信/QQ 内部焦点切换不再无限续杯静默期，改走单次快速补采。
                self.schedule_fast_badge();
                return;
            }
        }
        if self_triggered {
            return;
        }
        let host_hidden_or_min = IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0;
        if host_hidden_or_min || self.active_index() != Some(i) {
            let had_pending = self.clients[i].pending.is_some();
            self.show(Some(i));
            if had_pending {
                self.focus_unread(i, false);
            }
        }
    }

    unsafe fn handle_client_drag_event(&mut self, i: usize, event: u32) {
        if self.resizing
            || self.modal_open
            || IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
            || self.active_index() != Some(i)
        {
            return;
        }
        if self.client_drag.is_some() {
            if let Some(c) = self.clients.get(i) {
                c.cancel_drag_and_fit();
            }
            return;
        }
        let Some(c) = self.clients.get(i) else {
            return;
        };
        if c.parked() {
            return;
        }
        let down = primary_mouse_down();
        if !down {
            return;
        }
        if self
            .control_guard
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
        {
            return;
        }
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let mut hr = RECT::default();
        GetWindowRect(self.host, &mut hr);
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let offset = c.move_offset();
        // 仅当客户端已产生真实平移（>= 3px）才接管为宿主整体移动，避免双击顶部栏时微抖被拦截吞掉第二次点击。
        let triggered = match event {
            EVENT_OBJECT_LOCATIONCHANGE => {
                offset.is_some_and(|(dx, dy)| dx.abs() >= 3 || dy.abs() >= 3)
                    && c.embedded.as_ref().is_some_and(|e| {
                        let mut pr = RECT::default();
                        GetWindowRect(e.pane, &mut pr) != 0 && PtInRect(&pr, pt) != 0
                    })
            }
            EVENT_SYSTEM_MOVESIZESTART => {
                let edge = ui::scale(8, dpi);
                let on_resize_edge = IsZoomed(self.host) == 0
                    && (pt.x <= hr.left + edge
                        || pt.x >= hr.right - edge
                        || pt.y <= hr.top + edge
                        || pt.y >= hr.bottom - edge);
                !on_resize_edge && offset.is_some_and(|(dx, dy)| dx.abs() >= 3 || dy.abs() >= 3)
            }
            _ => false,
        };
        if !triggered {
            return;
        }
        let hwnd = c.hwnd;
        c.cancel_drag_and_fit();

        if IsZoomed(self.host) != 0 {
            let ratio = ((pt.x - hr.left) as f32 / (hr.right - hr.left).max(1) as f32).clamp(0.1, 0.9);
            ShowWindow(self.host, SW_RESTORE);
            let mut rr = RECT::default();
            GetWindowRect(self.host, &mut rr);
            let rw = rr.right - rr.left;
            let nx = pt.x - (rw as f32 * ratio).round() as i32;
            let ny = pt.y - ui::scale(18, dpi);
            SetWindowPos(
                self.host,
                null_mut(),
                nx,
                ny,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            self.layout_inner(false);
            GetWindowRect(self.host, &mut hr);
        } else if let Some((dx, dy)) = offset {
            let nx = hr.left + dx;
            let ny = hr.top + dy;
            SetWindowPos(
                self.host,
                null_mut(),
                nx,
                ny,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            hr.left = nx;
            hr.top = ny;
        }

        let start_host = POINT { x: hr.left, y: hr.top };
        self.client_drag = Some(ClientDrag {
            hwnd,
            start_cursor: pt,
            start_host,
            last_host: start_host,
        });
        client::set_pane_client_drag(true);
        badge::set_paused(true);
        SetCapture(self.host);
        SetTimer(self.host, CLIENT_DRAG_TIMER, 8, None);
    }

    unsafe fn finish_client_drag(&mut self) {
        let Some(drag) = self.client_drag.take() else {
            return;
        };
        KillTimer(self.host, CLIENT_DRAG_TIMER);
        if GetCapture() == self.host {
            ReleaseCapture();
        }
        client::set_pane_client_drag(false);
        badge::set_paused(false);
        if let Some(c) = self.clients.iter().find(|c| c.hwnd == drag.hwnd) {
            c.fit_child();
            c.force_sync_screen_pos();
        }
        self.sync_client_positions();
        self.save_window_rect();
    }

    unsafe fn tick_client_drag(&mut self) {
        let Some(mut drag) = self.client_drag.take() else {
            KillTimer(self.host, CLIENT_DRAG_TIMER);
            return;
        };
        if !primary_mouse_down()
            || IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
            || self.modal_open
        {
            self.client_drag = Some(drag);
            self.finish_client_drag();
            return;
        }
        if GetCapture() != self.host {
            SetCapture(self.host);
        }
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let nx = drag.start_host.x + (pt.x - drag.start_cursor.x);
        let ny = drag.start_host.y + (pt.y - drag.start_cursor.y);
        if nx != drag.last_host.x || ny != drag.last_host.y {
            SetWindowPos(
                self.host,
                null_mut(),
                nx,
                ny,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            drag.last_host = POINT { x: nx, y: ny };
        }
        if let Some(c) = self.clients.iter().find(|c| c.hwnd == drag.hwnd) {
            if c.move_offset().is_some() {
                c.cancel_drag_and_fit();
            }
        }
        self.client_drag = Some(drag);
    }

    unsafe fn focus_clicked_pane(&mut self, pane: HWND) {
        if self.keyboard_focus {
            self.keyboard_focus = false;
            self.redraw_host();
        }
        if self
            .current()
            .is_some_and(|c| c.embedded.as_ref().is_some_and(|e| e.pane == pane))
        {
            self.focus_current_client(false);
        }
    }

    unsafe fn handle_pane_input(&mut self, pane: HWND) {
        client::cancel_focus_unread();
        self.last_pane_input = Some(Instant::now());
        self.last_pane_click = None;
        self.focus_clicked_pane(pane);
        self.schedule_fast_badge();
    }

    unsafe fn handle_pane_click(&mut self, pane: HWND, lp: isize) {
        // 第一时间取消挂起中的 UIA FocusUnread 并刷新前台交互静默期，绝不抢点或阻塞用户对话点击。
        client::cancel_focus_unread();
        self.last_pane_input = Some(Instant::now());
        self.focus_clicked_pane(pane);
        if self.resizing
            || self.modal_open
            || self.client_drag.is_some()
            || IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
        {
            return;
        }
        self.schedule_fast_badge();
        let Some(target_hwnd) = self
            .current()
            .filter(|c| c.embedded.as_ref().is_some_and(|e| e.pane == pane) && c.valid() && !c.parked())
            .map(|c| c.hwnd)
        else {
            return;
        };
        let pt = POINT {
            x: (lp & 0xffff) as i16 as i32,
            y: ((lp >> 16) & 0xffff) as i16 as i32,
        };
        let dpi = GetDpiForWindow(pane).max(96) as i32;
        if pt.y < 0 || pt.y > ui::scale(64, dpi) {
            self.last_pane_click = None;
            return;
        }
        let now = GetTickCount64();
        let is_dbl = self.last_pane_click.is_some_and(|(prev_pane, prev_pt, prev_t)| {
            prev_pane == pane
                && now.saturating_sub(prev_t) <= GetDoubleClickTime().max(200) as u64
                && (pt.x - prev_pt.x).abs() <= (GetSystemMetrics(SM_CXDOUBLECLK) / 2).max(4)
                && (pt.y - prev_pt.y).abs() <= (GetSystemMetrics(SM_CYDOUBLECLK) / 2).max(4)
        });
        if !is_dbl {
            self.last_pane_click = Some((pane, pt, now));
            return;
        }
        self.last_pane_click = None;
        let mut screen_pt = pt;
        if ClientToScreen(pane, &mut screen_pt) == 0 {
            return;
        }
        let screen_lp = ((screen_pt.y as u16 as usize) << 16 | (screen_pt.x as u16 as usize)) as isize;
        let mut ht = 0usize;
        let ok = SendMessageTimeoutW(
            target_hwnd,
            WM_NCHITTEST,
            0,
            screen_lp,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            30,
            &mut ht,
        ) != 0;
        if ok && ht == HTCAPTION as usize {
            SetTimer(self.host, DBLCLK_MAX_TIMER, 45, None);
        }
    }

    unsafe fn finish_pane_dblclk_maximize(&mut self) {
        KillTimer(self.host, DBLCLK_MAX_TIMER);
        if self.resizing
            || self.modal_open
            || self.client_drag.is_some()
            || IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
        {
            return;
        }
        // 若客户端原生 WS_MAXIMIZEBOX 通路已在 45ms 内触发最大化/还原，直接让位绝不双重切换。
        if self
            .control_guard
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
        {
            return;
        }
        if self.current().is_some_and(|c| c.valid() && IsZoomed(c.hwnd) != 0) {
            return;
        }
        self.control_guard = Some(Instant::now());
        ShowWindow(
            self.host,
            if IsZoomed(self.host) != 0 {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            },
        );
    }

    unsafe fn activate_hit(&mut self, hit: ui::Hit) {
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
                ShowWindow(self.host, SW_MINIMIZE);
            }
            ui::Hit::WinMax => {
                ShowWindow(
                    self.host,
                    if IsZoomed(self.host) != 0 {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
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
                ShowWindow(host, SW_MINIMIZE);
            }
            ui::WIN_MAX => {
                ShowWindow(
                    host,
                    if IsZoomed(host) != 0 {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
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
                // 方向键仅移动焦点，绝不自动切换当前账号！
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
                    self.focus_current_client(false);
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
    let default_hit = DefWindowProcW(w, m, wp, lp);
    let zoomed = IsZoomed(w) != 0;
    let mut pt = POINT {
        x: (lp & 0xffff) as i16 as i32,
        y: ((lp >> 16) & 0xffff) as i16 as i32,
    };
    ScreenToClient(w, &mut pt);
    let cr = ui::rect(w);
    let dpi = GetDpiForWindow(w).max(96) as i32;
    let border = ui::scale(6, dpi).max(6);
    let corner = ui::scale(12, dpi).max(12);

    if !zoomed {
        // 顶部、左右、底部 6 DIP 及 12 DIP 四角八向缩放命中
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
    let _ = default_hit;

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
            // 系统在窗口区域更新后才发 WM_NCPAINT；此时同步补画，避免缩放新露出的顶部页签栏
            // 在异步 WM_PAINT 排队期间显示纯黑空帧。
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
            info.ptMinTrackSize = POINT {
                x: ui::scale(ui::min_host_width(), dpi),
                y: ui::scale(ui::MIN_HOST_H, dpi),
            };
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
                        // 页签独立重绘时不更新下方客户端合成区。
                        let header_only = ps.rcPaint.bottom <= layout.embed.top;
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
                        r.canvas.paint_host_dc(w, wp as _, &view, &layout, false);
                    }
                }
            });
            return 0;
        }
        WM_CTLCOLORSTATIC => {
            let brush = RENDER.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|s| {
                        s.as_ref().map(|r| {
                            if r.view.dark {
                                r.pane_brush_dark
                            } else {
                                r.pane_brush_light
                            }
                        })
                    })
                    .unwrap_or(null_mut())
            });
            if !brush.is_null() {
                return brush as isize;
            }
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
                    10 => r.canvas.is_glass_host() as isize,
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
            | WM_HOTKEY
            | client::PANE_CLICK
            | client::PANE_INPUT => {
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
                // 重入期间收到的关闭请求不丢弃，待当前事件返回后再处理。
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
