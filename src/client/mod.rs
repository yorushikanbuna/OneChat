mod avatar;
mod discover;
mod embed;
mod ocr;
mod overlays;
mod uia;

use super::*;
use std::cell::Cell;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use avatar::Avatar;
pub(crate) use avatar::{detect_wechat_rail_avatar_rect, extract_avatar};
pub use discover::{discover, discover_qq_classic_count, parse_account_name};
pub(crate) use embed::restore_placement;
pub use embed::nc_insets;
pub(crate) use ocr::parse_wechat_ocr_row;
pub use overlays::{
    disable_window_ime_tsf, set_pane_client_drag, set_pane_glass, set_pane_modal_open,
    set_pane_theme,
};
pub use uia::account_worker;
pub(crate) use uia::{format_qq_preview_parts, parse_wechat_cell_preview};

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

static FOCUS_CANCEL_GEN: AtomicU64 = AtomicU64::new(0);

pub fn cancel_focus_unread() -> u64 {
    FOCUS_CANCEL_GEN.fetch_add(1, Ordering::SeqCst) + 1
}

fn focus_gen_active(expected: u64) -> bool {
    FOCUS_CANCEL_GEN.load(Ordering::SeqCst) == expected
}

pub fn next_client_id() -> u64 {
    NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

pub const ACCOUNT_READY: u32 = WM_APP + 9;
pub const NEXT_UNREAD_MISS: u32 = WM_APP + 15;
pub const PANE_CLICK: u32 = WM_APP + 16;
pub const PANE_INPUT: u32 = WM_APP + 18;
pub const WECOM_MAIN_PROFILE: &str = "wecom:main-window";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    WeChat,
    Qq,
    WeCom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceSync {
    Unchanged,
    Restored,
    Deferred,
}

impl Kind {
    pub fn can_embed(self) -> bool {
        self == Self::WeChat
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WeChat => "微信",
            Self::Qq => "QQ",
            Self::WeCom => "企业微信",
        }
    }

    pub fn matches_path(self, path: &std::path::Path) -> bool {
        path.file_name().is_some_and(|n| match self {
            Self::WeChat => {
                n.eq_ignore_ascii_case("Weixin.exe") || n.eq_ignore_ascii_case("WeChat.exe")
            }
            Self::Qq => n.eq_ignore_ascii_case("QQ.exe"),
            Self::WeCom => n.eq_ignore_ascii_case("WXWork.exe"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadPreview {
    pub sender: String,
    pub snippet: String,
}

impl UnreadPreview {
    pub fn summary(&self) -> String {
        let s = self.sender.trim();
        let m = self.snippet.trim();
        if m.is_empty() {
            s.to_owned()
        } else if s.is_empty() {
            m.to_owned()
        } else {
            format!("{s}：{m}")
        }
    }
}

pub struct Client {
    #[allow(dead_code)]
    pub id: u64,
    pub generation: u64,
    pub kind: Kind,
    pub hwnd: HWND,
    pub pid: u32,
    pub start_time: u64,
    pub key: String,
    pub account: Option<String>,
    pub account_probes: u8,
    pub number: usize,
    pub note: String,
    pub tone: Option<usize>,
    pub badge_mode: desktop::BadgeMode,
    pub avatar_path: Option<String>,
    pub account_avatar: Option<Arc<Avatar>>,
    pub avatar_probe_at: Option<Instant>,
    pub avatar_rechecks_left: u8,
    pub focus: HWND,
    pub badge: bool,
    pub badge_count: u32,
    pub flash: bool,
    pub tray_flash: bool,
    pub count: u32,
    // 按窗口记录本次尚未查看的提醒，拖拽改变顺序不会改变目标。
    pub pending: Option<Instant>,
    pub failed: Option<&'static str>,
    pub embedded: Option<Embedded>,
    pub native_dock: Option<NativeDock>,
    pub unread_preview: Option<UnreadPreview>,
    pub preview_probe_at: Option<Instant>,
    pub preview_sig: Option<(u32, u32, bool, bool)>,
    pub preview_empty_retries: u8,
    pub last_notified_preview: Option<(String, String)>,
}

pub struct NativeDock {
    pub placement: WINDOWPLACEMENT,
    pub orig_exstyle: u32,
    pub was_visible: bool,
    pub parked: bool,
    pub hidden_by_close: bool,
    pub last_badge_sample: Option<Instant>,
    pub self_move_until: Option<Instant>,
    pub self_hide_until: Option<Instant>,
}

pub struct Embedded {
    pub pane: HWND,
    pub surface: HWND,
    pub overlay: HWND,
    pub edge_overlay: HWND,
    pub parked: bool,
    pub hidden_by_close: bool,
    pub last_badge_sample: Option<Instant>,
    pub attached_at: u64,
    orig_parent: HWND,
    was_visible: bool,
    placement: WINDOWPLACEMENT,
    style: u32,
    exstyle: u32,
    last_screen_pos: Cell<Option<(i32, i32)>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    Minimize,
    Maximize,
    Close,
    Refit,
}

impl Client {
    pub fn name(&self) -> String {
        if self.note.is_empty() {
            format!("{} {}", self.kind.label(), self.number)
        } else {
            self.note.clone()
        }
    }
    pub fn is_docked(&self) -> bool {
        self.embedded.is_some() || self.native_dock.is_some()
    }
    pub fn parked(&self) -> bool {
        self.embedded
            .as_ref()
            .is_some_and(|e| e.parked)
            || self.native_dock.as_ref().is_some_and(|d| d.parked)
    }
    pub fn hidden_by_close(&self) -> bool {
        self.embedded
            .as_ref()
            .is_some_and(|e| e.hidden_by_close)
            || self.native_dock.as_ref().is_some_and(|d| d.hidden_by_close)
    }
    pub fn set_hidden_by_close(&mut self, hidden: bool) {
        if let Some(e) = &mut self.embedded {
            e.hidden_by_close = hidden;
            if hidden {
                e.last_screen_pos.set(None);
            }
        }
        if let Some(d) = &mut self.native_dock {
            d.hidden_by_close = hidden;
        }
    }
    pub fn unread_count(&self) -> u32 {
        if self.is_docked() {
            self.count.max(self.badge_count)
        } else {
            0
        }
    }
    pub fn unread(&self) -> bool {
        self.is_docked()
            && (self.unread_count() > 0 || self.flash || self.badge || self.tray_flash)
    }
    pub fn effective_unread_count(&self) -> u32 {
        let n = self.unread_count();
        if n > 0 {
            n
        } else if self.unread() {
            // 宿主最小化无法采样具体数字或仅有红点/托盘闪动时，该账号至少保底计 1。
            1
        } else {
            0
        }
    }
    pub fn notify(&mut self) {
        if self.is_docked() {
            self.pending = Some(Instant::now());
            if self.kind == Kind::Qq {
                self.preview_probe_at = None;
            }
        }
    }
    pub fn acknowledge(&mut self) {
        self.pending = None;
        self.flash = false;
        self.tray_flash = false;
        self.clear_preview();
    }
    pub fn clear_preview(&mut self) {
        self.unread_preview = None;
        self.preview_probe_at = None;
        self.preview_sig = None;
        self.preview_empty_retries = 0;
        self.last_notified_preview = None;
    }
    pub fn set_count(&mut self, count: u32) -> bool {
        if self.count == count {
            return false;
        }
        if count > self.count {
            self.notify();
        } else if count == 0 && !self.badge && self.badge_count == 0 && !self.tray_flash {
            self.acknowledge();
        }
        self.count = count;
        true
    }
    pub fn set_badge(&mut self, value: badge::Badge) -> (bool, bool) {
        let (red, n) = match value {
            badge::Badge::None => (false, 0),
            // 已有精确数字时，单帧偶发识别为纯红点不清空数字，避免未读数字闪烁跳动。
            badge::Badge::Dot => (true, self.badge_count),
            badge::Badge::Count(k) => (true, k),
        };
        if self.badge == red && self.badge_count == n {
            return (false, false);
        }
        let mut notify = false;
        if n > self.badge_count || (red && !self.unread()) {
            self.notify();
            notify = true;
        } else if !red && self.count == 0 && !self.tray_flash {
            self.acknowledge();
        }
        self.badge = red;
        self.badge_count = n;
        (true, notify)
    }
    pub fn set_tray_flash(&mut self, active: bool) -> bool {
        if self.tray_flash == active {
            return false;
        }
        if active {
            self.notify();
        } else if self.unread_count() == 0 && !self.badge && !self.flash {
            self.acknowledge();
        }
        self.tray_flash = active;
        true
    }
}

pub enum UiaRequest {
    ProbeAccount {
        id: u64,
        avatar_at: Option<Instant>,
        allow_screen: bool,
        hwnd: usize,
        pid: u32,
        kind: Kind,
    },
    ProbePreview {
        id: u64,
        hwnd: usize,
        pid: u32,
        kind: Kind,
    },
    FocusUnread {
        hwnd: usize,
        pid: u32,
        generation: u64,
        cancel_gen: u64,
        kind: Kind,
        pane: usize,
        after_current: bool,
    },
}

pub struct AccountResult {
    pub id: u64,
    pub avatar_at: Option<Instant>,
    pub hwnd: usize,
    pub pid: u32,
    pub account: Option<String>,
    pub avatar: Option<Avatar>,
    pub preview: Option<Option<UnreadPreview>>,
}

impl AccountResult {
    pub fn matches(&self, c: &Client) -> bool {
        c.id == self.id && c.hwnd as usize == self.hwnd && c.pid == self.pid
            && (self.avatar_at.is_none() || self.avatar_at == c.avatar_probe_at)
    }
}
