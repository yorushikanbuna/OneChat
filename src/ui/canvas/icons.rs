use super::*;

// 内嵌应用图标（PNG）；微信与 QQ 图标由 Direct2D 原生矢量精确绘制。
const ICON_APP_PNG: &[u8] = include_bytes!("../../assets/onechat.png");

// 微信平台矢量图标路径 (viewBox 0 0 50 50)
const WECHAT_SVG_GREEN: &str = "M4.77,20.83c0,3.73,1.97,7.09,5.06,9.36,.25,.18,.41,.47,.41,.81,0,.11-.02,.21-.05,.32-.25,.93-.64,2.43-.66,2.5-.03,.12-.08,.24-.08,.36,0,.27,.22,.5,.49,.5,.11,0,.19-.04,.28-.09l3.21-1.88c.24-.14,.5-.23,.78-.23,.15,0,.29,.02,.43,.07,1.5,.44,3.11,.68,4.78,.68,8.09,0,14.65-5.54,14.65-12.38s-6.56-12.38-14.65-12.38S4.77,13.99,4.77,20.83";
const WECHAT_SVG_WHITE: &str = "M20.82,30.03c0,5.7,5.46,10.31,12.2,10.31,1.39,0,2.74-.2,3.98-.57,.11-.03,.23-.05,.36-.05,.23,0,.45,.07,.65,.19l2.67,1.56c.07,.04,.15,.08,.23,.08,.22,0,.41-.18,.41-.41,0-.1-.04-.2-.07-.3-.02-.06-.34-1.3-.55-2.08-.02-.09-.04-.17-.04-.26,0-.28,.13-.52,.34-.67,2.57-1.89,4.22-4.69,4.22-7.79,0-5.7-5.46-10.31-12.2-10.31s-12.2,4.62-12.2,10.31";
const WECHAT_SVG_EYES_GRAY: &str = "M35.59,26.88c0,.92,.73,1.66,1.63,1.66s1.63-.74,1.63-1.66-.73-1.66-1.63-1.66-1.63,.74-1.63,1.66M27.43,26.88c0,.92,.73,1.66,1.63,1.66s1.63-.74,1.63-1.66-.73-1.66-1.63-1.66-1.63,.74-1.63,1.66";
const WECHAT_SVG_EYES_GREEN: &str = "M16.48,16.85c0,1.1-.88,1.99-1.96,1.99s-1.96-.89-1.96-1.99,.88-1.99,1.96-1.99,1.96,.89,1.96,1.99M26.28,16.85c0,1.1-.88,1.99-1.96,1.99s-1.96-.89-1.96-1.99,.88-1.99,1.96-1.99,1.96,.89,1.96,1.99";

// QQ 平台矢量图标路径 (viewBox 0 0 50 50)
const QQ_SVG_LAYERS: &[(u32, &str)] = &[
    (0xFAAB07, "M25,43.86c-3.36,0-6.45-1.13-8.44-2.81-1.01,.3-2.3,.79-3.12,1.39-.7,.51-.61,1.04-.48,1.25,.55,.93,9.47,.59,12.04,.3v-.14Zm0,0c3.36,0,6.45-1.13,8.44-2.81,1.01,.3,2.3,.79,3.12,1.39,.7,.51,.61,1.04,.48,1.25-.55,.93-9.47,.59-12.04,.3v-.14Z"),
    (0x000000, "M25.02,23.7c5.55-.04,10.01-1.11,11.52-1.53,.36-.1,.55-.27,.55-.27,0-.05,.02-.9,.02-1.34,0-7.42-3.5-14.87-12.11-14.87-8.61,0-12.11,7.45-12.11,14.87,0,.44,.02,1.29,.02,1.34,0,0,.16,.17,.44,.25,1.39,.39,5.93,1.52,11.62,1.56h.04Zm15.09,6.18c-.34-1.11-.81-2.4-1.29-3.64,0,0-.27-.03-.41,0-4.27,1.24-9.45,2.03-13.39,1.98h-.04c-3.92,.05-9.06-.73-13.32-1.96-.16-.05-.48-.03-.48-.03-.48,1.24-.95,2.53-1.29,3.64-1.64,5.28-1.11,7.47-.71,7.52,.87,.11,3.38-3.98,3.38-3.98,0,4.15,3.75,10.52,12.32,10.58h.23c8.58-.06,12.32-6.43,12.32-10.58,0,0,2.51,4.08,3.38,3.98,.4-.05,.94-2.24-.71-7.52"),
    (0xFFFFFF, "M21.94,16.65c-1.17,.05-2.17-1.28-2.23-2.97-.06-1.69,.83-3.11,2-3.16,1.17-.05,2.16,1.28,2.23,2.97,.06,1.69-.83,3.11-2,3.16m8.36-2.97c-.06,1.69-1.06,3.02-2.23,2.97-1.17-.05-2.06-1.47-2-3.16,.06-1.69,1.06-3.02,2.23-2.97,1.17,.05,2.06,1.47,2,3.16"),
    (0xFAAB07, "M32.37,19.04c-.31-.69-3.46-1.46-7.35-1.46h-.04c-3.89,0-7.03,.77-7.35,1.46-.01,.03-.02,.06-.02,.1,0,.05,.02,.09,.04,.13,.26,.38,3.75,2.28,7.33,2.28h.04c3.57,0,7.06-1.89,7.33-2.28,.03-.04,.04-.09,.04-.13,0-.03,0-.07-.02-.1"),
    (0x000000, "M23.37,13.7c.05,.67-.31,1.26-.82,1.33-.51,.06-.96-.42-1.01-1.09-.05-.67,.31-1.26,.82-1.33,.51-.07,.96,.42,1.01,1.09m3.21,.22c.1-.18,.81-1.16,2.26-.8,.38,.09,.56,.23,.6,.28,.06,.08,.07,.19,.01,.35-.11,.3-.34,.29-.47,.23-.08-.04-1.1-.71-2.03,.29-.06,.07-.18,.09-.29,.01-.11-.08-.15-.25-.09-.37"),
    (0xFFFFFF, "M25.02,27.99h-.04c-2.68,.03-5.94-.32-9.09-.94-.27,1.56-.43,3.52-.29,5.86,.35,5.92,3.87,9.63,9.29,9.69h.22c5.42-.05,8.94-3.77,9.29-9.69,.14-2.34-.02-4.3-.29-5.87-3.15,.62-6.4,.98-9.09,.94"),
    (0xEB1923, "M17.38,27.49v5.82s2.67,.54,5.34,.17v-5.37c-1.69-.1-3.52-.31-5.34-.62"),
    (0xEB1923, "M37.09,21.9s-5.19,1.64-12.07,1.68h-.04c-6.87-.05-12.05-1.68-12.07-1.68l-1.74,4.34c4.35,1.31,9.73,2.15,13.8,2.11h.04c4.07,.05,9.46-.8,13.8-2.11l-1.74-4.34Z"),
];

macro_rules! pt2 {
    ($x:expr, $y:expr) => {{
        let mut p = D2D1_ELLIPSE::default().point;
        p.X = $x;
        p.Y = $y;
        p
    }};
}

// 极简标准 SVG Path `d` 解析器，支持官方平台图标全部指令 (M/m/L/l/H/h/V/v/C/c/S/s/Z/z)。
unsafe fn build_svg_geometry(factory: &ID2D1Factory, d: &str) -> Result<ID2D1PathGeometry> {
    let geom = factory.CreatePathGeometry()?;
    let sink = geom.Open()?;
    let bytes = d.as_bytes();
    let mut i = 0usize;
    let skip_sep = |i: &mut usize| {
        while *i < bytes.len() && (bytes[*i].is_ascii_whitespace() || bytes[*i] == b',') {
            *i += 1;
        }
    };
    let read_num = |i: &mut usize| -> Option<f32> {
        skip_sep(i);
        let start = *i;
        if *i < bytes.len() && (bytes[*i] == b'+' || bytes[*i] == b'-') {
            *i += 1;
        }
        let mut digits = false;
        while *i < bytes.len() && bytes[*i].is_ascii_digit() {
            digits = true;
            *i += 1;
        }
        if *i < bytes.len() && bytes[*i] == b'.' {
            *i += 1;
            while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                digits = true;
                *i += 1;
            }
        }
        if !digits {
            *i = start;
            return None;
        }
        d[start..*i].parse::<f32>().ok()
    };

    let mut cmd = 0u8;
    let mut prev_cmd = 0u8;
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    let (mut last_cp2x, mut last_cp2y) = (0.0f32, 0.0f32);
    let mut open = false;

    loop {
        skip_sep(&mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            cmd = bytes[i];
            i += 1;
        } else if cmd == 0 {
            break;
        }
        match cmd {
            b'M' | b'm' => {
                let Some(x) = read_num(&mut i) else { break };
                let Some(y) = read_num(&mut i) else { break };
                if open {
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
                if cmd == b'm' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                sx = cx;
                sy = cy;
                sink.BeginFigure(pt2!(cx, cy), D2D1_FIGURE_BEGIN_FILLED);
                open = true;
                prev_cmd = cmd;
                cmd = if cmd == b'm' { b'l' } else { b'L' };
            }
            b'L' | b'l' => {
                let Some(x) = read_num(&mut i) else { break };
                let Some(y) = read_num(&mut i) else { break };
                if cmd == b'l' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                sink.AddLine(pt2!(cx, cy));
                prev_cmd = cmd;
            }
            b'H' | b'h' => {
                let Some(x) = read_num(&mut i) else { break };
                cx = if cmd == b'h' { cx + x } else { x };
                sink.AddLine(pt2!(cx, cy));
                prev_cmd = cmd;
            }
            b'V' | b'v' => {
                let Some(y) = read_num(&mut i) else { break };
                cy = if cmd == b'v' { cy + y } else { y };
                sink.AddLine(pt2!(cx, cy));
                prev_cmd = cmd;
            }
            b'C' | b'c' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                ) else {
                    break;
                };
                let (ax1, ay1, ax2, ay2, ax, ay) = if cmd == b'c' {
                    (cx + x1, cy + y1, cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x1, y1, x2, y2, x, y)
                };
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt2!(ax1, ay1),
                    point2: pt2!(ax2, ay2),
                    point3: pt2!(ax, ay),
                });
                last_cp2x = ax2;
                last_cp2y = ay2;
                cx = ax;
                cy = ay;
                prev_cmd = cmd;
            }
            b'S' | b's' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) = (
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                    read_num(&mut i),
                ) else {
                    break;
                };
                let (ax1, ay1) = if matches!(prev_cmd, b'C' | b'c' | b'S' | b's') {
                    (2.0 * cx - last_cp2x, 2.0 * cy - last_cp2y)
                } else {
                    (cx, cy)
                };
                let (ax2, ay2, ax, ay) = if cmd == b's' {
                    (cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x2, y2, x, y)
                };
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt2!(ax1, ay1),
                    point2: pt2!(ax2, ay2),
                    point3: pt2!(ax, ay),
                });
                last_cp2x = ax2;
                last_cp2y = ay2;
                cx = ax;
                cy = ay;
                prev_cmd = cmd;
            }
            b'Z' | b'z' => {
                if open {
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    open = false;
                }
                cx = sx;
                cy = sy;
                prev_cmd = cmd;
                cmd = 0;
            }
            _ => break,
        }
    }
    if open {
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }
    sink.Close()?;
    Ok(geom)
}

pub(super) struct PlatformVectors {
    pub(super) wx_green: ID2D1PathGeometry,
    pub(super) wx_white: ID2D1PathGeometry,
    pub(super) wx_eyes_gray: ID2D1PathGeometry,
    pub(super) wx_eyes_green: ID2D1PathGeometry,
    pub(super) qq_layers: Vec<(u32, ID2D1PathGeometry)>,
}

pub(super) struct PlatformGradients {
    pub(super) wx_green: ID2D1LinearGradientBrush,
    pub(super) wx_white: ID2D1LinearGradientBrush,
}

pub(super) unsafe fn build_platform_vectors(factory: &ID2D1Factory) -> Option<PlatformVectors> {
    let wx_green = build_svg_geometry(factory, WECHAT_SVG_GREEN).ok()?;
    let wx_white = build_svg_geometry(factory, WECHAT_SVG_WHITE).ok()?;
    let wx_eyes_gray = build_svg_geometry(factory, WECHAT_SVG_EYES_GRAY).ok()?;
    let wx_eyes_green = build_svg_geometry(factory, WECHAT_SVG_EYES_GREEN).ok()?;
    let mut qq_layers = Vec::with_capacity(QQ_SVG_LAYERS.len());
    for &(rgb, d) in QQ_SVG_LAYERS {
        qq_layers.push((rgb, build_svg_geometry(factory, d).ok()?));
    }
    Some(PlatformVectors {
        wx_green,
        wx_white,
        wx_eyes_gray,
        wx_eyes_green,
        qq_layers,
    })
}

pub(super) unsafe fn build_platform_gradients(dc: &ID2D1RenderTarget) -> Option<PlatformGradients> {
    let green_stops = [
        D2D1_GRADIENT_STOP { position: 0.06, color: color(0x05CD66) },
        D2D1_GRADIENT_STOP { position: 0.22, color: color(0x0DD068) },
        D2D1_GRADIENT_STOP { position: 0.48, color: color(0x26DA6F) },
        D2D1_GRADIENT_STOP { position: 0.81, color: color(0x4DEA7A) },
        D2D1_GRADIENT_STOP { position: 0.95, color: color(0x61F380) },
    ];
    let green_col = dc
        .CreateGradientStopCollection(&green_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        .ok()?;
    let wx_green = dc
        .CreateLinearGradientBrush(
            &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: pt2!(19.42, 34.67),
                endPoint: pt2!(19.42, 8.45),
            },
            None,
            &green_col,
        )
        .ok()?;
    let white_stops = [
        D2D1_GRADIENT_STOP { position: 0.08, color: color(0xD9D9D9) },
        D2D1_GRADIENT_STOP { position: 1.0, color: color(0xF0F0F0) },
    ];
    let white_col = dc
        .CreateGradientStopCollection(&white_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        .ok()?;
    let wx_white = dc
        .CreateLinearGradientBrush(
            &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: pt2!(33.03, 41.55),
                endPoint: pt2!(33.03, 19.71),
            },
            None,
            &white_col,
        )
        .ok()?;
    Some(PlatformGradients { wx_green, wx_white })
}

struct GdiplusApi {
    create_from_file: unsafe extern "system" fn(*const u16, *mut *mut std::ffi::c_void) -> i32,
    create_from_stream: unsafe extern "system" fn(*mut std::ffi::c_void, *mut *mut std::ffi::c_void) -> i32,
    get_w: unsafe extern "system" fn(*mut std::ffi::c_void, *mut u32) -> i32,
    get_h: unsafe extern "system" fn(*mut std::ffi::c_void, *mut u32) -> i32,
    lock_bits: unsafe extern "system" fn(*mut std::ffi::c_void, *const RectI, u32, i32, *mut BitmapData) -> i32,
    unlock_bits: unsafe extern "system" fn(*mut std::ffi::c_void, *mut BitmapData) -> i32,
    dispose: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
    mem_stream: Option<unsafe extern "system" fn(*const u8, u32) -> *mut std::ffi::c_void>,
}

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_cb: usize,
    suppress_bg: i32,
    suppress_codecs: i32,
}
#[repr(C)]
struct RectI {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}
#[repr(C)]
struct BitmapData {
    width: u32,
    height: u32,
    stride: i32,
    pixel_format: i32,
    scan0: *mut u8,
    reserved: usize,
}

unsafe fn gdiplus_api() -> Option<&'static GdiplusApi> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type FnStartup = unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut std::ffi::c_void) -> i32;
    static INIT: std::sync::OnceLock<Option<GdiplusApi>> = std::sync::OnceLock::new();
    INIT.get_or_init(|| {
        let lib = LoadLibraryW(w!("gdiplus.dll"));
        if lib.is_null() {
            return None;
        }
        let startup: FnStartup = std::mem::transmute(GetProcAddress(lib, b"GdiplusStartup\0".as_ptr())?);
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            version: 1,
            debug_cb: 0,
            suppress_bg: 0,
            suppress_codecs: 0,
        };
        if startup(&mut token, &input, null_mut()) != 0 {
            return None;
        }
        let shlwapi = LoadLibraryW(w!("shlwapi.dll"));
        let mem_stream = if !shlwapi.is_null() {
            GetProcAddress(shlwapi, b"SHCreateMemStream\0".as_ptr()).map(|f| std::mem::transmute(f))
        } else {
            None
        };
        Some(GdiplusApi {
            create_from_file: std::mem::transmute(GetProcAddress(lib, b"GdipCreateBitmapFromFile\0".as_ptr())?),
            create_from_stream: std::mem::transmute(GetProcAddress(lib, b"GdipCreateBitmapFromStream\0".as_ptr())?),
            get_w: std::mem::transmute(GetProcAddress(lib, b"GdipGetImageWidth\0".as_ptr())?),
            get_h: std::mem::transmute(GetProcAddress(lib, b"GdipGetImageHeight\0".as_ptr())?),
            lock_bits: std::mem::transmute(GetProcAddress(lib, b"GdipBitmapLockBits\0".as_ptr())?),
            unlock_bits: std::mem::transmute(GetProcAddress(lib, b"GdipBitmapUnlockBits\0".as_ptr())?),
            dispose: std::mem::transmute(GetProcAddress(lib, b"GdipDisposeImage\0".as_ptr())?),
            mem_stream,
        })
    })
    .as_ref()
}

unsafe fn decode_png_premul(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let api = gdiplus_api()?;
    let mem_stream = api.mem_stream?;
    let stream = mem_stream(png.as_ptr(), png.len() as u32);
    if stream.is_null() {
        return None;
    }
    let mut img = null_mut();
    let st = (api.create_from_stream)(stream, &mut img);
    // 释放 COM IStream (vtable slot 2 = Release)
    let vtbl = *(stream as *const *const usize);
    let release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
    release(stream);
    if st != 0 || img.is_null() {
        return None;
    }
    let (mut sw, mut sh) = (0u32, 0u32);
    if (api.get_w)(img, &mut sw) != 0 || (api.get_h)(img, &mut sh) != 0 || sw == 0 || sh == 0 {
        (api.dispose)(img);
        return None;
    }
    let mut data = BitmapData {
        width: 0,
        height: 0,
        stride: 0,
        pixel_format: 0,
        scan0: null_mut(),
        reserved: 0,
    };
    let rect = RectI { x: 0, y: 0, w: sw as i32, h: sh as i32 };
    if (api.lock_bits)(img, &rect, 1, 0x0026_200A, &mut data) != 0 || data.scan0.is_null() {
        (api.dispose)(img);
        return None;
    }
    let mut out = vec![0u8; (sw * sh * 4) as usize];
    for y in 0..sh as usize {
        let row = if data.stride >= 0 {
            data.scan0.add(y * data.stride as usize)
        } else {
            data.scan0.sub(y * (-data.stride) as usize)
        };
        for x in 0..sw as usize {
            let px = row.add(x * 4);
            let a = *px.add(3) as u32;
            let dst = (y * sw as usize + x) * 4;
            out[dst] = ((*px as u32 * a + 127) / 255) as u8;
            out[dst + 1] = ((*px.add(1) as u32 * a + 127) / 255) as u8;
            out[dst + 2] = ((*px.add(2) as u32 * a + 127) / 255) as u8;
            out[dst + 3] = a as u8;
        }
    }
    (api.unlock_bits)(img, &mut data);
    (api.dispose)(img);
    Some((sw, sh, out))
}

pub(super) unsafe fn cached_app_icon() -> Option<&'static (u32, u32, Vec<u8>)> {
    static ICON: std::sync::OnceLock<Option<(u32, u32, Vec<u8>)>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| decode_png_premul(ICON_APP_PNG)).as_ref()
}

// 精确面积加权盒滤波（Area-Averaging Box Filter）降采样 Premultiplied BGRA，
// 彻底消除 Direct2D 1.0 LINEAR 在 >2x 缩小（如 128px -> 36px/17px）时的走样锯齿与过度锐化。
pub(super) fn downsample_premul(src: &[u8], sw: u32, sh: u32, tw: u32, th: u32) -> Vec<u8> {
    let (sw_f, sh_f, tw_f, th_f) = (sw as f32, sh as f32, tw as f32, th as f32);
    let scale_x = sw_f / tw_f;
    let scale_y = sh_f / th_f;
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th {
        let sy0 = ty as f32 * scale_y;
        let sy1 = ((ty + 1) as f32 * scale_y).min(sh_f);
        let iy0 = sy0.floor() as u32;
        let iy1 = (sy1.ceil() as u32).min(sh);
        for tx in 0..tw {
            let sx0 = tx as f32 * scale_x;
            let sx1 = ((tx + 1) as f32 * scale_x).min(sw_f);
            let ix0 = sx0.floor() as u32;
            let ix1 = (sx1.ceil() as u32).min(sw);
            let mut sum = [0.0f32; 4];
            let mut area = 0.0f32;
            for sy in iy0..iy1 {
                let wy = ((sy + 1) as f32).min(sy1) - (sy as f32).max(sy0);
                if wy <= 0.0 {
                    continue;
                }
                let row = (sy * sw) as usize;
                for sx in ix0..ix1 {
                    let wx = ((sx + 1) as f32).min(sx1) - (sx as f32).max(sx0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let p = (row + sx as usize) * 4;
                    sum[0] += src[p] as f32 * w;
                    sum[1] += src[p + 1] as f32 * w;
                    sum[2] += src[p + 2] as f32 * w;
                    sum[3] += src[p + 3] as f32 * w;
                    area += w;
                }
            }
            if area > 0.0 {
                let dst = ((ty * tw + tx) * 4) as usize;
                out[dst] = (sum[0] / area).round().clamp(0.0, 255.0) as u8;
                out[dst + 1] = (sum[1] / area).round().clamp(0.0, 255.0) as u8;
                out[dst + 2] = (sum[2] / area).round().clamp(0.0, 255.0) as u8;
                out[dst + 3] = (sum[3] / area).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

// 通过系统自带 gdiplus.dll 动态加载解码本地图片（零外部 crate 依赖，绝不截取客户端画面），
// 居中裁剪方形缩放并做圆角方形抗锯齿 alpha 预乘，输出 BGRA 字节供 Direct2D CreateBitmap 使用。
pub(super) unsafe fn load_rounded_avatar_bgra(path: &str, out_dim: u32, radius_ratio: f32) -> Option<Vec<u8>> {
    let api = gdiplus_api()?;
    let wpath = wide(path);
    let mut img = null_mut();
    if (api.create_from_file)(wpath.as_ptr(), &mut img) != 0 || img.is_null() {
        return None;
    }
    let (mut sw, mut sh) = (0u32, 0u32);
    if (api.get_w)(img, &mut sw) != 0 || (api.get_h)(img, &mut sh) != 0 || sw == 0 || sh == 0 || sw > 8192 || sh > 8192 {
        (api.dispose)(img);
        return None;
    }
    let mut data = BitmapData {
        width: 0,
        height: 0,
        stride: 0,
        pixel_format: 0,
        scan0: null_mut(),
        reserved: 0,
    };
    let rect = RectI { x: 0, y: 0, w: sw as i32, h: sh as i32 };
    // PixelFormat32bppARGB = 0x26200A
    if (api.lock_bits)(img, &rect, 1 /* Read */, 0x0026_200A, &mut data) != 0 || data.scan0.is_null() {
        (api.dispose)(img);
        return None;
    }
    let side = sw.min(sh) as usize;
    let ox = (sw as usize - side) / 2;
    let oy = (sh as usize - side) / 2;
    let mut sq = vec![0u8; side * side * 4];
    for y in 0..side {
        let row = if data.stride >= 0 {
            data.scan0.add((oy + y) * data.stride as usize)
        } else {
            data.scan0.sub((oy + y) * (-data.stride) as usize)
        };
        for x in 0..side {
            let px = row.add((ox + x) * 4);
            let a = *px.add(3) as u32;
            let dst = (y * side + x) * 4;
            sq[dst] = ((*px as u32 * a + 127) / 255) as u8;
            sq[dst + 1] = ((*px.add(1) as u32 * a + 127) / 255) as u8;
            sq[dst + 2] = ((*px.add(2) as u32 * a + 127) / 255) as u8;
            sq[dst + 3] = a as u8;
        }
    }
    (api.unlock_bits)(img, &mut data);
    (api.dispose)(img);
    let mut out = downsample_premul(&sq, side as u32, side as u32, out_dim, out_dim);
    let d = out_dim as usize;
    let center = out_dim as f32 * 0.5;
    let half = center - 0.5;
    let r = (out_dim as f32 * radius_ratio).clamp(2.0, half);
    let inner_half = (half - r).max(0.0);
    for y in 0..d {
        for x in 0..d {
            let qx = (x as f32 + 0.5 - center).abs() - inner_half;
            let qy = (y as f32 + 0.5 - center).abs() - inner_half;
            let sdf = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
            let mask = (0.5 - sdf).clamp(0.0, 1.0);
            let dst = (y * d + x) * 4;
            if mask <= 0.0 {
                out[dst..dst + 4].fill(0);
            } else if mask < 1.0 {
                out[dst] = (out[dst] as f32 * mask).round() as u8;
                out[dst + 1] = (out[dst + 1] as f32 * mask).round() as u8;
                out[dst + 2] = (out[dst + 2] as f32 * mask).round() as u8;
                out[dst + 3] = (out[dst + 3] as f32 * mask).round() as u8;
            }
        }
    }
    Some(out)
}

#[test]
fn embedded_official_icons_decode_cleanly() {
    unsafe {
        let (w, h, bytes) = cached_app_icon().expect("app icon PNG failed to decode");
        assert!(*w >= 64 && *h >= 64, "app icon too small: {w}x{h}");
        assert_eq!(bytes.len(), (*w * *h * 4) as usize);
        let has_transparent = bytes.chunks_exact(4).any(|px| px[3] == 0);
        let has_opaque = bytes.chunks_exact(4).any(|px| px[3] > 200);
        assert!(has_transparent && has_opaque, "app icon missing expected alpha channel");

        let factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
        let vec = build_platform_vectors(&factory).expect("SVG vector build failed");
        for (name, g) in [
            ("wx_green", &vec.wx_green),
            ("wx_white", &vec.wx_white),
            ("wx_eyes_gray", &vec.wx_eyes_gray),
            ("wx_eyes_green", &vec.wx_eyes_green),
        ] {
            let b = g.GetBounds(None).unwrap();
            assert!(
                b.left >= 0.0 && b.top >= 0.0 && b.right <= 50.5 && b.bottom <= 50.5
                    && b.right > b.left && b.bottom > b.top,
                "{name} invalid bounds: {b:?}"
            );
        }
        assert_eq!(vec.qq_layers.len(), QQ_SVG_LAYERS.len());
        for (i, (_, g)) in vec.qq_layers.iter().enumerate() {
            let b = g.GetBounds(None).unwrap();
            assert!(
                b.left >= 0.0 && b.top >= 0.0 && b.right <= 50.5 && b.bottom <= 50.5
                    && b.right > b.left && b.bottom > b.top,
                "qq_layer[{i}] invalid bounds: {b:?}"
            );
        }

        // 验证 Direct2D 以当前物理尺寸直接绘出头像。
        let mut canvas = Canvas::new().expect("Canvas::new failed");
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 80,
                biHeight: -80,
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
        let mut av = vec![0u8; 80 * 80 * 4];
        for px in av.chunks_exact_mut(4) {
            px[0] = 20;
            px[1] = 220;
            px[2] = 40;
            px[3] = 255;
        }
        av[(30 * 80 + 30) * 4 + 1] = 80;
        let arc_av = std::sync::Arc::new(client::extract_avatar(&av, 80, 80, 0, 0, 80, 80, Kind::WeChat).unwrap());
        assert!(canvas.begin(dc, RECT { left: 0, top: 0, right: 80, bottom: 80 }, 96));
        canvas.clear(0x101010);
        let bmp = canvas
            .mem_avatar_bitmap(&arc_av, 40.0)
            .expect("mem_avatar_bitmap returned None");
        canvas.dc.DrawBitmap(
            &bmp,
            Some(&D2D_RECT_F {
                left: 10.0,
                top: 10.0,
                right: 50.0,
                bottom: 50.0,
            }),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
        canvas.dc.EndDraw(None, None).expect("EndDraw failed");
        GdiFlush();
        let center_px = *(ptr.cast::<u32>().add(30 * 80 + 30));
        let [b, g, r, _] = center_px.to_le_bytes();
        drop(arc_av);
        assert_eq!(canvas.dc_cache.mem_avatars.values().next().unwrap().0.strong_count(), 0);
        let next = std::sync::Arc::new(client::extract_avatar(&av, 80, 80, 0, 0, 80, 80, Kind::WeChat).unwrap());
        let fresh = canvas.mem_avatar_bitmap(&next, 40.0).unwrap();
        assert_ne!(fresh, bmp);
        assert_eq!(canvas.dc_cache.mem_avatars.len(), 1);
        SelectObject(dc, old);
        DeleteObject(dib as _);
        DeleteDC(dc);
        assert!(g > 200 && r < 80 && b < 80, "expected green avatar pixel, got RGB=({r},{g},{b})");
    }
}
