use super::*;

pub unsafe fn disable_window_ime_tsf(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    windows_sys::Win32::UI::Input::Ime::ImmAssociateContext(hwnd, null_mut());
    thread_local! {
        static TSF_MGR: Option<windows::Win32::UI::TextServices::ITfThreadMgr> = unsafe {
            use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
            use windows::Win32::UI::TextServices::CLSID_TF_ThreadMgr;
            CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).ok()
        };
    }
    TSF_MGR.with(|opt| {
        if let Some(mgr) = opt {
            let _ = mgr.AssociateFocus(
                windows::Win32::Foundation::HWND(hwnd),
                None::<&windows::Win32::UI::TextServices::ITfDocumentMgr>,
            );
        }
    });
}

pub(crate) fn restore_placement(
    mut placement: WINDOWPLACEMENT,
    reveal_if_minimized: bool,
) -> WINDOWPLACEMENT {
    if reveal_if_minimized
        && matches!(
            placement.showCmd as i32,
            SW_SHOWMINIMIZED | SW_MINIMIZE | SW_SHOWMINNOACTIVE | SW_FORCEMINIMIZE | SW_HIDE
        )
    {
        placement.showCmd = if placement.flags & WPF_RESTORETOMAXIMIZED != 0 {
            SW_SHOWMAXIMIZED as u32
        } else {
            SW_SHOWNORMAL as u32
        };
    }
    placement
}

impl Client {
    // 已接入的 QQ 主窗若被切回经典模式（丢失 WS_MAXIMIZEBOX，或收窄到经典窄面板），
    // 需脱离贴靠并按经典模式窗口提示处理。
    pub unsafe fn classic_mode_while_docked(&self) -> bool {
        if self.kind != Kind::Qq || self.native_dock.is_none() {
            return false;
        }
        if !self.valid()
            || self.parked()
            || IsWindowVisible(self.hwnd) == 0
            || IsIconic(self.hwnd) != 0
            || IsHungAppWindow(self.hwnd) != 0
        {
            return false;
        }
        let style = GetWindowLongW(self.hwnd, GWL_STYLE) as u32;
        if style & WS_MAXIMIZEBOX == 0 {
            return true;
        }
        let mut r = RECT::default();
        if GetWindowRect(self.hwnd, &mut r) == 0 {
            return false;
        }
        let dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
        let width = r.right - r.left;
        let height = r.bottom - r.top;
        width < 500 * dpi / 96 && height >= 350 * dpi / 96
    }

    pub unsafe fn activate(&mut self) {
        if !self.valid() {
            return;
        }
        self.acknowledge();
        if IsIconic(self.hwnd) != 0 {
            ShowWindow(self.hwnd, SW_RESTORE);
        }
        SetForegroundWindow(self.hwnd);
    }
}

#[test]
fn restore_placement_reveals_minimized_only_when_requested() {
    let make = |cmd: SHOW_WINDOW_CMD, flags: u32| WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags,
        showCmd: cmd as u32,
        ..Default::default()
    };
    for cmd in [
        SW_SHOWMINIMIZED,
        SW_MINIMIZE,
        SW_SHOWMINNOACTIVE,
        SW_FORCEMINIMIZE,
        SW_HIDE,
    ] {
        assert_eq!(restore_placement(make(cmd, 0), false).showCmd, cmd as u32);
        assert_eq!(
            restore_placement(make(cmd, 0), true).showCmd,
            SW_SHOWNORMAL as u32
        );
        assert_eq!(
            restore_placement(make(cmd, WPF_RESTORETOMAXIMIZED), true).showCmd,
            SW_SHOWMAXIMIZED as u32
        );
    }
    assert_eq!(
        restore_placement(make(SW_SHOWNORMAL, 0), true).showCmd,
        SW_SHOWNORMAL as u32
    );
    assert_eq!(
        restore_placement(make(SW_SHOWMAXIMIZED, 0), true).showCmd,
        SW_SHOWMAXIMIZED as u32
    );
}
