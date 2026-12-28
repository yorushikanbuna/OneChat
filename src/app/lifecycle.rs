use super::*;

impl App {
    pub(crate) unsafe fn layout(&mut self) {
        self.layout_inner(true);
    }

    pub(super) unsafe fn schedule_fit_retry(&mut self, reset: bool) {
        let base = if reset { 0 } else { self.fit_retries };
        if let Some(next) = next_fit_retry(base, FIT_MAX_RETRIES, true) {
            self.fit_retries = next;
            SetTimer(self.host, FIT_TIMER, FIT_RETRY_MS, None);
        } else {
            KillTimer(self.host, FIT_TIMER);
        }
    }

    pub(super) unsafe fn sync_surfaces(&mut self) -> SyncOutcome {
        let live = IsWindowVisible(self.host) != 0
            && IsIconic(self.host) == 0
            && self.current().is_some_and(|c| c.embedded.is_some());
        let mut outcome = SyncOutcome::default();
        let mut probe_parked = false;
        let area = ui::embed_area(self.host);
        let active_idx = self.active_index();
        // 先迁回并贴合显示活动窗，再停靠其余窗口，避免短暂暴露主窗 DComp 底色或标脏右侧客户区。
        if live {
            if let Some(a) = active_idx {
                let c = &mut self.clients[a];
                if c.embedded.is_some() && c.valid() && !c.hidden_by_close() {
                    match c.sync_surface(self.host, true, true, area) {
                        client::SurfaceSync::Restored => {
                            outcome.restored = true;
                            if !self.resizing {
                                c.place(area, true, true, false, true);
                            }
                        }
                        client::SurfaceSync::Deferred => outcome.deferred = true,
                        client::SurfaceSync::Unchanged => {}
                    }
                }
            }
        }
        for (i, c) in self.clients.iter_mut().enumerate() {
            if live && active_idx == Some(i) {
                continue;
            }
            if c.embedded.is_some() && c.valid() && !c.hidden_by_close() {
                let was_parked = c.parked();
                match c.sync_surface(self.host, live, active_idx == Some(i), area) {
                    client::SurfaceSync::Restored => outcome.restored = true,
                    client::SurfaceSync::Deferred => {
                        outcome.deferred = true;
                        // 单窗 PrintWindow 未排空时继续同步其余窗口，避免卡死窗拖死全局。
                        continue;
                    }
                    client::SurfaceSync::Unchanged => {}
                }
                // 新接入的 QQ 会先在前台账号后面初始化，再进入独立容器。
                // 容器就绪立即补采，不必等上一次空帧的重试时间。
                if live && !was_parked && c.parked() && c.account_avatar.is_none()
                    && c.badge_mode == desktop::BadgeMode::Account
                {
                    c.avatar_probe_at = None;
                    probe_parked = true;
                }
            }
        }
        if probe_parked {
            self.probe_accounts();
        }
        outcome
    }

    pub(super) unsafe fn finish_deferred_work(&mut self, work: DeferredWork) {
        self.layout_inner(matches!(work, DeferredWork::Switch { .. }));
        if self.deferred_work.is_some() {
            if matches!(work, DeferredWork::Switch { .. }) {
                self.deferred_work = Some(work);
            }
            return;
        }
        match work {
            DeferredWork::Switch { activate: true } => {
                if let Some(i) = self.active_index() {
                    if self.clients[i].embedded.is_some()
                        && !self.clients[i].parked()
                        && IsWindowVisible(self.host) != 0
                        && IsIconic(self.host) == 0
                        && !self.modal_open
                        && GetForegroundWindow() == self.host
                    {
                        self.clients[i].activate();
                        let c = &mut self.clients[i];
                        if (c.account.is_none() && c.avatar_probe_at.is_none())
                            || (c.badge_mode == desktop::BadgeMode::Account
                                && c.account_avatar.is_none())
                        {
                            c.avatar_probe_at = Some(Instant::now() + Duration::from_millis(100));
                        }
                    }
                }
            }
            DeferredWork::SyncOnly | DeferredWork::Switch { activate: false } => {}
        }
    }

    pub(super) unsafe fn layout_inner(&mut self, reorder: bool) -> bool {
        let sync = if self.resizing {
            SyncOutcome::default()
        } else {
            self.sync_surfaces()
        };
        if sync.deferred {
            self.deferred_work.get_or_insert(DeferredWork::SyncOnly);
            self.schedule_fit_retry(false);
        } else if self.deferred_work == Some(DeferredWork::SyncOnly) {
            self.deferred_work = None;
        }
        let reorder = reorder || sync.restored;
        if IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            self.sync_render();
            KillTimer(self.host, FIT_TIMER);
            return sync.restored;
        }
        let area = ui::embed_area(self.host);
        self.position_clients(area, reorder);
        self.fit_native_dock();
        self.sync_render();
        self.invalidate_host();
        sync.restored
    }

    pub(super) unsafe fn sync_surfaces_for_restore(&mut self) {
        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(self.host, &mut wp) == 0 {
            return;
        }
        let rect = if (wp.flags & WPF_RESTORETOMAXIMIZED) != 0 {
            let mon = MonitorFromWindow(self.host, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                mi.rcWork
            } else {
                wp.rcNormalPosition
            }
        } else {
            wp.rcNormalPosition
        };
        let area = ui::content_bounds(
            (rect.right - rect.left).max(100),
            (rect.bottom - rect.top).max(100),
            GetDpiForWindow(self.host).max(96) as i32,
        );
        let Some(a) = self.active_index() else {
            return;
        };
        let host = self.host;
        let c = &mut self.clients[a];
        if c.embedded.is_some() && c.valid() && !c.hidden_by_close() && c.parked() {
            if c.sync_surface(host, true, true, area) == client::SurfaceSync::Restored {
                c.place(area, true, true, false, true);
            }
        }
    }

    unsafe fn position_clients(&mut self, area: RECT, reorder: bool) {
        let visible = self.current().is_some_and(|c| c.embedded.is_some());
        let active_idx = self.active_index();
        if let Some(c) = self.current() {
            c.place(area, true, visible, self.resizing, reorder);
        }
        for (i, c) in self.clients.iter().enumerate() {
            if active_idx != Some(i) {
                c.place(area, false, visible, self.resizing, reorder);
            }
        }
        if visible && !self.resizing {
            self.schedule_fit_retry(true);
        } else {
            self.fit_retries = 0;
            KillTimer(self.host, FIT_TIMER);
        }
    }

    pub(super) unsafe fn sync_client_positions(&mut self) {
        self.fit_native_dock();
        if IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        for c in &self.clients {
            c.sync_screen_pos();
        }
    }

    pub(super) unsafe fn refit_embedded(&mut self) {
        KillTimer(self.host, FIT_TIMER);
        if self.resizing || IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        let mut need_retry = false;
        if let Some(work) = self.deferred_work {
            let ready = match work {
                DeferredWork::Switch { .. } => self
                    .current()
                    .is_none_or(|c| {
                        badge::pause_guard_for(c.hwnd as usize, Duration::ZERO).is_drained()
                    }),
                DeferredWork::SyncOnly => true,
            };
            if ready {
                self.deferred_work = None;
                self.finish_deferred_work(work);
            } else {
                need_retry = true;
            }
        }
        if self.deferred_work.is_none() {
            for i in 0..self.clients.len() {
                if self.clients[i].embedded.is_some() && self.sync_client_control(i) {
                    return;
                }
            }
            if IsIconic(self.host) != 0 {
                return;
            }
            for c in &self.clients {
                if c.embedded.is_some() && !c.fit_child() {
                    need_retry = true;
                }
            }
            self.probe_accounts();
        } else {
            need_retry = true;
        }
        if need_retry {
            self.schedule_fit_retry(false);
        } else {
            self.fit_retries = 0;
            KillTimer(self.host, FIT_TIMER);
        }
    }

    // 有已嵌入子窗正卡在 PrintWindow（pause 未排空）时，避免同步 ShowWindow/激活拖死宿主。
    pub(super) unsafe fn has_blocked_hidden_client(&self) -> bool {
        self.clients.iter().any(|c| {
            c.embedded.is_some()
                && c.valid()
                && !badge::pause_guard_for(c.hwnd as usize, Duration::ZERO).is_drained()
        })
    }

    pub(super) unsafe fn flush_pending_close_toast(&mut self) {
        if IsWindowVisible(self.host) != 0
            && IsIconic(self.host) == 0
            && !self.has_blocked_hidden_client()
        {
            if let Some(msg) = self.pending_close_toast.take() {
                self.show_toast(msg);
            }
        }
    }

    fn embedded_qq_pids(&self) -> Vec<u32> {
        self.clients
            .iter()
            .filter(|c| c.kind == Kind::Qq && c.is_docked())
            .map(|c| c.pid)
            .collect()
    }

    pub(super) unsafe fn detach_classic_clients(&mut self) -> bool {
        let mut i = self.clients.len();
        let mut detached = 0usize;
        while i > 0 {
            i -= 1;
            if self.clients[i].classic_mode_while_docked() {
                let cid = self.clients[i].id;
                self.native_tray.restore_for(cid);
                if self.detach_native_dock(i, true) {
                    let c = self.clients.remove(i);
                    self.tray_flash.forget(c.number);
                    self.native_click.forget(c.number);
                    if self.active_id == Some(c.id) {
                        self.active_id = None;
                    }
                    if self.focused_id == Some(c.id) {
                        self.focused_id = None;
                    }
                    detached += 1;
                }
            }
        }
        if detached == 0 {
            return false;
        }
        self.qq_classic_count = client::discover_qq_classic_count(&self.embedded_qq_pids());
        self.refresh_list();
        self.layout();
        let dlg = ACTIVE_DLG.get();
        if !dlg.is_null() && IsWindow(dlg) != 0 {
            PostMessageW(dlg, ui::DIALOG_REFRESH, 0, 0);
        }
        self.show_toast(ui::qq_classic_toast_text(self.qq_classic_count.max(1)));
        true
    }

    pub(super) unsafe fn try_detach_closed_client(&mut self, i: usize) -> bool {
        let Some(c) = self.clients.get(i) else {
            return true;
        };
        let name = c.name();
        let closed_id = c.id;
        let closed_num = c.number;
        self.native_tray.restore_for(closed_id);
        if self.clients[i].detach_keep_hidden(&mut self.taskbar_badge) {
            self.clients.remove(i);
            self.tray_flash.forget(closed_num);
            self.native_click.forget(closed_num);
            if self.active_id == Some(closed_id) {
                self.active_id = None;
            }
            if self.focused_id == Some(closed_id) {
                self.focused_id = None;
            }
            self.refresh_list();
            self.pending_close_toast = Some(format!("已将 {name} 收至原生托盘，请从系统托盘恢复"));
            true
        } else {
            self.pending_close_toast = Some(format!("正在将 {name} 收至原生托盘，请稍后重试"));
            false
        }
    }

    pub(super) unsafe fn avoid_hidden_by_close(&mut self, idx: usize) {
        let Some(target_id) = self.clients.get(idx).map(|c| c.id) else {
            return;
        };
        if !self.clients[idx].hidden_by_close() {
            return;
        }
        if !self.try_detach_closed_client(idx) {
            if self.active_id == Some(target_id) {
                self.active_id = self
                    .clients
                    .iter()
                    .find(|c| !c.hidden_by_close())
                    .map(|c| c.id);
            }
            if self.focused_id == Some(target_id) {
                self.focused_id = self.active_id;
            }
        }
        self.sync_render();
    }

    pub(super) unsafe fn sync_client_control(&mut self, i: usize) -> bool {
        if self.client_drag.is_some() {
            return false;
        }
        if self.clients.get(i).is_some_and(|c| {
            c.embedded
                .as_ref()
                .is_some_and(|e| GetTickCount64().saturating_sub(e.attached_at) < 300)
        }) {
            return false;
        }
        let Some(action) = self
            .clients
            .get(i)
            .and_then(|c| c.inspect_control(self.resizing))
        else {
            return false;
        };
        let host_active = IsWindowVisible(self.host) != 0 && IsIconic(self.host) == 0;
        let is_current = self.active_index() == Some(i);
        let guarded = self
            .control_guard
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        if action == client::ControlAction::Refit && IsIconic(self.host) == 0 {
            if let Some(c) = self.clients.get(i) {
                if !c.hidden_by_close() {
                    c.fit_child();
                }
            }
            return false;
        }
        if !host_active || !is_current || guarded || self.modal_open {
            if let Some(c) = self.clients.get(i) {
                if !c.hidden_by_close() && (IsIconic(c.hwnd) != 0 || IsZoomed(c.hwnd) != 0) {
                    ShowWindowAsync(c.hwnd, SW_RESTORE);
                }
            }
            return false;
        }
        match action {
            client::ControlAction::Minimize => {
                // 先让宿主在首帧立即最小化进任务栏，再后台静默恢复子窗正常态，彻底消除最小化瞬间的左下角小黑条和空白容器闪现。
                self.control_guard = Some(Instant::now());
                ShowWindow(self.host, SW_MINIMIZE);
                if let Some(c) = self.clients.get(i) {
                    if IsIconic(c.hwnd) != 0 {
                        ShowWindowAsync(c.hwnd, SW_RESTORE);
                    }
                }
            }
            client::ControlAction::Maximize => {
                // 绝不先 fit_child 把子窗缩回旧尺寸；直接一次性切换宿主最大化/还原，由 WM_SIZE 单步贴合最终目标尺寸，根治 QQ 白屏闪烁。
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
            client::ControlAction::Close => {
                let is_wechat = self.clients.get(i).is_some_and(|c| c.kind == Kind::WeChat);
                if is_wechat {
                    if let Some(c) = self.clients.get(i) {
                        if IsWindow(c.hwnd) != 0 {
                            let cid = c.id;
                            let hwnd = c.hwnd;
                            let repeated = self.wechat_self_hide_at.is_some_and(|(id, t)| {
                                id == cid && t.elapsed() < Duration::from_millis(1500)
                            });
                            if repeated && !self.clients[i].hidden_by_close() {
                                // 微信短时间内连续自隐（原生托盘锁态），安全脱离到原生托盘避免卡死白屏。
                                self.wechat_self_hide_at = None;
                                self.clients[i].set_hidden_by_close(true);
                                KillTimer(self.host, FIT_TIMER);
                                KillTimer(self.host, FAST_BADGE_TIMER);
                                let _ = self.try_detach_closed_client(i);
                                self.control_guard = Some(Instant::now());
                                PostMessageW(self.host, WM_CLOSE, 0, 0);
                                return true;
                            }
                            self.wechat_self_hide_at = Some((cid, Instant::now()));
                            // 投递 SW_SHOW 使 Qt 收到真实 WM_SHOWWINDOW(TRUE) 唤醒，防止后续重开假死。
                            ShowWindowAsync(hwnd, SW_SHOW);
                            self.control_guard = Some(Instant::now());
                            PostMessageW(self.host, WM_CLOSE, 0, 0);
                            return true;
                        }
                    }
                } else if self
                    .clients
                    .get(i)
                    .is_some_and(|c| IsWindow(c.hwnd) != 0 && !c.hidden_by_close())
                {
                    self.clients[i].set_hidden_by_close(true);
                    KillTimer(self.host, FIT_TIMER);
                    KillTimer(self.host, FAST_BADGE_TIMER);
                    let _ = self.try_detach_closed_client(i);
                    self.control_guard = Some(Instant::now());
                    PostMessageW(self.host, WM_CLOSE, 0, 0);
                    return true;
                }
            }
            client::ControlAction::Refit => {}
        }
        false
    }

    pub(super) unsafe fn deactivate_client_to_host(&self, old: &Client) {
        let cur = GetFocus();
        if !cur.is_null()
            && (cur == old.hwnd || IsChild(old.hwnd, cur) != 0)
            && !old.hidden_by_close()
            && IsHungAppWindow(old.hwnd) == 0
            && badge::pause_guard_for(old.hwnd as usize, Duration::ZERO).is_drained()
        {
            SetFocus(self.host);
        }
        old.deactivate();
    }

    pub(super) unsafe fn select(&mut self, i: usize, activate: bool) {
        if i >= self.clients.len() {
            return;
        }
        if self.clients[i].hidden_by_close() {
            self.avoid_hidden_by_close(i);
            self.layout();
            self.flush_pending_close_toast();
            return;
        }
        let target_id = self.clients[i].id;
        let prev_idx = self.active_index();
        let same_account = prev_idx == Some(i);
        let switching = !same_account
            && self.current().is_some_and(|c| c.embedded.is_some())
            && self.clients[i].embedded.is_some()
            && IsIconic(self.host) == 0;
        let target_is_native_dock = self.clients[i].native_dock.is_some();
        if !same_account || activate {
            client::cancel_focus_unread();
        }
        if !same_account {
            if let Some(old) = prev_idx.and_then(|p| self.clients.get(p)) {
                self.deactivate_client_to_host(old);
            }
            KillTimer(self.host, FAST_BADGE_TIMER);
            self.switch_quiet_at = Some(Instant::now());
        }
        self.active_id = Some(target_id);
        self.focused_id = Some(target_id);
        if activate && self.clients[i].is_docked() {
            self.clients[i].acknowledge();
            self.tray_flash.acknowledge(self.clients[i].number);
        }
        if !same_account {
            if let Some(vis) = self.visible_indices().iter().position(|&idx| idx == i) {
                self.ensure_visible_tab(vis);
            }
        }
        self.update_badges_inner(!switching);
        if target_is_native_dock {
            self.deferred_work = None;
            // 先显示目标顶层贴靠窗口并收起其他贴靠窗，再隐藏嵌入容器，避免露出底色闪帧。
            self.show_native_dock(i, activate);
            self.layout();
            self.probe_accounts();
            return;
        }
        let already_laid_out = same_account
            && self.deferred_work.is_none()
            && self.clients[i]
                .embedded
                .as_ref()
                .is_none_or(|e| IsWindowVisible(e.pane) != 0 && !self.clients[i].parked());
        if switching {
            let new_hwnd = self.clients[i].hwnd as usize;
            let old_hwnd = prev_idx.map(|p| self.clients[p].hwnd as usize);
            let pause_new = badge::pause_guard_for(new_hwnd, badge::PAUSE_WAIT_TIMEOUT);
            let pause_old = old_hwnd
                .filter(|&h| h != new_hwnd)
                .map(|h| badge::pause_guard_for(h, badge::PAUSE_WAIT_TIMEOUT));
            let pair_drained = pause_new.is_drained()
                && pause_old.as_ref().is_none_or(|p| p.is_drained());
            if !pair_drained {
                self.deferred_work = Some(DeferredWork::Switch { activate });
                self.sync_render();
                self.invalidate_host();
                self.schedule_fit_retry(true);
                return;
            }
            self.deferred_work = None;
            let live = IsWindowVisible(self.host) != 0 && IsIconic(self.host) == 0;
            let area = ui::embed_area(self.host);
            if self.clients[i].embedded.is_some()
                && self.clients[i].valid()
                && !self.clients[i].hidden_by_close()
                && matches!(
                    self.clients[i].sync_surface(self.host, live, true, area),
                    client::SurfaceSync::Deferred
                )
            {
                self.deferred_work = Some(DeferredWork::Switch { activate });
                self.sync_render();
                self.invalidate_host();
                self.schedule_fit_retry(true);
                return;
            }
            self.clients[i].place(area, true, true, false, true);
            let mut old_deferred = false;
            if let Some(p) = prev_idx {
                if p != i
                    && self.clients[p].embedded.is_some()
                    && self.clients[p].valid()
                    && !self.clients[p].hidden_by_close()
                    && matches!(
                        self.clients[p].sync_surface(self.host, live, false, area),
                        client::SurfaceSync::Deferred
                    )
                {
                    old_deferred = true;
                }
            }
            for (idx, c) in self.clients.iter().enumerate() {
                if idx != i {
                    c.place(area, false, true, false, true);
                }
            }
            if old_deferred {
                self.deferred_work = Some(DeferredWork::SyncOnly);
            }
            self.schedule_fit_retry(true);
            self.redraw_host();
        } else if !already_laid_out {
            let pause = badge::pause_guard_for(
                self.clients[i].hwnd as usize,
                badge::PAUSE_WAIT_TIMEOUT,
            );
            if !pause.is_drained() {
                self.deferred_work = Some(DeferredWork::Switch { activate });
                self.sync_render();
                self.schedule_fit_retry(true);
                return;
            }
            self.deferred_work = None;
            self.layout();
        }
        // 新界面已呈现后再停靠全部原生顶层贴靠窗口，零闪屏。
        self.park_all_native_docks();
        if activate && self.clients[i].embedded.is_some() {
            if IsWindowVisible(self.host) != 0
                && IsIconic(self.host) == 0
                && GetForegroundWindow() != self.host
            {
                SetForegroundWindow(self.host);
            }
            self.clients[i].activate();
            let c = &mut self.clients[i];
            if (c.account.is_none() && c.avatar_probe_at.is_none())
                || (c.badge_mode == desktop::BadgeMode::Account && c.account_avatar.is_none())
            {
                c.avatar_probe_at = Some(Instant::now() + Duration::from_millis(100));
            }
            self.schedule_fit_retry(true);
        }
    }

    pub(super) unsafe fn select_account(&mut self, i: usize) {
        let should_focus = self
            .clients
            .get(i)
            .is_some_and(|c| c.is_docked() && (c.unread() || c.pending.is_some()));
        self.select(i, true);
        if should_focus {
            self.focus_unread(i, false);
        }
    }

    pub(crate) unsafe fn scan(&mut self) -> usize {
        if self.resizing || self.drag_start.is_some() {
            return 0;
        }
        self.detach_classic_clients();
        let before = self.current().map(|c| c.hwnd);
        let n = self.clients.len();
        let mut stale_docks = Vec::new();
        for (i, c) in self.clients.iter().enumerate() {
            if !c.valid() && c.native_dock.is_some() {
                stale_docks.push(i);
            }
        }
        for i in stale_docks.into_iter().rev() {
            let _ = self.detach_native_dock(i, false);
        }
        self.clients.retain_mut(|c| {
            let keep = c.valid()
                || if c.hidden_by_close() {
                    !c.detach_keep_hidden(&mut self.taskbar_badge)
                } else {
                    !c.detach(&mut self.taskbar_badge, false)
                };
            if !keep {
                self.tray_flash.forget(c.number);
                self.native_click.forget(c.number);
            }
            keep
        });
        let startup_auto_attach = std::mem::take(&mut self.startup_auto_attach);
        let mut startup_dock_ids = Vec::new();
        let mut changed = self.clients.len() != n;
        let mut added = 0usize;
        for mut c in client::discover() {
            if self.clients.iter().any(|old| old.hwnd == c.hwnd) {
                continue;
            }
            // 企业微信主窗不公开登录名。为当前 Windows 用户下的首个主窗保留一个配置标识。
            if c.kind == Kind::WeCom && !self.clients.iter().any(|old| {
                old.account.as_deref() == Some(client::WECOM_MAIN_PROFILE)
            }) {
                c.account = Some(client::WECOM_MAIN_PROFILE.to_owned());
                if let Some(profile) = self.settings.profile_for(&c) {
                    c.tone = profile.tone;
                    c.badge_mode = profile.resolved_mode();
                    c.avatar_path = profile.avatar_path;
                }
            }
            if let Some(name) = self.settings.note_for(&c) {
                c.note = name;
            }
            if startup_auto_attach {
                if c.kind.can_embed() {
                    let _ = c.attach(self.host);
                } else {
                    startup_dock_ids.push(c.id);
                }
            }
            self.clients.push(c);
            changed = true;
            added += 1;
        }
        let qq_classic_count = client::discover_qq_classic_count(&self.embedded_qq_pids());
        let classic_changed = qq_classic_count != self.qq_classic_count;
        self.qq_classic_count = qq_classic_count;
        if changed {
            self.clients
                .sort_by_key(|c| (self.settings.rank(c), c.start_time, c.pid, c.hwnd));
            for i in 0..self.clients.len() {
                if self.clients[i].number == 0 {
                    let num = next_free_number(&self.clients);
                    self.clients[i].number = num;
                }
            }
            for id in startup_dock_ids {
                if let Some(idx) = self.index_of(id) {
                    let _ = self.attach_native_dock(idx, true);
                }
            }
            if self.settings.order.is_empty() && !self.clients.is_empty() {
                self.settings.remember(&self.clients);
                self.save();
            }
            self.active_id = before
                .and_then(|h| self.clients.iter().find(|c| c.hwnd == h).map(|c| c.id))
                .or_else(|| self.clients.first().map(|c| c.id));
            self.ensure_active();
            self.tray_flash.refresh_ids();
            self.refresh_list();
            self.layout();
            let dlg = ACTIVE_DLG.get();
            if !dlg.is_null() && IsWindow(dlg) != 0 {
                PostMessageW(dlg, ui::DIALOG_REFRESH, 0, 0);
            }
        } else if classic_changed {
            self.redraw_host();
            let dlg = ACTIVE_DLG.get();
            if !dlg.is_null() && IsWindow(dlg) != 0 {
                PostMessageW(dlg, ui::DIALOG_REFRESH, 0, 0);
            }
        }
        self.probe_accounts();
        added
    }

    pub(super) unsafe fn manual_scan(&mut self) {
        let added = self.scan();
        if added == 0 && self.qq_classic_count > 0 {
            self.show_toast(ui::qq_classic_toast_text(self.qq_classic_count));
        }
    }

    pub(crate) unsafe fn dock_ids(&mut self, ids: &[u64]) -> (usize, usize) {
        let host = self.host;
        let mut first_new = None;
        let mut first_failed = None;
        let mut ok_count = 0usize;
        let mut fail_count = 0usize;
        for &cid in ids {
            let Some(i) = self.index_of(cid) else {
                continue;
            };
            if self.clients[i].is_docked() {
                continue;
            }
            if !self.clients[i].kind.can_embed() {
                if self.attach_native_dock(i, true) {
                    schedule_avatar_recheck_on_dock(&mut self.clients[i], Instant::now());
                    ok_count += 1;
                    first_new.get_or_insert(i);
                } else {
                    fail_count += 1;
                    first_failed.get_or_insert(i);
                }
                continue;
            }
            match self.clients[i].attach(host) {
                Ok(()) => {
                    schedule_avatar_recheck_on_dock(&mut self.clients[i], Instant::now());
                    ok_count += 1;
                    if first_new.is_none() {
                        first_new = Some(i);
                    }
                }
                Err(_) => {
                    fail_count += 1;
                    if first_failed.is_none() {
                        first_failed = Some(i);
                    }
                }
            }
        }
        if let Some(first) = first_new {
            self.settings.remember(&self.clients);
            self.save();
            let target = if self.current().is_some_and(Client::is_docked) {
                self.active_index().unwrap_or(first)
            } else {
                first
            };
            for (i, c) in self.clients.iter().enumerate() {
                if i != target {
                    c.deactivate();
                }
            }
            self.tray_flash.refresh_ids();
            self.refresh_list();
            if target != first {
                self.layout();
            }
            self.select(target, true);
            self.probe_accounts();
        } else if let Some(failed_i) = first_failed {
            self.refresh_list();
            self.select(failed_i, false);
        } else if fail_count > 0 {
            self.refresh_list();
            self.layout();
        }
        if fail_count > 0 && ok_count > 0 {
            self.show_toast(format!("已接入 {ok_count} 个，{fail_count} 个需要重试"));
        } else if fail_count > 0 {
            self.show_toast(format!("{fail_count} 个窗口接入失败，请确认可用后重试"));
        } else if ok_count == 1 {
            if let Some(name) = first_new.and_then(|i| self.clients.get(i)).map(Client::name) {
                self.show_toast(format!("已接入 {name}"));
            }
        } else if ok_count > 1 {
            self.show_toast(format!("已接入 {ok_count} 个窗口"));
        }
        (ok_count, fail_count)
    }

    pub(super) unsafe fn dock_all(&mut self) {
        self.scan();
        let ids: Vec<u64> = self
            .clients
            .iter()
            .filter(|c| !c.is_docked())
            .map(|c| c.id)
            .collect();
        self.dock_ids(&ids);
    }

    pub(super) unsafe fn dock_by_id(&mut self, id: u64) -> bool {
        let host = self.host;
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        if !self.clients[idx].kind.can_embed() {
            if !self.attach_native_dock(idx, true) {
                let msg = self.clients[idx].failed.unwrap_or("接入失败");
                self.refresh_list();
                self.layout();
                self.show_toast(msg);
                return false;
            }
            schedule_avatar_recheck_on_dock(&mut self.clients[idx], Instant::now());
            self.settings.remember(&self.clients);
            self.save();
            self.refresh_list();
            self.select(idx, true);
            self.probe_accounts();
            return true;
        }
        if let Err(msg) = self.clients[idx].attach(host) {
            self.refresh_list();
            self.layout();
            self.show_toast(msg);
            return false;
        }
        schedule_avatar_recheck_on_dock(&mut self.clients[idx], Instant::now());
        self.settings.remember(&self.clients);
        self.save();
        self.refresh_list();
        self.select(idx, true);
        self.probe_accounts();
        true
    }

    pub(super) unsafe fn pop_by_id(&mut self, id: u64) -> bool {
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        client::cancel_focus_unread();
        if self.clients[idx].native_dock.is_some() {
            self.native_tray.restore_for(id);
            let name = self.clients[idx].name();
            let _ = self.detach_native_dock(idx, true);
            self.settings.remember(&self.clients);
            self.save();
            self.refresh_list();
            self.layout();
            self.show_toast(format!("已弹出 {name}"));
            return true;
        }
        if self.clients[idx].hidden_by_close() {
            let ok = self.try_detach_closed_client(idx);
            self.layout();
            self.flush_pending_close_toast();
            return ok;
        }
        self.native_tray.restore_for(id);
        if !self.clients[idx].detach(&mut self.taskbar_badge, true) {
            self.show_toast("窗口未能弹出，请稍后重试");
            return false;
        }
        let name = self.clients[idx].name();
        if self.clients[idx].valid() && IsHungAppWindow(self.clients[idx].hwnd) == 0 {
            SetForegroundWindow(self.clients[idx].hwnd);
        }
        self.settings.remember(&self.clients);
        self.save();
        self.refresh_list();
        self.layout();
        self.show_toast(format!("已弹出 {name}"));
        true
    }

    pub(super) unsafe fn locate_by_id(&mut self, id: u64) {
        if let Some(idx) = self.index_of(id) {
            self.clients[idx].activate();
        }
    }

    pub(super) unsafe fn pin_first_by_id(&mut self, id: u64) {
        if self.only_unread {
            return;
        }
        let Some(idx) = self.index_of(id) else {
            return;
        };
        if idx > 0 {
            let item = self.clients.remove(idx);
            self.clients.insert(0, item);
            self.settings.remember(&self.clients);
            self.save();
            self.refresh_list();
            self.layout();
            self.show_toast("已移到首位");
        }
    }
}
