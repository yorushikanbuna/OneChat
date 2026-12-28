mod events;
mod lifecycle;
mod modals;
mod qq_pulse;
mod tray_badge;
mod updates;

#[cfg(test)]
mod tests;

use self::modals::run_pending_modal;
use self::qq_pulse::{QQ_CURTAIN_TIMER, QQ_PULSE_TIMER, RAIL_REVEAL_DELAY_MS, RAIL_REVEAL_TIMER};
use self::tray_badge::{BADGE_TIMER, FAST_BADGE_TIMER};
use self::updates::{UPDATE_DELAY_TIMER, UPDATE_PERIOD_TIMER};
use super::*;

pub(super) use self::events::winproc;
#[cfg(test)]
pub(crate) use self::tests::test_client;

const MODAL_TRIGGER: u32 = WM_APP + 13;
const QQ_TSF_PULSE: u32 = WM_APP + 39;
const BOSS_KEY_HOTKEY_ID: i32 = 1;
const FIT_TIMER: usize = 6;
const TOAST_TIMER: usize = 8;
const ANIM_TIMER: usize = 9;
const CLIENT_DRAG_TIMER: usize = 10;
const PARK_TIMER: usize = 11;
const DBLCLK_MAX_TIMER: usize = 12;

const FIT_RETRY_MS: u32 = 120;
const FIT_MAX_RETRIES: u8 = 10;

static SHELL_MSG: AtomicU32 = AtomicU32::new(0);

fn next_fit_retry(current: u8, max: u8, need_retry: bool) -> Option<u8> {
    if !need_retry || current >= max {
        None
    } else {
        Some(current + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeferredWork {
    SyncOnly,
    Switch { activate: bool },
}

#[derive(Clone, Copy, Default)]
struct SyncOutcome {
    restored: bool,
    deferred: bool,
}

struct ClientDrag {
    hwnd: HWND,
    start_cursor: POINT,
    start_host: POINT,
    last_host: POINT,
}

enum PendingModal {
    TrayMenu,
    SettingsDialog,
    ManageDialog,
    AddDialog,
    ShortcutsDialog,
    RenameAccount(u64),
    AccountMenu(u64, Option<RECT>),
    RailMoreMenu(RECT),
}

enum UpdateState {
    Idle,
    Checking {
        manual: bool,
        had_available: bool,
    },
    UpToDate,
    Available(updater::ReleaseInfo),
    Downloading {
        info: updater::ReleaseInfo,
        downloaded: u64,
        total: u64,
    },
    Applying(updater::ReleaseInfo),
    Error {
        message: String,
        release_url: String,
        retry_info: Option<updater::ReleaseInfo>,
    },
}

pub(super) struct Render {
    canvas: ui::Canvas,
    view: ui::HostView,
    layout: ui::Layout,
    pane_brush_light: HBRUSH,
    pane_brush_dark: HBRUSH,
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
            pane_brush_light: CreateSolidBrush(ui::colorref(0xFAFAFA)),
            pane_brush_dark: CreateSolidBrush(ui::colorref(0x141414)),
            active_idx: -1,
            focused_vis: -1,
            total_clients: 0,
            vis_hwnds: Vec::new(),
            toast_active: false,
            pulse_bits: 0,
        }
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        unsafe {
            if !self.pane_brush_light.is_null() {
                DeleteObject(self.pane_brush_light as _);
            }
            if !self.pane_brush_dark.is_null() {
                DeleteObject(self.pane_brush_dark as _);
            }
        }
    }
}

pub(super) struct App {
    pub(super) host: HWND,
    pub(super) clients: Vec<Client>,
    qq_classic_count: usize,
    active_id: Option<u64>,
    focused_id: Option<u64>,
    only_unread: bool,
    scroll_y: f32,
    hover: ui::Hit,
    pressed: ui::Hit,
    focus: ui::Hit,
    pub(super) keyboard_focus: bool,
    drag_start: Option<(u64, POINT, usize)>,
    drag_active: Option<(u64, usize)>,
    toast: Option<(String, Instant)>,
    toast_win: ui::ToastWindow,
    hover_card: ui::HoverCard,
    rail_overlay: ui::RailOverlay,
    rail_hover_vis: Option<usize>,
    keep_rail_during_modal: bool,
    last_esc_toast: Option<Instant>,
    wechat_self_hide_at: Option<(u64, Instant)>,
    last_balloon_client_id: Option<u64>,
    in_qq_pulse: bool,
    qq_pulse_retries: u8,
    qq_curtain: Option<client::ScreenCurtain>,
    host_reveal_at: Option<Instant>,
    tray_popup: ui::TrayUnreadPopup,
    tile_scales: HashMap<u64, f32>,
    text_alpha: f32,
    anim_last: Instant,
    anim_running: bool,
    pending_modal: Option<PendingModal>,
    pub(super) modal_open: bool,
    pub(super) settings: Settings,
    boss_key_registered: bool,
    boss_key_conflict: bool,
    badge_interval_ms: u32,
    hidden_since: Option<Instant>,
    dark: bool,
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
    pub(super) startup: bool,
    startup_auto_attach: bool,
    shell: u32,
    taskbar: u32,
    taskbar_btn: u32,
    sampler: badge::Sender,
    badge_rx: std::sync::mpsc::Receiver<badge::SampleResult>,
    account_tx: std::sync::mpsc::SyncSender<client::UiaRequest>,
    account_rx: std::sync::mpsc::Receiver<client::AccountResult>,
    control_guard: Option<Instant>,
    client_drag: Option<ClientDrag>,
    last_pane_click: Option<(HWND, POINT, u64)>,
    last_pane_input: Option<Instant>,
    switch_quiet_at: Option<Instant>,
    fit_retries: u8,
    deferred_work: Option<DeferredWork>,
    resizing: bool,
    pending_reattach: Vec<updater::ReattachTarget>,
    pending_close_toast: Option<String>,
    update_tx: std::sync::mpsc::Sender<updater::WorkerEvent>,
    update_rx: std::sync::mpsc::Receiver<updater::WorkerEvent>,
    update_state: UpdateState,
    update_etag: Option<String>,
    last_available: Option<updater::ReleaseInfo>,
    download_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pending_apply: Option<(updater::ReleaseInfo, std::path::PathBuf)>,
    updating: bool,
}

thread_local! {
    // Win32 可在 ShowWindow / SetParent 内重入：绘制状态独立存放，永不因业务逻辑重入丢帧。
    pub(super) static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    pub(super) static RENDER: RefCell<Option<Render>> = const { RefCell::new(None) };
    static ACTIVE_DLG: std::cell::Cell<HWND> = const { std::cell::Cell::new(null_mut()) };
}

impl App {
    pub(super) unsafe fn new(
        host: HWND,
        mut canvas: ui::Canvas,
        settings: Settings,
        startup_args: updater::StartupArgs,
    ) -> Self {
        let dark = settings.dark();
        client::set_pane_theme(dark);
        let glass = desktop::title_style(host, dark, canvas.is_dcomp_active());
        client::set_pane_glass(glass);
        canvas.set_glass_host(glass);
        RENDER.with(|cell| *cell.borrow_mut() = Some(Render::new(dark, canvas)));
        RegisterShellHookWindow(host);
        let pulse = notify::Pulse::new();
        let taskbar_badge = notify::TaskbarBadge::new();
        let (sampler, badge_rx) = badge::worker(host);
        let (account_tx, account_rx) = client::account_worker(host);
        let (update_tx, update_rx) = std::sync::mpsc::channel();
        let tray_flash = notify::TrayFlash::start(host);
        let (tray, tray_v4) = desktop::tray_add(host, &[], pulse.icon());
        let hidden_startup =
            startup_args.startup && tray && startup_args.updated_from.is_none();
        let startup_auto_attach = hidden_startup && settings.auto_attach_enabled();
        Self {
            host,
            clients: vec![],
            qq_classic_count: 0,
            active_id: None,
            focused_id: None,
            only_unread: false,
            scroll_y: 0.0,
            hover: ui::Hit::None,
            pressed: ui::Hit::None,
            focus: ui::Hit::Add,
            keyboard_focus: false,
            drag_start: None,
            drag_active: None,
            toast: None,
            toast_win: ui::ToastWindow::new(),
            hover_card: ui::HoverCard::new(),
            rail_overlay: ui::RailOverlay::new(),
            rail_hover_vis: None,
            keep_rail_during_modal: false,
            last_esc_toast: None,
            wechat_self_hide_at: None,
            last_balloon_client_id: None,
            in_qq_pulse: false,
            qq_pulse_retries: 0,
            qq_curtain: None,
            host_reveal_at: None,
            tray_popup: ui::TrayUnreadPopup::new(),
            tile_scales: HashMap::new(),
            text_alpha: 1.0,
            anim_last: Instant::now(),
            anim_running: false,
            pending_modal: None,
            modal_open: false,
            settings,
            boss_key_registered: false,
            boss_key_conflict: false,
            badge_interval_ms: 0,
            hidden_since: None,
            dark,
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
            startup: startup_args.startup,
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
            client_drag: None,
            last_pane_click: None,
            last_pane_input: None,
            switch_quiet_at: None,
            fit_retries: 0,
            deferred_work: None,
            resizing: false,
            pending_reattach: startup_args.reattach,
            pending_close_toast: None,
            update_tx,
            update_rx,
            update_state: UpdateState::Idle,
            update_etag: None,
            last_available: None,
            download_cancel: None,
            pending_apply: None,
            updating: false,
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
        if IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
            || self.has_blocked_hidden_client()
        {
            self.clear_toast();
            return;
        }
        let text = msg.into();
        self.toast_win.show(self.host, self.dark, &text);
        self.toast = Some((text, Instant::now()));
        self.sync_toast_render();
        SetTimer(self.host, TOAST_TIMER, 2400, None);
    }

    unsafe fn start_anim(&mut self) {
        if ui::reduced_motion() {
            self.tile_scales.clear();
            self.text_alpha = 1.0;
            if self.anim_running {
                KillTimer(self.host, ANIM_TIMER);
                self.anim_running = false;
            }
            return;
        }
        if !self.anim_running {
            self.anim_last = Instant::now();
            self.anim_running = true;
            SetTimer(self.host, ANIM_TIMER, 16, None);
        }
    }

    unsafe fn tick_anim(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.anim_last).as_secs_f32().clamp(0.001, 0.05);
        self.anim_last = now;
        if ui::reduced_motion() {
            self.tile_scales.clear();
            self.text_alpha = 1.0;
            KillTimer(self.host, ANIM_TIMER);
            self.anim_running = false;
            self.redraw_host();
            return;
        }
        let vis = self.visible_indices();
        let mut active = false;
        let mut next_scales = HashMap::new();
        for (vis_i, &idx) in vis.iter().enumerate() {
            let id = self.clients[idx].id;
            let target = if self.pressed == ui::Hit::Account(vis_i) {
                0.97f32
            } else if self.hover == ui::Hit::Account(vis_i) {
                1.09f32
            } else {
                1.0f32
            };
            let cur = self.tile_scales.get(&id).copied().unwrap_or(1.0);
            let dur = if target < cur { 0.12 } else { 0.18 };
            let step = (dt / dur).min(1.0);
            let next = cur + (target - cur) * (1.0 - (1.0 - step).powi(2));
            if (next - target).abs() > 0.002 {
                next_scales.insert(id, next);
                active = true;
            } else if (target - 1.0).abs() > 0.002 {
                next_scales.insert(id, target);
            }
        }
        self.tile_scales = next_scales;
        self.text_alpha = 1.0;
        if !active {
            KillTimer(self.host, ANIM_TIMER);
            self.anim_running = false;
        }
        self.sync_render();
        self.invalidate_host();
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
        let embedded = self.current().is_some_and(|c| c.embedded.is_some());
        let (target_vis, anchor) = if embedded {
            let Some(vis_i) = self.rail_hover_vis else {
                self.hover_card.hide();
                return;
            };
            (vis_i, self.rail_overlay.item_screen_rect(vis_i))
        } else {
            let target = match self.hover {
                ui::Hit::Account(i) => Some(i),
                _ if self.keyboard_focus => match self.focus {
                    ui::Hit::Account(i) => Some(i),
                    _ => None,
                },
                _ => None,
            };
            let Some(vis_i) = target else {
                self.hover_card.hide();
                return;
            };
            (vis_i, self.screen_rect_for(ui::Hit::Account(vis_i)))
        };
        let Some(anchor) = anchor else {
            self.hover_card.hide();
            return;
        };
        let vis = self.visible_indices();
        let Some(&idx) = vis.get(target_vis) else {
            self.hover_card.hide();
            return;
        };
        let c = &self.clients[idx];
        let state = if c.embedded.is_some() {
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

    unsafe fn ensure_visible_row(&mut self, vis_i: usize) {
        let l = self.current_layout();
        let Some(&row) = l.account_rows.get(vis_i) else {
            return;
        };
        let clip_top = l.account_clip[1];
        let clip_bot = clip_top + l.account_clip[3];
        if row[1] < clip_top {
            self.scroll_y = (self.scroll_y - (clip_top - row[1]) - 4.0).clamp(0.0, l.max_scroll);
        } else if row[1] + row[3] > clip_bot {
            self.scroll_y = (self.scroll_y + (row[1] + row[3] - clip_bot) + 4.0).clamp(0.0, l.max_scroll);
        }
    }

    unsafe fn current_layout(&self) -> ui::Layout {
        let r = ui::rect(self.host);
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let vis = self.visible_indices();
        let pending_free = self.clients.iter().filter(|c| c.embedded.is_none()).count();
        let cur_state = self
            .current()
            .map(|c| (c.embedded.is_some(), pending_free));
        ui::compute_layout(
            r.right,
            r.bottom,
            dpi,
            vis.len(),
            self.only_unread,
            cur_state,
            self.scroll_y,
        )
    }

    unsafe fn screen_rect_for(&self, hit: ui::Hit) -> Option<RECT> {
        let l = self.current_layout();
        let dip_r = l.hit_rect(hit)?;
        let mut r = ui::dip_to_px_rect(dip_r, l.dpi);
        let mut tl = POINT { x: r.left, y: r.top };
        let mut br = POINT { x: r.right, y: r.bottom };
        ClientToScreen(self.host, &mut tl);
        ClientToScreen(self.host, &mut br);
        r.left = tl.x;
        r.top = tl.y;
        r.right = br.x;
        r.bottom = br.y;
        Some(r)
    }

    unsafe fn sync_rail_overlay(&mut self) {
        if self.is_host_reveal_animating(RAIL_REVEAL_DELAY_MS as u64) {
            self.rail_overlay.hide();
            return;
        }
        let vis = self.visible_indices();
        let visible_items: Vec<ui::ItemView> = vis
            .iter()
            .map(|&i| ui::ItemView::from(&self.clients[i]))
            .collect();
        let embedded_kind = self
            .current()
            .and_then(|c| c.embedded.as_ref().map(|_| c.kind));
        let show_rail = embedded_kind.is_some()
            && IsWindowVisible(self.host) != 0
            && IsIconic(self.host) == 0;
        let kind = embedded_kind.unwrap_or(Kind::WeChat);
        self.rail_overlay.sync(
            self.host,
            show_rail,
            kind,
            self.dark,
            self.modal_open && !self.keep_rail_during_modal,
            &visible_items,
            self.active_id,
            self.only_unread,
            self.has_available_update(),
        );
    }

    unsafe fn sync_render(&mut self) {
        self.sync_render_inner(true);
    }

    unsafe fn sync_render_inner(&mut self, update_rail: bool) {
        self.ensure_active();
        let vis = self.visible_indices();
        let layout = self.current_layout();
        self.scroll_y = self.scroll_y.clamp(0.0, layout.max_scroll);
        let visible_items: Vec<ui::ItemView> = vis
            .iter()
            .map(|&i| ui::ItemView::from(&self.clients[i]))
            .collect();
        let active_item = self.current().map(ui::ItemView::from);
        let pending_free = self.clients.iter().filter(|c| c.embedded.is_none()).count();
        let view = ui::HostView {
            dark: self.dark,
            only_unread: self.only_unread,
            maximized: IsZoomed(self.host) != 0,
            visible_items,
            active_id: self.active_id,
            active_item,
            pending_free,
            hover: self.hover,
            pressed: self.pressed,
            focus: self.focus,
            keyboard_focus: self.keyboard_focus,
            drag: self.drag_active,
            tile_scales: self.tile_scales.clone(),
            text_alpha: self.text_alpha,
            reduced_motion: ui::reduced_motion(),
            update_available: self.has_available_update(),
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
        if update_rail {
            self.sync_rail_overlay();
        }
    }

    unsafe fn invalidate_host(&self) {
        if !self.current().is_some_and(|c| c.embedded.is_some()) {
            InvalidateRect(self.host, null(), 0);
        }
    }

    unsafe fn redraw_host(&mut self) {
        self.sync_render();
        self.invalidate_host();
    }

    unsafe fn save_window_rect(&mut self) {
        if IsWindow(self.host) == 0 {
            return;
        }
        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(self.host, &mut wp) == 0 {
            return;
        }
        let r = wp.rcNormalPosition;
        if r.right - r.left < 300 || r.bottom - r.top < 200 {
            return;
        }
        let next_rect = Some([r.left, r.top, r.right, r.bottom]);
        let next_max = wp.showCmd == SW_SHOWMAXIMIZED as u32 || IsZoomed(self.host) != 0;
        if self.settings.window != next_rect || self.settings.maximized != next_max {
            self.settings.window = next_rect;
            self.settings.maximized = next_max;
            self.save();
        }
    }

    unsafe fn deactivate_all(&self) {
        for c in &self.clients {
            c.deactivate();
        }
    }

    unsafe fn focus_current_client(&self, notify_activate: bool) -> bool {
        if self.modal_open
            || self.keyboard_focus
            || self.client_drag.is_some()
            || IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
        {
            return false;
        }
        let Some(c) = self
            .current()
            .filter(|c| c.embedded.is_some() && !c.parked() && !c.hidden_by_close())
        else {
            return false;
        };
        let focused = c.focus_embedded();
        if notify_activate && focused {
            PostMessageW(c.hwnd, WM_NCACTIVATE, 1, 0);
            if c.kind != Kind::Qq {
                PostMessageW(c.hwnd, WM_ACTIVATE, WA_ACTIVE as usize, 0);
            }
            c.force_sync_screen_pos();
        }
        focused
    }

    unsafe fn save(&mut self) {
        if let Err(e) = self.settings.save() {
            self.show_toast(format!("配置保存失败，本次设置可能无法保留：{e}"));
        }
    }

    unsafe fn refresh_list(&mut self) {
        self.ensure_active();
        self.tray_flash.sync_clients(&self.clients);
        if self.clients.iter().any(|c| c.embedded.is_some()) {
            self.hide_qq_tabs();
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

    unsafe fn show(&mut self, target: Option<usize>) {
        client::cancel_focus_unread();
        KillTimer(self.host, PARK_TIMER);
        if let Some(i) = target.filter(|&i| i < self.clients.len()) {
            if self.clients[i].hidden_by_close() {
                self.avoid_hidden_by_close(i);
            } else {
                if IsWindowVisible(self.host) != 0
                    && IsIconic(self.host) == 0
                    && self.active_index() != Some(i)
                {
                    SetForegroundWindow(self.host);
                    self.select(i, true);
                    self.flush_pending_close_toast();
                    return;
                }
                if self.active_index() != Some(i) {
                    if let Some(old) = self.active_index().and_then(|p| self.clients.get(p)) {
                        self.deactivate_client_to_host(old);
                    }
                    KillTimer(self.host, FAST_BADGE_TIMER);
                    self.switch_quiet_at = Some(Instant::now());
                }
                self.active_id = Some(self.clients[i].id);
                self.focused_id = Some(self.clients[i].id);
                self.sync_render();
            }
        }
        if let Some(idx) = self.active_index() {
            self.avoid_hidden_by_close(idx);
        }
        if let Some(idx) = self.active_index() {
            if self.clients[idx].embedded.is_some() && !self.clients[idx].hidden_by_close() {
                self.clients[idx].acknowledge();
                let num = self.clients[idx].number;
                self.tray_flash.acknowledge(num);
                self.update_badges();
            }
        }
        let has_blocked_hidden = self.has_blocked_hidden_client();
        let was_hidden_or_iconic = IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0;
        if was_hidden_or_iconic && !has_blocked_hidden {
            self.sync_surfaces_for_restore();
        }
        if has_blocked_hidden {
            SetWindowPos(
                self.host,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        } else {
            ShowWindow(
                self.host,
                if IsIconic(self.host) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(self.host);
        }
        if was_hidden_or_iconic {
            self.wake_badge_timer();
            self.mark_host_reveal();
        }
        self.layout();
        self.flush_pending_close_toast();
        if !has_blocked_hidden {
            if let Some(idx) = self.active_index() {
                if self.clients[idx].embedded.is_some() && !self.clients[idx].hidden_by_close() {
                    self.clients[idx].activate();
                    self.schedule_qq_tsf_pulse();
                    self.update_badges();
                    return;
                }
            }
            SetFocus(self.host);
        } else {
            self.update_badges();
        }
    }

    unsafe fn release(&mut self) -> bool {
        client::cancel_focus_unread();
        self.clear_host_reveal();
        self.clear_qq_curtain();
        self.native_tray.restore_all();
        let mut ok = true;
        for c in &mut self.clients {
            ok &= if c.hidden_by_close() {
                c.detach_keep_hidden(&mut self.taskbar_badge)
            } else {
                c.detach(&mut self.taskbar_badge, false)
            };
        }
        if !ok {
            self.refresh_list();
            self.show(None);
            self.show_toast("有窗口尚未恢复，已取消退出。请等应用响应后重试");
        }
        ok
    }

    unsafe fn theme(&mut self) {
        self.dark = self.settings.dark();
        client::set_pane_theme(self.dark);
        let dcomp_active = RENDER.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|s| s.as_ref().map(|r| r.canvas.is_dcomp_active()))
                .unwrap_or(false)
        });
        let glass = desktop::title_style(self.host, self.dark, dcomp_active);
        client::set_pane_glass(glass);
        RENDER.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                if let Some(r) = s.as_mut() {
                    r.canvas.set_glass_host(glass);
                }
            }
        });
        if self.tray_popup.is_visible() {
            let unread = self.unread_items();
            self.tray_popup.update_items(self.host, self.dark, unread);
        }
        self.sync_render();
        for c in &self.clients {
            if let Some(e) = &c.embedded {
                InvalidateRect(e.pane, null(), 1);
            }
        }
        RedrawWindow(
            self.host,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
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
