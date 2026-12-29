use super::*;

impl App {
    pub(crate) unsafe fn layout(&mut self) {
        self.sync_host_geometry_mode();
        self.sync_render();
        if IsIconic(self.host) == 0 && IsWindowVisible(self.host) != 0 {
            self.fit_native_dock();
            self.invalidate_host();
        }
    }

    fn docked_qq_pids(&self) -> Vec<u32> {
        self.clients
            .iter()
            .filter(|c| c.kind == Kind::Qq && c.is_docked())
            .map(|c| c.pid)
            .collect()
    }

    pub(super) unsafe fn sync_qq_notif_suppression(&mut self) -> std::io::Result<()> {
        let has_docked_qq = self.clients.iter().any(|c| c.kind == Kind::Qq && c.is_docked());
        self.qq_notif.sync(self.settings.unified_notifications, has_docked_qq)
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
        let _ = self.sync_qq_notif_suppression();
        self.qq_classic_count = client::discover_qq_classic_count(&self.docked_qq_pids());
        self.refresh_list();
        self.layout();
        let dlg = ACTIVE_DLG.get();
        if !dlg.is_null() && IsWindow(dlg) != 0 {
            PostMessageW(dlg, ui::DIALOG_REFRESH, 0, 0);
        }
        self.show_toast(ui::qq_classic_toast_text(self.qq_classic_count.max(1)));
        true
    }

    pub(super) unsafe fn select(&mut self, i: usize, activate: bool) {
        if i >= self.clients.len() {
            return;
        }
        let target_id = self.clients[i].id;
        let prev_idx = self.active_index();
        let same_account = prev_idx == Some(i);
        let target_docked = self.clients[i].is_docked();
        if !same_account || activate {
            client::cancel_focus_unread();
        }
        if !same_account {
            KillTimer(self.host, FAST_BADGE_TIMER);
            self.switch_quiet_at = Some(Instant::now());
        }
        self.active_id = Some(target_id);
        self.focused_id = Some(target_id);
        self.host_minimize_pending = false;
        if activate && target_docked {
            LAST_FG_WAS_DOCK_PAIR.store(true, Ordering::Relaxed);
            self.clients[i].acknowledge();
            self.tray_flash.acknowledge(self.clients[i].number);
        }
        if !same_account {
            if let Some(vis) = self.visible_indices().iter().position(|&idx| idx == i) {
                self.ensure_visible_tab(vis);
            }
        }
        self.update_badges_inner(true);
        self.sync_host_geometry_mode();
        if target_docked {
            self.redraw_host();
            // WM_PAINT 只借用 RENDER，可在切换聊天窗前同步提交顶栏高亮。
            UpdateWindow(self.host);
            self.show_native_dock(i, activate);
            self.probe_accounts();
        } else {
            self.park_all_native_docks();
            self.redraw_host();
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
        self.clients.retain(|c| {
            let keep = c.valid();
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
            // 企业微信主窗不公开登录名，为当前 Windows 用户下的首个主窗保留一个配置标识。
            if c.kind == Kind::WeCom
                && !self
                    .clients
                    .iter()
                    .any(|old| old.account.as_deref() == Some(client::WECOM_MAIN_PROFILE))
            {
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
                startup_dock_ids.push(c.id);
            }
            self.clients.push(c);
            changed = true;
            added += 1;
        }
        let qq_classic_count = client::discover_qq_classic_count(&self.docked_qq_pids());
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
        let _ = self.sync_qq_notif_suppression();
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
            if self.attach_native_dock(i, true) {
                schedule_avatar_recheck_on_dock(&mut self.clients[i], Instant::now());
                ok_count += 1;
                first_new.get_or_insert(i);
            } else {
                fail_count += 1;
                first_failed.get_or_insert(i);
            }
        }
        let _ = self.sync_qq_notif_suppression();
        if let Some(first) = first_new {
            self.settings.remember(&self.clients);
            self.save();
            let target = if self.current().is_some_and(Client::is_docked) {
                self.active_index().unwrap_or(first)
            } else {
                first
            };
            self.tray_flash.refresh_ids();
            self.refresh_list();
            self.select(target, true);
            self.sync_parked_native_dock_sizes();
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
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        if !self.attach_native_dock(idx, true) {
            let msg = self.clients[idx].failed.unwrap_or("接入失败");
            self.refresh_list();
            self.layout();
            self.show_toast(msg);
            return false;
        }
        let _ = self.sync_qq_notif_suppression();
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
        false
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
