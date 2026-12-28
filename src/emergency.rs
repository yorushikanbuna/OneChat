use crate::notify::{set_tray_icon_hidden, TrayIconTarget};
use std::mem;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{
        DwmSetWindowAttribute, DWMNCRP_USEWINDOWSTYLE, DWMWA_NCRENDERING_POLICY,
        DWMWA_TRANSITIONS_FORCEDISABLED,
    },
    System::Diagnostics::Debug::{
        SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    },
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EmbeddedWindow {
    hwnd: usize,
    pid: u32,
    parent: usize,
    style: u32,
    exstyle: u32,
    normal_rect: [i32; 4],
}

#[derive(Clone, Copy)]
struct NativeDockedWindow {
    hwnd: usize,
    pid: u32,
    is_qq: bool,
    exstyle: u32,
    placement: WINDOWPLACEMENT,
}

#[derive(Default)]
struct EmergencyState {
    tray: Vec<TrayIconTarget>,
    windows: Vec<EmbeddedWindow>,
    native_docks: Vec<NativeDockedWindow>,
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
                windows: Vec::new(),
                native_docks: Vec::new(),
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

pub(crate) fn record_embedded(
    hwnd: HWND,
    pid: u32,
    parent: HWND,
    style: u32,
    exstyle: u32,
    normal_rect: RECT,
) {
    EMERGENCY.update(|state| {
        let hwnd = hwnd as usize;
        state.windows.retain(|entry| entry.hwnd != hwnd);
        state.windows.push(EmbeddedWindow {
            hwnd,
            pid,
            parent: parent as usize,
            style,
            exstyle,
            normal_rect: [
                normal_rect.left,
                normal_rect.top,
                normal_rect.right,
                normal_rect.bottom,
            ],
        });
    });
}

pub(crate) fn forget_embedded(hwnd: HWND) {
    EMERGENCY.update(|state| state.windows.retain(|entry| entry.hwnd != hwnd as usize));
}

pub(crate) fn record_native_dock(
    hwnd: HWND,
    pid: u32,
    is_qq: bool,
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
            exstyle,
            placement,
        });
    });
}

pub(crate) fn forget_native_dock(hwnd: HWND) {
    EMERGENCY.update(|state| state.native_docks.retain(|entry| entry.hwnd != hwnd as usize));
}

pub(crate) unsafe fn emergency_restore_once() {
    let Some(state) = EMERGENCY.take_once() else {
        return;
    };
    for target in state.tray {
        set_tray_icon_hidden(target, false);
    }
    for window in state.windows {
        let w = window.hwnd as HWND;
        let mut pid = 0;
        if GetWindowThreadProcessId(w, &mut pid) == 0 || pid != window.pid {
            continue;
        }
        let parent = window.parent as HWND;
        let parent = if !parent.is_null() && IsWindow(parent) != 0 {
            parent
        } else {
            null_mut()
        };
        SetWindowLongW(w, GWL_STYLE, window.style as i32);
        SetWindowLongW(w, GWL_EXSTYLE, window.exstyle as i32);
        SetParent(w, parent);
        let policy = DWMNCRP_USEWINDOWSTYLE;
        DwmSetWindowAttribute(
            w,
            DWMWA_NCRENDERING_POLICY as u32,
            (&policy as *const i32).cast(),
            4,
        );
        let mut wr = RECT::default();
        let offscreen = GetWindowRect(w, &mut wr) != 0
            && wr.right <= GetSystemMetrics(SM_XVIRTUALSCREEN);
        let [nl, nt, nr, nb] = window.normal_rect;
        let has_normal = nr - nl >= 100 && nb - nt >= 100;
        let (x, y, cx, cy, pos_flags) = if offscreen && has_normal {
            (
                nl,
                nt,
                nr - nl,
                nb - nt,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            )
        } else {
            (
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED
                    | SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | SWP_ASYNCWINDOWPOS,
            )
        };
        SetWindowPos(w, null_mut(), x, y, cx, cy, pos_flags);
        ShowWindow(w, SW_SHOWNA);
    }
    for dock in state.native_docks {
        let w = dock.hwnd as HWND;
        let mut pid = 0;
        if GetWindowThreadProcessId(w, &mut pid) == 0 || pid != dock.pid {
            continue;
        }
        if dock.is_qq {
            let disabled = 0i32;
            DwmSetWindowAttribute(
                w,
                DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                (&disabled as *const i32).cast(),
                4,
            );
        }
        SetWindowLongW(w, GWL_EXSTYLE, dock.exstyle as i32);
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
        SetWindowPlacement(w, &placement);
        ShowWindowAsync(w, SW_SHOWNA);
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
    let window = EmbeddedWindow {
        hwnd: 4,
        pid: 5,
        parent: 6,
        style: 7,
        exstyle: 8,
        normal_rect: [100, 100, 900, 700],
    };
    let dock = NativeDockedWindow {
        hwnd: 9,
        pid: 10,
        is_qq: true,
        exstyle: 11,
        placement: WINDOWPLACEMENT::default(),
    };
    recovery.update(|state| {
        state.tray.push(tray);
        state.windows.push(window);
        state.native_docks.push(dock);
        assert!(recovery.take_once().is_none());
    });
    let state = recovery.take_once().unwrap();
    assert!(state.tray == [tray]);
    assert_eq!(state.windows, [window]);
    assert_eq!(state.native_docks.len(), 1);
    assert_eq!(state.native_docks[0].hwnd, 9);
    assert!(state.native_docks[0].is_qq);
    recovery.update(|state| {
        assert!(state.tray.is_empty() && state.windows.is_empty() && state.native_docks.is_empty())
    });
    assert!(recovery.take_once().is_none());
}
