use super::*;

pub(super) const BADGE_TIMER: usize = 2;
const BADGE_ACTIVE_MS: u32 = 450;

pub(super) const FAST_BADGE_TIMER: usize = 15;

const WECHAT_FAST_BADGE_MS: u32 = 200;
pub(super) const QQ_FAST_BADGE_MS: u32 = 240;

pub(super) const SWITCH_QUIET_MS: u64 = 750;
pub(super) const WECHAT_SWITCH_QUIET_MS: u64 = 250;
pub(super) const QQ_PARKED_SAMPLE_MS: u64 = 800;

pub(super) fn badge_timer_interval_ms(
    host_visible: bool,
    host_iconic: bool,
    hidden_elapsed_ms: u64,
) -> u32 {
    if (!host_visible || host_iconic) && hidden_elapsed_ms > 10_000 {
        600
    } else {
        BADGE_ACTIVE_MS
    }
}

pub(super) fn should_emit_desktop_balloon(
    enabled: bool,
    host_away: bool,
    notify_armed: bool,
    last_notified: Option<&(u32, String, String)>,
    next_key: &(u32, String, String),
) -> bool {
    enabled && host_away && notify_armed && last_notified != Some(next_key)
}

pub(super) fn next_preview_probe_delay_secs(
    kind: Kind,
    sig_changed: bool,
    has_preview: bool,
    empty_retries: u8,
) -> u64 {
    match (kind, sig_changed, has_preview, empty_retries) {
        (_, true, _, _) => 0,
        (Kind::Qq, false, true, _) => 6,
        (Kind::Qq, false, false, _) => 2,
        (Kind::WeChat, false, false, 0..=2) => 2 << empty_retries,
        (Kind::WeChat | Kind::WeCom, false, _, _) => 60,
    }
}

pub(super) fn tray_dblclick_window_ms(sys_ms: u32) -> u64 {
    sys_ms.clamp(250, 500) as u64
}

pub(super) fn should_ignore_tray_click(
    msg: u32,
    now: Instant,
    last_open: &mut Option<Instant>,
    skip_next_up: &mut bool,
    window_ms: u64,
) -> bool {
    match msg {
        WM_LBUTTONDBLCLK => {
            *skip_next_up = true;
            true
        }
        WM_LBUTTONUP => {
            if *skip_next_up {
                *skip_next_up = false;
                return true;
            }
            if last_open.is_some_and(|prev| {
                now.saturating_duration_since(prev) < Duration::from_millis(window_ms)
            }) {
                return true;
            }
            *last_open = Some(now);
            false
        }
        _ => false,
    }
}

pub(super) fn fast_badge_ms(is_qq: bool) -> u32 {
    if is_qq {
        QQ_FAST_BADGE_MS
    } else {
        WECHAT_FAST_BADGE_MS
    }
}

pub(super) fn switch_quiet_ms(is_qq: bool) -> u64 {
    if is_qq {
        SWITCH_QUIET_MS
    } else {
        WECHAT_SWITCH_QUIET_MS
    }
}

pub(super) fn should_skip_badge_sample(
    is_qq: bool,
    parked: bool,
    now: Instant,
    switch_quiet_at: Option<Instant>,
    last_sample: Option<Instant>,
) -> bool {
    if switch_quiet_at.is_some_and(|t| {
        now.saturating_duration_since(t) < Duration::from_millis(switch_quiet_ms(is_qq))
    }) {
        return true;
    }
    is_qq
        && parked
        && last_sample.is_some_and(|last| {
            now.saturating_duration_since(last) < Duration::from_millis(QQ_PARKED_SAMPLE_MS)
        })
}

impl App {
    pub(crate) unsafe fn sync_badge_timer(&mut self, visible: bool, iconic: bool, wake: bool) {
        let elapsed_ms = if visible && !iconic {
            self.hidden_since = None;
            0
        } else {
            let now = Instant::now();
            if wake {
                self.hidden_since = Some(now);
            }
            now.duration_since(*self.hidden_since.get_or_insert(now))
                .as_millis() as u64
        };
        let next_ms = badge_timer_interval_ms(visible, iconic, elapsed_ms);
        if next_ms != self.badge_interval_ms && SetTimer(self.host, BADGE_TIMER, next_ms, None) != 0
        {
            if self.badge_interval_ms > next_ms {
                PostMessageW(self.host, WM_TIMER, BADGE_TIMER, 0);
            }
            self.badge_interval_ms = next_ms;
        }
    }

    pub(super) unsafe fn wake_badge_timer(&mut self) {
        self.sync_badge_timer(
            IsWindowVisible(self.host) != 0,
            IsIconic(self.host) != 0,
            true,
        );
    }

    fn unread(&self) -> usize {
        self.clients.iter().filter(|c| c.unread()).count()
    }

    pub(super) fn total_unread(&self) -> u32 {
        self.clients
            .iter()
            .map(Client::effective_unread_count)
            .fold(0, u32::saturating_add)
    }

    pub(super) unsafe fn unread_items(&self) -> Vec<ui::ItemView> {
        let raw = self
            .clients
            .iter()
            .filter(|c| c.is_docked() && c.unread() && c.valid())
            .map(ui::ItemView::from)
            .collect();
        desktop::rank_unread_items(raw)
    }

    pub(super) fn use_custom_tray_popup(&self) -> bool {
        self.tray_v4 && self.tray_popup_available
    }

    unsafe fn pending(&self) -> Option<usize> {
        // 规范第 06 节：管理器托盘未读直达按有效未读数降序，同数按页签顺序优先（纯红点保底计 1）。
        let candidates: Vec<(usize, u32)> = self
            .clients
            .iter()
            .enumerate()
            .filter(|(_, c)| c.pending.is_some() && c.is_docked() && c.valid())
            .map(|(i, c)| (i, c.effective_unread_count().max(1)))
            .collect();
        pick_unread_target(&candidates)
    }

    unsafe fn best_unread(&self) -> Option<usize> {
        let candidates: Vec<(usize, u32)> = self
            .clients
            .iter()
            .enumerate()
            .filter(|(_, c)| c.unread() && c.is_docked() && c.valid())
            .map(|(i, c)| (i, c.effective_unread_count().max(1)))
            .collect();
        pick_unread_target(&candidates)
    }

    pub(super) unsafe fn update_tray(&mut self) {
        let unread = self.unread_items();
        if self.tray
            && !desktop::tray(
                self.host,
                NIM_MODIFY,
                &unread,
                self.pulse.icon(),
                self.use_custom_tray_popup(),
            )
        {
            let (added, v4) = desktop::tray_add(self.host, &unread, self.pulse.icon());
            if added {
                self.tray_v4 = v4;
            }
        }
        self.tray_popup.update_items(self.host, self.dark, unread);
    }

    pub(super) unsafe fn update_badges(&mut self) {
        self.update_badges_inner(true);
    }

    unsafe fn schedule_preview_probes(&mut self) {
        let now = Instant::now();
        for c in &mut self.clients {
            if !c.is_docked() || !c.valid() || c.kind == Kind::WeCom {
                continue;
            }
            if !c.unread() {
                c.clear_preview();
                continue;
            }
            let sig = (c.badge_count, c.count, c.tray_flash, c.badge);
            let sig_changed = c.preview_sig != Some(sig);
            let delay = next_preview_probe_delay_secs(
                c.kind,
                sig_changed,
                c.unread_preview.is_some(),
                c.preview_empty_retries,
            );
            if delay == 0 {
                c.preview_empty_retries = 0;
            } else if c.preview_probe_at.is_some_and(|due| now < due) {
                continue;
            }
            if self
                .account_tx
                .try_send(client::UiaRequest::ProbePreview {
                    id: c.id,
                    hwnd: c.hwnd as usize,
                    pid: c.pid,
                    kind: c.kind,
                })
                .is_ok()
            {
                c.preview_sig = Some(sig);
                if c.kind == Kind::WeChat && !sig_changed && c.unread_preview.is_none() {
                    c.preview_empty_retries = c.preview_empty_retries.saturating_add(1);
                }
                let delay = next_preview_probe_delay_secs(
                    c.kind,
                    false,
                    c.unread_preview.is_some(),
                    c.preview_empty_retries,
                );
                c.preview_probe_at = Some(now + Duration::from_secs(delay));
            }
        }
    }

    pub(super) unsafe fn update_badges_inner(&mut self, redraw: bool) {
        self.schedule_preview_probes();
        self.pulse.sync(self.host, self.pending().is_some());
        if redraw {
            self.sync_render();
        }
        let unread = self.unread();
        let title = if unread > 0 {
            format!("OneChat · {unread} 个窗口有未读消息")
        } else {
            "OneChat".into()
        };
        let wanted = wide(&title);
        let mut cur = [0u16; 128];
        let len = GetWindowTextW(self.host, cur.as_mut_ptr(), cur.len() as i32) as usize;
        if cur[..len] != wanted[..wanted.len().saturating_sub(1)] {
            SetWindowTextW(self.host, wanted.as_ptr());
        }
        self.taskbar_badge.sync(self.host, self.total_unread());
        self.update_tray();
        self.emit_wecom_notifications();
        if redraw {
            self.invalidate_host();
            if self.docked_bar_mode {
                desktop::invalidate_host_iconic_thumbnail(self.host);
            }
        }
    }

    pub(super) unsafe fn probe_accounts(&mut self) {
        let now = Instant::now();
        for c in &mut self.clients {
            let need_account = c.kind != Kind::WeCom && c.account.is_none() && c.account_probes < 8;
            // 后台账号也要补采，但不能从重叠的桌面位置取图。
            let need_avatar = prepare_avatar_probe(c, now)
                && IsIconic(c.hwnd) == 0
                && IsWindowVisible(c.hwnd) != 0
                && IsIconic(GetAncestor(c.hwnd, GA_ROOT)) == 0;
            if !need_account && !need_avatar {
                continue;
            }
            // 下次允许重试的时间也标识本次请求。失败或没有回包时，保留重试。
            let avatar_at = need_avatar.then(|| now + Duration::from_secs(2));
            if self.account_tx.try_send(client::UiaRequest::ProbeAccount {
                id: c.id,
                avatar_at,
                allow_screen: !c.is_docked() || (self.active_id == Some(c.id) && !c.parked()),
                hwnd: c.hwnd as usize,
                pid: c.pid,
                kind: c.kind,
            }).is_ok() {
                if need_account {
                    c.account_probes += 1;
                }
                if need_avatar {
                    record_avatar_probe_sent(c, avatar_at);
                }
            }
        }
    }

    unsafe fn emit_wecom_notifications(&mut self) {
        for i in 0..self.clients.len() {
            let c = &self.clients[i];
            if c.kind == Kind::WeCom && c.unread() && c.notify_armed {
                self.emit_account_notification(i, None);
            }
        }
    }

    unsafe fn emit_account_notification(
        &mut self,
        idx: usize,
        preview: Option<&client::UnreadPreview>,
    ) {
        let c = &self.clients[idx];
        let fg = GetForegroundWindow();
        let host_visible = IsWindowVisible(self.host) != 0 && IsIconic(self.host) == 0;
        let viewing_active = self.active_id == Some(c.id)
            && (fg == self.host || self.is_active_native_dock_window(fg));
        let count = c.unread_count();
        let dedupe_key = preview.map_or_else(
            || (count, String::new(), String::new()),
            |p| (count, p.sender.clone(), p.snippet.clone()),
        );
        if !should_emit_desktop_balloon(
            self.settings.unified_notifications && self.tray,
            !host_visible || !viewing_active,
            c.notify_armed,
            c.last_notified_preview.as_ref(),
            &dedupe_key,
        ) {
            return;
        }
        let (title, body) = if let Some(p) = preview {
            let body = if p.snippet.trim().is_empty() {
                "发来一条新消息".to_owned()
            } else {
                p.snippet.clone()
            };
            (format!("{} · {}", c.name(), p.sender), body)
        } else {
            let body = if count > 0 {
                format!("{count} 条新消息")
            } else {
                "收到新消息".to_owned()
            };
            (c.name(), body)
        };
        if desktop::tray_notify_balloon(self.host, self.pulse.base_icon(), &title, &body) {
            let c = &mut self.clients[idx];
            c.notify_armed = false;
            c.last_notified_preview = Some(dedupe_key);
            self.last_balloon_client_id = Some(c.id);
        }
    }

    pub(super) unsafe fn apply_accounts(&mut self) {
        let before = self.current().map(|c| c.hwnd);
        let mut ui_changed = false;
        let mut sort_needed = false;
        let mut save_needed = false;
        let now = Instant::now();
        while let Ok(res) = self.account_rx.try_recv() {
            // id 跨接入保持不变，销毁后即使 HWND 和 PID 被复用也不会串号。
            let Some(i) = self
                .clients
                .iter()
                .position(|c| res.matches(c))
            else {
                continue;
            };
            let c = &mut self.clients[i];
            if let Some(next_preview) = res.preview {
                if c.unread() {
                    if c.unread_preview != next_preview {
                        let has_preview = next_preview.is_some();
                        if c.unread_preview.is_some() != has_preview {
                            c.preview_empty_retries = 0;
                            let delay =
                                next_preview_probe_delay_secs(c.kind, false, has_preview, 0);
                            c.preview_probe_at = Some(now + Duration::from_secs(delay));
                        }
                        c.unread_preview = next_preview.clone();
                        ui_changed = true;
                    }
                    self.emit_account_notification(i, next_preview.as_ref());
                }
                continue;
            }
            if c.account.is_some() && res.account.is_some() && c.account != res.account {
                // 同一窗口重新登录时，旧账号的图不能留给新账号。
                ui_changed |= c.account_avatar.take().is_some();
                c.avatar_rechecks_left = 0;
                c.avatar_probe_at = None;
            }
            if let Some(avatar) = res.avatar {
                ui_changed |= apply_avatar_update(c, avatar, now);
            }
            if let Some(account) = res.account {
                if self.clients[i].account.as_deref() != Some(account.as_str()) {
                    self.clients[i].account = Some(account);
                    if let Some(prof) = self.settings.profile_for(&self.clients[i]) {
                        self.clients[i].tone = prof.tone;
                        self.clients[i].badge_mode = prof.resolved_mode();
                        self.clients[i].avatar_path = prof.avatar_path;
                        ui_changed = true;
                    }
                    if self.clients[i].note.is_empty() {
                        if let Some(note) = self.settings.note_for(&self.clients[i]) {
                            self.clients[i].note = note;
                            ui_changed = true;
                        }
                    } else {
                        let note = self.clients[i].note.clone();
                        self.settings.set_note(&self.clients[i], &note);
                        save_needed = true;
                    }
                    if self.settings.rank(&self.clients[i]) != usize::MAX {
                        sort_needed = true;
                        ui_changed = true;
                    }
                }
            }
        }
        if sort_needed {
            self.clients
                .sort_by_key(|c| (self.settings.rank(c), c.start_time, c.pid, c.hwnd));
            if let Some(h) = before {
                if let Some(c) = self.clients.iter().find(|c| c.hwnd == h) {
                    self.active_id = Some(c.id);
                }
            }
        }
        if ui_changed {
            self.refresh_list();
            if sort_needed {
                self.layout();
            } else {
                self.redraw_host();
            }
        }
        if save_needed {
            self.settings.remember(&self.clients);
            self.save();
        }
    }

    pub(super) unsafe fn sample_client_now(&mut self, i: usize) {
        let c = &mut self.clients[i];
        if c.kind == Kind::WeCom || !c.valid() {
            return;
        }
        let Some(d) = &mut c.native_dock else {
            return;
        };
        self.sampler.send(badge::Request {
            kind: c.kind,
            hwnd: c.hwnd as usize,
            pid: c.pid,
            generation: c.generation,
        });
        d.last_badge_sample = Some(Instant::now());
    }

    pub(super) unsafe fn sample(&mut self) {
        if self.resizing || self.clients.is_empty() {
            return;
        }
        if self.detach_classic_clients() {
            return;
        }
        let mut changed = false;
        self.hide_native_dock_tabs();
        let fg = GetForegroundWindow();
        let viewing_active = IsWindowVisible(self.host) != 0
            && IsIconic(self.host) == 0
            && (fg == self.host || self.is_active_native_dock_window(fg));
        for i in 0..self.clients.len() {
            let c = &mut self.clients[i];
            if !c.is_docked() || !c.valid() {
                continue;
            }
            if let Some(n) = c.title_count() {
                if c.set_count(n) {
                    changed = true;
                }
            }
            if c.kind == Kind::WeCom {
                if viewing_active
                    && self.active_id == Some(c.id)
                    && !c.parked()
                    && (c.flash || c.pending.is_some())
                {
                    changed |= c.clear_transient_unread();
                    self.tray_flash.acknowledge(c.number);
                }
                continue;
            }
            let last_sample = c.native_dock.as_ref().and_then(|d| d.last_badge_sample);
            if !should_skip_badge_sample(
                c.kind == Kind::Qq,
                c.parked(),
                Instant::now(),
                self.switch_quiet_at,
                last_sample,
            ) {
                self.sample_client_now(i);
            }
        }
        if changed {
            self.update_badges();
        } else {
            self.schedule_preview_probes();
            self.taskbar_badge.sync(self.host, self.total_unread());
            self.emit_wecom_notifications();
        }
    }

    pub(super) unsafe fn schedule_fast_badge(&self) {
        if IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0 {
            return;
        }
        let Some(c) = self.current() else {
            return;
        };
        if c.kind == Kind::WeCom || !c.valid() || c.parked() {
            return;
        }
        let is_qq = c.kind == Kind::Qq;
        if is_qq
            && should_skip_badge_sample(true, false, Instant::now(), self.switch_quiet_at, None)
        {
            return;
        }
        SetTimer(self.host, FAST_BADGE_TIMER, fast_badge_ms(is_qq), None);
    }

    pub(super) unsafe fn sample_fast_badge(&mut self) {
        if self.resizing || IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0 {
            return;
        }
        let Some(i) = self.active_index() else {
            return;
        };
        let c = &self.clients[i];
        if !c.parked()
            && !should_skip_badge_sample(
                c.kind == Kind::Qq,
                false,
                Instant::now(),
                self.switch_quiet_at,
                None,
            )
        {
            self.sample_client_now(i);
        }
    }

    pub(super) unsafe fn focus_unread(&self, i: usize, after_current: bool) {
        if let Some(c) = self
            .clients
            .get(i)
            .filter(|c| c.kind != Kind::WeCom && c.valid() && c.is_docked())
        {
            let cancel_gen = client::cancel_focus_unread();
            let _ = self.account_tx.try_send(client::UiaRequest::FocusUnread {
                hwnd: c.hwnd as usize,
                pid: c.pid,
                generation: c.generation,
                cancel_gen,
                kind: c.kind,
                after_current,
            });
        }
    }

    unsafe fn focus_unread_by_id(&self, client_id: Option<u64>, after_current: bool) {
        if let Some(id) = client_id {
            if let Some(i) = self.index_of(id) {
                self.focus_unread(i, after_current);
            }
        }
    }

    pub(super) unsafe fn open_from_tray(&mut self) {
        let target = self.pending();
        let target_id = target.and_then(|i| self.clients.get(i)).map(|c| c.id);
        self.show(target);
        self.focus_unread_by_id(target_id, false);
    }

    pub(super) unsafe fn open_unread_explicit(&mut self) {
        let target = self.pending().or_else(|| self.best_unread());
        let target_id = target.and_then(|i| self.clients.get(i)).map(|c| c.id);
        self.show(target);
        if target.is_some() {
            self.focus_unread_by_id(target_id, false);
        } else {
            self.show_toast("当前没有未读消息");
        }
    }

    pub(super) unsafe fn open_unread_account(&mut self, client_id: u64) {
        self.tray_popup.hide();
        let states: Vec<(u64, bool, bool)> = self
            .clients
            .iter()
            .map(|c| (c.id, c.is_docked(), c.valid()))
            .collect();
        let Some(idx) = resolve_open_account_target(&states, client_id) else {
            if IsWindowVisible(self.host) != 0 && IsIconic(self.host) == 0 {
                self.show_toast("该账号已弹出或关闭");
            }
            return;
        };
        let target_id = self.clients[idx].id;
        // show() 在主窗口已可见时可能提前 return，务必显式补调 focus_unread。
        self.show(Some(idx));
        self.focus_unread_by_id(Some(target_id), false);
    }

    pub(super) unsafe fn next_unread_account_after(&mut self, start_idx: Option<usize>) {
        let attached: Vec<usize> = self
            .clients
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_docked() && c.unread() && c.valid())
            .map(|(i, _)| i)
            .collect();
        if attached.is_empty() {
            self.show_toast("所有未读消息都看完了");
            return;
        }
        let next = match start_idx {
            Some(cur) => attached
                .iter()
                .copied()
                .find(|&i| i > cur)
                .unwrap_or(attached[0]),
            None => attached[0],
        };
        let switching_account = Some(next) != start_idx;
        if switching_account {
            self.select(next, true);
            self.focus_unread(next, false);
        } else {
            // 仅当前账号有未读且之后无更多会话：环绕回当前账号顶部尝试定位首个普通未读（不误清未读）。
            self.focus_unread(next, false);
        }
    }

    pub(super) unsafe fn trigger_next_unread(&mut self) {
        let has_any = self
            .clients
            .iter()
            .any(|c| c.is_docked() && c.unread() && c.valid());
        if !has_any {
            self.show_toast("所有未读消息都看完了");
            return;
        }
        if let Some(cur) = self.active_index() {
            let c = &self.clients[cur];
            if c.is_docked() && c.unread() && c.valid() {
                self.focus_unread(cur, true);
                return;
            }
            self.next_unread_account_after(Some(cur));
        } else {
            self.next_unread_account_after(None);
        }
    }
}

pub(super) fn pick_unread_target(candidates: &[(usize, u32)]) -> Option<usize> {
    // 有效未读数降序，同数按页签顺序（索引升序）优先。
    candidates
        .iter()
        .copied()
        .max_by(|(ia, ca), (ib, cb)| ca.cmp(cb).then_with(|| ib.cmp(ia)))
        .map(|(i, _)| i)
}

pub(super) fn resolve_open_account_target(
    clients: &[(u64, bool, bool)],
    target_id: u64,
) -> Option<usize> {
    clients
        .iter()
        .position(|&(id, embedded, valid)| id == target_id && embedded && valid)
}
