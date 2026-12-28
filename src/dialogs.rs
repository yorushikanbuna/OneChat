use super::*;
use client::Kind;
use ui::{
    apply_rounded_window, clamp_to_monitor, palette, rect, scale, Canvas, PopoverIcon, F_ACC,
    F_BTN, F_HEAD, F_MENU, F_SUB, F_SUB_C,
};

#[derive(Clone)]
pub struct ManageRow {
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    pub pid: u32,
    pub embedded: bool,
    pub failed: Option<&'static str>,
}

#[derive(Clone)]
pub struct SettingsSnap {
    pub theme: usize,
    pub dark: bool,
    pub autostart: bool,
    pub autostart_issue: Option<desktop::AutostartIssue>,
    pub boss_key_enabled: bool,
    pub boss_key_conflict: bool,
    pub auto_attach: bool,
    pub auto_check_update: bool,
    pub hide_client_tray: bool,
    pub current_version: String,
    pub update: updater::UpdateView,
    pub status: Option<String>,
}

pub enum SettingsAction {
    Refresh,
    SetTheme(usize),
    ToggleAutostart,
    FixAutostart,
    ToggleBossKey,
    ToggleAutoAttach,
    ToggleAutoCheckUpdate,
    ToggleHideClientTray,
    CheckUpdate,
    StartUpdate,
    CancelUpdate,
    OpenReleasePage,
    OpenManage,
    OpenShortcuts,
    RequestExit,
}

pub enum ManageAction {
    Refresh,
    OpenAdd,
    BackSettings,
    Attach(u64),
    Detach(u64),
    Locate(u64),
    AttachAll(Vec<u64>),
}

pub enum AddAction {
    Launch(Kind),
    Attach(u64),
    Locate(u64),
    Refresh,
}

// =========================================================================
// 1. 通用 400 DIP 显式二次确认弹窗（用于退出应用、开启自启、授权自启自动接入）
// =========================================================================
struct ConfirmState {
    dark: bool,
    title: String,
    body: String,
    confirm_label: String,
    danger: bool,
    hover: i32,
    accepted: bool,
    done: bool,
    canvas: Canvas,
}

fn confirm_hit(dx: f32, dy: f32) -> i32 {
    if (352.0..=384.0).contains(&dx) && (18.0..=50.0).contains(&dy) {
        1
    } else if (194.0..=278.0).contains(&dx) && (144.0..=182.0).contains(&dy) {
        2
    } else if (288.0..=376.0).contains(&dx) && (144.0..=182.0).contains(&dy) {
        3
    } else {
        0
    }
}

unsafe fn paint_confirm(w: HWND, dc: HDC, st: &mut ConfirmState) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let s = 96.0 / dpi as f32;
    let (cw, ch) = (r.right as f32 * s, r.bottom as f32 * s);
    let p = palette(st.dark);
    st.canvas.clear(p.paper);
    if !p.dark || p.high_contrast {
        st.canvas
            .stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 16.0, 1.0, p.divider);
    }
    st.canvas.text(&st.title, [24.0, 20.0, 316.0, 28.0], F_HEAD, p.ink);
    if st.hover == 1 {
        st.canvas.fill([352.0, 18.0, 32.0, 32.0], 16.0, p.hover);
    }
    st.canvas.text("×", [352.0, 17.0, 32.0, 32.0], F_BTN, p.minor);
    let mut y = 62.0;
    for line in st.body.lines() {
        st.canvas.text(line, [24.0, y, cw - 48.0, 22.0], F_SUB, p.minor);
        y += 22.0;
    }
    st.canvas.fill(
        [194.0, 144.0, 84.0, 38.0],
        19.0,
        if st.hover == 2 { p.hover } else { p.muted },
    );
    st.canvas.text("取消", [194.0, 144.0, 84.0, 38.0], F_BTN, p.ink);
    let ok_bg = if st.danger {
        if st.hover == 3 { 0xD93654 } else { p.badge }
    } else if st.hover == 3 {
        p.indicator
    } else {
        p.accent
    };
    let ok_fg = if st.danger { 0xFFFFFF } else { p.on_accent };
    st.canvas.fill([288.0, 144.0, 88.0, 38.0], 19.0, ok_bg);
    st.canvas
        .text(&st.confirm_label, [288.0, 144.0, 88.0, 38.0], F_BTN, ok_fg);
    st.canvas.finish(w);
}

unsafe extern "system" fn confirm_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut ConfirmState;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_confirm(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_confirm(w, wp as HDC, st);
            return 0;
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let hit = confirm_hit(
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            );
            if st.hover != hit {
                st.hover = hit;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            match confirm_hit(
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            ) {
                1 | 2 => {
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                3 => {
                    st.accepted = true;
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                _ => {}
            }
            return 0;
        }
        WM_COMMAND => match wp as u16 {
            x if x == IDOK as u16 => {
                st.accepted = true;
                st.done = true;
                PostMessageW(w, WM_NULL, 0, 0);
                return 0;
            }
            x if x == IDCANCEL as u16 => {
                st.done = true;
                PostMessageW(w, WM_NULL, 0, 0);
                return 0;
            }
            _ => {}
        },
        WM_KEYDOWN if wp as u16 == VK_RETURN => {
            st.accepted = true;
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub unsafe fn show_confirm(
    owner: HWND,
    dark: bool,
    title: &str,
    body: &str,
    confirm_label: &str,
    danger: bool,
) -> bool {
    let Ok(canvas) = Canvas::new() else { return false };
    let module = GetModuleHandleW(null());
    let cls = w!("OneChat.Confirm");
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(confirm_proc),
        lpszClassName: cls,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let (dw, dh) = (scale(400, dpi), scale(206, dpi));
    let mut hr = RECT::default();
    GetWindowRect(owner, &mut hr);
    let (x, y) = clamp_to_monitor(
        (hr.left + hr.right - dw) / 2,
        (hr.top + hr.bottom - dh) / 2,
        dw,
        dh,
        POINT {
            x: (hr.left + hr.right) / 2,
            y: (hr.top + hr.bottom) / 2,
        },
    );
    let mut state = ConfirmState {
        dark,
        title: title.to_owned(),
        body: body.to_owned(),
        confirm_label: confirm_label.to_owned(),
        danger,
        hover: 0,
        accepted: false,
        done: false,
        canvas,
    };
    let dlg = CreateWindowExW(
        0,
        cls,
        wide(title).as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        dw,
        dh,
        owner,
        null_mut(),
        module,
        null(),
    );
    if dlg.is_null() {
        return false;
    }
    SetWindowLongPtrW(dlg, GWLP_USERDATA, (&mut state as *mut ConfirmState) as isize);
    apply_rounded_window(dlg, dark, palette(dark));
    let scrim = ui::Scrim::create(owner, dlg, dark);
    EnableWindow(owner, 0);
    scrim.show();
    ShowWindow(dlg, SW_SHOW);
    SetForegroundWindow(dlg);
    SetFocus(dlg);
    let mut msg = MSG::default();
    while !state.done && IsWindow(dlg) != 0 && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    EnableWindow(owner, 1);
    if IsWindow(dlg) != 0 {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        DestroyWindow(dlg);
    }
    drop(scrim);
    SetForegroundWindow(owner);
    state.accepted
}

// =========================================================================
// 2. 432 DIP 设置弹窗
// =========================================================================
struct SettingsState<'a> {
    snap: SettingsSnap,
    hover: i32,
    done: bool,
    next: Option<SettingsAction>,
    canvas: Canvas,
    scrim: ui::Scrim,
    on_action: &'a mut dyn FnMut(HWND, SettingsAction) -> SettingsSnap,
}

unsafe fn draw_switch(c: &Canvas, x: f32, y: f32, on: bool, p: ui::Palette) {
    let (tw, th) = (38.0, 23.0);
    c.fill([x, y, tw, th], th / 2.0, if on { p.accent } else if p.dark { 0x757575 } else { p.minor });
    let knob_x = if on { x + tw - 11.5 } else { x + 11.5 };
    let knob_rgb = if on {
        p.on_accent
    } else if p.dark {
        0xE4E4E4
    } else {
        p.paper
    };
    c.dot(knob_x, y + th / 2.0, 8.5, knob_rgb);
}

const SETTINGS_WIDTH: i32 = 432;
const SETTINGS_SWITCH_TOP: f32 = 168.0;
const SETTINGS_SWITCH_HEIGHT: f32 = 48.0;

struct SettingsLayout {
    height: i32,
    footer_top: f32,
    repair_button: Option<[f32; 4]>,
}

fn settings_layout(has_autostart_issue: bool) -> SettingsLayout {
    let extra = if has_autostart_issue { 36 } else { 0 };
    SettingsLayout {
        height: 622 + extra,
        footer_top: 564.0 + extra as f32,
        repair_button: has_autostart_issue.then_some([324.0, 558.0, 84.0, 30.0]),
    }
}

fn settings_hit(snap: &SettingsSnap, dx: f32, dy: f32) -> i32 {
    let layout = settings_layout(snap.autostart_issue.is_some());
    if (380.0..=412.0).contains(&dx) && (18.0..=50.0).contains(&dy) {
        return 1;
    }
    if (86.0..=152.0).contains(&dy) {
        if (24.0..=146.0).contains(&dx) {
            return 10;
        }
        if (154.0..=276.0).contains(&dx) {
            return 11;
        }
        if (284.0..=408.0).contains(&dx) {
            return 12;
        }
    }
    if (SETTINGS_SWITCH_TOP..SETTINGS_SWITCH_TOP + SETTINGS_SWITCH_HEIGHT * 5.0).contains(&dy)
        && (24.0..=408.0).contains(&dx)
    {
        return 21 + ((dy - SETTINGS_SWITCH_TOP) / SETTINGS_SWITCH_HEIGHT) as i32;
    }
    if let Some([x, y, w, h]) = layout.repair_button {
        if (x..=x + w).contains(&dx) && (y..=y + h).contains(&dy) {
            return 26;
        }
    }
    if (416.0..=444.0).contains(&dy) {
        match &snap.update {
            updater::UpdateView::Idle | updater::UpdateView::UpToDate => {
                if (312.0..=396.0).contains(&dx) {
                    return 40;
                }
            }
            updater::UpdateView::Available { .. } => {
                if (242.0..=298.0).contains(&dx) {
                    return 43;
                }
                if (304.0..=396.0).contains(&dx) {
                    return 41;
                }
            }
            updater::UpdateView::Downloading { .. } => {
                if (332.0..=396.0).contains(&dx) {
                    return 42;
                }
            }
            updater::UpdateView::Error {
                can_retry_download, ..
            } => {
                if (242.0..=298.0).contains(&dx) {
                    return 43;
                }
                if (308.0..=396.0).contains(&dx) {
                    return if *can_retry_download { 41 } else { 40 };
                }
            }
            updater::UpdateView::Checking | updater::UpdateView::Applying { .. } => {}
        }
    }
    if (498.0..=530.0).contains(&dy) {
        if (24.0..=112.0).contains(&dx) {
            return 30;
        }
        if (156.0..=236.0).contains(&dx) {
            return 31;
        }
    }
    if (layout.footer_top..=layout.footer_top + 38.0).contains(&dy) {
        if (24.0..=110.0).contains(&dx) {
            return 3;
        }
        if (324.0..=408.0).contains(&dx) {
            return 2;
        }
    }
    0
}

unsafe fn paint_settings(w: HWND, dc: HDC, st: &mut SettingsState<'_>) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let s = 96.0 / dpi as f32;
    let (cw, ch) = (r.right as f32 * s, r.bottom as f32 * s);
    let p = palette(st.snap.dark);
    st.canvas.clear(p.paper);
    if !p.dark || p.high_contrast {
        st.canvas
            .stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 18.0, 1.0, p.divider);
    }
    st.canvas.text("设置", [24.0, 20.0, 240.0, 28.0], F_HEAD, p.ink);
    if st.hover == 1 {
        st.canvas.fill([380.0, 18.0, 32.0, 32.0], 16.0, p.hover);
    }
    st.canvas.text("×", [380.0, 17.0, 32.0, 32.0], F_BTN, p.minor);

    st.canvas.text("颜色模式", [24.0, 58.0, 120.0, 22.0], F_MENU, p.ink);
    for (hit, x, label, icon, active) in [
        (
            10,
            24.0,
            "跟随系统",
            PopoverIcon::ThemeSystem,
            !matches!(st.snap.theme, desktop::LIGHT | desktop::DARK),
        ),
        (11, 154.0, "浅色", PopoverIcon::ThemeLight, st.snap.theme == desktop::LIGHT),
        (12, 284.0, "深色", PopoverIcon::ThemeDark, st.snap.theme == desktop::DARK),
    ] {
        let box_ = [x, 86.0, 122.0, 66.0];
        let bg = if active && p.dark {
            0x383C46
        } else if st.hover == hit {
            p.hover
        } else {
            p.muted
        };
        st.canvas.fill(box_, 16.0, bg);
        if active {
            st.canvas.stroke(
                [box_[0] + 0.75, box_[1] + 0.75, box_[2] - 1.5, box_[3] - 1.5],
                15.25,
                1.5,
                p.accent,
            );
        }
        let fg = if active { p.accent } else { p.ink };
        st.canvas.draw_menu_icon(icon, x + 61.0, 108.0, fg);
        st.canvas.text(label, [x + 4.0, 124.0, 114.0, 22.0], F_SUB_C, fg);
    }

    let switches = [
        (
            "开机自动启动",
            "登录 Windows 时在后台启动 OneChat",
            st.snap.autostart,
        ),
        (
            "启动时自动接入候选窗口",
            "打开或开机自启时一次性接入已有微信和 QQ",
            st.snap.auto_attach,
        ),
        (
            "自动检查更新",
            "启动后静默检查并每 6 小时自动检测新版本",
            st.snap.auto_check_update,
        ),
        (
            "隐藏已接入应用托盘图标",
            "接入时隐藏微信或 QQ 的原生托盘图标",
            st.snap.hide_client_tray,
        ),
        (
            "全局老板键（Alt + Shift + C）",
            if st.snap.boss_key_conflict {
                "热键已被占用"
            } else {
                ""
            },
            st.snap.boss_key_enabled,
        ),
    ];
    for (i, (title, desc, on)) in switches.into_iter().enumerate() {
        let y = SETTINGS_SWITCH_TOP + i as f32 * SETTINGS_SWITCH_HEIGHT;
        if st.hover == 21 + i as i32 {
            st.canvas
                .fill([18.0, y + 2.0, cw - 36.0, 44.0], 12.0, p.hover);
        }
        let title_y = y + if desc.is_empty() { 13.0 } else { 3.0 };
        st.canvas
            .text(title, [24.0, title_y, 326.0, 22.0], F_MENU, p.ink);
        if !desc.is_empty() {
            let color = if i == 4 { p.danger } else { p.minor };
            st.canvas
                .text(desc, [24.0, y + 24.0, 326.0, 18.0], F_SUB, color);
        }
        draw_switch(&st.canvas, cw - 24.0 - 38.0, y + 12.0, on, p);
        st.canvas.fill(
            [24.0, y + SETTINGS_SWITCH_HEIGHT - 1.0, cw - 48.0, 1.0],
            0.0,
            p.divider,
        );
    }

    // 版本与原地更新区块
    let card = [24.0, 410.0, cw - 48.0, 78.0];
    st.canvas.fill(card, 14.0, p.muted);
    if !p.dark || p.high_contrast {
        st.canvas.stroke(
            [card[0] + 0.5, card[1] + 0.5, card[2] - 1.0, card[3] - 1.0],
            13.5,
            1.0,
            p.divider,
        );
    }
    let ver_title = format!("OneChat v{}", st.snap.current_version);
    st.canvas.text(&ver_title, [36.0, 419.0, 198.0, 22.0], F_MENU, p.ink);

    match &st.snap.update {
        updater::UpdateView::Idle => {
            st.canvas.fill(
                [312.0, 416.0, 84.0, 28.0],
                14.0,
                if st.hover == 40 { p.hover } else { p.paper },
            );
            st.canvas.text("检查更新", [312.0, 416.0, 84.0, 28.0], F_SUB_C, p.ink);
            st.canvas.text(
                "仅请求 GitHub Releases，不上传用户数据。",
                [36.0, 449.0, 360.0, 20.0],
                F_SUB,
                p.minor,
            );
        }
        updater::UpdateView::Checking => {
            st.canvas.text("检查中…", [312.0, 416.0, 84.0, 28.0], F_SUB_C, p.minor);
            st.canvas.text(
                "正在检查更新…",
                [36.0, 449.0, 360.0, 20.0],
                F_SUB,
                p.minor,
            );
        }
        updater::UpdateView::UpToDate => {
            st.canvas.fill(
                [312.0, 416.0, 84.0, 28.0],
                14.0,
                if st.hover == 40 { p.hover } else { p.paper },
            );
            st.canvas.text("检查更新", [312.0, 416.0, 84.0, 28.0], F_SUB_C, p.ink);
            st.canvas.text(
                "当前已是最新版本",
                [36.0, 449.0, 360.0, 20.0],
                F_SUB,
                p.accent,
            );
        }
        updater::UpdateView::Available { version, .. } => {
            if st.hover == 43 {
                st.canvas.fill([242.0, 416.0, 56.0, 28.0], 12.0, p.hover);
            }
            st.canvas.text("发布页", [242.0, 416.0, 56.0, 28.0], F_SUB_C, p.accent);
            st.canvas.fill(
                [304.0, 416.0, 92.0, 28.0],
                14.0,
                if st.hover == 41 { p.indicator } else { p.accent },
            );
            st.canvas
                .text("立即更新", [304.0, 416.0, 92.0, 28.0], F_SUB_C, p.on_accent);
            let msg = format!("发现新版本 v{version}，支持原地更新并自动恢复窗口");
            st.canvas.text(&msg, [36.0, 449.0, 360.0, 20.0], F_SUB, p.accent);
        }
        updater::UpdateView::Downloading {
            version,
            downloaded,
            total,
        } => {
            st.canvas.fill(
                [332.0, 416.0, 64.0, 28.0],
                14.0,
                if st.hover == 42 { p.hover } else { p.paper },
            );
            st.canvas.text("取消", [332.0, 416.0, 64.0, 28.0], F_SUB_C, p.ink);
            let d_mb = *downloaded as f64 / (1024.0 * 1024.0);
            let (msg, frac) = if *total > 0 {
                let t_mb = *total as f64 / (1024.0 * 1024.0);
                let ratio = (*downloaded as f32 / *total as f32).clamp(0.0, 1.0);
                let pct = (ratio * 100.0).round() as u32;
                (
                    format!("正在下载 v{version} · {pct}% ({d_mb:.1} / {t_mb:.1} MB)"),
                    ratio,
                )
            } else {
                (format!("正在下载 v{version} · {d_mb:.1} MB"), 0.25)
            };
            st.canvas.text(&msg, [36.0, 446.0, 360.0, 18.0], F_SUB, p.minor);
            st.canvas.fill([36.0, 471.0, 360.0, 6.0], 3.0, p.divider);
            let fill_w = (360.0 * frac).max(6.0).min(360.0);
            st.canvas.fill([36.0, 471.0, fill_w, 6.0], 3.0, p.accent);
        }
        updater::UpdateView::Applying { version } => {
            st.canvas.text("重启中…", [312.0, 416.0, 84.0, 28.0], F_SUB_C, p.accent);
            let msg = format!("v{version} 校验通过，正在安全恢复窗口并重启…");
            st.canvas.text(&msg, [36.0, 449.0, 360.0, 20.0], F_SUB, p.accent);
        }
        updater::UpdateView::Error { message, .. } => {
            if st.hover == 43 {
                st.canvas.fill([242.0, 416.0, 56.0, 28.0], 12.0, p.hover);
            }
            st.canvas.text("下载页", [242.0, 416.0, 56.0, 28.0], F_SUB_C, p.accent);
            st.canvas.fill(
                [308.0, 416.0, 88.0, 28.0],
                14.0,
                if st.hover == 40 || st.hover == 41 { p.hover } else { p.paper },
            );
            st.canvas.text("重试", [308.0, 416.0, 88.0, 28.0], F_SUB_C, p.ink);
            st.canvas.text(message, [36.0, 449.0, 360.0, 24.0], F_SUB, p.danger);
        }
    }

    for (hit, x, w_, label) in [(30, 24.0, 88.0, "窗口管理"), (31, 156.0, 80.0, "快捷键")] {
        if st.hover == hit {
            st.canvas.fill([x - 8.0, 498.0, w_ + 16.0, 32.0], 14.0, p.hover);
        }
        st.canvas.text(label, [x, 498.0, w_, 32.0], F_MENU, p.accent);
    }

    if let Some(msg) = &st.snap.status {
        st.canvas.text(msg, [24.0, 534.0, cw - 48.0, 20.0], F_SUB, p.danger);
    } else {
        st.canvas.text(
            "配置保存于 %APPDATA%\\OneChat\\OneChat.json，不含聊天内容。",
            [24.0, 534.0, cw - 48.0, 20.0],
            F_SUB,
            p.minor,
        );
    }

    let layout = settings_layout(st.snap.autostart_issue.is_some());
    if let (Some(issue), Some(button)) = (st.snap.autostart_issue, layout.repair_button) {
        use desktop::AutostartIssue::*;
        let message = match issue {
            LegacyFocusWindow => "发现旧版 FocusWindow 启动项",
            MismatchedOneChatPath => "OneChat 启动项指向其他路径",
            Both => "发现旧版启动项，OneChat 路径也已变更",
        };
        st.canvas
            .text(message, [24.0, button[1], 288.0, button[3]], F_SUB, p.ink);
        st.canvas
            .fill(button, 14.0, if st.hover == 26 { p.hover } else { p.muted });
        st.canvas.text("一键修复", button, F_SUB_C, p.accent);
    }
    let footer_top = layout.footer_top;
    if st.hover == 3 {
        st.canvas
            .fill([18.0, footer_top, 96.0, 38.0], 19.0, p.hover);
    }
    st.canvas
        .text("退出应用", [24.0, footer_top, 84.0, 38.0], F_MENU, p.danger);
    st.canvas.fill(
        [324.0, footer_top, 84.0, 38.0],
        19.0,
        if st.hover == 2 { p.indicator } else { p.accent },
    );
    st.canvas
        .text("完成", [324.0, footer_top, 84.0, 38.0], F_BTN, p.on_accent);
    st.canvas.finish(w);
}

unsafe extern "system" fn settings_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut SettingsState<'static>;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_settings(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_settings(w, wp as HDC, st);
            return 0;
        }
        ui::DIALOG_REFRESH => {
            st.snap = (st.on_action)(w, SettingsAction::Refresh);
            sync_dialog_size(
                w,
                SETTINGS_WIDTH,
                settings_layout(st.snap.autostart_issue.is_some()).height,
            );
            apply_rounded_window(w, st.snap.dark, palette(st.snap.dark));
            st.scrim.set_dark(st.snap.dark);
            if matches!(st.snap.update, updater::UpdateView::Applying { .. }) {
                st.done = true;
                PostMessageW(w, WM_NULL, 0, 0);
            } else {
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lp & 0xffff) as i16 as i32,
                y: ((lp >> 16) & 0xffff) as i16 as i32,
            };
            ScreenToClient(w, &mut pt);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let (dx, dy) = (pt.x as f32 * 96.0 / dpi, pt.y as f32 * 96.0 / dpi);
            if dy < 54.0 && settings_hit(&st.snap, dx, dy) == 0 {
                return HTCAPTION as isize;
            }
            return HTCLIENT as isize;
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let hit = settings_hit(
                &st.snap,
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            );
            if st.hover != hit {
                st.hover = hit;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            match settings_hit(
                &st.snap,
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            ) {
                1 | 2 => {
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                3 => {
                    st.next = Some(SettingsAction::RequestExit);
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                10 => {
                    st.snap = (st.on_action)(w, SettingsAction::SetTheme(desktop::SYSTEM));
                    apply_rounded_window(w, st.snap.dark, palette(st.snap.dark));
                    st.scrim.set_dark(st.snap.dark);
                    InvalidateRect(w, null(), 0);
                }
                11 => {
                    st.snap = (st.on_action)(w, SettingsAction::SetTheme(desktop::LIGHT));
                    apply_rounded_window(w, st.snap.dark, palette(st.snap.dark));
                    st.scrim.set_dark(st.snap.dark);
                    InvalidateRect(w, null(), 0);
                }
                12 => {
                    st.snap = (st.on_action)(w, SettingsAction::SetTheme(desktop::DARK));
                    apply_rounded_window(w, st.snap.dark, palette(st.snap.dark));
                    st.scrim.set_dark(st.snap.dark);
                    InvalidateRect(w, null(), 0);
                }
                hit @ 21..=26 => {
                    let action = match hit {
                        21 => SettingsAction::ToggleAutostart,
                        22 => SettingsAction::ToggleAutoAttach,
                        23 => SettingsAction::ToggleAutoCheckUpdate,
                        24 => SettingsAction::ToggleHideClientTray,
                        25 => SettingsAction::ToggleBossKey,
                        _ => SettingsAction::FixAutostart,
                    };
                    let had_issue = st.snap.autostart_issue.is_some();
                    st.snap = (st.on_action)(w, action);
                    let has_issue = st.snap.autostart_issue.is_some();
                    if has_issue != had_issue {
                        st.hover = 0;
                        sync_dialog_size(w, SETTINGS_WIDTH, settings_layout(has_issue).height);
                    }
                    InvalidateRect(w, null(), 0);
                }
                30 => {
                    st.next = Some(SettingsAction::OpenManage);
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                31 => {
                    st.next = Some(SettingsAction::OpenShortcuts);
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                40 => {
                    st.snap = (st.on_action)(w, SettingsAction::CheckUpdate);
                    InvalidateRect(w, null(), 0);
                }
                41 => {
                    st.snap = (st.on_action)(w, SettingsAction::StartUpdate);
                    InvalidateRect(w, null(), 0);
                }
                42 => {
                    st.snap = (st.on_action)(w, SettingsAction::CancelUpdate);
                    InvalidateRect(w, null(), 0);
                }
                43 => {
                    st.snap = (st.on_action)(w, SettingsAction::OpenReleasePage);
                    InvalidateRect(w, null(), 0);
                }
                _ => {}
            }
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub unsafe fn show_settings(
    host: HWND,
    init: SettingsSnap,
    on_hwnd: impl FnOnce(HWND),
    on_action: &mut dyn FnMut(HWND, SettingsAction) -> SettingsSnap,
) -> Option<SettingsAction> {
    let Ok(canvas) = Canvas::new() else { return None };
    let module = GetModuleHandleW(null());
    let cls = w!("OneChat.Settings");
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(settings_proc),
        lpszClassName: cls,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForWindow(host).max(96) as i32;
    let layout = settings_layout(init.autostart_issue.is_some());
    let (dw, dh) = (scale(SETTINGS_WIDTH, dpi), scale(layout.height, dpi));
    let mut hr = RECT::default();
    GetWindowRect(host, &mut hr);
    let (x, y) = clamp_to_monitor(
        (hr.left + hr.right - dw) / 2,
        (hr.top + hr.bottom - dh) / 2,
        dw,
        dh,
        POINT {
            x: (hr.left + hr.right) / 2,
            y: (hr.top + hr.bottom) / 2,
        },
    );
    let dark = init.dark;
    let mut state = SettingsState {
        snap: init,
        hover: 0,
        done: false,
        next: None,
        canvas,
        scrim: ui::Scrim::none(),
        on_action,
    };
    let dlg = CreateWindowExW(
        0,
        cls,
        w!("设置"),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        dw,
        dh,
        host,
        null_mut(),
        module,
        null(),
    );
    if dlg.is_null() {
        return None;
    }
    on_hwnd(dlg);
    SetWindowLongPtrW(dlg, GWLP_USERDATA, (&mut state as *mut SettingsState<'_>) as isize);
    apply_rounded_window(dlg, dark, palette(dark));
    state.scrim = ui::Scrim::create(host, dlg, dark);
    EnableWindow(host, 0);
    state.scrim.show();
    ShowWindow(dlg, SW_SHOW);
    SetForegroundWindow(dlg);
    SetFocus(dlg);
    let mut msg = MSG::default();
    while !state.done && IsWindow(dlg) != 0 && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    EnableWindow(host, 1);
    if IsWindow(dlg) != 0 {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        DestroyWindow(dlg);
    }
    state.scrim = ui::Scrim::none();
    SetForegroundWindow(host);
    state.next
}

unsafe fn sync_dialog_size(w: HWND, width_dip: i32, height_dip: i32) {
    let dpi = GetDpiForWindow(w).max(96) as i32;
    let (dw, dh) = (scale(width_dip, dpi), scale(height_dip, dpi));
    let mut wr = RECT::default();
    if GetWindowRect(w, &mut wr) == 0 {
        return;
    }
    if wr.right - wr.left == dw && wr.bottom - wr.top == dh {
        return;
    }
    let (x, y) = clamp_to_monitor(
        wr.left,
        wr.top,
        dw,
        dh,
        POINT {
            x: (wr.left + wr.right) / 2,
            y: (wr.top + wr.bottom) / 2,
        },
    );
    SetWindowPos(w, null_mut(), x, y, dw, dh, SWP_NOZORDER | SWP_NOACTIVATE);
}

// =========================================================================
// 3. 400 DIP 窗口管理弹窗（含 PID、实时刷新与批量防重入）
// =========================================================================
struct ManageState<'a> {
    dark: bool,
    rows: Vec<ManageRow>,
    status: String,
    qq_classic_count: usize,
    scroll: f32,
    hover: i32,
    busy: bool,
    done: bool,
    next: Option<ManageAction>,
    canvas: Canvas,
    on_action: &'a mut dyn FnMut(ManageAction) -> (Vec<ManageRow>, String, usize),
}

pub(crate) fn manage_refresh_status(total: usize, qq_classic_count: usize) -> String {
    if qq_classic_count > 0 {
        format!("已刷新，共 {total} 个窗口（检测到 {qq_classic_count} 个 QQ 经典模式）")
    } else {
        format!("已刷新，共 {total} 个窗口")
    }
}

fn manage_extra(qq_classic_count: usize) -> f32 {
    if qq_classic_count > 0 { 62.0 } else { 0.0 }
}

fn manage_height_dip(qq_classic_count: usize) -> i32 {
    if qq_classic_count > 0 { 520 } else { 458 }
}

// hit codes:
// 1=close, 2=refresh, 3=add, 4=back settings, 5=primary (attach all / done)
// 100 + i*2 = row primary (detach/attach/retry), 100 + i*2 + 1 = row locate
fn manage_hit(st: &ManageState<'_>, dx: f32, dy: f32) -> i32 {
    if (352.0..=384.0).contains(&dx) && (18.0..=50.0).contains(&dy) {
        return 1;
    }
    if (88.0..=334.0).contains(&dy) {
        for (i, row) in st.rows.iter().enumerate() {
            let y = 88.0 + i as f32 * 60.0 - st.scroll;
            if dy >= y && dy < y + 60.0 {
                if (312.0..=376.0).contains(&dx) && (y + 12.0..=y + 46.0).contains(&dy) {
                    return 100 + (i as i32) * 2;
                }
                if !row.embedded && (246.0..=304.0).contains(&dx) && (y + 12.0..=y + 46.0).contains(&dy)
                {
                    return 100 + (i as i32) * 2 + 1;
                }
            }
        }
    }
    let extra = manage_extra(st.qq_classic_count);
    if (348.0 + extra..=378.0 + extra).contains(&dy) {
        if (24.0..=114.0).contains(&dx) {
            return 2;
        }
        if (300.0..=376.0).contains(&dx) {
            return 3;
        }
    }
    if (398.0 + extra..=436.0 + extra).contains(&dy) {
        if (154.0..=244.0).contains(&dx) {
            return 4;
        }
        if (254.0..=376.0).contains(&dx) {
            return 5;
        }
    }
    0
}

unsafe fn paint_manage(w: HWND, dc: HDC, st: &mut ManageState<'_>) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let s = 96.0 / dpi as f32;
    let (cw, ch) = (r.right as f32 * s, r.bottom as f32 * s);
    let p = palette(st.dark);
    st.canvas.clear(p.paper);
    if !p.dark || p.high_contrast {
        st.canvas
            .stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 18.0, 1.0, p.divider);
    }
    st.canvas.text("窗口管理", [24.0, 20.0, 280.0, 28.0], F_HEAD, p.ink);
    if st.hover == 1 {
        st.canvas.fill([352.0, 18.0, 32.0, 32.0], 16.0, p.hover);
    }
    st.canvas.text("×", [352.0, 17.0, 32.0, 32.0], F_BTN, p.minor);
    st.canvas.text(&st.status, [24.0, 56.0, cw - 48.0, 22.0], F_SUB, p.minor);

    if st.rows.is_empty() {
        st.canvas.text(
            "未发现微信或 QQ 窗口，点下方「刷新列表」或「添加账号」。",
            [24.0, 180.0, cw - 48.0, 28.0],
            F_SUB_C,
            p.minor,
        );
    } else {
        for (i, row) in st.rows.iter().enumerate() {
            let y = 88.0 + i as f32 * 60.0 - st.scroll;
            if y + 60.0 < 88.0 || y > 334.0 {
                continue;
            }
            st.canvas.draw_platform_badge(24.0, y + 15.0, 28.0, row.kind);
            let text_w = if row.embedded { 244.0 } else { 180.0 };
            st.canvas.text(&row.name, [62.0, y + 10.0, text_w, 22.0], F_ACC, p.ink);
            let state_str = if row.embedded {
                "已接入"
            } else if row.failed.is_some() {
                "接入失败"
            } else {
                "独立窗口"
            };
            let sub = format!("{} · {state_str} · PID {}", row.kind.label(), row.pid);
            st.canvas.text(
                &sub,
                [62.0, y + 32.0, text_w, 18.0],
                F_SUB,
                if row.failed.is_some() { p.danger } else { p.minor },
            );
            let pri_hit = 100 + (i as i32) * 2;
            let loc_hit = pri_hit + 1;
            if !row.embedded {
                st.canvas.fill(
                    [246.0, y + 13.0, 58.0, 32.0],
                    16.0,
                    if st.hover == loc_hit { p.hover } else { p.muted },
                );
                st.canvas.text("定位", [246.0, y + 13.0, 58.0, 32.0], F_SUB_C, p.ink);
            }
            let lbl = if row.embedded {
                "弹出"
            } else if row.failed.is_some() {
                "重试"
            } else {
                "接入"
            };
            st.canvas.fill(
                [312.0, y + 13.0, 64.0, 32.0],
                16.0,
                if st.hover == pri_hit { p.hover } else { p.muted },
            );
            st.canvas.text(lbl, [312.0, y + 13.0, 64.0, 32.0], F_SUB_C, p.ink);
            st.canvas.fill([24.0, y + 59.0, cw - 48.0, 1.0], 0.0, p.divider);
        }
    }

    // 底部遮挡带防止列表文字溢出覆盖底部提示条与动作栏
    st.canvas.fill([1.0, 336.0, cw - 2.0, ch - 337.0], 0.0, p.paper);
    let extra = manage_extra(st.qq_classic_count);
    if st.qq_classic_count > 0 {
        st.canvas
            .draw_qq_classic_banner([24.0, 344.0, cw - 48.0, 52.0], st.qq_classic_count, p);
    }
    if st.hover == 2 {
        st.canvas.fill([18.0, 348.0 + extra, 96.0, 30.0], 14.0, p.hover);
    }
    st.canvas.text("刷新列表", [24.0, 348.0 + extra, 84.0, 30.0], F_MENU, p.accent);
    if st.hover == 3 {
        st.canvas.fill([296.0, 348.0 + extra, 84.0, 30.0], 14.0, p.hover);
    }
    st.canvas.text("添加账号", [304.0, 348.0 + extra, 72.0, 30.0], F_MENU, p.accent);

    let pending: usize = st.rows.iter().filter(|r| !r.embedded).count();
    st.canvas.fill(
        [154.0, 398.0 + extra, 90.0, 38.0],
        19.0,
        if st.hover == 4 { p.hover } else { p.muted },
    );
    st.canvas.text("返回设置", [154.0, 398.0 + extra, 90.0, 38.0], F_BTN, p.ink);
    let ok_label = if pending > 0 {
        format!("一键接入 ({pending})")
    } else {
        "完成".to_owned()
    };
    st.canvas.fill(
        [254.0, 398.0 + extra, 122.0, 38.0],
        19.0,
        if st.busy {
            p.muted
        } else if st.hover == 5 {
            p.indicator
        } else {
            p.accent
        },
    );
    st.canvas.text(
        &ok_label,
        [254.0, 398.0 + extra, 122.0, 38.0],
        F_BTN,
        if st.busy { p.minor } else { p.on_accent },
    );
    st.canvas.finish(w);
}

unsafe extern "system" fn manage_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut ManageState<'static>;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_manage(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_manage(w, wp as HDC, st);
            return 0;
        }
        ui::DIALOG_REFRESH => {
            let (rows, status, qq_classic_count) = (st.on_action)(ManageAction::Refresh);
            st.rows = rows;
            st.status = status;
            st.qq_classic_count = qq_classic_count;
            sync_dialog_size(w, 400, manage_height_dip(st.qq_classic_count));
            InvalidateRect(w, null(), 0);
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) as i16) as f32;
            let max_s = (st.rows.len() as f32 * 60.0 - 246.0).max(0.0);
            st.scroll = (st.scroll - delta * 0.35).clamp(0.0, max_s);
            InvalidateRect(w, null(), 0);
            return 0;
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let hit = manage_hit(
                st,
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            );
            if st.hover != hit {
                st.hover = hit;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            if st.busy {
                return 0;
            }
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let hit = manage_hit(
                st,
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            );
            match hit {
                1 => {
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                2 => {
                    let (rows, status, qq_classic_count) = (st.on_action)(ManageAction::Refresh);
                    st.rows = rows;
                    st.status = status;
                    st.qq_classic_count = qq_classic_count;
                    sync_dialog_size(w, 400, manage_height_dip(st.qq_classic_count));
                    InvalidateRect(w, null(), 0);
                }
                3 => {
                    st.next = Some(ManageAction::OpenAdd);
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                4 => {
                    st.next = Some(ManageAction::BackSettings);
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                5 => {
                    // 仅提交确认这一刻处于独立状态的候选窗口 ID，禁用重复提交
                    let ids: Vec<u64> = st
                        .rows
                        .iter()
                        .filter(|r| !r.embedded)
                        .map(|r| r.id)
                        .collect();
                    if ids.is_empty() {
                        st.done = true;
                        PostMessageW(w, WM_NULL, 0, 0);
                    } else {
                        st.busy = true;
                        InvalidateRect(w, null(), 0);
                        let (rows, status, qq_classic_count) =
                            (st.on_action)(ManageAction::AttachAll(ids));
                        st.busy = false;
                        st.rows = rows;
                        st.status = status;
                        st.qq_classic_count = qq_classic_count;
                        sync_dialog_size(w, 400, manage_height_dip(st.qq_classic_count));
                        InvalidateRect(w, null(), 0);
                    }
                }
                h if h >= 100 => {
                    let idx = ((h - 100) / 2) as usize;
                    let is_locate = (h - 100) % 2 == 1;
                    if let Some(row) = st.rows.get(idx) {
                        let act = if is_locate {
                            ManageAction::Locate(row.id)
                        } else if row.embedded {
                            ManageAction::Detach(row.id)
                        } else {
                            ManageAction::Attach(row.id)
                        };
                        let (rows, status, qq_classic_count) = (st.on_action)(act);
                        st.rows = rows;
                        st.status = status;
                        st.qq_classic_count = qq_classic_count;
                        sync_dialog_size(w, 400, manage_height_dip(st.qq_classic_count));
                        InvalidateRect(w, null(), 0);
                    }
                }
                _ => {}
            }
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub unsafe fn show_manage(
    host: HWND,
    dark: bool,
    rows: Vec<ManageRow>,
    status: String,
    qq_classic_count: usize,
    on_open: impl FnOnce(HWND),
    on_action: &mut dyn FnMut(ManageAction) -> (Vec<ManageRow>, String, usize),
) -> Option<ManageAction> {
    let Ok(canvas) = Canvas::new() else { return None };
    let module = GetModuleHandleW(null());
    let cls = w!("OneChat.Manage");
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(manage_proc),
        lpszClassName: cls,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForWindow(host).max(96) as i32;
    let (dw, dh) = (scale(400, dpi), scale(manage_height_dip(qq_classic_count), dpi));
    let mut hr = RECT::default();
    GetWindowRect(host, &mut hr);
    let (x, y) = clamp_to_monitor(
        (hr.left + hr.right - dw) / 2,
        (hr.top + hr.bottom - dh) / 2,
        dw,
        dh,
        POINT {
            x: (hr.left + hr.right) / 2,
            y: (hr.top + hr.bottom) / 2,
        },
    );
    let mut state = ManageState {
        dark,
        rows,
        status,
        qq_classic_count,
        scroll: 0.0,
        hover: 0,
        busy: false,
        done: false,
        next: None,
        canvas,
        on_action,
    };
    let dlg = CreateWindowExW(
        0,
        cls,
        w!("窗口管理"),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        dw,
        dh,
        host,
        null_mut(),
        module,
        null(),
    );
    if dlg.is_null() {
        return None;
    }
    on_open(dlg);
    SetWindowLongPtrW(dlg, GWLP_USERDATA, (&mut state as *mut ManageState<'_>) as isize);
    apply_rounded_window(dlg, dark, palette(dark));
    let scrim = ui::Scrim::create(host, dlg, dark);
    EnableWindow(host, 0);
    scrim.show();
    ShowWindow(dlg, SW_SHOW);
    SetForegroundWindow(dlg);
    SetFocus(dlg);
    let mut msg = MSG::default();
    while !state.done && IsWindow(dlg) != 0 && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    EnableWindow(host, 1);
    if IsWindow(dlg) != 0 {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        DestroyWindow(dlg);
    }
    drop(scrim);
    SetForegroundWindow(host);
    state.next
}

// =========================================================================
// 4. 400 DIP 添加账号与具体候选窗口选择弹窗
// =========================================================================
struct AddState<'a> {
    dark: bool,
    candidates: Vec<ManageRow>,
    qq_classic_count: usize,
    refresh_seq: u32,
    feedback: Option<(String, bool)>,
    hover: i32,
    done: bool,
    canvas: Canvas,
    on_action: &'a mut dyn FnMut(AddAction) -> (Vec<ManageRow>, usize, bool),
}

impl AddState<'_> {
    fn sync_feedback(&mut self) {
        if self.refresh_seq > 0 {
            self.feedback = Some(add_refresh_feedback(
                self.candidates.len(),
                self.qq_classic_count,
                self.refresh_seq,
            ));
        }
    }
}

const ADD_TIP_Y: f32 = 206.0;
const ADD_TIP_H: f32 = 28.0;
const ADD_BANNER_H: f32 = 52.0;

fn add_banner_h(qq_classic_count: usize) -> f32 {
    if qq_classic_count > 0 {
        ADD_BANNER_H
    } else {
        ADD_TIP_H
    }
}

fn add_section_y(qq_classic_count: usize) -> f32 {
    ADD_TIP_Y + add_banner_h(qq_classic_count) + 12.0
}

fn add_list_y(qq_classic_count: usize) -> f32 {
    add_section_y(qq_classic_count) + 26.0
}

fn add_status_y(qq_classic_count: usize) -> f32 {
    add_list_y(qq_classic_count) + 160.0
}

fn add_footer_y(qq_classic_count: usize) -> f32 {
    add_status_y(qq_classic_count) + 26.0
}

fn add_height_dip(qq_classic_count: usize) -> i32 {
    (add_footer_y(qq_classic_count) + 38.0 + 20.0) as i32
}

fn add_refresh_feedback(
    candidates: usize,
    qq_classic_count: usize,
    refresh_seq: u32,
) -> (String, bool) {
    let prefix = if refresh_seq > 1 {
        format!("已刷新({refresh_seq})")
    } else {
        "已刷新".to_owned()
    };
    if qq_classic_count > 0 {
        let msg = if candidates > 0 {
            format!("{prefix}：待接入 {candidates} 个，另有 {qq_classic_count} 个 QQ 经典模式")
        } else {
            format!("{prefix}：检测到 {qq_classic_count} 个 QQ 经典模式，请切换「效率模式」")
        };
        (msg, true)
    } else if candidates > 0 {
        (format!("{prefix}，发现 {candidates} 个待接入窗口"), false)
    } else {
        (format!("{prefix}，暂未发现可接入窗口"), false)
    }
}

// 1=close, 2=launch wechat, 3=launch qq, 4=refresh, 5=done, 100+i*2=attach, 100+i*2+1=locate
fn add_hit_raw(candidates_len: usize, qq_classic_count: usize, dx: f32, dy: f32) -> i32 {
    if (352.0..=384.0).contains(&dx) && (18.0..=50.0).contains(&dy) {
        return 1;
    }
    if (92.0..=196.0).contains(&dy) {
        if (24.0..=194.0).contains(&dx) {
            return 2;
        }
        if (206.0..=376.0).contains(&dx) {
            return 3;
        }
    }
    let list_y = add_list_y(qq_classic_count);
    for i in 0..candidates_len.min(3) {
        let y = list_y + i as f32 * 52.0;
        if dy >= y && dy < y + 52.0 {
            if (312.0..=376.0).contains(&dx) && (y + 10.0..=y + 42.0).contains(&dy) {
                return 100 + (i as i32) * 2;
            }
            if (246.0..=304.0).contains(&dx) && (y + 10.0..=y + 42.0).contains(&dy) {
                return 100 + (i as i32) * 2 + 1;
            }
        }
    }
    let footer_y = add_footer_y(qq_classic_count);
    if (footer_y..=footer_y + 38.0).contains(&dy) {
        if (24.0..=114.0).contains(&dx) {
            return 4;
        }
        if (292.0..=376.0).contains(&dx) {
            return 5;
        }
    }
    0
}

fn add_hit(st: &AddState<'_>, dx: f32, dy: f32) -> i32 {
    add_hit_raw(st.candidates.len(), st.qq_classic_count, dx, dy)
}

unsafe fn paint_add(w: HWND, dc: HDC, st: &mut AddState<'_>) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let s = 96.0 / dpi as f32;
    let (cw, ch) = (r.right as f32 * s, r.bottom as f32 * s);
    let p = palette(st.dark);
    st.canvas.clear(p.paper);
    if !p.dark || p.high_contrast {
        st.canvas
            .stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 18.0, 1.0, p.divider);
    }
    st.canvas.text("添加账号", [24.0, 20.0, 280.0, 28.0], F_HEAD, p.ink);
    if st.hover == 1 {
        st.canvas.fill([352.0, 18.0, 32.0, 32.0], 16.0, p.hover);
    }
    st.canvas.text("×", [352.0, 17.0, 32.0, 32.0], F_BTN, p.minor);
    st.canvas.text("启动应用，或从下方选择已发现的独立窗口接入。", [24.0, 56.0, cw - 48.0, 22.0], F_SUB, p.minor);

    for (hit, x, kind) in [(2, 24.0, Kind::WeChat), (3, 206.0, Kind::Qq)] {
        let box_ = [x, 92.0, 170.0, 104.0];
        st.canvas.fill(box_, 16.0, if st.hover == hit { p.hover } else { p.muted });
        st.canvas.draw_platform_badge(x + 67.0, 112.0, 36.0, kind);
        st.canvas.text(kind.label(), [x, 156.0, 170.0, 24.0], F_BTN, p.ink);
    }

    // 双层互斥提示：无经典模式时展示轻量常驻行，检出经典模式时同位展开为黄色引导横幅。
    if st.qq_classic_count > 0 {
        st.canvas.draw_qq_classic_banner(
            [24.0, ADD_TIP_Y, cw - 48.0, ADD_BANNER_H],
            st.qq_classic_count,
            p,
        );
    } else {
        st.canvas
            .draw_qq_efficiency_tip([24.0, ADD_TIP_Y, cw - 48.0, ADD_TIP_H], p);
    }

    let section_y = add_section_y(st.qq_classic_count);
    let list_y = add_list_y(st.qq_classic_count);
    let status_y = add_status_y(st.qq_classic_count);
    let footer_y = add_footer_y(st.qq_classic_count);

    st.canvas.text("已发现的独立窗口", [24.0, section_y, 240.0, 20.0], F_MENU, p.ink);
    if st.candidates.is_empty() {
        st.canvas.text(
            "暂无待接入窗口，登录后点下方「刷新发现」。",
            [24.0, list_y + 64.0, cw - 48.0, 24.0],
            F_SUB_C,
            p.minor,
        );
    } else {
        for (i, row) in st.candidates.iter().take(3).enumerate() {
            let y = list_y + i as f32 * 52.0;
            st.canvas.draw_platform_badge(24.0, y + 12.0, 26.0, row.kind);
            st.canvas.text(&row.name, [58.0, y + 6.0, 180.0, 22.0], F_ACC, p.ink);
            st.canvas.text(
                &format!("{} · PID {}", row.kind.label(), row.pid),
                [58.0, y + 28.0, 180.0, 18.0],
                F_SUB,
                p.minor,
            );
            let att = 100 + (i as i32) * 2;
            let loc = att + 1;
            st.canvas.fill([246.0, y + 10.0, 58.0, 30.0], 15.0, if st.hover == loc { p.hover } else { p.muted });
            st.canvas.text("定位", [246.0, y + 10.0, 58.0, 30.0], F_SUB_C, p.ink);
            st.canvas.fill([312.0, y + 10.0, 64.0, 30.0], 15.0, if st.hover == att { p.indicator } else { p.accent });
            st.canvas.text("接入", [312.0, y + 10.0, 64.0, 30.0], F_SUB_C, p.on_accent);
            st.canvas.fill([24.0, y + 51.0, cw - 48.0, 1.0], 0.0, p.divider);
        }
    }

    if let Some((msg, is_warn)) = &st.feedback {
        let fg = if *is_warn {
            ui::qq_classic_warn_fg(p)
        } else if !st.candidates.is_empty() {
            p.accent
        } else if p.high_contrast {
            p.ink
        } else {
            p.minor
        };
        st.canvas.text(msg, [24.0, status_y, cw - 48.0, 20.0], F_SUB, fg);
    }

    if st.hover == 4 {
        st.canvas.fill([18.0, footer_y, 96.0, 38.0], 19.0, p.hover);
    }
    st.canvas.text("刷新发现", [24.0, footer_y, 84.0, 38.0], F_MENU, p.accent);
    st.canvas.fill([292.0, footer_y, 84.0, 38.0], 19.0, if st.hover == 5 { p.hover } else { p.muted });
    st.canvas.text("完成", [292.0, footer_y, 84.0, 38.0], F_BTN, p.ink);
    st.canvas.finish(w);
}

unsafe extern "system" fn add_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut AddState<'static>;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_add(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_add(w, wp as HDC, st);
            return 0;
        }
        ui::DIALOG_REFRESH => {
            let (rows, qq_classic_count, _) = (st.on_action)(AddAction::Refresh);
            st.candidates = rows;
            st.qq_classic_count = qq_classic_count;
            st.sync_feedback();
            sync_dialog_size(w, 400, add_height_dip(st.qq_classic_count));
            InvalidateRect(w, null(), 0);
            return 0;
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let hit = add_hit(
                st,
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            );
            if st.hover != hit {
                st.hover = hit;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            match add_hit(
                st,
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            ) {
                1 | 5 => {
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                2 => {
                    let (rows, qq_classic_count, close) =
                        (st.on_action)(AddAction::Launch(Kind::WeChat));
                    st.candidates = rows;
                    st.qq_classic_count = qq_classic_count;
                    if close {
                        st.done = true;
                        PostMessageW(w, WM_NULL, 0, 0);
                    } else {
                        st.sync_feedback();
                        sync_dialog_size(w, 400, add_height_dip(st.qq_classic_count));
                        InvalidateRect(w, null(), 0);
                    }
                }
                3 => {
                    let (rows, qq_classic_count, close) =
                        (st.on_action)(AddAction::Launch(Kind::Qq));
                    st.candidates = rows;
                    st.qq_classic_count = qq_classic_count;
                    if close {
                        st.done = true;
                        PostMessageW(w, WM_NULL, 0, 0);
                    } else {
                        st.sync_feedback();
                        sync_dialog_size(w, 400, add_height_dip(st.qq_classic_count));
                        InvalidateRect(w, null(), 0);
                    }
                }
                4 => {
                    let (rows, qq_classic_count, _) = (st.on_action)(AddAction::Refresh);
                    st.candidates = rows;
                    st.qq_classic_count = qq_classic_count;
                    st.refresh_seq = st.refresh_seq.saturating_add(1);
                    st.sync_feedback();
                    sync_dialog_size(w, 400, add_height_dip(st.qq_classic_count));
                    InvalidateRect(w, null(), 0);
                }
                h if h >= 100 => {
                    let idx = ((h - 100) / 2) as usize;
                    let is_locate = (h - 100) % 2 == 1;
                    if let Some(row) = st.candidates.get(idx) {
                        let act = if is_locate {
                            AddAction::Locate(row.id)
                        } else {
                            AddAction::Attach(row.id)
                        };
                        let (rows, qq_classic_count, close) = (st.on_action)(act);
                        st.candidates = rows;
                        st.qq_classic_count = qq_classic_count;
                        if close {
                            st.done = true;
                            PostMessageW(w, WM_NULL, 0, 0);
                        } else {
                            st.sync_feedback();
                            sync_dialog_size(w, 400, add_height_dip(st.qq_classic_count));
                            InvalidateRect(w, null(), 0);
                        }
                    }
                }
                _ => {}
            }
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub unsafe fn show_add(
    host: HWND,
    dark: bool,
    candidates: Vec<ManageRow>,
    qq_classic_count: usize,
    on_open: impl FnOnce(HWND),
    on_action: &mut dyn FnMut(AddAction) -> (Vec<ManageRow>, usize, bool),
) {
    let Ok(canvas) = Canvas::new() else { return };
    let module = GetModuleHandleW(null());
    let cls = w!("OneChat.Add");
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(add_proc),
        lpszClassName: cls,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForWindow(host).max(96) as i32;
    let (dw, dh) = (scale(400, dpi), scale(add_height_dip(qq_classic_count), dpi));
    let mut hr = RECT::default();
    GetWindowRect(host, &mut hr);
    let (x, y) = clamp_to_monitor(
        (hr.left + hr.right - dw) / 2,
        (hr.top + hr.bottom - dh) / 2,
        dw,
        dh,
        POINT {
            x: (hr.left + hr.right) / 2,
            y: (hr.top + hr.bottom) / 2,
        },
    );
    let mut state = AddState {
        dark,
        candidates,
        qq_classic_count,
        refresh_seq: 0,
        feedback: None,
        hover: 0,
        done: false,
        canvas,
        on_action,
    };
    let dlg = CreateWindowExW(
        0,
        cls,
        w!("添加窗口"),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        dw,
        dh,
        host,
        null_mut(),
        module,
        null(),
    );
    if dlg.is_null() {
        return;
    }
    on_open(dlg);
    SetWindowLongPtrW(dlg, GWLP_USERDATA, (&mut state as *mut AddState<'_>) as isize);
    apply_rounded_window(dlg, dark, palette(dark));
    let scrim = ui::Scrim::create(host, dlg, dark);
    EnableWindow(host, 0);
    scrim.show();
    ShowWindow(dlg, SW_SHOW);
    SetForegroundWindow(dlg);
    SetFocus(dlg);
    let mut msg = MSG::default();
    while !state.done && IsWindow(dlg) != 0 && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    EnableWindow(host, 1);
    if IsWindow(dlg) != 0 {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        DestroyWindow(dlg);
    }
    drop(scrim);
    SetForegroundWindow(host);
}

// =========================================================================
// 5. 400 DIP 快捷键说明弹窗
// =========================================================================
struct ShortcutsState {
    dark: bool,
    hover: i32,
    back_to_settings: bool,
    done: bool,
    canvas: Canvas,
}

const SHORTCUTS_BUTTON_TOP: f32 = 457.0;
const SHORTCUTS_HEIGHT: i32 = SHORTCUTS_BUTTON_TOP as i32 + 58;

fn shortcuts_hit(dx: f32, dy: f32) -> i32 {
    if (352.0..=384.0).contains(&dx) && (18.0..=50.0).contains(&dy) {
        1
    } else if (188.0..=278.0).contains(&dx)
        && (SHORTCUTS_BUTTON_TOP..=SHORTCUTS_BUTTON_TOP + 38.0).contains(&dy)
    {
        2
    } else if (288.0..=376.0).contains(&dx)
        && (SHORTCUTS_BUTTON_TOP..=SHORTCUTS_BUTTON_TOP + 38.0).contains(&dy)
    {
        3
    } else {
        0
    }
}

unsafe fn paint_shortcuts(w: HWND, dc: HDC, st: &mut ShortcutsState) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let s = 96.0 / dpi as f32;
    let (cw, ch) = (r.right as f32 * s, r.bottom as f32 * s);
    let p = palette(st.dark);
    st.canvas.clear(p.paper);
    if !p.dark || p.high_contrast {
        st.canvas
            .stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 18.0, 1.0, p.divider);
    }
    st.canvas.text("快捷键", [24.0, 20.0, 260.0, 28.0], F_HEAD, p.ink);
    if st.hover == 1 {
        st.canvas.fill([352.0, 18.0, 32.0, 32.0], 16.0, p.hover);
    }
    st.canvas.text("×", [352.0, 17.0, 32.0, 32.0], F_BTN, p.minor);
    st.canvas.text(
        "侧栏操作需要侧栏焦点，数字切号也支持聊天区。",
        [24.0, 56.0, cw - 48.0, 20.0],
        F_SUB,
        p.minor,
    );

    let keys = [
        ("显示 / 隐藏 OneChat（全局）", "Alt + Shift + C"),
        ("快速切换第 1~9 个账号", "Ctrl + 1~9"),
        ("只看未读 / 显示全部", "Alt + U"),
        ("下一个未读", "Alt + ↓"),
        ("打开账号菜单", "Shift + F10"),
        ("修改备注与标识", "F2"),
        ("移动账号顺序", "Ctrl + ↑ / ↓"),
        ("刷新发现窗口", "F5"),
        ("关闭浮层 / 取消", "Esc"),
    ];
    for (i, (label, combo)) in keys.iter().enumerate() {
        let y = 90.0 + i as f32 * 39.0;
        st.canvas.text(label, [24.0, y, 220.0, 38.0], F_MENU, p.ink);
        let kw = (st.canvas.measure_text(combo, F_SUB) + 18.0).max(46.0);
        let kx = cw - 24.0 - kw;
        st.canvas.fill([kx, y + 7.0, kw, 24.0], 6.0, p.muted);
        st.canvas.stroke([kx, y + 7.0, kw, 24.0], 6.0, 1.0, p.divider);
        st.canvas.text(combo, [kx, y + 7.0, kw, 24.0], F_SUB_C, p.ink);
        st.canvas.fill([24.0, y + 38.0, cw - 48.0, 1.0], 0.0, p.divider);
    }

    st.canvas.fill(
        [188.0, SHORTCUTS_BUTTON_TOP, 90.0, 38.0],
        19.0,
        if st.hover == 2 { p.hover } else { p.muted },
    );
    st.canvas.text(
        "返回设置",
        [188.0, SHORTCUTS_BUTTON_TOP, 90.0, 38.0],
        F_BTN,
        p.ink,
    );
    st.canvas.fill(
        [288.0, SHORTCUTS_BUTTON_TOP, 88.0, 38.0],
        19.0,
        if st.hover == 3 { p.indicator } else { p.accent },
    );
    st.canvas.text(
        "完成",
        [288.0, SHORTCUTS_BUTTON_TOP, 88.0, 38.0],
        F_BTN,
        p.on_accent,
    );
    st.canvas.finish(w);
}

unsafe extern "system" fn shortcuts_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut ShortcutsState;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_shortcuts(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_shortcuts(w, wp as HDC, st);
            return 0;
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let hit = shortcuts_hit(
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            );
            if st.hover != hit {
                st.hover = hit;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            match shortcuts_hit(
                (lp & 0xffff) as i16 as f32 * 96.0 / dpi,
                ((lp >> 16) as i16 as f32) * 96.0 / dpi,
            ) {
                1 | 3 => {
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                2 => {
                    st.back_to_settings = true;
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                _ => {}
            }
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub unsafe fn show_shortcuts(host: HWND, dark: bool) -> bool {
    let Ok(canvas) = Canvas::new() else { return false };
    let module = GetModuleHandleW(null());
    let cls = w!("OneChat.Shortcuts");
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(shortcuts_proc),
        lpszClassName: cls,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForWindow(host).max(96) as i32;
    let (dw, dh) = (scale(400, dpi), scale(SHORTCUTS_HEIGHT, dpi));
    let mut hr = RECT::default();
    GetWindowRect(host, &mut hr);
    let (x, y) = clamp_to_monitor(
        (hr.left + hr.right - dw) / 2,
        (hr.top + hr.bottom - dh) / 2,
        dw,
        dh,
        POINT {
            x: (hr.left + hr.right) / 2,
            y: (hr.top + hr.bottom) / 2,
        },
    );
    let mut state = ShortcutsState {
        dark,
        hover: 0,
        back_to_settings: false,
        done: false,
        canvas,
    };
    let dlg = CreateWindowExW(
        0,
        cls,
        w!("快捷键"),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        dw,
        dh,
        host,
        null_mut(),
        module,
        null(),
    );
    if dlg.is_null() {
        return false;
    }
    SetWindowLongPtrW(dlg, GWLP_USERDATA, (&mut state as *mut ShortcutsState) as isize);
    apply_rounded_window(dlg, dark, palette(dark));
    let scrim = ui::Scrim::create(host, dlg, dark);
    EnableWindow(host, 0);
    scrim.show();
    ShowWindow(dlg, SW_SHOW);
    SetForegroundWindow(dlg);
    SetFocus(dlg);
    let mut msg = MSG::default();
    while !state.done && IsWindow(dlg) != 0 && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    EnableWindow(host, 1);
    if IsWindow(dlg) != 0 {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        DestroyWindow(dlg);
    }
    drop(scrim);
    SetForegroundWindow(host);
    state.back_to_settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_dialog_layout_and_hit_coordinates() {
        assert_eq!(add_height_dip(0), 516);
        assert_eq!(add_height_dip(1), 540);
        assert_eq!(add_height_dip(3), 540);
        assert_eq!(add_footer_y(0), 458.0);
        assert_eq!(add_footer_y(1), 482.0);

        // 公共上部按钮
        assert_eq!(add_hit_raw(0, 0, 368.0, 34.0), 1);
        assert_eq!(add_hit_raw(0, 0, 100.0, 140.0), 2);
        assert_eq!(add_hit_raw(0, 0, 290.0, 140.0), 3);

        // qq_classic_count == 0：候选列表与底栏命中
        let y0 = add_list_y(0);
        assert_eq!(add_hit_raw(3, 0, 340.0, y0 + 20.0), 100);
        assert_eq!(add_hit_raw(3, 0, 270.0, y0 + 20.0), 101);
        assert_eq!(add_hit_raw(3, 0, 340.0, y0 + 52.0 * 2.0 + 20.0), 104);
        assert_eq!(add_hit_raw(3, 0, 60.0, add_footer_y(0) + 18.0), 4);
        assert_eq!(add_hit_raw(3, 0, 330.0, add_footer_y(0) + 18.0), 5);
        // 状态行区域不误触底栏按钮
        assert_eq!(add_hit_raw(3, 0, 60.0, add_status_y(0) + 10.0), 0);

        // qq_classic_count > 0：横幅展开后下移 24 DIP，旧底栏坐标不再命中
        let y1 = add_list_y(1);
        assert_eq!(y1 - y0, 24.0);
        assert_eq!(add_hit_raw(2, 1, 340.0, y1 + 20.0), 100);
        assert_eq!(add_hit_raw(2, 1, 270.0, y1 + 52.0 + 20.0), 103);
        assert_eq!(add_hit_raw(2, 1, 60.0, add_footer_y(1) + 18.0), 4);
        assert_eq!(add_hit_raw(2, 1, 330.0, add_footer_y(1) + 18.0), 5);
        assert_eq!(add_hit_raw(2, 1, 60.0, add_footer_y(0) + 10.0), 0);
    }

    #[test]
    fn add_and_manage_feedback_texts_fit_dialog_width() {
        let (none1, warn0) = add_refresh_feedback(0, 0, 1);
        let (none2, _) = add_refresh_feedback(0, 0, 2);
        assert!(!warn0);
        assert_ne!(none1, none2, "repeated refresh must visibly update feedback");

        let (found1, warn_found) = add_refresh_feedback(3, 0, 1);
        assert!(!warn_found);
        assert!(found1.contains("3"));

        let (classic_only, warn_c1) = add_refresh_feedback(0, 2, 1);
        assert!(warn_c1);
        assert!(classic_only.contains("2") && classic_only.contains("效率模式"));

        let (classic_both, warn_c2) = add_refresh_feedback(3, 2, 2);
        assert!(warn_c2);
        assert!(classic_both.contains("3") && classic_both.contains("2"));

        unsafe {
            let canvas = Canvas::new().expect("Canvas::new");
            let cases = [
                add_refresh_feedback(0, 0, 1).0,
                add_refresh_feedback(0, 0, 99).0,
                add_refresh_feedback(99, 0, 99).0,
                add_refresh_feedback(0, 99, 1).0,
                add_refresh_feedback(0, 99, 99).0,
                add_refresh_feedback(99, 99, 1).0,
                add_refresh_feedback(99, 99, 99).0,
                manage_refresh_status(99, 0),
                manage_refresh_status(99, 99),
            ];
            // 400 DIP 弹窗内左右各 24 DIP 边距 -> 文本区宽 352 DIP
            for text in cases {
                let w = canvas.measure_text(&text, F_SUB);
                assert!(
                    w <= 352.0,
                    "dialog status text too wide for 400 DIP dialog ({w} > 352): {text}"
                );
            }
        }
    }
}

#[test]
fn settings_layout_adds_a_repair_row_without_overlapping_actions() {
    let mut snap = SettingsSnap {
        theme: desktop::SYSTEM,
        dark: false,
        autostart: false,
        autostart_issue: None,
        boss_key_enabled: true,
        boss_key_conflict: false,
        auto_attach: true,
        auto_check_update: false,
        hide_client_tray: true,
        current_version: String::new(),
        update: updater::UpdateView::Idle,
        status: None,
    };
    assert_eq!(SETTINGS_WIDTH, 432);
    assert_eq!(settings_layout(false).height, 622);
    assert_eq!(settings_hit(&snap, 380.0, 384.0), 25);
    assert_eq!(settings_hit(&snap, 370.0, 430.0), 40);
    assert_eq!(settings_hit(&snap, 380.0, 575.0), 2);

    snap.autostart_issue = Some(desktop::AutostartIssue::Both);
    let layout = settings_layout(true);
    assert_eq!(layout.height, 658);
    assert_eq!(settings_hit(&snap, 380.0, 575.0), 26);
    assert_eq!(settings_hit(&snap, 380.0, 593.0), 0);
    assert_eq!(settings_hit(&snap, 380.0, layout.footer_top + 10.0), 2);
}

#[test]
fn shortcuts_buttons_follow_new_rows() {
    assert_eq!(shortcuts_hit(230.0, 398.0), 0);
    assert_eq!(shortcuts_hit(230.0, SHORTCUTS_BUTTON_TOP + 10.0), 2);
    assert_eq!(shortcuts_hit(330.0, SHORTCUTS_BUTTON_TOP + 10.0), 3);
}
