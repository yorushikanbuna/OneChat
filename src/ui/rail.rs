use super::*;
use super::canvas::F_TINY_C;
use windows::Win32::Graphics::Direct2D::{Common::D2D_RECT_F, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE};

pub(super) const RAIL_PAD_TOP: f32 = 10.0;
const RAIL_ROW_H: f32 = 38.0;
pub(super) const RAIL_ROW_STRIDE: f32 = 40.0;
pub(super) const RAIL_FOOT_H: f32 = 28.0;
const RAIL_AV_SIZE: f32 = 30.0;
const RAIL_AV_RAD: f32 = 6.0;

// =========================================================================
// 方案 1 寄生左栏切换层：无边框、无圆角、无投影的 owned popup，精准贴合
// 微信 4.x 与 QQ NT 左侧导航栏中下段纯色空白区，实现 0px 外壳切换体验。
// =========================================================================
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum RailHit {
    #[default]
    None,
    Account(usize),
    NoUnreadReset,
    Add,
    More,
}

struct RailOverlayData {
    host: HWND,
    kind: Kind,
    dark: bool,
    bg_is_dark: bool,
    shown: bool,
    items: Vec<ItemView>,
    active_id: Option<u64>,
    only_unread: bool,
    update_available: bool,
    hovered_rail: bool,
    more_open: bool,
    hover: RailHit,
    pressed: RailHit,
    drag_start: Option<(usize, i32)>,
    drag_active: Option<(usize, usize)>,
    scroll_y: f32,
    canvas: Canvas,
    layered_dc: HDC,
    layered_dib: HBITMAP,
    layered_old: HGDIOBJ,
    layered_bits: *mut u32,
    layered_size: (i32, i32),
}

impl Drop for RailOverlayData {
    fn drop(&mut self) {
        unsafe {
            self.release_layered_buffer();
        }
    }
}

impl RailOverlayData {
    unsafe fn release_layered_buffer(&mut self) {
        if !self.layered_dc.is_null() {
            SelectObject(self.layered_dc, self.layered_old);
            DeleteObject(self.layered_dib);
            DeleteDC(self.layered_dc);
            self.layered_dc = null_mut();
            self.layered_dib = null_mut();
            self.layered_old = null_mut();
            self.layered_bits = null_mut();
            self.layered_size = (0, 0);
        }
    }

    fn max_scroll(&self, h_dip: f32) -> f32 {
        let clip_h = (h_dip - RAIL_PAD_TOP - RAIL_FOOT_H).max(0.0);
        let content_h = if self.items.is_empty() && self.only_unread {
            34.0
        } else {
            self.items.len() as f32 * RAIL_ROW_STRIDE
        };
        (content_h - clip_h).max(0.0)
    }

    fn foot_buttons(&self, w_dip: f32, h_dip: f32) -> ([f32; 4], [f32; 4]) {
        let gap = 4.0;
        let btn = 20.0;
        let total = btn * 2.0 + gap;
        let x0 = ((w_dip - total) / 2.0).round();
        let y0 = (h_dip - 24.0).max(RAIL_PAD_TOP);
        ([x0, y0, btn, btn], [x0 + btn + gap, y0, btn, btn])
    }

    fn hit_test_dip(&self, w_dip: f32, h_dip: f32, x: f32, y: f32) -> RailHit {
        if x < 0.0 || x >= w_dip || y < 0.0 || y >= h_dip {
            return RailHit::None;
        }
        if self.hovered_rail || self.more_open {
            let (add_r, more_r) = self.foot_buttons(w_dip, h_dip);
            if contains(add_r, x, y) {
                return RailHit::Add;
            }
            if contains(more_r, x, y) {
                return RailHit::More;
            }
        }
        let clip_bot = (h_dip - RAIL_FOOT_H).max(RAIL_PAD_TOP);
        if y >= RAIL_PAD_TOP && y < clip_bot {
            if self.items.is_empty() && self.only_unread {
                return RailHit::NoUnreadReset;
            }
            let scroll = self.scroll_y.clamp(0.0, self.max_scroll(h_dip));
            for i in 0..self.items.len() {
                let ry = RAIL_PAD_TOP + i as f32 * RAIL_ROW_STRIDE - scroll;
                if y >= ry && y < ry + RAIL_ROW_H {
                    return RailHit::Account(i);
                }
            }
        }
        RailHit::None
    }

    fn row_dip_rect(&self, w_dip: f32, h_dip: f32, vis_i: usize) -> Option<[f32; 4]> {
        if vis_i >= self.items.len() {
            return None;
        }
        let clip_bot = (h_dip - RAIL_FOOT_H).max(RAIL_PAD_TOP);
        let scroll = self.scroll_y.clamp(0.0, self.max_scroll(h_dip));
        let ry = RAIL_PAD_TOP + vis_i as f32 * RAIL_ROW_STRIDE - scroll;
        if ry + RAIL_ROW_H < RAIL_PAD_TOP || ry > clip_bot {
            return None;
        }
        Some([0.0, ry, w_dip, RAIL_ROW_H])
    }
}

fn pack_screen_pt(pt: POINT) -> isize {
    (((pt.y as u16) as isize) << 16) | ((pt.x as u16) as isize)
}

unsafe fn draw_unread_badge_transparent(
    canvas: &Canvas,
    tile: [f32; 4],
    bound_w: f32,
    count: u32,
    badge_rgb: u32,
) {
    if count > 0 {
        let label = if count > 99 {
            "99+".to_owned()
        } else {
            count.to_string()
        };
        let bw = if label.len() >= 3 {
            24.0
        } else if label.len() == 2 {
            19.0
        } else {
            14.0
        };
        let bh = 14.0;
        let bx = (tile[0] + tile[2] - bw + 5.0).min(bound_w - bw - 1.5).max(1.0);
        let by = (tile[1] - 4.0).max(1.0);
        canvas.fill_a(
            [bx - 0.5, by + 0.5, bw + 1.0, bh + 1.0],
            (bh + 1.0) / 2.0,
            0x000000,
            0.18,
        );
        canvas.fill([bx, by, bw, bh], bh / 2.0, badge_rgb);
        canvas.text(&label, [bx, by - 0.5, bw, bh], F_TINY_C, 0xFFFFFF);
    } else {
        let cx = (tile[0] + tile[2] - 1.0).min(bound_w - 5.0);
        let cy = (tile[1] + 1.5).max(5.0);
        canvas.fill_a([cx - 4.0, cy - 3.0, 8.0, 8.0], 4.0, 0x000000, 0.18);
        canvas.dot(cx, cy, 3.5, badge_rgb);
    }
}

unsafe fn sample_rail_backdrop_dark(
    host: HWND,
    screen_x: i32,
    screen_y: i32,
    fallback_dark: bool,
) -> bool {
    let sx = screen_x + 4;
    let sy = screen_y - 4;
    let hit = WindowFromPoint(POINT { x: sx, y: sy });
    if hit.is_null() || GetAncestor(hit, GA_ROOT) != host {
        return fallback_dark;
    }
    let dc = GetDC(null_mut());
    if dc.is_null() {
        return fallback_dark;
    }
    let pixel = GetPixel(dc, sx, sy);
    ReleaseDC(null_mut(), dc);
    if pixel == CLR_INVALID {
        return fallback_dark;
    }
    let r = pixel & 0xff;
    let g = (pixel >> 8) & 0xff;
    let b = (pixel >> 16) & 0xff;
    let luma = (r * 77 + g * 150 + b * 29) >> 8;
    luma < 128
}

fn rail_items_visually_equal(a: &[ItemView], b: &[ItemView]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(x, y)| {
        let avatar_eq = match (&x.account_avatar, &y.account_avatar) {
            (Some(ax), Some(ay)) => std::sync::Arc::ptr_eq(ax, ay),
            (None, None) => true,
            _ => false,
        };
        x.id == y.id
            && x.kind == y.kind
            && x.tint == y.tint
            && x.badge_mode == y.badge_mode
            && x.avatar_path == y.avatar_path
            && avatar_eq
            && x.badge_text == y.badge_text
            && x.embedded == y.embedded
            && x.unread == y.unread
            && x.count == y.count
    })
}

unsafe fn draw_rail_contents(w: HWND, dc: HDC, pw: i32, ph: i32, dpi: u32, st: &mut RailOverlayData) {
    if !st
        .canvas
        .begin(dc, RECT { left: 0, top: 0, right: pw, bottom: ph }, dpi)
    {
        return;
    }
    let s = 96.0 / dpi.max(96) as f32;
    let (cw, ch) = (pw as f32 * s, ph as f32 * s);
    let accent = kind_accent(st.kind);
    let badge_rgb = 0xFA5151u32;

    let (hairline, hover_wash, active_wash, icon_rgb, outline) = if st.bg_is_dark {
        (
            (0xFFFFFFu32, 0.18f32),
            (0xFFFFFFu32, 0.11f32),
            (0xFFFFFFu32, 0.16f32),
            0xD2D2D2u32,
            (0xFFFFFFu32, 0.16f32),
        )
    } else {
        (
            (0x000000u32, 0.14f32),
            (0x000000u32, 0.07f32),
            (0x000000u32, 0.11f32),
            0x484848u32,
            (0x000000u32, 0.12f32),
        )
    };

    st.canvas.clear_rgba(0.0, 0.0, 0.0, 0.0);
    // 顶部极细半透明分割线，自然融入深/浅/自定义主题客户端左栏。
    st.canvas.fill_a(
        [((cw - 24.0) / 2.0).max(0.0), 4.0, 24.0, 1.0],
        0.0,
        hairline.0,
        hairline.1,
    );

    let clip_h = (ch - RAIL_PAD_TOP - RAIL_FOOT_H).max(0.0);
    st.canvas.active_target().0.PushAxisAlignedClip(
        &D2D_RECT_F {
            left: 0.0,
            top: RAIL_PAD_TOP,
            right: cw,
            bottom: RAIL_PAD_TOP + clip_h,
        },
        D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    );

    let max_scroll = st.max_scroll(ch);
    st.scroll_y = st.scroll_y.clamp(0.0, max_scroll);

    for (idx, item) in st.items.iter().enumerate() {
        let ry = RAIL_PAD_TOP + idx as f32 * RAIL_ROW_STRIDE - st.scroll_y;
        if ry + RAIL_ROW_H < RAIL_PAD_TOP || ry > RAIL_PAD_TOP + clip_h {
            continue;
        }
        let is_active = st.active_id == Some(item.id);
        let is_hover = st.hover == RailHit::Account(idx);
        let is_dragging = st.drag_active.is_some_and(|(from, _)| from == idx);
        let drop_target = st
            .drag_active
            .is_some_and(|(from, to)| from != idx && to == idx);

        if is_active {
            st.canvas
                .fill_a([0.0, ry, cw, RAIL_ROW_H], 0.0, active_wash.0, active_wash.1);
            // 贴左边缘 3px 竖条，严格直角无卷边，颜色随当前客户端（微信绿 / QQ 蓝）。
            st.canvas
                .fill([0.0, ry + 8.0, 3.0, RAIL_ROW_H - 16.0], 0.0, kind_accent(item.kind));
        } else if is_hover {
            st.canvas
                .fill_a([0.0, ry, cw, RAIL_ROW_H], 0.0, hover_wash.0, hover_wash.1);
        }
        if drop_target {
            st.canvas
                .fill([8.0, ry, (cw - 16.0).max(0.0), 2.0], 0.0, accent);
        }

        let av_x = ((cw - RAIL_AV_SIZE) / 2.0).round();
        let av_y = (ry + (RAIL_ROW_H - RAIL_AV_SIZE) / 2.0).round();
        let tile = [av_x, av_y, RAIL_AV_SIZE, RAIL_AV_SIZE];
        let alpha = if is_dragging {
            0.48
        } else if is_active || is_hover {
            1.0
        } else {
            0.86
        };
        st.canvas.draw_item_avatar(item, tile, RAIL_AV_SIZE, alpha);
        st.canvas.stroke_a(
            [av_x + 0.5, av_y + 0.5, RAIL_AV_SIZE - 1.0, RAIL_AV_SIZE - 1.0],
            RAIL_AV_RAD - 0.5,
            1.0,
            outline.0,
            outline.1,
        );

        // 右下角平台微标：使用轻薄圆角白衬底 + 细描边，避免在透明层上出现不透明背景方块。
        let pb = 12.0;
        let px = av_x + RAIL_AV_SIZE - pb + 3.0;
        let py = av_y + RAIL_AV_SIZE - pb + 3.0;
        st.canvas
            .fill_a([px - 1.0, py - 1.0, pb + 2.0, pb + 2.0], 3.5, 0xFFFFFF, 0.90);
        st.canvas
            .stroke_a([px - 1.0, py - 1.0, pb + 2.0, pb + 2.0], 3.5, 0.75, 0x000000, 0.14);
        st.canvas.draw_platform_badge(px, py, pb, item.kind);

        if !item.embedded {
            let mark = [av_x + RAIL_AV_SIZE - 10.0, av_y - 4.0, 14.0, 14.0];
            st.canvas.fill_a(mark, 7.0, 0x202020, 0.80);
            st.canvas.text("↗", mark, F_TINY_C, 0xFFFFFF);
        } else if item.unread {
            draw_unread_badge_transparent(&st.canvas, tile, cw, item.count, badge_rgb);
        }
    }

    if st.items.is_empty() && st.only_unread {
        let rr = [6.0, RAIL_PAD_TOP + 2.0, (cw - 12.0).max(0.0), 30.0];
        if st.hover == RailHit::NoUnreadReset {
            st.canvas.fill_a(rr, 5.0, hover_wash.0, hover_wash.1);
        }
        st.canvas.text("✓", rr, F_SUB_C, icon_rgb);
    }

    st.canvas.active_target().0.PopAxisAlignedClip();

    // + 与 ⋯ 仅在鼠标悬停于切换层或菜单展开时显现，默认完全隐藏保持极简。
    if st.hovered_rail || st.more_open {
        let (add_r, more_r) = st.foot_buttons(cw, ch);
        if st.hover == RailHit::Add || st.pressed == RailHit::Add {
            st.canvas.fill_a(add_r, 4.0, hover_wash.0, hover_wash.1);
        }
        let acx = add_r[0] + add_r[2] / 2.0;
        let acy = add_r[1] + add_r[3] / 2.0;
        st.canvas.line(acx - 4.5, acy, acx + 4.5, acy, 1.5, icon_rgb);
        st.canvas.line(acx, acy - 4.5, acx, acy + 4.5, 1.5, icon_rgb);

        if st.hover == RailHit::More || st.pressed == RailHit::More || st.more_open {
            st.canvas.fill_a(more_r, 4.0, hover_wash.0, hover_wash.1);
        }
        let mcx = more_r[0] + more_r[2] / 2.0;
        let mcy = more_r[1] + more_r[3] / 2.0;
        for dx in [-4.5f32, 0.0, 4.5] {
            st.canvas.dot(mcx + dx, mcy, 1.25, icon_rgb);
        }
        if st.update_available {
            st.canvas.dot(more_r[0] + more_r[2] - 3.0, more_r[1] + 3.0, 2.2, badge_rgb);
        }
    }

    st.canvas.finish(w);
}

unsafe fn render_rail_layered(w: HWND, st: &mut RailOverlayData, pos_size: Option<[i32; 4]>) {
    let (x, y, pw, ph) = if let Some(ps) = pos_size {
        (ps[0], ps[1], ps[2], ps[3])
    } else {
        let mut wr = RECT::default();
        if GetWindowRect(w, &mut wr) == 0 {
            return;
        }
        (wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top)
    };
    if pw <= 0 || ph <= 0 {
        return;
    }
    if st.layered_size != (pw, ph) || st.layered_dc.is_null() {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: pw,
                biHeight: -ph,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr = null_mut();
        let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        if dib.is_null() || ptr.is_null() {
            if !dib.is_null() {
                DeleteObject(dib as _);
            }
            DeleteDC(dc);
            return;
        }
        let old = SelectObject(dc, dib);
        if old.is_null() {
            DeleteObject(dib);
            DeleteDC(dc);
            return;
        }
        st.release_layered_buffer();
        st.layered_dc = dc;
        st.layered_dib = dib;
        st.layered_old = old;
        st.layered_bits = ptr.cast();
        st.layered_size = (pw, ph);
    }
    let dc = st.layered_dc;
    let pixel_count = pw as usize * ph as usize;
    std::ptr::write_bytes(st.layered_bits, 0, pixel_count);

    let dpi = GetDpiForWindow(if !st.host.is_null() { st.host } else { w }).max(96);
    draw_rail_contents(w, dc, pw, ph, dpi, st);
    GdiFlush();

    // alpha==0 会让 Win32 命中测试穿透到底层客户端；补 alpha=1（0.39% 肉眼全透明）保证悬停/点击/滚轮可靠命中。
    let pixels = std::slice::from_raw_parts_mut(st.layered_bits, pixel_count);
    for px in pixels {
        if (*px & 0xFF00_0000) == 0 {
            *px = 0x0100_0000;
        }
    }

    let dst = POINT { x, y };
    let size = SIZE { cx: pw, cy: ph };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(w, null_mut(), &dst, &size, dc, &src, 0, &blend, ULW_ALPHA);
}

unsafe extern "system" fn rail_overlay_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut RailOverlayData;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
        WM_WINDOWPOSCHANGING => {
            if !st.shown {
                let pos = &mut *(lp as *mut WINDOWPOS);
                pos.flags = (pos.flags & !SWP_SHOWWINDOW) | SWP_HIDEWINDOW;
            }
            return 0;
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lp & 0xffff) as i16 as i32,
                y: ((lp >> 16) & 0xffff) as i16 as i32,
            };
            ScreenToClient(w, &mut pt);
            let dpi = GetDpiForWindow(w).max(96) as i32;
            let border = scale(4, dpi).max(4);
            if !st.host.is_null() && IsZoomed(st.host) == 0 && pt.x >= 0 && pt.x < border {
                return HTLEFT as isize;
            }
            return HTCLIENT as isize;
        }
        WM_SETCURSOR => {
            if (lp & 0xffff) as u32 == HTLEFT {
                SetCursor(LoadCursorW(null_mut(), IDC_SIZEWE));
                return 1;
            }
            return DefWindowProcW(w, m, wp, lp);
        }
        WM_NCLBUTTONDOWN if wp == HTLEFT as usize => {
            if !st.host.is_null() && IsWindow(st.host) != 0 {
                ReleaseCapture();
                SendMessageW(st.host, WM_SYSCOMMAND, (SC_SIZE | 1) as usize, lp);
            }
            return 0;
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(w, &mut ps);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => return 0,
        WM_MOUSEMOVE => {
            let mut ev = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: w,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut ev);
            let r = rect(w);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let (cw, ch) = (r.right as f32 * 96.0 / dpi, r.bottom as f32 * 96.0 / dpi);
            let px = (lp & 0xffff) as i16 as i32;
            let py = ((lp >> 16) & 0xffff) as i16 as i32;
            let hit = st.hit_test_dip(cw, ch, px as f32 * 96.0 / dpi, py as f32 * 96.0 / dpi);
            let mut dirty = false;
            if !st.hovered_rail {
                st.hovered_rail = true;
                dirty = true;
            }
            if let Some((from_idx, start_y)) = st.drag_start {
                if GetCapture() == w && !st.only_unread && (py - start_y).abs() > 4 {
                    if let RailHit::Account(to_idx) = hit {
                        if st.drag_active != Some((from_idx, to_idx)) {
                            st.drag_active = Some((from_idx, to_idx));
                            dirty = true;
                        }
                    }
                }
            }
            if st.hover != hit {
                let prev_acc = match st.hover {
                    RailHit::Account(i) => Some(i),
                    _ => None,
                };
                let next_acc = match hit {
                    RailHit::Account(i) => Some(i),
                    _ => None,
                };
                st.hover = hit;
                dirty = true;
                if prev_acc != next_acc && !st.host.is_null() {
                    PostMessageW(st.host, RAIL_HOVER, next_acc.unwrap_or(usize::MAX), 0);
                }
            }
            if dirty {
                render_rail_layered(w, st, None);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            let mut dirty = false;
            if st.hovered_rail {
                st.hovered_rail = false;
                dirty = true;
            }
            if st.hover != RailHit::None {
                let had_acc = matches!(st.hover, RailHit::Account(_));
                st.hover = RailHit::None;
                dirty = true;
                if had_acc && !st.host.is_null() {
                    PostMessageW(st.host, RAIL_HOVER, usize::MAX, 0);
                }
            }
            if dirty {
                render_rail_layered(w, st, None);
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            let r = rect(w);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let (cw, ch) = (r.right as f32 * 96.0 / dpi, r.bottom as f32 * 96.0 / dpi);
            let px = (lp & 0xffff) as i16 as i32;
            let py = ((lp >> 16) & 0xffff) as i16 as i32;
            let hit = st.hit_test_dip(cw, ch, px as f32 * 96.0 / dpi, py as f32 * 96.0 / dpi);
            st.pressed = hit;
            if let RailHit::Account(idx) = hit {
                st.drag_start = Some((idx, py));
                SetCapture(w);
            } else if hit != RailHit::None {
                SetCapture(w);
            }
            render_rail_layered(w, st, None);
            return 0;
        }
        WM_LBUTTONUP => {
            let r = rect(w);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let (cw, ch) = (r.right as f32 * 96.0 / dpi, r.bottom as f32 * 96.0 / dpi);
            let px = (lp & 0xffff) as i16 as i32;
            let py = ((lp >> 16) & 0xffff) as i16 as i32;
            let hit = st.hit_test_dip(cw, ch, px as f32 * 96.0 / dpi, py as f32 * 96.0 / dpi);
            let pressed = std::mem::replace(&mut st.pressed, RailHit::None);
            let drag_start = st.drag_start.take();
            let drag_active = st.drag_active.take();
            if GetCapture() == w {
                ReleaseCapture();
            }
            if !st.host.is_null() {
                if let Some((from_idx, to_idx)) = drag_active {
                    if !st.only_unread && from_idx != to_idx {
                        PostMessageW(st.host, RAIL_REORDER, from_idx, to_idx as isize);
                    }
                } else if let Some((from_idx, _)) = drag_start {
                    if hit == RailHit::Account(from_idx) {
                        PostMessageW(st.host, RAIL_SELECT, from_idx, 0);
                    }
                } else if pressed == hit {
                    match hit {
                        RailHit::Add => {
                            PostMessageW(st.host, RAIL_ADD, 0, 0);
                        }
                        RailHit::More => {
                            let (_, more_r) = st.foot_buttons(cw, ch);
                            let mut pt = POINT {
                                x: ((more_r[0] + more_r[2]) * dpi / 96.0).round() as i32,
                                y: (more_r[1] * dpi / 96.0).round() as i32,
                            };
                            ClientToScreen(w, &mut pt);
                            PostMessageW(st.host, RAIL_MORE, 0, pack_screen_pt(pt));
                        }
                        RailHit::NoUnreadReset => {
                            PostMessageW(st.host, RAIL_RESET_FILTER, 0, 0);
                        }
                        _ => {}
                    }
                }
            }
            render_rail_layered(w, st, None);
            return 0;
        }
        WM_RBUTTONUP => {
            let r = rect(w);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let (cw, ch) = (r.right as f32 * 96.0 / dpi, r.bottom as f32 * 96.0 / dpi);
            let px = (lp & 0xffff) as i16 as i32;
            let py = ((lp >> 16) & 0xffff) as i16 as i32;
            let hit = st.hit_test_dip(cw, ch, px as f32 * 96.0 / dpi, py as f32 * 96.0 / dpi);
            let mut pt = POINT { x: px, y: py };
            ClientToScreen(w, &mut pt);
            let target = match hit {
                RailHit::Account(idx) => idx,
                _ => usize::MAX,
            };
            if !st.host.is_null() {
                PostMessageW(st.host, RAIL_RCLICK, target, pack_screen_pt(pt));
            }
            return 0;
        }
        WM_CAPTURECHANGED => {
            st.pressed = RailHit::None;
            st.drag_start = None;
            st.drag_active = None;
            render_rail_layered(w, st, None);
            return 0;
        }
        WM_MOUSEWHEEL => {
            let r = rect(w);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let ch = r.bottom as f32 * 96.0 / dpi;
            let max_scroll = st.max_scroll(ch);
            if max_scroll > 0.0 {
                let delta = ((wp >> 16) as i16) as f32;
                st.scroll_y = (st.scroll_y - delta * 0.35).clamp(0.0, max_scroll);
                render_rail_layered(w, st, None);
            }
            return 0;
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(w, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, m, wp, lp)
}

pub struct RailOverlay {
    hwnd: HWND,
    last_rect: Option<[i32; 4]>,
    last_kind: Option<Kind>,
    last_count: usize,
    last_only_unread: bool,
}

impl RailOverlay {
    pub fn new() -> Self {
        Self {
            hwnd: null_mut(),
            last_rect: None,
            last_kind: None,
            last_count: 0,
            last_only_unread: false,
        }
    }

    unsafe fn ensure_created(&mut self, host: HWND, kind: Kind, dark: bool) -> bool {
        if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
            return true;
        }
        let Ok(canvas) = Canvas::new_premul() else {
            return false;
        };
        let module = GetModuleHandleW(null());
        let cls = w!("OneChat.RailOverlay");
        let wc = WNDCLASSW {
            hInstance: module,
            lpfnWndProc: Some(rail_overlay_proc),
            lpszClassName: cls,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let data = Box::into_raw(Box::new(RailOverlayData {
            host,
            kind,
            dark,
            bg_is_dark: dark,
            shown: false,
            items: Vec::new(),
            active_id: None,
            only_unread: false,
            update_available: false,
            hovered_rail: false,
            more_open: false,
            hover: RailHit::None,
            pressed: RailHit::None,
            drag_start: None,
            drag_active: None,
            scroll_y: 0.0,
            canvas,
            layered_dc: null_mut(),
            layered_dib: null_mut(),
            layered_old: null_mut(),
            layered_bits: null_mut(),
            layered_size: (0, 0),
        }));
        let w = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            cls,
            w!("账号切换"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            host,
            null_mut(),
            module,
            null(),
        );
        if w.is_null() {
            drop(Box::from_raw(data));
            return false;
        }
        SetWindowLongPtrW(w, GWLP_USERDATA, data as isize);
        client::disable_window_ime_tsf(w);
        apply_flat_overlay_window(w, dark);
        self.hwnd = w;
        self.last_rect = None;
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn sync(
        &mut self,
        host: HWND,
        visible: bool,
        kind: Kind,
        dark: bool,
        modal_open: bool,
        items: &[ItemView],
        active_id: Option<u64>,
        only_unread: bool,
        update_available: bool,
    ) {
        if !visible || modal_open || IsWindowVisible(host) == 0 || IsIconic(host) != 0 {
            self.hide();
            return;
        }
        if !self.ensure_created(host, kind, dark) {
            return;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut RailOverlayData;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        let cr = rect(host);
        let dpi = GetDpiForWindow(host).max(96) as i32;
        let ch_dip = (cr.bottom - cr.top).max(1) as f32 * 96.0 / dpi as f32;
        let dip_r = compute_rail_overlay_dip_rect(ch_dip, kind, items.len(), only_unread);
        let px_r = dip_to_px_rect(dip_r, dpi);
        let mut tl = POINT { x: px_r.left, y: px_r.top };
        ClientToScreen(host, &mut tl);
        let target = [tl.x, tl.y, (px_r.right - px_r.left).max(1), (px_r.bottom - px_r.top).max(1)];
        let need_show = IsWindowVisible(self.hwnd) == 0;
        let geometry_or_theme_changed =
            need_show || st.dark != dark || st.kind != kind || self.last_rect != Some(target);
        let content_changed = st.active_id != active_id
            || st.only_unread != only_unread
            || st.update_available != update_available
            || !rail_items_visually_equal(&st.items, items);
        if !geometry_or_theme_changed && !content_changed {
            return;
        }
        if st.dark != dark {
            st.dark = dark;
            apply_flat_overlay_window(self.hwnd, dark);
        }
        st.host = host;
        st.kind = kind;
        st.shown = true;
        st.items = items.to_vec();
        st.active_id = active_id;
        st.only_unread = only_unread;
        st.update_available = update_available;
        self.last_kind = Some(kind);
        self.last_count = items.len();
        self.last_only_unread = only_unread;
        if geometry_or_theme_changed {
            st.bg_is_dark = sample_rail_backdrop_dark(
                host,
                target[0],
                target[1],
                if need_show { dark } else { st.bg_is_dark },
            );
        }
        render_rail_layered(self.hwnd, st, Some(target));
        if need_show {
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.last_rect = Some(target);
    }

    pub unsafe fn sync_pos(&mut self, host: HWND) {
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 || IsWindowVisible(self.hwnd) == 0 {
            return;
        }
        let Some(kind) = self.last_kind else {
            return;
        };
        if IsWindowVisible(host) == 0 || IsIconic(host) != 0 {
            self.hide();
            return;
        }
        let cr = rect(host);
        let dpi = GetDpiForWindow(host).max(96) as i32;
        let ch_dip = (cr.bottom - cr.top).max(1) as f32 * 96.0 / dpi as f32;
        let dip_r = compute_rail_overlay_dip_rect(ch_dip, kind, self.last_count, self.last_only_unread);
        let px_r = dip_to_px_rect(dip_r, dpi);
        let mut tl = POINT { x: px_r.left, y: px_r.top };
        ClientToScreen(host, &mut tl);
        let target = [tl.x, tl.y, (px_r.right - px_r.left).max(1), (px_r.bottom - px_r.top).max(1)];
        if self.last_rect != Some(target) {
            let size_same = self
                .last_rect
                .is_some_and(|prev| prev[2] == target[2] && prev[3] == target[3]);
            if size_same {
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    target[0],
                    target[1],
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            } else {
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut RailOverlayData;
                if !ptr.is_null() {
                    render_rail_layered(self.hwnd, &mut *ptr, Some(target));
                }
            }
            self.last_rect = Some(target);
        }
    }

    pub unsafe fn set_more_open(&mut self, open: bool) {
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            return;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut RailOverlayData;
        if ptr.is_null() {
            return;
        }
        let st = &mut *ptr;
        st.more_open = open;
        if !open {
            let mut pt = POINT::default();
            let mut wr = RECT::default();
            if GetCursorPos(&mut pt) != 0 && GetWindowRect(self.hwnd, &mut wr) != 0 {
                st.hovered_rail = pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom;
            } else {
                st.hovered_rail = false;
            }
            if !st.hovered_rail {
                st.hover = RailHit::None;
            }
        }
        render_rail_layered(self.hwnd, st, None);
    }

    pub unsafe fn item_screen_rect(&self, vis_i: usize) -> Option<RECT> {
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 || IsWindowVisible(self.hwnd) == 0 {
            return None;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut RailOverlayData;
        if ptr.is_null() {
            return None;
        }
        let st = &*ptr;
        let r = rect(self.hwnd);
        let dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
        let (cw, ch) = (r.right as f32 * 96.0 / dpi as f32, r.bottom as f32 * 96.0 / dpi as f32);
        let dip_r = st.row_dip_rect(cw, ch, vis_i)?;
        let mut px_r = dip_to_px_rect(dip_r, dpi);
        let mut tl = POINT { x: px_r.left, y: px_r.top };
        let mut br = POINT { x: px_r.right, y: px_r.bottom };
        ClientToScreen(self.hwnd, &mut tl);
        ClientToScreen(self.hwnd, &mut br);
        px_r.left = tl.x;
        px_r.top = tl.y;
        px_r.right = br.x;
        px_r.bottom = br.y;
        Some(px_r)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub unsafe fn raise_above_host(&self) {
        if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 && IsWindowVisible(self.hwnd) != 0 {
            SetWindowPos(
                self.hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub unsafe fn hide(&mut self) {
        self.last_rect = None;
        if self.hwnd.is_null() {
            return;
        }
        if IsWindow(self.hwnd) == 0 {
            self.hwnd = null_mut();
            return;
        }
        let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut RailOverlayData;
        if !ptr.is_null() {
            let st = &mut *ptr;
            st.shown = false;
            st.hovered_rail = false;
            st.hover = RailHit::None;
            st.pressed = RailHit::None;
            st.drag_start = None;
            st.drag_active = None;
        }
        if IsWindowVisible(self.hwnd) != 0 {
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for RailOverlay {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

#[test]
fn rail_overlay_geometry_respects_safe_zones() {
    for (kind, expect_w) in [(Kind::WeChat, 57.0f32), (Kind::Qq, 50.0f32)] {
        let surf = rail_surface(kind, false);
        for (h, count) in [(770.0, 2), (770.0, 4), (560.0, 2), (560.0, 8)] {
            let r = compute_rail_overlay_dip_rect(h, kind, count, false);
            assert_eq!(r[0], 0.0);
            assert_eq!(r[2], expect_w);
            assert!(r[1] >= surf.top_safe_dip, "top overlaps client icons: {r:?} (h={h}, n={count})");
            assert!(
                r[1] + r[3] <= h - surf.bot_reserve_dip + 0.01,
                "bottom overlaps client icons: {r:?} (h={h}, n={count})"
            );
            assert!(r[3] >= 44.0, "rail height collapsed too small: {r:?}");
        }
    }
    assert_eq!(kind_accent(Kind::WeChat), 0x07C160);
    assert_eq!(kind_accent(Kind::Qq), 0x0099FF);
}

#[test]
fn transparent_rail_overlay_premul_alpha_and_accents() {
    unsafe {
        let canvas = Canvas::new_premul().expect("Canvas::new_premul failed");
        let (pw, ph) = (50i32, 118i32);
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: pw,
                biHeight: -ph,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr = null_mut();
        let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        assert!(!dib.is_null() && !ptr.is_null());
        let old = SelectObject(dc, dib as _);
        let byte_len = (pw * ph * 4) as usize;
        std::ptr::write_bytes(ptr.cast::<u8>(), 0, byte_len);

        let dummy = CreateWindowExW(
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
        let mut st = RailOverlayData {
            host: null_mut(),
            kind: Kind::Qq,
            dark: false,
            bg_is_dark: false,
            shown: true,
            items: vec![ItemView {
                id: 1,
                kind: Kind::Qq,
                tint: TONES[1],
                badge_mode: desktop::BadgeMode::Initial,
                avatar_path: None,
                account_avatar: None,
                pid: 1,
                name: "QQ 1".into(),
                status: "QQ · 已接入".into(),
                badge_text: "Q1".into(),
                embedded: true,
                failed: None,
                unread: false,
                count: 0,
                preview: None,
            }],
            active_id: Some(1),
            only_unread: false,
            update_available: false,
            hovered_rail: true,
            more_open: false,
            hover: RailHit::None,
            pressed: RailHit::None,
            drag_start: None,
            drag_active: None,
            scroll_y: 0.0,
            canvas,
            layered_dc: null_mut(),
            layered_dib: null_mut(),
            layered_old: null_mut(),
            layered_bits: null_mut(),
            layered_size: (0, 0),
        };
        draw_rail_contents(dummy, dc, pw, ph, 96, &mut st);
        GdiFlush();
        let pixels = std::slice::from_raw_parts_mut(ptr.cast::<u32>(), (pw * ph) as usize);
        for px in pixels.iter_mut() {
            if (*px & 0xFF00_0000) == 0 {
                *px = 0x0100_0000;
            }
        }
        // 空白角落必须为 alpha=1 且 RGB=0（视觉全透明但可命中鼠标）。
        assert_eq!(pixels[0], 0x0100_0000);
        // 第 0 行 (ry=10..48) 左侧 3px 激活条中点 (x=1, y=29) 必须是 QQ 蓝 #0099FF 且全不透明。
        assert_eq!(pixels[(29 * pw + 1) as usize], 0xFF00_99FF);

        // 切微信 + 深色背景：底部 `+` 图标必须切换为浅色像素。
        st.kind = Kind::WeChat;
        st.bg_is_dark = true;
        st.items[0].kind = Kind::WeChat;
        std::ptr::write_bytes(ptr.cast::<u8>(), 0, byte_len);
        draw_rail_contents(dummy, dc, pw, ph, 96, &mut st);
        GdiFlush();
        let pixels_wx = std::slice::from_raw_parts(ptr.cast::<u32>(), (pw * ph) as usize);
        assert_eq!(pixels_wx[(29 * pw + 1) as usize], 0xFF07_C160);
        // 底部 `+` 按钮中心附近存在浅色图标像素（icon_rgb = 0xD2D2D2）。
        let mut saw_light_icon = false;
        for y in (ph - 24)..(ph - 4) {
            for x in 3..(pw - 3) {
                let p = pixels_wx[(y * pw + x) as usize];
                let r = (p >> 16) & 0xff;
                let g = (p >> 8) & 0xff;
                let b = p & 0xff;
                if r > 180 && g > 180 && b > 180 {
                    saw_light_icon = true;
                }
            }
        }
        assert!(saw_light_icon, "dark backdrop should render light hover icons");

        DestroyWindow(dummy);
        SelectObject(dc, old);
        DeleteObject(dib as _);
        DeleteDC(dc);
    }
}
