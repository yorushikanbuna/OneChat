use super::*;
use std::cell::Cell;
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetIconicLivePreviewBitmap, DwmSetIconicThumbnail,
    DwmSetWindowAttribute, DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_NCRENDERING_POLICY, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows_sys::Win32::Storage::Xps::{PrintWindow, PW_CLIENTONLY};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};

const SELF_MOVE_GUARD_MS: u64 = 180;
const RESTORE_MOVE_GUARD_MS: u64 = 600;
const SELF_HIDE_GUARD_MS: u64 = 500;
const FIT_MOVE_GUARD_MS: u64 = 250;
pub(super) const DOCK_REFIT_MS: u32 = 25;
const DOCK_REFIT_MAX_RETRIES: u8 = 20;
const DOCK_REFIT_QQ_WAKE_RETRIES: u8 = 40;
const DOCK_ZORDER_MS: u32 = 20;
const DOCK_ZORDER_MAX_RETRIES: u8 = 15;
const QQ_WAKE_COOLDOWN_MS: u64 = 600;
const PREVIEW_MAX_W: i32 = 640;
const PREVIEW_MAX_H: i32 = 480;
const PW_RENDERFULLCONTENT_FLAG: u32 = 2;
const SEAM_OVERLAP_TOP_DIP: i32 = 10;
const SEAM_BELOW_DIP: i32 = 12;
const SEAM_WING_DIP: i32 = 9;

fn rgb_to_colorref(rgb: u32) -> u32 {
    ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff)
}

// 与 `Canvas::draw_header` 底边 12% wash 分割线保持像素级一致。
fn header_divider_rgb(bg_rgb: u32, dark: bool) -> u32 {
    let wash = if dark { 255.0f32 } else { 0.0f32 };
    let blend = |ch: u32| -> u32 { ((ch as f32) * 0.88 + wash * 0.12).round().clamp(0.0, 255.0) as u32 };
    let r = blend((bg_rgb >> 16) & 0xff);
    let g = blend((bg_rgb >> 8) & 0xff);
    let b = blend(bg_rgb & 0xff);
    (r << 16) | (g << 8) | b
}

pub(super) fn seam_rect_for_stage(
    stage: RECT,
    header_px: i32,
    dpi: i32,
    host_rounded: bool,
) -> RECT {
    let overlap_top = if host_rounded {
        ui::scale(SEAM_OVERLAP_TOP_DIP, dpi).min(header_px / 2)
    } else {
        0
    };
    let below = ui::scale(SEAM_BELOW_DIP, dpi);
    RECT {
        left: stage.left,
        top: stage.top + header_px - overlap_top,
        right: stage.right,
        bottom: stage.top + header_px + below,
    }
}

unsafe fn next_window_skipping(w: HWND, skip: HWND) -> HWND {
    let mut next = GetWindow(w, GW_HWNDNEXT);
    if !skip.is_null() && next == skip {
        next = GetWindow(next, GW_HWNDNEXT);
    }
    next
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SeamPaintState {
    bg: u32,
    divider: u32,
    split_y: i32,
    divider_h: i32,
}

unsafe extern "system" fn seam_proc(w: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_NCHITTEST => HTTRANSPARENT as isize,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            if !dc.is_null() {
                let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *const SeamPaintState;
                if !ptr.is_null() {
                    let st = *ptr;
                    let bg_brush = CreateSolidBrush(st.bg);
                    if !bg_brush.is_null() {
                        FillRect(dc, &ps.rcPaint, bg_brush);
                        DeleteObject(bg_brush as _);
                    }
                    if st.split_y > 0 && st.divider_h > 0 {
                        let div_r = RECT {
                            left: ps.rcPaint.left,
                            top: (st.split_y - st.divider_h).max(0),
                            right: ps.rcPaint.right,
                            bottom: st.split_y,
                        };
                        if div_r.bottom > div_r.top {
                            let div_brush = CreateSolidBrush(st.divider);
                            if !div_brush.is_null() {
                                FillRect(dc, &div_r, div_brush);
                                DeleteObject(div_brush as _);
                            }
                        }
                    }
                }
            }
            EndPaint(w, &ps);
            0
        }
        WM_NCDESTROY => {
            let ptr = SetWindowLongPtrW(w, GWLP_USERDATA, 0) as *mut SeamPaintState;
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            DefWindowProcW(w, m, wp, lp)
        }
        _ => DefWindowProcW(w, m, wp, lp),
    }
}

// 位于聊天窗正下方（且在顶栏圆角边翼之上）的 U 形穿透衬底：
// 1) 左右 9 DIP 边翼压过顶栏底角圆角与投影，消除浅色主题下的顶栏底角缩进；
// 2) 下半接缝带填平企业微信等自绘顶角圆角背后的缝隙，绝不拦截点击或遮挡聊天窗。
pub(super) struct SeamBacking {
    hwnd: HWND,
    state: Cell<SeamPaintState>,
    last_shape: Cell<Option<(i32, i32, i32, i32, bool)>>,
}

impl SeamBacking {
    pub(super) unsafe fn new(rgb: u32, dark: bool) -> Self {
        static REG: std::sync::Once = std::sync::Once::new();
        let class = w!("OneChat.Seam");
        let module = GetModuleHandleW(null());
        REG.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(seam_proc),
                hInstance: module,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        let init_state = SeamPaintState {
            bg: rgb_to_colorref(rgb),
            divider: rgb_to_colorref(header_divider_rgb(rgb, dark)),
            split_y: 0,
            divider_h: 1,
        };
        // 必须保持无 owner（hwndParent = null），否则 Windows 会强制把它压在宿主顶栏上方。
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class,
            null(),
            WS_POPUP | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        if !hwnd.is_null() {
            let boxed = Box::into_raw(Box::new(init_state));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, boxed as isize);
            let corner = DWMWCP_DONOTROUND;
            let border = DWMWA_COLOR_NONE;
            let disabled = 1i32;
            let ncrp = DWMNCRP_DISABLED;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&corner as *const i32).cast(),
                4,
            );
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as u32,
                (&border as *const u32).cast(),
                4,
            );
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                (&disabled as *const i32).cast(),
                4,
            );
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY as u32,
                (&ncrp as *const i32).cast(),
                4,
            );
        }
        Self {
            hwnd,
            state: Cell::new(init_state),
            last_shape: Cell::new(None),
        }
    }

    pub(super) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    unsafe fn push_paint_state(&self, next: SeamPaintState) {
        if self.state.get() == next {
            return;
        }
        self.state.set(next);
        if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SeamPaintState;
            if !ptr.is_null() {
                *ptr = next;
            }
            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    pub(super) unsafe fn set_style(&mut self, rgb: u32, dark: bool) {
        let mut next = self.state.get();
        next.bg = rgb_to_colorref(rgb);
        next.divider = rgb_to_colorref(header_divider_rgb(rgb, dark));
        self.push_paint_state(next);
    }

    pub(super) unsafe fn hide(&self) {
        if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 && IsWindowVisible(self.hwnd) != 0 {
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub(super) unsafe fn place(
        &self,
        insert_after: HWND,
        r: RECT,
        overlap_top: i32,
        dpi: i32,
        host_rounded: bool,
    ) {
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            return;
        }
        let w_px = (r.right - r.left).max(1);
        let h_px = (r.bottom - r.top).max(1);
        let wing_w = ui::scale(SEAM_WING_DIP, dpi).min(w_px / 2);
        let mut next_paint = self.state.get();
        next_paint.split_y = overlap_top;
        next_paint.divider_h = ui::scale(1, dpi).max(1);
        self.push_paint_state(next_paint);

        let shape = (w_px, h_px, overlap_top, wing_w, host_rounded);
        if self.last_shape.get() != Some(shape) {
            if host_rounded && overlap_top > 0 && wing_w > 0 {
                let left = CreateRectRgn(0, 0, wing_w, h_px);
                let right = CreateRectRgn(w_px - wing_w, 0, w_px, h_px);
                let bottom = CreateRectRgn(0, overlap_top, w_px, h_px);
                let combined = CreateRectRgn(0, 0, 0, 0);
                if !left.is_null() && !right.is_null() && !bottom.is_null() && !combined.is_null() {
                    CombineRgn(combined, left, right, RGN_OR);
                    CombineRgn(combined, combined, bottom, RGN_OR);
                    if SetWindowRgn(self.hwnd, combined, 1) == 0 {
                        DeleteObject(combined as _);
                    }
                } else if !combined.is_null() {
                    DeleteObject(combined as _);
                }
                if !left.is_null() {
                    DeleteObject(left as _);
                }
                if !right.is_null() {
                    DeleteObject(right as _);
                }
                if !bottom.is_null() {
                    DeleteObject(bottom as _);
                }
            } else {
                SetWindowRgn(self.hwnd, null_mut(), 1);
            }
            self.last_shape.set(Some(shape));
        }

        let mut cur = RECT::default();
        if IsWindowVisible(self.hwnd) != 0
            && GetWindowRect(self.hwnd, &mut cur) != 0
            && rect_eq(cur, r)
            && GetWindow(insert_after, GW_HWNDNEXT) == self.hwnd
        {
            return;
        }
        SetWindowPos(
            self.hwnd,
            insert_after,
            r.left,
            r.top,
            w_px,
            h_px,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
        );
    }

    pub(super) unsafe fn destroy(&mut self) {
        if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
            DestroyWindow(self.hwnd);
        }
        self.hwnd = null_mut();
        self.last_shape.set(None);
    }
}

pub(super) struct DockPreviewSnapshot {
    client_id: u64,
    width: i32,
    height: i32,
    bgra: Vec<u8>,
}

#[inline]
fn uses_toolwindow_when_parked(kind: Kind) -> bool {
    kind == Kind::WeChat
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZOrderAction {
    None,
    LiftHostAfterDock,
    PlaceDockAfterHost,
}

fn zorder_action(
    fg: HWND,
    host: HWND,
    dock: HWND,
    fg_owner: HWND,
    next_after_dock: HWND,
    next_after_host: HWND,
) -> ZOrderAction {
    if fg == dock || (!fg.is_null() && fg_owner == dock) {
        if next_after_dock != host {
            ZOrderAction::LiftHostAfterDock
        } else {
            ZOrderAction::None
        }
    } else if fg == host {
        if next_after_host != dock {
            ZOrderAction::PlaceDockAfterHost
        } else {
            ZOrderAction::None
        }
    } else {
        ZOrderAction::None
    }
}

#[inline]
fn should_defer_park_others(was_iconic: bool, was_hidden: bool, was_offscreen: bool) -> bool {
    !was_iconic && (was_hidden || was_offscreen)
}

fn should_sync_park_on_hide(sync_move: bool, visible: bool, iconic: bool) -> bool {
    sync_move && visible && !iconic
}

fn should_sync_move_dock_on_show(
    same_size: bool,
    was_iconic: bool,
    was_zoomed: bool,
    was_hidden: bool,
    was_offscreen: bool,
) -> bool {
    same_size && !was_iconic && !was_zoomed && !was_hidden && was_offscreen
}

fn dock_iconic_restore(was_iconic: bool, restore_requested: bool) -> (bool, bool) {
    (was_iconic || restore_requested, was_iconic && !restore_requested)
}

pub(super) fn compute_iconic_thumbnail_size(
    stage_w: i32,
    stage_h: i32,
    header_px: i32,
    max_w: i32,
    max_h: i32,
) -> (i32, i32, i32) {
    let sw = stage_w.max(1) as f64;
    let sh = stage_h.max(1) as f64;
    let mw = max_w.max(1) as f64;
    let mh = max_h.max(1) as f64;
    let scale = (mw / sw).min(mh / sh);
    let tw = ((sw * scale).round() as i32).clamp(1, max_w.max(1));
    let th = ((sh * scale).round() as i32).clamp(1, max_h.max(1));
    let hdr = ((header_px.max(1) as f64 * th as f64 / sh).round() as i32).clamp(1, th);
    (tw, th, hdr)
}

unsafe fn create_topdown_dib(
    screen_dc: HDC,
    w: i32,
    h: i32,
) -> Option<(HDC, HBITMAP, HGDIOBJ, *mut u8)> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let dc = CreateCompatibleDC(screen_dc);
    if dc.is_null() {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        if !bmp.is_null() {
            DeleteObject(bmp as _);
        }
        DeleteDC(dc);
        return None;
    }
    let old = SelectObject(dc, bmp as _);
    Some((dc, bmp, old, bits.cast()))
}

unsafe fn force_opaque_alpha(bits: *mut u8, w: i32, h: i32) {
    let pixels = (w as usize).saturating_mul(h as usize);
    let slice = std::slice::from_raw_parts_mut(bits, pixels.saturating_mul(4));
    for px in slice.chunks_exact_mut(4) {
        px[3] = 0xFF;
    }
}

unsafe fn capture_window_client_bgra(hwnd: HWND) -> Option<(i32, i32, Vec<u8>)> {
    if IsWindow(hwnd) == 0
        || IsWindowVisible(hwnd) == 0
        || IsIconic(hwnd) != 0
        || IsHungAppWindow(hwnd) != 0
    {
        return None;
    }
    let mut cr = RECT::default();
    if GetClientRect(hwnd, &mut cr) == 0 {
        return None;
    }
    let w = cr.right - cr.left;
    let h = cr.bottom - cr.top;
    if w < 64 || h < 64 {
        return None;
    }
    let _guard = badge::try_enter_print_window_for(hwnd as usize)?;
    let screen_dc = GetDC(null_mut());
    if screen_dc.is_null() {
        return None;
    }
    let Some((src_dc, src_bmp, src_old, src_bits)) = create_topdown_dib(screen_dc, w, h) else {
        ReleaseDC(null_mut(), screen_dc);
        return None;
    };
    let ok = (PrintWindow(hwnd, src_dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT_FLAG) != 0
        || PrintWindow(hwnd, src_dc, PW_CLIENTONLY) != 0)
        && GdiFlush() != 0;
    let out = if ok {
        if w > PREVIEW_MAX_W || h > PREVIEW_MAX_H {
            let scale = (PREVIEW_MAX_W as f64 / w as f64).min(PREVIEW_MAX_H as f64 / h as f64);
            let dw = ((w as f64 * scale).round() as i32).max(1);
            let dh = ((h as f64 * scale).round() as i32).max(1);
            if let Some((dst_dc, dst_bmp, dst_old, dst_bits)) =
                create_topdown_dib(screen_dc, dw, dh)
            {
                SetStretchBltMode(dst_dc, HALFTONE);
                SetBrushOrgEx(dst_dc, 0, 0, null_mut());
                let blt_ok =
                    StretchBlt(dst_dc, 0, 0, dw, dh, src_dc, 0, 0, w, h, SRCCOPY) != 0
                        && GdiFlush() != 0;
                let res = blt_ok.then(|| {
                    let len = (dw as usize) * (dh as usize) * 4;
                    let bgra = std::slice::from_raw_parts(dst_bits, len).to_vec();
                    (dw, dh, bgra)
                });
                SelectObject(dst_dc, dst_old);
                DeleteObject(dst_bmp as _);
                DeleteDC(dst_dc);
                res
            } else {
                None
            }
        } else {
            let len = (w as usize) * (h as usize) * 4;
            let bgra = std::slice::from_raw_parts(src_bits, len).to_vec();
            Some((w, h, bgra))
        }
    } else {
        None
    };
    SelectObject(src_dc, src_old);
    DeleteObject(src_bmp as _);
    DeleteDC(src_dc);
    ReleaseDC(null_mut(), screen_dc);
    out
}

#[inline]
fn rect_eq(a: RECT, b: RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

pub(super) fn bar_rect_from_stage(stage: RECT, header_px: i32) -> RECT {
    RECT {
        left: stage.left,
        top: stage.top,
        right: stage.right,
        bottom: stage.top + header_px,
    }
}

pub(super) fn native_dock_rect_for_stage(
    stage: RECT,
    header_px: i32,
    ins: client::FrameInsets,
) -> RECT {
    RECT {
        left: stage.left - ins.left,
        top: stage.top + header_px - ins.top,
        right: stage.right + ins.right,
        bottom: stage.bottom + ins.bottom,
    }
}

pub(super) fn stage_rect_from_native_dock(
    dock_wr: RECT,
    ins: client::FrameInsets,
    header_px: i32,
    min_w: i32,
    min_h: i32,
) -> RECT {
    let vis_l = dock_wr.left + ins.left;
    let vis_t = dock_wr.top + ins.top;
    let vis_r = dock_wr.right - ins.right;
    let vis_b = dock_wr.bottom - ins.bottom;
    let width = (vis_r - vis_l).max(min_w);
    let height = (vis_b - vis_t + header_px).max(min_h);
    RECT {
        left: vis_l,
        top: vis_t - header_px,
        right: vis_l + width,
        bottom: vis_t - header_px + height,
    }
}

pub(super) unsafe fn measure_frame_insets(w: HWND) -> Option<client::FrameInsets> {
    if IsWindowVisible(w) == 0 || IsIconic(w) != 0 || IsZoomed(w) != 0 {
        return None;
    }
    let mut wr = RECT::default();
    if GetWindowRect(w, &mut wr) == 0
        || wr.right - wr.left < 100
        || wr.bottom - wr.top < 100
        || wr.right <= GetSystemMetrics(SM_XVIRTUALSCREEN)
    {
        return None;
    }
    let mut ins = client::FrameInsets::default();
    let mut dwm_r = RECT::default();
    if DwmGetWindowAttribute(
        w,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        (&mut dwm_r as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    ) == 0
        && dwm_r.right > dwm_r.left
        && dwm_r.bottom > dwm_r.top
    {
        ins.left = (dwm_r.left - wr.left).clamp(0, 24);
        ins.top = (dwm_r.top - wr.top).clamp(0, 24);
        ins.right = (wr.right - dwm_r.right).clamp(0, 24);
        ins.bottom = (wr.bottom - dwm_r.bottom).clamp(0, 24);
    }
    Some(ins)
}

unsafe fn set_exstyle(w: HWND, exstyle: u32) {
    SetLastError(0);
    let _ = SetWindowLongW(w, GWL_EXSTYLE, exstyle as i32);
}

unsafe fn set_transitions_disabled(w: HWND, disabled: bool) {
    let val = i32::from(disabled);
    DwmSetWindowAttribute(
        w,
        DWMWA_TRANSITIONS_FORCEDISABLED as u32,
        (&val as *const i32).cast(),
        4,
    );
}

unsafe fn set_wecom_owned_transitions_disabled(main_hwnd: HWND, disabled: bool) {
    struct State {
        owner: HWND,
        disabled: bool,
    }

    unsafe extern "system" fn visit(w: HWND, lp: LPARAM) -> i32 {
        let state = &*(lp as *const State);
        if GetWindow(w, GW_OWNER) == state.owner {
            let mut class = [0u16; 32];
            let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32);
            if n > 0
                && matches!(
                    String::from_utf16_lossy(&class[..n as usize]).as_str(),
                    "TitleBarWindow" | "PerryShadowWnd"
                )
            {
                set_transitions_disabled(w, state.disabled);
            }
        }
        1
    }

    let tid = GetWindowThreadProcessId(main_hwnd, null_mut());
    if tid != 0 {
        let state = State {
            owner: main_hwnd,
            disabled,
        };
        EnumThreadWindows(tid, Some(visit), (&state as *const State) as LPARAM);
    }
}

unsafe fn offscreen_x_for_width(width: i32) -> i32 {
    GetSystemMetrics(SM_XVIRTUALSCREEN) - width.max(100) - 64
}

unsafe fn monitor_work_area_for(w: HWND) -> Option<RECT> {
    let mon = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
    if mon.is_null() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    (GetMonitorInfoW(mon, &mut mi) != 0).then_some(mi.rcWork)
}

unsafe fn activate_native_dock_window(w: HWND) {
    SetForegroundWindow(w);
    let target_tid = GetWindowThreadProcessId(w, null_mut());
    if target_tid == 0 {
        return;
    }
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if GetGUIThreadInfo(target_tid, &mut gui) != 0 && gui.hwndActive == w {
        return;
    }
    if IsWindowVisible(w) == 0 {
        return;
    }
    let cur_tid = GetCurrentThreadId();
    let attached = target_tid != cur_tid && AttachThreadInput(cur_tid, target_tid, 1) != 0;
    if attached || target_tid == cur_tid {
        SetForegroundWindow(w);
        SetActiveWindow(w);
        let cur_focus = GetFocus();
        if cur_focus != w && (cur_focus.is_null() || IsChild(w, cur_focus) == 0) {
            SetFocus(w);
        }
        if attached {
            AttachThreadInput(cur_tid, target_tid, 0);
        }
    }
}

unsafe fn wecom_titlebar_visible(main_hwnd: HWND) -> bool {
    struct State {
        owner: HWND,
        has_any: bool,
        any_visible: bool,
    }
    unsafe extern "system" fn cb(w: HWND, lp: LPARAM) -> i32 {
        let st = &mut *(lp as *mut State);
        if GetWindow(w, GW_OWNER) == st.owner {
            let mut cls = [0u16; 32];
            let n = GetClassNameW(w, cls.as_mut_ptr(), cls.len() as i32);
            if n > 0 && String::from_utf16_lossy(&cls[..n as usize]) == "TitleBarWindow" {
                st.has_any = true;
                if IsWindowVisible(w) != 0 {
                    st.any_visible = true;
                    return 0;
                }
            }
        }
        1
    }
    let tid = GetWindowThreadProcessId(main_hwnd, null_mut());
    if tid == 0 {
        return true;
    }
    let mut st = State {
        owner: main_hwnd,
        has_any: false,
        any_visible: false,
    };
    EnumThreadWindows(tid, Some(cb), (&mut st as *mut State) as LPARAM);
    !st.has_any || st.any_visible
}

unsafe fn is_dock_ready_on_screen(w: HWND, kind: Kind) -> bool {
    let mut r = RECT::default();
    IsWindowVisible(w) != 0
        && GetWindowRect(w, &mut r) != 0
        && r.right > GetSystemMetrics(SM_XVIRTUALSCREEN)
        && (kind != Kind::WeCom || wecom_titlebar_visible(w))
}

impl App {
    pub(super) unsafe fn schedule_zorder_settle(&mut self) {
        if !self.docked_bar_mode || IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        self.dock_zorder_retries = DOCK_ZORDER_MAX_RETRIES;
        SetTimer(self.host, DOCK_ZORDER_TIMER, DOCK_ZORDER_MS, None);
    }

    pub(super) unsafe fn cancel_zorder_settle(&mut self) {
        if self.dock_zorder_retries > 0 {
            KillTimer(self.host, DOCK_ZORDER_TIMER);
            self.dock_zorder_retries = 0;
        }
    }

    pub(super) unsafe fn handle_dock_zorder_timer(&mut self) {
        if !self.docked_bar_mode || IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            self.cancel_zorder_settle();
            return;
        }
        let active_ok = self.active_native_dock_index().is_some_and(|i| {
            let c = &self.clients[i];
            c.valid() && c.native_dock.as_ref().is_some_and(|d| !d.parked)
        });
        if !active_ok {
            self.cancel_zorder_settle();
            return;
        }
        self.dock_zorder_retries = self.dock_zorder_retries.saturating_sub(1);
        self.sync_native_dock_zorder();
        if self.dock_zorder_retries == 0 {
            KillTimer(self.host, DOCK_ZORDER_TIMER);
        }
    }

    pub(super) fn header_px(&self) -> i32 {
        let dpi = unsafe { GetDpiForWindow(self.host).max(96) as i32 };
        ui::scale(ui::HEADER_HEIGHT, dpi)
    }

    pub(super) unsafe fn push_stage_state(&self) {
        ui::set_host_stage_state(
            self.host,
            self.stage_rect,
            self.docked_bar_mode,
            self.pseudo_maximized,
        );
    }

    pub(super) fn active_native_dock_index(&self) -> Option<usize> {
        let i = self.active_index()?;
        self.clients.get(i)?.native_dock.as_ref()?;
        Some(i)
    }

    pub(crate) unsafe fn is_active_native_dock_window(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        let Some(i) = self.active_native_dock_index() else {
            return false;
        };
        let c = &self.clients[i];
        c.native_dock.as_ref().is_some_and(|d| !d.parked)
            && (hwnd == c.hwnd || GetWindow(hwnd, GW_OWNER) == c.hwnd)
    }

    pub(crate) unsafe fn is_active_unparked_dock_main(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        let Some(i) = self.active_native_dock_index() else {
            return false;
        };
        let c = &self.clients[i];
        c.hwnd == hwnd && c.native_dock.as_ref().is_some_and(|d| !d.parked)
    }

    pub(crate) unsafe fn is_pending_park_others_for(&self, hwnd: HWND) -> bool {
        self.dock_pending_park_others && self.is_active_unparked_dock_main(hwnd)
    }

    pub(crate) unsafe fn has_native_dock_window(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        self.clients.iter().any(|c| {
            c.native_dock.is_some() && (hwnd == c.hwnd || GetWindow(hwnd, GW_OWNER) == c.hwnd)
        })
    }

    pub(super) fn host_wants_rounded_corners(&self) -> bool {
        !self.docked_bar_mode || !self.pseudo_maximized
    }

    pub(super) unsafe fn sync_seam_backing(&self) {
        if !self.docked_bar_mode || IsWindowVisible(self.host) == 0 || IsIconic(self.host) != 0 {
            self.seam.hide();
            return;
        }
        let Some(i) = self.active_native_dock_index() else {
            self.seam.hide();
            return;
        };
        let c = &self.clients[i];
        let Some(d) = c.native_dock.as_ref() else {
            self.seam.hide();
            return;
        };
        if !c.valid() || d.parked || IsIconic(c.hwnd) != 0 {
            self.seam.hide();
            return;
        }
        let client_visible = IsWindowVisible(c.hwnd) != 0;
        if !client_visible {
            // 切窗 SW_SHOW 在途期间保留接缝衬底，避免企微切换时出现约 40ms 闪烁缺口。
            let keep_during_switch = self.dock_refit_retries > 0
                && !(c.kind == Kind::Qq && !d.hidden_by_onechat);
            if !keep_during_switch {
                self.seam.hide();
                return;
            }
        }
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let host_rounded = self.host_wants_rounded_corners();
        let r = seam_rect_for_stage(self.stage_rect, header_px, dpi, host_rounded);
        let overlap_top = (self.stage_rect.top + header_px - r.top).max(0);
        // 聊天窗可见时紧排在聊天窗之后：聊天窗在顶栏之上时形成 chat > seam > host（压过顶栏底角投影），
        // 顶栏在聊天窗之上时形成 host > chat > seam（仍填平企微圆角背后缝隙且绝不遮挡聊天窗）。
        let anchor = if client_visible { c.hwnd } else { self.host };
        self.seam.place(anchor, r, overlap_top, dpi, host_rounded);
    }

    pub(super) unsafe fn sync_host_geometry_mode(&mut self) {
        let want_bar = self.active_native_dock_index().is_some();
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        if !self.docked_bar_mode && want_bar {
            if IsZoomed(self.host) != 0 {
                let mut wp = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(self.host, &mut wp) != 0 {
                    let r = wp.rcNormalPosition;
                    if r.right - r.left >= min_w && r.bottom - r.top >= min_h {
                        self.restore_stage_rect = Some(r);
                    }
                }
                if let Some(work) = monitor_work_area_for(self.host) {
                    self.stage_rect = work;
                }
                self.pseudo_maximized = true;
            } else {
                let mut hr = RECT::default();
                if GetWindowRect(self.host, &mut hr) != 0 && hr.bottom - hr.top >= min_h {
                    self.stage_rect = RECT {
                        left: hr.left,
                        top: hr.top,
                        right: hr.left + (hr.right - hr.left).max(min_w),
                        bottom: hr.top + (hr.bottom - hr.top).max(min_h),
                    };
                }
                self.pseudo_maximized = false;
            }
            self.docked_bar_mode = true;
            self.push_stage_state();
            self.sync_host_title_style();
            desktop::set_host_transitions_disabled(self.host, true);
            desktop::set_host_iconic_thumbnail(self.host, true);

            let bar = bar_rect_from_stage(self.stage_rect, header_px);
            self.syncing_from_native_dock = true;
            if IsZoomed(self.host) != 0 {
                ShowWindow(self.host, SW_RESTORE);
            }
            SetWindowPos(
                self.host,
                null_mut(),
                bar.left,
                bar.top,
                bar.right - bar.left,
                bar.bottom - bar.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            self.syncing_from_native_dock = false;
        } else if self.docked_bar_mode && !want_bar {
            self.dock_pending_park_others = false;
            self.cancel_zorder_settle();
            self.seam.hide();
            self.park_all_native_docks();
            self.docked_bar_mode = false;
            let was_max = self.pseudo_maximized;
            self.pseudo_maximized = false;
            if self.stage_rect.bottom - self.stage_rect.top < min_h {
                self.stage_rect.bottom = self.stage_rect.top + min_h;
            }
            if self.stage_rect.right - self.stage_rect.left < min_w {
                self.stage_rect.right = self.stage_rect.left + min_w;
            }
            self.push_stage_state();
            self.sync_host_title_style();
            desktop::set_host_transitions_disabled(self.host, false);
            desktop::set_host_iconic_thumbnail(self.host, false);
            self.dock_preview_cache = None;

            let target = if was_max {
                self.restore_stage_rect.take().unwrap_or(self.stage_rect)
            } else {
                self.stage_rect
            };
            self.syncing_from_native_dock = true;
            SetWindowPos(
                self.host,
                null_mut(),
                target.left,
                target.top,
                (target.right - target.left).max(min_w),
                (target.bottom - target.top).max(min_h),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            if was_max {
                ShowWindow(self.host, SW_MAXIMIZE);
            }
            self.syncing_from_native_dock = false;
        } else if self.docked_bar_mode && IsIconic(self.host) == 0 && IsWindowVisible(self.host) != 0
        {
            let bar = bar_rect_from_stage(self.stage_rect, header_px);
            let mut cur = RECT::default();
            if GetWindowRect(self.host, &mut cur) == 0
                || cur.bottom - cur.top != header_px
                || IsZoomed(self.host) != 0
            {
                self.syncing_from_native_dock = true;
                if IsZoomed(self.host) != 0 {
                    ShowWindow(self.host, SW_RESTORE);
                }
                SetWindowPos(
                    self.host,
                    null_mut(),
                    bar.left,
                    bar.top,
                    bar.right - bar.left,
                    bar.bottom - bar.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                self.syncing_from_native_dock = false;
            }
            self.push_stage_state();
        }
    }

    pub(super) unsafe fn set_stage_maximized(&mut self, maximize: bool) {
        if !self.docked_bar_mode {
            ShowWindow(self.host, if maximize { SW_MAXIMIZE } else { SW_RESTORE });
            return;
        }
        if self.pseudo_maximized == maximize {
            return;
        }
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        if maximize {
            let Some(work) = monitor_work_area_for(self.host) else {
                return;
            };
            self.restore_stage_rect = Some(self.stage_rect);
            self.pseudo_maximized = true;
            self.stage_rect = work;
        } else {
            self.pseudo_maximized = false;
            let mut rest = self.restore_stage_rect.take().unwrap_or(RECT {
                left: self.stage_rect.left + ui::scale(40, dpi),
                top: self.stage_rect.top + ui::scale(40, dpi),
                right: self.stage_rect.left + ui::scale(40 + 1160, dpi),
                bottom: self.stage_rect.top + ui::scale(40 + 770, dpi),
            });
            if rest.right - rest.left < min_w {
                rest.right = rest.left + min_w;
            }
            if rest.bottom - rest.top < min_h {
                rest.bottom = rest.top + min_h;
            }
            self.stage_rect = rest;
        }
        self.push_stage_state();
        desktop::set_host_corner_preference(self.host, self.host_wants_rounded_corners());
        let bar = bar_rect_from_stage(self.stage_rect, header_px);
        self.syncing_from_native_dock = true;
        SetWindowPos(
            self.host,
            null_mut(),
            bar.left,
            bar.top,
            bar.right - bar.left,
            bar.bottom - bar.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        self.syncing_from_native_dock = false;
        self.fit_native_dock();
        self.sync_parked_native_dock_sizes();
        self.sync_native_dock_zorder();
        self.save_window_rect();
        desktop::invalidate_host_iconic_thumbnail(self.host);
    }

    pub(super) unsafe fn toggle_stage_maximize(&mut self) {
        let next = if self.docked_bar_mode {
            !self.pseudo_maximized
        } else {
            IsZoomed(self.host) == 0
        };
        self.set_stage_maximized(next);
    }

    pub(super) unsafe fn handle_host_moving(&mut self, proposed: &mut RECT) {
        if !self.docked_bar_mode || self.syncing_from_native_dock {
            return;
        }
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        if self.pseudo_maximized {
            let mut cur_bar = RECT::default();
            GetWindowRect(self.host, &mut cur_bar);
            if proposed.left == cur_bar.left && proposed.top == cur_bar.top {
                return;
            }
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            let old_w = (cur_bar.right - cur_bar.left).max(1) as f32;
            let ratio = ((pt.x - cur_bar.left) as f32 / old_w).clamp(0.1, 0.9);
            let rest = self.restore_stage_rect.take().unwrap_or(self.stage_rect);
            let rw = (rest.right - rest.left).max(min_w);
            let rh = (rest.bottom - rest.top).max(min_h);
            let nx = pt.x - (rw as f32 * ratio).round() as i32;
            let ny = proposed.top;
            self.pseudo_maximized = false;
            desktop::set_host_corner_preference(self.host, true);
            self.stage_rect = RECT {
                left: nx,
                top: ny,
                right: nx + rw,
                bottom: ny + rh,
            };
            *proposed = bar_rect_from_stage(self.stage_rect, header_px);
            self.push_stage_state();
            self.fit_native_dock();
            return;
        }

        let stage_h = (self.stage_rect.bottom - self.stage_rect.top).max(min_h);
        let stage_w = (proposed.right - proposed.left).max(min_w);
        self.stage_rect = RECT {
            left: proposed.left,
            top: proposed.top,
            right: proposed.left + stage_w,
            bottom: proposed.top + stage_h,
        };
        proposed.bottom = proposed.top + header_px;
        self.push_stage_state();

        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let stage = self.stage_rect;
        let c = &mut self.clients[i];
        if !c.valid() || IsHungAppWindow(c.hwnd) != 0 {
            return;
        }
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        if d.parked
            || (c.kind == Kind::Qq && IsWindowVisible(c.hwnd) == 0 && !d.hidden_by_onechat)
        {
            return;
        }
        let target = native_dock_rect_for_stage(stage, header_px, d.cached_insets);
        d.last_target_rect = Some(target);
        d.self_move_until = Some(Instant::now() + Duration::from_millis(SELF_MOVE_GUARD_MS));
        // 纯平移不改尺寸：同步移动与 DWM 同帧合成，消除顶栏拖动延迟与白边露出。
        SetWindowPos(
            c.hwnd,
            null_mut(),
            target.left,
            target.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        self.sync_seam_backing();
    }

    pub(super) unsafe fn handle_host_pos_changed(&mut self, wp_info: &WINDOWPOS) {
        if self.syncing_from_native_dock || !self.docked_bar_mode {
            return;
        }
        if IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        if (wp_info.flags & (SWP_NOMOVE | SWP_NOSIZE)) != (SWP_NOMOVE | SWP_NOSIZE) {
            let dpi = GetDpiForWindow(self.host).max(96) as i32;
            let min_w = ui::scale(ui::min_host_width(), dpi);
            let min_h = ui::scale(ui::MIN_HOST_H, dpi);
            let mut hr = RECT::default();
            if GetWindowRect(self.host, &mut hr) != 0 && hr.right - hr.left >= 100 {
                let stage_h = (self.stage_rect.bottom - self.stage_rect.top).max(min_h);
                self.stage_rect = RECT {
                    left: hr.left,
                    top: hr.top,
                    right: hr.left + (hr.right - hr.left).max(min_w),
                    bottom: hr.top + stage_h,
                };
                self.push_stage_state();
            }
            self.fit_native_dock();
        }
        if (wp_info.flags & SWP_NOZORDER) == 0 {
            self.sync_native_dock_zorder();
        }
    }

    unsafe fn wake_qq_native(&mut self, idx: usize) {
        let Some((cid, w, pid, kind, valid, cached_target, last_wake)) =
            self.clients.get(idx).map(|c| {
                let (cached_target, last_wake) = c
                    .native_dock
                    .as_ref()
                    .map_or((None, None), |d| (d.qq_tray_target, d.last_qq_wake));
                (
                    c.id,
                    c.hwnd,
                    c.pid,
                    c.kind,
                    c.valid(),
                    cached_target,
                    last_wake,
                )
            })
        else {
            return;
        };
        if !valid || kind != Kind::Qq {
            return;
        }
        if IsWindowVisible(w) != 0 {
            if let Some(d) = self.clients[idx].native_dock.as_mut() {
                d.hidden_by_onechat = false;
                d.last_qq_wake = None;
            }
            emergency::set_native_dock_hidden_by_onechat(w, false);
            return;
        }
        if last_wake.is_some_and(|t| t.elapsed() < Duration::from_millis(QQ_WAKE_COOLDOWN_MS)) {
            return;
        }
        let target = self
            .native_tray
            .qq_tray_target(cid, w)
            .or(cached_target)
            .or_else(|| notify::discover_qq_tray_target(w, self.native_tray.cached_qq_uids()));
        if let Some(d) = self.clients[idx].native_dock.as_mut() {
            if let Some(t) = target {
                d.qq_tray_target = Some(t);
            }
            d.last_qq_wake = Some(Instant::now());
        }
        let _ = AllowSetForegroundWindow(pid);
        notify::wake_qq_via_tray(w, target, self.native_tray.cached_qq_uids());
    }

    pub(super) unsafe fn hide_native_dock_tabs(&mut self) {
        for i in 0..self.clients.len() {
            let (cid, w, kind, valid, parked, need_qq_target) = {
                let c = &self.clients[i];
                let Some(d) = &c.native_dock else {
                    continue;
                };
                (
                    c.id,
                    c.hwnd,
                    c.kind,
                    c.valid(),
                    d.parked,
                    c.kind == Kind::Qq && d.qq_tray_target.is_none(),
                )
            };
            if !valid {
                continue;
            }
            if need_qq_target {
                let target = self.native_tray.qq_tray_target(cid, w).or_else(|| {
                    (IsWindowVisible(w) != 0)
                        .then(|| notify::discover_qq_tray_target(w, self.native_tray.cached_qq_uids()))
                        .flatten()
                });
                if let Some(t) = target {
                    if let Some(d) = self.clients[i].native_dock.as_mut() {
                        d.qq_tray_target = Some(t);
                    }
                }
            }
            if uses_toolwindow_when_parked(kind)
                && parked
                && IsWindowVisible(w) != 0
                && IsIconic(w) == 0
                && IsHungAppWindow(w) == 0
            {
                let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
                let parked_ex = (ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
                if ex != parked_ex {
                    set_exstyle(w, parked_ex);
                }
            }
            self.taskbar_badge.set_tab(w, false);
        }
    }

    pub(super) unsafe fn attach_native_dock(&mut self, idx: usize, start_parked: bool) -> bool {
        let Some((cid, w, kind, already_docked, valid)) = self.clients.get(idx).map(|c| {
            (c.id, c.hwnd, c.kind, c.native_dock.is_some(), c.valid())
        }) else {
            return false;
        };
        if already_docked {
            return true;
        }
        let qq_tray_target = if kind == Kind::Qq && valid {
            self.native_tray
                .qq_tray_target(cid, w)
                .or_else(|| notify::discover_qq_tray_target(w, self.native_tray.cached_qq_uids()))
        } else {
            None
        };
        let Some(c) = self.clients.get_mut(idx) else {
            return false;
        };
        let w = c.hwnd;
        if !c.valid() || IsHungAppWindow(w) != 0 {
            let msg = "接入失败，窗口暂时没有响应。请确认客户端可用后重试。";
            c.failed = Some(msg);
            return false;
        }
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(w, &mut placement) == 0 {
            let msg = "无法记录窗口位置，已保持独立窗口。";
            c.failed = Some(msg);
            return false;
        }
        let orig_exstyle = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let was_visible = IsWindowVisible(w) != 0;
        let disable_transitions = true;
        let cached_insets = measure_frame_insets(w).unwrap_or_default();
        emergency::record_native_dock(
            w,
            c.pid,
            c.kind == Kind::Qq,
            disable_transitions,
            orig_exstyle,
            placement,
        );
        if disable_transitions {
            set_transitions_disabled(w, true);
            if kind == Kind::WeCom {
                set_wecom_owned_transitions_disabled(w, true);
            }
        }
        self.taskbar_badge.set_tab(w, false);
        c.generation = client::next_generation();
        c.failed = None;
        c.native_dock = Some(client::NativeDock {
            placement,
            orig_exstyle,
            was_visible,
            parked: false,
            hidden_by_onechat: false,
            qq_tray_target,
            last_qq_wake: None,
            cached_insets,
            last_target_rect: None,
            last_badge_sample: None,
            self_move_until: Some(Instant::now() + Duration::from_millis(SELF_MOVE_GUARD_MS)),
            self_hide_until: None,
        });
        if start_parked {
            self.park_native_dock(idx);
        }
        true
    }

    unsafe fn refresh_dock_preview_cache(&mut self, idx: usize) {
        let Some(c) = self.clients.get(idx) else {
            return;
        };
        let cid = c.id;
        let hwnd = c.hwnd;
        if let Some((width, height, bgra)) = capture_window_client_bgra(hwnd) {
            self.dock_preview_cache = Some(DockPreviewSnapshot {
                client_id: cid,
                width,
                height,
                bgra,
            });
        }
    }

    unsafe fn render_header_dib(
        &self,
        screen_dc: HDC,
        width: i32,
        height: i32,
    ) -> Option<(HDC, HBITMAP, HGDIOBJ, *mut u8)> {
        let (view, dpi) = RENDER.with(|cell| {
            let s = cell.try_borrow().ok()?;
            let r = s.as_ref()?;
            Some((r.view.clone(), r.layout.dpi.max(96)))
        })?;
        let (dc, bmp, old, bits) = create_topdown_dib(screen_dc, width, height)?;
        let pending_free = self.clients.iter().filter(|c| !c.is_docked()).count();
        let cur_state = self.current().map(|c| (c.is_docked(), pending_free));
        let bar_layout = ui::compute_layout(
            width,
            height,
            dpi,
            view.visible_items.len(),
            view.only_unread,
            cur_state,
            self.scroll_x,
        );
        let ok = RENDER.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                if let Some(r) = s.as_mut() {
                    r.canvas.paint_host_dc_rect(
                        self.host,
                        dc,
                        RECT {
                            left: 0,
                            top: 0,
                            right: width,
                            bottom: height,
                        },
                        &view,
                        &bar_layout,
                    );
                    return true;
                }
            }
            false
        });
        if ok && GdiFlush() != 0 {
            Some((dc, bmp, old, bits))
        } else {
            SelectObject(dc, old);
            DeleteObject(bmp as _);
            DeleteDC(dc);
            None
        }
    }

    pub(super) unsafe fn handle_dwm_iconic_thumbnail(&mut self, max_w: i32, max_h: i32) {
        if !self.docked_bar_mode {
            return;
        }
        let stage_w = (self.stage_rect.right - self.stage_rect.left).max(1);
        let stage_h = (self.stage_rect.bottom - self.stage_rect.top).max(1);
        let header_px = self.header_px().max(1);
        let (thumb_w, thumb_h, thumb_header_h) =
            compute_iconic_thumbnail_size(stage_w, stage_h, header_px, max_w, max_h);
        if let Some(idx) = self.active_native_dock_index() {
            let live_ok = {
                let c = &self.clients[idx];
                c.valid()
                    && IsWindowVisible(c.hwnd) != 0
                    && IsIconic(c.hwnd) == 0
                    && IsHungAppWindow(c.hwnd) == 0
            };
            if live_ok {
                self.refresh_dock_preview_cache(idx);
            }
        }
        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return;
        }
        let Some((dst_dc, dst_bmp, dst_old, dst_bits)) =
            create_topdown_dib(screen_dc, thumb_w, thumb_h)
        else {
            ReleaseDC(null_mut(), screen_dc);
            return;
        };
        let fill_rgb = if self.dark { 0x1E1E1Eu32 } else { 0xF3F3F3u32 };
        let b = (fill_rgb & 0xFF) as u8;
        let g = ((fill_rgb >> 8) & 0xFF) as u8;
        let r = ((fill_rgb >> 16) & 0xFF) as u8;
        let total_px = (thumb_w as usize).saturating_mul(thumb_h as usize);
        let slice = std::slice::from_raw_parts_mut(dst_bits, total_px.saturating_mul(4));
        for px in slice.chunks_exact_mut(4) {
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 0xFF;
        }
        if let Some((hdr_dc, hdr_bmp, hdr_old, _)) =
            self.render_header_dib(screen_dc, stage_w, header_px)
        {
            SetStretchBltMode(dst_dc, HALFTONE);
            SetBrushOrgEx(dst_dc, 0, 0, null_mut());
            StretchBlt(
                dst_dc,
                0,
                0,
                thumb_w,
                thumb_header_h,
                hdr_dc,
                0,
                0,
                stage_w,
                header_px,
                SRCCOPY,
            );
            SelectObject(hdr_dc, hdr_old);
            DeleteObject(hdr_bmp as _);
            DeleteDC(hdr_dc);
        }
        let body_h = (thumb_h - thumb_header_h).max(0);
        if body_h > 0 {
            if let Some(snap) = self
                .dock_preview_cache
                .as_ref()
                .filter(|s| Some(s.client_id) == self.active_id)
            {
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: snap.width,
                        biHeight: -snap.height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                SetStretchBltMode(dst_dc, HALFTONE);
                SetBrushOrgEx(dst_dc, 0, 0, null_mut());
                StretchDIBits(
                    dst_dc,
                    0,
                    thumb_header_h,
                    thumb_w,
                    body_h,
                    0,
                    0,
                    snap.width,
                    snap.height,
                    snap.bgra.as_ptr().cast(),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }
        let _ = GdiFlush();
        force_opaque_alpha(dst_bits, thumb_w, thumb_h);
        SelectObject(dst_dc, dst_old);
        let _ = DwmSetIconicThumbnail(self.host, dst_bmp, 0);
        DeleteObject(dst_bmp as _);
        DeleteDC(dst_dc);
        ReleaseDC(null_mut(), screen_dc);
    }

    pub(super) unsafe fn handle_dwm_iconic_live_preview(&mut self) {
        if !self.docked_bar_mode {
            return;
        }
        let cr = ui::rect(self.host);
        let (bw, bh) = if IsIconic(self.host) == 0 && cr.right > 0 && cr.bottom > 0 {
            (cr.right, cr.bottom)
        } else {
            (
                (self.stage_rect.right - self.stage_rect.left).max(1),
                self.header_px().max(1),
            )
        };
        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return;
        }
        if let Some((dc, bmp, old, bits)) = self.render_header_dib(screen_dc, bw, bh) {
            force_opaque_alpha(bits, bw, bh);
            SelectObject(dc, old);
            let _ = DwmSetIconicLivePreviewBitmap(self.host, bmp, null(), 0);
            DeleteObject(bmp as _);
            DeleteDC(dc);
        }
        ReleaseDC(null_mut(), screen_dc);
    }

    pub(super) unsafe fn park_native_dock(&mut self, idx: usize) {
        self.park_native_dock_inner(idx, false);
    }

    unsafe fn park_native_dock_inner(&mut self, idx: usize, sync_move: bool) {
        let Some(c) = self.clients.get_mut(idx) else {
            return;
        };
        let w = c.hwnd;
        let kind = c.kind;
        let valid = c.valid();
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        if !valid {
            d.parked = true;
            return;
        }
        let now = Instant::now();
        d.parked = true;
        d.last_target_rect = None;
        d.self_move_until = Some(now + Duration::from_millis(SELF_MOVE_GUARD_MS));
        if IsHungAppWindow(w) != 0 {
            return;
        }
        let visible = IsWindowVisible(w) != 0;
        let iconic = IsIconic(w) != 0;
        if kind == Kind::Qq && !visible && !d.hidden_by_onechat {
            // 保留用户自行关闭到托盘的状态，避免后续恢复误走裸 SW_SHOW。
            d.self_hide_until = None;
            emergency::set_native_dock_hidden_by_onechat(w, false);
        } else if iconic {
            // 隐藏已最小化的窗口，避免留下最小化残块。
            d.hidden_by_onechat = true;
            d.self_hide_until = Some(now + Duration::from_millis(SELF_HIDE_GUARD_MS));
            emergency::set_native_dock_hidden_by_onechat(w, true);
            ShowWindowAsync(w, SW_HIDE);
        } else if visible {
            // 移到虚拟屏左外侧并保持 WS_VISIBLE，让客户端保留合成表面。
            d.self_hide_until = Some(now + Duration::from_millis(SELF_HIDE_GUARD_MS));
            if uses_toolwindow_when_parked(kind) {
                let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
                let parked_ex = (ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
                if ex != parked_ex {
                    set_exstyle(w, parked_ex);
                }
            }
            let mut wr = RECT::default();
            let has_rect = GetWindowRect(w, &mut wr) != 0;
            if !has_rect || wr.right > GetSystemMetrics(SM_XVIRTUALSCREEN) {
                let (cur_w, cur_y) = if has_rect && wr.right - wr.left >= 100 {
                    (wr.right - wr.left, wr.top)
                } else {
                    ((self.stage_rect.right - self.stage_rect.left).max(540), 0)
                };
                let mut flags = SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
                if !should_sync_park_on_hide(sync_move, visible, iconic) {
                    flags |= SWP_ASYNCWINDOWPOS;
                }
                SetWindowPos(
                    w,
                    HWND_BOTTOM,
                    offscreen_x_for_width(cur_w),
                    cur_y,
                    0,
                    0,
                    flags,
                );
            }
        }
        // 同步停靠后立即隐藏宿主，任务栏 COM 更新由后续批量停靠完成。
        if !sync_move {
            self.taskbar_badge.set_tab(w, false);
        }
    }

    unsafe fn cancel_dock_refit(&mut self) {
        KillTimer(self.host, DOCK_REFIT_TIMER);
        self.dock_refit_retries = 0;
        self.dock_restoring_from_iconic = false;
        self.dock_pending_activate = false;
    }

    pub(super) unsafe fn prepare_atomic_host_hide(&mut self) {
        LAST_FG_WAS_DOCK_PAIR.store(false, Ordering::Relaxed);
        self.dock_pending_park_others = false;
        self.cancel_dock_refit();
        self.cancel_zorder_settle();
        if let Some(idx) = self.active_native_dock_index() {
            if !self.clients[idx].parked() {
                self.park_native_dock_inner(idx, true);
            }
        }
        self.seam.hide();
    }

    pub(super) unsafe fn handle_host_minimized(&mut self) {
        self.host_minimize_pending = false;
        LAST_FG_WAS_DOCK_PAIR.store(false, Ordering::Relaxed);
        self.dock_pending_park_others = false;
        self.cancel_zorder_settle();
        self.seam.hide();
        self.cancel_dock_refit();
        self.park_all_native_docks();
        self.sync_badge_timer(IsWindowVisible(self.host) != 0, true, false);
        KillTimer(self.host, FAST_BADGE_TIMER);
        self.clear_toast();
        self.hover_card.hide();
        self.taskbar_badge.reapply(self.host, self.total_unread());
        if self.docked_bar_mode {
            desktop::invalidate_host_iconic_thumbnail(self.host);
        }
    }

    pub(super) unsafe fn request_host_minimize(&mut self, from_client_minimize: bool) {
        if from_client_minimize {
            LAST_FG_WAS_DOCK_PAIR.store(false, Ordering::Relaxed);
            self.cancel_dock_refit();
            self.cancel_zorder_settle();
            self.seam.hide();
        } else {
            self.prepare_atomic_host_hide();
        }
        if IsIconic(self.host) == 0 && IsWindowVisible(self.host) != 0 {
            self.host_minimize_pending = true;
            self.minimize_host_window();
        } else {
            self.handle_host_minimized();
        }
    }

    pub(super) unsafe fn reclaim_foreground_from_dock(&self) {
        let fg = GetForegroundWindow();
        if !self.has_native_dock_window(fg) {
            return;
        }
        SetForegroundWindow(self.host);
        if GetForegroundWindow() == self.host {
            return;
        }
        let fg_tid = GetWindowThreadProcessId(fg, null_mut());
        let cur_tid = GetCurrentThreadId();
        if fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0 {
            SetForegroundWindow(self.host);
            AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }

    pub(super) unsafe fn minimize_host_window(&self) {
        if GetCapture() == self.host {
            ReleaseCapture();
        }
        self.reclaim_foreground_from_dock();
        // 重入的 WM_SIZE 由 winproc 转发为 HOST_MINIMIZED，宿主先离屏再收尾。
        ShowWindow(self.host, SW_MINIMIZE);
    }

    pub(super) unsafe fn prewarm_iconic_native_dock(&mut self) {
        if let Some(idx) = self.active_native_dock_index() {
            let c = &self.clients[idx];
            if c.valid()
                && IsIconic(c.hwnd) != 0
                && IsHungAppWindow(c.hwnd) == 0
                && !(c.kind == Kind::Qq
                    && IsWindowVisible(c.hwnd) == 0
                    && !c.native_dock.as_ref().is_some_and(|d| d.hidden_by_onechat))
            {
                self.dock_restoring_from_iconic = true;
                ShowWindowAsync(c.hwnd, SW_RESTORE);
            }
        }
    }

    pub(super) unsafe fn park_all_native_docks(&mut self) {
        self.dock_pending_park_others = false;
        self.cancel_zorder_settle();
        for i in 0..self.clients.len() {
            if self.clients[i].native_dock.is_some() {
                self.park_native_dock(i);
            }
        }
    }

    pub(super) unsafe fn park_other_native_docks(&mut self, keep_idx: usize) {
        for i in 0..self.clients.len() {
            if i != keep_idx && self.clients[i].native_dock.is_some() {
                self.park_native_dock(i);
            }
        }
    }

    pub(super) unsafe fn show_native_dock(&mut self, idx: usize, activate: bool) {
        if self.modal_open && activate {
            return;
        }
        if IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        self.sync_host_geometry_mode();
        let header_px = self.header_px();
        let stage = self.stage_rect;
        let Some(c) = self.clients.get_mut(idx) else {
            return;
        };
        if !c.valid() {
            return;
        }
        let w = c.hwnd;
        let kind = c.kind;
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        let now = Instant::now();
        let orig_exstyle = d.orig_exstyle;
        let was_parked = d.parked;
        let was_iconic = IsIconic(w) != 0;
        let was_zoomed = IsZoomed(w) != 0;
        let was_hidden = IsWindowVisible(w) == 0;
        let mut cur_r = RECT::default();
        let has_cur = GetWindowRect(w, &mut cur_r) != 0;
        let was_offscreen = has_cur && cur_r.right <= GetSystemMetrics(SM_XVIRTUALSCREEN);
        if !was_iconic && !was_hidden {
            // 屏外移回不会触发 SHOW，需在此解除停靠守卫，才能立即响应客户端关闭到托盘。
            d.self_hide_until = None;
        }
        if !was_parked && !was_hidden {
            d.hidden_by_onechat = false;
            d.last_qq_wake = None;
            emergency::set_native_dock_hidden_by_onechat(w, false);
        }
        let qq_self_hidden = kind == Kind::Qq && was_hidden && !d.hidden_by_onechat;
        let (restoring_iconic, request_iconic_restore) =
            dock_iconic_restore(was_iconic, self.dock_restoring_from_iconic);
        let needs_async_settle = restoring_iconic || was_zoomed || was_hidden || was_offscreen;
        let guard_ms = if needs_async_settle {
            RESTORE_MOVE_GUARD_MS
        } else {
            SELF_MOVE_GUARD_MS
        };
        d.parked = false;
        d.self_move_until = Some(now + Duration::from_millis(guard_ms));

        if IsHungAppWindow(w) != 0 {
            return;
        }
        let target = native_dock_rect_for_stage(stage, header_px, d.cached_insets);
        d.last_target_rect = Some(target);
        if qq_self_hidden {
            // QQ 自行关闭到托盘后严禁裸 SetWindowPos/SW_SHOW，须先经托盘回调让 Electron 自行恢复。
            self.dock_pending_park_others = false;
            self.seam.hide();
            self.dock_refit_retries = DOCK_REFIT_QQ_WAKE_RETRIES;
            self.dock_restoring_from_iconic = false;
            self.dock_pending_activate = activate && !self.modal_open;
            self.wake_qq_native(idx);
            self.taskbar_badge.set_tab(w, false);
            SetTimer(self.host, DOCK_REFIT_TIMER, DOCK_REFIT_MS, None);
            self.park_other_native_docks(idx);
            desktop::invalidate_host_iconic_thumbnail(self.host);
            return;
        }
        if uses_toolwindow_when_parked(kind) {
            // 先在屏外恢复原始 exstyle（保留原生圆角），再迁回目标位置，杜绝闪烁。
            let cur_ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            if cur_ex != orig_exstyle {
                set_exstyle(w, orig_exstyle);
            }
        }
        if request_iconic_restore || was_zoomed {
            ShowWindowAsync(w, SW_RESTORE);
        }
        let tw = target.right - target.left;
        let th = target.bottom - target.top;
        let same_size = has_cur
            && !was_iconic
            && !was_zoomed
            && cur_r.right - cur_r.left == tw
            && cur_r.bottom - cur_r.top == th;
        let sync_move =
            should_sync_move_dock_on_show(same_size, was_iconic, was_zoomed, was_hidden, was_offscreen);
        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        if same_size {
            flags |= SWP_NOSIZE;
        }
        if !sync_move {
            flags |= SWP_ASYNCWINDOWPOS;
        }
        SetWindowPos(w, self.host, target.left, target.top, tw, th, flags);
        if !was_iconic && was_hidden {
            ShowWindowAsync(
                w,
                if activate && !self.modal_open {
                    SW_SHOW
                } else {
                    SW_SHOWNOACTIVATE
                },
            );
        }
        if needs_async_settle {
            self.dock_refit_retries = DOCK_REFIT_MAX_RETRIES;
            self.dock_restoring_from_iconic = restoring_iconic;
            self.dock_pending_activate = activate && !self.modal_open;
            SetTimer(self.host, DOCK_REFIT_TIMER, DOCK_REFIT_MS, None);
        } else {
            self.dock_restoring_from_iconic = false;
        }
        if activate && !self.modal_open && IsWindowVisible(w) != 0 && IsIconic(w) == 0 {
            activate_native_dock_window(w);
            self.dock_pending_activate = false;
        }
        self.sync_native_dock_zorder();
        self.taskbar_badge.set_tab(w, false);
        // 等新窗与企微标题栏回到屏上，再停靠旧窗，避免切换时露出桌面。
        if should_defer_park_others(was_iconic, was_hidden, was_offscreen) {
            self.dock_pending_park_others = true;
        } else {
            self.dock_pending_park_others = false;
            self.park_other_native_docks(idx);
        }
        self.schedule_zorder_settle();
        if let Some(fresh) = measure_frame_insets(w) {
            if let Some(d) = self.clients[idx].native_dock.as_mut() {
                if fresh != d.cached_insets {
                    d.cached_insets = fresh;
                    self.fit_native_dock();
                }
            }
        }
        desktop::invalidate_host_iconic_thumbnail(self.host);
    }

    pub(super) unsafe fn handle_dock_refit_timer(&mut self) {
        if !self.docked_bar_mode
            || self.host_minimize_pending
            || IsIconic(self.host) != 0
            || IsWindowVisible(self.host) == 0
        {
            self.cancel_dock_refit();
            return;
        }
        self.dock_refit_retries = self.dock_refit_retries.saturating_sub(1);
        let Some(idx) = self.active_native_dock_index() else {
            self.cancel_dock_refit();
            return;
        };
        let w = self.clients[idx].hwnd;
        let kind = self.clients[idx].kind;
        let qq_self_hidden = kind == Kind::Qq
            && IsWindowVisible(w) == 0
            && !self.clients[idx].native_dock.as_ref().is_some_and(|d| d.hidden_by_onechat);
        if self.clients[idx].valid() && IsHungAppWindow(w) == 0 {
            if qq_self_hidden {
                self.dock_restoring_from_iconic = false;
                self.wake_qq_native(idx);
            } else if IsIconic(w) != 0 {
                if !self.dock_restoring_from_iconic {
                    self.request_host_minimize(true);
                    return;
                }
                ShowWindowAsync(w, SW_RESTORE);
            } else if IsWindowVisible(w) != 0 {
                self.dock_restoring_from_iconic = false;
                if let Some(d) = self.clients[idx].native_dock.as_mut() {
                    d.hidden_by_onechat = false;
                    d.last_qq_wake = None;
                }
                emergency::set_native_dock_hidden_by_onechat(w, false);
            } else {
                self.dock_restoring_from_iconic = false;
                ShowWindowAsync(
                    w,
                    if self.dock_pending_activate && !self.modal_open {
                        SW_SHOW
                    } else {
                        SW_SHOWNOACTIVATE
                    },
                );
            }
        }
        let still_qq_self_hidden = kind == Kind::Qq
            && IsWindowVisible(w) == 0
            && !self.clients[idx]
                .native_dock
                .as_ref()
                .is_some_and(|d| d.hidden_by_onechat);
        if !still_qq_self_hidden {
            self.fit_native_dock();
        }
        if self.dock_pending_park_others
            && (is_dock_ready_on_screen(w, kind)
                || self.dock_refit_retries < DOCK_REFIT_MAX_RETRIES - 6)
        {
            self.dock_pending_park_others = false;
            self.park_other_native_docks(idx);
        }
        self.hide_native_dock_tabs();
        self.sync_native_dock_zorder();
        if self.dock_pending_activate
            && !self.modal_open
            && !self.keyboard_focus
            && IsWindowVisible(w) != 0
            && IsIconic(w) == 0
        {
            let fg = GetForegroundWindow();
            if fg == self.host || fg == w {
                activate_native_dock_window(w);
            }
            self.dock_pending_activate = false;
        }
        let target = self.clients[idx]
            .native_dock
            .as_ref()
            .and_then(|d| d.last_target_rect);
        let mut cur = RECT::default();
        let rect_ok = target.is_some_and(|t| GetWindowRect(w, &mut cur) != 0 && rect_eq(cur, t));
        let settled = IsIconic(w) == 0
            && IsWindowVisible(w) != 0
            && !self.dock_pending_activate
            && !self.dock_pending_park_others
            && rect_ok;
        if settled || self.dock_refit_retries == 0 {
            KillTimer(self.host, DOCK_REFIT_TIMER);
            self.dock_refit_retries = 0;
            self.dock_restoring_from_iconic = false;
            self.dock_pending_activate = false;
            desktop::invalidate_host_iconic_thumbnail(self.host);
        }
    }

    pub(super) unsafe fn fit_native_dock(&mut self) {
        if self.syncing_from_native_dock
            || !self.docked_bar_mode
            || IsIconic(self.host) != 0
            || IsWindowVisible(self.host) == 0
        {
            return;
        }
        let header_px = self.header_px();
        let stage = self.stage_rect;
        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let c = &mut self.clients[i];
        if !c.valid() || IsHungAppWindow(c.hwnd) != 0 {
            return;
        }
        let Some(d) = c.native_dock.as_mut() else {
            return;
        };
        if d.parked
            || (c.kind == Kind::Qq && IsWindowVisible(c.hwnd) == 0 && !d.hidden_by_onechat)
        {
            return;
        }
        if let Some(fresh) = measure_frame_insets(c.hwnd) {
            d.cached_insets = fresh;
        }
        let target = native_dock_rect_for_stage(stage, header_px, d.cached_insets);
        let mut current = RECT::default();
        if GetWindowRect(c.hwnd, &mut current) != 0 && rect_eq(current, target) {
            d.last_target_rect = Some(target);
            return;
        }
        d.last_target_rect = Some(target);
        d.self_move_until = Some(Instant::now() + Duration::from_millis(FIT_MOVE_GUARD_MS));
        SetWindowPos(
            c.hwnd,
            null_mut(),
            target.left,
            target.top,
            target.right - target.left,
            target.bottom - target.top,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
        );
    }

    pub(super) unsafe fn sync_parked_native_dock_sizes(&mut self) {
        if !self.docked_bar_mode || IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            return;
        }
        let header_px = self.header_px();
        let stage = self.stage_rect;
        let active = self.active_native_dock_index();
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        for (i, c) in self.clients.iter_mut().enumerate() {
            if Some(i) == active
                || !c.native_dock.as_ref().is_some_and(|d| d.parked)
                || !c.valid()
                || IsHungAppWindow(c.hwnd) != 0
                || IsWindowVisible(c.hwnd) == 0
                || IsIconic(c.hwnd) != 0
            {
                continue;
            }
            let Some(d) = c.native_dock.as_mut() else {
                continue;
            };
            let target = native_dock_rect_for_stage(stage, header_px, d.cached_insets);
            let width = target.right - target.left;
            let height = target.bottom - target.top;
            let mut current = RECT::default();
            if GetWindowRect(c.hwnd, &mut current) == 0
                || current.right > vx
                || (current.right - current.left, current.bottom - current.top) == (width, height)
            {
                continue;
            }
            d.self_move_until = Some(Instant::now() + Duration::from_millis(FIT_MOVE_GUARD_MS));
            SetWindowPos(
                c.hwnd,
                null_mut(),
                offscreen_x_for_width(width),
                target.top,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
            );
        }
    }

    pub(super) unsafe fn activate_active_native_dock(&self) {
        let Some(i) = self.active_native_dock_index() else {
            return;
        };
        let c = &self.clients[i];
        if !c.valid() || c.native_dock.as_ref().is_none_or(|d| d.parked) {
            return;
        }
        AllowSetForegroundWindow(c.pid);
        activate_native_dock_window(c.hwnd);
        LAST_FG_WAS_DOCK_PAIR.store(true, Ordering::Relaxed);
        self.sync_native_dock_zorder();
    }

    pub(super) unsafe fn sync_native_dock_zorder(&self) {
        if !self.docked_bar_mode || IsIconic(self.host) != 0 || IsWindowVisible(self.host) == 0 {
            self.seam.hide();
            return;
        }
        let Some(i) = self.active_native_dock_index() else {
            self.seam.hide();
            return;
        };
        let c = &self.clients[i];
        if !c.valid() || c.native_dock.as_ref().is_none_or(|d| d.parked) {
            self.seam.hide();
            return;
        }
        let dock_hwnd = c.hwnd;
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        if self.modal_open {
            let scrim = ui::active_scrim_hwnd();
            if !scrim.is_null() && IsWindow(scrim) != 0 && IsWindowVisible(scrim) != 0 {
                // Dialog > Scrim > chat > bar > seam（seam 紧排在最下层两者之后）
                SetWindowPos(dock_hwnd, scrim, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
                SetWindowPos(self.host, dock_hwnd, 0, 0, 0, 0, flags);
            } else {
                SetWindowPos(dock_hwnd, self.host, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
            }
            self.sync_seam_backing();
            return;
        }
        let fg = GetForegroundWindow();
        let fg_owner = if fg.is_null() {
            null_mut()
        } else {
            GetWindow(fg, GW_OWNER)
        };
        let seam_hwnd = self.seam.hwnd();
        match zorder_action(
            fg,
            self.host,
            dock_hwnd,
            fg_owner,
            next_window_skipping(dock_hwnd, seam_hwnd),
            next_window_skipping(self.host, seam_hwnd),
        ) {
            ZOrderAction::LiftHostAfterDock => {
                SetWindowPos(self.host, dock_hwnd, 0, 0, 0, 0, flags);
            }
            ZOrderAction::PlaceDockAfterHost => {
                // host 仅 40 DIP 高，把聊天窗紧排在 host 之后，两者均高于其他软件且绝不互遮。
                SetWindowPos(dock_hwnd, self.host, 0, 0, 0, 0, flags | SWP_ASYNCWINDOWPOS);
            }
            ZOrderAction::None => {}
        }
        self.sync_seam_backing();
    }

    pub(super) unsafe fn detach_native_dock(&mut self, idx: usize, reveal: bool) -> bool {
        let Some((cid, w, cached_target)) = self.clients.get(idx).map(|c| {
            (
                c.id,
                c.hwnd,
                c.native_dock.as_ref().and_then(|d| d.qq_tray_target),
            )
        }) else {
            return true;
        };
        let tray_target = self.native_tray.qq_tray_target(cid, w).or(cached_target);
        let cached_qq_uids = self.native_tray.cached_qq_uids().to_vec();
        let Some(c) = self.clients.get_mut(idx) else {
            return true;
        };
        let Some(d) = c.native_dock.take() else {
            return true;
        };
        let w = c.hwnd;
        let disable_transitions = true;
        emergency::forget_native_dock(w);
        if IsWindow(w) != 0 && GetAncestor(w, GA_ROOT) == w && IsHungAppWindow(w) == 0 {
            let qq_self_hidden =
                c.kind == Kind::Qq && IsWindowVisible(w) == 0 && !d.hidden_by_onechat;
            if disable_transitions {
                set_transitions_disabled(w, false);
                if c.kind == Kind::WeCom {
                    set_wecom_owned_transitions_disabled(w, false);
                }
            }
            if uses_toolwindow_when_parked(c.kind) {
                set_exstyle(w, d.orig_exstyle);
            }
            let mut placement = client::restore_placement(d.placement, reveal);
            if qq_self_hidden {
                placement.showCmd = SW_HIDE as u32;
            }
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
            let _ = SetWindowPlacement(w, &placement);
            if qq_self_hidden {
                // 弹出/退出时不得对自行隐藏的 QQ 裸发 SW_SHOWNA；仅显式弹出时经托盘唤醒。
                if reveal {
                    let _ = AllowSetForegroundWindow(c.pid);
                    notify::wake_qq_via_tray(w, tray_target, &cached_qq_uids);
                }
            } else {
                if reveal || d.was_visible {
                    ShowWindowAsync(w, SW_SHOWNA);
                }
                if reveal {
                    SetForegroundWindow(w);
                }
            }
            self.taskbar_badge.set_tab(w, true);
        }
        c.generation = client::next_generation();
        c.failed = None;
        c.count = 0;
        c.badge_count = 0;
        c.badge = false;
        c.acknowledge();
        let _ = self.sync_qq_notif_suppression();
        true
    }

    unsafe fn sync_bar_from_dock_rect(&mut self, i: usize, clamp_to_work: bool) {
        let hwnd = self.clients[i].hwnd;
        let mut dock_wr = RECT::default();
        if GetWindowRect(hwnd, &mut dock_wr) == 0
            || dock_wr.right - dock_wr.left < 100
            || dock_wr.bottom - dock_wr.top < 100
        {
            return;
        }
        let ins = if let Some(fresh) = measure_frame_insets(hwnd) {
            if let Some(d) = self.clients[i].native_dock.as_mut() {
                d.cached_insets = fresh;
            }
            fresh
        } else {
            self.clients[i]
                .native_dock
                .as_ref()
                .map_or(client::FrameInsets::default(), |d| d.cached_insets)
        };
        let dpi = GetDpiForWindow(self.host).max(96) as i32;
        let header_px = ui::scale(ui::HEADER_HEIGHT, dpi);
        let min_w = ui::scale(ui::min_host_width(), dpi);
        let min_h = ui::scale(ui::MIN_HOST_H, dpi);

        let mut stage = stage_rect_from_native_dock(dock_wr, ins, header_px, min_w, min_h);
        let mut need_fit_back = false;
        if clamp_to_work {
            if let Some(work) = monitor_work_area_for(hwnd) {
                if stage.top < work.top {
                    let dy = work.top - stage.top;
                    stage.top += dy;
                    stage.bottom += dy;
                    need_fit_back = true;
                }
            }
            if (dock_wr.right - ins.right) - (dock_wr.left + ins.left) < min_w {
                need_fit_back = true;
            }
        }
        if self.pseudo_maximized {
            self.pseudo_maximized = false;
            desktop::set_host_corner_preference(self.host, true);
        }
        self.stage_rect = stage;
        self.push_stage_state();
        let bar = bar_rect_from_stage(stage, header_px);
        let mut cur_bar = RECT::default();
        if GetWindowRect(self.host, &mut cur_bar) == 0 || !rect_eq(cur_bar, bar) {
            self.syncing_from_native_dock = true;
            SetWindowPos(
                self.host,
                hwnd,
                bar.left,
                bar.top,
                bar.right - bar.left,
                bar.bottom - bar.top,
                SWP_NOACTIVATE,
            );
            self.syncing_from_native_dock = false;
        }
        self.sync_seam_backing();
        if need_fit_back {
            self.fit_native_dock();
        }
    }

    pub(super) unsafe fn handle_client_flash(&mut self, i: usize) {
        let c = &self.clients[i];
        let fg = GetForegroundWindow();
        let viewing_this = self.active_id == Some(c.id)
            && !c.parked()
            && IsWindowVisible(self.host) != 0
            && IsIconic(self.host) == 0
            && (fg == self.host || self.is_active_native_dock_window(fg));
        if viewing_this {
            self.wake_badge_timer();
            self.schedule_fast_badge();
        } else {
            let c = &mut self.clients[i];
            if !c.flash {
                c.flash = true;
                c.notify();
                self.update_badges();
            }
            self.sample_client_now(i);
        }
    }

    pub(super) unsafe fn native_dock_event(&mut self, event: u32, hwnd: HWND) -> bool {
        let Some(i) = self.clients.iter().position(|c| {
            c.native_dock.is_some() && (hwnd == c.hwnd || GetWindow(hwnd, GW_OWNER) == c.hwnd)
        }) else {
            return false;
        };
        let is_main = self.clients[i].hwnd == hwnd;
        let is_active = self.active_index() == Some(i);
        let host_live = IsWindowVisible(self.host) != 0 && IsIconic(self.host) == 0;
        let now = Instant::now();
        let (parked, self_move_active, self_hide_active, last_target) = {
            let Some(d) = self.clients[i].native_dock.as_ref() else {
                return true;
            };
            (
                d.parked,
                d.self_move_until.is_some_and(|t| now < t),
                d.self_hide_until.is_some_and(|t| now < t),
                d.last_target_rect,
            )
        };
        let control_guarded = self
            .control_guard
            .is_some_and(|t| t.elapsed() < Duration::from_millis(400));

        if event == self.shell {
            self.handle_client_flash(i);
            return true;
        }
        if matches!(event, EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_FOCUS)
            && is_active
            && !parked
            && host_live
        {
            let fg = GetForegroundWindow();
            if fg == self.host || self.is_active_native_dock_window(fg) {
                let c = &mut self.clients[i];
                let changed = c.clear_transient_unread();
                let unread = c.unread();
                self.tray_flash.acknowledge(c.number);
                if changed {
                    self.update_badges();
                }
                if unread {
                    self.schedule_fast_badge();
                }
            }
        }
        match event {
            EVENT_SYSTEM_FOREGROUND => {
                if parked && is_main {
                    let fg = GetForegroundWindow();
                    if !self_hide_active
                        && !control_guarded
                        && (fg == hwnd || fg == self.clients[i].hwnd)
                    {
                        self.show(Some(i));
                    }
                } else if is_active {
                    self.sync_native_dock_zorder();
                    self.schedule_zorder_settle();
                    self.wake_badge_timer();
                }
            }
            EVENT_OBJECT_FOCUS if is_active && !parked && host_live => {
                let dock_hwnd = self.clients[i].hwnd;
                let fg = GetForegroundWindow();
                if (fg == dock_hwnd || (!fg.is_null() && GetWindow(fg, GW_OWNER) == dock_hwnd))
                    && GetWindow(dock_hwnd, GW_HWNDNEXT) != self.host
                {
                    self.sync_native_dock_zorder();
                    self.schedule_zorder_settle();
                }
            }
            EVENT_OBJECT_NAMECHANGE if is_main => {
                self.wake_badge_timer();
                if let Some(n) = self.clients[i].title_count() {
                    if self.clients[i].set_count(n) {
                        self.update_badges();
                    }
                }
                self.sample_client_now(i);
            }
            EVENT_OBJECT_LOCATIONCHANGE if is_main && !parked && is_active && host_live => {
                if self.dock_pending_park_others
                    && is_dock_ready_on_screen(hwnd, self.clients[i].kind)
                {
                    self.dock_pending_park_others = false;
                    self.park_other_native_docks(i);
                    self.sync_native_dock_zorder();
                    self.schedule_zorder_settle();
                }
                if self.resizing
                    || self.syncing_from_native_dock
                    || IsIconic(hwnd) != 0
                    || (self.dock_refit_retries > 0 && !primary_mouse_down())
                {
                    return true;
                }
                if IsZoomed(hwnd) != 0 {
                    if !control_guarded && !self_move_active {
                        self.control_guard = Some(now);
                        if let Some(d) = self.clients[i].native_dock.as_mut() {
                            d.self_move_until =
                                Some(now + Duration::from_millis(400));
                        }
                        ShowWindowAsync(hwnd, SW_RESTORE);
                        self.toggle_stage_maximize();
                        SetTimer(self.host, DOCK_REFIT_TIMER, DOCK_REFIT_MS, None);
                    }
                    return true;
                }
                let mut dock_wr = RECT::default();
                if GetWindowRect(hwnd, &mut dock_wr) == 0
                    || last_target.is_some_and(|t| rect_eq(t, dock_wr))
                {
                    return true;
                }
                // 拖动聊天窗时不拦截在 self_move_until 内，避免 500ms 延迟；仅对非拖动程序移动守卫。
                if (primary_mouse_down() && !control_guarded)
                    || (!self_move_active && !control_guarded)
                {
                    self.sync_bar_from_dock_rect(i, false);
                }
            }
            EVENT_SYSTEM_MOVESIZEEND if is_main && !parked && is_active && host_live => {
                if !self.resizing && !self.syncing_from_native_dock {
                    self.sync_bar_from_dock_rect(i, true);
                    self.sync_parked_native_dock_sizes();
                    self.sync_native_dock_zorder();
                    self.save_window_rect();
                    desktop::invalidate_host_iconic_thumbnail(self.host);
                }
            }
            EVENT_SYSTEM_MINIMIZESTART if is_main && !parked && is_active => {
                if host_live && !self.dock_restoring_from_iconic && IsIconic(hwnd) != 0 {
                    self.request_host_minimize(true);
                }
            }
            EVENT_SYSTEM_MINIMIZEEND if is_main && is_active => {
                self.dock_restoring_from_iconic = false;
            }
            EVENT_OBJECT_HIDE if is_main => {
                if !self_hide_active {
                    if let Some(d) = self.clients[i].native_dock.as_mut() {
                        d.hidden_by_onechat = false;
                    }
                    emergency::set_native_dock_hidden_by_onechat(hwnd, false);
                }
                if !parked && is_active && !self_hide_active && !control_guarded && host_live {
                    if let Some(d) = self.clients[i].native_dock.as_mut() {
                        d.parked = true;
                        d.self_hide_until = Some(now + Duration::from_millis(SELF_HIDE_GUARD_MS));
                    }
                    self.control_guard = Some(now);
                    self.seam.hide();
                    PostMessageW(self.host, WM_CLOSE, 0, 0);
                }
            }
            EVENT_OBJECT_SHOW if !is_main => {
                if self.dock_pending_park_others
                    && is_active
                    && !parked
                    && self.clients[i].kind == Kind::WeCom
                    && is_dock_ready_on_screen(self.clients[i].hwnd, self.clients[i].kind)
                {
                    self.dock_pending_park_others = false;
                    self.park_other_native_docks(i);
                    self.schedule_zorder_settle();
                }
            }
            EVENT_OBJECT_SHOW if is_main => {
                // 停靠隐藏在途时忽略先前 SW_SHOW 的迟到事件，防止清掉 self_hide_until/hidden_by_onechat。
                if !(parked && self_hide_active) {
                    if let Some(d) = self.clients[i].native_dock.as_mut() {
                        d.hidden_by_onechat = false;
                        d.last_qq_wake = None;
                        d.self_hide_until = None;
                    }
                    emergency::set_native_dock_hidden_by_onechat(hwnd, false);
                }
                self.taskbar_badge.set_tab(hwnd, false);
                if parked && !self_hide_active && !control_guarded {
                    let had_pending = self.clients[i].pending.is_some();
                    self.show(Some(i));
                    if had_pending {
                        self.focus_unread(i, false);
                    }
                } else if !parked && is_active && IsIconic(hwnd) == 0 {
                    self.fit_native_dock();
                    if self.dock_pending_park_others
                        && is_dock_ready_on_screen(hwnd, self.clients[i].kind)
                    {
                        self.dock_pending_park_others = false;
                        self.park_other_native_docks(i);
                    }
                    if self.dock_pending_activate && !self.modal_open && !self.keyboard_focus {
                        let fg = GetForegroundWindow();
                        if fg == self.host || fg == hwnd {
                            activate_native_dock_window(hwnd);
                        }
                        self.dock_pending_activate = false;
                    }
                    self.sync_native_dock_zorder();
                    self.schedule_zorder_settle();
                }
            }
            _ => {}
        }
        true
    }
}

#[test]
fn native_dock_geometry_round_trips_all_clients_and_bar_height() {
    let stage = RECT {
        left: 200,
        top: 100,
        right: 1100,
        bottom: 840,
    };
    let bar = bar_rect_from_stage(stage, 40);
    assert_eq!((bar.left, bar.top, bar.right, bar.bottom), (200, 100, 1100, 140));

    // 企业微信 (0,0,0,0)
    let wecom_ins = client::FrameInsets::default();
    let wecom = native_dock_rect_for_stage(stage, 40, wecom_ins);
    assert_eq!((wecom.left, wecom.top, wecom.right, wecom.bottom), (200, 140, 1100, 840));
    assert!(rect_eq(stage_rect_from_native_dock(wecom, wecom_ins, 40, 696, 560), stage));

    // 微信 (7,0,7,7) DWM 隐形边框
    let wx_ins = client::FrameInsets {
        left: 7,
        top: 0,
        right: 7,
        bottom: 7,
    };
    let wx = native_dock_rect_for_stage(stage, 40, wx_ins);
    assert_eq!((wx.left, wx.top, wx.right, wx.bottom), (193, 140, 1107, 847));
    assert!(rect_eq(stage_rect_from_native_dock(wx, wx_ins, 40, 696, 560), stage));

    // QQ 原生顶层窗口可见边框与 WindowRect 一致 (0,0,0,0)
    let qq_ins = client::FrameInsets::default();
    let qq = native_dock_rect_for_stage(stage, 40, qq_ins);
    assert_eq!((qq.left, qq.top, qq.right, qq.bottom), (200, 140, 1100, 840));
    assert!(rect_eq(stage_rect_from_native_dock(qq, qq_ins, 40, 696, 560), stage));
}

#[test]
fn iconic_thumbnail_preserves_full_stage_aspect_ratio() {
    assert_eq!(compute_iconic_thumbnail_size(1023, 786, 40, 240, 160), (208, 160, 8));
    assert_eq!(compute_iconic_thumbnail_size(1600, 600, 40, 240, 160), (240, 90, 6));
    assert_eq!(compute_iconic_thumbnail_size(600, 1000, 40, 240, 160), (96, 160, 6));
}

#[test]
fn seam_rect_bridges_top_bar_and_client_corners() {
    let stage = RECT {
        left: 200,
        top: 100,
        right: 1100,
        bottom: 840,
    };
    let rounded = seam_rect_for_stage(stage, 40, 96, true);
    assert_eq!((rounded.left, rounded.top, rounded.right, rounded.bottom), (200, 130, 1100, 152));
    let flat = seam_rect_for_stage(stage, 40, 96, false);
    assert_eq!((flat.left, flat.top, flat.right, flat.bottom), (200, 140, 1100, 152));
    let hidpi = seam_rect_for_stage(stage, 60, 144, true);
    assert_eq!((hidpi.left, hidpi.top, hidpi.right, hidpi.bottom), (200, 145, 1100, 178));
    assert_eq!(rgb_to_colorref(0x1B2028), 0x28201B);
    assert_eq!(header_divider_rgb(0xEAEAEA, false), 0xCECECE);
    assert_eq!(header_divider_rgb(0x1B1B1B, true), 0x363636);
}

#[test]
fn native_dock_sync_move_requires_a_visible_normal_window() {
    assert!(should_sync_park_on_hide(true, true, false));
    assert!(!should_sync_park_on_hide(false, true, false));
    assert!(!should_sync_park_on_hide(true, false, false));
    assert!(!should_sync_park_on_hide(true, true, true));

    assert!(should_sync_move_dock_on_show(true, false, false, false, true));
    assert!(!should_sync_move_dock_on_show(false, false, false, false, true));
    assert!(!should_sync_move_dock_on_show(true, true, false, false, true));
    assert!(!should_sync_move_dock_on_show(true, false, true, false, true));
    assert!(!should_sync_move_dock_on_show(true, false, false, true, true));
    assert!(!should_sync_move_dock_on_show(true, false, false, false, false));
}

#[test]
fn native_dock_keeps_iconic_refit_after_restore_prewarm() {
    assert_eq!(dock_iconic_restore(false, false), (false, false));
    assert_eq!(dock_iconic_restore(true, false), (true, true));
    assert_eq!(dock_iconic_restore(true, true), (true, false));
    assert_eq!(dock_iconic_restore(false, true), (true, false));
}

#[test]
fn native_dock_zorder_and_deferred_park_rules() {
    let host = 1usize as HWND;
    let dock = 2usize as HWND;
    let titlebar = 3usize as HWND;
    let other = 4usize as HWND;
    let none = null_mut();

    assert_eq!(
        zorder_action(dock, host, dock, none, other, dock),
        ZOrderAction::LiftHostAfterDock
    );
    assert_eq!(
        zorder_action(dock, host, dock, none, host, other),
        ZOrderAction::None
    );
    assert_eq!(
        zorder_action(titlebar, host, dock, dock, other, none),
        ZOrderAction::LiftHostAfterDock
    );
    assert_eq!(
        zorder_action(titlebar, host, dock, dock, host, none),
        ZOrderAction::None
    );
    assert_eq!(
        zorder_action(host, host, dock, none, none, other),
        ZOrderAction::PlaceDockAfterHost
    );
    assert_eq!(
        zorder_action(host, host, dock, none, none, dock),
        ZOrderAction::None
    );
    assert_eq!(
        zorder_action(other, host, dock, none, other, other),
        ZOrderAction::None
    );
    assert_eq!(
        zorder_action(none, host, dock, none, other, other),
        ZOrderAction::None
    );

    assert!(uses_toolwindow_when_parked(Kind::WeChat));
    assert!(!uses_toolwindow_when_parked(Kind::WeCom));
    assert!(!uses_toolwindow_when_parked(Kind::Qq));

    assert!(should_defer_park_others(false, true, false));
    assert!(should_defer_park_others(false, false, true));
    assert!(should_defer_park_others(false, true, true));
    assert!(!should_defer_park_others(false, false, false));
    assert!(!should_defer_park_others(true, true, false));
    assert!(!should_defer_park_others(true, false, true));
}
