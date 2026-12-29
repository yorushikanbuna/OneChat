mod events;
mod lifecycle;
mod modals;
mod native_dock;
mod tray_badge;

#[cfg(test)]
mod tests;

use self::modals::run_pending_modal;
use self::tray_badge::{BADGE_TIMER, FAST_BADGE_TIMER};
use super::*;

pub(super) use self::events::winproc;

const MODAL_TRIGGER: u32 = WM_APP + 13;
const ACTIVATE_DOCK: u32 = WM_APP + 42;
const MINIMIZE_HOST: u32 = WM_APP + 43;
const HOST_MINIMIZED: u32 = WM_APP + 44;
const BOSS_KEY_HOTKEY_ID: i32 = 1;
const DOCK_REFIT_TIMER: usize = 6;
const TOAST_TIMER: usize = 8;
const DOCK_ZORDER_TIMER: usize = 9;
const HOST_RESTORE_GUARD: Duration = Duration::from_millis(300);

static SHELL_MSG: AtomicU32 = AtomicU32::new(0);

#[allow(clippy::too_many_arguments)]
pub(super) fn should_toggle_minimize_on_taskbar_activate(
    docked_bar_mode: bool,
    modal_open: bool,
    activate_kind: u32,
    host_visible: bool,
    host_iconic: bool,
    dock_visible_unparked: bool,
    cursor_on_taskbar_buttons: bool,
    last_fg_was_dock_pair: bool,
    recently_restored: bool,
) -> bool {
    docked_bar_mode
        && !modal_open
        && activate_kind == WA_ACTIVE
        && host_visible
        && !host_iconic
        && dock_visible_unparked
        && cursor_on_taskbar_buttons
        && last_fg_was_dock_pair
        && !recently_restored
}

enum PendingModal {
    TrayMenu,
    SettingsDialog,
    ManageDialog,
    AddDialog,
    ShortcutsDialog,
    RenameAccount(u64),
    AccountMenu(u64, Option<RECT>),
    TabMoreMenu(RECT),
}

pub(super) struct Render {
    canvas: ui::Canvas,
    view: ui::HostView,
    layout: ui::Layout,
    active_idx: isize,
    focused_vis: isize,
    total_clients: usize,
    vis_hwnds: Vec<usize>,
    toast_active: bool,
    pulse_bits: isize,
}

impl Render {
    unsafe fn new(dark: bool, canvas: ui::Canvas) -> Self {
        let mut view = ui::HostView::default();
        view.dark = dark;
        Self {
            canvas,
            view,
            layout: ui::Layout::default(),
            active_idx: -1,
            focused_vis: -1,
            total_clients: 0,
            vis_hwnds: Vec::new(),
            toast_active: false,
            pulse_bits: 0,
        }
    }
}

pub(super) struct App {
    pub(super) host: HWND,
    pub(super) clients: Vec<Client>,
    qq_classic_count: usize,
    stage_rect: RECT,
    docked_bar_mode: bool,
    pseudo_maximized: bool,
    restore_stage_rect: Option<RECT>,
    syncing_from_native_dock: bool,
    dock_refit_retries: u8,
    dock_zorder_retries: u8,
    dock_pending_park_others: bool,
    dock_restoring_from_iconic: bool,
    dock_pending_activate: bool,
    host_minimize_pending: bool,
    last_host_restore_at: Option<Instant>,
    pub(in crate::app) seam: native_dock::SeamBacking,
    dock_preview_cache: Option<native_dock::DockPreviewSnapshot>,
    active_id: Option<u64>,
    focused_id: Option<u64>,
    only_unread: bool,
    scroll_x: f32,
    hover: ui::Hit,
    pressed: ui::Hit,
    focus: ui::Hit,
    pub(super) keyboard_focus: bool,
    drag_start: Option<(u64, POINT, usize)>,
    drag_active: Option<(u64, usize)>,
    toast: Option<(String, Instant)>,
    toast_win: ui::ToastWindow,
    hover_card: ui::HoverCard,
    last_esc_toast: Option<Instant>,
    last_balloon_client_id: Option<u64>,
    tray_popup: ui::TrayUnreadPopup,
    pending_modal: Option<PendingModal>,
    pub(super) modal_open: bool,
    pub(super) settings: Settings,
    boss_key_registered: bool,
    boss_key_conflict: bool,
    badge_interval_ms: u32,
    hidden_since: Option<Instant>,
    dark: bool,
    header_dark: bool,
    pub(super) tray: bool,
    last_tray_open: Option<Instant>,
    skip_next_tray_up: bool,
    tray_v4: bool,
    tray_popup_available: bool,
    last_tray_lbuttonup: Option<Instant>,
    pulse: notify::Pulse,
    taskbar_badge: notify::TaskbarBadge,
    native_click: notify::NativeClick,
    tray_flash: notify::TrayFlash,
    native_tray: notify::NativeTrayHider,
    qq_notif: notify::QqNotificationSuppressor,
    startup_auto_attach: bool,
    shell: u32,
    taskbar: u32,
    taskbar_btn: u32,
    sampler: badge::Sender,
    badge_rx: std::sync::mpsc::Receiver<badge::SampleResult>,
    account_tx: std::sync::mpsc::SyncSender<client::UiaRequest>,
    account_rx: std::sync::mpsc::Receiver<client::AccountResult>,
    control_guard: Option<Instant>,
    switch_quiet_at: Option<Instant>,
    resizing: bool,
}

thread_local! {
    pub(super) static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    pub(super) static RENDER: RefCell<Option<Render>> = const { RefCell::new(None) };
    static ACTIVE_DLG: std::cell::Cell<HWND> = const { std::cell::Cell::new(null_mut()) };
}

impl App {
    pub(super) unsafe fn new(
        host: HWND,
        canvas: ui::Canvas,
        settings: Settings,
        startup: bool,
    ) -> Self {
        let dark = settings.dark();
        let (header_bg, header_dark) = ui::resolve_header_style(dark, settings.header_color);
        desktop::title_style(host, dark, true);
        let mut stage_rect = RECT::default();
        GetWindowRect(host, &mut stage_rect);
        ui::set_host_stage_state(host, stage_rect, false, false);
        RENDER.with(|cell| *cell.borrow_mut() = Some(Render::new(dark, canvas)));
        RegisterShellHookWindow(host);
        let pulse = notify::Pulse::new();
        let taskbar_badge = notify::TaskbarBadge::new();
        let (sampler, badge_rx) = badge::worker(host);
        let (account_tx, account_rx) = client::account_worker(host);
        let tray_flash = notify::TrayFlash::start(host);
        let (tray, tray_v4) = desktop::tray_add(host, &[], pulse.icon());
        let hidden_startup = startup && tray;
        let startup_auto_attach = hidden_startup && settings.auto_attach_enabled();
        Self {
            host,
            clients: vec![],
            qq_classic_count: 0,
            stage_rect,
            docked_bar_mode: false,
            pseudo_maximized: false,
            restore_stage_rect: None,
            syncing_from_native_dock: false,
            dock_refit_retries: 0,
            dock_zorder_retries: 0,
            dock_pending_park_others: false,
            dock_restoring_from_iconic: false,
            dock_pending_activate: false,
            host_minimize_pending: false,
            last_host_restore_at: None,
            seam: native_dock::SeamBacking::new(header_bg),
            dock_preview_cache: None,
            active_id: None,
            focused_id: None,
            only_unread: false,
            scroll_x: 0.0,
            hover: ui::Hit::None,
            pressed: ui::Hit::None,
            focus: ui::Hit::Add,
            keyboard_focus: false,
            drag_start: None,
            drag_active: None,
            toast: None,
            toast_win: ui::ToastWindow::new(),
            hover_card: ui::HoverCard::new(),
            last_esc_toast: None,
            last_balloon_client_id: None,
            tray_popup: ui::TrayUnreadPopup::new(),
            pending_modal: None,
            modal_open: false,
            settings,
            boss_key_registered: false,
            boss_key_conflict: false,
            badge_interval_ms: 0,
            hidden_since: None,
            dark,
            header_dark,
            tray,
            last_tray_open: None,
            skip_next_tray_up: false,
            tray_v4,
            tray_popup_available: true,
            last_tray_lbuttonup: None,
            pulse,
            taskbar_badge,
            native_click: notify::NativeClick::default(),
            tray_flash,
            native_tray: notify::NativeTrayHider::new(),
            qq_notif: notify::QqNotificationSuppressor::new(),
            startup_auto_attach,
            shell: {
                let s = RegisterWindowMessageW(w!("SHELLHOOK"));
                SHELL_MSG.store(s, Ordering::Relaxed);
                s
            },
            taskbar: RegisterWindowMessageW(w!("TaskbarCreated")),
            taskbar_btn: RegisterWindowMessageW(w!("TaskbarButtonCreated")),
            sampler,
            badge_rx,
            account_tx,
            account_rx,
            control_guard: None,
            switch_quiet_at: None,
            resizing: false,
        }
    }

    pub(super) unsafe fn sync_boss_key(&mut self) {
        if self.settings.boss_key_enabled {
            if !self.boss_key_registered {
                self.boss_key_registered = RegisterHotKey(
                    self.host,
                    BOSS_KEY_HOTKEY_ID,
                    MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                    u32::from(b'C'),
                ) != 0;
                self.boss_key_conflict = !self.boss_key_registered;
            }
        } else {
            if self.boss_key_registered {
                UnregisterHotKey(self.host, BOSS_KEY_HOTKEY_ID);
                self.boss_key_registered = false;
            }
            self.boss_key_conflict = false;
        }
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.clients.iter().position(|c| c.id == id)
    }

    fn active_index(&self) -> Option<usize> {
        self.active_id.and_then(|id| self.index_of(id))
    }

    fn ensure_active(&mut self) {
        if self.active_index().is_none() {
            self.active_id = self.clients.first().map(|c| c.id);
        }
        if self.focused_id.and_then(|id| self.index_of(id)).is_none() {
            self.focused_id = self.active_id;
        }
    }

    pub(super) fn visible_indices(&self) -> Vec<usize> {
        self.clients
            .iter()
            .enumerate()
            .filter(|(_, c)| !self.only_unread || c.unread())
            .map(|(i, _)| i)
            .collect()
    }

    pub(super) fn current(&self) -> Option<&Client> {
        self.active_index().and_then(|i| self.clients.get(i))
    }

    fn sync_toast_render(&self) {
        let active = self.toast.is_some();
        RENDER.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                if let Some(r) = s.as_mut() {
                    r.toast_active = active;
                }
            }
        });
    }

    unsafe fn clear_toast(&mut self) {
        KillTimer(self.host, TOAST_TIMER);
        self.toast = None;
        self.toast_win.hide();
        self.sync_toast_render();
    }

    unsafe fn expire_toast_if_due(&mut self) {
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= Duration::from_millis(2400))
        {
            self.clear_toast();
        } else if self.toast.is_none() && self.toast_win.is_visible() {
            self.toast_win.hide();
        }
    }

    unsafe fn show_toast(&mut self, msg: impl Into<String>) {
        if IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0 {
            self.clear_toast();
            return;
        }
        let text = msg.into();
        self.toast_win.show(self.host, self.dark, &text);
        self.toast = Some((text, Instant::now()));
        self.sync_toast_render();
        SetTimer(self.host, TOAST_TIMER, 2400, None);
    }

    unsafe fn update_hover_card(&mut self) {
        if self.modal_open
            || self.drag_active.is_some()
            || IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
        {
            self.hover_card.hide();
            return;
        }
        let target_vis = match self.hover {
            ui::Hit::Account(i) => Some(i),
            _ if self.keyboard_focus => match self.focus {
                ui::Hit::Account(i) => Some(i),
                _ => None,
            },
            _ => None,
        };
        let Some(target_vis) = target_vis else {
            self.hover_card.hide();
            return;
        };
        let Some(anchor) = self.screen_rect_for(ui::Hit::Account(target_vis)) else {
            self.hover_card.hide();
            return;
        };
        let vis = self.visible_indices();
        let Some(&idx) = vis.get(target_vis) else {
            self.hover_card.hide();
            return;
        };
        let c = &self.clients[idx];
        let state = if c.is_docked() {
            "已接入"
        } else if c.failed.is_some() {
            "接入失败"
        } else {
            "独立窗口"
        };
        let unread_str = if c.unread_count() > 0 {
            format!(" · {} 条未读", c.unread_count())
        } else if c.unread() {
            " · 有新消息".to_owned()
        } else {
            String::new()
        };
        let title = c.name();
        let subtitle = if c.unread() {
            if let Some(preview) = &c.unread_preview {
                let badge = desktop::format_unread_badge(c.unread_count());
                format!("{} · {badge}", preview.summary())
            } else {
                format!("{} · {state}{unread_str}", c.kind.label())
            }
        } else {
            format!("{} · {state}", c.kind.label())
        };
        self.hover_card
            .show(self.host, self.dark, c.id, &title, &subtitle, anchor);
    }

    unsafe fn ensure_visible_tab(&mut self, vis_i: usize) {
        let l = self.current_layout();
        let Some(&row) = l.account_rows.get(vis_i) else {
            return;
        };
        let left = l.account_clip[0];
        let right = left + l.account_clip[2];
        if row[0] < left {
            self.scroll_x = (self.scroll_x - (left - row[0])).clamp(0.0, l.max_scroll);
        } else if row[0] + row[2] > right {
            self.scroll_x = (self.scroll_x + (row[0] + row[2] - right)).clamp(0.0, l.max_scroll);
        }
    }

    unsafe fn current_layout(&self) -> ui::Layout {
        let r = ui::rect(self.host);
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let vis = self.visible_indices();
        let pending_free = self.clients.iter().filter(|c| !c.is_docked()).count();
        let cur_state = self.current().map(|c| (c.is_docked(), pending_free));
        ui::compute_layout(
            r.right,
            r.bottom,
            dpi,
            vis.len(),
            self.only_unread,
            cur_state,
            self.scroll_x,
        )
    }

    unsafe fn screen_rect_for(&self, hit: ui::Hit) -> Option<RECT> {
        let l = self.current_layout();
        let dip_r = l.hit_rect(hit)?;
        let mut r = ui::dip_to_px_rect(dip_r, l.dpi);
        let mut tl = POINT {
            x: r.left,
            y: r.top,
        };
        let mut br = POINT {
            x: r.right,
            y: r.bottom,
        };
        ClientToScreen(self.host, &mut tl);
        ClientToScreen(self.host, &mut br);
        r.left = tl.x;
        r.top = tl.y;
        r.right = br.x;
        r.bottom = br.y;
        Some(r)
    }

    unsafe fn sync_render(&mut self) {
        self.ensure_active();
        let vis = self.visible_indices();
        let layout = self.current_layout();
        self.scroll_x = self.scroll_x.clamp(0.0, layout.max_scroll);
        let visible_items: Vec<ui::ItemView> = vis
            .iter()
            .map(|&i| ui::ItemView::from(&self.clients[i]))
            .collect();
        let active_item = self.current().map(ui::ItemView::from);
        let pending_free = self.clients.iter().filter(|c| !c.is_docked()).count();
        let view = ui::HostView {
            header_dark: self.header_dark,
            header_bg: self.settings.header_color,
            only_unread: self.only_unread,
            dark: self.dark,
            maximized: self.pseudo_maximized || IsZoomed(self.host) != 0,
            visible_items,
            active_id: self.active_id,
            active_item,
            pending_free,
            hover: self.hover,
            pressed: self.pressed,
            focus: self.focus,
            keyboard_focus: self.keyboard_focus,
            drag: self.drag_active,
            qq_classic_count: self.qq_classic_count,
        };
        let active_idx = self.active_index().map_or(-1, |i| i as isize);
        let focused_vis = self
            .focused_id
            .and_then(|fid| vis.iter().position(|&i| self.clients[i].id == fid))
            .map_or(-1, |i| i as isize);
        let total_clients = self.clients.len();
        let vis_hwnds: Vec<usize> = vis.iter().map(|&i| self.clients[i].hwnd as usize).collect();
        let toast_active = self.toast.is_some();
        let pulse_bits = self.pulse.state_bits() | ((self.total_unread() as isize) << 8);
        RENDER.with(|cell| {
            if let Some(r) = cell.borrow_mut().as_mut() {
                r.view = view;
                r.layout = layout;
                r.active_idx = active_idx;
                r.focused_vis = focused_vis;
                r.total_clients = total_clients;
                r.vis_hwnds = vis_hwnds;
                r.toast_active = toast_active;
                r.pulse_bits = pulse_bits;
            }
        });
    }

    unsafe fn invalidate_host(&self) {
        InvalidateRect(self.host, null(), 0);
    }

    unsafe fn redraw_host(&mut self) {
        self.sync_render();
        self.invalidate_host();
    }

    unsafe fn save_window_rect(&mut self) {
        if IsWindow(self.host) == 0 {
            return;
        }
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);
        let (r, next_max) = if self.docked_bar_mode {
            let saved = if self.pseudo_maximized {
                self.restore_stage_rect.unwrap_or(self.stage_rect)
            } else {
                self.stage_rect
            };
            (saved, self.pseudo_maximized)
        } else {
            let mut wp = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(self.host, &mut wp) == 0 {
                return;
            }
            (
                wp.rcNormalPosition,
                wp.showCmd == SW_SHOWMAXIMIZED as u32 || IsZoomed(self.host) != 0,
            )
        };
        if r.right - r.left < min_w.min(300) || r.bottom - r.top < min_h.min(200) {
            return;
        }
        // 绝不将 40 DIP 顶栏高度写入配置文件，始终保存完整阶段高度。
        let next_rect = Some([r.left, r.top, r.right, r.bottom]);
        if self.settings.window != next_rect || self.settings.maximized != next_max {
            self.settings.window = next_rect;
            self.settings.maximized = next_max;
            self.save();
        }
    }

    unsafe fn save(&mut self) {
        if let Err(e) = self.settings.save() {
            self.show_toast(format!("配置保存失败，本次设置可能无法保留：{e}"));
        }
    }

    unsafe fn refresh_list(&mut self) {
        self.ensure_active();
        self.tray_flash.sync_clients(&self.clients);
        if self.clients.iter().any(Client::is_docked) {
            self.hide_native_dock_tabs();
            SetTimer(self.host, notify::TRAY_INPUT, 15, None);
        } else {
            KillTimer(self.host, notify::TRAY_INPUT);
            self.native_click = notify::NativeClick::default();
        }
        self.native_tray.sync(
            &self.clients,
            self.settings.hide_client_tray,
            self.qq_classic_count,
        );
        self.update_badges();
    }

    fn mark_host_restored(&mut self) {
        self.last_host_restore_at = Some(Instant::now());
        LAST_FG_WAS_DOCK_PAIR.store(true, Ordering::Relaxed);
    }

    unsafe fn show(&mut self, target: Option<usize>) {
        LAST_FG_WAS_DOCK_PAIR.store(true, Ordering::Relaxed);
        client::cancel_focus_unread();
        if let Some(i) = target.filter(|&i| i < self.clients.len()) {
            if IsWindowVisible(self.host) != 0
                && IsIconic(self.host) == 0
                && self.active_index() != Some(i)
            {
                native_dock::bring_window_to_foreground(self.host);
                self.select(i, true);
                return;
            }
            if self.active_index() != Some(i) {
                KillTimer(self.host, FAST_BADGE_TIMER);
                self.switch_quiet_at = Some(Instant::now());
            }
            self.active_id = Some(self.clients[i].id);
            self.focused_id = Some(self.clients[i].id);
        }
        if let Some(idx) = self.active_index() {
            if self.clients[idx].is_docked() {
                self.clients[idx].acknowledge();
                let num = self.clients[idx].number;
                self.tray_flash.acknowledge(num);
            }
        }
        let was_hidden_or_iconic = IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0;
        if was_hidden_or_iconic {
            self.mark_host_restored();
            self.control_guard = None;
        }
        self.host_minimize_pending = false;
        self.sync_host_geometry_mode();
        self.sync_render();
        self.invalidate_host();
        ShowWindow(
            self.host,
            if IsIconic(self.host) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        UpdateWindow(self.host);
        native_dock::bring_window_to_foreground(self.host);
        if let Some(idx) = self.active_native_dock_index() {
            self.show_native_dock(idx, true);
        } else {
            self.park_all_native_docks();
            SetFocus(self.host);
        }
        if was_hidden_or_iconic {
            self.wake_badge_timer();
        }
        self.update_badges();
    }

    unsafe fn release(&mut self) -> bool {
        client::cancel_focus_unread();
        self.dock_pending_park_others = false;
        self.cancel_zorder_settle();
        self.seam.hide();
        self.native_tray.restore_all();
        for i in 0..self.clients.len() {
            if self.clients[i].native_dock.is_some() {
                let _ = self.detach_native_dock(i, false);
            }
        }
        let _ = self.qq_notif.restore();
        self.seam.destroy();
        true
    }

    unsafe fn theme(&mut self) {
        self.dark = self.settings.dark();
        let (header_bg, header_dark) = ui::resolve_header_style(self.dark, self.settings.header_color);
        self.header_dark = header_dark;
        self.seam.set_rgb(header_bg);
        self.sync_host_title_style();
        if self.tray_popup.is_visible() {
            let unread = self.unread_items();
            self.tray_popup.update_items(self.host, self.dark, unread);
        }
        self.sync_render();
        RedrawWindow(
            self.host,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
        if self.docked_bar_mode {
            desktop::invalidate_host_iconic_thumbnail(self.host);
        }
    }

    unsafe fn sync_host_title_style(&self) {
        let dark = if self.docked_bar_mode { self.header_dark } else { self.dark };
        desktop::title_style(self.host, dark, self.host_wants_rounded_corners());
    }
}

fn next_free_number(clients: &[Client]) -> usize {
    (1usize..)
        .find(|&n| !clients.iter().any(|c| c.number == n))
        .unwrap()
}

fn prepare_avatar_probe(c: &mut Client, now: Instant) -> bool {
    if c.badge_mode != desktop::BadgeMode::Account {
        return false;
    }
    if c.account_avatar.is_none() {
        return c.avatar_probe_at.is_none_or(|due| now >= due);
    }
    if c.avatar_probe_at.is_some_and(|due| now >= due) {
        if c.avatar_rechecks_left == 0 {
            c.avatar_probe_at = None;
            return false;
        }
        return true;
    }
    false
}

fn record_avatar_probe_sent(c: &mut Client, avatar_at: Option<Instant>) {
    if c.account_avatar.is_some() {
        c.avatar_rechecks_left = c.avatar_rechecks_left.saturating_sub(1);
    }
    c.avatar_probe_at = avatar_at;
}

fn apply_avatar_update(c: &mut Client, avatar: client::Avatar, now: Instant) -> bool {
    let first_capture = c.account_avatar.is_none();
    let achromatic = avatar.is_achromatic();
    let mut changed = false;
    if c.account_avatar.as_deref() != Some(&avatar) {
        c.account_avatar = Some(std::sync::Arc::new(avatar));
        changed = true;
    }
    if first_capture {
        if achromatic {
            c.avatar_rechecks_left = 2;
            c.avatar_probe_at = Some(now + Duration::from_secs(2));
        } else {
            c.avatar_rechecks_left = 1;
            c.avatar_probe_at = Some(now + Duration::from_secs(3));
        }
    } else if !achromatic {
        c.avatar_rechecks_left = 0;
        c.avatar_probe_at = None;
    } else if c.avatar_rechecks_left > 0 {
        c.avatar_probe_at = Some(now + Duration::from_secs(4));
    } else {
        c.avatar_probe_at = None;
    }
    changed
}

fn schedule_avatar_recheck_on_dock(c: &mut Client, now: Instant) {
    if c.account_avatar.is_none() {
        c.avatar_probe_at = None;
    } else {
        let min_rechecks = if c
            .account_avatar
            .as_deref()
            .is_some_and(client::Avatar::is_achromatic)
        {
            2
        } else {
            1
        };
        c.avatar_rechecks_left = c.avatar_rechecks_left.max(min_rechecks);
        c.avatar_probe_at = Some(now + Duration::from_millis(200));
    }
}

fn schedule_manual_avatar_refresh(c: &mut Client, now: Instant) {
    c.avatar_rechecks_left = c.avatar_rechecks_left.max(1);
    c.avatar_probe_at = Some(now);
}
