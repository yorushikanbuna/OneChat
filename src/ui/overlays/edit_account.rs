use super::*;
use windows_sys::Win32::UI::{
    Controls::EM_SETLIMITTEXT,
    Shell::{DefSubclassProc, SetWindowSubclass},
};

pub fn validate_note(original: &str, candidate: &str) -> std::result::Result<String, &'static str> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return Err("请填写账号备注");
    }
    let len16 = trimmed.encode_utf16().count();
    // 新备注按 16 个 UTF-16 单元校验；旧的长备注若未被改写则原值保留，不静默截断。
    if len16 > 16 && trimmed != original.trim() {
        return Err("备注最多 16 个字符");
    }
    Ok(trimmed.to_owned())
}

fn initial_edit_text(original: &str, display_name: &str) -> String {
    if original.is_empty() {
        display_name.to_owned()
    } else {
        original.to_owned()
    }
}

fn resolve_note(
    original: &str,
    display_name: &str,
    candidate: &str,
) -> std::result::Result<String, &'static str> {
    // 未自定义备注时回填展示名；若未改文字仅改色调/标识，继续跟随默认编号而非固化。
    if original.is_empty() && candidate.trim() == display_name {
        return Ok(String::new());
    }
    crate::ui::validate_note(original, candidate)
}

pub struct EditResult {
    pub note: String,
    pub tone: usize,
    pub mode: desktop::BadgeMode,
    pub avatar_path: Option<String>,
}

const RENAME_EDIT_ID: i32 = 103;
const EM_SETSEL_MSG: u32 = 0x00B1;
struct EditState {
    dark: bool,
    original_note: String,
    display_name: String,
    value: String,
    tone: usize,
    mode: desktop::BadgeMode,
    has_account_avatar: bool,
    avatar_path: Option<String>,
    error: Option<&'static str>,
    accepted: bool,
    done: bool,
    edit: HWND,
    font: HFONT,
    input_brush: HBRUSH,
    hover: i32,
    edit_focused: bool,
    ime_composing: bool,
    canvas: Canvas,
}

impl Drop for EditState {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_null() {
                DeleteObject(self.font as _);
            }
            if !self.input_brush.is_null() {
                DeleteObject(self.input_brush as _);
            }
        }
    }
}

// hit codes:
// 1=close, 2=cancel, 3=save, 4=reset default, 5=radio account, 6=radio initial, 8=radio local, 7=pick avatar, 10..15=tones
fn edit_hit(dx: f32, dy: f32) -> i32 {
    if (352.0..=384.0).contains(&dx) && (18.0..=50.0).contains(&dy) {
        return 1;
    }
    if (180.0..=208.0).contains(&dy) {
        if (24.0..=122.0).contains(&dx) {
            return 5;
        }
        if (132.0..=230.0).contains(&dx) {
            return 6;
        }
        if (240.0..=360.0).contains(&dx) {
            return 8;
        }
    }
    if (246.0..=376.0).contains(&dx) && (220.0..=252.0).contains(&dy) {
        return 7;
    }
    for i in 0..TONES.len() {
        let cx = 37.0 + i as f32 * 36.0;
        let cy = 236.0;
        if (dx - cx).hypot(dy - cy) <= 14.0 {
            return 10 + i as i32;
        }
    }
    if (24.0..=132.0).contains(&dx) && (314.0..=352.0).contains(&dy) {
        return 4;
    }
    if (194.0..=278.0).contains(&dx) && (314.0..=352.0).contains(&dy) {
        return 2;
    }
    if (288.0..=376.0).contains(&dx) && (314.0..=352.0).contains(&dy) {
        return 3;
    }
    0
}

unsafe fn paint_edit(w: HWND, dc: HDC, st: &mut EditState) {
    let r = rect(w);
    let dpi = GetDpiForWindow(w).max(96);
    if !st.canvas.begin(dc, r, dpi) {
        return;
    }
    let scale_dip = 96.0 / dpi as f32;
    let (cw, ch) = (r.right as f32 * scale_dip, r.bottom as f32 * scale_dip);
    let p = palette(st.dark);
    st.canvas.clear(p.paper);
    if !p.dark || p.high_contrast {
        st.canvas.stroke([0.5, 0.5, (cw - 1.0).max(0.0), (ch - 1.0).max(0.0)], 16.0, 1.0, p.divider);
    }
    st.canvas.text("修改备注与标识", [24.0, 20.0, 290.0, 28.0], F_HEAD, p.ink);
    if st.hover == 1 {
        st.canvas.fill([352.0, 18.0, 32.0, 32.0], 16.0, p.hover);
    }
    st.canvas.text("×", [352.0, 17.0, 32.0, 32.0], F_BTN, p.minor);

    st.canvas.text("账号备注", [24.0, 62.0, 200.0, 20.0], F_MENU, p.ink);
    st.canvas.fill([24.0, 88.0, cw - 48.0, 42.0], 12.0, p.muted);
    st.canvas.stroke(
        [24.5, 88.5, cw - 49.0, 41.0],
        12.0,
        if st.edit_focused { 1.8 } else { 1.0 },
        if st.error.is_some() {
            p.danger
        } else if st.edit_focused {
            p.focus
        } else {
            p.divider
        },
    );
    if let Some(err) = st.error {
        st.canvas.text(err, [24.0, 134.0, cw - 48.0, 18.0], F_SUB, p.danger);
    } else {
        st.canvas.text("最多 16 个字符；留空点「恢复默认编号」", [24.0, 134.0, cw - 48.0, 18.0], F_SUB, p.minor);
    }

    st.canvas.text("侧栏标识", [24.0, 156.0, 200.0, 20.0], F_MENU, p.ink);
    // 三选一单选组：使用头像（账号真实头像） / 备注首字 / 本地头像
    for (hit, x, label, checked) in [
        (5, 24.0, "使用头像", st.mode == desktop::BadgeMode::Account),
        (6, 132.0, "备注首字", st.mode == desktop::BadgeMode::Initial),
        (8, 240.0, "本地头像", st.mode == desktop::BadgeMode::Local),
    ] {
        let cy = 194.0;
        let cx = x + 9.0;
        st.canvas.stroke([cx - 8.0, cy - 8.0, 16.0, 16.0], 8.0, 1.6, if checked { p.accent } else { p.minor });
        if checked {
            st.canvas.dot(cx, cy, 4.5, p.accent);
        }
        let fg = if st.hover == hit { p.accent } else { p.ink };
        st.canvas.text(label, [x + 22.0, 182.0, 82.0, 24.0], F_MENU, fg);
    }

    // 左侧 6 色色盘 + 右侧「选择本地头像」按钮
    for (i, &rgb) in TONES.iter().enumerate() {
        let cx = 37.0 + i as f32 * 36.0;
        let cy = 236.0;
        if st.tone == i {
            st.canvas.stroke([cx - 14.5, cy - 14.5, 29.0, 29.0], 14.5, 2.0, rgb);
        }
        st.canvas.dot(cx, cy, 12.0, rgb);
    }
    st.canvas.fill([246.0, 220.0, 130.0, 32.0], 16.0, if st.hover == 7 { p.hover } else { p.muted });
    let pic_lbl = if st.avatar_path.is_some() { "更换本地头像" } else { "选择本地头像" };
    st.canvas.text(pic_lbl, [246.0, 220.0, 130.0, 32.0], F_SUB_C, p.ink);

    // 当前模式状态说明
    let hint = match st.mode {
        desktop::BadgeMode::Account => {
            if st.has_account_avatar {
                "已读取该账号头像，直接显示在侧栏".to_owned()
            } else {
                "将自动读取该账号头像，未获取前显示备注首字".to_owned()
            }
        }
        desktop::BadgeMode::Initial => "显示备注首个字符（无备注时显示默认编号）".to_owned(),
        desktop::BadgeMode::Local => match &st.avatar_path {
            Some(path) => {
                let fname = std::path::Path::new(path)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                format!("已选本地图片：{fname}")
            }
            None => "尚未选择本地图片，请点击右侧「选择本地头像」".to_owned(),
        },
    };
    st.canvas.text(&hint, [24.0, 268.0, cw - 48.0, 20.0], F_SUB, p.minor);

    // 底部按钮行
    if st.hover == 4 {
        st.canvas.fill([24.0, 314.0, 108.0, 38.0], 19.0, p.hover);
    }
    st.canvas.text("恢复默认编号", [24.0, 314.0, 108.0, 38.0], F_BTN, p.accent);
    st.canvas.fill([194.0, 314.0, 84.0, 38.0], 19.0, if st.hover == 2 { p.hover } else { p.muted });
    st.canvas.text("取消", [194.0, 314.0, 84.0, 38.0], F_BTN, p.ink);
    st.canvas.fill([288.0, 314.0, 88.0, 38.0], 19.0, if st.hover == 3 { p.indicator } else { p.accent });
    st.canvas.text("保存", [288.0, 314.0, 88.0, 38.0], F_BTN, p.on_accent);
    st.canvas.finish(w);
}

unsafe fn commit_edit(w: HWND, st: &mut EditState) {
    let mut buf = [0u16; 129];
    let n = GetWindowTextW(st.edit, buf.as_mut_ptr(), 129);
    let raw = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    match resolve_note(&st.original_note, &st.display_name, &raw) {
        Ok(valid) => {
            st.value = valid;
            st.error = None;
            st.accepted = true;
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
        }
        Err(msg) => {
            st.error = Some(msg);
            SetFocus(st.edit);
            InvalidateRect(w, null(), 0);
        }
    }
}

unsafe extern "system" fn edit_input_proc(
    w: HWND,
    m: u32,
    wp: usize,
    lp: isize,
    _: usize,
    _: usize,
) -> isize {
    let parent = GetParent(w);
    let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut EditState;
    match m {
        WM_IME_STARTCOMPOSITION => {
            if !ptr.is_null() {
                (*ptr).ime_composing = true;
            }
        }
        WM_IME_ENDCOMPOSITION => {
            if !ptr.is_null() {
                (*ptr).ime_composing = false;
            }
        }
        WM_KEYDOWN if wp as u16 == VK_RETURN => {
            if !ptr.is_null() && (*ptr).ime_composing {
                return DefSubclassProc(w, m, wp, lp);
            }
            PostMessageW(parent, WM_COMMAND, IDOK as usize, 0);
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            PostMessageW(parent, WM_COMMAND, IDCANCEL as usize, 0);
            return 0;
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            if !ptr.is_null() {
                (*ptr).edit_focused = m == WM_SETFOCUS;
                InvalidateRect(parent, null(), 0);
            }
        }
        _ => (),
    }
    DefSubclassProc(w, m, wp, lp)
}

unsafe extern "system" fn edit_dlg_proc(w: HWND, m: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut EditState;
    if ptr.is_null() {
        return DefWindowProcW(w, m, wp, lp);
    }
    let st = &mut *ptr;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(w, &mut ps);
            paint_edit(w, dc, st);
            EndPaint(w, &ps);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint_edit(w, wp as HDC, st);
            return 0;
        }
        WM_CTLCOLOREDIT => {
            let p = palette(st.dark);
            SetTextColor(wp as HDC, colorref(p.ink));
            SetBkColor(wp as HDC, colorref(p.muted));
            return st.input_brush as isize;
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lp & 0xffff) as i16 as i32,
                y: ((lp >> 16) & 0xffff) as i16 as i32,
            };
            ScreenToClient(w, &mut pt);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let (dx, dy) = (pt.x as f32 * 96.0 / dpi, pt.y as f32 * 96.0 / dpi);
            if dy < 58.0 && edit_hit(dx, dy) == 0 {
                return HTCAPTION as isize;
            }
            return HTCLIENT as isize;
        }
        WM_MOUSEMOVE => {
            let mut ev = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: w,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut ev);
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let dx = (lp & 0xffff) as i16 as f32 * 96.0 / dpi;
            let dy = ((lp >> 16) as i16 as f32) * 96.0 / dpi;
            let hit = edit_hit(dx, dy);
            if st.hover != hit {
                st.hover = hit;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            if st.hover != 0 {
                st.hover = 0;
                InvalidateRect(w, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(w).max(96) as f32;
            let dx = (lp & 0xffff) as i16 as f32 * 96.0 / dpi;
            let dy = ((lp >> 16) as i16 as f32) * 96.0 / dpi;
            match edit_hit(dx, dy) {
                1 | 2 => {
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                3 => commit_edit(w, st),
                4 => {
                    // 显式恢复默认编号
                    st.value.clear();
                    st.accepted = true;
                    st.done = true;
                    PostMessageW(w, WM_NULL, 0, 0);
                }
                5 => {
                    st.mode = desktop::BadgeMode::Account;
                    InvalidateRect(w, null(), 0);
                }
                6 => {
                    st.mode = desktop::BadgeMode::Initial;
                    InvalidateRect(w, null(), 0);
                }
                8 => {
                    if st.avatar_path.is_none() {
                        if let Some(path) = desktop::pick_avatar_file(w) {
                            st.avatar_path = Some(path);
                            st.mode = desktop::BadgeMode::Local;
                        }
                    } else {
                        st.mode = desktop::BadgeMode::Local;
                    }
                    InvalidateRect(w, null(), 0);
                }
                7 => {
                    if let Some(path) = desktop::pick_avatar_file(w) {
                        st.avatar_path = Some(path);
                        st.mode = desktop::BadgeMode::Local;
                        InvalidateRect(w, null(), 0);
                    }
                }
                t @ 10..=15 => {
                    st.tone = (t - 10) as usize;
                    // 手选色盘时同步切到「备注首字」
                    st.mode = desktop::BadgeMode::Initial;
                    InvalidateRect(w, null(), 0);
                }
                _ => (),
            }
            return 0;
        }
        WM_COMMAND => match wp as u16 {
            x if x == IDOK as u16 => {
                commit_edit(w, st);
                return 0;
            }
            x if x == IDCANCEL as u16 => {
                st.done = true;
                PostMessageW(w, WM_NULL, 0, 0);
                return 0;
            }
            x if x == 104 => {
                // 测试/快捷键触发显式恢复默认编号
                st.value.clear();
                st.accepted = true;
                st.done = true;
                PostMessageW(w, WM_NULL, 0, 0);
                return 0;
            }
            _ => (),
        },
        WM_KEYDOWN if wp as u16 == VK_RETURN => {
            commit_edit(w, st);
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        WM_CLOSE => {
            st.done = true;
            PostMessageW(w, WM_NULL, 0, 0);
            return 0;
        }
        _ => (),
    }
    DefWindowProcW(w, m, wp, lp)
}

pub unsafe fn show_edit_account(
    host: HWND,
    value: &str,
    display_name: &str,
    tone: usize,
    mode: desktop::BadgeMode,
    has_account_avatar: bool,
    avatar_path: Option<&str>,
    dark: bool,
) -> Option<EditResult> {
    let Ok(canvas) = Canvas::new() else {
        return None;
    };
    let module = GetModuleHandleW(null());
    let cls = w!("OneChat.Rename");
    let wc = WNDCLASSW {
        hInstance: module,
        lpfnWndProc: Some(edit_dlg_proc),
        lpszClassName: cls,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let dpi = GetDpiForWindow(host).max(96) as i32;
    let px = |n| scale(n, dpi);
    let (dw, dh) = (px(400), px(376));
    let mut hr = RECT::default();
    GetWindowRect(host, &mut hr);
    let cx = (hr.left + hr.right - dw) / 2;
    let cy = (hr.top + hr.bottom - dh) / 2;
    let (x, y) = clamp_to_monitor(
        cx,
        cy,
        dw,
        dh,
        POINT {
            x: (hr.left + hr.right) / 2,
            y: (hr.top + hr.bottom) / 2,
        },
    );
    let p = palette(dark);
    let font = CreateFontW(
        -px(15),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        w!("Microsoft YaHei UI"),
    );
    let mut state = EditState {
        dark,
        original_note: value.to_owned(),
        display_name: display_name.to_owned(),
        value: value.to_owned(),
        tone: tone % TONES.len(),
        mode,
        has_account_avatar,
        avatar_path: avatar_path.map(str::to_owned),
        error: None,
        accepted: false,
        done: false,
        edit: null_mut(),
        font,
        input_brush: CreateSolidBrush(colorref(p.muted)),
        hover: 0,
        edit_focused: true,
        ime_composing: false,
        canvas,
    };
    let dlg = CreateWindowExW(
        0,
        cls,
        w!("修改备注"),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        dw,
        dh,
        host,
        null_mut(),
        module,
        null(),
    );
    if dlg.is_null() {
        return None;
    }
    let edit_text = initial_edit_text(value, display_name);
    let edit = CreateWindowExW(
        0,
        w!("EDIT"),
        wide(&edit_text).as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        px(36),
        px(99),
        px(328),
        px(22),
        dlg,
        RENAME_EDIT_ID as _,
        module,
        null(),
    );
    state.edit = edit;
    SendMessageW(edit, WM_SETFONT, font as usize, 1);
    SendMessageW(edit, EM_SETLIMITTEXT, 128, 0);
    SendMessageW(edit, EM_SETSEL_MSG, 0, -1);
    SetWindowSubclass(edit, Some(edit_input_proc), 1, 0);
    SetWindowLongPtrW(dlg, GWLP_USERDATA, (&mut state as *mut EditState) as isize);
    apply_rounded_window(dlg, dark, p);
    let scrim = Scrim::create(host, dlg, dark);
    EnableWindow(host, 0);
    scrim.show();
    ShowWindow(dlg, SW_SHOW);
    SetForegroundWindow(dlg);
    SetFocus(edit);
    let mut msg = MSG::default();
    while !state.done && IsWindow(dlg) != 0 && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    EnableWindow(host, 1);
    if IsWindow(dlg) != 0 {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        DestroyWindow(dlg);
    }
    drop(scrim);
    SetForegroundWindow(host);
    state.accepted.then(|| EditResult {
        note: std::mem::take(&mut state.value),
        tone: state.tone,
        mode: state.mode,
        avatar_path: state.avatar_path.take(),
    })
}

#[test]
fn note_validation_rules() {
    assert!(validate_note("", "   ").is_err());
    assert_eq!(validate_note("", " 工作微信 ").unwrap(), "工作微信");
    // 恰好 16 UTF-16 单元允许
    assert_eq!(
        validate_note("", "一二三四五六七八九十一二三四五六").unwrap(),
        "一二三四五六七八九十一二三四五六"
    );
    // 新输入超 16 单元拒绝
    assert!(validate_note("旧名", "一二三四五六七八九十一二三四五六七").is_err());
    assert_eq!(initial_edit_text("", "微信 1"), "微信 1");
    assert_eq!(initial_edit_text("工作微信", "微信 1"), "工作微信");
    // 回填展示名未改文字时保存不固化，继续跟随默认编号
    assert_eq!(resolve_note("", "微信 1", "微信 1").unwrap(), "");
    assert_eq!(resolve_note("", "微信 1", " 微信 1 ").unwrap(), "");
    assert_eq!(resolve_note("", "微信 1", "工作微信").unwrap(), "工作微信");
    assert!(resolve_note("", "微信 1", "").is_err());
    assert_eq!(resolve_note("工作微信", "微信 1", "工作微信").unwrap(), "工作微信");
    // 旧的长备注未改动时保留允许，不静默截断
    assert_eq!(note_initial("OneChat"), "O");
    assert_eq!(note_initial("工作微信"), "工");
    assert_eq!(note_initial("  主号 "), "主");
    assert_eq!(note_initial("   "), "");
}
