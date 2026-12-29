use super::*;
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows_sys::core::GUID;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_GUID, NIF_STATE, NIM_MODIFY, NIS_HIDDEN,
    NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
};

pub const PULSE: usize = 3;
pub const TRAY_INPUT: usize = 5;
pub const PULSE_STATE: u32 = WM_APP + 7;
pub const TRAY_FLASH_READY: u32 = WM_APP + 17;
const INTERVAL: u32 = 450;
const FLASH_POLL_INTERVAL: Duration = Duration::from_millis(220);

#[cfg(not(test))]
const QQ_NOTIF_KEY: *const u16 =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\QQ");
#[cfg(test)]
const QQ_NOTIF_KEY: *const u16 = w!("Software\\OneChat.TestNotifications\\QQ");
#[cfg(not(test))]
const QQ_NOTIF_KEY_OPTIONS: u32 = windows_sys::Win32::System::Registry::REG_OPTION_NON_VOLATILE;
#[cfg(test)]
const QQ_NOTIF_KEY_OPTIONS: u32 = windows_sys::Win32::System::Registry::REG_OPTION_VOLATILE;
const QQ_NOTIF_ENABLED: *const u16 = w!("Enabled");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QqNotifPrev {
    Missing,
    Value(u32),
}

unsafe fn read_qq_notification() -> io::Result<QqNotifPrev> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    match RegGetValueW(
        HKEY_CURRENT_USER,
        QQ_NOTIF_KEY,
        QQ_NOTIF_ENABLED,
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut value as *mut u32).cast(),
        &mut size,
    ) {
        ERROR_SUCCESS => Ok(QqNotifPrev::Value(value)),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(QqNotifPrev::Missing),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

pub(crate) unsafe fn write_qq_notification(prev: QqNotifPrev) -> io::Result<()> {
    let status = match prev {
        QqNotifPrev::Missing => {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, QQ_NOTIF_KEY, QQ_NOTIF_ENABLED) {
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => ERROR_SUCCESS,
                status => status,
            }
        }
        QqNotifPrev::Value(value) => {
            let mut key = null_mut();
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                QQ_NOTIF_KEY,
                0,
                null(),
                QQ_NOTIF_KEY_OPTIONS,
                KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            );
            if status != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let status = RegSetValueExW(
                key,
                QQ_NOTIF_ENABLED,
                0,
                REG_DWORD,
                (&value as *const u32).cast(),
                size_of::<u32>() as u32,
            );
            RegCloseKey(key);
            status
        }
    };
    match status {
        ERROR_SUCCESS => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

pub(crate) struct QqNotificationSuppressor {
    prev: Option<QqNotifPrev>,
    #[cfg(all(debug_assertions, not(test)))]
    skip_for_desktop_test: bool,
}

impl QqNotificationSuppressor {
    pub(crate) fn new() -> Self {
        Self {
            prev: None,
            // 集成测试会启动调试版 EXE，不能更改当前用户的真实 QQ 设置。
            #[cfg(all(debug_assertions, not(test)))]
            skip_for_desktop_test: std::env::args_os()
                .any(|arg| arg == "--test-skip-qq-notifications"),
        }
    }

    pub(crate) unsafe fn sync(&mut self, enabled: bool, has_docked_qq: bool) -> io::Result<()> {
        #[cfg(all(debug_assertions, not(test)))]
        if self.skip_for_desktop_test {
            return Ok(());
        }
        if !enabled || !has_docked_qq {
            return self.restore();
        }
        if self.prev.is_none() {
            let prev = read_qq_notification()?;
            emergency::record_qq_notif_restore(prev);
            if prev != QqNotifPrev::Value(0) {
                if let Err(e) = write_qq_notification(QqNotifPrev::Value(0)) {
                    emergency::forget_qq_notif_restore();
                    return Err(e);
                }
            }
            self.prev = Some(prev);
        }
        Ok(())
    }

    pub(crate) unsafe fn restore(&mut self) -> io::Result<()> {
        if let Some(prev) = self.prev {
            write_qq_notification(prev)?;
            emergency::forget_qq_notif_restore();
            self.prev = None;
        }
        Ok(())
    }
}

#[test]
fn qq_notification_suppression_round_trips() {
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyW, KEY_ALL_ACCESS, REG_CREATED_NEW_KEY, REG_OPTION_VOLATILE,
    };

    const TEST_PARENT: *const u16 = w!("Software\\OneChat.TestNotifications");
    struct ScratchKey;
    impl Drop for ScratchKey {
        fn drop(&mut self) {
            unsafe {
                let key = RegDeleteKeyW(HKEY_CURRENT_USER, QQ_NOTIF_KEY);
                let parent = RegDeleteKeyW(HKEY_CURRENT_USER, TEST_PARENT);
                if !std::thread::panicking() {
                    assert_eq!(key, ERROR_SUCCESS);
                    assert_eq!(parent, ERROR_SUCCESS);
                }
            }
        }
    }

    unsafe {
        let mut key = null_mut();
        let mut disposition = 0;
        assert_eq!(
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                TEST_PARENT,
                0,
                null(),
                REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS,
                null(),
                &mut key,
                &mut disposition,
            ),
            ERROR_SUCCESS,
        );
        RegCloseKey(key);
        assert_eq!(disposition, REG_CREATED_NEW_KEY, "Refusing to touch an existing key");
        let _scratch = ScratchKey;

        for prev in [QqNotifPrev::Missing, QqNotifPrev::Value(1), QqNotifPrev::Value(0)] {
            write_qq_notification(prev).unwrap();
            let mut qq = QqNotificationSuppressor::new();
            qq.sync(true, false).unwrap();
            assert_eq!(read_qq_notification().unwrap(), prev);
            qq.sync(true, true).unwrap();
            qq.sync(true, true).unwrap();
            assert_eq!(read_qq_notification().unwrap(), QqNotifPrev::Value(0));
            assert_eq!(qq.prev, Some(prev));
            qq.sync(false, true).unwrap();
            assert_eq!(read_qq_notification().unwrap(), prev);
            qq.sync(true, true).unwrap();
            qq.sync(true, false).unwrap();
            assert_eq!(read_qq_notification().unwrap(), prev);
        }
    }
}

// 创建 32bpp 带 1px alpha=1（0.39% 肉眼全透明）的现代透明图标，确保 Windows 11 托盘整体闪灭。
unsafe fn blank_icon(base: HICON) -> HICON {
    let mut info = ICONINFO::default();
    let (w, h) = if GetIconInfo(base, &mut info) != 0 {
        let mut bitmap = BITMAP::default();
        let size = if GetObjectW(
            info.hbmColor,
            size_of::<BITMAP>() as _,
            (&mut bitmap as *mut BITMAP).cast(),
        ) != 0
        {
            (bitmap.bmWidth.max(16), bitmap.bmHeight.max(16))
        } else {
            (32, 32)
        };
        DeleteObject(info.hbmColor);
        DeleteObject(info.hbmMask);
        size
    } else {
        (32, 32)
    };
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return null_mut();
    }
    let dib = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as _,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut ptr = null_mut();
    let color = CreateDIBSection(dc, &dib, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
    let mask_stride = (w as usize).div_ceil(16) * 2;
    let mask_bits = vec![0xffu8; mask_stride * h as usize];
    let mask = CreateBitmap(w, h, 1, 1, mask_bits.as_ptr().cast());
    let mut result = null_mut();
    if !color.is_null() && !mask.is_null() {
        if !ptr.is_null() {
            let pixels = std::slice::from_raw_parts_mut(ptr.cast::<u32>(), (w * h) as usize);
            pixels.fill(0);
            pixels[0] = 0x0100_0000;
        }
        let blank_info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        result = CreateIconIndirect(&blank_info);
    }
    if !color.is_null() {
        DeleteObject(color);
    }
    if !mask.is_null() {
        DeleteObject(mask);
    }
    DeleteDC(dc);
    result
}

// 托盘图标专职整体闪烁，不再让任务栏按钮闪烁或切换主窗口图标。
pub struct Pulse {
    base: HICON,
    blank: HICON,
    running: bool,
    lit: bool,
}
impl Pulse {
    pub unsafe fn new() -> Self {
        let base = LoadIconW(GetModuleHandleW(null()), 101 as _);
        Self {
            base,
            blank: blank_icon(base),
            running: false,
            lit: false,
        }
    }
    pub fn icon(&self) -> HICON {
        if self.lit && !self.blank.is_null() {
            self.blank
        } else {
            self.base
        }
    }
    pub fn base_icon(&self) -> HICON {
        self.base
    }
    pub fn state_bits(&self) -> isize {
        (self.running as isize) | ((self.lit as isize) << 1)
    }
    pub fn tick(&mut self) {
        self.lit = self.running && !self.lit;
    }
    pub unsafe fn sync(&mut self, w: HWND, pending: bool) {
        if pending == self.running {
            return;
        }
        self.running = pending;
        if pending {
            SetTimer(w, PULSE, INTERVAL, None);
        } else {
            KillTimer(w, PULSE);
        }
        self.tick();
    }
}
impl Drop for Pulse {
    fn drop(&mut self) {
        if !self.blank.is_null() {
            unsafe {
                DestroyIcon(self.blank);
            }
        }
    }
}

// 任务栏未读数字角标渲染（#FF3B30 红圆 + 白色矢量抗锯齿数字，1..9 / 9+），
// 通过 Windows 标准 ITaskbarList3::SetOverlayIcon 叠加显示在宿主任务栏按钮右下角。
pub fn badge_label(count: u32) -> Option<String> {
    if count == 0 {
        None
    } else if count > 9 {
        Some("9+".into())
    } else {
        Some(count.to_string())
    }
}

fn arc_points(cx: f32, cy: f32, rx: f32, ry: f32, from: f32, to: f32) -> Vec<(f32, f32)> {
    let steps = ((to - from).abs() / 15.0).ceil().max(4.0) as usize;
    (0..=steps)
        .map(|i| {
            let deg = from + (to - from) * (i as f32) / (steps as f32);
            let rad = deg.to_radians();
            (cx + rx * rad.cos(), cy + ry * rad.sin())
        })
        .collect()
}

fn glyph_strokes(ch: char) -> Vec<Vec<(f32, f32)>> {
    match ch {
        '0' => vec![arc_points(0.3, 0.5, 0.22, 0.4, 0.0, 360.0)],
        '1' => vec![vec![(0.14, 0.22), (0.34, 0.1), (0.34, 0.9)]],
        '2' => {
            let mut pts = arc_points(0.3, 0.32, 0.22, 0.22, 200.0, 400.0);
            pts.push((0.08, 0.9));
            pts.push((0.52, 0.9));
            vec![pts]
        }
        '3' => vec![
            arc_points(0.28, 0.29, 0.2, 0.19, 210.0, 450.0),
            arc_points(0.28, 0.69, 0.23, 0.21, 270.0, 510.0),
        ],
        '4' => vec![vec![(0.42, 0.9), (0.42, 0.1), (0.06, 0.66), (0.56, 0.66)]],
        '5' => {
            let mut pts = vec![(0.5, 0.1), (0.14, 0.1), (0.12, 0.46)];
            pts.extend(arc_points(0.3, 0.64, 0.22, 0.26, 235.0, 515.0));
            vec![pts]
        }
        '6' => vec![
            arc_points(0.3, 0.66, 0.22, 0.24, 0.0, 360.0),
            arc_points(0.5, 0.62, 0.42, 0.52, 180.0, 260.0),
        ],
        '7' => vec![vec![(0.06, 0.1), (0.54, 0.1), (0.22, 0.9)]],
        '8' => vec![
            arc_points(0.3, 0.29, 0.19, 0.19, 0.0, 360.0),
            arc_points(0.3, 0.69, 0.23, 0.21, 0.0, 360.0),
        ],
        '9' => vec![
            arc_points(0.3, 0.34, 0.22, 0.24, 0.0, 360.0),
            arc_points(0.1, 0.38, 0.42, 0.52, 0.0, 80.0),
        ],
        '+' => vec![
            vec![(0.3, 0.27), (0.3, 0.73)],
            vec![(0.07, 0.5), (0.53, 0.5)],
        ],
        _ => vec![],
    }
}

fn dist_to_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq == 0.0 {
        0.0
    } else {
        (((px - a.0) * dx + (py - a.1) * dy) / len_sq).clamp(0.0, 1.0)
    };
    (px - (a.0 + t * dx)).hypot(py - (a.1 + t * dy))
}

// 渲染预乘 BGRA u32 像素（0xAARRGGBB），与 Win32 32bpp 透明图标内存布局完全一致。
pub fn render_badge_pixels(label: &str, size: i32) -> Vec<u32> {
    let s = size.max(16) as f32;
    let chars: Vec<char> = label.chars().collect();
    let glyph_h = s * if chars.len() > 1 { 0.46 } else { 0.56 };
    let glyph_w = glyph_h * 0.6;
    let gap = glyph_h * 0.04;
    let total_w = chars.len() as f32 * glyph_w + chars.len().saturating_sub(1) as f32 * gap;
    let left = (s - total_w) / 2.0;
    let top = (s - glyph_h) / 2.0;
    let half_stroke = glyph_h * 0.17 / 2.0;
    let mut segs: Vec<((f32, f32), (f32, f32))> = Vec::new();
    for (idx, ch) in chars.into_iter().enumerate() {
        let x0 = left + idx as f32 * (glyph_w + gap);
        for stroke in glyph_strokes(ch) {
            let pts: Vec<(f32, f32)> = stroke
                .into_iter()
                .map(|(x, y)| (x0 + x * glyph_h, top + y * glyph_h))
                .collect();
            for pair in pts.windows(2) {
                segs.push((pair[0], pair[1]));
            }
        }
    }
    let dim = size.max(16) as usize;
    let mut pixels = vec![0u32; dim * dim];
    let center = s / 2.0;
    let radius = s / 2.0 - 0.25;
    for y in 0..dim {
        for x in 0..dim {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let disc = (radius - (px - center).hypot(py - center) + 0.5).clamp(0.0, 1.0);
            if disc == 0.0 {
                continue;
            }
            let mut nearest = f32::INFINITY;
            for &(a, b) in &segs {
                nearest = nearest.min(dist_to_segment(px, py, a, b));
            }
            let ink = (half_stroke - nearest + 0.5).clamp(0.0, 1.0);
            // #FF3B30 -> #FFFFFF 按 ink 混合，再与圆盘抗锯齿 alpha 预乘。
            let r = 255.0 * disc;
            let g = (59.0 + (255.0 - 59.0) * ink) * disc;
            let b = (48.0 + (255.0 - 48.0) * ink) * disc;
            let a = (disc * 255.0).round() as u32;
            let ru = r.round() as u32;
            let gu = g.round() as u32;
            let bu = b.round() as u32;
            pixels[y * dim + x] = (a << 24) | (ru << 16) | (gu << 8) | bu;
        }
    }
    pixels
}

unsafe fn create_badge_icon(label: &str, size: i32) -> HICON {
    let dim = size.max(16);
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return null_mut();
    }
    let dib = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as _,
            biWidth: dim,
            biHeight: -dim,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut ptr = null_mut();
    let color = CreateDIBSection(dc, &dib, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
    let mask_stride = (dim as usize).div_ceil(16) * 2;
    let mask_bits = vec![0u8; mask_stride * dim as usize];
    let mask = CreateBitmap(dim, dim, 1, 1, mask_bits.as_ptr().cast());
    let mut result = null_mut();
    if !color.is_null() && !mask.is_null() {
        if !ptr.is_null() {
            let src = render_badge_pixels(label, dim);
            std::slice::from_raw_parts_mut(ptr.cast::<u32>(), (dim * dim) as usize)
                .copy_from_slice(&src);
        }
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        result = CreateIconIndirect(&info);
    }
    if !color.is_null() {
        DeleteObject(color);
    }
    if !mask.is_null() {
        DeleteObject(mask);
    }
    DeleteDC(dc);
    result
}

pub struct TaskbarBadge {
    list: Option<windows::Win32::UI::Shell::ITaskbarList3>,
    cache: HashMap<(String, i32), HICON>,
    shown: u32,
    shown_size: i32,
}

impl TaskbarBadge {
    pub unsafe fn new() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        Self {
            list: None,
            cache: HashMap::new(),
            shown: 0,
            shown_size: 0,
        }
    }
    unsafe fn connect() -> Option<windows::Win32::UI::Shell::ITaskbarList3> {
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
        use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
        CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            .ok()
            .filter(|tb| tb.HrInit().is_ok())
    }

    // Electron 可直接通过 AddTab 重新注册按钮，即使窗口仍是 WS_CHILD。
    pub unsafe fn set_tab(&mut self, hwnd: HWND, visible: bool) {
        if self.list.is_none() {
            self.list = Self::connect();
        }
        if let Some(tb) = &self.list {
            let w = windows::Win32::Foundation::HWND(hwnd);
            let result = if visible {
                tb.AddTab(w)
            } else {
                tb.DeleteTab(w)
            };
            if result.is_err() {
                self.list = None;
            }
        }
    }

    pub unsafe fn sync(&mut self, host: HWND, total_unread: u32) {
        let dpi = GetDpiForWindow(host).clamp(96, 480);
        let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16);
        if self.shown == total_unread && self.shown_size == size {
            return;
        }
        self.apply(host, total_unread, size);
    }

    pub unsafe fn reapply(&mut self, host: HWND, total_unread: u32) {
        let dpi = GetDpiForWindow(host).clamp(96, 480);
        let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16);
        self.apply(host, total_unread, size);
    }

    unsafe fn apply(&mut self, host: HWND, total_unread: u32, size: i32) {
        // Explorer 重建或按钮未就绪时可能失败，仅缓存成功的提交。
        self.shown_size = 0;
        if self.list.is_none() {
            self.list = Self::connect();
        }
        let Some(tb) = &self.list else {
            return;
        };
        let whwnd = windows::Win32::Foundation::HWND(host);
        let icon = if let Some(label) = badge_label(total_unread) {
            let key = (label.clone(), size);
            let icon = *self
                .cache
                .entry(key.clone())
                .or_insert_with(|| create_badge_icon(&label, size));
            if icon.is_null() {
                self.cache.remove(&key);
                return;
            }
            icon
        } else {
            null_mut()
        };
        let desc = wide(&format!("{total_unread} 条未读消息"));
        if tb
            .SetOverlayIcon(
                whwnd,
                windows::Win32::UI::WindowsAndMessaging::HICON(icon),
                if icon.is_null() {
                    windows::core::PCWSTR::null()
                } else {
                    windows::core::PCWSTR(desc.as_ptr())
                },
            )
            .is_ok()
        {
            self.shown = total_unread;
            self.shown_size = size;
        } else {
            self.list = None;
        }
    }
}

impl Drop for TaskbarBadge {
    fn drop(&mut self) {
        for icon in self.cache.values().copied() {
            if !icon.is_null() {
                unsafe {
                    DestroyIcon(icon);
                }
            }
        }
    }
}

unsafe fn class(w: HWND) -> String {
    let mut name = [0u16; 128];
    let len = GetClassNameW(w, name.as_mut_ptr(), name.len() as i32);
    String::from_utf16_lossy(&name[..len as usize])
}

pub unsafe fn tray_owner(clients: &[Client], w: HWND) -> Option<usize> {
    let name = class(w);
    let kind = if name == "Electron_NotifyIconHostWindow" {
        Kind::Qq
    } else if name.ends_with("TrayIconMessageWindowClass") {
        Kind::WeChat
    } else {
        return None;
    };
    let thread = GetWindowThreadProcessId(w, null_mut());
    let mut matches = clients.iter().enumerate().filter(|(_, c)| {
        c.kind == kind && GetWindowThreadProcessId(c.hwnd, null_mut()) == thread && c.valid()
    });
    // 同线程还有独立 QQ 时也不能将公共托盘信号分配给已接入的账号。
    let (i, c) = matches.next()?;
    (c.is_docked() && matches.next().is_none()).then_some(i)
}

// 解析形如 "{F915B2DC-3F33-4112-8006-438F93D7A316}" 的 Windows GUID 字符串。
pub fn parse_guid(text: &str) -> Option<GUID> {
    let s = text.trim().trim_start_matches('{').trim_end_matches('}');
    let mut parts = s.split('-');
    let p1 = parts.next()?;
    let p2 = parts.next()?;
    let p3 = parts.next()?;
    let p4 = parts.next()?;
    let p5 = parts.next()?;
    if parts.next().is_some()
        || p1.len() != 8
        || p2.len() != 4
        || p3.len() != 4
        || p4.len() != 4
        || p5.len() != 12
    {
        return None;
    }
    let data1 = u32::from_str_radix(p1, 16).ok()?;
    let data2 = u16::from_str_radix(p2, 16).ok()?;
    let data3 = u16::from_str_radix(p3, 16).ok()?;
    let tail = format!("{p4}{p5}");
    let mut data4 = [0u8; 8];
    for i in 0..8 {
        data4[i] = u8::from_str_radix(&tail[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(GUID {
        data1,
        data2,
        data3,
        data4,
    })
}

unsafe fn reg_string(parent: HKEY, subkey: *const u16, value: *const u16) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut bytes = size_of_val(&buf) as u32;
    if RegGetValueW(
        parent,
        subkey,
        value,
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    ) != 0
    {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

#[derive(Default)]
struct TrayRegistryIds {
    wechat_guids: Vec<GUID>,
    wechat_uids: Vec<u32>,
    qq_uids: Vec<u32>,
    wecom_guids: Vec<GUID>,
}

fn push_unique_guid(list: &mut Vec<GUID>, guid: GUID) {
    if !list.iter().any(|g: &GUID| {
        g.data1 == guid.data1
            && g.data2 == guid.data2
            && g.data3 == guid.data3
            && g.data4 == guid.data4
    }) {
        list.push(guid);
    }
}

fn guid_fallback_allowed(
    all_os_instances_docked: bool,
    live_guid_count: usize,
    remaining_docked_needing_guid: usize,
) -> bool {
    all_os_instances_docked
        && remaining_docked_needing_guid > 0
        && live_guid_count > 0
        && live_guid_count <= remaining_docked_needing_guid
}

// 分开读取微信、企业微信的 IconGuid 和 QQ 的 UID，不能按托盘排列顺序混用。
unsafe fn tray_ids() -> TrayRegistryIds {
    let mut root: HKEY = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        w!("Control Panel\\NotifyIconSettings"),
        0,
        KEY_READ,
        &mut root,
    ) != 0
    {
        return TrayRegistryIds::default();
    }
    let mut ids = TrayRegistryIds::default();
    let mut index = 0u32;
    loop {
        let mut name = [0u16; 128];
        let mut name_len = name.len() as u32;
        if RegEnumKeyExW(
            root,
            index,
            name.as_mut_ptr(),
            &mut name_len,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        ) != 0
        {
            break;
        }
        index += 1;
        let Some(exe) = reg_string(root, name.as_ptr(), w!("ExecutablePath")) else {
            continue;
        };
        let path = Path::new(&exe);
        if Kind::Qq.matches_path(path) {
            let mut uid = 0u32;
            if RegGetValueW(
                root,
                name.as_ptr(),
                w!("UID"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut uid as *mut u32).cast(),
                &mut 4,
            ) == 0
                && !ids.qq_uids.contains(&uid)
            {
                ids.qq_uids.push(uid);
            }
        }
        if Kind::WeChat.matches_path(path) {
            let mut uid = 0u32;
            if RegGetValueW(
                root,
                name.as_ptr(),
                w!("UID"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut uid as *mut u32).cast(),
                &mut 4,
            ) == 0
                && !ids.wechat_uids.contains(&uid)
            {
                ids.wechat_uids.push(uid);
            }
            if let Some(guid) =
                reg_string(root, name.as_ptr(), w!("IconGuid")).and_then(|s| parse_guid(&s))
            {
                push_unique_guid(&mut ids.wechat_guids, guid);
            }
        }
        if Kind::WeCom.matches_path(path) {
            if let Some(guid) =
                reg_string(root, name.as_ptr(), w!("IconGuid")).and_then(|s| parse_guid(&s))
            {
                push_unique_guid(&mut ids.wecom_guids, guid);
            }
        }
    }
    RegCloseKey(root);
    ids
}

#[derive(Clone, Copy)]
struct TrayClient {
    number: usize,
    kind: Kind,
    hwnd: usize,
    pid: u32,
    embedded: bool,
}

impl TrayClient {
    unsafe fn alive(self) -> bool {
        let mut pid = 0;
        GetWindowThreadProcessId(self.hwnd as HWND, &mut pid) != 0 && pid == self.pid
    }
}

// QQ 的图标属于 Electron 托盘窗口。线程或图标不唯一时只依赖窗口自己的角标。
unsafe fn qq_tray_rect_snap(c: TrayClient, clients: &[TrayClient], uids: &[u32]) -> Option<RECT> {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        if class(w) == "Electron_NotifyIconHostWindow" {
            (*(data as *mut Vec<HWND>)).push(w);
        }
        1
    }
    let mut owners: Vec<HWND> = Vec::new();
    let thread = GetWindowThreadProcessId(c.hwnd as HWND, null_mut());
    if thread == 0 {
        return None;
    }
    EnumThreadWindows(thread, Some(visit), &mut owners as *mut _ as _);
    let [owner] = owners.as_slice() else {
        return None;
    };
    let owner_thread = GetWindowThreadProcessId(*owner, null_mut());
    let mut matches = clients.iter().filter(|other| {
        other.kind == Kind::Qq
            && GetWindowThreadProcessId(other.hwnd as HWND, null_mut()) == owner_thread
            && other.alive()
    });
    let first = matches.next()?;
    if !first.embedded || matches.next().is_some() || first.number != c.number {
        return None;
    }
    let mut found = None;
    for &uid in uids {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as _,
            hWnd: *owner,
            uID: uid,
            ..Default::default()
        };
        let mut rect = RECT::default();
        if Shell_NotifyIconGetRect(&id, &mut rect) == 0
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            if found.is_some() {
                return None;
            }
            found = Some(rect);
        }
    }
    found
}

// 查询微信主窗口所在线程或进程的 Qt 托盘图标矩形（uID 路径）。
unsafe fn tray_rect_for_window(w: HWND) -> Option<RECT> {
    let mut pid = 0u32;
    let thread = GetWindowThreadProcessId(w, &mut pid);
    if thread == 0 {
        return None;
    }
    if let Some(r) = tray_rect_for_thread(thread) {
        return Some(r);
    }
    unsafe extern "system" fn visit_proc(hwnd: HWND, data: LPARAM) -> i32 {
        let (target_pid, result) = &mut *(data as *mut (u32, Option<RECT>));
        let mut wpid = 0;
        GetWindowThreadProcessId(hwnd, &mut wpid);
        if wpid != *target_pid || !class(hwnd).ends_with("TrayIconMessageWindowClass") {
            return 1;
        }
        for uid in [0u32, 1] {
            let id = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as _,
                hWnd: hwnd,
                uID: uid,
                ..Default::default()
            };
            let mut rect = RECT::default();
            if Shell_NotifyIconGetRect(&id, &mut rect) == 0
                && rect.right > rect.left
                && rect.bottom > rect.top
            {
                *result = Some(rect);
                return 0;
            }
        }
        1
    }
    let mut found = (pid, None);
    EnumWindows(
        Some(visit_proc),
        &mut found as *mut (u32, Option<RECT>) as _,
    );
    found.1
}

unsafe fn tray_rect_for_thread(thread: u32) -> Option<RECT> {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        if !class(w).ends_with("TrayIconMessageWindowClass") {
            return 1;
        }
        let result = &mut *(data as *mut Option<RECT>);
        for uid in [0u32, 1] {
            let id = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as _,
                hWnd: w,
                uID: uid,
                ..Default::default()
            };
            let mut rect = RECT::default();
            if Shell_NotifyIconGetRect(&id, &mut rect) == 0
                && rect.right > rect.left
                && rect.bottom > rect.top
            {
                *result = Some(rect);
                return 0;
            }
        }
        1
    }
    let mut found = None;
    EnumThreadWindows(thread, Some(visit), &mut found as *mut Option<RECT> as _);
    found
}

fn same_rect(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

// 统一解析所有已嵌入微信的可见托盘矩形：先精确绑定 uID 图标，再按活 IconGuid 补齐多开微信。
unsafe fn wechat_tray_rects_snap(clients: &[TrayClient], guids: &[GUID]) -> Vec<(usize, RECT)> {
    let mut assigned = Vec::new();
    let mut unmatched = Vec::new();
    for &c in clients
        .iter()
        .filter(|c| c.kind == Kind::WeChat && c.embedded && c.alive())
    {
        if let Some(rect) = tray_rect_for_window(c.hwnd as HWND) {
            assigned.push((c.number, rect));
        } else {
            unmatched.push(c.number);
        }
    }
    if unmatched.is_empty() || guids.is_empty() {
        return assigned;
    }
    let mut guid_rects = Vec::new();
    for &guid in guids {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as _,
            hWnd: null_mut(),
            uID: 0,
            guidItem: guid,
        };
        let mut rect = RECT::default();
        if Shell_NotifyIconGetRect(&id, &mut rect) == 0
            && rect.right > rect.left
            && rect.bottom > rect.top
            && (rect.right - rect.left) <= 96
            && (rect.bottom - rect.top) <= 96
            && !assigned.iter().any(|&(_, r)| same_rect(r, rect))
            && !guid_rects.iter().any(|&r| same_rect(r, rect))
        {
            guid_rects.push(rect);
        }
    }
    if guid_rects.len() == unmatched.len() {
        guid_rects.sort_by_key(|r| (r.left, r.top));
        for (num, rect) in unmatched.into_iter().zip(guid_rects) {
            assigned.push((num, rect));
        }
    }
    assigned
}

#[derive(Clone, Copy)]
pub enum TrayIconTarget {
    Uid { hwnd: usize, uid: u32 },
    Guid(GUID),
}

impl PartialEq for TrayIconTarget {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Uid { hwnd: h1, uid: u1 }, Self::Uid { hwnd: h2, uid: u2 }) => {
                h1 == h2 && u1 == u2
            }
            (Self::Guid(a), Self::Guid(b)) => {
                a.data1 == b.data1
                    && a.data2 == b.data2
                    && a.data3 == b.data3
                    && a.data4 == b.data4
            }
            _ => false,
        }
    }
}

impl Eq for TrayIconTarget {}

pub(crate) unsafe fn set_tray_icon_hidden(target: TrayIconTarget, hidden: bool) -> bool {
    let (hwnd, uid, guid, flags) = match target {
        TrayIconTarget::Uid { hwnd, uid } => {
            if hwnd == 0 || IsWindow(hwnd as HWND) == 0 {
                return false;
            }
            (hwnd as HWND, uid, GUID::default(), NIF_STATE)
        }
        TrayIconTarget::Guid(g) => (null_mut(), 0, g, NIF_GUID | NIF_STATE),
    };
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: uid,
        uFlags: flags,
        dwState: if hidden { NIS_HIDDEN } else { 0 },
        dwStateMask: NIS_HIDDEN,
        guidItem: guid,
        ..Default::default()
    };
    Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
}

unsafe fn tray_icon_rect(target: TrayIconTarget) -> Option<RECT> {
    let id = match target {
        TrayIconTarget::Uid { hwnd, uid } => {
            if hwnd == 0 || IsWindow(hwnd as HWND) == 0 {
                return None;
            }
            NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: hwnd as HWND,
                uID: uid,
                ..Default::default()
            }
        }
        TrayIconTarget::Guid(g) => NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: null_mut(),
            uID: 0,
            guidItem: g,
        },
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

unsafe fn is_tray_icon_visible(target: TrayIconTarget) -> bool {
    tray_icon_rect(target).is_some()
}

unsafe fn find_wechat_uid_target(
    w: HWND,
    wechat_uids: &[u32],
    taken: &[TrayIconTarget],
) -> Option<TrayIconTarget> {
    let mut pid = 0u32;
    let thread = GetWindowThreadProcessId(w, &mut pid);
    if thread == 0 {
        return None;
    }
    let mut candidates = Vec::with_capacity(wechat_uids.len() + 17);
    for &u in wechat_uids {
        if !candidates.contains(&u) {
            candidates.push(u);
        }
    }
    for u in 0u32..=16 {
        if !candidates.contains(&u) {
            candidates.push(u);
        }
    }

    unsafe fn match_tray_window(
        hwnd: HWND,
        candidates: &[u32],
        taken: &[TrayIconTarget],
    ) -> Option<TrayIconTarget> {
        if !class(hwnd).ends_with("TrayIconMessageWindowClass") {
            return None;
        }
        for &uid in candidates {
            let target = TrayIconTarget::Uid {
                hwnd: hwnd as usize,
                uid,
            };
            if !taken.contains(&target) && is_tray_icon_visible(target) {
                return Some(target);
            }
        }
        None
    }

    struct Search<'a> {
        target_pid: u32,
        candidates: &'a [u32],
        taken: &'a [TrayIconTarget],
        result: Option<TrayIconTarget>,
    }

    unsafe extern "system" fn visit_thread(hwnd: HWND, data: LPARAM) -> i32 {
        let s = &mut *(data as *mut Search<'_>);
        if let Some(target) = match_tray_window(hwnd, s.candidates, s.taken) {
            s.result = Some(target);
            return 0;
        }
        1
    }
    let mut search = Search {
        target_pid: pid,
        candidates: &candidates,
        taken,
        result: None,
    };
    EnumThreadWindows(thread, Some(visit_thread), &mut search as *mut Search<'_> as _);
    if search.result.is_some() {
        return search.result;
    }

    unsafe extern "system" fn visit_proc(hwnd: HWND, data: LPARAM) -> i32 {
        let s = &mut *(data as *mut Search<'_>);
        let mut wpid = 0;
        GetWindowThreadProcessId(hwnd, &mut wpid);
        if wpid != s.target_pid {
            return 1;
        }
        if let Some(target) = match_tray_window(hwnd, s.candidates, s.taken) {
            s.result = Some(target);
            return 0;
        }
        1
    }
    EnumWindows(Some(visit_proc), &mut search as *mut Search<'_> as _);
    if search.result.is_some() {
        return search.result;
    }

    let mut msg_win = FindWindowExW(HWND_MESSAGE, null_mut(), null(), null());
    while !msg_win.is_null() {
        let mut wpid = 0;
        GetWindowThreadProcessId(msg_win, &mut wpid);
        if wpid == pid {
            if let Some(target) = match_tray_window(msg_win, &candidates, taken) {
                return Some(target);
            }
        }
        msg_win = FindWindowExW(HWND_MESSAGE, msg_win, null(), null());
    }
    None
}

unsafe fn qq_thread_all_embedded(owner_thread: u32, clients: &[Client]) -> bool {
    let mut found_any = false;
    for other in clients {
        if other.kind == Kind::Qq
            && other.valid()
            && GetWindowThreadProcessId(other.hwnd, null_mut()) == owner_thread
        {
            found_any = true;
            if !other.is_docked() {
                return false;
            }
        }
    }
    found_any
}

unsafe fn find_unique_qq_tray_owner(hwnd: HWND) -> Option<HWND> {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        if class(w) == "Electron_NotifyIconHostWindow" {
            (*(data as *mut Vec<HWND>)).push(w);
        }
        1
    }
    let thread = GetWindowThreadProcessId(hwnd, null_mut());
    if thread == 0 {
        return None;
    }
    let mut owners: Vec<HWND> = Vec::new();
    EnumThreadWindows(thread, Some(visit), &mut owners as *mut _ as _);
    let [owner] = owners.as_slice() else {
        return None;
    };
    Some(*owner)
}

unsafe fn is_valid_qq_tray_owner(owner: usize) -> bool {
    owner != 0
        && IsWindow(owner as HWND) != 0
        && class(owner as HWND) == "Electron_NotifyIconHostWindow"
}

pub unsafe fn discover_qq_tray_target(hwnd: HWND, cached_uids: &[u32]) -> Option<(usize, u32)> {
    let owner = find_unique_qq_tray_owner(hwnd)?;
    let owner_key = owner as usize;
    let mut candidates = cached_uids.to_vec();
    for fallback in [3u32, 1, 2, 0] {
        if !candidates.contains(&fallback) {
            candidates.push(fallback);
        }
    }
    for uid in 4u32..=16 {
        if !candidates.contains(&uid) {
            candidates.push(uid);
        }
    }
    candidates.into_iter().find_map(|uid| {
        is_tray_icon_visible(TrayIconTarget::Uid {
            hwnd: owner_key,
            uid,
        })
        .then_some((owner_key, uid))
    })
}

// 通过 Electron 托盘回调消息唤醒自行隐藏到托盘的 QQ，避免裸 SW_SHOW 破坏 Chromium 输入路由。
pub unsafe fn wake_qq_via_tray(
    hwnd: HWND,
    cached: Option<(usize, u32)>,
    cached_uids: &[u32],
) -> bool {
    // QQ 已可见时绝不发送托盘左键点击，防止反向切换回隐藏。
    if IsWindowVisible(hwnd) != 0 {
        return true;
    }
    let (owner, uid) = if let Some((owner, uid)) = cached.filter(|&(owner, _)| is_valid_qq_tray_owner(owner)) {
        (owner as HWND, uid)
    } else if let Some((owner, uid)) = discover_qq_tray_target(hwnd, cached_uids) {
        (owner as HWND, uid)
    } else {
        let Some(owner) = find_unique_qq_tray_owner(hwnd) else {
            return false;
        };
        let uid = cached_uids.first().copied().unwrap_or(3);
        (owner, uid)
    };
    let down = PostMessageW(owner, WM_APP + 1, uid as usize, WM_LBUTTONDOWN as isize);
    let up = PostMessageW(owner, WM_APP + 1, uid as usize, WM_LBUTTONUP as isize);
    down != 0 && up != 0
}

unsafe fn find_qq_uid_target(
    c: &Client,
    clients: &[Client],
    qq_uids: &[u32],
    existing_hidden: &[(u64, TrayIconTarget)],
) -> Option<TrayIconTarget> {
    unsafe extern "system" fn visit(w: HWND, data: LPARAM) -> i32 {
        if class(w) == "Electron_NotifyIconHostWindow" {
            (*(data as *mut Vec<HWND>)).push(w);
        }
        1
    }
    let thread = GetWindowThreadProcessId(c.hwnd, null_mut());
    if thread == 0 {
        return None;
    }
    let mut owners: Vec<HWND> = Vec::new();
    EnumThreadWindows(thread, Some(visit), &mut owners as *mut _ as _);
    let [owner] = owners.as_slice() else {
        return None;
    };
    let owner_thread = GetWindowThreadProcessId(*owner, null_mut());
    if !qq_thread_all_embedded(owner_thread, clients) {
        return None;
    }
    let owner_key = *owner as usize;
    if let Some(&(_, reused)) = existing_hidden.iter().find(|&&(_, target)| {
        matches!(target, TrayIconTarget::Uid { hwnd, .. } if hwnd == owner_key)
    }) {
        return Some(reused);
    }
    let mut candidates = qq_uids.to_vec();
    for fallback in [3u32, 1, 2, 0] {
        if !candidates.contains(&fallback) {
            candidates.push(fallback);
        }
    }
    for uid in candidates {
        let target = TrayIconTarget::Uid {
            hwnd: owner_key,
            uid,
        };
        if is_tray_icon_visible(target) {
            return Some(target);
        }
    }
    None
}

// 管理被隐藏的已接入客户端原生系统托盘图标；确保安全归属校验、跨闪烁持续隐藏与退出/弹出无损恢复。
pub struct NativeTrayHider {
    hidden: Vec<(u64, TrayIconTarget)>,
    cached_ids: TrayRegistryIds,
    ids_at: Option<Instant>,
}

impl Default for NativeTrayHider {
    fn default() -> Self {
        Self::new()
    }
}

unsafe fn set_managed_tray_icon_hidden(target: TrayIconTarget, hidden: bool) -> bool {
    let newly_recorded = hidden && emergency::record_tray(target);
    let ok = set_tray_icon_hidden(target, hidden);
    if (!hidden && ok) || (newly_recorded && !ok) {
        emergency::forget_tray(target);
    }
    ok
}

impl NativeTrayHider {
    pub fn new() -> Self {
        Self {
            hidden: Vec::new(),
            cached_ids: TrayRegistryIds::default(),
            ids_at: None,
        }
    }

    pub fn force_refresh(&mut self) {
        self.ids_at = None;
    }

    pub fn cached_qq_uids(&self) -> &[u32] {
        &self.cached_ids.qq_uids
    }

    pub unsafe fn qq_tray_target(&self, client_id: u64, hwnd: HWND) -> Option<(usize, u32)> {
        if let Some(&(_, TrayIconTarget::Uid { hwnd: owner, uid })) = self.hidden.iter().find(|&&(cid, target)| {
            cid == client_id
                && matches!(target, TrayIconTarget::Uid { hwnd: owner, .. } if is_valid_qq_tray_owner(owner))
        }) {
            return Some((owner, uid));
        }
        let thread = GetWindowThreadProcessId(hwnd, null_mut());
        if thread == 0 {
            return None;
        }
        self.hidden.iter().find_map(|&(_, target)| match target {
            TrayIconTarget::Uid { hwnd: owner, uid }
                if is_valid_qq_tray_owner(owner)
                    && GetWindowThreadProcessId(owner as HWND, null_mut()) == thread =>
            {
                Some((owner, uid))
            }
            _ => None,
        })
    }

    pub unsafe fn restore_for(&mut self, client_id: u64) {
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.hidden.len());
        for entry in self.hidden.drain(..) {
            if entry.0 == client_id {
                removed.push(entry.1);
            } else {
                kept.push(entry);
            }
        }
        self.hidden = kept;
        let mut restored = Vec::new();
        for target in removed {
            if !self.hidden.iter().any(|&(_, t)| t == target) && !restored.contains(&target) {
                set_managed_tray_icon_hidden(target, false);
                restored.push(target);
            }
        }
    }

    pub unsafe fn restore_all(&mut self) {
        let mut restored = Vec::new();
        for (_, target) in self.hidden.drain(..) {
            if !restored.contains(&target) {
                set_managed_tray_icon_hidden(target, false);
                restored.push(target);
            }
        }
    }

    pub unsafe fn sync(&mut self, clients: &[Client], enabled: bool, qq_classic_count: usize) {
        if !enabled {
            self.restore_all();
            return;
        }
        // Pass 1：恢复已弹出、失效、收至原生托盘、与未接入/经典模式 QQ 共享托盘线程，
        // 或因新出现未接入同类实例而不再满足全量安全条件的无属主 IconGuid 图标。
        let has_wechat_guid = self.hidden.iter().any(|&(cid, t)| {
            matches!(t, TrayIconTarget::Guid(_))
                && clients.iter().any(|c| c.id == cid && c.kind == Kind::WeChat)
        });
        let has_wecom_guid = self.hidden.iter().any(|&(cid, t)| {
            matches!(t, TrayIconTarget::Guid(_))
                && clients.iter().any(|c| c.id == cid && c.kind == Kind::WeCom)
        });
        let wechat_all_os_docked = if has_wechat_guid {
            Some(!client::has_undocked_os_instance(Kind::WeChat, clients))
        } else {
            None
        };
        let wecom_all_os_docked = if has_wecom_guid {
            Some(!client::has_undocked_os_instance(Kind::WeCom, clients))
        } else {
            None
        };

        let mut kept = Vec::with_capacity(self.hidden.len());
        let mut dropped = Vec::new();
        for (cid, target) in self.hidden.drain(..) {
            let uid_alive = match target {
                TrayIconTarget::Uid { hwnd, .. } => hwnd != 0 && IsWindow(hwnd as HWND) != 0,
                TrayIconTarget::Guid(_) => true,
            };
            let keep = uid_alive
                && clients.iter().find(|c| c.id == cid).is_some_and(|c| {
                    if !c.is_docked() || !c.valid() {
                        return false;
                    }
                    if matches!(target, TrayIconTarget::Guid(_)) {
                        match c.kind {
                            Kind::WeChat if wechat_all_os_docked == Some(false) => return false,
                            Kind::WeCom if wecom_all_os_docked == Some(false) => return false,
                            _ => {}
                        }
                    }
                    if c.kind == Kind::Qq {
                        if qq_classic_count > 0 {
                            return false;
                        }
                        let tid = GetWindowThreadProcessId(c.hwnd, null_mut());
                        return tid != 0 && qq_thread_all_embedded(tid, clients);
                    }
                    true
                });
            if keep {
                kept.push((cid, target));
            } else {
                dropped.push(target);
            }
        }
        self.hidden = kept;
        let mut restored = Vec::new();
        for target in dropped {
            if !self.hidden.iter().any(|&(_, t)| t == target) && !restored.contains(&target) {
                set_managed_tray_icon_hidden(target, false);
                restored.push(target);
            }
        }

        // Pass 2：Explorer 重启或客户端重建图标后重新施加隐藏。
        let mut rehidden = Vec::new();
        for &(_, target) in &self.hidden {
            if !rehidden.contains(&target) {
                if is_tray_icon_visible(target) {
                    set_managed_tray_icon_hidden(target, true);
                }
                rehidden.push(target);
            }
        }

        // Pass 3：为新接入且符合安全条件的客户端隐藏原生托盘图标。
        let need_new = clients.iter().any(|c| {
            c.is_docked()
                && c.valid()
                && !self.hidden.iter().any(|&(id, _)| id == c.id)
        });
        if !need_new {
            return;
        }
        if self
            .ids_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
        {
            self.cached_ids = tray_ids();
            self.ids_at = Some(Instant::now());
        }

        // Pass 3a：优先绑定精确归属进程/窗口句柄的 uID 图标（微信 4.x 与 QQ），多开部分接入也绝不误伤其他实例。
        for c in clients {
            if !c.is_docked()
                || !c.valid()
                || self.hidden.iter().any(|&(id, _)| id == c.id)
            {
                continue;
            }
            let taken: Vec<TrayIconTarget> = self.hidden.iter().map(|&(_, t)| t).collect();
            let target = match c.kind {
                Kind::WeChat => {
                    find_wechat_uid_target(c.hwnd, &self.cached_ids.wechat_uids, &taken)
                }
                Kind::Qq => {
                    if qq_classic_count > 0 {
                        None
                    } else {
                        find_qq_uid_target(c, clients, &self.cached_ids.qq_uids, &self.hidden)
                    }
                }
                Kind::WeCom => None,
            };
            if let Some(target) = target {
                let already_hidden = self.hidden.iter().any(|&(_, t)| t == target);
                if already_hidden || set_managed_tray_icon_hidden(target, true) {
                    self.hidden.push((c.id, target));
                }
            }
        }

        // Pass 3b：仅在系统中所有同类实例（含隐藏/托盘态）均已接入，且存活 IconGuid 数不超过待匹配接入数时，
        // 才按 IconGuid 隐藏，彻底杜绝多开部分接入时错藏未接入账号的托盘图标。
        for kind in [Kind::WeChat, Kind::WeCom] {
            let pending_ids: Vec<u64> = clients
                .iter()
                .filter(|c| {
                    c.kind == kind
                        && c.is_docked()
                        && c.valid()
                        && !self.hidden.iter().any(|&(id, _)| id == c.id)
                })
                .map(|c| c.id)
                .collect();
            if pending_ids.is_empty() {
                continue;
            }
            let all_os_docked = match kind {
                Kind::WeChat => wechat_all_os_docked
                    .unwrap_or_else(|| !client::has_undocked_os_instance(Kind::WeChat, clients)),
                Kind::WeCom => wecom_all_os_docked
                    .unwrap_or_else(|| !client::has_undocked_os_instance(Kind::WeCom, clients)),
                Kind::Qq => false,
            };
            if !all_os_docked {
                continue;
            }
            let taken: Vec<TrayIconTarget> = self.hidden.iter().map(|&(_, t)| t).collect();
            let guids = match kind {
                Kind::WeChat => &self.cached_ids.wechat_guids,
                Kind::WeCom => &self.cached_ids.wecom_guids,
                Kind::Qq => continue,
            };
            let live_guids: Vec<TrayIconTarget> = guids
                .iter()
                .filter_map(|&g| {
                    let cand = TrayIconTarget::Guid(g);
                    if taken.contains(&cand) {
                        return None;
                    }
                    let r = tray_icon_rect(cand)?;
                    ((r.right - r.left) <= 96 && (r.bottom - r.top) <= 96).then_some(cand)
                })
                .collect();
            if !guid_fallback_allowed(all_os_docked, live_guids.len(), pending_ids.len()) {
                continue;
            }
            for (cid, target) in pending_ids.into_iter().zip(live_guids) {
                if set_managed_tray_icon_hidden(target, true) {
                    self.hidden.push((cid, target));
                }
            }
        }
    }
}

impl Drop for NativeTrayHider {
    fn drop(&mut self) {
        unsafe {
            self.restore_all();
        }
    }
}

#[cfg(test)]
unsafe fn icon_at(w: HWND, point: POINT) -> Option<RECT> {
    tray_rect_for_window(w).filter(|rect| PtInRect(rect, point) != 0)
}

unsafe fn is_taskbar_surface(point: POINT) -> bool {
    let shell = GetAncestor(WindowFromPoint(point), GA_ROOT);
    matches!(
        class(shell).as_str(),
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

// Windows 11 在折叠区关闭时，会把隐藏图标的位置统一报成通知区入口。
fn overflow_slot(icon: RECT, tray: RECT, rtl: bool) -> bool {
    if rtl {
        (tray.right - icon.right).abs() <= 2
    } else {
        (icon.left - tray.left).abs() <= 2
    }
}

unsafe fn is_overflow_button(rect: RECT) -> bool {
    let point = POINT {
        x: (rect.left + rect.right) / 2,
        y: (rect.top + rect.bottom) / 2,
    };
    let window = WindowFromPoint(point);
    let root = GetAncestor(window, GA_ROOT);
    if !matches!(
        class(root).as_str(),
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return false;
    }
    let tray = FindWindowExW(root, null_mut(), w!("TrayNotifyWnd"), null());
    if tray.is_null() {
        return false;
    }
    let mut bounds = RECT::default();
    GetWindowRect(tray, &mut bounds) != 0
        && overflow_slot(
            rect,
            bounds,
            GetWindowLongW(tray, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL != 0,
        )
}

// QQ 通知图标颜色不固定。与上下边缘背景比较，折算成 20×20 的前景面积。
fn qq_ink(pixels: &[u32], width: usize) -> usize {
    let mut bg = [0usize; 3];
    for p in pixels[..width]
        .iter()
        .chain(&pixels[pixels.len() - width..])
    {
        for (v, channel) in bg.iter_mut().zip(p.to_le_bytes()) {
            *v += channel as usize;
        }
    }
    let bg = bg.map(|v| (v / (2 * width)) as u8);
    pixels
        .iter()
        .filter(|p| {
            p.to_le_bytes()
                .into_iter()
                .zip(bg)
                .any(|(a, b)| a.abs_diff(b) > 45)
        })
        .count()
        * 400
        / pixels.len()
}

unsafe fn tray_pixels(mut rect: RECT, kind: Kind) -> Option<usize> {
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    if w <= 0 || h <= 0 || w > 96 || h > 96 {
        return None;
    }
    let center = POINT {
        x: (rect.left + rect.right) / 2,
        y: (rect.top + rect.bottom) / 2,
    };
    if !is_taskbar_surface(center) || is_overflow_button(rect) {
        return None;
    }
    if kind == Kind::Qq {
        let side = w.min(h) * 5 / 8;
        if side < 10 {
            return None;
        }
        rect.left = center.x - side / 2;
        rect.top = center.y - side / 2;
        rect.right = rect.left + side;
        rect.bottom = rect.top + side;
    }
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    let screen = GetDC(null_mut());
    if screen.is_null() {
        return None;
    }
    let mem = CreateCompatibleDC(screen);
    if mem.is_null() {
        ReleaseDC(null_mut(), screen);
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as _,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut ptr = null_mut();
    let bmp = CreateDIBSection(mem, &info, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
    let mut result = None;
    if !bmp.is_null() {
        let old = SelectObject(mem, bmp);
        if BitBlt(mem, 0, 0, w, h, screen, rect.left, rect.top, SRCCOPY) != 0 {
            GdiFlush();
            let pixels = std::slice::from_raw_parts(ptr.cast::<u32>(), (w * h) as usize);
            result = match kind {
                Kind::WeCom => None,
                Kind::Qq => Some(qq_ink(pixels, w as usize)),
                Kind::WeChat => Some(pixels
                    .iter()
                    .filter(|p| {
                        let [b, g, r, _] = p.to_le_bytes();
                        g > 130 && g.saturating_sub(r) > 30 && g.saturating_sub(b) > 30
                    })
                    .count()),
            };
        }
        SelectObject(mem, old);
        DeleteObject(bmp);
    }
    DeleteDC(mem);
    ReleaseDC(null_mut(), screen);
    result
}

#[derive(Default)]
struct FlashState {
    number: usize,
    peak_ink: usize,
    last_visible: Option<Instant>,
    last_blank: Option<Instant>,
    ack_until: Option<Instant>,
    flashing: bool,
}

impl FlashState {
    fn feed(&mut self, ink: usize, now: Instant) -> Option<bool> {
        if ink >= 16 {
            self.peak_ink = self.peak_ink.max(ink);
        }
        let is_visible = ink >= (self.peak_ink / 2).max(16);
        let is_blank = (self.peak_ink >= 20
            && ink * 4 <= self.peak_ink
            && self.peak_ink.saturating_sub(ink) >= 20)
            || (self.peak_ink < 20 && ink <= 2);
        if is_visible {
            self.last_visible = Some(now);
        }
        if self.ack_until.is_some_and(|until| now < until) {
            return None;
        }
        if is_blank {
            self.last_blank = Some(now);
        }
        let seen_icon = self
            .last_visible
            .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(3200));
        let seen_blank = self
            .last_blank
            .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(3200));
        let active = seen_icon && seen_blank;
        if self.flashing != active {
            self.flashing = active;
            Some(active)
        } else {
            None
        }
    }
    fn acknowledge(&mut self, now: Instant) {
        self.flashing = false;
        self.last_blank = None;
        self.ack_until = Some(now + Duration::from_millis(1200));
    }
}

#[derive(Default)]
struct TrayFlashShared {
    clients: Vec<TrayClient>,
    states: Vec<FlashState>,
    rects: Vec<(usize, RECT)>,
    updates: Vec<(usize, bool)>,
    refresh_ids: bool,
    stop: bool,
}

pub struct TrayFlash {
    shared: Arc<(Mutex<TrayFlashShared>, Condvar)>,
}

impl Default for TrayFlash {
    fn default() -> Self {
        Self {
            shared: Arc::new((Mutex::new(TrayFlashShared::default()), Condvar::new())),
        }
    }
}

impl Drop for TrayFlash {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.stop = true;
            cvar.notify_one();
        }
    }
}

impl TrayFlash {
    pub fn start(host: HWND) -> Self {
        let owner = host as usize;
        let shared = Arc::new((Mutex::new(TrayFlashShared::default()), Condvar::new()));
        let bg = Arc::clone(&shared);
        std::thread::spawn(move || unsafe {
            let mut guids: Vec<GUID> = Vec::new();
            let mut qq_uids: Vec<u32> = Vec::new();
            let mut guids_at: Option<Instant> = None;
            let (lock, cvar) = &*bg;
            loop {
                let (clients, need_refresh) = {
                    let Ok(mut st) = lock.lock() else {
                        break;
                    };
                    while !st.stop && !st.clients.iter().any(|c| c.embedded) {
                        st = match cvar.wait(st) {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                    }
                    if st.stop {
                        break;
                    }
                    let refresh = std::mem::take(&mut st.refresh_ids);
                    (st.clients.clone(), refresh)
                };

                if !badge::PAUSED.load(Ordering::Relaxed) {
                    if need_refresh
                        || guids_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
                    {
                        let ids = tray_ids();
                        guids = ids.wechat_guids;
                        qq_uids = ids.qq_uids;
                        guids_at = Some(Instant::now());
                    }
                    let mut rects = wechat_tray_rects_snap(&clients, &guids);
                    for &c in clients
                        .iter()
                        .filter(|c| c.kind == Kind::Qq && c.embedded && c.alive())
                    {
                        if let Some(r) = qq_tray_rect_snap(c, &clients, &qq_uids) {
                            rects.push((c.number, r));
                        }
                    }

                    let mut cursor = POINT::default();
                    let has_cursor = GetCursorPos(&mut cursor) != 0;
                    let mut samples = Vec::with_capacity(rects.len());
                    for &(number, rect) in &rects {
                        // 鼠标停在图标上时系统提示或悬停底色可能遮挡，跳过本帧采样避免误判。
                        if has_cursor && PtInRect(&rect, cursor) != 0 {
                            continue;
                        }
                        let Some(c) = clients.iter().find(|c| c.number == number) else {
                            continue;
                        };
                        if let Some(ink) = tray_pixels(rect, c.kind) {
                            samples.push((number, ink));
                        }
                    }

                    let now = Instant::now();
                    let notify = {
                        let Ok(mut guard) = lock.lock() else {
                            break;
                        };
                        let st = &mut *guard;
                        if st.stop {
                            break;
                        }
                        st.states.retain(|s| {
                            st.clients.iter().any(|c| c.number == s.number && c.embedded)
                        });
                        let mut new_updates = Vec::new();
                        for &c in clients
                            .iter()
                            .filter(|c| c.kind == Kind::Qq && c.embedded)
                        {
                            if !rects.iter().any(|&(number, _)| number == c.number) {
                                if let Some(pos) =
                                    st.states.iter().position(|s| s.number == c.number)
                                {
                                    let was = st.states.remove(pos).flashing;
                                    if was {
                                        new_updates.push((c.number, false));
                                    }
                                }
                            }
                        }
                        for (number, ink) in samples {
                            if !st
                                .clients
                                .iter()
                                .any(|c| c.number == number && c.embedded)
                            {
                                continue;
                            }
                            let entry = if let Some(pos) =
                                st.states.iter().position(|s| s.number == number)
                            {
                                &mut st.states[pos]
                            } else {
                                st.states.push(FlashState {
                                    number,
                                    ..Default::default()
                                });
                                st.states.last_mut().unwrap()
                            };
                            if let Some(active) = entry.feed(ink, now) {
                                new_updates.push((number, active));
                            }
                        }
                        st.rects = rects;
                        let had = !new_updates.is_empty();
                        if had {
                            st.updates.extend(new_updates);
                        }
                        had
                    };
                    if notify {
                        PostMessageW(owner as HWND, TRAY_FLASH_READY, 0, 0);
                    }
                }

                let Ok(st) = lock.lock() else {
                    break;
                };
                if st.stop {
                    break;
                }
                if st.refresh_ids {
                    continue;
                }
                let _ = cvar.wait_timeout(st, FLASH_POLL_INTERVAL);
            }
        });
        Self { shared }
    }

    pub fn acknowledge(&mut self, number: usize) {
        let now = Instant::now();
        if let Ok(mut st) = self.shared.0.lock() {
            if let Some(entry) = st.states.iter_mut().find(|s| s.number == number) {
                entry.acknowledge(now);
            }
            st.updates.retain(|&(n, _)| n != number);
        }
    }

    pub fn forget(&mut self, number: usize) {
        if let Ok(mut st) = self.shared.0.lock() {
            st.states.retain(|s| s.number != number);
            st.rects.retain(|&(n, _)| n != number);
            st.updates.retain(|&(n, _)| n != number);
        }
    }

    pub fn refresh_ids(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.refresh_ids = true;
            cvar.notify_one();
        }
    }

    pub fn sync_clients(&mut self, clients: &[Client]) {
        let snap: Vec<TrayClient> = clients
            .iter()
            .map(|c| TrayClient {
                number: c.number,
                kind: c.kind,
                hwnd: c.hwnd as usize,
                pid: c.pid,
                embedded: c.is_docked(),
            })
            .collect();
        let has_embedded = snap.iter().any(|c| c.embedded);
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.clients = snap;
            if !has_embedded {
                st.states.clear();
                st.rects.clear();
                st.updates.clear();
            } else {
                cvar.notify_one();
            }
        }
    }

    pub fn take_updates(&mut self) -> Vec<(usize, bool)> {
        if let Ok(mut st) = self.shared.0.lock() {
            std::mem::take(&mut st.updates)
        } else {
            Vec::new()
        }
    }

    pub fn cached_rects(&self) -> Vec<(usize, RECT)> {
        if let Ok(st) = self.shared.0.lock() {
            st.rects.clone()
        } else {
            Vec::new()
        }
    }
}

#[derive(Default)]
pub struct NativeClick {
    down: bool,
    target: Option<(usize, RECT)>,
}
impl NativeClick {
    pub fn forget(&mut self, number: usize) {
        if self.target.is_some_and(|(n, _)| n == number) {
            self.target = None;
        }
    }
    // 不拦截原生点击。只有指针位于系统托盘时检查主鼠标键，直接查后台线程维护的矩形快照，绝不在 UI 线程阻塞。
    pub unsafe fn poll(&mut self, clients: &[Client], tray: &TrayFlash) -> Option<usize> {
        let mut point = POINT::default();
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        if self.target.is_none() {
            let shell = GetAncestor(WindowFromPoint(point), GA_ROOT);
            if !matches!(
                class(shell).as_str(),
                "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "NotifyIconOverflowWindow"
                    | "TopLevelWindowForOverflowXamlIsland"
            ) {
                *self = Self::default();
                return None;
            }
        }
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        // 低位的“曾经按过”不带原始按下坐标，不能用于定位图标。
        let down = GetAsyncKeyState(button as i32) < 0;
        if self.down == down {
            return None;
        }
        self.down = down;
        if down {
            self.target = None;
            let mut found = None;
            for (number, rect) in tray.cached_rects() {
                if PtInRect(&rect, point) != 0 && !is_overflow_button(rect) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some((number, rect));
                }
            }
            self.target = found;
            return None;
        }
        let (number, rect) = self.target.take()?;
        if PtInRect(&rect, point) == 0 || is_overflow_button(rect) {
            return None;
        }
        clients
            .iter()
            .position(|c| c.number == number && c.is_docked() && c.valid())
    }
}

#[test]
fn hidden_icons_share_the_overflow_button() {
    let tray = RECT {
        left: 2134,
        top: 1392,
        right: 2560,
        bottom: 1440,
    };
    let arrow = RECT {
        right: 2166,
        ..tray
    };
    let icon = RECT {
        left: 2230,
        right: 2262,
        ..tray
    };
    assert!(overflow_slot(arrow, tray, false));
    assert!(!overflow_slot(icon, tray, false));
    assert!(overflow_slot(RECT { left: 2528, ..tray }, tray, true));
    assert!(!overflow_slot(icon, tray, true));
}

#[test]
fn blank_icon_preserves_alpha_transparency() {
    unsafe {
        let base = LoadIconW(null_mut(), IDI_APPLICATION);
        let blank = blank_icon(base);
        assert!(!blank.is_null());
        let dc = CreateCompatibleDC(null_mut());
        let dib = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: 32,
                biHeight: -32,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr = null_mut();
        let surf = CreateDIBSection(dc, &dib, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        let old = SelectObject(dc, surf);
        let pixels = std::slice::from_raw_parts_mut(ptr.cast::<u32>(), 32 * 32);
        pixels.fill(0xff10aa50);
        assert_ne!(DrawIconEx(dc, 0, 0, blank, 32, 32, 0, null_mut(), 3), 0);
        let changed = pixels.iter().filter(|&&p| p != 0xff10aa50).count();
        assert!(
            changed <= 1,
            "blank icon was not transparent: changed={changed}"
        );
        SelectObject(dc, old);
        DeleteObject(surf);
        DeleteDC(dc);
        DestroyIcon(blank);
    }
}

#[test]
fn badge_icon_rendering_and_overlay_api() {
    assert_eq!(badge_label(0), None);
    assert_eq!(badge_label(1).as_deref(), Some("1"));
    assert_eq!(badge_label(9).as_deref(), Some("9"));
    assert_eq!(badge_label(10).as_deref(), Some("9+"));
    assert_eq!(badge_label(99).as_deref(), Some("9+"));
    unsafe {
        for label in ["1", "5", "9+"] {
            let icon = create_badge_icon(label, 32);
            assert!(!icon.is_null());
            let dc = CreateCompatibleDC(null_mut());
            let dib = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as _,
                    biWidth: 32,
                    biHeight: -32,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut ptr = null_mut();
            let surf = CreateDIBSection(dc, &dib, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
            let old = SelectObject(dc, surf);
            let pixels = std::slice::from_raw_parts_mut(ptr.cast::<u32>(), 32 * 32);
            pixels.fill(0xff102030);
            assert_ne!(DrawIconEx(dc, 0, 0, icon, 32, 32, 0, null_mut(), 3), 0);
            // 四个角保持透明底色，中间存在红色圆盘与白色数字像素。
            assert_eq!(pixels[0] & 0xffffff, 0x102030);
            assert_eq!(pixels[31] & 0xffffff, 0x102030);
            let mut red = 0usize;
            let mut white = 0usize;
            for &p in pixels.iter() {
                let [b, g, r, _] = p.to_le_bytes();
                if r > 220 && g < 90 && b < 80 {
                    red += 1;
                }
                if r > 235 && g > 235 && b > 235 {
                    white += 1;
                }
            }
            assert!(red > 300, "badge '{label}' missing red disc ({red})");
            assert!(white > 30, "badge '{label}' missing white glyph ({white})");
            SelectObject(dc, old);
            DeleteObject(surf);
            DeleteDC(dc);
            DestroyIcon(icon);
        }
        // 验证 ITaskbarList3 COM 初始化与安全设置/清除。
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
        let mut tb = TaskbarBadge::new();
        tb.sync(w, 3);
        assert_eq!(tb.shown, 3, "Windows did not accept the overlay");
        tb.sync(w, 12);
        assert_eq!(tb.shown, 12);
        tb.sync(w, 0);
        assert_eq!(tb.shown, 0);
        // 在测试容器下面模拟客户端重新注册按钮，不操作任何真实应用的任务栏按钮。
        let child = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            null(),
            WS_CHILD,
            0,
            0,
            1,
            1,
            w,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        assert!(!child.is_null());
        tb.set_tab(child, true);
        let added = tb.list.is_some();
        tb.set_tab(child, false);
        DestroyWindow(w);
        assert!(
            added && tb.list.is_some(),
            "taskbar rejected AddTab or DeleteTab"
        );
    }
}

#[test]
fn guid_parser_handles_notify_icon_settings_format() {
    let g = parse_guid("{F915B2DC-3F33-4112-8006-438F93D7A316}").unwrap();
    assert_eq!(g.data1, 0xF915_B2DC);
    assert_eq!(g.data2, 0x3F33);
    assert_eq!(g.data3, 0x4112);
    assert_eq!(g.data4, [0x80, 0x06, 0x43, 0x8F, 0x93, 0xD7, 0xA3, 0x16]);
    assert!(parse_guid("not-a-guid").is_none());
}

#[test]
fn qq_tray_contrast_and_blink() {
    for bg in [0x222324, 0xf4f3f5] {
        let mut pixels = vec![bg; 400];
        let blank = qq_ink(&pixels, 20);
        assert_eq!(blank, 0);
        for row in 3..17 {
            pixels[row * 20 + 4..row * 20 + 16].fill(0xf74c30);
        }
        let icon = qq_ink(&pixels, 20);
        assert_eq!(icon, 168);
        let mut state = FlashState::default();
        let t = Instant::now();
        assert_eq!(state.feed(icon, t), None);
        assert_eq!(state.feed(icon, t + Duration::from_secs(1)), None);
        assert_eq!(
            state.feed(blank, t + Duration::from_millis(1250)),
            Some(true)
        );
        assert_eq!(state.feed(icon, t + Duration::from_millis(1500)), None);
        assert_eq!(state.feed(icon, t + Duration::from_secs(5)), Some(false));
    }
}

#[test]
fn tray_flash_peak_and_retrigger() {
    let t0 = Instant::now();
    let mut s = FlashState::default();
    assert_eq!(s.feed(180, t0), None);
    assert_eq!(s.feed(175, t0 + Duration::from_millis(150)), None);
    assert_eq!(s.feed(12, t0 + Duration::from_millis(300)), Some(true));
    s.acknowledge(t0 + Duration::from_millis(400));
    assert_eq!(s.feed(10, t0 + Duration::from_millis(800)), None);
    let t2 = t0 + Duration::from_millis(1800);
    assert_eq!(s.feed(180, t2), None);
    assert_eq!(s.feed(8, t2 + Duration::from_millis(150)), Some(true));
    assert_eq!(s.feed(180, t2 + Duration::from_millis(3500)), Some(false));
}

#[test]
fn qt_tray_rectangle() {
    let _tray = desktop::TRAY_TEST_LOCK.lock().unwrap();
    use windows_sys::Win32::UI::Shell::*;
    unsafe {
        let class = w!("OneChatTestTrayIconMessageWindowClass");
        let module = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(DefWindowProcW),
            hInstance: module,
            lpszClassName: class,
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&wc), 0);
        let owner = CreateWindowExW(
            0,
            class,
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        assert!(!owner.is_null());
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as _,
            hWnd: owner,
            uID: 0,
            uFlags: NIF_ICON,
            hIcon: LoadIconW(module, 101 as _),
            ..Default::default()
        };
        assert_ne!(Shell_NotifyIconW(NIM_ADD, &data), 0);
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as _,
            hWnd: owner,
            uID: 0,
            ..Default::default()
        };
        let mut rect = RECT::default();
        let status = Shell_NotifyIconGetRect(&id, &mut rect);
        let inside = icon_at(
            owner,
            POINT {
                x: (rect.left + rect.right) / 2,
                y: (rect.top + rect.bottom) / 2,
            },
        );
        let outside = icon_at(
            owner,
            POINT {
                x: rect.right + 2,
                y: rect.bottom + 2,
            },
        );
        Shell_NotifyIconW(NIM_DELETE, &data);
        DestroyWindow(owner);
        UnregisterClassW(class, module);
        assert!(outside.is_none());
        assert_eq!(inside.is_some(), status == 0);
        println!(
            "Qt tray rectangle visible={}, matched={}",
            status == 0,
            inside.is_some()
        );
    }
}

#[test]
fn native_tray_hider_hides_persists_through_flash_and_restores() {
    let _tray = desktop::TRAY_TEST_LOCK.lock().unwrap();
    use windows_sys::Win32::UI::Shell::{NIF_ICON, NIM_ADD, NIM_DELETE};
    unsafe {
        let class = w!("OneChatTestHideTrayIconWindowClass");
        let module = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(DefWindowProcW),
            hInstance: module,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let owner = CreateWindowExW(
            0,
            class,
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        assert!(!owner.is_null());
        let base_icon = LoadIconW(module, 101 as _);
        let flash_icon = LoadIconW(null_mut(), IDI_APPLICATION);
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as _,
            hWnd: owner,
            uID: 7,
            uFlags: NIF_ICON,
            hIcon: base_icon,
            ..Default::default()
        };
        assert_ne!(Shell_NotifyIconW(NIM_ADD, &data), 0);
        let target = TrayIconTarget::Uid {
            hwnd: owner as usize,
            uid: 7,
        };
        let wait_tray_visible = |t: TrayIconTarget, expected: bool, timeout: Duration| -> bool {
            let start = Instant::now();
            loop {
                if is_tray_icon_visible(t) == expected {
                    return true;
                }
                if start.elapsed() >= timeout {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        };
        let visible_before = wait_tray_visible(target, true, Duration::from_millis(300));
        let rect_before = tray_icon_rect(target);
        let hidden_ok = set_tray_icon_hidden(target, true);
        let hid_in_time = if visible_before {
            wait_tray_visible(target, false, Duration::from_millis(500))
        } else {
            true
        };
        let rect_after_hide = tray_icon_rect(target);

        data.hIcon = flash_icon;
        let flash_ok = Shell_NotifyIconW(NIM_MODIFY, &data) != 0;
        if visible_before {
            std::thread::sleep(Duration::from_millis(60));
        }
        let rect_after_flash = tray_icon_rect(target);
        let visible_after_flash = rect_after_flash.is_some();

        let restore_ok = set_tray_icon_hidden(target, false);
        let restored_in_time = if visible_before {
            wait_tray_visible(target, true, Duration::from_millis(500))
        } else {
            true
        };
        let rect_after_restore = tray_icon_rect(target);

        Shell_NotifyIconW(NIM_DELETE, &data);
        DestroyWindow(owner);
        UnregisterClassW(class, module);

        assert!(hidden_ok, "NIM_MODIFY(NIS_HIDDEN) should succeed");
        assert!(flash_ok, "child NIM_MODIFY(NIF_ICON) flash should succeed");
        assert!(restore_ok, "NIM_MODIFY(dwState=0) restore should succeed");
        let fmt = |o: Option<RECT>| o.map(|r| (r.left, r.top, r.right, r.bottom));
        if visible_before {
            assert!(
                hid_in_time,
                "tray icon should be hidden (size={}, before={:?}, after={:?}, flash={:?}, restore={:?})",
                size_of::<NOTIFYICONDATAW>(),
                fmt(rect_before),
                fmt(rect_after_hide),
                fmt(rect_after_flash),
                fmt(rect_after_restore)
            );
            assert!(
                !visible_after_flash,
                "tray icon should stay hidden across child icon flash (flash={:?})",
                fmt(rect_after_flash)
            );
            assert!(
                restored_in_time,
                "tray icon should be restored (restore={:?})",
                fmt(rect_after_restore)
            );
        }
    }
}

#[test]
fn wecom_tray_registry_path_and_guid_dedup() {
    assert!(Kind::WeCom.matches_path(Path::new(r"D:\Program Files (x86)\WXWork\WXWork.exe")));
    assert!(Kind::WeCom.matches_path(Path::new(
        r"{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}\WXWork\WXWork.exe"
    )));
    assert!(!Kind::WeCom.matches_path(Path::new(r"D:\Tencent\Weixin\Weixin.exe")));

    let g1 = parse_guid("{328A2691-0000-0000-0000-000000000000}").unwrap();
    let g2 = parse_guid("{7CD35DE4-6956-BCE7-DF07-4DBC94642FFF}").unwrap();
    let mut guids = Vec::new();
    push_unique_guid(&mut guids, g1);
    push_unique_guid(&mut guids, g1);
    push_unique_guid(&mut guids, g2);
    assert_eq!(guids.len(), 2);

    // 3 开微信仅接入 2 个或存活 GUID 超过待匹配接入数时，禁止按无属主 IconGuid 猜测隐藏。
    assert!(!guid_fallback_allowed(false, 2, 2));
    assert!(!guid_fallback_allowed(true, 3, 2));
    assert!(!guid_fallback_allowed(true, 0, 2));
    assert!(!guid_fallback_allowed(true, 1, 0));
    assert!(guid_fallback_allowed(true, 2, 2));
    assert!(guid_fallback_allowed(true, 1, 2));
}
