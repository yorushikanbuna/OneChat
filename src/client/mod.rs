mod avatar;
mod discover;
mod ocr;
mod uia;
mod window;

use super::*;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use avatar::Avatar;
pub(crate) use avatar::{detect_wechat_rail_avatar_rect, extract_avatar};
pub use discover::{discover, discover_qq_classic_count, parse_account_name};
pub(crate) use discover::has_undocked_os_instance;
pub(crate) use ocr::parse_wechat_ocr_row;
pub use uia::account_worker;
pub(crate) use uia::{format_qq_preview_parts, parse_wechat_cell_preview};
pub(crate) use window::restore_placement;
pub use window::disable_window_ime_tsf;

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
pub const WECOM_MAIN_PROFILE: &str = "wecom:main-window";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    WeChat,
    Qq,
    WeCom,
}

impl Kind {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub struct NativeDock {
    pub placement: WINDOWPLACEMENT,
    pub orig_exstyle: u32,
    pub was_visible: bool,
    pub parked: bool,
    pub hidden_by_onechat: bool,
    pub qq_tray_target: Option<(usize, u32)>,
    pub last_qq_wake: Option<Instant>,
    pub cached_insets: FrameInsets,
    pub last_target_rect: Option<RECT>,
    pub last_badge_sample: Option<Instant>,
    pub self_move_until: Option<Instant>,
    pub self_hide_until: Option<Instant>,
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
    pub badge: bool,
    pub badge_count: u32,
    pub flash: bool,
    pub tray_flash: bool,
    pub count: u32,
    // 按窗口记录本次尚未查看的提醒，拖拽改变顺序不会改变目标。
    pub pending: Option<Instant>,
    pub failed: Option<&'static str>,
    pub native_dock: Option<NativeDock>,
    pub unread_preview: Option<UnreadPreview>,
    pub preview_probe_at: Option<Instant>,
    pub preview_sig: Option<(u32, u32, bool, bool)>,
    pub preview_empty_retries: u8,
    pub last_notified_preview: Option<(u32, String, String)>,
    pub notify_armed: bool,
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
        self.native_dock.is_some()
    }
    pub fn parked(&self) -> bool {
        self.native_dock.as_ref().is_some_and(|d| d.parked)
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
            self.notify_armed = true;
            self.preview_probe_at = None;
        }
    }
    pub fn acknowledge(&mut self) {
        self.clear_transient_unread();
    }

    /// 清除已查看的瞬态提醒，保留客户端仍报告的未读和通知去重记录。
    pub fn clear_transient_unread(&mut self) -> bool {
        let changed = self.pending.take().is_some() || self.flash || self.tray_flash;
        self.flash = false;
        self.tray_flash = false;
        self.notify_armed = false;
        if !self.unread() {
            self.clear_preview();
        }
        changed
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
        let increased = count > self.count;
        self.count = count;
        if increased {
            self.notify();
        } else if count == 0 && !self.badge && self.badge_count == 0 && !self.tray_flash {
            self.acknowledge();
        }
        true
    }
    pub fn set_badge(&mut self, value: badge::Badge) -> (bool, bool) {
        let (red, n) = match value {
            badge::Badge::None => (false, 0),
            // 已有精确数字时，单帧偶发识别为纯红点不清空数字，避免未读数字闪烁跳动。
            badge::Badge::Dot => (true, self.badge_count),
            badge::Badge::Count(k) => (true, k),
        };
        let changed = self.badge != red || self.badge_count != n;
        let notify = changed && (n > self.badge_count || (red && !self.unread()));
        self.badge = red;
        self.badge_count = n;
        if notify {
            self.notify();
        } else if !red && self.count == 0 && !self.tray_flash {
            return (self.clear_transient_unread() || changed, false);
        }
        (changed, notify)
    }
    pub fn set_tray_flash(&mut self, active: bool) -> bool {
        if self.tray_flash == active {
            return false;
        }
        self.tray_flash = active;
        if active {
            self.notify();
        } else if !self.unread() {
            self.acknowledge();
        }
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
        c.id == self.id
            && c.hwnd as usize == self.hwnd
            && c.pid == self.pid
            && (self.avatar_at.is_none() || self.avatar_at == c.avatar_probe_at)
    }
}
