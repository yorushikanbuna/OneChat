use super::*;
use super::discover::window_kind;

#[inline]
fn lanczos3(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1e-5 {
        1.0
    } else if ax >= 3.0 {
        0.0
    } else {
        let px = std::f32::consts::PI * ax;
        (px.sin() / px) * ((px / 3.0).sin() / (px / 3.0))
    }
}

// 仅保留头像内的原始像素，绘制时直接采样到当前 DPI 的物理尺寸。
#[derive(PartialEq)]
pub struct Avatar {
    side: usize,
    pixels: Vec<u8>,
}

pub(crate) fn extract_avatar(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    ox: usize,
    oy: usize,
    rw: usize,
    rh: usize,
    kind: Kind,
) -> Option<Avatar> {
    if rw < 12 || rh < 12 || ox + rw > src_w || oy + rh > src_h || src.len() < src_w * src_h * 4 {
        return None;
    }
    let sample_px = |x: usize, y: usize| -> [u8; 3] {
        let p = (y * src_w + x) * 4;
        [src[p], src[p + 1], src[p + 2]]
    };
    let (mut l, mut t, mut r, mut b) = (ox, oy, ox + rw, oy + rh);
    // 矩形头像按导航区底色裁去均匀外边。QQ 圆形头像保留完整边缘。
    if kind != Kind::Qq {
        let nav_bg = sample_px(ox, oy);
        let is_bg = |x: usize, y: usize| -> bool {
            let c = sample_px(x, y);
            c[0].abs_diff(nav_bg[0]) <= 10
                && c[1].abs_diff(nav_bg[1]) <= 10
                && c[2].abs_diff(nav_bg[2]) <= 10
        };
        let max_tx = (rw * 22) / 100;
        let max_ty = (rh * 22) / 100;
        while l - ox < max_tx && r - l > 12 && (t..b).all(|y| is_bg(l, y)) {
            l += 1;
        }
        while (ox + rw) - r < max_tx && r - l > 12 && (t..b).all(|y| is_bg(r - 1, y)) {
            r -= 1;
        }
        while t - oy < max_ty && b - t > 12 && (l..r).all(|x| is_bg(x, t)) {
            t += 1;
        }
        while (oy + rh) - b < max_ty && b - t > 12 && (l..r).all(|x| is_bg(x, b - 1)) {
            b -= 1;
        }
    }
    let cw = r - l;
    let ch = b - t;

    // 内部有效像素方差检查，过滤未渲染黑块或纯色空白
    let (mut min_l, mut max_l, mut any_nonzero) = (255u8, 0u8, false);
    let pad_x = (cw / 5).max(1);
    let pad_y = (ch / 5).max(1);
    for y in (t + pad_y)..(b - pad_y).max(t + pad_y + 1) {
        for x in (l + pad_x)..(r - pad_x).max(l + pad_x + 1) {
            let c = sample_px(x, y);
            if (c[0] | c[1] | c[2]) != 0 {
                any_nonzero = true;
            }
            let luma = ((c[2] as u32 * 77 + c[1] as u32 * 150 + c[0] as u32 * 29) >> 8) as u8;
            min_l = min_l.min(luma);
            max_l = max_l.max(luma);
        }
    }
    if !any_nonzero || max_l.saturating_sub(min_l) < 12 {
        return None;
    }

    let side = cw.min(ch);
    l += (cw - side) / 2;
    t += (ch - side) / 2;
    let mut pixels = Vec::with_capacity(side * side * 4);
    for y in 0..side {
        let start = ((t + y) * src_w + l) * 4;
        pixels.extend_from_slice(&src[start..start + side * 4]);
    }
    if kind == Kind::Qq {
        // 24px 顶栏头像的状态圆点中心约 (20,20)，直径 10px。
        // 用左上方已有效的相邻像素均值柔化填补遮挡区，避免硬复制条纹或混入状态色。
        let center = side as f32 * (20.0 / 24.0);
        let radius = side as f32 * (5.0 / 24.0) + 0.8;
        let in_dot = |x: usize, y: usize| -> bool {
            (x as f32 + 0.5 - center).hypot(y as f32 + 0.5 - center) <= radius
        };
        for y in side / 2..side {
            for x in side / 2..side {
                if in_dot(x, y) {
                    let diag = ((y - 1) * side + (x - 1)) * 4;
                    let left = (y * side + (x - 1)) * 4;
                    let top = ((y - 1) * side + x) * 4;
                    let dst = (y * side + x) * 4;
                    for ch_i in 0..3 {
                        let sum = pixels[diag + ch_i] as u32 * 2
                            + pixels[left + ch_i] as u32
                            + pixels[top + ch_i] as u32;
                        pixels[dst + ch_i] = ((sum + 2) / 4) as u8;
                    }
                    pixels[dst + 3] = pixels[diag + 3];
                }
            }
        }
    }
    Some(Avatar { side, pixels })
}

impl Avatar {
    pub fn is_achromatic(&self) -> bool {
        if self.side == 0 || self.pixels.len() < self.side * self.side * 4 {
            return true;
        }
        let pad = (self.side / 5).max(1).min(self.side / 2);
        let end = self.side.saturating_sub(pad).max(pad + 1).min(self.side);
        let (mut total, mut colorful) = (0usize, 0usize);
        for y in pad..end {
            for x in pad..end {
                let p = (y * self.side + x) * 4;
                let b = self.pixels[p];
                let g = self.pixels[p + 1];
                let r = self.pixels[p + 2];
                total += 1;
                if r.max(g).max(b) - r.min(g).min(b) > 14 {
                    colorful += 1;
                }
            }
        }
        total == 0 || colorful * 20 <= total
    }

    pub fn rounded_square(&self, dim: usize, radius_ratio: f32) -> Vec<u8> {
        let src_w = self.side;
        let src = &self.pixels;
        // 24px 等小尺寸 QQ 头像不额外裁边以免损失细节；微信 36px+ 继续轻裁 4% 去除原生圆角底边。
        let side = if src_w <= 28 {
            src_w as f32
        } else {
            src_w as f32 * 0.96
        };
        let inset = (src_w as f32 - side) * 0.5;
        let center = dim as f32 * 0.5;
        let half = center - 0.5;
        let r = (dim as f32 * radius_ratio).clamp(2.0, half);
        let inner_half = (half - r).max(0.0);
        let last = src_w as isize - 1;
        let mut rgb_buf = vec![[0.0f32; 3]; dim * dim];
        let mut masks = vec![0.0f32; dim * dim];

        for y in 0..dim {
            let sy = inset + (y as f32 + 0.5) * side / dim as f32 - 0.5;
            let iy = sy.floor() as isize;
            let mut wy = [0.0f32; 6];
            let mut wy_sum = 0.0f32;
            for k in -2..=3 {
                let w = lanczos3(sy - (iy + k) as f32);
                wy[(k + 2) as usize] = w;
                wy_sum += w;
            }
            if wy_sum.abs() > 1e-6 {
                for w in &mut wy {
                    *w /= wy_sum;
                }
            }
            for x in 0..dim {
                let qx = (x as f32 + 0.5 - center).abs() - inner_half;
                let qy = (y as f32 + 0.5 - center).abs() - inner_half;
                let sdf = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
                let mask = (0.5 - sdf).clamp(0.0, 1.0);
                masks[y * dim + x] = mask;
                if mask <= 0.0 {
                    continue;
                }
                let sx = inset + (x as f32 + 0.5) * side / dim as f32 - 0.5;
                let ix = sx.floor() as isize;
                let mut wx = [0.0f32; 6];
                let mut wx_sum = 0.0f32;
                for k in -2..=3 {
                    let w = lanczos3(sx - (ix + k) as f32);
                    wx[(k + 2) as usize] = w;
                    wx_sum += w;
                }
                if wx_sum.abs() > 1e-6 {
                    for w in &mut wx {
                        *w /= wx_sum;
                    }
                }
                let mut acc = [0.0f32; 3];
                for dy in 0..6usize {
                    let yy = (iy + dy as isize - 2).clamp(0, last) as usize;
                    let w_row = wy[dy];
                    let mut row_acc = [0.0f32; 3];
                    for dx in 0..6usize {
                        let xx = (ix + dx as isize - 2).clamp(0, last) as usize;
                        let p = (yy * src_w + xx) * 4;
                        let w_col = wx[dx];
                        row_acc[0] += src[p] as f32 * w_col;
                        row_acc[1] += src[p + 1] as f32 * w_col;
                        row_acc[2] += src[p + 2] as f32 * w_col;
                    }
                    acc[0] += row_acc[0] * w_row;
                    acc[1] += row_acc[1] * w_row;
                    acc[2] += row_acc[2] * w_row;
                }
                let x0 = ix.clamp(0, last) as usize;
                let x1 = (ix + 1).clamp(0, last) as usize;
                let y0 = iy.clamp(0, last) as usize;
                let y1 = (iy + 1).clamp(0, last) as usize;
                for ch_i in 0..3 {
                    let s00 = src[(y0 * src_w + x0) * 4 + ch_i] as f32;
                    let s10 = src[(y0 * src_w + x1) * 4 + ch_i] as f32;
                    let s01 = src[(y1 * src_w + x0) * 4 + ch_i] as f32;
                    let s11 = src[(y1 * src_w + x1) * 4 + ch_i] as f32;
                    let lo = s00.min(s10).min(s01).min(s11) - 4.0;
                    let hi = s00.max(s10).max(s01).max(s11) + 4.0;
                    acc[ch_i] = acc[ch_i].clamp(lo, hi).clamp(0.0, 255.0);
                }
                rgb_buf[y * dim + x] = acc;
            }
        }

        // 小图放大时（如 QQ 24→30px）叠加轻量抗振铃锐化，按亮度差调制以保留肤色与线条质感。
        let upscale = dim > src_w;
        let mut out = vec![0u8; dim * dim * 4];
        for y in 0..dim {
            for x in 0..dim {
                let idx = y * dim + x;
                let mask = masks[idx];
                if mask <= 0.0 {
                    continue;
                }
                let mut rgb = rgb_buf[idx];
                if upscale {
                    let luma_of = |c: [f32; 3]| c[2] * 0.299 + c[1] * 0.587 + c[0] * 0.114;
                    let c_luma = luma_of(rgb);
                    let mut blur_luma = 0.0f32;
                    let mut w_sum = 0.0f32;
                    let mut lo = [255.0f32; 3];
                    let mut hi = [0.0f32; 3];
                    for dy in -1isize..=1 {
                        let ny = (y as isize + dy).clamp(0, dim as isize - 1) as usize;
                        for dx in -1isize..=1 {
                            let nx = (x as isize + dx).clamp(0, dim as isize - 1) as usize;
                            let ni = ny * dim + nx;
                            if masks[ni] <= 0.0 {
                                continue;
                            }
                            let nc = rgb_buf[ni];
                            let w = match (dx == 0, dy == 0) {
                                (true, true) => 4.0,
                                (true, false) | (false, true) => 2.0,
                                _ => 1.0,
                            };
                            blur_luma += luma_of(nc) * w;
                            w_sum += w;
                            for ch_i in 0..3 {
                                lo[ch_i] = lo[ch_i].min(nc[ch_i]);
                                hi[ch_i] = hi[ch_i].max(nc[ch_i]);
                            }
                        }
                    }
                    if w_sum > 0.0 {
                        let diff = c_luma - blur_luma / w_sum;
                        if diff.abs() >= 3.0 {
                            let delta = diff * 0.38;
                            for ch_i in 0..3 {
                                rgb[ch_i] = (rgb[ch_i] + delta)
                                    .clamp(lo[ch_i] - 8.0, hi[ch_i] + 8.0)
                                    .clamp(0.0, 255.0);
                            }
                        }
                    }
                }
                let dst = idx * 4;
                out[dst] = (rgb[0] * mask).round().clamp(0.0, 255.0) as u8;
                out[dst + 1] = (rgb[1] * mask).round().clamp(0.0, 255.0) as u8;
                out[dst + 2] = (rgb[2] * mask).round().clamp(0.0, 255.0) as u8;
                out[dst + 3] = (mask * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        out
    }
}

// 仅在内存中采集左上角头像按钮小矩形。
pub(super) unsafe fn capture_avatar_from_rect(
    hwnd: HWND,
    kind: Kind,
    br: windows::Win32::Foundation::RECT,
    allow_screen: bool,
) -> Option<Avatar> {
    use windows_sys::Win32::Storage::Xps::{PrintWindow, PW_CLIENTONLY};
    let sw = br.right - br.left;
    let sh = br.bottom - br.top;
    if !(16..=128).contains(&sw) || !(16..=128).contains(&sh) {
        return None;
    }
    if sw.max(sh) * 10 > sw.min(sh) * 16 {
        return None;
    }
    let mut tl = POINT { x: br.left, y: br.top };
    let mut rb = POINT { x: br.right, y: br.bottom };
    if ScreenToClient(hwnd, &mut tl) == 0 || ScreenToClient(hwnd, &mut rb) == 0 {
        return None;
    }
    let mut cr = RECT::default();
    if GetClientRect(hwnd, &mut cr) == 0 || cr.right < 120 || cr.bottom < 120 {
        return None;
    }
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let max_x = (if kind == Kind::Qq { 260 } else { 96 } * dpi + 48) / 96;
    let max_y = (160 * dpi + 48) / 96;
    if tl.x < 0 || tl.y < 0 || rb.x > max_x || rb.y > max_y || rb.x <= tl.x || rb.y <= tl.y {
        return None;
    }

    let make_dib = |w: i32, h: i32| -> Option<(HDC, HBITMAP, HGDIOBJ, *mut u8)> {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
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
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp as _);
        Some((dc, bmp, old, bits.cast::<u8>()))
    };

    // 嵌入的微信共享同一块屏幕位置。采集前后核对窗口和矩形，拒收切号期间的旧帧。
    let root = GetAncestor(hwnd, GA_ROOT);
    let pane = GetParent(hwnd);
    let stable = || {
        let mut pt = tl;
        ClientToScreen(hwnd, &mut pt) != 0 && pt.x == br.left && pt.y == br.top
            && GetAncestor(hwnd, GA_ROOT) == root && GetParent(hwnd) == pane
            && IsWindowVisible(hwnd) != 0 && IsIconic(root) == 0
    };
    let exposed = || {
        let belongs = |x, y| {
            let hit = WindowFromPoint(POINT { x, y });
            hit == hwnd || (!hit.is_null() && IsChild(hwnd, hit) != 0)
        };
        stable() && belongs(br.left + sw / 2, br.top + sh / 2)
            && [br.left, br.right - 1].into_iter().all(|x| {
                belongs(x, br.top) && belongs(x, br.bottom - 1)
            })
    };
    // 优先取已确认归属的可见帧，避免合成窗口的 PrintWindow 返回旧内容。
    if allow_screen && exposed() {
        let screen = GetDC(null_mut());
        if !screen.is_null() {
            let result = make_dib(sw, sh).and_then(|(dc, bmp, old, bits)| {
                let ok = BitBlt(dc, 0, 0, sw, sh, screen, br.left, br.top, SRCCOPY) != 0
                    && GdiFlush() != 0 && exposed();
                let result = if ok {
                    let pixels = std::slice::from_raw_parts(bits, (sw * sh * 4) as usize);
                    extract_avatar(pixels, sw as usize, sh as usize, 0, 0, sw as usize, sh as usize, kind)
                } else {
                    None
                };
                SelectObject(dc, old);
                DeleteObject(bmp as _);
                DeleteDC(dc);
                result
            });
            ReleaseDC(null_mut(), screen);
            if result.is_some() {
                return result;
            }
        }
    }
    if !stable() || rb.x > cr.right || rb.y > cr.bottom {
        return None;
    }
    if kind == Kind::WeChat && root == hwnd {
        let hit = WindowFromPoint(POINT { x: br.left + sw / 2, y: br.top + sh / 2 });
        let front = GetAncestor(hit, GA_ROOT);
        if !front.is_null() && front != GetAncestor(hwnd, GA_ROOT) && window_kind(front) == Some(kind) {
            return None;
        }
    }
    // 完整合成帧可能包含上层账号。只有独立窗口或所在容器的最上层客户端可用。
    // 离屏停靠的 QQ/微信各有独立容器，同样按头像坐标核对前后归属。
    let front_in_root = || {
        if root == hwnd {
            return true;
        }
        let mut pt = POINT { x: br.left + sw / 2, y: br.top + sh / 2 };
        !pane.is_null() && ScreenToClient(root, &mut pt) != 0
            && ChildWindowFromPointEx(root, pt, CWP_SKIPINVISIBLE) == pane
    };
    let capture = |target: HWND, ox: i32, oy: i32, flags: u32| {
        let (left, top, right, bottom) = (tl.x - ox, tl.y - oy, rb.x - ox, rb.y - oy);
        if left < 0 || top < 0 || right > cr.right.min(max_x) || bottom > cr.bottom.min(max_y) {
            return None;
        }
        let valid = || {
            let mut origin = POINT { x: left, y: top };
            stable() && (target == hwnd || target == pane || IsChild(hwnd, target) != 0)
                && ClientToScreen(target, &mut origin) != 0
                && origin.x == br.left && origin.y == br.top
                && (flags == PW_CLIENTONLY || front_in_root())
        };
        if !valid() {
            return None;
        }
        let (dc, bmp, old, bits) = make_dib(right, bottom)?;
        let len = right as usize * bottom as usize * 4;
        std::ptr::write_bytes(bits, 0, len);
        let result = if IntersectClipRect(dc, left, top, right, bottom) > 1 {
            let printed = if let Some(_pw) = badge::try_enter_print_window_for(hwnd as usize) {
                PrintWindow(target, dc, flags) != 0 && GdiFlush() != 0
            } else {
                false
            };
            if printed && valid() {
                extract_avatar(
                    std::slice::from_raw_parts(bits, len), right as usize, bottom as usize,
                    left as usize, top as usize, (right - left) as usize, (bottom - top) as usize, kind,
                )
            } else {
                None
            }
        } else {
            None
        };
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
        result
    };
    if kind == Kind::WeChat && !allow_screen {
        if let Some((sub, ox, oy, is_hw)) = badge::find_render_subwindow(hwnd) {
            if !is_hw {
                if let Some(avatar) = capture(sub, ox, oy, PW_CLIENTONLY) {
                    return Some(avatar);
                }
            }
        }
    }
    // QQ 嵌入时左右各有 4 DIP 藏在容器外。合成帧按可见容器原点取图。
    if kind == Kind::Qq && root != hwnd && front_in_root() {
        let mut origin = POINT::default();
        if ClientToScreen(pane, &mut origin) != 0 && ScreenToClient(hwnd, &mut origin) != 0 {
            return capture(pane, origin.x, origin.y, PW_CLIENTONLY | PW_RENDERFULLCONTENT)
                .or_else(|| capture(hwnd, 0, 0, PW_CLIENTONLY));
        }
    }
    capture(hwnd, 0, 0, PW_CLIENTONLY | PW_RENDERFULLCONTENT)
        .or_else(|| capture(hwnd, 0, 0, PW_CLIENTONLY))
}

// 企业微信的 UIA 只公开主窗与标题栏。按客户区坐标及 DPI 定位原生头像。
pub(super) unsafe fn probe_wecom_avatar(hwnd: HWND, allow_screen: bool) -> Option<Avatar> {
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let mut origin = POINT::default();
    if ClientToScreen(hwnd, &mut origin) == 0 {
        return None;
    }
    let at = |x, y| (origin.x + ui::scale(x, dpi), origin.y + ui::scale(y, dpi));
    let (left, top) = at(15, 20);
    let (right, bottom) = at(51, 56);
    capture_avatar_from_rect(
        hwnd,
        Kind::WeCom,
        windows::Win32::Foundation::RECT { left, top, right, bottom },
        allow_screen,
    )
}

// 在微信左栏纯色顶部区域（57x92 DIP）定位圆角方形头像矩形，兜底适配 UIA 树被关闭的微信 4.x。
pub(crate) fn detect_wechat_rail_avatar_rect(
    bgra: &[u8],
    w: usize,
    h: usize,
    dpi: usize,
) -> Option<(usize, usize, usize, usize)> {
    if w < 24 || h < 32 || bgra.len() < w * h * 4 {
        return None;
    }
    let dpi = dpi.max(96);
    let px = |n: usize| (n * dpi + 48) / 96;
    let sample_rgb = |x: usize, y: usize| -> [u8; 3] {
        let p = (y * w + x) * 4;
        [bgra[p], bgra[p + 1], bgra[p + 2]]
    };
    let s1 = sample_rgb(2.min(w - 1), 2.min(h - 1));
    let s2 = sample_rgb(2.min(w - 1), h.saturating_sub(3));
    let s3 = sample_rgb(w.saturating_sub(3), 2.min(h - 1));
    let med = |a: u8, b: u8, c: u8| -> u8 {
        let mut arr = [a, b, c];
        arr.sort_unstable();
        arr[1]
    };
    let bg = [
        med(s1[0], s2[0], s3[0]),
        med(s1[1], s2[1], s3[1]),
        med(s1[2], s2[2], s3[2]),
    ];

    let x_start = px(4).min(w);
    let x_end = w.saturating_sub(px(3)).max(x_start);
    let y_start = px(8).min(h);
    let y_end = h.saturating_sub(px(2)).max(y_start);
    let min_row_diff = px(12).max(6);
    let min_side = px(22).max(16);
    let max_side = px(48).max(min_side);

    let mut band_start: Option<usize> = None;
    let (mut band_min_x, mut band_max_x) = (w, 0usize);
    let check_band = |sy: usize, ey: usize, lx: usize, rx: usize| -> Option<(usize, usize, usize, usize)> {
        if rx < lx {
            return None;
        }
        let bw = rx - lx + 1;
        let bh = ey - sy + 1;
        if (min_side..=max_side).contains(&bw)
            && (min_side..=max_side).contains(&bh)
            && bw.max(bh) * 10 <= bw.min(bh) * 13
        {
            Some((lx, sy, bw, bh))
        } else {
            None
        }
    };

    for y in y_start..y_end {
        let mut diff = 0usize;
        let (mut r_min_x, mut r_max_x) = (w, 0usize);
        for x in x_start..x_end {
            let c = sample_rgb(x, y);
            let dist = c[0].abs_diff(bg[0]) as u16
                + c[1].abs_diff(bg[1]) as u16
                + c[2].abs_diff(bg[2]) as u16;
            if dist > 24 {
                diff += 1;
                r_min_x = r_min_x.min(x);
                r_max_x = r_max_x.max(x);
            }
        }
        if diff >= min_row_diff {
            if band_start.is_none() {
                band_start = Some(y);
                band_min_x = r_min_x;
                band_max_x = r_max_x;
            } else {
                band_min_x = band_min_x.min(r_min_x);
                band_max_x = band_max_x.max(r_max_x);
            }
        } else if let Some(sy) = band_start.take() {
            if let Some(found) = check_band(sy, y - 1, band_min_x, band_max_x) {
                return Some(found);
            }
        }
    }
    if let Some(sy) = band_start {
        return check_band(sy, y_end.saturating_sub(1), band_min_x, band_max_x);
    }
    None
}

pub(super) unsafe fn probe_wechat_rail_avatar(hwnd: HWND, allow_screen: bool) -> Option<Avatar> {
    use windows_sys::Win32::Storage::Xps::{PrintWindow, PW_CLIENTONLY};
    let mut cr = RECT::default();
    if GetClientRect(hwnd, &mut cr) == 0 || cr.right < 120 || cr.bottom < 120 {
        return None;
    }
    let dpi = GetDpiForWindow(hwnd).clamp(96, 480) as i32;
    let rw = ((57 * dpi + 48) / 96).min(cr.right);
    let rh = ((92 * dpi + 48) / 96).min(cr.bottom);
    if rw < 32 || rh < 48 {
        return None;
    }
    let root = GetAncestor(hwnd, GA_ROOT);
    let pane = GetParent(hwnd);
    let stable = || {
        GetAncestor(hwnd, GA_ROOT) == root
            && GetParent(hwnd) == pane
            && IsWindowVisible(hwnd) != 0
            && IsIconic(root) == 0
    };
    let mut origin = POINT::default();
    if ClientToScreen(hwnd, &mut origin) == 0 {
        return None;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as _,
            biWidth: rw,
            biHeight: -rh,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = null_mut();
    let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        DeleteDC(dc);
        return None;
    }
    let old = SelectObject(dc, bmp as _);
    let len = (rw * rh * 4) as usize;
    let mut result = None;

    if allow_screen && stable() {
        let belongs = |x, y| {
            let hit = WindowFromPoint(POINT { x, y });
            hit == hwnd || (!hit.is_null() && IsChild(hwnd, hit) != 0)
        };
        if belongs(origin.x + rw / 2, origin.y + rh / 2)
            && belongs(origin.x + 8, origin.y + 8)
            && belongs(origin.x + rw - 8, origin.y + rh - 8)
        {
            let screen = GetDC(null_mut());
            if !screen.is_null() {
                std::ptr::write_bytes(bits.cast::<u8>(), 0, len);
                let ok = BitBlt(dc, 0, 0, rw, rh, screen, origin.x, origin.y, SRCCOPY) != 0
                    && GdiFlush() != 0
                    && stable();
                ReleaseDC(null_mut(), screen);
                if ok {
                    let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), len);
                    if let Some((ax, ay, aw, ah)) =
                        super::detect_wechat_rail_avatar_rect(pixels, rw as usize, rh as usize, dpi as usize)
                    {
                        result = super::extract_avatar(
                            pixels,
                            rw as usize,
                            rh as usize,
                            ax,
                            ay,
                            aw,
                            ah,
                            Kind::WeChat,
                        );
                    }
                }
            }
        }
    }

    if result.is_none() && stable() {
        let front_in_root = root == hwnd || {
            let mut pt = POINT {
                x: origin.x + rw / 2,
                y: origin.y + rh / 2,
            };
            !pane.is_null()
                && ScreenToClient(root, &mut pt) != 0
                && ChildWindowFromPointEx(root, pt, CWP_SKIPINVISIBLE) == pane
        };
        if front_in_root {
            std::ptr::write_bytes(bits.cast::<u8>(), 0, len);
            let printed = if IntersectClipRect(dc, 0, 0, rw, rh) > 1 {
                if let Some(_pw) = badge::try_enter_print_window_for(hwnd as usize) {
                    PrintWindow(hwnd, dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT) != 0
                        && GdiFlush() != 0
                } else {
                    false
                }
            } else {
                false
            };
            if printed && stable() {
                let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), len);
                if let Some((ax, ay, aw, ah)) =
                    super::detect_wechat_rail_avatar_rect(pixels, rw as usize, rh as usize, dpi as usize)
                {
                    result = super::extract_avatar(
                        pixels,
                        rw as usize,
                        rh as usize,
                        ax,
                        ay,
                        aw,
                        ah,
                        Kind::WeChat,
                    );
                }
            }
        }
    }

    SelectObject(dc, old);
    DeleteObject(bmp as _);
    DeleteDC(dc);
    result
}

#[test]
fn avatar_circle_extraction_fills_wechat_and_excludes_qq_status() {
    let (w, h) = (80usize, 80usize);
    // 1) 模拟微信 36x36 正方形头像 + 2px 导航栏底色 padding (38,37,37) + 4px 圆角
    let mut wx_buf = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let p = (y * w + x) * 4;
            wx_buf[p] = 38;
            wx_buf[p + 1] = 37;
            wx_buf[p + 2] = 37;
            wx_buf[p + 3] = 255;
        }
    }
    for y in 14..50 {
        for x in 14..50 {
            let (lx, ly) = (x - 14, y - 14);
            let corner = (lx < 3 || lx >= 33) && (ly < 3 || ly >= 33);
            if !corner {
                let p = (y * w + x) * 4;
                wx_buf[p] = (80 + lx * 4) as u8;
                wx_buf[p + 1] = (140 + ly * 2) as u8;
                wx_buf[p + 2] = 220;
            }
        }
    }
    // 传入带 2px 外边距的 40x40 按钮矩形 (12..52)
    let wx_out = extract_avatar(&wx_buf, w, h, 12, 12, 40, 40, Kind::WeChat)
        .expect("wechat avatar should extract").rounded_square(80, 0.20);
    // 圆角方形四角透明，直边中点与中心不透明，且边缘不含导航栏灰底
    assert_eq!(wx_out[3], 0, "rounded-square top-left corner should be transparent");
    assert_eq!(wx_out[(79 * 80 + 79) * 4 + 3], 0, "rounded-square bottom-right corner should be transparent");
    assert_eq!(wx_out[(40 * 80 + 40) * 4 + 3], 255, "center should be opaque");
    assert_eq!(wx_out[(40 * 80 + 1) * 4 + 3], 255, "left edge midpoint should be opaque");
    let mut nav_leaks = 0;
    for deg in (0..360).step_by(10) {
        let rad = (deg as f32).to_radians();
        let x = (40.0 + 36.5 * rad.cos()).round() as usize;
        let y = (40.0 + 36.5 * rad.sin()).round() as usize;
        let p = (y * 80 + x) * 4;
        if wx_out[p + 2] < 120 {
            nav_leaks += 1;
        }
    }
    assert_eq!(nav_leaks, 0, "wechat rounded-square fill leaked nav background");

    // 2) 模拟 QQ 36x36 圆形头像（蓝紫渐变）+ 右下角纯亮绿在线状态点 (B=0,G=255,R=0)
    let mut qq_buf = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let p = (y * w + x) * 4;
            qq_buf[p] = 30;
            qq_buf[p + 1] = 30;
            qq_buf[p + 2] = 30;
            qq_buf[p + 3] = 255;
        }
    }
    for y in 12..48 {
        for x in 12..48 {
            let (lx, ly) = (x as f32 - 12.0, y as f32 - 12.0);
            let p = (y * w + x) * 4;
            if (lx - 18.0).hypot(ly - 18.0) <= 17.5 {
                qq_buf[p] = 220;
                qq_buf[p + 1] = (40.0 + ly * 2.0) as u8;
                qq_buf[p + 2] = (120.0 + lx * 2.0) as u8;
            }
            // 右下角状态圆点：中心在 (30.5, 30.5) ≈ 85%，半径 4.2px
            if (lx - 30.5).hypot(ly - 30.5) <= 4.2 {
                qq_buf[p] = 0;
                qq_buf[p + 1] = 255;
                qq_buf[p + 2] = 0;
            }
        }
    }
    let qq_out = extract_avatar(&qq_buf, w, h, 12, 12, 36, 36, Kind::Qq)
        .expect("qq avatar should extract").rounded_square(80, 0.20);
    let green_status_pixels = qq_out
        .chunks_exact(4)
        .filter(|px| px[3] > 200 && px[1] > 200 && px[0] < 80 && px[2] < 80)
        .count();
    assert_eq!(green_status_pixels, 0, "qq status dot leaked into avatar");

    // 3) 模拟实机 QQ NT 顶栏 24x24 头像 + (15..25, 15..25) 10x10 右下角在线状态圆点
    let (w24, h24) = (104usize, 48usize);
    let mut qq24 = vec![0u8; w24 * h24 * 4];
    for y in 0..h24 {
        for x in 0..w24 {
            let p = (y * w24 + x) * 4;
            qq24[p] = 4;
            qq24[p + 1] = 4;
            qq24[p + 2] = 4;
            qq24[p + 3] = 255;
        }
    }
    for y in 8..32 {
        for x in 68..92 {
            let (lx, ly) = ((x - 68) as f32, (y - 8) as f32);
            let p = (y * w24 + x) * 4;
            if (lx - 12.0).hypot(ly - 12.0) <= 11.5 {
                qq24[p] = 210;
                qq24[p + 1] = (50.0 + ly * 3.0) as u8;
                qq24[p + 2] = (110.0 + lx * 3.0) as u8;
            }
            if (lx - 20.0).hypot(ly - 20.0) <= 5.0 {
                qq24[p] = 0;
                qq24[p + 1] = 255;
                qq24[p + 2] = 0;
            }
        }
    }
    let avatar = extract_avatar(&qq24, w24, h24, 68, 8, 24, 24, Kind::Qq)
        .expect("qq 24x24 avatar should extract");
    let qq24_out = avatar.rounded_square(40, 0.20);
    // 中心仍是源图中心，右侧细节未被旧的 76% 偏左裁剪框切掉。
    assert_eq!(qq24_out.len(), 40 * 40 * 4);
    assert!(qq24_out[(20 * 40 + 20) * 4 + 2].abs_diff(146) <= 1);
    assert!(qq24_out[(20 * 40 + 36) * 4 + 2] >= 171);
    let green24 = qq24_out
        .chunks_exact(4)
        .filter(|px| px[3] > 200 && px[1] > 200 && px[0] < 80 && px[2] < 80)
        .count();
    assert_eq!(green24, 0, "qq 24x24 status dot leaked into avatar");
}

#[test]
fn wechat_rail_avatar_detection_light_and_dark() {
    let make_rail = |bg: [u8; 3], ax: usize, ay: usize, side: usize| {
        let (w, h) = (57usize, 92usize);
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                let inside = x >= ax && x < ax + side && y >= ay && y < ay + side;
                let c = if inside { [60, 180, 220] } else { bg };
                buf[p] = c[0];
                buf[p + 1] = c[1];
                buf[p + 2] = c[2];
                buf[p + 3] = 255;
            }
        }
        (buf, w, h)
    };
    let (light, w, h) = make_rail([224, 224, 224], 12, 42, 36);
    assert_eq!(
        detect_wechat_rail_avatar_rect(&light, w, h, 96),
        Some((12, 42, 36, 36))
    );
    let (dark, w, h) = make_rail([38, 38, 38], 10, 14, 36);
    assert_eq!(
        detect_wechat_rail_avatar_rect(&dark, w, h, 96),
        Some((10, 14, 36, 36))
    );
}

#[test]
fn avatar_is_achromatic_distinguishes_grayscale_and_color() {
    let make_bgra = |bg: [u8; 3], fg: [u8; 3]| -> Avatar {
        let side = 36usize;
        let mut buf = vec![0u8; side * side * 4];
        for y in 0..side {
            for x in 0..side {
                let p = (y * side + x) * 4;
                let head = (x as i32 - 18).pow(2) + (y as i32 - 13).pow(2) <= 25;
                let body = y >= 22 && (9..27).contains(&x);
                let c = if head || body { fg } else { bg };
                buf[p] = c[0];
                buf[p + 1] = c[1];
                buf[p + 2] = c[2];
                buf[p + 3] = 255;
            }
        }
        extract_avatar(&buf, side, side, 0, 0, side, side, Kind::WeChat)
            .expect("avatar should extract")
    };
    // 微信默认灰色人像占位图：纯灰底 + 浅灰/白人像剪影
    let gray_placeholder = make_bgra([212, 212, 212], [250, 250, 250]);
    assert!(gray_placeholder.is_achromatic());
    // 略带轻微偏色的灰阶占位（最大通道差 <= 14）仍判为灰阶
    let warm_gray = make_bgra([205, 210, 215], [140, 144, 148]);
    assert!(warm_gray.is_achromatic());
    // 真实彩色头像（BGR 红色/蓝色等，通道差 > 14）判为非灰阶
    let color_avatar = make_bgra([24, 24, 237], [255, 255, 255]);
    assert!(!color_avatar.is_achromatic());
}
