use super::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};
use windows_sys::Win32::{
    System::Registry::*,
    UI::{Controls::Dialogs::*, Shell::*},
};

pub const TRAY: u32 = WM_APP + 1;
pub const OPEN_ACCOUNT: u32 = WM_APP + 22;
pub const TRAY_UID: u32 = 1;
pub const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
pub const NIN_BALLOONUSERCLICK: u32 = NIN_SELECT + 5;
pub const OPEN: usize = 201;
pub const EXIT: usize = 202;
pub const AUTOSTART: usize = 203;
pub const SYSTEM: usize = 204;
pub const LIGHT: usize = 205;
pub const DARK: usize = 206;
pub const RESTORE_NORMAL: usize = 207;
pub const OPEN_UNREAD: usize = 208;
pub const RESTORE_NATIVE_TRAYS: usize = 209;
const MENU_UNREAD_BASE: usize = 1000;
pub const MAX_UNREAD_MENU_ITEMS: usize = 8;

pub fn encode_client_id(id: u64) -> (usize, isize) {
    ((id & 0xffff_ffff) as usize, ((id >> 32) & 0xffff_ffff) as isize)
}

pub fn decode_client_id(wp: usize, lp: isize) -> u64 {
    ((wp as u64) & 0xffff_ffff) | (((lp as u64) & 0xffff_ffff) << 32)
}

pub unsafe fn post_open_account(host: HWND, client_id: u64) {
    let (wp, lp) = encode_client_id(client_id);
    PostMessageW(host, OPEN_ACCOUNT, wp, lp);
}

pub fn rank_unread_items(items: Vec<ui::ItemView>) -> Vec<ui::ItemView> {
    let mut out: Vec<ui::ItemView> = items
        .into_iter()
        .filter(|item| item.embedded && item.unread)
        .collect();
    // 有效未读数降序，同数保留原侧栏顺序（sort_by 为稳定排序）。
    out.sort_by(|a, b| b.effective_count().cmp(&a.effective_count()));
    out
}

pub fn format_unread_badge(count: u32) -> String {
    if count == 0 {
        "新消息".to_owned()
    } else if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

pub fn format_tray_tip(unread: &[ui::ItemView]) -> String {
    if unread.is_empty() {
        return "OneChat".to_owned();
    }
    let mut tip = format!("OneChat · {} 个账号有未读", unread.len());
    for item in unread {
        tip.push('\n');
        tip.push_str(&item.name);
        if let Some(preview) = &item.preview {
            tip.push('(');
            tip.push_str(&format_unread_badge(item.count));
            tip.push_str(")：");
            tip.push_str(&preview.summary());
        } else {
            tip.push('：');
            tip.push_str(&format_unread_badge(item.count));
        }
    }
    tip
}

// 安全截断到 max_units 个 UTF-16 单元以内，绝不劈开代理对，超长时末尾追加省略号。
pub fn truncate_utf16(text: &str, max_units: usize) -> Vec<u16> {
    if max_units == 0 {
        return Vec::new();
    }
    let full: Vec<u16> = text.encode_utf16().collect();
    if full.len() <= max_units {
        return full;
    }
    let limit = max_units.saturating_sub(1);
    let mut out = Vec::with_capacity(max_units);
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        let slice = ch.encode_utf16(&mut buf);
        if out.len() + slice.len() > limit {
            break;
        }
        out.extend_from_slice(slice);
    }
    out.push('…' as u16);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Select { from_nin_select: bool },
    DoubleClick,
    ContextMenu,
    PopupOpen(Option<(i32, i32)>),
    PopupClose,
    BalloonClick,
    Ignore,
}

pub fn parse_tray_callback(v4: bool, wp: usize, lp: isize) -> TrayEvent {
    let lp_u = lp as usize;
    let lo_msg = (lp_u & 0xffff) as u32;
    let hi_uid = ((lp_u >> 16) & 0xffff) as u32;
    let (msg, anchor) = if v4 {
        if hi_uid == TRAY_UID {
            let x = (wp & 0xffff) as i16 as i32;
            let y = ((wp >> 16) & 0xffff) as i16 as i32;
            (lo_msg, Some((x, y)))
        } else if hi_uid == 0 && wp == TRAY_UID as usize {
            // 兼容 v0 格式消息（及隔离桌面单测直接发送的旧式托盘消息）。
            (lp as u32, None)
        } else {
            return TrayEvent::Ignore;
        }
    } else {
        if wp != TRAY_UID as usize {
            return TrayEvent::Ignore;
        }
        (lp as u32, None)
    };
    match msg {
        WM_LBUTTONUP | NIN_KEYSELECT => TrayEvent::Select {
            from_nin_select: false,
        },
        WM_LBUTTONDBLCLK => TrayEvent::DoubleClick,
        NIN_SELECT => TrayEvent::Select {
            from_nin_select: true,
        },
        WM_RBUTTONUP | WM_CONTEXTMENU => TrayEvent::ContextMenu,
        NIN_POPUPOPEN => TrayEvent::PopupOpen(anchor),
        NIN_POPUPCLOSE => TrayEvent::PopupClose,
        NIN_BALLOONUSERCLICK => TrayEvent::BalloonClick,
        _ => TrayEvent::Ignore,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeMode {
    Account,
    Initial,
    Local,
}

impl Default for BadgeMode {
    fn default() -> Self {
        Self::Account
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AccountProfile {
    pub tone: Option<usize>,
    pub show_name: bool,
    pub mode: Option<BadgeMode>,
    pub avatar_path: Option<String>,
}

impl AccountProfile {
    pub fn resolved_mode(&self) -> BadgeMode {
        if let Some(m) = self.mode {
            return m;
        }
        if !self.show_name && self.avatar_path.is_some() {
            BadgeMode::Local
        } else if self.show_name {
            BadgeMode::Initial
        } else {
            BadgeMode::Account
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: usize,
    pub window: Option<[i32; 4]>,
    pub maximized: bool,
    pub order: Vec<(String, String)>,
    pub notes: BTreeMap<String, String>,
    pub profiles: BTreeMap<String, AccountProfile>,
    pub auto_attach_authorized: Option<bool>,
    #[serde(default = "default_true")]
    pub hide_client_tray: bool,
    #[serde(default = "default_true")]
    pub boss_key_enabled: bool,
    #[serde(default)]
    pub auto_check_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: 0,
            window: None,
            maximized: false,
            order: Vec::new(),
            notes: BTreeMap::new(),
            profiles: BTreeMap::new(),
            auto_attach_authorized: None,
            hide_client_tray: true,
            boss_key_enabled: true,
            // 私有分支默认关闭自动更新检查。
            auto_check_update: false,
        }
    }
}

fn is_account_key(key: &str) -> bool {
    key.starts_with("wechat:account:") || key.starts_with("qq:account:")
}

fn resolve_config_paths(
    appdata: Option<&std::path::Path>,
    exe: &std::path::Path,
) -> (PathBuf, Vec<PathBuf>) {
    let exe_json = exe.with_extension("json");
    let appdata_dir = appdata.filter(|p| !p.as_os_str().is_empty());
    let primary = appdata_dir
        .map(|d| d.join("OneChat").join("OneChat.json"))
        .unwrap_or_else(|| exe_json.clone());
    let mut candidates = Vec::new();
    if exe_json != primary {
        candidates.push(exe_json);
    }
    (primary, candidates)
}

fn migrate_legacy_config_if_needed(primary: &std::path::Path, candidates: &[PathBuf]) {
    if primary.exists() {
        return;
    }
    let Some(legacy_path) = candidates.iter().find(|p| p.is_file()) else {
        return;
    };
    let Some(parent) = primary.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = fs::read(legacy_path) else {
        return;
    };
    let tmp = primary.with_extension("json.mig.tmp");
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, primary).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

fn config_paths() -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let exe = std::env::current_exe()?;
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    Ok(resolve_config_paths(appdata.as_deref(), &exe))
}

impl Settings {
    pub fn auto_attach_enabled(&self) -> bool {
        self.auto_attach_authorized != Some(false)
    }
    pub fn load() -> io::Result<Self> {
        let (primary, legacy) = config_paths()?;
        migrate_legacy_config_if_needed(&primary, &legacy);
        match fs::read(&primary) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err),
        }
    }
    pub fn save(&self) -> io::Result<()> {
        let (path, _) = config_paths()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("json.tmp");
        fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(temp, path)
    }
    pub fn set_note(&mut self, c: &client::Client, note: &str) {
        if let Some(account) = &c.account {
            if note.is_empty() {
                self.notes.remove(account);
            } else {
                self.notes.insert(account.clone(), note.to_string());
            }
        }
    }
    pub fn set_profile(&mut self, c: &client::Client, profile: AccountProfile) {
        // 仅对跨重启稳定的账号键持久化标识偏好；无稳定账号身份时仅保持当前窗口临时内存绑定。
        if let Some(account) = &c.account {
            self.profiles.insert(account.clone(), profile);
        }
    }
    pub fn profile_for(&self, c: &client::Client) -> Option<AccountProfile> {
        let account = c.account.as_deref()?;
        self.profiles.get(account).cloned()
    }
    pub fn note_for(&self, c: &client::Client) -> Option<String> {
        if let Some(account) = &c.account {
            if let Some(note) = self.notes.get(account) {
                if !note.is_empty() {
                    return Some(note.clone());
                }
            }
            if let Some((_, note)) = self.order.iter().find(|(k, _)| k == account) {
                if !note.is_empty() {
                    return Some(note.clone());
                }
            }
        }
        let prefix = format!("{}-", c.key);
        self.order
            .iter()
            .find(|(key, _)| key == &c.key || key.starts_with(&prefix))
            .map(|(_, note)| note.clone())
            .filter(|n| !n.is_empty())
    }
    pub fn remember(&mut self, clients: &[client::Client]) {
        if clients.is_empty() {
            return;
        }
        let mut next: Vec<(String, String)> =
            Vec::with_capacity(self.order.len().max(clients.len()));
        for c in clients {
            let key = c.account.as_deref().unwrap_or(&c.key).to_string();
            if let Some(account) = &c.account {
                if !c.note.is_empty() {
                    self.notes.insert(account.clone(), c.note.clone());
                }
            }
            if !next.iter().any(|(k, _)| k == &key) {
                next.push((key, c.note.clone()));
            }
        }
        // 保留暂时关闭/离线的稳定账号键顺序，避免重启微信或 QQ 后顺序丢失。
        for (key, note) in &self.order {
            if next.len() >= 64 {
                break;
            }
            if is_account_key(key) && !next.iter().any(|(k, _)| k == key) {
                let kept = self.notes.get(key).cloned().unwrap_or_else(|| note.clone());
                next.push((key.clone(), kept));
            }
        }
        self.order = next;
    }
    pub fn rank(&self, c: &client::Client) -> usize {
        if let Some(account) = &c.account {
            if let Some(pos) = self.order.iter().position(|(key, _)| key == account) {
                return pos;
            }
        }
        let prefix = format!("{}-", c.key);
        self.order
            .iter()
            .position(|(key, _)| key == &c.key || key.starts_with(&prefix))
            .unwrap_or(usize::MAX)
    }
    pub unsafe fn dark(&self) -> bool {
        match self.theme {
            DARK => true,
            LIGHT => false,
            _ => {
                let mut value = 1u32;
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                    w!("AppsUseLightTheme"),
                    RRF_RT_REG_DWORD,
                    null_mut(),
                    (&mut value as *mut u32).cast(),
                    &mut 4,
                );
                value == 0
            }
        }
    }
}

unsafe fn string_value(root: HKEY, key: *const u16, name: *const u16) -> Option<String> {
    let mut buf = [0u16; 2048];
    let mut bytes = size_of_val(&buf) as u32;
    if RegGetValueW(
        root,
        key,
        name,
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    ) != 0
    {
        return None;
    }
    Some(String::from_utf16_lossy(
        &buf[..buf.iter().position(|&n| n == 0)?],
    ))
}
#[cfg(not(test))]
const RUN: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
#[cfg(test)]
const RUN: *const u16 = w!("Software\\OneChat.TestStartup");
const APP: *const u16 = w!("OneChat");
const LEGACY_APP: *const u16 = w!("FocusWindow");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutostartIssue {
    LegacyFocusWindow,
    MismatchedOneChatPath,
    Both,
}
fn startup_command() -> io::Result<String> {
    Ok(format!(
        "\"{}\" --startup",
        std::env::current_exe()?.display()
    ))
}
pub unsafe fn autostart() -> bool {
    string_value(HKEY_CURRENT_USER, RUN, APP).is_some_and(|v| Some(v) == startup_command().ok())
}
unsafe fn run_value_exists(name: *const u16) -> io::Result<bool> {
    let mut bytes = 0;
    match RegGetValueW(
        HKEY_CURRENT_USER,
        RUN,
        name,
        RRF_RT_ANY,
        null_mut(),
        null_mut(),
        &mut bytes,
    ) {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

pub unsafe fn check_autostart_issue() -> Option<AutostartIssue> {
    let command = startup_command().ok()?;
    let legacy = run_value_exists(LEGACY_APP).ok()?;
    let mismatch = run_value_exists(APP).ok()?
        && string_value(HKEY_CURRENT_USER, RUN, APP).as_deref() != Some(&command);
    match (legacy, mismatch) {
        (true, false) => Some(AutostartIssue::LegacyFocusWindow),
        (false, true) => Some(AutostartIssue::MismatchedOneChatPath),
        (true, true) => Some(AutostartIssue::Both),
        (false, false) => None,
    }
}

unsafe fn write_startup_value(name: *const u16, command: &str) -> io::Result<()> {
    let data = wide(command);
    match RegSetKeyValueW(
        HKEY_CURRENT_USER,
        RUN,
        name,
        REG_SZ,
        data.as_ptr().cast(),
        (data.len() * 2) as u32,
    ) {
        ERROR_SUCCESS => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

unsafe fn delete_startup_value(name: *const u16) -> io::Result<()> {
    match RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, name) {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

pub unsafe fn fix_autostart_issue() -> io::Result<()> {
    let command = startup_command()?;
    let legacy = run_value_exists(LEGACY_APP)?;
    if (legacy || run_value_exists(APP)?)
        && string_value(HKEY_CURRENT_USER, RUN, APP).as_deref() != Some(&command)
    {
        // 先写入新路径，写入失败时保留仍可重试的旧启动项。
        write_startup_value(APP, &command)?;
    }
    if legacy {
        delete_startup_value(LEGACY_APP)?;
    }
    Ok(())
}

pub unsafe fn toggle_startup() -> io::Result<()> {
    let command = startup_command()?;
    match string_value(HKEY_CURRENT_USER, RUN, APP) {
        Some(s) if s == command => delete_startup_value(APP),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "已有其他路径的同名启动项，请先在原程序关闭自启。",
        )),
        None => write_startup_value(APP, &command),
    }
}

#[cfg(test)]
static STARTUP_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub static TRAY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
struct StartupTestKey {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl StartupTestKey {
    unsafe fn create() -> Self {
        let lock = STARTUP_TEST_LOCK.lock().unwrap();
        let mut scratch = null_mut();
        let mut disposition = 0;
        assert_eq!(
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN,
                0,
                null(),
                REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS,
                null(),
                &mut scratch,
                &mut disposition,
            ),
            0,
        );
        RegCloseKey(scratch);
        assert_eq!(
            disposition, REG_CREATED_NEW_KEY,
            "Refusing to touch an existing key"
        );
        Self { _lock: lock }
    }
}

#[cfg(test)]
impl Drop for StartupTestKey {
    fn drop(&mut self) {
        let result = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, RUN) };
        if !std::thread::panicking() {
            assert_eq!(result, ERROR_SUCCESS);
        }
    }
}

#[test]
fn startup_round_trip() {
    unsafe {
        let _scratch = StartupTestKey::create();
        assert!(!autostart());
        toggle_startup().unwrap();
        assert!(autostart());
        assert!(string_value(HKEY_CURRENT_USER, RUN, APP)
            .unwrap()
            .ends_with("\" --startup"));
        toggle_startup().unwrap();
        assert!(!autostart());
    }
}

#[test]
fn startup_issue_detects_and_repairs_legacy_and_mismatched_paths() {
    unsafe {
        let _scratch = StartupTestKey::create();
        assert_eq!(check_autostart_issue(), None);
        fix_autostart_issue().unwrap();
        assert!(!autostart());

        write_startup_value(LEGACY_APP, "FocusWindow.exe --startup").unwrap();
        assert_eq!(
            check_autostart_issue(),
            Some(AutostartIssue::LegacyFocusWindow)
        );
        assert!(!run_value_exists(APP).unwrap());
        fix_autostart_issue().unwrap();
        assert!(autostart());
        assert!(!run_value_exists(LEGACY_APP).unwrap());

        write_startup_value(APP, "old-OneChat.exe --startup").unwrap();
        assert_eq!(
            check_autostart_issue(),
            Some(AutostartIssue::MismatchedOneChatPath)
        );
        fix_autostart_issue().unwrap();
        assert!(autostart());

        write_startup_value(LEGACY_APP, "FocusWindow.exe --startup").unwrap();
        write_startup_value(APP, "old-OneChat.exe --startup").unwrap();
        assert_eq!(check_autostart_issue(), Some(AutostartIssue::Both));
        fix_autostart_issue().unwrap();
        assert!(autostart());
        assert_eq!(check_autostart_issue(), None);

        write_startup_value(LEGACY_APP, "FocusWindow.exe --startup").unwrap();
        assert_eq!(
            check_autostart_issue(),
            Some(AutostartIssue::LegacyFocusWindow)
        );
        fix_autostart_issue().unwrap();
        assert!(autostart());
        assert_eq!(check_autostart_issue(), None);
    }
}

#[test]
fn boss_key_defaults_on_for_existing_configurations() {
    assert!(
        serde_json::from_str::<Settings>("{}")
            .unwrap()
            .boss_key_enabled
    );
    assert!(
        !serde_json::from_str::<Settings>(r#"{"boss_key_enabled":false}"#)
            .unwrap()
            .boss_key_enabled
    );
}

unsafe fn installed_path(kind: Kind) -> Option<PathBuf> {
    match kind {
        Kind::WeChat => ["Weixin", "WeChat"].into_iter().find_map(|name| {
            let key = wide(&format!("Software\\Tencent\\{name}"));
            let dir = string_value(HKEY_CURRENT_USER, key.as_ptr(), w!("InstallPath"))?;
            let path = PathBuf::from(dir.trim_matches('"')).join(format!("{name}.exe"));
            (path.is_absolute() && path.is_file()).then_some(path)
        }),
        Kind::Qq => [
            w!("SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\QQ"),
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\QQ"),
        ]
        .into_iter()
        .find_map(|key| {
            let icon = string_value(HKEY_LOCAL_MACHINE, key, w!("DisplayIcon"))?;
            let path = PathBuf::from(icon.strip_suffix(",0").unwrap_or(&icon).trim_matches('"'));
            (path.is_absolute() && kind.matches_path(&path) && path.is_file()).then_some(path)
        }),
    }
}

pub unsafe fn launch(host: HWND, kind: Kind) -> io::Result<()> {
    let mut path = installed_path(kind);
    if path.is_none() {
        let mut buf = [0u16; 1024];
        let filter = wide(match kind {
            Kind::WeChat => "微信主程序\0Weixin.exe;WeChat.exe\0",
            Kind::Qq => "QQ 主程序\0QQ.exe\0",
        });
        let title = wide(&format!("选择{}安装目录中的主程序", kind.label()));
        let mut ofn = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: host,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: buf.as_mut_ptr(),
            nMaxFile: buf.len() as u32,
            lpstrTitle: title.as_ptr(),
            Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if GetOpenFileNameW(&mut ofn) == 0 {
            return Ok(());
        }
        let len = buf.iter().position(|&x| x == 0).unwrap_or(buf.len());
        path = Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
    }
    let path = path.unwrap();
    if !path.is_absolute() || !kind.matches_path(&path) {
        return Err(io::Error::other(match kind {
            Kind::WeChat => "请选择 Weixin.exe 或 WeChat.exe",
            Kind::Qq => "请选择 QQ.exe",
        }));
    }
    std::process::Command::new(&path)
        .current_dir(path.parent().unwrap())
        .spawn()?;
    Ok(())
}

pub unsafe fn tray_set_version_v4(host: HWND) -> bool {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as _,
        hWnd: host,
        uID: TRAY_UID,
        Anonymous: NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        },
        ..Default::default()
    };
    Shell_NotifyIconW(NIM_SETVERSION, &mut data) != 0
}

pub unsafe fn tray_icon_rect(host: HWND) -> Option<RECT> {
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: host,
        uID: TRAY_UID,
        ..Default::default()
    };
    let mut rect = RECT::default();
    if Shell_NotifyIconGetRect(&id, &mut rect) == 0
        && rect.right > rect.left
        && rect.bottom > rect.top
    {
        Some(rect)
    } else {
        None
    }
}

pub unsafe fn tray_flags(use_custom_popup: bool, has_unread: bool) -> u32 {
    let base = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    // v4 有未读且启用自绘浮层时省略 NIF_SHOWTIP，避免与系统原生 Tooltip 双重叠加。
    if use_custom_popup && has_unread {
        base
    } else {
        base | NIF_SHOWTIP
    }
}

pub unsafe fn tray(
    host: HWND,
    op: u32,
    unread: &[ui::ItemView],
    icon: HICON,
    use_custom_popup: bool,
) -> bool {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as _,
        hWnd: host,
        uID: TRAY_UID,
        uFlags: tray_flags(use_custom_popup, !unread.is_empty()),
        uCallbackMessage: TRAY,
        hIcon: icon,
        ..Default::default()
    };
    let tip = format_tray_tip(unread);
    let units = truncate_utf16(&tip, data.szTip.len().saturating_sub(1));
    data.szTip[..units.len()].copy_from_slice(&units);
    Shell_NotifyIconW(op, &data) != 0
}

pub unsafe fn tray_notify_balloon(host: HWND, title: &str, body: &str) -> bool {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as _,
        hWnd: host,
        uID: TRAY_UID,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_NONE | NIIF_NOSOUND,
        ..Default::default()
    };
    let title_units = truncate_utf16(title, data.szInfoTitle.len().saturating_sub(1));
    data.szInfoTitle[..title_units.len()].copy_from_slice(&title_units);
    let body_units = truncate_utf16(body, data.szInfo.len().saturating_sub(1));
    data.szInfo[..body_units.len()].copy_from_slice(&body_units);
    Shell_NotifyIconW(NIM_MODIFY, &data) != 0
}

// NIM_ADD 成功后自动尝试升级到 NOTIFYICON_VERSION_4，失败时安全退回 v0。
pub unsafe fn tray_add(host: HWND, unread: &[ui::ItemView], icon: HICON) -> (bool, bool) {
    if !tray(host, NIM_ADD, unread, icon, false) {
        return (false, false);
    }
    let v4 = tray_set_version_v4(host);
    if v4 && !unread.is_empty() {
        let _ = tray(host, NIM_MODIFY, unread, icon, true);
    }
    (true, v4)
}

// 隔离桌面通常没有 Explorer。在交互桌面仅使用本测试的隐藏窗口验证托盘 API。
#[test]
fn tray_lifecycle() {
    let _tray = TRAY_TEST_LOCK.lock().unwrap();
    unsafe {
        if FindWindowW(w!("Shell_TrayWnd"), null()).is_null() {
            return;
        }
        let w = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        assert!(!w.is_null());
        let mut pulse = notify::Pulse::new();
        let base = pulse.icon();
        let (added, v4) = tray_add(w, &[], base);
        let sample_unread = vec![ui::ItemView {
            id: 1,
            kind: Kind::WeChat,
            tint: ui::TONES[0],
            badge_mode: BadgeMode::Initial,
            avatar_path: None,
            account_avatar: None,
            pid: 1,
            name: "工作微信".into(),
            status: "微信 · 已接入".into(),
            badge_text: "工".into(),
            embedded: true,
            failed: None,
            unread: true,
            count: 3,
            preview: None,
        }];
        if let Some(rect) = tray_icon_rect(w) {
            assert!(rect.right > rect.left && rect.bottom > rect.top);
        }
        pulse.sync(w, true);
        let blank = pulse.icon();
        let changed = added && tray(w, NIM_MODIFY, &sample_unread, blank, v4);
        pulse.tick();
        let normal = pulse.icon();
        pulse.sync(w, false);
        let removed = added && tray(w, NIM_DELETE, &[], base, false);
        DestroyWindow(w);
        assert!(!blank.is_null() && base != blank);
        assert_eq!(normal, base);
        assert!(
            added && v4 && changed && removed,
            "interactive Windows taskbar required"
        );
    }
}

pub unsafe fn menu(
    host: HWND,
    theme: usize,
    dark: bool,
    unread_items: &[ui::ItemView],
    anchor: Option<RECT>,
) {
    let mut rows = Vec::new();
    let shown_unread: Vec<&ui::ItemView> = unread_items.iter().take(MAX_UNREAD_MENU_ITEMS).collect();
    if anchor.is_none() {
        rows.push(ui::PopoverRow::Action {
            id: RESTORE_NORMAL,
            label: "恢复窗口",
            icon: ui::PopoverIcon::Restore,
            checked: false,
            toggle: None,
            danger: false,
        });
        if !shown_unread.is_empty() {
            rows.push(ui::PopoverRow::Divider);
            rows.push(ui::PopoverRow::Header("未读消息"));
            for (i, item) in shown_unread.iter().enumerate() {
                rows.push(ui::PopoverRow::UnreadAccount {
                    id: MENU_UNREAD_BASE + i,
                    kind: item.kind,
                    label: item.name.clone(),
                    badge: format_unread_badge(item.count),
                });
            }
        }
        rows.push(ui::PopoverRow::Divider);
    }
    rows.push(ui::PopoverRow::Header("颜色模式"));
    for (id, label, icon, checked) in [
        (SYSTEM, "跟随系统", ui::PopoverIcon::ThemeSystem, !matches!(theme, LIGHT | DARK)),
        (LIGHT, "浅色", ui::PopoverIcon::ThemeLight, theme == LIGHT),
        (DARK, "深色", ui::PopoverIcon::ThemeDark, theme == DARK),
    ] {
        rows.push(ui::PopoverRow::Action {
            id,
            label,
            icon,
            checked,
            toggle: None,
            danger: false,
        });
    }
    rows.push(ui::PopoverRow::Divider);
    rows.push(ui::PopoverRow::Action {
        id: AUTOSTART,
        label: "开机自动启动",
        icon: ui::PopoverIcon::None,
        checked: false,
        toggle: Some(autostart()),
        danger: false,
    });
    rows.push(ui::PopoverRow::Divider);
    if anchor.is_none() {
        rows.push(ui::PopoverRow::Action {
            id: RESTORE_NATIVE_TRAYS,
            label: "恢复所有原生托盘图标",
            icon: ui::PopoverIcon::Restore,
            checked: false,
            toggle: None,
            danger: false,
        });
    }
    rows.push(ui::PopoverRow::Action {
        id: EXIT,
        label: "退出并恢复所有窗口",
        icon: ui::PopoverIcon::Exit,
        checked: false,
        toggle: None,
        danger: true,
    });
    if let Some(choice) = ui::show_popover(host, dark, "设置", rows, anchor) {
        if choice >= MENU_UNREAD_BASE {
            if let Some(item) = shown_unread.get(choice - MENU_UNREAD_BASE) {
                post_open_account(host, item.id);
            }
        } else {
            PostMessageW(host, WM_COMMAND, choice, 0);
        }
    }
}

const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMSBT_NONE: i32 = 1;
const DWMSBT_MAINWINDOW: i32 = 2; // Mica：Win11 标准主窗口材质，壁纸染色最轻微且已由 g2 实测消除 #75757A

pub fn glass_host_supported(
    dcomp_active: bool,
    dwm_enabled: bool,
    backdrop_hr: i32,
    extend_hr: i32,
) -> bool {
    dcomp_active && dwm_enabled && backdrop_hr == 0 && extend_hr == 0
}

pub unsafe fn dwm_composition_enabled() -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmIsCompositionEnabled;
    let mut enabled = 0i32;
    DwmIsCompositionEnabled(&mut enabled) == 0 && enabled != 0
}

pub unsafe fn disable_glass_host(w: HWND) {
    use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::Controls::MARGINS;
    if !dwm_composition_enabled() {
        return;
    }
    let zero = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 0,
        cyBottomHeight: 0,
    };
    let _ = DwmExtendFrameIntoClientArea(w, &zero);
    let _ = DwmSetWindowAttribute(
        w,
        DWMWA_SYSTEMBACKDROP_TYPE,
        (&DWMSBT_NONE as *const i32).cast(),
        4,
    );
}

pub unsafe fn title_style(w: HWND, dark: bool, enable_glass: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::Controls::MARGINS;
    let v = dark as i32;
    DwmSetWindowAttribute(w, 20, (&v as *const i32).cast(), 4);
    let corner = 2i32; // DWMWCP_ROUND
    DwmSetWindowAttribute(w, 33, (&corner as *const i32).cast(), 4);
    // DWMWA_COLOR_NONE (0xFFFFFFFE)：关闭系统默认 1px 外边框，彻底杜绝深色模式白边。
    let border = 0xFFFF_FFFEu32;
    DwmSetWindowAttribute(w, 34, (&border as *const u32).cast(), 4);

    let dwm_enabled = dwm_composition_enabled();
    if enable_glass && dwm_enabled {
        // 先设 Mica(2)，仅在系统支持系统材质（Win11 22H2+）时扩展玻璃，避免 Win10/无 backdrop 透出桌面壁纸。
        let backdrop_hr = DwmSetWindowAttribute(
            w,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&DWMSBT_MAINWINDOW as *const i32).cast(),
            4,
        );
        let extend_hr = if backdrop_hr == 0 {
            let full = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            DwmExtendFrameIntoClientArea(w, &full)
        } else {
            -1
        };
        if glass_host_supported(true, true, backdrop_hr, extend_hr) {
            return true;
        }
    }
    disable_glass_host(w);
    false
}

pub unsafe fn pick_avatar_file(owner: HWND) -> Option<String> {
    let mut buf = [0u16; 1024];
    let filter = wide("图片文件 (*.png;*.jpg;*.jpeg;*.bmp;*.gif)\0*.png;*.jpg;*.jpeg;*.bmp;*.gif\0所有文件 (*.*)\0*.*\0");
    let title = wide("选择本地账号头像");
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut ofn) == 0 {
        return None;
    }
    let len = buf.iter().position(|&x| x == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

pub unsafe fn rename(
    host: HWND,
    value: &str,
    display_name: &str,
    tone: usize,
    mode: BadgeMode,
    has_account_avatar: bool,
    avatar_path: Option<&str>,
    dark: bool,
) -> Option<ui::EditResult> {
    ui::show_edit_account(host, value, display_name, tone, mode, has_account_avatar, avatar_path, dark)
}

#[test]
fn account_notes_persist_across_offline_and_restart() {
    let make = |kind, key: &str, account: Option<&str>, note: &str| client::Client {
        id: client::next_client_id(),
        generation: client::next_generation(),
        kind,
        hwnd: null_mut(),
        pid: 1,
        start_time: 1,
        key: key.into(),
        account: account.map(str::to_string),
        account_probes: 0,
        number: 1,
        note: note.into(),
        tone: None,
        badge_mode: BadgeMode::Account,
        avatar_path: None,
        account_avatar: None,
        avatar_probe_at: None,
        avatar_rechecks_left: 0,
        focus: null_mut(),
        badge: false,
        badge_count: 0,
        flash: false,
        tray_flash: false,
        count: 0,
        pending: None,
        failed: None,
        embedded: None,
        unread_preview: None,
        preview_probe_at: None,
        preview_sig: None,
        preview_empty_retries: 0,
        last_notified_preview: None,
    };
    let mut s = Settings::default();
    let wx = make(
        client::Kind::WeChat,
        "100-aaa",
        Some("wechat:account:Alice"),
        "小绿",
    );
    let qq = make(
        client::Kind::Qq,
        "200-bbb-0x1",
        Some("qq:account:Alice"),
        "小企鹅",
    );
    s.set_note(&wx, &wx.note);
    s.set_note(&qq, &qq.note);
    s.remember(&[wx, qq]);

    // QQ 关闭离线后，仅对在线微信调用 remember 绝不能擦除 QQ 的账号备注与顺序。
    let wx_online = make(
        client::Kind::WeChat,
        "100-aaa",
        Some("wechat:account:Alice"),
        "小绿",
    );
    s.remember(&[wx_online]);
    assert_eq!(
        s.notes.get("qq:account:Alice").map(String::as_str),
        Some("小企鹅")
    );
    assert!(s.order.iter().any(|(k, _)| k == "qq:account:Alice"));

    // QQ 重登产生全新 PID/HWND，仅靠账号键即可恢复上次备注且不与同名微信串号。
    let qq_relogged = make(
        client::Kind::Qq,
        "999-zzz-0x99",
        Some("qq:account:Alice"),
        "",
    );
    let wx_relogged = make(
        client::Kind::WeChat,
        "888-yyy",
        Some("wechat:account:Alice"),
        "",
    );
    assert_eq!(s.note_for(&qq_relogged).as_deref(), Some("小企鹅"));
    assert_eq!(s.note_for(&wx_relogged).as_deref(), Some("小绿"));
    assert!(s.rank(&wx_relogged) < s.rank(&qq_relogged));

    // 用户主动清空备注后移除该账号的持久化记忆。
    s.set_note(&qq_relogged, "");
    s.remember(&[wx_relogged, qq_relogged]);
    let qq_again = make(
        client::Kind::Qq,
        "777-xxx-0x77",
        Some("qq:account:Alice"),
        "",
    );
    assert_eq!(s.note_for(&qq_again), None);
}

#[test]
fn legacy_settings_json_preserves_long_notes_and_falls_back_unknown_theme() {
    let raw = r#"{
        "theme": 999,
        "collapsed": true,
        "window": [100, 80, 1260, 850],
        "maximized": false,
        "order": [["wechat:account:Legacy", "这是一个超过十六个字符的旧版超长备注名称"]],
        "notes": {"wechat:account:Legacy": "这是一个超过十六个字符的旧版超长备注名称"}
    }"#;
    let parsed: Settings = serde_json::from_str(raw).unwrap();
    assert!(!parsed.auto_check_update);
    assert!(!Settings::default().auto_check_update);
    assert_eq!(parsed.window, Some([100, 80, 1260, 850]));
    assert!(!matches!(parsed.theme, LIGHT | DARK));
    assert_eq!(
        parsed.notes.get("wechat:account:Legacy").map(String::as_str),
        Some("这是一个超过十六个字符的旧版超长备注名称")
    );
    let enabled: Settings = serde_json::from_str(r#"{"auto_check_update": true}"#).unwrap();
    assert!(enabled.auto_check_update);
    let disabled: Settings = serde_json::from_str(r#"{"auto_check_update": false}"#).unwrap();
    assert!(!disabled.auto_check_update);
}

#[test]
fn config_appdata_migration_preserves_legacy_and_no_overwrite() {
    let base = std::env::temp_dir().join(format!(
        "onechat_cfg_mig_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let appdata = base.join("appdata");
    let exe = base.join("bin").join("OneChat.exe");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    let (primary, candidates) = resolve_config_paths(Some(&appdata), &exe);
    let exe_json = base.join("bin").join("OneChat.json");
    assert_eq!(primary, appdata.join("OneChat").join("OneChat.json"));
    assert_eq!(candidates, vec![exe_json.clone()]);

    // 1) 存在便携目录 OneChat.json 时单向迁移至 %APPDATA%\OneChat\OneChat.json，且保留原文件。
    let portable_json = br#"{"theme":206}"#;
    fs::write(&exe_json, portable_json).unwrap();
    migrate_legacy_config_if_needed(&primary, &candidates);
    assert_eq!(fs::read(&primary).unwrap(), portable_json);
    assert_eq!(fs::read(&exe_json).unwrap(), portable_json);

    // 2) 新路径已存在时绝不覆盖。
    let new_json = br#"{"theme":205}"#;
    fs::write(&primary, new_json).unwrap();
    fs::write(&exe_json, br#"{"theme":204}"#).unwrap();
    migrate_legacy_config_if_needed(&primary, &candidates);
    assert_eq!(fs::read(&primary).unwrap(), new_json);

    // 3) APPDATA 缺省时退回 EXE 同目录，候选为空。
    let (fb_primary, fb_candidates) = resolve_config_paths(None, &exe);
    assert_eq!(fb_primary, exe_json);
    assert!(fb_candidates.is_empty());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn auto_attach_enabled_defaults_true_and_respects_explicit_false() {
    let mut s = Settings::default();
    assert_eq!(s.auto_attach_authorized, None);
    assert!(s.auto_attach_enabled());

    s.auto_attach_authorized = Some(true);
    assert!(s.auto_attach_enabled());

    s.auto_attach_authorized = Some(false);
    assert!(!s.auto_attach_enabled());

    let legacy: Settings = serde_json::from_str(r#"{"theme": 206}"#).unwrap();
    assert_eq!(legacy.auto_attach_authorized, None);
    assert!(legacy.auto_attach_enabled());

    let enabled: Settings =
        serde_json::from_str(r#"{"auto_attach_authorized": true}"#).unwrap();
    assert!(enabled.auto_attach_enabled());

    let disabled: Settings =
        serde_json::from_str(r#"{"auto_attach_authorized": false}"#).unwrap();
    assert!(!disabled.auto_attach_enabled());
}

#[test]
fn unread_ranking_badges_and_tray_tip_utf16_truncation() {
    let mk = |id: u64, kind: Kind, name: &str, embedded: bool, unread: bool, count: u32| ui::ItemView {
        id,
        kind,
        tint: ui::TONES[0],
        badge_mode: BadgeMode::Initial,
        avatar_path: None,
        account_avatar: None,
        pid: 1,
        name: name.into(),
        status: String::new(),
        badge_text: "A".into(),
        embedded,
        failed: None,
        unread,
        count,
        preview: None,
    };
    let ranked = rank_unread_items(vec![
        mk(10, Kind::WeChat, "未知号", true, true, 0),
        mk(11, Kind::Qq, "高未读QQ", true, true, 120),
        mk(12, Kind::WeChat, "未接入", false, true, 99),
        mk(13, Kind::WeChat, "同数先", true, true, 5),
        mk(14, Kind::Qq, "同数后", true, true, 5),
        mk(15, Kind::WeChat, "已读号", true, false, 0),
        mk(16, Kind::Qq, "另一未知号", true, true, 0),
    ]);
    let ids: Vec<u64> = ranked.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![11, 13, 14, 10, 16]);
    assert_eq!(format_unread_badge(0), "新消息");
    assert_eq!(format_unread_badge(1), "1");
    assert_eq!(format_unread_badge(99), "99");
    assert_eq!(format_unread_badge(100), "99+");

    assert_eq!(format_tray_tip(&[]), "OneChat");
    let tip = format_tray_tip(&ranked[..2]);
    assert!(tip.contains("高未读QQ：99+"));
    assert!(tip.contains("同数先：5"));
    assert!(format_tray_tip(&ranked[3..4]).contains("未知号：新消息"));

    let mut with_preview = mk(20, Kind::Qq, "测试QQ", true, true, 2);
    with_preview.preview = Some(client::UnreadPreview {
        sender: "张三".into(),
        snippet: "收到".into(),
    });
    assert!(format_tray_tip(&[with_preview]).contains("测试QQ(2)：张三：收到"));

    // UTF-16 127 单元安全截断：代理对 emoji（占 2 UTF-16 单元）落在边界时绝不被劈开。
    let mut s = "a".repeat(125);
    s.push('🔥'); // 125 + 2 = 127 单元：恰好放得下，不截断
    let exact = truncate_utf16(&s, 127);
    assert_eq!(exact.len(), 127);
    assert_eq!(String::from_utf16(&exact).unwrap(), s);

    s.push('!'); // 128 单元：触发截断，留 1 单元给 '…'，剩余 126 单元中 '🔥' 占 125..127 超出 126，必须整字丢弃
    let cut = truncate_utf16(&s, 127);
    assert!(cut.len() <= 127);
    let decoded = String::from_utf16(&cut).expect("must not split UTF-16 surrogate pair");
    assert!(decoded.ends_with('…'));
    assert!(!decoded.contains('🔥'));
    assert_eq!(cut.len(), 126); // 125 个 'a' + 1 个 '…'

    // 大量超长账号名汇总也不超过 127 UTF-16 单元且合法 UTF-16。
    let many: Vec<ui::ItemView> = (0..20)
        .map(|i| mk(i, Kind::WeChat, &format!("🔥长备注账号名称{i}"), true, true, i as u32))
        .collect();
    let long_tip = format_tray_tip(&many);
    let u16_tip = truncate_utf16(&long_tip, 127);
    assert!(u16_tip.len() <= 127);
    assert!(String::from_utf16(&u16_tip).is_ok());
}

#[test]
fn tray_callback_parsing_flags_and_client_id_roundtrip() {
    let make_v4_lp = |msg: u32, uid: u32| (((uid as usize) << 16) | (msg as usize)) as isize;
    let make_v4_wp = |x: i16, y: i16| ((x as u16) as usize) | (((y as u16) as usize) << 16);

    // v4 解析：左键、键盘选中、右键、弹窗开/关（含负坐标多屏）、忽略其他 uID
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(1800, 1050), make_v4_lp(WM_LBUTTONUP, TRAY_UID)),
        TrayEvent::Select {
            from_nin_select: false
        }
    );
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(1800, 1050), make_v4_lp(WM_LBUTTONDBLCLK, TRAY_UID)),
        TrayEvent::DoubleClick
    );
    assert_eq!(
        parse_tray_callback(false, TRAY_UID as usize, WM_LBUTTONDBLCLK as isize),
        TrayEvent::DoubleClick
    );
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(1800, 1050), make_v4_lp(NIN_SELECT, TRAY_UID)),
        TrayEvent::Select {
            from_nin_select: true
        }
    );
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(1800, 1050), make_v4_lp(NIN_KEYSELECT, TRAY_UID)),
        TrayEvent::Select {
            from_nin_select: false
        }
    );
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(1800, 1050), make_v4_lp(WM_RBUTTONUP, TRAY_UID)),
        TrayEvent::ContextMenu
    );
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(1800, 1050), make_v4_lp(WM_CONTEXTMENU, TRAY_UID)),
        TrayEvent::ContextMenu
    );
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(-240, 1040), make_v4_lp(NIN_POPUPOPEN, TRAY_UID)),
        TrayEvent::PopupOpen(Some((-240, 1040)))
    );
    assert_eq!(
        parse_tray_callback(true, 0, make_v4_lp(NIN_POPUPCLOSE, TRAY_UID)),
        TrayEvent::PopupClose
    );
    assert_eq!(
        parse_tray_callback(true, 0, make_v4_lp(NIN_BALLOONUSERCLICK, TRAY_UID)),
        TrayEvent::BalloonClick
    );
    assert_eq!(
        parse_tray_callback(false, TRAY_UID as usize, NIN_BALLOONUSERCLICK as isize),
        TrayEvent::BalloonClick
    );
    assert_eq!(
        parse_tray_callback(true, make_v4_wp(100, 100), make_v4_lp(NIN_POPUPOPEN, 99)),
        TrayEvent::Ignore
    );
    // v4 模式下兼容旧式 v0 回调（HIWORD(lp) == 0 && wp == TRAY_UID）
    assert_eq!(
        parse_tray_callback(true, TRAY_UID as usize, WM_LBUTTONUP as isize),
        TrayEvent::Select {
            from_nin_select: false
        }
    );

    // v0 解析
    assert_eq!(
        parse_tray_callback(false, TRAY_UID as usize, WM_LBUTTONUP as isize),
        TrayEvent::Select {
            from_nin_select: false
        }
    );
    assert_eq!(
        parse_tray_callback(false, TRAY_UID as usize, WM_RBUTTONUP as isize),
        TrayEvent::ContextMenu
    );
    assert_eq!(
        parse_tray_callback(false, 2, WM_LBUTTONUP as isize),
        TrayEvent::Ignore
    );

    // NIF_SHOWTIP 防双弹窗重叠
    unsafe {
        assert_eq!(tray_flags(true, true) & NIF_SHOWTIP, 0);
        assert_ne!(tray_flags(true, false) & NIF_SHOWTIP, 0);
        assert_ne!(tray_flags(false, true) & NIF_SHOWTIP, 0);
        assert_ne!(tray_flags(false, false) & NIF_SHOWTIP, 0);
    }

    // 稳定 u64 client.id 编解码往返
    for id in [0u64, 1, 0x0000_0001_0000_0002, 0xDEAD_BEEF_CAFE_BABE, u64::MAX] {
        let (wp, lp) = encode_client_id(id);
        assert_eq!(decode_client_id(wp, lp), id);
    }
}

#[test]
fn glass_host_enable_and_fallback_contracts() {
    assert!(glass_host_supported(true, true, 0, 0));
    assert!(!glass_host_supported(false, true, 0, 0));
    assert!(!glass_host_supported(true, false, 0, 0));
    assert!(!glass_host_supported(true, true, -2147024809, 0)); // E_INVALIDARG (Win10)
    assert!(!glass_host_supported(true, true, 0, -2147467259)); // E_FAIL

    unsafe {
        let tmp = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("GlassHostProbe"),
            WS_POPUP,
            0,
            0,
            320,
            240,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        assert!(!tmp.is_null());
        // 关闭玻璃时无论系统版本均返回 false
        assert!(!title_style(tmp, false, false));
        let enabled = title_style(tmp, false, true);
        if enabled {
            // 启用成功后 DWMWA_SYSTEMBACKDROP_TYPE(38) 必须为 Mica(2)，且切换深色保持生效
            let mut backdrop = 0i32;
            let hr = windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute(
                tmp,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&mut backdrop as *mut i32).cast(),
                4,
            );
            assert_eq!(hr, 0);
            assert_eq!(backdrop, DWMSBT_MAINWINDOW);
            assert!(title_style(tmp, true, true));
            disable_glass_host(tmp);
            let _ = windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute(
                tmp,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&mut backdrop as *mut i32).cast(),
                4,
            );
            assert_eq!(backdrop, DWMSBT_NONE);
            println!("PASS: glass host Mica(2) enabled and cleanly disabled on DWM desktop");
        } else {
            println!("PASS: glass host gracefully fell back (non-DWM or pre-Win11-22H2)");
        }
        DestroyWindow(tmp);
    }
}

#[test]
fn settings_hide_client_tray_defaults_true_and_round_trips() {
    let legacy: Settings = serde_json::from_str(r#"{"theme":1}"#).unwrap();
    assert!(legacy.hide_client_tray);

    let mut cfg = Settings::default();
    assert!(cfg.hide_client_tray);
    cfg.hide_client_tray = false;
    let json = serde_json::to_string(&cfg).unwrap();
    let parsed: Settings = serde_json::from_str(&json).unwrap();
    assert!(!parsed.hide_client_tray);
}
