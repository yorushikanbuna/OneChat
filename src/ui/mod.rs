mod canvas;
mod overlays;
mod rail;

use super::*;
use client::{Client, Kind};
use self::rail::{RAIL_FOOT_H, RAIL_PAD_TOP, RAIL_ROW_STRIDE};

pub use canvas::Canvas;
pub(crate) use canvas::{
    color, current_desktop_name, dcomp_disabled_by_env, is_default_desktop_name,
    F_ACC, F_BTN, F_HEAD, F_MENU, F_SUB, F_SUB_C,
};
pub(crate) use overlays::Scrim;
pub use overlays::{
    compute_tray_popup_pos, point_in_keepalive_zone, show_edit_account, show_popover,
    show_popover_sized, validate_note, EditResult, HoverCard, KeepAliveAction, PopoverIcon,
    PopoverRow, PopupKeepAlive, ToastWindow, TrayUnreadPopup,
};
pub use rail::RailOverlay;

pub const LAUNCH: usize = 102;
pub const SCAN: usize = 103;
pub const MENU: usize = 104;
pub const NOTE: usize = 105;
pub const LOCATE: usize = 106;
pub const DOCK: usize = 107;
pub const POP: usize = 108;
pub const DOCK_ALL: usize = 109;
pub const MANAGE_WINDOWS: usize = 114;
pub const SHORTCUTS: usize = 115;
pub const WIN_MIN: usize = 116;
pub const WIN_MAX: usize = 117;
pub const WIN_CLOSE: usize = 118;
pub const PIN_FIRST: usize = 119;
pub const DIALOG_REFRESH: u32 = WM_APP + 20;

pub const RAIL_SELECT: u32 = WM_APP + 31;
pub const RAIL_RCLICK: u32 = WM_APP + 32;
pub const RAIL_ADD: u32 = WM_APP + 33;
pub const RAIL_MORE: u32 = WM_APP + 34;
pub const RAIL_RESET_FILTER: u32 = WM_APP + 35;
pub const RAIL_REORDER: u32 = WM_APP + 36;
pub const RAIL_HOVER: u32 = WM_APP + 37;

pub const FILTER_UNREAD: usize = 112;
pub const NEXT_UNREAD: usize = 113;
pub const MOVE: u32 = WM_APP + 3;
pub const SELECT: u32 = WM_APP + 4;
pub const QUERY_STATE: u32 = WM_APP + 10;
pub const QUERY_HIT_POINT: u32 = WM_APP + 11;
pub const QUERY_ITEM_CHAR: u32 = WM_APP + 12;

pub unsafe fn reduced_motion() -> bool {
    let mut anim = 1i32;
    if SystemParametersInfoW(
        0x1042, // SPI_GETCLIENTAREAANIMATION
        0,
        (&mut anim as *mut i32).cast(),
        0,
    ) != 0
    {
        anim == 0
    } else {
        false
    }
}

pub const VACANT_SIDE_W: i32 = 56;
pub const MIN_CLIENT_W: i32 = 696;
pub const MIN_HOST_H: i32 = 560;

pub const TONES: [u32; 6] = [0x137956, 0x4764AA, 0xA75C3F, 0x9367AD, 0xA03963, 0x3D5363];

pub fn kind_accent(kind: Kind) -> u32 {
    match kind {
        Kind::WeChat => 0x07C160,
        Kind::Qq => 0x0099FF,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RailSurface {
    pub bg: u32,
    pub active_bg: u32,
    pub hover_bg: u32,
    pub divider: u32,
    pub icon: u32,
    pub width_dip: f32,
    pub top_safe_dip: f32,
    pub bot_reserve_dip: f32,
}

pub fn rail_surface(kind: Kind, dark: bool) -> RailSurface {
    match (kind, dark) {
        (Kind::WeChat, false) => RailSurface {
            bg: 0xE0E0E0,
            active_bg: 0xD0D0D0,
            hover_bg: 0xD6D6D6,
            divider: 0xC6C6C6,
            icon: 0x555555,
            width_dip: 57.0,
            top_safe_dip: 278.0,
            bot_reserve_dip: 112.0,
        },
        (Kind::WeChat, true) => RailSurface {
            bg: 0x262626,
            active_bg: 0x343434,
            hover_bg: 0x2E2E2E,
            divider: 0x3A3A3A,
            icon: 0xB8B8B8,
            width_dip: 57.0,
            top_safe_dip: 278.0,
            bot_reserve_dip: 112.0,
        },
        (Kind::Qq, false) => RailSurface {
            bg: 0xF5F5F5,
            active_bg: 0xE7E7E7,
            hover_bg: 0xEDEDED,
            divider: 0xDCDCDC,
            icon: 0x555555,
            width_dip: 50.0,
            top_safe_dip: 295.0,
            bot_reserve_dip: 132.0,
        },
        (Kind::Qq, true) => RailSurface {
            bg: 0x1B1B1B,
            active_bg: 0x2A2A2A,
            hover_bg: 0x232323,
            divider: 0x303030,
            icon: 0xB8B8B8,
            width_dip: 50.0,
            top_safe_dip: 295.0,
            bot_reserve_dip: 132.0,
        },
    }
}

pub fn compute_rail_overlay_dip_rect(
    client_h_dip: f32,
    kind: Kind,
    item_count: usize,
    only_unread: bool,
) -> [f32; 4] {
    let surf = rail_surface(kind, false);
    let n = item_count.max(if only_unread { 1 } else { 0 });
    // 始终预留底部 28 DIP 供悬停才显示的 + / ⋯ 按钮使用，避免鼠标移入时头像跳动。
    let desired_h = RAIL_PAD_TOP + (n as f32) * RAIL_ROW_STRIDE + RAIL_FOOT_H;
    let avail_bot = (client_h_dip - surf.bot_reserve_dip).max(surf.top_safe_dip + 44.0);
    let avail_h = (avail_bot - surf.top_safe_dip).max(44.0);
    let dock_h = desired_h.min(avail_h);
    let dock_top = (avail_bot - dock_h).max(surf.top_safe_dip);
    [0.0, dock_top, surf.width_dip, dock_h]
}

pub fn side_width(show_vacant: bool) -> i32 {
    if show_vacant {
        VACANT_SIDE_W
    } else {
        0
    }
}

pub fn min_host_width() -> i32 {
    MIN_CLIENT_W
}

pub fn item_height() -> i32 {
    44
}

pub fn scale(n: i32, dpi: i32) -> i32 {
    (n * dpi + 48) / 96
}

pub fn colorref(rgb: u32) -> u32 {
    (rgb & 0xff00) | (rgb >> 16) | ((rgb & 0xff) << 16)
}

pub unsafe fn rect(w: HWND) -> RECT {
    let mut r = RECT::default();
    GetClientRect(w, &mut r);
    r
}

pub unsafe fn embed_area(host: HWND) -> RECT {
    let r = rect(host);
    RECT {
        left: 0,
        top: 0,
        right: r.right,
        bottom: r.bottom,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Hit {
    #[default]
    None,
    Caption,
    Account(usize),
    NoUnreadReset,
    Add,
    Filter,
    NextUnread,
    Settings,
    WinMin,
    WinMax,
    WinClose,
    HeroPrimary,
    HeroSecondary,
    HeroLink,
}

#[derive(Clone)]
pub struct ItemView {
    pub id: u64,
    pub kind: Kind,
    pub tint: u32,
    pub badge_mode: desktop::BadgeMode,
    pub avatar_path: Option<String>,
    pub account_avatar: Option<std::sync::Arc<client::Avatar>>,
    #[allow(dead_code)]
    pub pid: u32,
    pub name: String,
    #[allow(dead_code)]
    pub status: String,
    pub badge_text: String,
    pub embedded: bool,
    pub failed: Option<&'static str>,
    pub unread: bool,
    pub count: u32,
    pub preview: Option<client::UnreadPreview>,
}

impl ItemView {
    pub fn effective_count(&self) -> u32 {
        if self.count > 0 {
            self.count
        } else if self.unread {
            1
        } else {
            0
        }
    }
}

fn note_initial(note: &str) -> String {
    match note.trim().chars().next() {
        Some(ch) if ch.is_ascii_lowercase() => ch.to_ascii_uppercase().to_string(),
        Some(ch) => ch.to_string(),
        None => String::new(),
    }
}

impl From<&Client> for ItemView {
    fn from(c: &Client) -> Self {
        let initial = note_initial(&c.note);
        let badge_text = if !initial.is_empty() {
            initial
        } else {
            match c.kind {
                Kind::Qq => format!("Q{}", c.number),
                Kind::WeChat => format!("{:02}", c.number),
            }
        };
        let state = if c.embedded.is_some() {
            "已接入"
        } else if c.failed.is_some() {
            "接入失败"
        } else {
            "独立窗口"
        };
        let tone_idx = c.tone.unwrap_or_else(|| c.number.saturating_sub(1)) % TONES.len();
        Self {
            id: c.id,
            kind: c.kind,
            tint: TONES[tone_idx],
            badge_mode: c.badge_mode,
            avatar_path: c.avatar_path.clone(),
            account_avatar: c.account_avatar.clone(),
            pid: c.pid,
            name: c.name(),
            status: format!("{} · {state}", c.kind.label()),
            badge_text,
            embedded: c.embedded.is_some(),
            failed: c.failed,
            unread: c.unread(),
            count: c.unread_count(),
            preview: c.unread_preview.clone(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Layout {
    pub dpi: i32,
    pub w_dip: f32,
    pub h_dip: f32,
    pub side_px: i32,
    pub embed: RECT,
    pub rail: [f32; 4],
    pub account_clip: [f32; 4],
    pub account_rows: Vec<[f32; 4]>,
    pub no_unread_btn: Option<[f32; 4]>,
    pub add_btn: [f32; 4],
    pub filter_btn: [f32; 4],
    pub next_btn: [f32; 4],
    pub divider_y: f32,
    pub settings_btn: [f32; 4],
    pub max_scroll: f32,
    pub show_vacant: bool,
    pub win_min: [f32; 4],
    pub win_max: [f32; 4],
    pub win_close: [f32; 4],
    pub hero_primary: Option<[f32; 4]>,
    pub hero_secondary: Option<[f32; 4]>,
    pub hero_link: Option<[f32; 4]>,
}

fn contains(r: [f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]
}

pub fn dip_to_px_rect(r: [f32; 4], dpi: i32) -> RECT {
    let f = dpi as f32 / 96.0;
    RECT {
        left: (r[0] * f).round() as i32,
        top: (r[1] * f).round() as i32,
        right: ((r[0] + r[2]) * f).round() as i32,
        bottom: ((r[1] + r[3]) * f).round() as i32,
    }
}

pub fn compute_layout(
    client_w: i32,
    client_h: i32,
    dpi: i32,
    visible_count: usize,
    only_unread: bool,
    current_state: Option<(bool, usize)>, // None = empty, Some((embedded, pending_free))
    scroll_y: f32,
) -> Layout {
    let dpi = dpi.max(96);
    let show_vacant = !current_state.is_some_and(|(embedded, _)| embedded);
    let side_dip = side_width(show_vacant) as f32;
    let side_px = scale(side_width(show_vacant), dpi);
    let w_dip = client_w as f32 * 96.0 / dpi as f32;
    let h_dip = client_h as f32 * 96.0 / dpi as f32;
    let rail = if show_vacant {
        [0.0, 0.0, side_dip, h_dip.max(0.0)]
    } else {
        [0.0, 0.0, 0.0, 0.0]
    };

    let bot_gap = 4.0;
    let btn_size = 36.0;
    let div_h = 9.0;
    let bot_total = 8.0 + btn_size * 3.0 + bot_gap * 2.0 + div_h + 10.0;
    let bot_top = (h_dip - bot_total).max(60.0);

    let bot_btn = |y: f32| -> [f32; 4] {
        [(side_dip - btn_size) / 2.0, y, btn_size, btn_size]
    };
    let filter_y = bot_top + 8.0;
    let next_y = filter_y + btn_size + bot_gap;
    let divider_y = next_y + btn_size + 4.0;
    let settings_y = divider_y + 5.0 + bot_gap;

    let account_clip = [0.0, 12.0, side_dip, (bot_top - 12.0).max(0.0)];
    let row_h = item_height() as f32;
    let row_gap = 4.0;

    let mut content_h = 0.0f32;
    if visible_count == 0 && only_unread {
        content_h += 56.0;
    } else if visible_count > 0 {
        content_h += visible_count as f32 * row_h + (visible_count.saturating_sub(1)) as f32 * row_gap;
    }
    let add_gap = if content_h > 0.0 { 6.0 } else { 0.0 };
    let add_y_unscrolled = content_h + add_gap;
    let total_content = add_y_unscrolled + row_h + 8.0;
    let max_scroll = (total_content - account_clip[3]).max(0.0);
    let scroll = scroll_y.clamp(0.0, max_scroll);

    let mut account_rows = Vec::with_capacity(visible_count);
    for i in 0..visible_count {
        let y = account_clip[1] + i as f32 * (row_h + row_gap) - scroll;
        account_rows.push([0.0, y, side_dip, row_h]);
    }
    let no_unread_btn = if visible_count == 0 && only_unread {
        Some([6.0, account_clip[1] + 6.0 - scroll, (side_dip - 12.0).max(0.0), 44.0])
    } else {
        None
    };
    let add_btn = [0.0, account_clip[1] + add_y_unscrolled - scroll, side_dip, row_h];

    let win_y = 0.0;
    let win_close = [(w_dip - 46.0).max(side_dip), win_y, 46.0, 32.0];
    let win_max = [win_close[0] - 46.0, win_y, 46.0, 32.0];
    let win_min = [win_max[0] - 46.0, win_y, 46.0, 32.0];

    let cx = side_dip + (w_dip - side_dip).max(0.0) / 2.0;
    let cy = h_dip / 2.0;
    let (hero_primary, hero_secondary, hero_link) = if !show_vacant {
        (None, None, None)
    } else if let Some((_, pending_free)) = current_state {
        let primary = Some([cx - 82.0, cy + 28.0, 164.0, 36.0]);
        let secondary = if pending_free > 1 {
            Some([cx - 82.0, cy + 72.0, 164.0, 36.0])
        } else {
            None
        };
        let link_y = if secondary.is_some() { cy + 118.0 } else { cy + 72.0 };
        (primary, secondary, Some([cx - 68.0, link_y, 136.0, 30.0]))
    } else {
        (
            Some([cx - 82.0, cy + 28.0, 164.0, 36.0]),
            Some([cx - 82.0, cy + 72.0, 164.0, 36.0]),
            None,
        )
    };

    Layout {
        dpi,
        w_dip,
        h_dip,
        side_px,
        embed: RECT {
            left: side_px,
            top: 0,
            right: client_w,
            bottom: client_h,
        },
        rail,
        account_clip,
        account_rows,
        no_unread_btn,
        add_btn,
        filter_btn: bot_btn(filter_y),
        next_btn: bot_btn(next_y),
        divider_y,
        settings_btn: bot_btn(settings_y),
        max_scroll,
        show_vacant,
        win_min,
        win_max,
        win_close,
        hero_primary,
        hero_secondary,
        hero_link,
    }
}

impl Layout {
    pub fn hit_test_dip(&self, x: f32, y: f32) -> Hit {
        if !self.show_vacant {
            return Hit::None;
        }
        if contains(self.win_close, x, y) {
            return Hit::WinClose;
        }
        if contains(self.win_max, x, y) {
            return Hit::WinMax;
        }
        if contains(self.win_min, x, y) {
            return Hit::WinMin;
        }
        if self.hero_primary.is_some_and(|r| contains(r, x, y)) {
            return Hit::HeroPrimary;
        }
        if self.hero_secondary.is_some_and(|r| contains(r, x, y)) {
            return Hit::HeroSecondary;
        }
        if self.hero_link.is_some_and(|r| contains(r, x, y)) {
            return Hit::HeroLink;
        }
        if contains(self.filter_btn, x, y) {
            return Hit::Filter;
        }
        if contains(self.next_btn, x, y) {
            return Hit::NextUnread;
        }
        if contains(self.settings_btn, x, y) {
            return Hit::Settings;
        }
        if contains(self.account_clip, x, y) {
            for (i, &r) in self.account_rows.iter().enumerate() {
                if contains(r, x, y) {
                    return Hit::Account(i);
                }
            }
            if self.no_unread_btn.is_some_and(|r| contains(r, x, y)) {
                return Hit::NoUnreadReset;
            }
            if contains(self.add_btn, x, y) {
                return Hit::Add;
            }
            return Hit::Caption;
        }
        if x < self.side_px as f32 * 96.0 / self.dpi as f32 {
            return Hit::Caption;
        }
        if y < 48.0 {
            return Hit::Caption;
        }
        Hit::None
    }

    pub fn hit_rect(&self, hit: Hit) -> Option<[f32; 4]> {
        match hit {
            Hit::Account(i) => self.account_rows.get(i).copied(),
            Hit::NoUnreadReset => self.no_unread_btn,
            Hit::Add => Some(self.add_btn),
            Hit::Filter => Some(self.filter_btn),
            Hit::NextUnread => Some(self.next_btn),
            Hit::Settings => Some(self.settings_btn),
            Hit::WinMin => self.show_vacant.then_some(self.win_min),
            Hit::WinMax => self.show_vacant.then_some(self.win_max),
            Hit::WinClose => self.show_vacant.then_some(self.win_close),
            Hit::HeroPrimary => self.hero_primary,
            Hit::HeroSecondary => self.hero_secondary,
            Hit::HeroLink => self.hero_link,
            Hit::None | Hit::Caption => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub frame: u32,
    pub rail: u32,
    pub ground: u32,
    pub paper: u32,
    pub muted: u32,
    pub rail_hover: u32,
    pub hover: u32,
    pub ink: u32,
    pub minor: u32,
    pub rail_icon: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub indicator: u32,
    pub focus: u32,
    pub badge: u32,
    pub divider: u32,
    pub danger: u32,
    pub close_hover: u32,
    pub dark: bool,
    pub high_contrast: bool,
}

unsafe fn is_high_contrast() -> bool {
    #[repr(C)]
    struct HighContrastW {
        cb_size: u32,
        dw_flags: u32,
        lpsz_default_scheme: *mut u16,
    }
    let mut hc = HighContrastW {
        cb_size: size_of::<HighContrastW>() as u32,
        dw_flags: 0,
        lpsz_default_scheme: null_mut(),
    };
    SystemParametersInfoW(
        0x0042, // SPI_GETHIGHCONTRAST
        hc.cb_size,
        (&mut hc as *mut HighContrastW).cast(),
        0,
    ) != 0
        && (hc.dw_flags & 1) != 0
}

unsafe fn sys_rgb(index: i32) -> u32 {
    let c = GetSysColor(index);
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

pub fn palette(dark: bool) -> Palette {
    if unsafe { is_high_contrast() } {
        let win = unsafe { sys_rgb(COLOR_WINDOW) };
        let text = unsafe { sys_rgb(COLOR_WINDOWTEXT) };
        let hi = unsafe { sys_rgb(COLOR_HIGHLIGHT) };
        let hi_text = unsafe { sys_rgb(COLOR_HIGHLIGHTTEXT) };
        let btn = unsafe { sys_rgb(COLOR_BTNFACE) };
        let gray = unsafe { sys_rgb(COLOR_GRAYTEXT) };
        return Palette {
            frame: win,
            rail: win,
            ground: win,
            paper: win,
            muted: btn,
            rail_hover: hi,
            hover: hi,
            ink: text,
            minor: gray,
            rail_icon: text,
            accent: hi,
            on_accent: hi_text,
            indicator: hi,
            focus: hi,
            badge: hi,
            divider: text,
            danger: hi,
            close_hover: hi,
            dark,
            high_contrast: true,
        };
    }
    if dark {
        Palette {
            frame: 0x1B1B1B,
            rail: 0x222222,
            ground: 0x141414,
            paper: 0x242424,
            muted: 0x2B2B2B,
            rail_hover: 0x353535,
            hover: 0x323232,
            ink: 0xECECEC,
            minor: 0xA0A0A0,
            rail_icon: 0xC8C8C8,
            accent: 0x4CC2FF,
            on_accent: 0x141414,
            indicator: 0x07C160,
            focus: 0x4CC2FF,
            badge: 0xFA5151,
            divider: 0x333333,
            danger: 0xFF8A93,
            close_hover: 0xC42B1C,
            dark: true,
            high_contrast: false,
        }
    } else {
        Palette {
            frame: 0xEAEAEA,
            rail: 0xE6E6E6,
            ground: 0xFAFAFA,
            paper: 0xFFFFFF,
            muted: 0xEFEFEF,
            rail_hover: 0xDCDCDC,
            hover: 0xEAEAEA,
            ink: 0x1F1F1F,
            minor: 0x6E6E6E,
            rail_icon: 0x555555,
            accent: 0x0078D4,
            on_accent: 0xFFFFFF,
            indicator: 0x07C160,
            focus: 0x0078D4,
            badge: 0xFA5151,
            divider: 0xDCDCDC,
            danger: 0xD13438,
            close_hover: 0xC42B1C,
            dark: false,
            high_contrast: false,
        }
    }
}

pub unsafe fn apply_rounded_window(w: HWND, dark: bool, p: Palette) {
    // 外轮廓和描边均交给 DWM，避免客户区描边与系统圆角分离。
    let border = (!p.dark || p.high_contrast).then(|| colorref(p.divider));
    apply_window_outline(w, dark, border);
}

unsafe fn apply_window_outline(w: HWND, dark: bool, border: Option<u32>) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    let dark_v = i32::from(dark);
    let border = border.unwrap_or(DWMWA_COLOR_NONE);
    for (attribute, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark_v as *const i32).cast()),
        (DWMWA_WINDOW_CORNER_PREFERENCE, (&DWMWCP_ROUND as *const i32).cast()),
        (DWMWA_BORDER_COLOR, (&border as *const u32).cast()),
    ] {
        DwmSetWindowAttribute(w, attribute as u32, value, 4);
    }
}

pub unsafe fn apply_flat_overlay_window(w: HWND, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let ncrp = 1i32; // DWMNCRP_DISABLED，去除 DWM 投影与非客户区装饰
    DwmSetWindowAttribute(w, 2, (&ncrp as *const i32).cast(), 4);
    let dark_v = dark as i32;
    DwmSetWindowAttribute(w, 20, (&dark_v as *const i32).cast(), 4);
    let corner = 1i32; // DWMWCP_DONOTROUND，直角贴合客户端左栏
    DwmSetWindowAttribute(w, 33, (&corner as *const i32).cast(), 4);
    let border = 0xFFFF_FFFEu32; // DWMWA_COLOR_NONE，零外边框
    DwmSetWindowAttribute(w, 34, (&border as *const u32).cast(), 4);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceBg {
    pub frame_rgb: u32,
    pub transparent_from_x: Option<i32>,
}

pub(crate) fn compute_surface_bg(
    frame_rgb: u32,
    glass_host: bool,
    show_vacant: bool,
    active_item: Option<&ItemView>,
    side_px: i32,
) -> SurfaceBg {
    // 仅在玻璃宿主生效且当前右侧实际显示已嵌入微信时对嵌入区打透明孔，空态/QQ/非玻璃均保持全不透明。
    let transparent_from_x = if glass_host
        && !show_vacant
        && active_item.is_some_and(|item| item.embedded && item.kind == Kind::WeChat)
    {
        Some(side_px.max(0))
    } else {
        None
    };
    SurfaceBg {
        frame_rgb,
        transparent_from_x,
    }
}

#[derive(Clone, Default)]
pub struct HostView {
    pub dark: bool,
    pub only_unread: bool,
    pub maximized: bool,
    pub visible_items: Vec<ItemView>,
    pub active_id: Option<u64>,
    pub active_item: Option<ItemView>,
    pub pending_free: usize,
    pub hover: Hit,
    pub pressed: Hit,
    pub focus: Hit,
    pub keyboard_focus: bool,
    pub drag: Option<(u64, usize)>,
    #[allow(dead_code)]
    pub tile_scales: HashMap<u64, f32>,
    #[allow(dead_code)]
    pub text_alpha: f32,
    #[allow(dead_code)]
    pub reduced_motion: bool,
    pub qq_classic_count: usize,
}

pub(crate) const QQ_EFFICIENCY_TIP: &str = "QQ 仅支持「效率模式」嵌入，经典模式暂不支持";

pub(crate) const QQ_CLASSIC_HINT_LINE2: &str =
    "在 QQ 设置→通用→界面模式 切为「效率模式」后刷新";

pub(crate) fn qq_classic_warn_fg(p: Palette) -> u32 {
    if p.high_contrast {
        p.accent
    } else if p.dark {
        0xF5C97B
    } else {
        0x8A5300
    }
}

pub(crate) fn qq_classic_hint_line1(count: usize) -> String {
    format!("检测到 {count} 个 QQ 经典模式窗口（暂不支持嵌入）")
}

pub(crate) fn qq_classic_toast_text(count: usize) -> String {
    format!("检测到 {count} 个 QQ 经典模式窗口，请在 QQ 切换为「效率模式」后刷新")
}

pub unsafe fn clamp_to_monitor(x: i32, y: i32, w: i32, h: i32, pt: POINT) -> (i32, i32) {
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(mon, &mut info) == 0 {
        return (x, y);
    }
    let work = info.rcWork;
    let margin = 8;
    let cx = x.clamp(
        work.left + margin,
        (work.right - w - margin).max(work.left + margin),
    );
    let cy = y.clamp(
        work.top + margin,
        (work.bottom - h - margin).max(work.top + margin),
    );
    (cx, cy)
}
