mod host;
mod icons;
mod surface;

use super::*;
use self::icons::{
    build_platform_gradients, build_platform_vectors, cached_app_icon, downsample_premul,
    load_rounded_avatar_bgra, PlatformGradients, PlatformVectors,
};
use self::surface::DCompSurface;
pub(crate) use self::surface::{current_desktop_name, dcomp_disabled_by_env, is_default_desktop_name};

use std::collections::HashMap;
use windows::core::{w as ws, Interface, Result};

use windows::Win32::Graphics::{
    Direct2D::{Common::*, *},
    DirectWrite::*,
    Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
};

const AVATAR_RADIUS_RATIO: f32 = 0.20;

const D2DERR_RECREATE_TARGET: windows::core::HRESULT = windows::core::HRESULT(0x8899000Cu32 as i32);

pub(super) fn color_a(value: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((value >> 16) & 255) as f32 / 255.0,
        g: ((value >> 8) & 255) as f32 / 255.0,
        b: (value & 255) as f32 / 255.0,
        a,
    }
}

pub(crate) fn color(value: u32) -> D2D1_COLOR_F {
    color_a(value, 1.0)
}

// 字体索引常量
pub(crate) const F_SUB: usize = 0;       // 12.5 常规 左对齐
pub(crate) const F_ACC: usize = 1;       // 15.0 常规 左对齐（YaHei UI 无原生 600）
#[allow(dead_code)]
const F_ACC_BOLD: usize = 2;             // 15.0 粗体 左对齐
pub(crate) const F_MENU: usize = 3;      // 14.0 半粗 左对齐
pub(crate) const F_BTN: usize = 4;       // 14.0 半粗 居中
const F_HERO: usize = 5;                 // 21.0 粗体 居中
pub(crate) const F_SUB_C: usize = 6;     // 13.5 常规 居中
#[allow(dead_code)]
const F_TITLE: usize = 7;                // 16.0 常规 左对齐（YaHei UI 无原生 600）
#[allow(dead_code)]
const F_AVATAR: usize = 8;               // 14.5 半粗 居中
pub(super) const F_BADGE: usize = 9;                // 11.5 粗体 居中
pub(crate) const F_HEAD: usize = 10;     // 18.0 半粗 左对齐
pub(super) const F_TINY_C: usize = 11;              // 11.0 半粗 居中

pub(super) struct TargetCache {
    brush: ID2D1SolidColorBrush,
    gradients: Option<PlatformGradients>,
    avatars: HashMap<(String, u32), Option<ID2D1Bitmap>>,
    mem_avatars: HashMap<(usize, u32), (std::sync::Weak<client::Avatar>, ID2D1Bitmap)>,
    scaled_app_icons: std::cell::RefCell<HashMap<u32, ID2D1Bitmap>>,
}

impl TargetCache {
    unsafe fn new(rt: &ID2D1RenderTarget) -> Result<Self> {
        let brush = rt.CreateSolidColorBrush(&color(0), None)?;
        let gradients = build_platform_gradients(rt);
        Ok(Self {
            brush,
            gradients,
            avatars: HashMap::new(),
            mem_avatars: HashMap::new(),
            scaled_app_icons: std::cell::RefCell::new(HashMap::new()),
        })
    }
}

unsafe fn should_enable_dcomp() -> bool {
    !super::dcomp_disabled_by_env(std::env::var_os("ONECHAT_DISABLE_DCOMP").as_deref())
        && super::current_desktop_name().is_some_and(|n| super::is_default_desktop_name(&n))
}

pub struct Canvas {
    factory: ID2D1Factory,
    write: IDWriteFactory,
    dc: ID2D1DCRenderTarget,
    dc_cache: TargetCache,
    alpha_mode: D2D1_ALPHA_MODE,
    dcomp: Option<DCompSurface>,
    dcomp_retried: bool,
    active_dcomp: std::cell::Cell<bool>,
    glass_host: bool,
    fonts: Vec<IDWriteTextFormat>,
    vectors: Option<PlatformVectors>,
    current_dpi: std::cell::Cell<u32>,
}

impl Canvas {
    #[inline]
    pub(super) fn active_target(&self) -> (&ID2D1RenderTarget, &TargetCache) {
        if self.active_dcomp.get() {
            if let Some(d) = &self.dcomp {
                return (&d.d2d_dc, &d.cache);
            }
        }
        (&self.dc, &self.dc_cache)
    }

    #[inline]
    fn active_target_mut(&mut self) -> (&ID2D1RenderTarget, &mut TargetCache) {
        if self.active_dcomp.get() {
            if let Some(d) = &mut self.dcomp {
                return (&d.d2d_dc, &mut d.cache);
            }
        }
        (&self.dc, &mut self.dc_cache)
    }

    unsafe fn app_icon_bitmap_for(&self, dip_size: f32) -> Option<ID2D1Bitmap> {
        let dpi = self.current_dpi.get().max(96) as f32;
        let phys = ((dip_size * dpi / 96.0).round() as u32).clamp(16, 256);
        let (rt, cache) = self.active_target();
        if let Some(bmp) = cache.scaled_app_icons.borrow().get(&phys) {
            return Some(bmp.clone());
        }
        let (sw, sh, raw) = cached_app_icon()?;
        let (bw, bh, owned);
        let pixels: &[u8] = if phys < *sw {
            owned = downsample_premul(raw, *sw, *sh, phys, phys);
            bw = phys;
            bh = phys;
            &owned
        } else {
            bw = *sw;
            bh = *sh;
            raw
        };
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bmp = rt
            .CreateBitmap(
                D2D_SIZE_U { width: bw, height: bh },
                Some(pixels.as_ptr().cast()),
                bw * 4,
                &props,
            )
            .ok()?;
        let mut icons = cache.scaled_app_icons.borrow_mut();
        if icons.len() >= 16 {
            icons.clear();
        }
        icons.insert(phys, bmp.clone());
        Some(bmp)
    }

    unsafe fn create_target_with_alpha(
        factory: &ID2D1Factory,
        alpha_mode: D2D1_ALPHA_MODE,
    ) -> Result<(ID2D1DCRenderTarget, TargetCache)> {
        let target = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: alpha_mode,
            },
            ..Default::default()
        };
        let dc = factory.CreateDCRenderTarget(&target)?;
        dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let cache = TargetCache::new(&dc)?;
        Ok((dc, cache))
    }

    pub unsafe fn new() -> Result<Self> {
        Self::new_with_alpha(D2D1_ALPHA_MODE_IGNORE)
    }

    pub unsafe fn new_premul() -> Result<Self> {
        Self::new_with_alpha(D2D1_ALPHA_MODE_PREMULTIPLIED)
    }

    unsafe fn new_with_alpha(alpha_mode: D2D1_ALPHA_MODE) -> Result<Self> {
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let (dc, dc_cache) = Self::create_target_with_alpha(&factory, alpha_mode)?;
        let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

        let specs = [
            (12.5, DWRITE_FONT_WEIGHT_NORMAL, false, true),    // F_SUB
            (15.0, DWRITE_FONT_WEIGHT_NORMAL, false, true),    // F_ACC
            (15.0, DWRITE_FONT_WEIGHT_BOLD, false, true),      // F_ACC_BOLD
            (14.0, DWRITE_FONT_WEIGHT_MEDIUM, false, true),    // F_MENU
            (14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, false), // F_BTN
            (21.0, DWRITE_FONT_WEIGHT_BOLD, true, false),      // F_HERO
            (13.5, DWRITE_FONT_WEIGHT_NORMAL, true, false),    // F_SUB_C
            (16.0, DWRITE_FONT_WEIGHT_NORMAL, false, true),    // F_TITLE
            (14.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, false), // F_AVATAR
            (11.5, DWRITE_FONT_WEIGHT_BOLD, true, false),      // F_BADGE
            (18.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, true), // F_HEAD
            (11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true, false), // F_TINY_C
        ];
        let mut fonts = Vec::with_capacity(specs.len());
        for (size, weight, center, ellipsis) in specs {
            let font = write.CreateTextFormat(
                ws!("Microsoft YaHei UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                ws!("zh-CN"),
            )?;
            font.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            font.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            if center {
                font.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            }
            if ellipsis {
                if let Ok(sign) = write.CreateEllipsisTrimmingSign(&font) {
                    let trim = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = font.SetTrimming(&trim, &sign);
                }
            }
            fonts.push(font);
        }
        let vectors = build_platform_vectors(&factory);
        Ok(Self {
            factory,
            write,
            dc,
            dc_cache,
            alpha_mode,
            dcomp: None,
            dcomp_retried: false,
            active_dcomp: std::cell::Cell::new(false),
            glass_host: false,
            fonts,
            vectors,
            current_dpi: std::cell::Cell::new(96),
        })
    }

    pub unsafe fn enable_dcomp_for_host(&mut self, host: HWND) -> bool {
        if !should_enable_dcomp() {
            self.dcomp = None;
            return false;
        }
        self.dcomp_retried = false;
        self.dcomp = DCompSurface::new(&self.factory, host);
        self.dcomp.is_some()
    }

    pub fn is_dcomp_active(&self) -> bool {
        self.dcomp.is_some()
    }

    pub fn set_glass_host(&mut self, enabled: bool) {
        self.glass_host = enabled && self.dcomp.is_some();
    }

    pub fn is_glass_host(&self) -> bool {
        self.glass_host && self.dcomp.is_some()
    }

    pub fn mark_dcomp_monitor_dirty(&mut self) {
        if let Some(d) = &mut self.dcomp {
            d.monitor_dirty = true;
        }
    }

    pub(crate) unsafe fn begin(&self, dc: HDC, r: RECT, dpi: u32) -> bool {
        use windows::Win32::{Foundation::RECT as R, Graphics::Gdi::HDC as D};
        if r.right <= r.left || r.bottom <= r.top {
            return false;
        }
        if self
            .dc
            .BindDC(
                D(dc),
                &R {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                },
            )
            .is_err()
        {
            return false;
        }
        let dpi_u = dpi.max(96);
        self.current_dpi.set(dpi_u);
        let dpi = dpi_u as f32;
        self.dc.SetDpi(dpi, dpi);
        self.dc.BeginDraw();
        true
    }

    pub(crate) unsafe fn finish(&mut self, w: HWND) {
        if let Err(err) = self.dc.EndDraw(None, None) {
            if err.code() == D2DERR_RECREATE_TARGET {
                if let Ok((dc, dc_cache)) =
                    Self::create_target_with_alpha(&self.factory, self.alpha_mode)
                {
                    self.dc = dc;
                    self.dc_cache = dc_cache;
                    InvalidateRect(w, null(), 0);
                }
            }
        }
    }

    unsafe fn avatar_bitmap(&mut self, path: &str, dip_size: f32) -> Option<ID2D1Bitmap> {
        let dpi = self.current_dpi.get().max(96) as f32;
        let dim = ((dip_size * dpi / 96.0).round() as u32).clamp(16, 160);
        let key = (path.to_owned(), dim);
        let (rt, cache) = self.active_target_mut();
        if let Some(entry) = cache.avatars.get(&key) {
            return entry.clone();
        }
        let bmp = load_rounded_avatar_bgra(path, dim, AVATAR_RADIUS_RATIO).and_then(|bytes| {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            rt.CreateBitmap(
                D2D_SIZE_U { width: dim, height: dim },
                Some(bytes.as_ptr().cast()),
                dim * 4,
                &props,
            )
            .ok()
        });
        if cache.avatars.len() >= 32 {
            cache.avatars.clear();
        }
        cache.avatars.insert(key, bmp.clone());
        bmp
    }

    unsafe fn mem_avatar_bitmap(&mut self, avatar: &std::sync::Arc<client::Avatar>, dip_size: f32) -> Option<ID2D1Bitmap> {
        let dpi = self.current_dpi.get().max(96) as f32;
        let bw = ((dip_size * dpi / 96.0).round() as u32).clamp(16, 160);
        // 弱引用保留分配地址，旧图释放后新头像无法复用仍在缓存中的地址。
        let key = (std::sync::Arc::as_ptr(avatar) as usize, bw);
        let (rt, cache) = self.active_target_mut();
        if let Some((_, bmp)) = cache.mem_avatars.get(&key) {
            return Some(bmp.clone());
        }
        let pixels = avatar.rounded_square(bw as usize, AVATAR_RADIUS_RATIO);
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bmp = rt
            .CreateBitmap(
                D2D_SIZE_U { width: bw, height: bw },
                Some(pixels.as_ptr().cast()),
                bw * 4,
                &props,
            )
            .ok()?;
        if cache.mem_avatars.len() >= 32 {
            cache.mem_avatars.clear();
        }
        cache.mem_avatars.retain(|_, (src, _)| src.strong_count() != 0);
        cache.mem_avatars.insert(key, (std::sync::Arc::downgrade(avatar), bmp.clone()));
        Some(bmp)
    }

    unsafe fn text_a(&self, s: &str, box_: [f32; 4], font: usize, rgb: u32, alpha: f32) {
        let [x, y, w, h] = box_;
        if w <= 0.0 || h <= 0.0 || alpha <= 0.01 {
            return;
        }
        let (rt, cache) = self.active_target();
        cache.brush.SetColor(&color_a(rgb, alpha));
        rt.DrawText(
            &s.encode_utf16().collect::<Vec<_>>(),
            &self.fonts[font],
            &D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            &cache.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    pub(crate) unsafe fn clear(&self, rgb: u32) {
        self.active_target().0.Clear(Some(&color(rgb)));
    }

    pub(crate) unsafe fn clear_rgba(&self, r: f32, g: f32, b: f32, a: f32) {
        self.active_target()
            .0
            .Clear(Some(&D2D1_COLOR_F { r, g, b, a }));
    }

    pub(crate) unsafe fn measure_text(&self, s: &str, font: usize) -> f32 {
        let utf16: Vec<u16> = s.encode_utf16().collect();
        if let Ok(layout) = self
            .write
            .CreateTextLayout(&utf16, &self.fonts[font], 1000.0, 100.0)
        {
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                return m.widthIncludingTrailingWhitespace;
            }
        }
        (s.chars().count() as f32) * 13.0
    }

    pub(super) unsafe fn fill_a(&self, box_: [f32; 4], radius: f32, rgb: u32, alpha: f32) {
        let [x, y, w, h] = box_;
        let rad = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        let (rt, cache) = self.active_target();
        cache.brush.SetColor(&color_a(rgb, alpha));
        rt.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: rad,
                radiusY: rad,
            },
            &cache.brush,
        );
    }

    pub(crate) unsafe fn fill(&self, box_: [f32; 4], radius: f32, rgb: u32) {
        self.fill_a(box_, radius, rgb, 1.0);
    }

    pub(super) unsafe fn stroke_a(&self, box_: [f32; 4], radius: f32, width: f32, rgb: u32, alpha: f32) {
        let [x, y, w, h] = box_;
        let rad = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        let (rt, cache) = self.active_target();
        cache.brush.SetColor(&color_a(rgb, alpha));
        rt.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: rad,
                radiusY: rad,
            },
            &cache.brush,
            width,
            None,
        );
    }

    pub(crate) unsafe fn stroke(&self, box_: [f32; 4], radius: f32, width: f32, rgb: u32) {
        self.stroke_a(box_, radius, width, rgb, 1.0);
    }

    pub(crate) unsafe fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, rgb: u32) {
        let (rt, cache) = self.active_target();
        cache.brush.SetColor(&color(rgb));
        let mut p0 = D2D1_ELLIPSE::default().point;
        p0.X = x1;
        p0.Y = y1;
        let mut p1 = D2D1_ELLIPSE::default().point;
        p1.X = x2;
        p1.Y = y2;
        rt.DrawLine(p0, p1, &cache.brush, width, None);
    }

    pub(crate) unsafe fn draw_qq_efficiency_tip(&self, box_: [f32; 4], p: Palette) {
        let [x, y, w, h] = box_;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.fill(box_, 8.0, p.muted);
        if p.high_contrast {
            self.stroke(
                [x + 0.5, y + 0.5, (w - 1.0).max(0.0), (h - 1.0).max(0.0)],
                7.5,
                1.0,
                p.divider,
            );
        }
        let fg = if p.high_contrast { p.ink } else { p.minor };
        self.text(
            QQ_EFFICIENCY_TIP,
            [x + 10.0, y, (w - 20.0).max(0.0), h],
            F_SUB,
            fg,
        );
    }

    pub(crate) unsafe fn draw_qq_classic_banner(&self, box_: [f32; 4], count: usize, p: Palette) {
        let [x, y, w, h] = box_;
        if count == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let (bg, border, title_fg, body_fg) = if p.high_contrast {
            (p.muted, p.accent, p.ink, p.minor)
        } else if p.dark {
            (0x2F291D, 0x5C4B28, qq_classic_warn_fg(p), 0xD8CCB5)
        } else {
            (0xFFF8EB, 0xE6CFA1, qq_classic_warn_fg(p), 0x5E4B2C)
        };
        self.fill(box_, 12.0, bg);
        self.stroke(
            [x + 0.5, y + 0.5, (w - 1.0).max(0.0), (h - 1.0).max(0.0)],
            11.5,
            1.0,
            border,
        );
        let tw = (w - 20.0).max(0.0);
        let line1 = qq_classic_hint_line1(count);
        self.text(&line1, [x + 10.0, y + 7.0, tw, 18.0], F_SUB, title_fg);
        self.text(
            QQ_CLASSIC_HINT_LINE2,
            [x + 10.0, y + 27.0, tw, 18.0],
            F_SUB,
            body_fg,
        );
    }

    pub(crate) unsafe fn dot(&self, cx: f32, cy: f32, radius: f32, rgb: u32) {
        self.fill(
            [cx - radius, cy - radius, radius * 2.0, radius * 2.0],
            radius,
            rgb,
        );
    }

    pub(crate) unsafe fn text(&self, s: &str, box_: [f32; 4], font: usize, rgb: u32) {
        let [x, y, w, h] = box_;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let (rt, cache) = self.active_target();
        cache.brush.SetColor(&color(rgb));
        rt.DrawText(
            &s.encode_utf16().collect::<Vec<_>>(),
            &self.fonts[font],
            &D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            &cache.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

}

impl Canvas {
    pub(crate) unsafe fn draw_item_avatar(
        &mut self,
        item: &ItemView,
        box_: [f32; 4],
        dip_base: f32,
        alpha: f32,
    ) {
        let pic_bmp = match item.badge_mode {
            desktop::BadgeMode::Account => item
                .account_avatar
                .as_ref()
                .and_then(|bytes| self.mem_avatar_bitmap(bytes, dip_base)),
            desktop::BadgeMode::Local => item
                .avatar_path
                .as_deref()
                .and_then(|path| self.avatar_bitmap(path, dip_base)),
            desktop::BadgeMode::Initial => None,
        };
        if let Some(bmp) = pic_bmp {
            self.active_target().0.DrawBitmap(
                &bmp,
                Some(&D2D_RECT_F {
                    left: box_[0],
                    top: box_[1],
                    right: box_[0] + box_[2],
                    bottom: box_[1] + box_[3],
                }),
                alpha,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            return;
        }
        self.fill_a(box_, (box_[2] * AVATAR_RADIUS_RATIO).clamp(4.0, 8.0), item.tint, alpha);
        let font = if box_[2] >= 28.0 { F_BADGE } else { F_TINY_C };
        self.text_a(&item.badge_text, box_, font, 0xFFFFFF, alpha);
    }

    pub(crate) unsafe fn draw_menu_icon(&self, icon: PopoverIcon, cx: f32, cy: f32, rgb: u32) {
        match icon {
            PopoverIcon::None => {}
            PopoverIcon::Switch => self.draw_fold_icon(cx, cy, true, rgb),
            PopoverIcon::Edit => {
                self.line(cx - 5.5, cy + 5.5, cx + 4.5, cy - 4.5, 1.5, rgb);
                self.line(cx - 5.5, cy + 5.5, cx - 2.0, cy + 5.5, 1.4, rgb);
                self.line(cx + 1.5, cy - 4.5, cx + 4.5, cy - 1.5, 1.4, rgb);
            }
            PopoverIcon::Pin => {
                self.line(cx - 5.5, cy + 5.5, cx + 1.0, cy - 1.0, 1.5, rgb);
                self.stroke([cx - 1.5, cy - 6.0, 7.5, 7.5], 2.0, 1.5, rgb);
            }
            PopoverIcon::Locate => {
                self.stroke([cx - 7.0, cy - 5.5, 14.0, 10.0], 1.8, 1.5, rgb);
                self.line(cx, cy + 4.5, cx, cy + 7.0, 1.5, rgb);
                self.line(cx - 3.5, cy + 7.0, cx + 3.5, cy + 7.0, 1.5, rgb);
            }
            PopoverIcon::Detach => {
                self.stroke([cx - 6.5, cy - 4.5, 11.0, 11.0], 2.0, 1.5, rgb);
                self.line(cx - 1.0, cy + 1.0, cx + 6.5, cy - 6.5, 1.5, rgb);
                self.line(cx + 2.0, cy - 6.5, cx + 6.5, cy - 6.5, 1.5, rgb);
                self.line(cx + 6.5, cy - 6.5, cx + 6.5, cy - 2.0, 1.5, rgb);
            }
            PopoverIcon::Dock => {
                self.stroke([cx - 6.5, cy - 4.5, 11.0, 11.0], 2.0, 1.5, rgb);
                self.line(cx + 6.5, cy - 6.5, cx - 1.0, cy + 1.0, 1.5, rgb);
                self.line(cx - 1.0, cy + 1.0, cx + 3.5, cy + 1.0, 1.5, rgb);
                self.line(cx - 1.0, cy + 1.0, cx - 1.0, cy - 3.5, 1.5, rgb);
            }
            PopoverIcon::Restore => {
                self.stroke([cx - 6.5, cy - 5.5, 13.0, 11.0], 2.0, 1.5, rgb);
                self.line(cx - 6.5, cy - 2.0, cx + 6.5, cy - 2.0, 1.3, rgb);
            }
            PopoverIcon::ThemeSystem => {
                self.stroke([cx - 7.0, cy - 5.5, 14.0, 10.0], 1.8, 1.5, rgb);
                self.line(cx - 3.0, cy + 6.5, cx + 3.0, cy + 6.5, 1.5, rgb);
            }
            PopoverIcon::ThemeLight => {
                self.stroke([cx - 3.5, cy - 3.5, 7.0, 7.0], 3.5, 1.5, rgb);
                for deg in [0.0f32, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0] {
                    let rad = deg.to_radians();
                    self.line(cx + rad.cos() * 5.6, cy + rad.sin() * 5.6, cx + rad.cos() * 7.6, cy + rad.sin() * 7.6, 1.3, rgb);
                }
            }
            PopoverIcon::ThemeDark => {
                self.stroke([cx - 5.5, cy - 5.5, 11.0, 11.0], 5.5, 1.5, rgb);
                self.line(cx - 1.0, cy - 5.0, cx + 3.5, cy + 3.5, 1.3, rgb);
            }
            PopoverIcon::Exit => {
                self.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, 1.6, rgb);
                self.line(cx + 5.0, cy - 5.0, cx - 5.0, cy + 5.0, 1.6, rgb);
            }
        }
    }
}
