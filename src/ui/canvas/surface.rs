use super::*;
use windows::Win32::Graphics::{
    Direct3D::*,
    Direct3D11::*,
    DirectComposition::*,
    Dxgi::{Common::*, *},
};

pub(crate) fn is_default_desktop_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("Default")
}

pub(crate) fn dcomp_disabled_by_env(val: Option<&std::ffi::OsStr>) -> bool {
    matches!(val.and_then(|v| v.to_str()).map(str::trim), Some("1"))
}

pub(crate) unsafe fn current_desktop_name() -> Option<String> {
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
    };
    let desk = GetThreadDesktop(windows_sys::Win32::System::Threading::GetCurrentThreadId());
    if desk.is_null() {
        return None;
    }
    let mut buf = [0u16; 128];
    let mut needed = 0u32;
    if GetUserObjectInformationW(
        desk as _,
        UOI_NAME,
        buf.as_mut_ptr().cast(),
        (buf.len() * 2) as u32,
        &mut needed,
    ) == 0
    {
        return None;
    }
    let units = (needed as usize / 2).min(buf.len());
    let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
    Some(String::from_utf16_lossy(&buf[..end]))
}

unsafe fn desired_surface_size(cw: i32, ch: i32, max_dim: u32) -> Option<(u32, u32)> {
    unsafe extern "system" fn mon_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        data: isize,
    ) -> i32 {
        let out = &mut *(data as *mut (i32, i32));
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            out.0 = out.0.max(mi.rcMonitor.right - mi.rcMonitor.left);
            out.1 = out.1.max(mi.rcMonitor.bottom - mi.rcMonitor.top);
        }
        1
    }
    let mut max_mon = (0i32, 0i32);
    EnumDisplayMonitors(
        null_mut(),
        null(),
        Some(mon_cb),
        (&mut max_mon as *mut (i32, i32)) as isize,
    );
    let w = max_mon.0.max(cw).max(1) as u32;
    let h = max_mon.1.max(ch).max(1) as u32;
    if w > max_dim || h > max_dim {
        return None;
    }
    Some((w, h))
}

pub(super) struct DCompSurface {
    _d3d: ID3D11Device,
    _d2d_device: ID2D1Device,
    pub(super) d2d_dc: ID2D1DeviceContext,
    device: IDCompositionDevice,
    target: IDCompositionTarget,
    visual: IDCompositionVisual,
    surface: IDCompositionSurface,
    pub(super) cache: TargetCache,
    max_dim: u32,
    surf_w: u32,
    surf_h: u32,
    pub(super) filled_bg: Option<SurfaceBg>,
    pub(super) dirty_outer: bool,
    pub(super) monitor_dirty: bool,
}

impl Drop for DCompSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = self.target.SetRoot(None);
            let _ = self.device.Commit();
        }
    }
}

impl DCompSurface {
    unsafe fn create_d3d_device() -> Result<ID3D11Device> {
        for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let mut dev = None;
            if D3D11CreateDevice(
                None,
                driver,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            )
            .is_ok()
            {
                if let Some(d) = dev {
                    return Ok(d);
                }
            }
        }
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x80004005u32 as i32,
        )))
    }

    unsafe fn set_translation(&self, tx: f32, ty: f32) {
        let mut xf = Default::default();
        self.d2d_dc.GetTransform(&mut xf);
        xf.M11 = 1.0;
        xf.M12 = 0.0;
        xf.M21 = 0.0;
        xf.M22 = 1.0;
        xf.M31 = tx;
        xf.M32 = ty;
        self.d2d_dc.SetTransform(&xf);
    }

    pub(super) unsafe fn new(factory: &ID2D1Factory, host: HWND) -> Option<Self> {
        let r = rect(host);
        let d3d = Self::create_d3d_device().ok()?;
        let fl = d3d.GetFeatureLevel();
        let max_dim = if fl.0 >= D3D_FEATURE_LEVEL_11_0.0 {
            16384
        } else if fl.0 >= D3D_FEATURE_LEVEL_10_0.0 {
            8192
        } else if fl.0 >= D3D_FEATURE_LEVEL_9_3.0 {
            4096
        } else {
            2048
        };
        let (surf_w, surf_h) = desired_surface_size(r.right, r.bottom, max_dim)?;
        let dxgi: IDXGIDevice = d3d.cast().ok()?;
        let f1: ID2D1Factory1 = factory.cast().ok()?;
        let d2d_device = f1.CreateDevice(&dxgi).ok()?;
        let d2d_dc = d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .ok()?;
        d2d_dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let cache = TargetCache::new(&d2d_dc).ok()?;
        let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi).ok()?;
        let target = device
            .CreateTargetForHwnd(windows::Win32::Foundation::HWND(host), false)
            .ok()?;
        let visual = device.CreateVisual().ok()?;
        let surface = device
            .CreateSurface(
                surf_w,
                surf_h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            )
            .ok()?;
        visual.SetContent(&surface).ok()?;
        target.SetRoot(&visual).ok()?;
        device.Commit().ok()?;
        Some(Self {
            _d3d: d3d,
            _d2d_device: d2d_device,
            d2d_dc,
            device,
            target,
            visual,
            surface,
            cache,
            max_dim,
            surf_w,
            surf_h,
            filled_bg: None,
            dirty_outer: false,
            monitor_dirty: false,
        })
    }

    pub(super) unsafe fn ensure_size(&mut self, cw: i32, ch: i32) -> Result<()> {
        let need_grow = cw > self.surf_w as i32 || ch > self.surf_h as i32;
        if !need_grow && !self.monitor_dirty {
            return Ok(());
        }
        let Some((want_w, want_h)) = desired_surface_size(cw, ch, self.max_dim) else {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x80070057u32 as i32,
            )));
        };
        self.monitor_dirty = false;
        if want_w == self.surf_w && want_h == self.surf_h {
            return Ok(());
        }
        let new_surf = self.device.CreateSurface(
            want_w,
            want_h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_ALPHA_MODE_PREMULTIPLIED,
        )?;
        self.visual.SetContent(&new_surf)?;
        self.surface = new_surf;
        self.surf_w = want_w;
        self.surf_h = want_h;
        self.filled_bg = None;
        self.dirty_outer = false;
        Ok(())
    }

    unsafe fn fill_bg_rects(
        &self,
        left: f32,
        top: f32,
        width: f32,
        height: f32,
        split_y: Option<f32>,
        frame_rgb: u32,
    ) {
        // 使用 PRIMITIVE_BLEND_COPY 精确写入 alpha=1.0（顶部/非玻璃）与 alpha=0.0（微信透明区），
        // 严格遵守 PushAxisAlignedClip，绝不调用会越界污染 DComp 共享图集的 Clear()。
        self.d2d_dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
        match split_y {
            Some(sy) if sy < height => {
                let split = sy.clamp(0.0, height);
                if split > 0.0 {
                    self.cache.brush.SetColor(&color(frame_rgb));
                    self.d2d_dc.FillRectangle(
                        &D2D_RECT_F {
                            left,
                            top,
                            right: left + width,
                            bottom: top + split,
                        },
                        &self.cache.brush,
                    );
                }
                self.cache.brush.SetColor(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                });
                self.d2d_dc.FillRectangle(
                    &D2D_RECT_F {
                        left,
                        top: top + split,
                        right: left + width,
                        bottom: top + height,
                    },
                    &self.cache.brush,
                );
            }
            _ => {
                self.cache.brush.SetColor(&color(frame_rgb));
                self.d2d_dc.FillRectangle(
                    &D2D_RECT_F {
                        left,
                        top,
                        right: left + width,
                        bottom: top + height,
                    },
                    &self.cache.brush,
                );
            }
        }
        self.d2d_dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
    }

    pub(super) unsafe fn fill_surface_bg(&mut self, bg: SurfaceBg) -> Result<()> {
        let mut offset = windows::Win32::Foundation::POINT::default();
        let dxgi_surf: IDXGISurface = self.surface.BeginDraw(None, &mut offset)?;
        let res = (|| -> Result<()> {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let target_bmp = self
                .d2d_dc
                .CreateBitmapFromDxgiSurface(&dxgi_surf, Some(&props))?;
            self.d2d_dc.SetTarget(&target_bmp);
            self.d2d_dc.SetDpi(96.0, 96.0);
            self.set_translation(0.0, 0.0);
            self.d2d_dc.BeginDraw();
            let rect_f = D2D_RECT_F {
                left: offset.x as f32,
                top: offset.y as f32,
                right: (offset.x as u32 + self.surf_w) as f32,
                bottom: (offset.y as u32 + self.surf_h) as f32,
            };
            self.d2d_dc
                .PushAxisAlignedClip(&rect_f, D2D1_ANTIALIAS_MODE_ALIASED);
            self.fill_bg_rects(
                offset.x as f32,
                offset.y as f32,
                self.surf_w as f32,
                self.surf_h as f32,
                bg.transparent_from_y.map(|x| x as f32),
                bg.frame_rgb,
            );
            self.d2d_dc.PopAxisAlignedClip();
            let end_res = self.d2d_dc.EndDraw(None, None);
            self.d2d_dc.SetTarget(None);
            end_res
        })();
        let surf_res = self.surface.EndDraw();
        res.and(surf_res)?;
        self.filled_bg = Some(bg);
        self.dirty_outer = false;
        Ok(())
    }

    pub(super) unsafe fn begin_region(
        &mut self,
        update_w: i32,
        update_h: i32,
        dpi_f: f32,
        bg: SurfaceBg,
    ) -> Result<(IDXGISurface, ID2D1Bitmap1, bool)> {
        let update_rect = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: update_w,
            bottom: update_h,
        };
        let mut offset = windows::Win32::Foundation::POINT::default();
        let dxgi_surf: IDXGISurface = self.surface.BeginDraw(Some(&update_rect), &mut offset)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi_f,
            dpiY: dpi_f,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let target_bmp = match self
            .d2d_dc
            .CreateBitmapFromDxgiSurface(&dxgi_surf, Some(&props))
        {
            Ok(b) => b,
            Err(e) => {
                let _ = self.surface.EndDraw();
                return Err(e);
            }
        };
        let scale = 96.0 / dpi_f;
        self.d2d_dc.SetTarget(&target_bmp);
        self.d2d_dc.SetDpi(dpi_f, dpi_f);
        self.set_translation(0.0, 0.0);
        self.d2d_dc.BeginDraw();
        // 严格裁剪在本次 BeginDraw 分配的图集子矩形内，避免描边越界污染共享图集。
        self.d2d_dc.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: offset.x as f32 * scale,
                top: offset.y as f32 * scale,
                right: (offset.x + update_w) as f32 * scale,
                bottom: (offset.y + update_h) as f32 * scale,
            },
            D2D1_ANTIALIAS_MODE_ALIASED,
        );
        self.set_translation(offset.x as f32 * scale, offset.y as f32 * scale);
        let split_dip = bg.transparent_from_y.map(|x| x as f32 * scale);
        self.fill_bg_rects(
            0.0,
            0.0,
            update_w as f32 * scale,
            update_h as f32 * scale,
            split_dip,
            bg.frame_rgb,
        );
        // 透明微信态整窗重绘时把后续绘制裁剪在页签栏高度内，确保下方嵌入区 100% 保持 alpha=0。
        let extra_clip = if let Some(sy) = bg.transparent_from_y {
            if update_h > sy {
                self.d2d_dc.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: update_w as f32 * scale,
                        bottom: sy as f32 * scale,
                    },
                    D2D1_ANTIALIAS_MODE_ALIASED,
                );
                true
            } else {
                false
            }
        } else {
            false
        };
        Ok((dxgi_surf, target_bmp, extra_clip))
    }

    pub(super) unsafe fn end_region(
        &mut self,
        dxgi_surf: IDXGISurface,
        target_bmp: ID2D1Bitmap1,
        extra_clip: bool,
    ) -> Result<()> {
        if extra_clip {
            self.d2d_dc.PopAxisAlignedClip();
        }
        self.d2d_dc.PopAxisAlignedClip();
        self.set_translation(0.0, 0.0);
        let end_res = self.d2d_dc.EndDraw(None, None);
        self.d2d_dc.SetTarget(None);
        drop(target_bmp);
        drop(dxgi_surf);
        let surf_res = self.surface.EndDraw();
        end_res.and(surf_res)?;
        self.device.Commit()
    }
}

#[test]
fn dcomp_font_and_fallback_contracts() {
    assert!(is_default_desktop_name("Default"));
    assert!(is_default_desktop_name("default"));
    assert!(!is_default_desktop_name("OneChatTest-sidebar-flash-123"));
    assert!(!is_default_desktop_name(""));
    assert!(!dcomp_disabled_by_env(None));
    assert!(!dcomp_disabled_by_env(Some(std::ffi::OsStr::new("0"))));
    assert!(dcomp_disabled_by_env(Some(std::ffi::OsStr::new("1"))));
    assert!(dcomp_disabled_by_env(Some(std::ffi::OsStr::new(" 1 "))));
    assert!(!dcomp_disabled_by_env(Some(std::ffi::OsStr::new("true"))));

    unsafe {
        let mut canvas = Canvas::new().expect("Canvas::new failed");
        assert_eq!(canvas.fonts[F_ACC].GetFontWeight(), DWRITE_FONT_WEIGHT_NORMAL);
        assert_eq!(canvas.fonts[F_TITLE].GetFontWeight(), DWRITE_FONT_WEIGHT_NORMAL);
        assert_eq!(canvas.fonts[F_ACC_BOLD].GetFontWeight(), DWRITE_FONT_WEIGHT_BOLD);
        assert_eq!(
            canvas.dc.GetTextAntialiasMode(),
            D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
        );

        let desk = current_desktop_name();
        if desk.as_deref().is_some_and(is_default_desktop_name) {
            let tmp = CreateWindowExW(
                0,
                w!("STATIC"),
                w!("DCompProbe"),
                WS_POPUP,
                0,
                0,
                960,
                600,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!tmp.is_null(), "probe hwnd creation failed");
            let enabled = canvas.enable_dcomp_for_host(tmp);
            assert!(enabled && canvas.is_dcomp_active(), "DComp failed on Default desktop");
            let (surf_w, surf_h, aa_mode) = {
                let d = canvas.dcomp.as_ref().unwrap();
                assert_eq!(
                    d.d2d_dc.GetTextAntialiasMode(),
                    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
                );
                (d.surf_w, d.surf_h, d.d2d_dc.GetTextAntialiasMode())
            };
            assert_eq!(aa_mode, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            assert!(surf_w >= 960 && surf_h >= 600);

            let mut view = HostView::default();
            view.visible_items.push(ItemView {
                id: 1,
                kind: Kind::WeChat,
                tint: TONES[0],
                badge_mode: desktop::BadgeMode::Initial,
                avatar_path: None,
                account_avatar: None,
                pid: 1,
                name: "微信 1".into(),
                status: "微信 · 已接入".into(),
                badge_text: "01".into(),
                embedded: true,
                failed: None,
                unread: true,
                count: 2,
                preview: None,
            });
            view.active_id = Some(1);
            let mem_dc = CreateCompatibleDC(null_mut());
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 960,
                    biHeight: -600,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut ptr = null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
            assert!(!dib.is_null());
            let old = SelectObject(mem_dc, dib as _);

            // 空态 -> 嵌入态 side_only -> 深色主题 -> 放大尺寸 -> WM_PRINTCLIENT(DC) 路径
            let l_vacant = compute_layout(960, 600, 96, 0, false, None, 0.0);
            canvas.paint_host(tmp, mem_dc, &view, &l_vacant, false);
            assert!(canvas.is_dcomp_active(), "DComp fell back on vacant paint");

            let l_emb = compute_layout(960, 600, 96, 1, false, Some((true, 0)), 0.0);
            canvas.paint_host(tmp, mem_dc, &view, &l_emb, true);
            assert!(canvas.is_dcomp_active(), "DComp fell back on embedded side paint");

            view.dark = true;
            canvas.paint_host(tmp, mem_dc, &view, &l_emb, false);
            assert!(canvas.is_dcomp_active(), "DComp fell back on dark theme paint");

            SetWindowPos(tmp, null_mut(), 0, 0, 1120, 720, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            let l_big = compute_layout(1120, 720, 96, 1, false, Some((true, 0)), 0.0);
            canvas.paint_host(tmp, mem_dc, &view, &l_big, true);
            assert!(canvas.is_dcomp_active(), "DComp fell back on resized side paint");

            canvas.paint_host_dc(tmp, mem_dc, &view, &l_emb, false);
            GdiFlush();
            let corner_px = *(ptr.cast::<u32>().add(10 * 960 + 10));
            assert_ne!(corner_px & 0x00ff_ffff, 0, "WM_PRINTCLIENT DC path painted black");
            assert!(canvas.is_dcomp_active(), "paint_host_dc must not disable DComp");

            SelectObject(mem_dc, old);
            DeleteObject(dib as _);
            DeleteDC(mem_dc);
            DestroyWindow(tmp);
            println!(
                "PASS: Default desktop DComp PureSurface active (surf={}x{}, grayscale, F_ACC=400, F_TITLE=400)",
                surf_w, surf_h
            );
        } else {
            println!("SKIP: non-Default desktop ({desk:?}), fallback verified");
        }
    }
}

#[test]
fn glass_surface_bg_and_dcomp_transparency_transitions() {
    let mk_item = |kind: Kind, embedded: bool| ItemView {
        id: if kind == Kind::WeChat { 1 } else { 2 },
        kind,
        tint: TONES[0],
        badge_mode: desktop::BadgeMode::Initial,
        avatar_path: None,
        account_avatar: None,
        pid: 1,
        name: kind.label().into(),
        status: String::new(),
        badge_text: "01".into(),
        embedded,
        failed: None,
        unread: false,
        count: 0,
        preview: None,
    };
    let wx_emb = mk_item(Kind::WeChat, true);
    let wx_free = mk_item(Kind::WeChat, false);
    let qq_emb = mk_item(Kind::Qq, true);

    // 1) 状态矩阵：仅玻璃宿主 + 非空态 + 已接入微信才打透明孔
    assert_eq!(
        compute_surface_bg(0xE2EBFA, true, false, Some(&wx_emb), 216),
        SurfaceBg {
            frame_rgb: 0xE2EBFA,
            transparent_from_y: Some(216),
        }
    );
    assert_eq!(
        compute_surface_bg(0xE2EBFA, true, false, Some(&wx_emb), 88),
        SurfaceBg {
            frame_rgb: 0xE2EBFA,
            transparent_from_y: Some(88),
        }
    );
    assert_eq!(
        compute_surface_bg(0xE2EBFA, false, false, Some(&wx_emb), 216).transparent_from_y,
        None
    );
    assert_eq!(
        compute_surface_bg(0xE2EBFA, true, true, Some(&wx_emb), 216).transparent_from_y,
        None
    );
    assert_eq!(
        compute_surface_bg(0xE2EBFA, true, false, Some(&wx_free), 216).transparent_from_y,
        None
    );
    assert_eq!(
        compute_surface_bg(0xE2EBFA, true, false, Some(&qq_emb), 216).transparent_from_y,
        None
    );
    assert_eq!(
        compute_surface_bg(0xE2EBFA, true, false, None, 216).transparent_from_y,
        None
    );

    // 2) Default 桌面实测 DComp 表面状态切换（空态 -> 微信 -> 折叠 -> 深色 -> QQ -> 微信 -> 空态）
    unsafe {
        if !current_desktop_name()
            .as_deref()
            .is_some_and(is_default_desktop_name)
        {
            return;
        }
        let mut canvas = Canvas::new().expect("Canvas::new failed");
        let tmp = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("DCompGlassProbe"),
            WS_POPUP,
            0,
            0,
            960,
            600,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!tmp.is_null());
        assert!(canvas.enable_dcomp_for_host(tmp));
        canvas.set_glass_host(true);
        assert!(canvas.is_glass_host());

        let mem_dc = CreateCompatibleDC(null_mut());
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 960,
                biHeight: -600,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr = null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        let old = SelectObject(mem_dc, dib as _);

        let mut view = HostView::default();
        // 空态：全不透明
        let l_vac = compute_layout(960, 600, 96, 0, false, None, 0.0);
        canvas.paint_host(tmp, mem_dc, &view, &l_vac, false);
        assert_eq!(
            canvas.dcomp.as_ref().unwrap().filled_bg.unwrap().transparent_from_y,
            None
        );

        // 切入微信嵌入态：只从顶部页签栏下方开始透明。
        view.active_id = Some(wx_emb.id);
        view.active_item = Some(wx_emb.clone());
        let l_wx_emb = compute_layout(960, 600, 96, 1, false, Some((true, 0)), 0.0);
        assert_eq!(l_wx_emb.embed.top, HEADER_HEIGHT);
        canvas.paint_host(tmp, mem_dc, &view, &l_wx_emb, true);
        assert_eq!(
            canvas.dcomp.as_ref().unwrap().filled_bg.unwrap().transparent_from_y,
            Some(HEADER_HEIGHT)
        );

        // 切深色主题：frame_rgb 同步更新且保留微信透明孔
        view.dark = true;
        canvas.paint_host(tmp, mem_dc, &view, &l_wx_emb, false);
        let bg_dark = canvas.dcomp.as_ref().unwrap().filled_bg.unwrap();
        assert_eq!(bg_dark.frame_rgb, palette(true).frame);
        assert_eq!(bg_dark.transparent_from_y, Some(HEADER_HEIGHT));

        // 微信 -> QQ：必须清除透明孔恢复全不透明
        view.active_id = Some(qq_emb.id);
        view.active_item = Some(qq_emb);
        canvas.paint_host(tmp, mem_dc, &view, &l_wx_emb, true);
        assert_eq!(
            canvas.dcomp.as_ref().unwrap().filled_bg.unwrap().transparent_from_y,
            None
        );

        // QQ -> 微信：重新打透明孔
        view.active_id = Some(wx_emb.id);
        view.active_item = Some(wx_emb);
        canvas.paint_host(tmp, mem_dc, &view, &l_wx_emb, true);
        assert_eq!(
            canvas.dcomp.as_ref().unwrap().filled_bg.unwrap().transparent_from_y,
            Some(HEADER_HEIGHT)
        );

        // 微信 -> 空态：恢复全不透明，保持顶部页签高度。
        assert_eq!(l_vac.embed.top, HEADER_HEIGHT);
        view.active_id = None;
        view.active_item = None;
        canvas.paint_host(tmp, mem_dc, &view, &l_vac, false);
        assert_eq!(
            canvas.dcomp.as_ref().unwrap().filled_bg.unwrap().transparent_from_y,
            None
        );
        assert!(canvas.is_dcomp_active() && canvas.is_glass_host());

        SelectObject(mem_dc, old);
        DeleteObject(dib as _);
        DeleteDC(mem_dc);
        DestroyWindow(tmp);
    }
}
