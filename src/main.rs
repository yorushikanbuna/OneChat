#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount64},
        UI::{
            Accessibility::*,
            Controls::WM_MOUSELEAVE,
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::{NIM_DELETE, NIM_MODIFY},
            WindowsAndMessaging::*,
        },
    },
};

mod app;
mod badge;
mod client;
mod desktop;
mod dialogs;
mod emergency;
mod notify;
mod ui;

use app::{winproc, App, APP, RENDER};
use client::{Client, Kind};
use desktop::Settings;

const CLASS: *const u16 = w!("OneChat.Host");
const CLIENT_EVENT: u32 = WM_APP + 5;
const RESIZE: u32 = WM_APP + 6;
const ESC_BLOCKED: u32 = WM_APP + 38;
const QUICK_SWITCH_ACCOUNT: u32 = WM_APP + 40;
const SCAN_TIMER: usize = 1;

pub(crate) static LAST_FG_WAS_DOCK_PAIR: AtomicBool = AtomicBool::new(false);
static LAST_KEYBOARD_INPUT_TIME: AtomicU32 = AtomicU32::new(0);
static ESC_SWALLOWED: AtomicBool = AtomicBool::new(false);
static QUICK_SWITCH_PRESSED: AtomicU32 = AtomicU32::new(0);
static QUICK_SWITCH_SWALLOWED: AtomicU32 = AtomicU32::new(0);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[allow(clippy::too_many_arguments)]
fn should_intercept_esc(
    vk: u32,
    is_keydown: bool,
    injected: bool,
    mod_down: bool,
    fg_is_host: bool,
    modal_open: bool,
    keyboard_focus: bool,
    active_embedded_visible: bool,
    client_has_popup_or_menu: bool,
) -> bool {
    vk == VK_ESCAPE as u32
        && is_keydown
        && !injected
        && !mod_down
        && fg_is_host
        && !modal_open
        && !keyboard_focus
        && active_embedded_visible
        && !client_has_popup_or_menu
}

unsafe fn client_has_active_popup_or_menu(client_hwnd: HWND, client_pid: u32) -> bool {
    let tid = GetWindowThreadProcessId(client_hwnd, null_mut());
    if tid != 0 {
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut gui) != 0
            && ((gui.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE)) != 0
                || !gui.hwndCapture.is_null())
        {
            return true;
        }
    }
    struct Probe {
        main_hwnd: HWND,
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn visit(w: HWND, lp: LPARAM) -> i32 {
        let p = &mut *(lp as *mut Probe);
        if w == p.main_hwnd || IsWindowVisible(w) == 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        if pid != p.pid {
            return 1;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32);
        if n > 0 {
            let cls = String::from_utf16_lossy(&class[..n as usize]);
            if matches!(cls.as_str(), "TitleBarWindow" | "PerryShadowWnd") {
                return 1;
            }
        }
        let style = GetWindowLongW(w, GWL_STYLE) as u32;
        let has_owner = !GetWindow(w, GW_OWNER).is_null();
        if !has_owner && (style & WS_POPUP) == 0 {
            return 1;
        }
        let mut r = RECT::default();
        if GetWindowRect(w, &mut r) != 0 && r.right > r.left && r.bottom > r.top {
            p.found = true;
            return 0;
        }
        1
    }
    let mut probe = Probe {
        main_hwnd: client_hwnd,
        pid: client_pid,
        found: false,
    };
    EnumWindows(Some(visit), &mut probe as *mut Probe as isize);
    probe.found
}

fn quick_switch_index(vk: u32, ctrl: bool, other_mod: bool) -> Option<usize> {
    (ctrl && !other_mod && (u32::from(b'1')..=u32::from(b'9')).contains(&vk))
        .then(|| (vk - u32::from(b'1')) as usize)
}

#[allow(clippy::too_many_arguments)]
fn should_intercept_quick_switch(
    vk: u32,
    ctrl: bool,
    other_mod: bool,
    injected: bool,
    fg_is_host: bool,
    modal_open: bool,
    active_embedded_visible: bool,
    visible_count: usize,
) -> Option<usize> {
    if injected || !fg_is_host || modal_open || !active_embedded_visible {
        return None;
    }
    quick_switch_index(vk, ctrl, other_mod).filter(|&idx| idx < visible_count)
}

unsafe extern "system" fn keyboard_guard_hook(code: i32, wp: usize, lp: isize) -> isize {
    if code < 0 {
        return CallNextHookEx(null_mut(), code, wp, lp);
    }
    let kb = &*(lp as *const KBDLLHOOKSTRUCT);
    LAST_KEYBOARD_INPUT_TIME.store(kb.time, Ordering::Relaxed);
    let esc = kb.vkCode == u32::from(VK_ESCAPE);
    let digit = (u32::from(b'1')..=u32::from(b'9')).contains(&kb.vkCode);
    let injected = kb.flags & LLKHF_INJECTED != 0;
    if injected || (!esc && !digit) {
        return CallNextHookEx(null_mut(), code, wp, lp);
    }
    let bit = if digit {
        1 << (kb.vkCode - u32::from(b'1'))
    } else {
        0
    };
    let msg = wp as u32;
    if matches!(msg, WM_KEYUP | WM_SYSKEYUP) {
        let swallowed = if esc {
            ESC_SWALLOWED.swap(false, Ordering::SeqCst)
        } else {
            QUICK_SWITCH_PRESSED.fetch_and(!bit, Ordering::Relaxed);
            QUICK_SWITCH_SWALLOWED.fetch_and(!bit, Ordering::Relaxed) & bit != 0
        };
        if swallowed {
            return 1;
        }
        return CallNextHookEx(null_mut(), code, wp, lp);
    }
    if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) {
        if digit && QUICK_SWITCH_PRESSED.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
            return if QUICK_SWITCH_SWALLOWED.load(Ordering::Relaxed) & bit != 0 {
                1
            } else {
                CallNextHookEx(null_mut(), code, wp, lp)
            };
        }
        let ctrl = GetAsyncKeyState(VK_CONTROL as i32) < 0;
        let other_mod = GetAsyncKeyState(VK_MENU as i32) < 0
            || GetAsyncKeyState(VK_SHIFT as i32) < 0
            || GetAsyncKeyState(VK_LWIN as i32) < 0
            || GetAsyncKeyState(VK_RWIN as i32) < 0;
        if digit && (!ctrl || other_mod) {
            return CallNextHookEx(null_mut(), code, wp, lp);
        }
        let action = APP.with(|cell| {
            let state = cell.try_borrow().ok()?;
            let app = state.as_ref()?;
            let fg = GetForegroundWindow();
            let fg_is_onechat = fg == app.host || app.is_active_native_dock_window(fg);
            if !fg_is_onechat || app.modal_open {
                return None;
            }
            let active_client = app.current().filter(|c| {
                c.is_docked()
                    && c.valid()
                    && !c.parked()
                    && IsWindowVisible(app.host) != 0
                    && IsIconic(app.host) == 0
                    && IsWindowVisible(c.hwnd) != 0
            });
            if digit {
                let idx = should_intercept_quick_switch(
                    kb.vkCode,
                    ctrl,
                    other_mod,
                    injected,
                    fg_is_onechat,
                    app.modal_open,
                    active_client.is_some(),
                    app.visible_indices().len(),
                )?;
                return Some((app.host, QUICK_SWITCH_ACCOUNT, idx));
            }
            let c = active_client?;
            if c.kind == Kind::WeCom {
                return None;
            }
            if !should_intercept_esc(
                kb.vkCode,
                true,
                injected,
                ctrl || other_mod,
                fg_is_onechat,
                app.modal_open,
                app.keyboard_focus,
                true,
                false,
            ) {
                return None;
            }
            if client_has_active_popup_or_menu(c.hwnd, c.pid) {
                return None;
            }
            Some((app.host, ESC_BLOCKED, 0))
        });
        if let Some((host, message, param)) = action {
            if PostMessageW(host, message, param, 0) != 0 {
                if esc {
                    ESC_SWALLOWED.store(true, Ordering::SeqCst);
                } else {
                    QUICK_SWITCH_SWALLOWED.fetch_or(bit, Ordering::Relaxed);
                }
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

unsafe fn primary_mouse_down() -> bool {
    let btn = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
        VK_RBUTTON
    } else {
        VK_LBUTTON
    };
    GetAsyncKeyState(btn as i32) < 0
}

unsafe fn alert(w: HWND, s: &str) {
    MessageBoxW(w, wide(s).as_ptr(), w!("OneChat"), MB_ICONWARNING);
}

fn is_taskbar_class(class: &str) -> bool {
    matches!(class, "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

unsafe fn taskbar_window_class(w: HWND) -> String {
    let mut name = [0u16; 64];
    let len = GetClassNameW(w, name.as_mut_ptr(), name.len() as i32);
    String::from_utf16_lossy(&name[..len as usize])
}

unsafe fn is_cursor_on_taskbar_buttons() -> bool {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt) == 0 {
        return false;
    }
    let root = GetAncestor(WindowFromPoint(pt), GA_ROOT);
    if !is_taskbar_class(&taskbar_window_class(root)) {
        return false;
    }
    let tray = FindWindowExW(root, null_mut(), w!("TrayNotifyWnd"), null());
    let mut tray_rect = RECT::default();
    tray.is_null() || (GetWindowRect(tray, &mut tray_rect) != 0 && PtInRect(&tray_rect, pt) == 0)
}

unsafe fn last_input_was_keyboard() -> bool {
    // Alt+Tab 也会产生 WA_ACTIVE，此时鼠标可能还停在任务栏上。
    let mut input = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    GetLastInputInfo(&mut input) != 0
        && input.dwTime == LAST_KEYBOARD_INPUT_TIME.load(Ordering::Relaxed)
}

fn is_transient_taskbar_popup_class(class: &str) -> bool {
    is_taskbar_class(class)
        || matches!(
            class,
            "TaskListThumbnailWnd"
                | "NotifyIconOverflowWindow"
                | "TopLevelWindowForOverflowXamlIsland"
                | "Xaml_WindowedPopupClass"
        )
}

#[test]
fn foreground_tracking_ignores_transient_taskbar_popups() {
    for class in [
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "TaskListThumbnailWnd",
        "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland",
        "Xaml_WindowedPopupClass",
    ] {
        assert!(is_transient_taskbar_popup_class(class), "{class}");
    }
    assert!(!is_transient_taskbar_popup_class("OneChat.Host"));
}

unsafe extern "system" fn client_win_event(
    _: HWINEVENTHOOK,
    event: u32,
    w: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if w.is_null() {
        return;
    }
    if matches!(
        event,
        EVENT_OBJECT_NAMECHANGE
            | EVENT_OBJECT_HIDE
            | EVENT_OBJECT_SHOW
            | EVENT_SYSTEM_MINIMIZESTART
            | EVENT_SYSTEM_MOVESIZESTART
            | EVENT_OBJECT_LOCATIONCHANGE
    ) && (object != OBJID_WINDOW || child != 0)
    {
        return;
    }
    APP.with(|cell| {
        let Ok(state) = cell.try_borrow() else { return };
        let Some(app) = state.as_ref() else { return };
        let w = if event == EVENT_OBJECT_FOCUS {
            GetAncestor(w, GA_ROOT)
        } else {
            w
        };
        if event == EVENT_SYSTEM_FOREGROUND {
            let class = taskbar_window_class(GetAncestor(w, GA_ROOT));
            if !is_transient_taskbar_popup_class(&class) {
                LAST_FG_WAS_DOCK_PAIR.store(
                    IsWindowVisible(app.host) != 0
                        && IsIconic(app.host) == 0
                        && app.is_active_native_dock_window(w),
                    Ordering::Relaxed,
                );
            }
        }
        if !app.has_native_dock_window(w) {
            return;
        }
        if event == EVENT_OBJECT_LOCATIONCHANGE
            && !(app.is_pending_park_others_for(w)
                || (app.is_active_unparked_dock_main(w)
                    && (primary_mouse_down() || IsZoomed(w) != 0)))
        {
            return;
        }
        PostMessageW(app.host, CLIENT_EVENT, event as _, w as _);
    });
}

unsafe fn initial_bounds(settings: &Settings, dpi: i32) -> (i32, i32, i32, i32) {
    let min_w = ui::scale(ui::min_host_width(), dpi);
    let min_h = ui::scale(ui::MIN_HOST_H, dpi);
    if let Some([l, t, r, b]) = settings.window {
        let saved = RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        };
        let mon = MonitorFromRect(&saved, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut info) != 0 {
            let work = info.rcWork;
            let max_w = (work.right - work.left).max(min_w);
            let max_h = (work.bottom - work.top).max(min_h);
            let width = (r - l).clamp(min_w, max_w);
            let height = (b - t).clamp(min_h, max_h);
            let x = l.clamp(work.left, (work.right - width).max(work.left));
            let y = t.clamp(work.top, (work.bottom - height).max(work.top));
            return (x, y, width, height);
        }
    }
    let mut area = RECT::default();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
    let width = ui::scale(1160, dpi).min(area.right - area.left);
    let height = ui::scale(770, dpi).min(area.bottom - area.top);
    (
        (area.left + area.right - width) / 2,
        (area.top + area.bottom - height) / 2,
        width,
        height,
    )
}

struct InstanceMutex(HANDLE);

impl Drop for InstanceMutex {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

unsafe fn run() {
    let startup = std::env::args_os().skip(1).any(|arg| arg == "--startup");
    let handle = windows_sys::Win32::System::Threading::CreateMutexW(
        null(),
        0,
        w!("Local\\OneChat.SingleInstance"),
    );
    let error = GetLastError();
    if handle.is_null() {
        alert(
            null_mut(),
            &format!("无法确认 OneChat 的运行状态（Windows 错误 {error}）。"),
        );
        return;
    }
    let _instance = InstanceMutex(handle);
    if error == ERROR_ALREADY_EXISTS {
        let start = Instant::now();
        loop {
            let existing = FindWindowW(CLASS, null());
            if !existing.is_null() {
                PostMessageW(existing, WM_COMMAND, desktop::OPEN, 0);
                break;
            }
            let remaining = Duration::from_millis(500).saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(20)));
        }
        return;
    }
    emergency::install_handlers();
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let _ = windows::Win32::System::Com::CoInitializeEx(
        None,
        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
    );
    let Ok(mut canvas) = ui::Canvas::new() else {
        alert(null_mut(), "Direct2D 初始化失败。");
        return;
    };
    let settings = Settings::load().unwrap_or_else(|e| {
        alert(
            null_mut(),
            &format!("无法加载配置，暂时使用默认设置。\n{e}"),
        );
        Settings::default()
    });
    let module = GetModuleHandleW(null());
    let wc = WNDCLASSW {
        style: CS_DBLCLKS,
        hInstance: module,
        lpfnWndProc: Some(winproc),
        lpszClassName: CLASS,
        hIcon: LoadIconW(module, 101 as _),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForSystem() as i32;
    let (x, y, width, height) = initial_bounds(&settings, dpi);
    let previous = SetThreadDpiHostingBehavior(DPI_HOSTING_BEHAVIOR_MIXED);
    let host = CreateWindowExW(
        0,
        CLASS,
        w!("OneChat"),
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        x,
        y,
        width,
        height,
        null_mut(),
        null_mut(),
        module,
        null(),
    );
    if previous != DPI_HOSTING_BEHAVIOR_INVALID {
        SetThreadDpiHostingBehavior(previous);
    }
    if host.is_null() {
        alert(null_mut(), "窗口创建失败。");
        return;
    }
    // 宿主外壳自身不绑定输入法上下文（IMM32 + TSF），防止切换焦点时候选框漂移到 (0, 0)。
    client::disable_window_ime_tsf(host);
    // 立即触发布局与非客户区框架重算，使无标题栏 WM_NCCALCSIZE 生效。
    SetWindowPos(
        host,
        null_mut(),
        0,
        0,
        0,
        0,
        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
    canvas.enable_dcomp_for_host(host);
    let maximized = settings.maximized;
    let mut app = App::new(host, canvas, settings, startup);
    let hidden = startup && app.tray;
    app.scan();
    app.layout();
    app.sync_boss_key();
    app.sync_badge_timer(!hidden, false, false);
    APP.with(|cell| *cell.borrow_mut() = Some(app));
    let hooks = [
        EVENT_OBJECT_FOCUS,
        EVENT_SYSTEM_FOREGROUND,
        EVENT_SYSTEM_MINIMIZEEND,
        EVENT_SYSTEM_MINIMIZESTART,
        EVENT_SYSTEM_MOVESIZESTART,
        EVENT_SYSTEM_MOVESIZEEND,
        EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_OBJECT_NAMECHANGE,
        EVENT_OBJECT_HIDE,
        EVENT_OBJECT_SHOW,
    ]
    .map(|event| {
        SetWinEventHook(
            event,
            event,
            null_mut(),
            Some(client_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    });
    SetTimer(host, SCAN_TIMER, 1800, None);
    if !hidden {
        ShowWindow(host, if maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
        SetFocus(host);
        APP.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                if let Some(app) = s.as_mut() {
                    if app.settings.auto_attach_enabled() {
                        let ids: Vec<u64> = app
                            .clients
                            .iter()
                            .filter(|c| !c.is_docked())
                            .map(|c| c.id)
                            .collect();
                        if !ids.is_empty() {
                            app.dock_ids(&ids);
                        }
                    }
                }
            }
        });
    }
    let keyboard_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_guard_hook), null_mut(), 0);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if !keyboard_hook.is_null() {
        UnhookWindowsHookEx(keyboard_hook);
    }
    for hook in hooks {
        if !hook.is_null() {
            UnhookWinEvent(hook);
        }
    }
    APP.with(|cell| cell.take());
    RENDER.with(|cell| cell.take());
    emergency::emergency_restore_once();
}

fn main() {
    unsafe {
        run();
    }
}

#[test]
fn esc_guard_decision_rules() {
    let esc = VK_ESCAPE as u32;
    assert!(should_intercept_esc(
        esc, true, false, false, true, false, false, true, false
    ));
    assert!(!should_intercept_esc(
        VK_RETURN as u32, true, false, false, true, false, false, true, false
    ));
    assert!(!should_intercept_esc(
        esc, false, false, false, true, false, false, true, false
    ));
    assert!(!should_intercept_esc(
        esc, true, true, false, true, false, false, true, false
    ));
    assert!(!should_intercept_esc(
        esc, true, false, true, true, false, false, true, false
    ));
    assert!(!should_intercept_esc(
        esc, true, false, false, false, false, false, true, false
    ));
    assert!(!should_intercept_esc(
        esc, true, false, false, true, true, false, true, false
    ));
    assert!(!should_intercept_esc(
        esc, true, false, false, true, false, true, true, false
    ));
    assert!(!should_intercept_esc(
        esc, true, false, false, true, false, false, false, false
    ));
    assert!(!should_intercept_esc(
        esc, true, false, false, true, false, false, true, true
    ));
}

#[test]
fn quick_switch_hook_only_captures_visible_account_shortcuts() {
    let pick = |vk, ctrl, mods, injected, host, modal, embedded, count| {
        should_intercept_quick_switch(vk, ctrl, mods, injected, host, modal, embedded, count)
    };
    let vk = u32::from(b'3');
    assert_eq!(pick(vk, true, false, false, true, false, true, 3), Some(2));
    assert_eq!(
        pick(u32::from(b'9'), true, false, false, true, false, true, 9),
        Some(8)
    );
    assert_eq!(pick(vk, true, false, false, true, false, true, 2), None);
    assert_eq!(pick(vk, false, false, false, true, false, true, 3), None);
    assert_eq!(pick(vk, true, true, false, true, false, true, 3), None);
    assert_eq!(pick(vk, true, false, true, true, false, true, 3), None);
    assert_eq!(pick(vk, true, false, false, false, false, true, 3), None);
    assert_eq!(pick(vk, true, false, false, true, true, true, 3), None);
    assert_eq!(pick(vk, true, false, false, true, false, false, 3), None);
    assert_eq!(
        pick(u32::from(b'0'), true, false, false, true, false, true, 9),
        None
    );
}
