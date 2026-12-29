mod canvas;
mod overlays;

use super::*;
use client::{Client, Kind};

pub use canvas::Canvas;
pub(crate) use canvas::{
    color, current_desktop_name, dcomp_disabled_by_env, is_default_desktop_name,
    F_ACC, F_BTN, F_HEAD, F_MENU, F_SUB, F_SUB_C,
};
pub(crate) use overlays::{
    active_scrim_hwnd, Scrim,
};
pub use overlays::{
    compute_tray_popup_pos, point_in_keepalive_zone, show_edit_account, show_popover,
    show_popover_sized, validate_note, EditResult, HoverCard, KeepAliveAction, PopoverIcon,
    PopoverRow, PopupKeepAlive, ToastWindow, TrayUnreadPopup,
};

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

pub const FILTER_UNREAD: usize = 112;
pub const NEXT_UNREAD: usize = 113;
pub const MOVE: u32 = WM_APP + 3;
pub const SELECT: u32 = WM_APP + 4;
pub const QUERY_STATE: u32 = WM_APP + 10;
pub const QUERY_HIT_POINT: u32 = WM_APP + 11;
pub const QUERY_ITEM_CHAR: u32 = WM_APP + 12;
pub(crate) const SYNC_NATIVE_ZORDER: u32 = WM_APP + 41;

pub const HEADER_HEIGHT: i32 = 40;
pub const ACCOUNT_TAB_WIDTH: f32 = 136.0;
pub const MIN_CLIENT_W: i32 = 696;
pub const MIN_HOST_H: i32 = 560;

thread_local! {
    static HOST_STAGE_RECT: std::cell::Cell<(usize, RECT)> =
        const { std::cell::Cell::new((0, RECT { left: 0, top: 0, right: 0, bottom: 0 })) };
    static HOST_BAR_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static HOST_PSEUDO_MAX: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn set_host_stage_state(host: HWND, stage_rect: RECT, bar_mode: bool, pseudo_max: bool) {
    HOST_STAGE_RECT.with(|c| c.set((host as usize, stage_rect)));
    HOST_BAR_MODE.with(|c| c.set(bar_mode));
    HOST_PSEUDO_MAX.with(|c| c.set(pseudo_max));
}

pub(crate) fn is_host_bar_mode() -> bool {
    HOST_BAR_MODE.with(|c| c.get())
}

pub(crate) fn is_host_pseudo_maximized() -> bool {
    HOST_PSEUDO_MAX.with(|c| c.get())
}

pub(crate) unsafe fn host_stage_rect(owner: HWND) -> RECT {
    let (tracked, sr) = HOST_STAGE_RECT.with(|c| c.get());
    if !owner.is_null()
        && owner as usize == tracked
        && is_host_bar_mode()
        && sr.right - sr.left >= 100
        && sr.bottom - sr.top >= 100
    {
        return sr;
    }
    let mut r = RECT::default();
    GetWindowRect(owner, &mut r);
    r
}

pub(crate) unsafe fn is_host_stage_maximized(owner: HWND) -> bool {
    let tracked = HOST_STAGE_RECT.with(|c| c.get().0);
    (!owner.is_null() && owner as usize == tracked && is_host_pseudo_maximized())
        || IsZoomed(owner) != 0
}

pub const TONES: [u32; 6] = [0x137956, 0x4764AA, 0xA75C3F, 0x9367AD, 0xA03963, 0x3D5363];

pub fn kind_accent(kind: Kind) -> u32 {
    match kind {
        Kind::WeChat => 0x07C160,
        Kind::Qq => 0x0099FF,
        Kind::WeCom => 0x227BD7,
    }
}

pub fn min_host_width() -> i32 {
    MIN_CLIENT_W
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

pub fn content_bounds(width: i32, height: i32, dpi: i32) -> RECT {
    RECT {
        left: 0,
        top: scale(HEADER_HEIGHT, dpi).min(height),
        right: width,
        bottom: height,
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
    More,
    ScrollBack,
    ScrollForward,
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
                Kind::WeCom => "企".to_owned(),
            }
        };
        let state = if c.is_docked() {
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
            embedded: c.is_docked(),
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
    pub embed: RECT,
    pub account_clip: [f32; 4],
    pub account_rows: Vec<[f32; 4]>,
    pub no_unread_btn: Option<[f32; 4]>,
    pub add_btn: [f32; 4],
    pub more_btn: [f32; 4],
    pub scroll_back: Option<[f32; 4]>,
    pub scroll_forward: Option<[f32; 4]>,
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
    scroll_x: f32,
) -> Layout {
    let dpi = dpi.max(96);
    let show_vacant = !current_state.is_some_and(|(embedded, _)| embedded);
    let w_dip = client_w as f32 * 96.0 / dpi as f32;
    let h_dip = client_h as f32 * 96.0 / dpi as f32;
    let header = HEADER_HEIGHT as f32;
    let win_close = [w_dip - 46.0, 0.0, 46.0, header];
    let win_max = [win_close[0] - 46.0, 0.0, 46.0, header];
    let win_min = [win_max[0] - 46.0, 0.0, 46.0, header];
    // 左上角 Logo 区域触发「更多操作」菜单；右侧已接入态全宽留作标题栏拖动区。
    let more_btn = [0.0, 0.0, 40.0, header];
    let right_bound = if show_vacant { win_min[0] } else { w_dip };
    let strip_start = 40.0;
    let add_w = 36.0;
    let drag_reserve = 48.0;
    let strip_max_right = (right_bound - drag_reserve - add_w).max(strip_start);
    let content_w = if visible_count > 0 {
        visible_count as f32 * ACCOUNT_TAB_WIDTH
    } else if only_unread {
        132.0
    } else {
        0.0
    };
    let overflow = visible_count > 0 && content_w > strip_max_right - strip_start;
    let (scroll_back, scroll_forward, tab_left, tab_right) = if overflow {
        let back = [strip_start, 0.0, 26.0, header];
        let fwd = [strip_max_right - 26.0, 0.0, 26.0, header];
        (Some(back), Some(fwd), strip_start + 26.0, strip_max_right - 26.0)
    } else {
        let end = (strip_start + content_w).min(strip_max_right);
        (None, None, strip_start, end)
    };
    let account_clip = [tab_left, 0.0, (tab_right - tab_left).max(0.0), header];
    let max_scroll = if overflow {
        (content_w - account_clip[2]).max(0.0)
    } else {
        0.0
    };
    let scroll = scroll_x.clamp(0.0, max_scroll);
    let account_rows = (0..visible_count)
        .map(|i| [tab_left + i as f32 * ACCOUNT_TAB_WIDTH - scroll, 0.0, ACCOUNT_TAB_WIDTH, header])
        .collect();
    let no_unread_btn = (visible_count == 0 && only_unread)
        .then_some([tab_left, 0.0, 132.0_f32.min(account_clip[2]), header]);
    // `+` 紧贴页签列表（或溢出时的右滚箭头）右侧。
    let add_x = if overflow { strip_max_right } else { tab_right };
    let add_btn = [add_x, 0.0, add_w, header];

    let cx = w_dip / 2.0;
    let cy = (header + h_dip) / 2.0;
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
        embed: content_bounds(client_w, client_h, dpi),
        account_clip,
        account_rows,
        no_unread_btn,
        add_btn,
        more_btn,
        scroll_back,
        scroll_forward,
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
        if self.show_vacant && contains(self.win_close, x, y) {
            return Hit::WinClose;
        }
        if self.show_vacant && contains(self.win_max, x, y) {
            return Hit::WinMax;
        }
        if self.show_vacant && contains(self.win_min, x, y) {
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
        if contains(self.more_btn, x, y) {
            return Hit::More;
        }
        if contains(self.add_btn, x, y) {
            return Hit::Add;
        }
        if self.scroll_back.is_some_and(|r| contains(r, x, y)) {
            return Hit::ScrollBack;
        }
        if self.scroll_forward.is_some_and(|r| contains(r, x, y)) {
            return Hit::ScrollForward;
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
        }
        if (0.0..HEADER_HEIGHT as f32).contains(&y) {
            return Hit::Caption;
        }
        Hit::None
    }

    pub fn hit_rect(&self, hit: Hit) -> Option<[f32; 4]> {
        match hit {
            Hit::Account(i) => self.account_rows.get(i).and_then(|&[x, y, w, h]| {
                let left = x.max(self.account_clip[0]);
                let right = (x + w).min(self.account_clip[0] + self.account_clip[2]);
                (left < right).then_some([left, y, right - left, h])
            }),
            Hit::NoUnreadReset => self.no_unread_btn,
            Hit::Add => Some(self.add_btn),
            Hit::More => Some(self.more_btn),
            Hit::ScrollBack => self.scroll_back,
            Hit::ScrollForward => self.scroll_forward,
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

#[test]
fn top_tabs_do_not_overlap_the_embedded_client_or_overflow_controls() {
    for dpi in [96, 144, 192] {
        let w = scale(696, dpi);
        let h = scale(560, dpi);
        let full = compute_layout(w, h, dpi, 3, false, Some((true, 0)), 0.0);
        assert_eq!((full.embed.left, full.embed.top, full.embed.right, full.embed.bottom), (0, scale(40, dpi), w, h));
        // 左上角 Logo 区域触发 Hit::More
        assert_eq!(full.hit_test_dip(20.0, 20.0), Hit::More);
        assert_eq!(full.more_btn, [0.0, 0.0, 40.0, 40.0]);
        assert_eq!(full.hit_test_dip(70.0, 20.0), Hit::Account(0));
        assert_eq!(full.hit_test_dip(70.0, 40.0), Hit::None);
        // 3 个页签时 `+` 紧贴第 3 个页签右缘，右侧留出可拖动标题栏空白
        assert_eq!(full.add_btn[0], 40.0 + 3.0 * ACCOUNT_TAB_WIDTH);
        assert_eq!(full.hit_test_dip(full.add_btn[0] + 18.0, 20.0), Hit::Add);
        assert_eq!(full.hit_test_dip(full.add_btn[0] + full.add_btn[2] + 24.0, 20.0), Hit::Caption);
        assert!(full.hit_rect(Hit::WinClose).is_none());
        assert!(full.scroll_forward.is_none());

        let overflow = compute_layout(w, h, dpi, 10, false, Some((true, 0)), f32::MAX);
        assert!(overflow.hit_rect(Hit::Account(0)).is_none());
        let [x, _, width, _] = overflow.hit_rect(Hit::Account(9)).unwrap();
        assert_eq!(overflow.hit_test_dip(x + width / 2.0, 20.0), Hit::Account(9));
        let [sx, _, swidth, _] = overflow.scroll_forward.unwrap();
        assert_eq!(overflow.hit_test_dip(sx + swidth / 2.0, 20.0), Hit::ScrollForward);
        // 溢出时 `+` 紧贴右滚箭头右侧，且距右边界至少保留 48 DIP 拖动区
        assert_eq!(overflow.add_btn[0], sx + swidth);
        assert!(overflow.add_btn[0] + overflow.add_btn[2] <= overflow.w_dip - 48.0);

        let empty = compute_layout(w, h, dpi, 0, true, None, 0.0);
        assert_eq!(empty.hit_test_dip(70.0, 20.0), Hit::NoUnreadReset);
        assert_eq!(empty.add_btn[0], empty.no_unread_btn.unwrap()[0] + empty.no_unread_btn.unwrap()[2]);
        assert_eq!(empty.hit_test_dip(680.0, 20.0), Hit::WinClose);
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub frame: u32,
    pub ground: u32,
    pub paper: u32,
    pub muted: u32,
    pub hover: u32,
    pub ink: u32,
    pub minor: u32,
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
            ground: win,
            paper: win,
            muted: btn,
            hover: hi,
            ink: text,
            minor: gray,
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
            ground: 0x141414,
            paper: 0x242424,
            muted: 0x2B2B2B,
            hover: 0x323232,
            ink: 0xECECEC,
            minor: 0xA0A0A0,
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
            ground: 0xFAFAFA,
            paper: 0xFFFFFF,
            muted: 0xEFEFEF,
            hover: 0xEAEAEA,
            ink: 0x1F1F1F,
            minor: 0x6E6E6E,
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

pub const HEADER_PRESETS: [u32; 6] = [0xF3F3F3, 0xE8F0FA, 0xF4F1EA, 0x24272E, 0x1B2B44, 0x173128];

fn rgb_luma(rgb: u32) -> f32 {
    let r = ((rgb >> 16) & 0xFF) as f32;
    let g = ((rgb >> 8) & 0xFF) as f32;
    let b = (rgb & 0xFF) as f32;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn rgb_is_dark(rgb: u32) -> bool {
    rgb_luma(rgb) < 140.0
}

pub fn resolve_header_style(dark: bool, custom_rgb: Option<u32>) -> (u32, bool) {
    let p = palette(dark);
    let bg = if p.high_contrast { p.frame } else { custom_rgb.unwrap_or(p.frame) & 0xFFFFFF };
    (bg, rgb_is_dark(bg))
}

#[test]
fn header_style_uses_theme_or_custom_background() {
    assert!(rgb_is_dark(0x000000));
    assert!(rgb_is_dark(0x8B8B8B));
    assert!(!rgb_is_dark(0x8C8C8C));
    assert!(rgb_is_dark(0xFF0000));
    assert!(!rgb_is_dark(0x00FF00));
    for theme in [false, true] {
        let p = palette(theme);
        assert_eq!(resolve_header_style(theme, None), (p.frame, rgb_is_dark(p.frame)));
        for (i, rgb) in HEADER_PRESETS.into_iter().enumerate() {
            let expected = if p.high_contrast { (p.frame, rgb_is_dark(p.frame)) } else { (rgb, i >= 3) };
            assert_eq!(resolve_header_style(theme, Some(rgb)), expected);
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

#[derive(Clone, Default)]
pub struct HostView {
    pub header_dark: bool,
    pub header_bg: Option<u32>,
    pub only_unread: bool,
    pub dark: bool,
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
