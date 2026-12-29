use crate::notify::{set_tray_icon_hidden, write_qq_notification, QqNotifPrev, TrayIconTarget};
use std::mem;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED},
    System::Diagnostics::Debug::{
        SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    },
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Copy)]
struct NativeDockedWindow {
    hwnd: usize,
    pid: u32,
    is_qq: bool,
    hidden_by_onechat: bool,
    disable_transitions: bool,
    exstyle: u32,
    placement: WINDOWPLACEMENT,
}

#[derive(Default)]
struct EmergencyState {
    tray: Vec<TrayIconTarget>,
    native_docks: Vec<NativeDockedWindow>,
    qq_notif_restore: Option<QqNotifPrev>,
}

struct EmergencyRecovery {
    state: Mutex<EmergencyState>,
    started: AtomicBool,
}

impl EmergencyRecovery {
    const fn new() -> Self {
        Self {
            state: Mutex::new(EmergencyState {
                tray: Vec::new(),
                native_docks: Vec::new(),
                qq_notif_restore: None,
            }),
            started: AtomicBool::new(false),
        }
    }

    fn update<T>(&self, update: impl FnOnce(&mut EmergencyState) -> T) -> T {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        update(&mut state)
    }

    fn take_once(&self) -> Option<EmergencyState> {
        // 崩溃线程可能正持有此锁，崩溃处理程序不得等待。
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        if self.started.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(mem::take(&mut *state))
    }
}

static EMERGENCY: EmergencyRecovery = EmergencyRecovery::new();

pub(crate) fn record_tray(target: TrayIconTarget) -> bool {
    EMERGENCY.update(|state| {
        if state.tray.contains(&target) {
            return false;
        }
        state.tray.push(target);
        true
    })
}

pub(crate) fn forget_tray(target: TrayIconTarget) {
    EMERGENCY.update(|state| state.tray.retain(|&entry| entry != target));
}

pub(crate) fn record_native_dock(
    hwnd: HWND,
    pid: u32,
    is_qq: bool,
    disable_transitions: bool,
    exstyle: u32,
    placement: WINDOWPLACEMENT,
) {
    EMERGENCY.update(|state| {
        let hwnd = hwnd as usize;
        state.native_docks.retain(|entry| entry.hwnd != hwnd);
        state.native_docks.push(NativeDockedWindow {
            hwnd,
            pid,
            is_qq,
            hidden_by_onechat: false,
            disable_transitions,
            exstyle,
            placement,
        });
    });
}

pub(crate) fn set_native_dock_hidden_by_onechat(hwnd: HWND, hidden_by_onechat: bool) {
    EMERGENCY.update(|state| {
        if let Some(entry) = state
            .native_docks
            .iter_mut()
            .find(|entry| entry.hwnd == hwnd as usize)
        {
            entry.hidden_by_onechat = hidden_by_onechat;
        }
    });
}

pub(crate) fn forget_native_dock(hwnd: HWND) {
    EMERGENCY.update(|state| state.native_docks.retain(|entry| entry.hwnd != hwnd as usize));
}

pub(crate) fn record_qq_notif_restore(prev: QqNotifPrev) {
    EMERGENCY.update(|state| state.qq_notif_restore = Some(prev));
}

pub(crate) fn forget_qq_notif_restore() {
    EMERGENCY.update(|state| state.qq_notif_restore = None);
}

pub(crate) unsafe fn emergency_restore_once() {
    let Some(state) = EMERGENCY.take_once() else {
        return;
    };
    if let Some(prev) = state.qq_notif_restore {
        let _ = write_qq_notification(prev);
    }
    for target in state.tray {
        set_tray_icon_hidden(target, false);
    }
    for dock in state.native_docks {
        let w = dock.hwnd as HWND;
        let mut pid = 0;
        if GetWindowThreadProcessId(w, &mut pid) == 0 || pid != dock.pid {
            continue;
        }
        if dock.disable_transitions {
            let disabled = 0i32;
            DwmSetWindowAttribute(
                w,
                DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                (&disabled as *const i32).cast(),
                4,
            );
        }
        if GetWindowLongW(w, GWL_EXSTYLE) as u32 != dock.exstyle {
            SetWindowLongW(w, GWL_EXSTYLE, dock.exstyle as i32);
        }
        let mut placement = dock.placement;
        placement.flags |= WPF_ASYNCWINDOWPLACEMENT;
        let mut wr = RECT::default();
        let offscreen = GetWindowRect(w, &mut wr) != 0
            && wr.right <= GetSystemMetrics(SM_XVIRTUALSCREEN);
        if offscreen {
            let r = placement.rcNormalPosition;
            if r.right - r.left >= 100 && r.bottom - r.top >= 100 {
                SetWindowPos(
                    w,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
            }
        }
        let qq_self_hidden = dock.is_qq && IsWindowVisible(w) == 0 && !dock.hidden_by_onechat;
        if qq_self_hidden {
            placement.showCmd = SW_HIDE as u32;
        }
        SetWindowPlacement(w, &placement);
        if !qq_self_hidden {
            ShowWindowAsync(w, SW_SHOWNA);
        }
    }
}

unsafe extern "system" fn unhandled_exception(_: *const EXCEPTION_POINTERS) -> i32 {
    emergency_restore_once();
    EXCEPTION_CONTINUE_SEARCH
}

pub(crate) unsafe fn install_handlers() {
    let previous_panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        unsafe {
            emergency_restore_once();
        }
        previous_panic_hook(info);
    }));
    SetUnhandledExceptionFilter(Some(unhandled_exception));
}

#[test]
fn emergency_registry_drains_once_and_does_not_wait_on_a_held_lock() {
    let recovery = EmergencyRecovery::new();
    let tray = TrayIconTarget::Uid { hwnd: 2, uid: 3 };
    let dock = NativeDockedWindow {
        hwnd: 9,
        pid: 10,
        is_qq: true,
        hidden_by_onechat: false,
        disable_transitions: true,
        exstyle: 11,
        placement: WINDOWPLACEMENT::default(),
    };
    recovery.update(|state| {
        state.tray.push(tray);
        state.native_docks.push(dock);
        state.qq_notif_restore = Some(QqNotifPrev::Missing);
        assert!(recovery.take_once().is_none());
    });
    let state = recovery.take_once().unwrap();
    assert!(state.tray == [tray]);
    assert_eq!(state.native_docks.len(), 1);
    assert_eq!(state.native_docks[0].hwnd, 9);
    assert!(state.native_docks[0].disable_transitions);
    assert_eq!(state.qq_notif_restore, Some(QqNotifPrev::Missing));
    recovery.update(|state| {
        assert!(state.tray.is_empty() && state.native_docks.is_empty());
        assert!(state.qq_notif_restore.is_none());
    });
    assert!(recovery.take_once().is_none());
}
