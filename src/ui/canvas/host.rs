use super::*;
use crate::ui::color;

impl Canvas {
    pub(super) unsafe fn draw_fold_icon(&self, cx: f32, cy: f32, collapsed: bool, rgb: u32) {
        // 切换面板图标
        self.stroke([cx - 8.5, cy - 7.5, 17.0, 15.0], 2.2, 1.6, rgb);
        self.line(cx - 3.5, cy - 7.5, cx - 3.5, cy + 7.5, 1.5, rgb);
        if collapsed {
            self.line(cx + 0.8, cy - 2.6, cx + 3.8, cy, 1.6, rgb);
            self.line(cx + 3.8, cy, cx + 0.8, cy + 2.6, 1.6, rgb);
        } else {
            self.line(cx + 3.8, cy - 2.6, cx + 0.8, cy, 1.6, rgb);
            self.line(cx + 0.8, cy, cx + 3.8, cy + 2.6, 1.6, rgb);
        }
    }

    unsafe fn draw_plus_icon(&self, cx: f32, cy: f32, r: f32, rgb: u32) {
        self.line(cx - r, cy, cx + r, cy, 1.7, rgb);
        self.line(cx, cy - r, cx, cy + r, 1.7, rgb);
    }

    pub(crate) unsafe fn draw_platform_badge(&self, x: f32, y: f32, size: f32, kind: Kind) {
        if kind == Kind::WeCom {
            let s = size / 20.0;
            self.fill([x, y, size, size], 4.0 * s, kind_accent(kind));
            self.stroke([x + 4.0 * s, y + 4.0 * s, 12.0 * s, 10.0 * s], 3.0 * s, 1.5 * s, 0xFFFFFF);
            self.line(x + 7.0 * s, y + 14.0 * s, x + 5.0 * s, y + 17.0 * s, 1.5 * s, 0xFFFFFF);
            return;
        }
        if let Some(vec) = &self.vectors {
            let (rt, cache) = self.active_target();
            let mut prev = Default::default();
            rt.GetTransform(&mut prev);
            let mut xf = prev;
            let s = size / 50.0;
            xf.M11 = s;
            xf.M12 = 0.0;
            xf.M21 = 0.0;
            xf.M22 = s;
            xf.M31 = prev.M31 + x;
            xf.M32 = prev.M32 + y;
            rt.SetTransform(&xf);
            match kind {
                Kind::WeChat => {
                    if let Some(grad) = &cache.gradients {
                        rt.FillGeometry(&vec.wx_green, &grad.wx_green, None);
                        rt.FillGeometry(&vec.wx_white, &grad.wx_white, None);
                    } else {
                        cache.brush.SetColor(&color(0x26DA6F));
                        rt.FillGeometry(&vec.wx_green, &cache.brush, None);
                        cache.brush.SetColor(&color(0xEAEAEA));
                        rt.FillGeometry(&vec.wx_white, &cache.brush, None);
                    }
                    cache.brush.SetColor(&color(0x919191));
                    rt.FillGeometry(&vec.wx_eyes_gray, &cache.brush, None);
                    cache.brush.SetColor(&color(0x168743));
                    rt.FillGeometry(&vec.wx_eyes_green, &cache.brush, None);
                }
                Kind::Qq => {
                    for (rgb, geom) in &vec.qq_layers {
                        cache.brush.SetColor(&color(*rgb));
                        rt.FillGeometry(geom, &cache.brush, None);
                    }
                }
                Kind::WeCom => {}
            }
            rt.SetTransform(&prev);
            return;
        }
        match kind {
            Kind::WeChat => {
                self.fill([x, y, size, size], size * 0.34, 0x07C160);
                let s = size / 17.0;
                self.fill([x + 2.8 * s, y + 3.6 * s, 8.2 * s, 6.6 * s], 3.3 * s, 0xFFFFFF);
                self.fill([x + 6.8 * s, y + 7.2 * s, 7.4 * s, 5.8 * s], 2.9 * s, 0xE6FFF0);
            }
            Kind::Qq => {
                self.fill([x, y, size, size], size * 0.34, 0xFFFFFF);
                let s = size / 17.0;
                self.fill([x + 3.5 * s, y + 2.5 * s, 10.0 * s, 11.5 * s], 5.0 * s, 0x1F2329);
                self.fill([x + 5.3 * s, y + 8.0 * s, 6.4 * s, 5.4 * s], 2.7 * s, 0xFFFFFF);
                self.fill([x + 4.4 * s, y + 7.0 * s, 8.2 * s, 2.2 * s], 1.1 * s, 0xE53935);
            }
            Kind::WeCom => {}
        }
    }

    unsafe fn draw_app_emblem(&self, cx: f32, cy: f32, p: Palette) {
        if let Some(bmp) = self.app_icon_bitmap_for(60.0) {
            let half = 30.0;
            self.active_target().0.DrawBitmap(
                &bmp,
                Some(&D2D_RECT_F {
                    left: cx - half,
                    top: cy - half,
                    right: cx + half,
                    bottom: cy + half,
                }),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            return;
        }
        let back = if p.dark { 0x4A78E0 } else { 0x5B8AF0 };
        let front = if p.dark { 0x7BA4FF } else { 0x315ECA };
        self.fill([cx - 24.0, cy - 22.0, 34.0, 30.0], 8.0, back);
        self.fill([cx - 10.0, cy - 10.0, 34.0, 30.0], 8.0, front);
        self.fill([cx - 2.0, cy - 1.0, 18.0, 3.0], 1.5, 0xFFFFFF);
        self.fill([cx - 2.0, cy + 6.0, 11.0, 3.0], 1.5, 0xFFFFFF);
    }

    unsafe fn draw_win_buttons(&self, l: &Layout, v: &HostView, p: Palette) {
        if !l.show_vacant {
            return;
        }
        for (hit, rect, kind) in [
            (Hit::WinMin, l.win_min, 0),
            (Hit::WinMax, l.win_max, 1),
            (Hit::WinClose, l.win_close, 2),
        ] {
            let hovered = v.hover == hit;
            let pressed = v.pressed == hit;
            let mut fg = p.ink;
            if kind == 2 && (hovered || pressed) {
                self.fill(rect, 0.0, p.close_hover);
                fg = 0xFFFFFF;
            } else if hovered || pressed {
                let wash = if p.dark { 0xFFFFFF } else { 0x000000 };
                self.fill_a(rect, 0.0, wash, 0.10);
            }
            let cx = rect[0] + rect[2] / 2.0;
            let cy = rect[1] + rect[3] / 2.0;
            match kind {
                0 => self.line(cx - 5.5, cy, cx + 5.5, cy, 1.5, fg),
                1 => {
                    if v.maximized {
                        self.stroke([cx - 5.0, cy - 3.0, 8.0, 8.0], 1.2, 1.4, fg);
                        self.line(cx - 2.5, cy - 5.5, cx + 5.5, cy - 5.5, 1.4, fg);
                        self.line(cx + 5.5, cy - 5.5, cx + 5.5, cy + 2.5, 1.4, fg);
                    } else {
                        self.stroke([cx - 5.0, cy - 5.0, 10.0, 10.0], 1.4, 1.5, fg);
                    }
                }
                _ => {
                    self.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, 1.6, fg);
                    self.line(cx + 5.0, cy - 5.0, cx - 5.0, cy + 5.0, 1.6, fg);
                }
            }
            if v.keyboard_focus && v.focus == hit {
                self.stroke(rect, 18.0, 2.0, p.focus);
            }
        }
    }

    pub unsafe fn paint_host(
        &mut self,
        host: HWND,
        dc: HDC,
        v: &HostView,
        l: &Layout,
        header_only: bool,
    ) {
        if self.dcomp.is_some() {
            if self.paint_host_dcomp(host, v, l, header_only).is_ok() {
                return;
            }
            if !self.dcomp_retried {
                self.dcomp_retried = true;
                self.dcomp = None;
                self.dcomp = DCompSurface::new(&self.factory, host);
                if self.dcomp.is_some() && self.paint_host_dcomp(host, v, l, header_only).is_ok() {
                    return;
                }
            }
            self.dcomp = None;
        }
        self.paint_host_dc(host, dc, v, l, header_only);
    }

    pub unsafe fn paint_host_dc(
        &mut self,
        host: HWND,
        dc: HDC,
        v: &HostView,
        l: &Layout,
        header_only: bool,
    ) {
        let mut r = rect(host);
        if header_only {
            r.bottom = r.bottom.min(l.embed.top).max(r.top + 1);
        }
        self.paint_host_dc_rect(host, dc, r, v, l);
    }

    pub unsafe fn paint_host_dc_rect(
        &mut self,
        host: HWND,
        dc: HDC,
        r: RECT,
        v: &HostView,
        l: &Layout,
    ) {
        let prev = self.active_dcomp.replace(false);
        let dpi = l.dpi as u32;
        if self.begin(dc, r, dpi) {
            let p = palette(v.dark);
            let bg = if l.show_vacant { p.frame } else { resolve_header_style(v.header_dark, v.header_bg).0 };
            self.dc.Clear(Some(&color(bg)));
            self.draw_host_body(v, l, p);
            self.finish(host);
        }
        self.active_dcomp.set(prev);
    }

    unsafe fn paint_host_dcomp(
        &mut self,
        host: HWND,
        v: &HostView,
        l: &Layout,
        header_only: bool,
    ) -> Result<()> {
        let r = rect(host);
        if r.right <= r.left || r.bottom <= r.top {
            return Ok(());
        }
        let dpi_u = (l.dpi as u32).max(96);
        let dpi_f = dpi_u as f32;
        self.current_dpi.set(dpi_u);
        let p = palette(v.dark);
        let want_bg = if l.show_vacant { p.frame } else { resolve_header_style(v.header_dark, v.header_bg).0 };
        let (dxgi_surf, target_bmp) = {
            let Some(d) = &mut self.dcomp else {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    0x80004005u32 as i32,
                )));
            };
            d.ensure_size(r.right, r.bottom)?;
            if d.filled_bg != Some(want_bg) || (!l.show_vacant && d.dirty_outer) {
                d.fill_surface_bg(want_bg)?;
            }
            if l.show_vacant {
                d.dirty_outer = true;
            }
            let update_w = r.right;
            let update_h = if header_only { l.embed.top.max(1) } else { r.bottom };
            d.begin_region(update_w, update_h, dpi_f, want_bg)?
        };
        let prev = self.active_dcomp.replace(true);
        self.draw_host_body(v, l, p);
        self.active_dcomp.set(prev);
        let Some(d) = &mut self.dcomp else {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x80004005u32 as i32,
            )));
        };
        d.end_region(dxgi_surf, target_bmp)
    }

    unsafe fn draw_host_body(&mut self, v: &HostView, l: &Layout, p: Palette) {
        self.draw_header(v, l, palette(v.header_dark));
        if !l.show_vacant {
            return;
        }
        let header = HEADER_HEIGHT as f32;
        self.fill([0.0, header, l.w_dip, (l.h_dip - header).max(0.0)], 0.0, p.ground);
        let cx = l.w_dip / 2.0;
        let cy = (header + l.h_dip) / 2.0;
        if let Some(item) = &v.active_item {
            self.draw_platform_badge(cx - 22.0, cy - 96.0, 44.0, item.kind);
            self.text(&item.name, [24.0, cy - 40.0, (l.w_dip - 48.0).max(0.0), 30.0], F_HERO, p.ink);
            if let Some(err) = item.failed {
                self.text(err, [24.0, cy - 6.0, (l.w_dip - 48.0).max(0.0), 26.0], F_SUB_C, p.danger);
            } else {
                let msg = format!(
                    "{} 正在独立运行。接入后，可以从顶部页签切换到这个窗口。",
                    item.kind.label()
                );
                self.text(&msg, [24.0, cy - 6.0, (l.w_dip - 48.0).max(0.0), 26.0], F_SUB_C, p.minor);
            }
            if let Some(btn) = l.hero_primary {
                let btn_accent = kind_accent(item.kind);
                let bg = if v.hover == Hit::HeroPrimary { p.accent } else { btn_accent };
                self.fill(btn, 6.0, bg);
                self.text(
                    if item.failed.is_some() { "重新接入" } else { "接入窗口" },
                    btn,
                    F_BTN,
                    0xFFFFFF,
                );
                if v.keyboard_focus && v.focus == Hit::HeroPrimary {
                    self.stroke([btn[0] - 2.0, btn[1] - 2.0, btn[2] + 4.0, btn[3] + 4.0], 8.0, 2.0, p.focus);
                }
            }
            if let Some(btn) = l.hero_secondary {
                let bg = if v.hover == Hit::HeroSecondary { p.hover } else { p.muted };
                self.fill(btn, 6.0, bg);
                self.stroke([btn[0] + 0.5, btn[1] + 0.5, btn[2] - 1.0, btn[3] - 1.0], 5.5, 1.0, p.divider);
                let label = format!("一键接入全部 ({})", v.pending_free);
                self.text(&label, btn, F_BTN, p.ink);
                if v.keyboard_focus && v.focus == Hit::HeroSecondary {
                    self.stroke([btn[0] - 2.0, btn[1] - 2.0, btn[2] + 4.0, btn[3] + 4.0], 8.0, 2.0, p.focus);
                }
            }
            if let Some(btn) = l.hero_link {
                if v.hover == Hit::HeroLink {
                    self.fill(btn, 6.0, p.hover);
                }
                self.text("定位独立窗口", btn, F_BTN, p.accent);
                if v.keyboard_focus && v.focus == Hit::HeroLink {
                    self.stroke(btn, 6.0, 2.0, p.focus);
                }
            }
        } else {
            self.draw_app_emblem(cx, cy - 82.0, p);
            self.text("添加第一个窗口", [24.0, cy - 40.0, (l.w_dip - 48.0).max(0.0), 30.0], F_HERO, p.ink);
            self.text(
                "选择微信、QQ 或企业微信，接入已登录的窗口。",
                [24.0, cy - 6.0, (l.w_dip - 48.0).max(0.0), 26.0],
                F_SUB_C,
                p.minor,
            );
            if let Some(btn) = l.hero_primary {
                let bg = if v.hover == Hit::HeroPrimary { p.focus } else { p.accent };
                self.fill(btn, 6.0, bg);
                self.text("添加账号", btn, F_BTN, p.on_accent);
                if v.keyboard_focus && v.focus == Hit::HeroPrimary {
                    self.stroke([btn[0] - 2.0, btn[1] - 2.0, btn[2] + 4.0, btn[3] + 4.0], 8.0, 2.0, p.focus);
                }
            }
            if let Some(btn) = l.hero_secondary {
                let bg = if v.hover == Hit::HeroSecondary { p.hover } else { p.muted };
                self.fill(btn, 6.0, bg);
                self.stroke([btn[0] + 0.5, btn[1] + 0.5, btn[2] - 1.0, btn[3] - 1.0], 5.5, 1.0, p.divider);
                self.text("重新查找窗口", btn, F_BTN, p.ink);
                if v.keyboard_focus && v.focus == Hit::HeroSecondary {
                    self.stroke([btn[0] - 2.0, btn[1] - 2.0, btn[2] + 4.0, btn[3] + 4.0], 8.0, 2.0, p.focus);
                }
            }
            if v.qq_classic_count > 0 {
                let bw = (l.w_dip - 48.0).min(388.0).max(0.0);
                let bh = 52.0;
                let by = (cy + 134.0).min(l.h_dip - bh - 12.0).max(cy + 122.0);
                self.draw_qq_classic_banner([cx - bw / 2.0, by, bw, bh], v.qq_classic_count, p);
            }
        }

    }

    unsafe fn draw_header(&mut self, v: &HostView, l: &Layout, p: Palette) {
        let header = HEADER_HEIGHT as f32;
        let (background, dark) = resolve_header_style(v.header_dark, v.header_bg);
        let custom = v.header_bg.is_some() && !p.high_contrast;
        let ink = if p.high_contrast { p.ink } else if dark { 0xF2F2F2 } else { 0x1F1F1F };
        let wash = if dark { 0xFFFFFF } else { 0x000000 };
        self.fill([0.0, 0.0, l.w_dip, header], 0.0, background);
        if l.show_vacant {
            self.fill_a([0.0, header - 1.0, l.w_dip, 1.0], 0.0, wash, 0.12);
        }

        // 左上角 Logo 作为「更多操作」菜单入口。
        if v.pressed == Hit::More {
            self.fill_a(l.more_btn, 0.0, wash, 0.14);
        } else if v.hover == Hit::More {
            self.fill_a(l.more_btn, 0.0, wash, 0.09);
        }
        if let Some(icon) = self.app_icon_bitmap_for(22.0) {
            self.active_target().0.DrawBitmap(
                &icon,
                Some(&D2D_RECT_F { left: 9.0, top: 9.0, right: 31.0, bottom: 31.0 }),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        if v.keyboard_focus && v.focus == Hit::More {
            self.stroke([2.0, 3.0, 36.0, header - 6.0], 3.0, 1.5, p.focus);
        }
        self.fill_a([39.5, 10.0, 1.0, 20.0], 0.0, wash, 0.10);
        self.draw_win_buttons(l, v, Palette { ink, dark, ..p });

        if l.account_clip[2] > 0.0 {
            self.active_target().0.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: l.account_clip[0],
                    top: 0.0,
                    right: l.account_clip[0] + l.account_clip[2],
                    bottom: header,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            for (idx, (item, &row)) in v.visible_items.iter().zip(&l.account_rows).enumerate() {
                let [x, _, w, _] = row;
                if x + w <= l.account_clip[0] || x >= l.account_clip[0] + l.account_clip[2] {
                    continue;
                }
                let hit = Hit::Account(idx);
                let selected = v.active_id == Some(item.id);
                let mut accent = if p.high_contrast { p.accent } else { kind_accent(item.kind) };
                if custom {
                    accent = header_indicator_color(accent, background, ink);
                }
                if selected {
                    let (tint, alpha) = if custom {
                        (wash, if dark { 0.16 } else { 0.10 })
                    } else {
                        (accent, if dark { 0.22 } else { 0.11 })
                    };
                    self.fill_a(row, 0.0, tint, alpha);
                    self.fill([x, header - 2.0, w, 2.0], 0.0, accent);
                } else if v.hover == hit || v.pressed == hit {
                    self.fill_a(row, 0.0, wash, 0.09);
                }
                if v.drag.is_some_and(|(id, target)| id != item.id && target == idx) {
                    self.fill([x, 6.0, 2.0, header - 12.0], 0.0, accent);
                }
                let tile = [x + 10.0, 8.0, 24.0, 24.0];
                let alpha = if v.drag.is_some_and(|(id, _)| id == item.id) {
                    0.48
                } else if item.embedded {
                    1.0
                } else {
                    0.76
                };
                self.draw_item_avatar(item, tile, 24.0, alpha);
                self.fill([x + 24.0, 23.0, 12.0, 12.0], 3.0, background);
                self.draw_platform_badge(x + 25.0, 24.0, 10.0, item.kind);
                let name_width = w - if item.unread { 75.0 } else { 48.0 };
                self.text(&item.name, [x + 40.0, 0.0, name_width, header], F_MENU, ink);
                if item.unread {
                    draw_unread_badge(
                        self, [x + w - 30.0, 17.0, 22.0, 14.0], x + w - 3.0,
                        item.count, background, p.badge,
                    );
                }
                if v.keyboard_focus && v.focus == hit {
                    self.stroke([x + 2.0, 3.0, w - 4.0, header - 6.0], 3.0, 1.5, p.focus);
                }
            }
            if let Some(btn) = l.no_unread_btn {
                if v.hover == Hit::NoUnreadReset {
                    self.fill_a(btn, 0.0, wash, 0.09);
                }
                self.text("显示全部账号", btn, F_SUB_C, ink);
                if v.keyboard_focus && v.focus == Hit::NoUnreadReset {
                    self.stroke([btn[0] + 2.0, 3.0, btn[2] - 4.0, header - 6.0], 3.0, 1.5, p.focus);
                }
            }
            self.active_target().0.PopAxisAlignedClip();
        }

        for hit in [Hit::Add, Hit::ScrollBack, Hit::ScrollForward] {
            let Some(btn) = l.hit_rect(hit) else { continue };
            if v.hover == hit || v.pressed == hit {
                self.fill_a(btn, 0.0, wash, 0.09);
            }
            let cx = btn[0] + btn[2] / 2.0;
            let cy = header / 2.0;
            match hit {
                Hit::Add => self.draw_plus_icon(cx, cy, 5.0, ink),
                _ => {
                    let dx = if hit == Hit::ScrollBack { -1.0 } else { 1.0 };
                    self.line(cx - dx * 2.0, cy - 4.0, cx + dx * 2.0, cy, 1.4, ink);
                    self.line(cx + dx * 2.0, cy, cx - dx * 2.0, cy + 4.0, 1.4, ink);
                }
            }
            if v.keyboard_focus && v.focus == hit {
                self.stroke([btn[0] + 2.0, 3.0, btn[2] - 4.0, header - 6.0], 3.0, 1.5, p.focus);
            }
        }
    }

}

fn header_indicator_color(accent: u32, background: u32, ink: u32) -> u32 {
    let distance_squared: i32 = [16, 8, 0].into_iter().map(|shift| {
        let a = ((accent >> shift) & 0xFF) as i32;
        let b = ((background >> shift) & 0xFF) as i32;
        (a - b).pow(2)
    }).sum();
    if distance_squared < 64 * 64 || (rgb_luma(accent) - rgb_luma(background)).abs() < 30.0 {
        ink
    } else {
        accent
    }
}

unsafe fn draw_unread_badge(
    canvas: &Canvas,
    tile: [f32; 4],
    bound_w: f32,
    count: u32,
    ring_bg: u32,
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
        canvas.fill([bx - 1.5, by - 1.5, bw + 3.0, bh + 3.0], (bh + 3.0) / 2.0, ring_bg);
        canvas.fill([bx, by, bw, bh], bh / 2.0, badge_rgb);
        canvas.text(&label, [bx, by - 0.5, bw, bh], F_TINY_C, 0xFFFFFF);
    } else {
        let cx = (tile[0] + tile[2] - 1.0).min(bound_w - 5.0);
        let cy = (tile[1] + 1.5).max(5.0);
        canvas.dot(cx, cy, 5.0, ring_bg);
        canvas.dot(cx, cy, 3.5, badge_rgb);
    }
}

#[test]
fn qq_classic_hint_fits_dialog_and_toast_width() {
    unsafe {
        let canvas = Canvas::new().expect("Canvas::new");
        let w_tip = canvas.measure_text(QQ_EFFICIENCY_TIP, F_SUB);
        let w1 = canvas.measure_text(&qq_classic_hint_line1(99), F_SUB);
        let w2 = canvas.measure_text(QQ_CLASSIC_HINT_LINE2, F_SUB);
        let wt = canvas.measure_text(&qq_classic_toast_text(99), F_BTN);
        // 400 DIP 弹窗卡片宽 352，左右内边距各 10 -> 文本区 332 DIP
        assert!(w_tip <= 324.0, "efficiency tip too wide for 400 DIP dialog: {w_tip}");
        assert!(w1 <= 324.0, "line1 too wide for 400 DIP dialog: {w1}");
        assert!(w2 <= 324.0, "line2 too wide for 400 DIP dialog: {w2}");
        // Toast 最大宽 520 DIP，左右内边距共 40 -> 文本区 480 DIP
        assert!(wt <= 480.0, "toast too wide: {wt}");
    }
}
