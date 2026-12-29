use super::*;

use std::ffi::OsString;

use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows_sys::Win32::System::Threading::*;

fn parse_title(kind: Kind, s: &str) -> Option<u32> {
    let s = s.to_lowercase().replace(char::is_whitespace, "");
    let bases: &[&str] = match kind {
        Kind::WeChat => &["微信", "wechat", "weixin"],
        Kind::Qq => &["qq"],
        Kind::WeCom => &["企业微信", "wecom", "wxwork"],
    };
    for &base in bases {
        let Some(extra) = s.strip_prefix(base).or_else(|| s.strip_suffix(base)) else {
            continue;
        };
        if extra.is_empty() {
            return Some(0);
        }
        for (a, b) in [('(', ')'), ('[', ']'), ('（', '）'), ('【', '】')] {
            if let Some(n) = extra.strip_prefix(a).and_then(|n| n.strip_suffix(b)) {
                let n = n.strip_suffix('+').unwrap_or(n);
                if n.bytes().all(|b| b.is_ascii_digit()) {
                    return n.parse().ok();
                }
            }
        }
    }
    None
}

// 直接从内核读取窗口标题缓冲（绝不跨进程发 WM_GETTEXT），不可用时再走带超时的非阻塞回退。
unsafe fn read_window_text_nonblocking(w: HWND, buf: &mut [u16]) -> usize {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    type InternalGetWindowTextFn = unsafe extern "system" fn(HWND, *mut u16, i32) -> i32;
    static INTERNAL_GET_TEXT: std::sync::OnceLock<Option<InternalGetWindowTextFn>> =
        std::sync::OnceLock::new();
    let func = *INTERNAL_GET_TEXT.get_or_init(|| {
        let module = GetModuleHandleW(w!("user32.dll"));
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, b"InternalGetWindowText\0".as_ptr())
            .map(|p| std::mem::transmute::<_, InternalGetWindowTextFn>(p))
    });
    if let Some(f) = func {
        SetLastError(0);
        let len = f(w, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            return (len as usize).min(buf.len());
        }
        if GetLastError() == 0 {
            return 0;
        }
    }
    let mut copied = 0usize;
    if SendMessageTimeoutW(
        w,
        WM_GETTEXT,
        buf.len(),
        buf.as_mut_ptr() as isize,
        SMTO_ABORTIFHUNG | SMTO_NOTIMEOUTIFNOTHUNG,
        15,
        &mut copied,
    ) != 0
    {
        return copied.min(buf.len());
    }
    0
}

unsafe fn window_count(kind: Kind, w: HWND) -> Option<u32> {
    let mut buf = [0u16; 96];
    let len = read_window_text_nonblocking(w, &mut buf);
    parse_title(kind, &String::from_utf16_lossy(&buf[..len]))
}

#[test]
fn titles_and_paths() {
    for (s, n) in [
        ("微信", 0),
        ("[18] 微信", 18),
        ("WeChat (3)", 3),
        ("微信（99+）", 99),
        ("【6】Weixin", 6),
    ] {
        assert_eq!(parse_title(Kind::WeChat, s), Some(n));
        assert_eq!(parse_title(Kind::Qq, s), None);
    }
    for s in [
        "微信登录",
        "WeChat Login",
        "文件传输助手",
        "微信读书",
        "微信(1) 来信",
    ] {
        assert!(parse_title(Kind::WeChat, s).is_none());
    }
    for (s, n) in [("QQ", 0), ("[7] QQ", 7), ("QQ (99+)", 99), ("（4）QQ", 4)] {
        assert_eq!(parse_title(Kind::Qq, s), Some(n));
        assert_eq!(parse_title(Kind::WeChat, s), None);
    }
    for s in [
        "QQ 登录",
        "QQ音乐",
        "QQ (1) 设置",
        "QQ浏览器",
        "QQ (x)",
        "QQ (2++)",
        "QQ (99999999999)",
    ] {
        assert!(parse_title(Kind::Qq, s).is_none());
    }
    assert!(Kind::WeChat.matches_path(std::path::Path::new(r"C:\Program Files\Tencent\Weixin.exe")));
    assert!(!Kind::WeChat.matches_path(std::path::Path::new(r"C:\FakeWeixin.exe")));
    assert!(Kind::Qq.matches_path(std::path::Path::new(r"D:\QQ\qq.EXE")));
    assert!(!Kind::Qq.matches_path(std::path::Path::new(r"D:\QQ\QQMusic.exe")));
    for title in ["企业微信", "WeCom", "[7] 企业微信"] {
        assert!(parse_title(Kind::WeCom, title).is_some());
        assert_eq!(parse_title(Kind::WeChat, title), None);
    }
    assert_eq!(parse_title(Kind::WeCom, "企业微信登录"), None);
    assert!(Kind::WeCom.matches_path(std::path::Path::new("WXWork.EXE")));
}

// 只查询程序路径和启动时间，不请求读取进程内存的权限。
pub(super) unsafe fn identity(kind: Kind, w: HWND, pid: u32) -> Option<(String, u64)> {
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return None;
    }
    let mut path = [0; 1024];
    let mut len = path.len() as u32;
    let mut start = FILETIME::default();
    let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) != 0
        && GetProcessTimes(
            process,
            &mut start,
            &mut FILETIME::default(),
            &mut FILETIME::default(),
            &mut FILETIME::default(),
        ) != 0;
    CloseHandle(process);
    if !ok || !kind.matches_path(&PathBuf::from(OsString::from_wide(&path[..len as usize]))) {
        return None;
    }
    let ts = ((start.dwHighDateTime as u64) << 32) | start.dwLowDateTime as u64;
    // 保留旧微信配置键。QQ 的不同主窗口可以共用同一个进程和线程。
    let key = match kind {
        Kind::WeChat => format!("{pid}-{ts:016x}"),
        Kind::Qq => format!("qq-{pid}-{ts:016x}-{w:p}"),
        Kind::WeCom => format!("wxwork-{pid}-{ts:016x}-{w:p}"),
    };
    Some((key, ts))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QqWindowMode {
    Efficiency,
    Classic,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowMatch {
    Client(Kind),
    QqClassic,
}

fn classify_qq_window(style: u32, width: i32, height: i32, dpi: i32) -> Option<QqWindowMode> {
    if style & WS_THICKFRAME == 0 {
        return None;
    }
    let dpi = dpi.max(96);
    if height < 350 * dpi / 96 {
        return None;
    }
    if style & WS_MAXIMIZEBOX != 0 && width >= 540 * dpi / 96 {
        return Some(QqWindowMode::Efficiency);
    }
    (width >= 260 * dpi / 96).then_some(QqWindowMode::Classic)
}

unsafe fn classify_window_raw(w: HWND, require_visible: bool) -> Option<WindowMatch> {
    let style = GetWindowLongW(w, GWL_STYLE) as u32;
    if (require_visible && IsWindowVisible(w) == 0)
        || !GetWindow(w, GW_OWNER).is_null()
        || style & WS_CHILD != 0
        || GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
    {
        return None;
    }
    let mut class = [0; 128];
    let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32);
    let class = String::from_utf16_lossy(&class[..n as usize]);
    let is_wechat = (class.starts_with("Qt") && class.ends_with("QWindowIcon"))
        || class == "WeChatMainWndForPC";
    let is_wecom = class == "WeWorkWindow";
    let is_qq = !is_wechat && !is_wecom
        && class == "Chrome_WidgetWin_1"
        && (style & WS_THICKFRAME != 0)
        && !FindWindowExW(w, null_mut(), w!("Chrome_RenderWidgetHostHWND"), null()).is_null();
    if !is_wechat && !is_qq && !is_wecom {
        return None;
    }
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as _,
        ..Default::default()
    };
    if GetWindowPlacement(w, &mut wp) == 0 {
        return None;
    }
    let mut r = wp.rcNormalPosition;
    if IsZoomed(w) != 0 {
        GetWindowRect(w, &mut r);
    }
    let dpi = GetDpiForWindow(w).max(96) as i32;
    let (width, height) = (r.right - r.left, r.bottom - r.top);
    if is_wechat {
        (width >= 540 * dpi / 96 && height >= 350 * dpi / 96)
            .then_some(WindowMatch::Client(Kind::WeChat))
    } else if is_wecom {
        (width >= 540 * dpi / 96 && height >= 350 * dpi / 96)
            .then_some(WindowMatch::Client(Kind::WeCom))
    } else {
        match classify_qq_window(style, width, height, dpi)? {
            QqWindowMode::Efficiency => Some(WindowMatch::Client(Kind::Qq)),
            QqWindowMode::Classic => Some(WindowMatch::QqClassic),
        }
    }
}

unsafe fn classify_window(w: HWND) -> Option<WindowMatch> {
    classify_window_raw(w, true)
}

pub(super) unsafe fn window_kind(w: HWND) -> Option<Kind> {
    match classify_window(w) {
        Some(WindowMatch::Client(kind)) => Some(kind),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QqWindowObs {
    pid: u32,
    mode: QqWindowMode,
    visible: bool,
}

fn count_qq_classic_windows(obs: &[QqWindowObs], embedded_qq_pids: &[u32]) -> usize {
    let mut visible_classic = 0usize;
    let mut excluded_hidden_pids = std::collections::HashSet::with_capacity(embedded_qq_pids.len());
    for &pid in embedded_qq_pids {
        excluded_hidden_pids.insert(pid);
    }
    for item in obs {
        if item.visible {
            match item.mode {
                QqWindowMode::Efficiency => {
                    excluded_hidden_pids.insert(item.pid);
                }
                QqWindowMode::Classic => {
                    visible_classic += 1;
                    excluded_hidden_pids.insert(item.pid);
                }
            }
        }
    }
    let mut hidden_classic_pids = std::collections::HashSet::new();
    for item in obs {
        if !item.visible
            && item.mode == QqWindowMode::Classic
            && !excluded_hidden_pids.contains(&item.pid)
        {
            hidden_classic_pids.insert(item.pid);
        }
    }
    visible_classic + hidden_classic_pids.len()
}

pub unsafe fn discover_qq_classic_count(embedded_qq_pids: &[u32]) -> usize {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        let visible = IsWindowVisible(w) != 0;
        let mode = match classify_window_raw(w, false) {
            Some(WindowMatch::QqClassic) => QqWindowMode::Classic,
            Some(WindowMatch::Client(Kind::Qq)) if visible => QqWindowMode::Efficiency,
            _ => return 1,
        };
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        if identity(Kind::Qq, w, pid).is_some() && window_count(Kind::Qq, w).is_some() {
            let obs = &mut *(data as *mut Vec<QqWindowObs>);
            obs.push(QqWindowObs { pid, mode, visible });
        }
        1
    }
    let mut obs = Vec::new();
    EnumWindows(Some(visit), &mut obs as *mut Vec<QqWindowObs> as _);
    count_qq_classic_windows(&obs, embedded_qq_pids)
}

// 检查系统中是否存在未接入的同类实例（含最小化/关闭到托盘的隐藏主窗以及微信 Qt 托盘窗口进程）。
// 仅在确认所有同类实例均已接入时，才允许使用无属主 IconGuid 回退隐藏托盘图标，避免多开时误藏未接入账号。
pub(crate) unsafe fn has_undocked_os_instance(kind: Kind, clients: &[Client]) -> bool {
    if clients
        .iter()
        .any(|c| c.kind == kind && c.valid() && !c.is_docked())
    {
        return true;
    }
    let docked_hwnds: Vec<HWND> = clients
        .iter()
        .filter(|c| c.kind == kind && c.is_docked() && c.valid())
        .map(|c| c.hwnd)
        .collect();
    let docked_pids: Vec<u32> = clients
        .iter()
        .filter(|c| c.kind == kind && c.is_docked() && c.valid())
        .map(|c| c.pid)
        .collect();

    struct Probe<'a> {
        kind: Kind,
        docked_hwnds: &'a [HWND],
        docked_pids: &'a [u32],
        found_undocked: bool,
    }

    unsafe fn check_tray_owner(w: HWND, probe: &mut Probe<'_>) -> bool {
        if probe.kind != Kind::WeChat {
            return false;
        }
        let mut cls = [0u16; 128];
        let n = GetClassNameW(w, cls.as_mut_ptr(), cls.len() as i32);
        if n <= 0 {
            return false;
        }
        let name = String::from_utf16_lossy(&cls[..n as usize]);
        if !name.ends_with("TrayIconMessageWindowClass") {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        pid != 0 && !probe.docked_pids.contains(&pid) && identity(Kind::WeChat, w, pid).is_some()
    }

    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        let probe = &mut *(data as *mut Probe<'_>);
        if check_tray_owner(w, probe) {
            probe.found_undocked = true;
            return 0;
        }
        if classify_window_raw(w, false) != Some(WindowMatch::Client(probe.kind)) {
            return 1;
        }
        if probe.docked_hwnds.contains(&w) {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        if identity(probe.kind, w, pid).is_some() && window_count(probe.kind, w).is_some() {
            probe.found_undocked = true;
            return 0;
        }
        1
    }

    let mut probe = Probe {
        kind,
        docked_hwnds: &docked_hwnds,
        docked_pids: &docked_pids,
        found_undocked: false,
    };
    EnumWindows(Some(visit), &mut probe as *mut Probe<'_> as LPARAM);
    if probe.found_undocked {
        return true;
    }
    if kind == Kind::WeChat {
        let mut msg_win = FindWindowExW(HWND_MESSAGE, null_mut(), null(), null());
        while !msg_win.is_null() {
            if check_tray_owner(msg_win, &mut probe) {
                return true;
            }
            msg_win = FindWindowExW(HWND_MESSAGE, msg_win, null(), null());
        }
    }
    false
}

pub unsafe fn discover() -> Vec<Client> {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        if let Some(kind) = window_kind(w) {
            let mut pid = 0;
            GetWindowThreadProcessId(w, &mut pid);
            if let Some((key, start_time)) = identity(kind, w, pid) {
                // Chrome 类名也用于浏览器等程序，先确认可执行文件再检查标题。
                if window_count(kind, w).is_none() {
                    return 1;
                }
                let found = &mut *(data as *mut Vec<Client>);
                found.push(Client {
                    id: next_client_id(),
                    generation: next_generation(),
                    kind,
                    hwnd: w,
                    pid,
                    start_time,
                    key,
                    account: None,
                    account_probes: 0,
                    number: 0,
                    note: String::new(),
                    tone: None,
                    badge_mode: desktop::BadgeMode::Account,
                    avatar_path: None,
                    account_avatar: None,
                    avatar_probe_at: None,
                    avatar_rechecks_left: 0,
                    count: 0,
                    badge: false,
                    badge_count: 0,
                    flash: false,
                    tray_flash: false,
                    pending: None,
                    failed: None,
                    native_dock: None,
                    unread_preview: None,
                    preview_probe_at: None,
                    preview_sig: None,
                    preview_empty_retries: 0,
                    last_notified_preview: None,
                    notify_armed: false,
                });
            }
        }
        1
    }
    let mut found = Vec::new();
    EnumWindows(Some(visit), &mut found as *mut Vec<Client> as _);
    found
}

impl Client {
    pub unsafe fn title_count(&self) -> Option<u32> {
        window_count(self.kind, self.hwnd)
    }

    pub unsafe fn valid(&self) -> bool {
        let mut pid = 0;
        GetWindowThreadProcessId(self.hwnd, &mut pid) != 0
            && pid == self.pid
            && if self.native_dock.is_some() {
                GetAncestor(self.hwnd, GA_ROOT) == self.hwnd
                    && GetWindow(self.hwnd, GW_OWNER).is_null()
                    && (GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_CHILD) == 0
            } else {
                window_kind(self.hwnd) == Some(self.kind) && self.title_count().is_some()
            }
    }
    // 已嵌入的 QQ 主窗若被 QQ 切回经典模式（丢失 attach 强制的 WS_MAXIMIZEBOX，或原地收窄到经典窄面板），
    // 需脱离嵌入并按经典模式窗口处理，避免被强行拉回嵌入尺寸或白屏。
}

pub fn parse_account_name(kind: Kind, raw: &str) -> Option<String> {
    let mut name = raw.trim();
    if kind == Kind::Qq {
        for suffix in ["的头像", "的个人头像", " avatar", "'s avatar"] {
            if let Some(stripped) = name.strip_suffix(suffix) {
                name = stripped.trim();
                break;
            }
        }
    }
    if name.is_empty() {
        return None;
    }
    let prefix = match kind {
        Kind::WeChat => "wechat:account:",
        Kind::Qq => "qq:account:",
        Kind::WeCom => return None,
    };
    Some(format!("{prefix}{name}"))
}

#[test]
fn account_name_parsing_and_platform_isolation() {
    assert_eq!(
        parse_account_name(Kind::WeChat, "Alice").as_deref(),
        Some("wechat:account:Alice")
    );
    assert_eq!(
        parse_account_name(Kind::Qq, "Alice的头像").as_deref(),
        Some("qq:account:Alice")
    );
    assert_eq!(
        parse_account_name(Kind::Qq, "Carol的个人头像").as_deref(),
        Some("qq:account:Carol")
    );
    assert_eq!(
        parse_account_name(Kind::Qq, "Bob avatar").as_deref(),
        Some("qq:account:Bob")
    );
    assert_ne!(
        parse_account_name(Kind::WeChat, "Alice"),
        parse_account_name(Kind::Qq, "Alice的头像")
    );
    assert_eq!(parse_account_name(Kind::WeChat, "   "), None);
    assert_eq!(parse_account_name(Kind::Qq, "的头像"), None);
}

#[test]
fn nonblocking_window_count_reads_titles_accurately() {
    unsafe {
        let w = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("微信"),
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
        for (title, kind, expected) in [
            ("微信", Kind::WeChat, Some(0)),
            ("[18] 微信", Kind::WeChat, Some(18)),
            ("WeChat (3)", Kind::WeChat, Some(3)),
            ("微信（99+）", Kind::WeChat, Some(99)),
            ("微信登录", Kind::WeChat, None),
            ("QQ", Kind::Qq, Some(0)),
            ("[7] QQ", Kind::Qq, Some(7)),
            ("QQ (99+)", Kind::Qq, Some(99)),
            ("QQ音乐", Kind::Qq, None),
        ] {
            let t = wide(title);
            assert_ne!(SetWindowTextW(w, t.as_ptr()), 0);
            assert_eq!(window_count(kind, w), expected, "title={title}");
        }
        DestroyWindow(w);
    }
}

#[test]
fn classify_qq_window_distinguishes_efficiency_classic_and_ignored() {
    // 1) 真机实测经典模式：style=0x14C60000（含 WS_THICKFRAME，无 WS_MAXIMIZEBOX），400×1173 @ 96 DPI
    let classic_real_style = 0x14C6_0000u32;
    assert_ne!(classic_real_style & WS_THICKFRAME, 0);
    assert_eq!(classic_real_style & WS_MAXIMIZEBOX, 0);
    assert_eq!(
        classify_qq_window(classic_real_style, 400, 1173, 96),
        Some(QqWindowMode::Classic)
    );
    // 缺 WS_MAXIMIZEBOX 但宽度较宽仍属于非效率模式 -> Classic
    assert_eq!(
        classify_qq_window(classic_real_style, 640, 720, 96),
        Some(QqWindowMode::Classic)
    );
    // 2) 有 WS_MAXIMIZEBOX 但正常宽 < 540 DIP（如 400×1173）-> Classic
    let eff_style = WS_THICKFRAME | WS_MAXIMIZEBOX | WS_VISIBLE;
    assert_eq!(
        classify_qq_window(eff_style, 400, 1173, 96),
        Some(QqWindowMode::Classic)
    );
    assert_eq!(
        classify_qq_window(eff_style, 539, 350, 96),
        Some(QqWindowMode::Classic)
    );
    // 3) 效率模式不误报为经典模式
    assert_eq!(
        classify_qq_window(eff_style, 540, 350, 96),
        Some(QqWindowMode::Efficiency)
    );
    assert_eq!(
        classify_qq_window(eff_style, 860, 620, 96),
        Some(QqWindowMode::Efficiency)
    );
    // 4) 缺少 WS_THICKFRAME 或尺寸过小不误报
    assert_eq!(classify_qq_window(WS_VISIBLE | WS_MAXIMIZEBOX, 400, 800, 96), None);
    assert_eq!(classify_qq_window(classic_real_style, 259, 600, 96), None);
    assert_eq!(classify_qq_window(classic_real_style, 260, 349, 96), None);
    assert_eq!(classify_qq_window(classic_real_style, 260, 350, 96), Some(QqWindowMode::Classic));
    // 5) 高 DPI 缩放边界（125%/150%/200%）
    for dpi in [120, 144, 192] {
        let min_classic_w = 260 * dpi / 96;
        let min_eff_w = 540 * dpi / 96;
        let min_h = 350 * dpi / 96;
        assert_eq!(classify_qq_window(classic_real_style, min_classic_w - 1, min_h, dpi), None);
        assert_eq!(
            classify_qq_window(classic_real_style, min_classic_w, min_h, dpi),
            Some(QqWindowMode::Classic)
        );
        assert_eq!(classify_qq_window(classic_real_style, min_classic_w, min_h - 1, dpi), None);
        assert_eq!(
            classify_qq_window(eff_style, min_eff_w - 1, min_h, dpi),
            Some(QqWindowMode::Classic)
        );
        assert_eq!(
            classify_qq_window(eff_style, min_eff_w, min_h, dpi),
            Some(QqWindowMode::Efficiency)
        );
        assert_eq!(classify_qq_window(eff_style, min_eff_w, min_h - 1, dpi), None);
    }
}

#[test]
fn count_qq_classic_windows_handles_hidden_and_dedup() {
    let obs = |pid, mode, visible| QqWindowObs { pid, mode, visible };

    // 1) 收起到托盘/靠边隐藏的经典模式 QQ 仍被检出；同进程隐藏的 800x600 辅助窗不屏蔽它
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, false),
                obs(100, QqWindowMode::Efficiency, false),
            ],
            &[]
        ),
        1
    );

    // 2) 同一 PID 多个隐藏经典窗不重复误算
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, false),
                obs(100, QqWindowMode::Classic, false),
            ],
            &[]
        ),
        1
    );

    // 3) 同一 PID 已有可见经典窗时，附加隐藏经典窗不重复计入
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, true),
                obs(100, QqWindowMode::Classic, false),
            ],
            &[]
        ),
        1
    );

    // 4) 同一 PID 存在可见效率模式 QQ 时，隐藏经典特征窗不误报
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(200, QqWindowMode::Efficiency, true),
                obs(200, QqWindowMode::Classic, false),
            ],
            &[]
        ),
        0
    );

    // 5) 同一 PID 存在已嵌入效率模式 QQ 时，隐藏经典特征窗不误报
    assert_eq!(
        count_qq_classic_windows(&[obs(300, QqWindowMode::Classic, false)], &[300]),
        0
    );

    // 6) 多 PID 混合：已嵌入 PID 300 忽略，可见效率 PID 200 忽略，隐藏经典 PID 100/101 各计 1，可见经典 PID 102 计 1
    assert_eq!(
        count_qq_classic_windows(
            &[
                obs(100, QqWindowMode::Classic, false),
                obs(100, QqWindowMode::Classic, false),
                obs(101, QqWindowMode::Classic, false),
                obs(102, QqWindowMode::Classic, true),
                obs(200, QqWindowMode::Efficiency, true),
                obs(200, QqWindowMode::Classic, false),
                obs(300, QqWindowMode::Classic, false),
            ],
            &[300]
        ),
        3
    );
}
