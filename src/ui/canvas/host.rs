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

    unsafe fn draw_inbox_icon(&self, cx: f32, cy: f32, rgb: u32, stroke_w: f32) {
        self.stroke([cx - 8.5, cy - 6.5, 17.0, 13.0], 2.0, stroke_w, rgb);
        self.line(cx - 7.5, cy - 5.2, cx, cy + 0.8, stroke_w, rgb);
        self.line(cx, cy + 0.8, cx + 7.5, cy - 5.2, stroke_w, rgb);
    }

    unsafe fn draw_next_icon(&self, cx: f32, cy: f32, rgb: u32) {
        self.line(cx - 5.5, cy - 5.5, cx, cy - 0.5, 1.7, rgb);
        self.line(cx, cy - 0.5, cx + 5.5, cy - 5.5, 1.7, rgb);
        self.line(cx - 5.5, cy + 1.0, cx, cy + 6.0, 1.7, rgb);
        self.line(cx, cy + 6.0, cx + 5.5, cy + 1.0, 1.7, rgb);
    }

    unsafe fn draw_settings_icon(&self, cx: f32, cy: f32, rgb: u32) {
        self.stroke([cx - 3.2, cy - 3.2, 6.4, 6.4], 3.2, 1.6, rgb);
        self.stroke([cx - 7.0, cy - 7.0, 14.0, 14.0], 7.0, 1.5, rgb);
        for deg in [0.0f32, 60.0, 120.0, 180.0, 240.0, 300.0] {
            let rad = deg.to_radians();
            let (dx, dy) = (rad.cos(), rad.sin());
            self.line(
                cx + dx * 6.5,
                cy + dy * 6.5,
                cx + dx * 9.0,
                cy + dy * 9.0,
                1.8,
                rgb,
            );
        }
    }

    pub(crate) unsafe fn draw_platform_badge(&self, x: f32, y: f32, size: f32, kind: Kind) {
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
                self.fill(rect, 0.0, p.muted);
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
        side_only: bool,
    ) {
        if self.dcomp.is_some() {
            if self.paint_host_dcomp(host, v, l, side_only).is_ok() {
                return;
            }
            if !self.dcomp_retried {
                self.dcomp_retried = true;
                self.dcomp = None;
                self.dcomp = DCompSurface::new(&self.factory, host);
                if self.dcomp.is_some() && self.paint_host_dcomp(host, v, l, side_only).is_ok() {
                    return;
                }
            }
            self.dcomp = None;
            if self.glass_host {
                // DComp 永久降级到 GDI DCRenderTarget 时立即关闭宿主玻璃，防止 GDI(alpha=0) 把窗口画透明。
                self.glass_host = false;
                desktop::disable_glass_host(host);
                client::set_pane_glass(false);
            }
        }
        self.paint_host_dc(host, dc, v, l, side_only);
    }

    pub unsafe fn paint_host_dc(
        &mut self,
        host: HWND,
        dc: HDC,
        v: &HostView,
        l: &Layout,
        side_only: bool,
    ) {
        let prev = self.active_dcomp.replace(false);
        let mut r = rect(host);
        if side_only {
            r.right = r.right.min(l.side_px).max(r.left + 1);
        }
        let dpi = l.dpi as u32;
        if self.begin(dc, r, dpi) {
            let p = palette(v.dark);
            self.dc.Clear(Some(&color(p.frame)));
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
        side_only: bool,
    ) -> Result<()> {
        let r = rect(host);
        if r.right <= r.left || r.bottom <= r.top {
            return Ok(());
        }
        let dpi_u = (l.dpi as u32).max(96);
        let dpi_f = dpi_u as f32;
        self.current_dpi.set(dpi_u);
        let p = palette(v.dark);
        let want_bg = compute_surface_bg(
            p.frame,
            self.glass_host,
            l.show_vacant,
            v.active_item.as_ref(),
            l.side_px,
        );
        let (dxgi_surf, target_bmp, extra_clip) = {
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
            let update_w = if side_only {
                r.right.min(l.side_px).max(1)
            } else {
                r.right
            };
            let update_h = r.bottom;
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
        d.end_region(dxgi_surf, target_bmp, extra_clip)
    }

    unsafe fn draw_host_body(&mut self, v: &HostView, l: &Layout, p: Palette) {
        if !l.show_vacant {
            return;
        }
        // 平面直边中性灰空态承载区：0 外边距、0 投影、0 大圆角，与客户端原生风格一致。
        let side_dip = side_width(true) as f32;
        let gw = (l.w_dip - side_dip).max(0.0);
        if gw > 0.0 {
            self.fill([side_dip, 0.0, gw, l.h_dip], 0.0, p.ground);
        }
        self.draw_win_buttons(l, v, p);
        let cx = side_dip + gw / 2.0;
        let cy = l.h_dip / 2.0;
        if let Some(item) = &v.active_item {
            self.draw_platform_badge(cx - 22.0, cy - 96.0, 44.0, item.kind);
            self.text(&item.name, [side_dip + 24.0, cy - 40.0, (gw - 48.0).max(0.0), 30.0], F_HERO, p.ink);
            if let Some(err) = item.failed {
                self.text(err, [side_dip + 24.0, cy - 6.0, (gw - 48.0).max(0.0), 26.0], F_SUB_C, p.danger);
            } else {
                let msg = format!("{} 正在独立运行。接入后，可以在左栏切换到这个窗口。", item.kind.label());
                self.text(&msg, [side_dip + 24.0, cy - 6.0, (gw - 48.0).max(0.0), 26.0], F_SUB_C, p.minor);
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
            self.text("添加第一个窗口", [side_dip + 24.0, cy - 40.0, (gw - 48.0).max(0.0), 30.0], F_HERO, p.ink);
            self.text(
                "选择微信或 QQ，把已登录的窗口放到这里。",
                [side_dip + 24.0, cy - 6.0, (gw - 48.0).max(0.0), 26.0],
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
                let bw = (gw - 48.0).min(388.0).max(0.0);
                let bh = 52.0;
                let by = (cy + 134.0).min(l.h_dip - bh - 12.0).max(cy + 122.0);
                self.draw_qq_classic_banner([cx - bw / 2.0, by, bw, bh], v.qq_classic_count, p);
            }
        }

        // 左侧直边贴靠中性窄轨（0 外边距、0 投影、1px 右侧分割线）
        self.fill(l.rail, 0.0, p.rail);
        self.fill([side_dip - 1.0, 0.0, 1.0, l.h_dip], 0.0, p.divider);

        self.active_target().0.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: l.account_clip[0],
                top: l.account_clip[1],
                right: l.account_clip[0] + l.account_clip[2],
                bottom: l.account_clip[1] + l.account_clip[3],
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        for (idx, item) in v.visible_items.iter().enumerate() {
            let Some(&row) = l.account_rows.get(idx) else {
                continue;
            };
            if row[1] + row[3] < l.account_clip[1] || row[1] > l.account_clip[1] + l.account_clip[3] {
                continue;
            }
            let is_active = v.active_id == Some(item.id);
            let is_hover = v.hover == Hit::Account(idx);
            let is_dragging = v.drag.is_some_and(|(id, _)| id == item.id);
            let drop_target = v.drag.is_some_and(|(id, target)| id != item.id && target == idx);

            let row_bg = if is_active {
                p.rail_hover
            } else if is_hover {
                p.hover
            } else {
                p.rail
            };
            if is_active || is_hover {
                self.fill([0.0, row[1], side_dip - 1.0, row[3]], 0.0, row_bg);
            }
            if is_active {
                self.fill([0.0, row[1] + 11.0, 3.0, row[3] - 22.0], 0.0, kind_accent(item.kind));
            }
            if drop_target {
                self.fill([8.0, row[1], side_dip - 16.0, 2.0], 0.0, kind_accent(item.kind));
            }

            let tile_s = 30.0f32;
            let tile = [
                (side_dip - 1.0 - tile_s) / 2.0,
                row[1] + (row[3] - tile_s) / 2.0,
                tile_s,
                tile_s,
            ];
            let tile_alpha = if is_dragging {
                0.48
            } else if !item.embedded {
                0.76
            } else {
                1.0
            };
            self.draw_item_avatar(item, tile, tile_s, tile_alpha);
            let outline_rgb = if p.dark { 0xFFFFFF } else { 0x000000 };
            let outline_a = if p.dark { 0.10 } else { 0.08 };
            self.stroke_a([tile[0] + 0.5, tile[1] + 0.5, tile_s - 1.0, tile_s - 1.0], 5.5, 1.0, outline_rgb, outline_a);

            // 右下角精简平台微标（带与行底同色外描边）
            let pb = 12.0;
            let px = tile[0] + tile_s - pb + 3.0;
            let py = tile[1] + tile_s - pb + 3.0;
            self.fill([px - 1.5, py - 1.5, pb + 3.0, pb + 3.0], 4.0, row_bg);
            self.draw_platform_badge(px, py, pb, item.kind);

            if !item.embedded {
                let mark = [tile[0] + tile_s - 10.0, tile[1] - 4.0, 14.0, 14.0];
                self.fill([mark[0] - 1.5, mark[1] - 1.5, mark[2] + 3.0, mark[3] + 3.0], 8.5, row_bg);
                self.fill(mark, 7.0, p.muted);
                self.text("↗", mark, F_TINY_C, p.ink);
            } else if item.unread {
                draw_unread_badge(self, tile, side_dip - 1.0, item.count, row_bg, p.badge);
            }

            if v.keyboard_focus && v.focus == Hit::Account(idx) {
                self.stroke([3.0, row[1] + 2.0, side_dip - 7.0, row[3] - 4.0], 5.0, 1.5, p.focus);
            }
        }

        if let Some(btn) = l.no_unread_btn {
            if v.hover == Hit::NoUnreadReset {
                self.fill(btn, 5.0, p.rail_hover);
            }
            self.text("✓", btn, F_SUB_C, p.rail_icon);
            if v.keyboard_focus && v.focus == Hit::NoUnreadReset {
                self.stroke(btn, 5.0, 1.5, p.focus);
            }
        }

        let add_r = l.add_btn;
        if add_r[1] + add_r[3] >= l.account_clip[1] && add_r[1] <= l.account_clip[1] + l.account_clip[3] {
            let cx = (side_dip - 1.0) / 2.0;
            let cy = add_r[1] + add_r[3] / 2.0;
            let sq = [cx - 15.0, cy - 15.0, 30.0, 30.0];
            self.fill(sq, 6.0, if v.hover == Hit::Add { p.rail_hover } else { p.muted });
            self.draw_plus_icon(cx, cy, 5.5, p.rail_icon);
            if v.keyboard_focus && v.focus == Hit::Add {
                self.stroke([sq[0] - 2.0, sq[1] - 2.0, sq[2] + 4.0, sq[3] + 4.0], 8.0, 1.5, p.focus);
            }
        }

        self.active_target().0.PopAxisAlignedClip();

        for (hit, btn, active_on) in [
            (Hit::Filter, l.filter_btn, v.only_unread),
            (Hit::NextUnread, l.next_btn, false),
            (Hit::Settings, l.settings_btn, false),
        ] {
            let hovered = v.hover == hit;
            if active_on || hovered {
                self.fill(btn, 5.0, p.rail_hover);
            }
            let icon_rgb = if active_on { p.accent } else { p.rail_icon };
            let icx = btn[0] + btn[2] / 2.0;
            let icy = btn[1] + btn[3] / 2.0;
            match hit {
                Hit::Filter => self.draw_inbox_icon(icx, icy, icon_rgb, if active_on { 2.0 } else { 1.5 }),
                Hit::NextUnread => self.draw_next_icon(icx, icy, icon_rgb),
                Hit::Settings => self.draw_settings_icon(icx, icy, icon_rgb),
                _ => {}
            }
            if hit == Hit::Settings && v.update_available {
                let (dx, dy) = (btn[0] + btn[2] - 7.0, btn[1] + 7.0);
                let ring = if hovered { p.rail_hover } else { p.rail };
                self.dot(dx, dy, 4.2, ring);
                self.dot(dx, dy, 2.8, p.badge);
            }
            if v.keyboard_focus && v.focus == hit {
                self.stroke([btn[0] + 1.0, btn[1] + 1.0, btn[2] - 2.0, btn[3] - 2.0], 5.0, 1.5, p.focus);
            }
        }
        self.fill([12.0, l.divider_y, (side_dip - 25.0).max(0.0), 1.0], 0.0, p.divider);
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
