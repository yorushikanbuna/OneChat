use super::*;
use super::discover::identity;
use super::overlays::{
    close_overlay_size_dip, create_close_overlay, create_edge_overlay, curtain_cover_rect,
    ensure_pane_class, EDGE_BORDER_DIP, PANE_KIND_QQ, PANE_KIND_WECHAT,
};
use windows_sys::Win32::System::Threading::*;

const POST_ATTACH_NUDGE_TIMEOUT_MS: u64 = 350;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PostAttachSync {
    None,
    Pending,
    Nudging {
        nudge_w: i32,
        target_w: i32,
        target_h: i32,
        started_at: Instant,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostAttachStep {
    Normal,
    StartNudge { nudge_w: i32, target_h: i32 },
    WaitNudge,
    RestoreTarget { target_w: i32, target_h: i32 },
}

fn step_post_attach_sync(
    state: PostAttachSync,
    cur_w: i32,
    cur_h: i32,
    target_w: i32,
    target_h: i32,
    now: Instant,
) -> (PostAttachSync, PostAttachStep) {
    match state {
        PostAttachSync::None => (PostAttachSync::None, PostAttachStep::Normal),
        PostAttachSync::Pending => {
            if cur_w != target_w || cur_h != target_h {
                (PostAttachSync::None, PostAttachStep::Normal)
            } else {
                let nudge_w = (target_w - 1).max(1);
                (
                    PostAttachSync::Nudging {
                        nudge_w,
                        target_w,
                        target_h,
                        started_at: now,
                    },
                    PostAttachStep::StartNudge { nudge_w, target_h },
                )
            }
        }
        PostAttachSync::Nudging {
            nudge_w,
            target_w: nudged_w,
            target_h: nudged_h,
            started_at,
        } => {
            if target_w != nudged_w || target_h != nudged_h {
                (PostAttachSync::None, PostAttachStep::Normal)
            } else if cur_w == nudge_w
                || now.saturating_duration_since(started_at)
                    >= Duration::from_millis(POST_ATTACH_NUDGE_TIMEOUT_MS)
            {
                (
                    PostAttachSync::None,
                    PostAttachStep::RestoreTarget { target_w, target_h },
                )
            } else {
                (state, PostAttachStep::WaitNudge)
            }
        }
    }
}

const GPU_MISSING_DEBOUNCE_COUNT: u8 = 3;
pub(super) const GPU_MISSING_DEBOUNCE_MS: u64 = 1500;

pub(super) fn should_unpark_on_missing_gpu_child(
    missing_state: &mut Option<(Instant, u8)>,
    now: Instant,
) -> bool {
    let (since, count) = match missing_state {
        Some((since, count)) => {
            *count = count.saturating_add(1);
            (*since, *count)
        }
        None => {
            *missing_state = Some((now, 1));
            (now, 1)
        }
    };
    count >= GPU_MISSING_DEBOUNCE_COUNT
        || now.saturating_duration_since(since) >= Duration::from_millis(GPU_MISSING_DEBOUNCE_MS)
}

unsafe fn set_style(w: HWND, index: i32, value: u32) -> bool {
    SetLastError(0);
    SetWindowLongW(w, index, value as i32) != 0 || GetLastError() == 0
}

pub unsafe fn nc_insets(w: HWND) -> RECT {
    let (mut wr, mut cr) = (RECT::default(), RECT::default());
    let mut origin = POINT::default();
    if GetWindowRect(w, &mut wr) == 0
        || GetClientRect(w, &mut cr) == 0
        || ClientToScreen(w, &mut origin) == 0
    {
        return RECT::default();
    }
    RECT {
        left: (origin.x - wr.left).clamp(0, 32),
        top: (origin.y - wr.top).clamp(0, 32),
        right: (wr.right - (origin.x + cr.right)).clamp(0, 32),
        bottom: (wr.bottom - (origin.y + cr.bottom)).clamp(0, 32),
    }
}

unsafe fn client_screen_rect(w: HWND) -> Option<RECT> {
    let mut cr = RECT::default();
    let mut origin = POINT::default();
    if GetClientRect(w, &mut cr) == 0 || ClientToScreen(w, &mut origin) == 0 {
        return None;
    }
    Some(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + cr.right,
        bottom: origin.y + cr.bottom,
    })
}

fn restore_placement(
    mut placement: WINDOWPLACEMENT,
    reveal_if_minimized: bool,
) -> WINDOWPLACEMENT {
    if reveal_if_minimized
        && matches!(
            placement.showCmd as i32,
            SW_SHOWMINIMIZED | SW_MINIMIZE | SW_SHOWMINNOACTIVE | SW_FORCEMINIMIZE | SW_HIDE
        )
    {
        placement.showCmd = if placement.flags & WPF_RESTORETOMAXIMIZED != 0 {
            SW_SHOWMAXIMIZED as u32
        } else {
            SW_SHOWNORMAL as u32
        };
    }
    placement
}

impl Embedded {
    unsafe fn restore(&self, w: HWND, reveal_if_minimized: bool) {
        if IsWindow(w) == 0 {
            return;
        }
        if GetParent(w) != self.orig_parent {
            SetParent(w, self.orig_parent);
        }
        let policy = 0i32; // DWMNCRP_USEWINDOWSTYLE
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            w,
            2,
            (&policy as *const i32).cast(),
            4,
        );
        set_style(w, GWL_STYLE, self.style);
        set_style(w, GWL_EXSTYLE, self.exstyle);
        SetWindowPos(
            w,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let placement = restore_placement(self.placement, reveal_if_minimized);
        let want_visible = self.was_visible || reveal_if_minimized;
        if SetWindowPlacement(w, &placement) == 0 && want_visible {
            ShowWindow(w, SW_SHOW);
        } else if want_visible && IsWindowVisible(w) == 0 && IsIconic(w) == 0 {
            ShowWindow(w, SW_SHOWNA);
        }
        if reveal_if_minimized && IsIconic(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
    }
}

pub(super) fn pack_screen_point(x: i32, y: i32) -> isize {
    (((y as i16 as u16) as usize) << 16 | (x as i16 as u16) as usize) as isize
}

fn pack_size(w: i32, h: i32) -> isize {
    (((h.clamp(0, u16::MAX as i32) as u16) as usize) << 16
        | (w.clamp(0, u16::MAX as i32) as u16) as usize) as isize
}

impl Client {
    pub unsafe fn classic_mode_while_embedded(&self) -> bool {
        if self.kind != Kind::Qq {
            return false;
        }
        let Some(e) = &self.embedded else {
            return false;
        };
        if GetParent(self.hwnd) != e.pane {
            return false;
        }
        let style = GetWindowLongW(self.hwnd, GWL_STYLE) as u32;
        if style & WS_MAXIMIZEBOX == 0 {
            return true;
        }
        let mut r = RECT::default();
        if GetWindowRect(self.hwnd, &mut r) == 0 {
            return false;
        }
        let dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
        let pad = self.frame_padding();
        let width = (r.right - r.left) - 2 * pad;
        let height = (r.bottom - r.top) - pad;
        width < 500 * dpi / 96 && height >= 350 * dpi / 96
    }
    pub unsafe fn attach(&mut self, host: HWND) -> Result<(), &'static str> {
        let w = self.hwnd;
        // 企业微信另有独立的原生标题窗。暂时只从页签打开原生窗口，避免主窗随宿主销毁。
        if !self.kind.can_embed() {
            return Err("请从页签打开企业微信原生窗口");
        }
        if self.embedded.is_some() {
            return Ok(());
        }
        if !self.valid()
            || identity(self.kind, w, self.pid).map(|(k, _)| k).as_ref() != Some(&self.key)
            || IsHungAppWindow(w) != 0
        {
            let msg = "接入失败，窗口暂时没有响应。请确认客户端可用后重试。";
            self.failed = Some(msg);
            return Err(msg);
        }
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as _,
            ..Default::default()
        };
        if GetWindowPlacement(w, &mut placement) == 0 {
            let msg = "无法记录窗口位置，已保持独立窗口。";
            self.failed = Some(msg);
            return Err(msg);
        }
        // 跨进程嵌入要求容器与客户端使用同一 DPI 模式。只在创建容器时切换线程上下文。
        let dpi = GetWindowDpiAwarenessContext(w);
        let previous = if AreDpiAwarenessContextsEqual(dpi, GetThreadDpiAwarenessContext()) == 0 {
            SetThreadDpiAwarenessContext(dpi)
        } else {
            null_mut()
        };
        let pane = CreateWindowExW(
            0,
            ensure_pane_class(),
            null(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            host,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if !previous.is_null() {
            SetThreadDpiAwarenessContext(previous);
        }
        if pane.is_null() {
            let msg = "无法创建窗口容器。";
            self.failed = Some(msg);
            return Err(msg);
        }
        // 容器本身不接管输入法上下文（IMM32 + TSF），避免输入法候选框漂移到容器原点。
        disable_window_ime_tsf(pane);
        if AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(pane), dpi) == 0 {
            DestroyWindow(pane);
            let msg = "窗口与容器的 DPI 模式不一致，已保留独立窗口。请检查应用兼容性设置。";
            self.failed = Some(msg);
            return Err(msg);
        }
        SetWindowLongPtrW(
            pane,
            GWLP_USERDATA,
            match self.kind {
                Kind::WeChat => PANE_KIND_WECHAT,
                Kind::Qq => PANE_KIND_QQ,
                Kind::WeCom => 0,
            },
        );
        let orig_parent = GetParent(w);
        let was_visible = IsWindowVisible(w) != 0;
        let style = GetWindowLongW(w, GWL_STYLE) as u32 & !(WS_MINIMIZE | WS_MAXIMIZE);
        let exstyle = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let mut saved = Embedded {
            pane,
            surface: null_mut(),
            overlay: null_mut(),
            edge_overlay: null_mut(),
            parked: false,
            hidden_by_close: false,
            last_badge_sample: None,
            gpu_child_missing_since: None,
            attached_at: 0,
            orig_parent,
            was_visible,
            placement,
            style,
            exstyle,
            last_screen_pos: Cell::new(None),
            post_attach_sync: Cell::new(if self.kind == Kind::Qq {
                PostAttachSync::Pending
            } else {
                PostAttachSync::None
            }),
            qq_tsf_dirty: Cell::new(false),
            qq_has_been_selected: Cell::new(false),
        };
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as _,
            ..Default::default()
        };
        if self.kind != Kind::Qq
            && GetGUIThreadInfo(GetWindowThreadProcessId(w, null_mut()), &mut gui) != 0
            && IsChild(w, gui.hwndFocus) != 0
        {
            self.focus = gui.hwndFocus;
        }
        if IsIconic(w) != 0 || IsZoomed(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
        // Chromium (QQ NT) 仅对顶层窗口处理 WM_ACTIVATE；接入加上 WS_CHILD 后再发会被忽略。
        // 趁 QQ 仍是顶层窗口且宿主（或其弹窗）持有前台时，借助临时 AttachThreadInput + SetActiveWindow
        // 同步完成一次真实顶层激活（此时 GetActiveWindow() == w），使 InputMethodWinTSF::OnFocus 恢复。
        let mut top_activated = false;
        let prev_fg = if self.kind == Kind::Qq
            && IsWindowVisible(host) != 0
            && IsIconic(host) == 0
            && IsWindowVisible(w) != 0
        {
            let tid = GetWindowThreadProcessId(w, null_mut());
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as _,
                ..Default::default()
            };
            let already_active = GetGUIThreadInfo(tid, &mut info) != 0 && info.hwndActive == w;
            top_activated = already_active;
            let fg = GetForegroundWindow();
            let active = GetActiveWindow();
            let host_owns_fg = fg.is_null()
                || fg == host
                || GetWindow(fg, GW_OWNER) == host
                || active == host;
            if !already_active && host_owns_fg && fg != w {
                let cur_tid = GetCurrentThreadId();
                let attached = tid != 0 && tid != cur_tid && AttachThreadInput(cur_tid, tid, 1) != 0;
                if attached || tid == cur_tid {
                    SetActiveWindow(w);
                    top_activated = GetActiveWindow() == w;
                    if top_activated && GetFocus() != w {
                        SetFocus(w);
                    }
                    if attached {
                        AttachThreadInput(cur_tid, tid, 0);
                    }
                    Some(if !fg.is_null() { fg } else { active })
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        // 保留 WS_MAXIMIZEBOX（无 WS_CAPTION/WS_THICKFRAME 不会绘任何标题栏或边框），
        // 使微信 Qt 与 QQ Chromium 原生支持双击顶部标题栏触发最大化/还原联动。
        let child = (style
            & !(WS_POPUP
                | WS_CAPTION
                | WS_THICKFRAME
                | WS_SYSMENU
                | WS_MINIMIZEBOX
                | WS_BORDER
                | WS_DLGFRAME))
            | WS_CHILD
            | WS_VISIBLE
            | WS_MAXIMIZEBOX;
        emergency::record_embedded(
            w,
            self.pid,
            orig_parent,
            style,
            exstyle,
            placement.rcNormalPosition,
        );
        if set_style(w, GWL_STYLE, child)
            && set_style(
                w,
                GWL_EXSTYLE,
                exstyle
                    & !(WS_EX_APPWINDOW
                        | WS_EX_WINDOWEDGE
                        | WS_EX_CLIENTEDGE
                        | WS_EX_DLGMODALFRAME
                        | WS_EX_STATICEDGE),
            )
        {
            SetParent(w, pane);
            if GetParent(w) == pane {
                let policy = 1i32; // DWMNCRP_DISABLED
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                    w,
                    2,
                    (&policy as *const i32).cast(),
                    4,
                );
                SetWindowPos(
                    w,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                saved.attached_at = GetTickCount64();
                saved.edge_overlay = create_edge_overlay(pane);
                saved.overlay = create_close_overlay(pane, host);
                saved.qq_tsf_dirty.set(self.kind == Kind::Qq && !top_activated);
                self.generation = next_generation();
                self.failed = None;
                self.embedded = Some(saved);
                if let Some(fg) = prev_fg {
                    if !fg.is_null() && IsWindow(fg) != 0 {
                        SetForegroundWindow(fg);
                        if fg == host || GetWindow(fg, GW_OWNER) == host {
                            SetActiveWindow(fg);
                        }
                    }
                }
                return Ok(());
            }
        }
        if let Some(fg) = prev_fg {
            if !fg.is_null() && IsWindow(fg) != 0 {
                SetForegroundWindow(fg);
                if fg == host || GetWindow(fg, GW_OWNER) == host {
                    SetActiveWindow(fg);
                }
            }
        }
        saved.restore(w, false);
        emergency::forget_embedded(w);
        DestroyWindow(pane);
        let msg = "接入失败。请确认两个程序以相同权限运行，且窗口已从其他管理器弹出。";
        self.failed = Some(msg);
        Err(msg)
    }
    pub unsafe fn hide_qq_tab(&self, taskbar: &mut notify::TaskbarBadge, force: bool) {
        if self.kind != Kind::Qq || self.embedded.is_none() || !self.valid() {
            return;
        }
        let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
        let docked = (ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
        if ex != docked && IsHungAppWindow(self.hwnd) == 0 {
            set_style(self.hwnd, GWL_EXSTYLE, docked);
        }
        if force || ex != docked {
            taskbar.set_tab(self.hwnd, false);
        }
    }
    pub unsafe fn detach(
        &mut self,
        taskbar: &mut notify::TaskbarBadge,
        reveal_if_minimized: bool,
    ) -> bool {
        self.detach_inner(taskbar, reveal_if_minimized, false)
    }
    pub unsafe fn detach_keep_hidden(&mut self, taskbar: &mut notify::TaskbarBadge) -> bool {
        self.detach_inner(taskbar, false, true)
    }
    unsafe fn detach_inner(
        &mut self,
        taskbar: &mut notify::TaskbarBadge,
        reveal_if_minimized: bool,
        keep_hidden: bool,
    ) -> bool {
        let Some(e) = &self.embedded else { return true };
        let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
        if !pause.is_drained() {
            return false;
        }
        if self.valid() {
            let hung = IsHungAppWindow(self.hwnd) != 0;
            if !hung {
                PostMessageW(self.hwnd, WM_CANCELMODE, 0, 0);
            }
            ShowWindow(e.pane, SW_HIDE);
            let target_parent = if !e.orig_parent.is_null() && IsWindow(e.orig_parent) != 0 {
                e.orig_parent
            } else {
                null_mut()
            };
            SetParent(self.hwnd, target_parent);
            // 有外部窗口仍在容器内时，绝不能销毁容器或离屏 surface（避免误杀 owned 弹窗）。
            if GetParent(self.hwnd) == e.pane {
                if !e.parked {
                    ShowWindow(e.pane, SW_SHOWNA);
                }
                return false;
            }
            // 目标窗口无响应时跳过同步还原与重绘，避免拖死全局弹出/退出。
            if !hung {
                if keep_hidden {
                    let policy = 0i32; // DWMNCRP_USEWINDOWSTYLE
                    windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                        self.hwnd,
                        2,
                        (&policy as *const i32).cast(),
                        4,
                    );
                    let cur_visible =
                        GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE != 0;
                    let style = if cur_visible {
                        e.style | WS_VISIBLE
                    } else {
                        e.style & !WS_VISIBLE
                    };
                    set_style(self.hwnd, GWL_EXSTYLE, e.exstyle);
                    set_style(self.hwnd, GWL_STYLE, style);
                    SetWindowPos(
                        self.hwnd,
                        null_mut(),
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
                    e.restore(self.hwnd, reveal_if_minimized);
                    if IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0 {
                        if let Some(cr) = client_screen_rect(self.hwnd) {
                            PostMessageW(
                                self.hwnd,
                                WM_MOVE,
                                0,
                                pack_screen_point(cr.left, cr.top),
                            );
                        }
                        let mut cr = RECT::default();
                        if GetClientRect(self.hwnd, &mut cr) != 0 && cr.right > 0 && cr.bottom > 0 {
                            let size_type = if IsZoomed(self.hwnd) != 0 {
                                SIZE_MAXIMIZED
                            } else {
                                SIZE_RESTORED
                            };
                            PostMessageW(
                                self.hwnd,
                                WM_SIZE,
                                size_type as usize,
                                pack_size(cr.right, cr.bottom),
                            );
                        }
                        RedrawWindow(
                            self.hwnd,
                            null(),
                            null_mut(),
                            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
                        );
                    }
                    if self.kind == Kind::Qq && IsWindowVisible(self.hwnd) != 0 {
                        taskbar.set_tab(self.hwnd, true);
                    }
                }
            }
        }
        emergency::forget_embedded(self.hwnd);
        DestroyWindow(e.pane);
        if !e.surface.is_null() && IsWindow(e.surface) != 0 {
            DestroyWindow(e.surface);
        }
        self.generation = next_generation();
        self.failed = None;
        self.embedded = None;
        self.count = 0;
        self.badge_count = 0;
        self.badge = false;
        self.acknowledge();
        true
    }
    // 将已切为经典模式的 QQ 窗口以独立顶层经典窗口形式弹出（不恢复旧的效率模式样式/几何），
    // 随后由 discover_qq_classic_count 识别并引导切回效率模式。
    pub unsafe fn detach_classic(&mut self, taskbar: &mut notify::TaskbarBadge) -> bool {
        let Some(e) = &self.embedded else { return true };
        let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
        if !pause.is_drained() {
            return false;
        }
        let mut wr = RECT::default();
        GetWindowRect(self.hwnd, &mut wr);
        // 停靠在离屏 surface 时当前屏幕坐标为负，改按接入前的原始顶层位置弹出。
        let (out_x, out_y) = if e.parked {
            (e.placement.rcNormalPosition.left, e.placement.rcNormalPosition.top)
        } else {
            (wr.left, wr.top)
        };
        ShowWindow(e.pane, SW_HIDE);
        let policy = 0i32; // DWMNCRP_USEWINDOWSTYLE
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            self.hwnd,
            2,
            (&policy as *const i32).cast(),
            4,
        );
        let classic_style = (e.style & !(WS_MAXIMIZEBOX | WS_CHILD | WS_MINIMIZE | WS_MAXIMIZE))
            | WS_VISIBLE;
        // 先恢复顶层经典样式再解绑父容器，避免 WS_CHILD 窗口被 SetParent 到桌面后随容器销毁。
        set_style(self.hwnd, GWL_EXSTYLE, e.exstyle);
        set_style(self.hwnd, GWL_STYLE, classic_style);
        let target_parent = if !e.orig_parent.is_null() && IsWindow(e.orig_parent) != 0 {
            e.orig_parent
        } else {
            null_mut()
        };
        SetParent(self.hwnd, target_parent);
        if IsChild(e.pane, self.hwnd) != 0 || GetParent(self.hwnd) == e.pane {
            ShowWindow(e.pane, SW_SHOWNA);
            return false;
        }
        SetWindowPos(
            self.hwnd,
            null_mut(),
            out_x,
            out_y,
            wr.right - wr.left,
            wr.bottom - wr.top,
            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if self.kind == Kind::Qq && IsWindowVisible(self.hwnd) != 0 {
            taskbar.set_tab(self.hwnd, true);
        }
        emergency::forget_embedded(self.hwnd);
        DestroyWindow(e.pane);
        if !e.surface.is_null() && IsWindow(e.surface) != 0 {
            DestroyWindow(e.surface);
        }
        self.generation = next_generation();
        self.failed = None;
        self.embedded = None;
        self.count = 0;
        self.badge_count = 0;
        self.badge = false;
        self.acknowledge();
        true
    }
    pub fn parked(&self) -> bool {
        self.embedded.as_ref().is_some_and(|e| e.parked)
    }
    pub fn hidden_by_close(&self) -> bool {
        self.embedded.as_ref().is_some_and(|e| e.hidden_by_close)
    }
    pub fn set_hidden_by_close(&mut self, hidden: bool) {
        if let Some(e) = &mut self.embedded {
            e.hidden_by_close = hidden;
            if hidden {
                e.last_screen_pos.set(None);
            }
        }
    }
    // 硬件渲染子窗或最小化的子窗可能不响应 WM_PRINT。给它们独立的合成表面，
    // 只移动本进程的容器，客户端的直接父窗口不变。返回是否需要重新布局。
    pub unsafe fn sync_surface(
        &mut self,
        host: HWND,
        live: bool,
        selected: bool,
        area: RECT,
    ) -> SurfaceSync {
        let Some(e) = &mut self.embedded else {
            return SurfaceSync::Unchanged;
        };
        // 首次显示前，可以离屏初始化 QQ 并采集头像。已显示过的 QQ 在普通切号时保留同一容器。
        if self.kind == Kind::Qq && live && !selected
            && (e.qq_has_been_selected.get()
                || (!e.parked && GetWindowLongW(e.pane, GWL_STYLE) as u32 & WS_VISIBLE == 0))
        {
            return SurfaceSync::Unchanged;
        }
        let has_child = |class| !FindWindowExW(self.hwnd, null_mut(), class, null()).is_null();
        let park = if live && selected {
            e.gpu_child_missing_since = None;
            false
        } else {
            match self.kind {
                Kind::Qq => {
                    if has_child(w!("Intermediate D3D Window")) {
                        e.gpu_child_missing_since = None;
                        true
                    } else if e.parked {
                        if !should_unpark_on_missing_gpu_child(
                            &mut e.gpu_child_missing_since,
                            Instant::now(),
                        ) {
                            return SurfaceSync::Unchanged;
                        }
                        false
                    } else {
                        false
                    }
                }
                Kind::WeCom => false,
                Kind::WeChat => {
                    has_child(w!("MMUIRenderSubWindowHW"))
                        || (!live && has_child(w!("MMUIRenderSubWindow")))
                }
            }
        };
        if !park {
            if !e.parked {
                return SurfaceSync::Unchanged;
            }
            let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
            if !pause.is_drained() {
                return SurfaceSync::Deferred;
            }
            // 屏幕外容器的原点是 (0,0)，先隐藏再换父窗口，避免短暂盖住页签栏。
            ShowWindow(e.pane, SW_HIDE);
            SetParent(e.pane, host);
            if GetParent(e.pane) != host {
                ShowWindow(e.pane, SW_SHOWNA);
                return SurfaceSync::Unchanged;
            }
            // 持久化复用 per-client e.surface，仅隐藏而不销毁，仅在 detach 时销毁。
            if !e.surface.is_null() && IsWindow(e.surface) != 0 {
                ShowWindow(e.surface, SW_HIDE);
            }
            e.parked = false;
            e.gpu_child_missing_since = None;
            e.last_screen_pos.set(None);
            if self.kind == Kind::Qq {
                e.qq_tsf_dirty.set(true);
            } else {
                RedrawWindow(
                    self.hwnd,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
            }
            return SurfaceSync::Restored;
        }
        let mut r = RECT::default();
        if GetClientRect(self.hwnd, &mut r) == 0 || r.right < 100 || r.bottom < 100 {
            return SurfaceSync::Unchanged;
        }
        let (width, height) = if self.kind == Kind::Qq {
            // 直接最小化时宿主客户区为零，保留已排好的大小。隐藏自启则取正常布局。
            let mut pane = RECT::default();
            GetClientRect(e.pane, &mut pane);
            if pane.right >= 100 && pane.bottom >= 100 {
                (pane.right, pane.bottom)
            } else if area.right - area.left >= 100 && area.bottom - area.top >= 100 {
                (area.right - area.left, area.bottom - area.top)
            } else {
                (r.right, r.bottom)
            }
        } else {
            (r.right, r.bottom)
        };
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) - width - 64;
        let dpi = GetWindowDpiAwarenessContext(e.pane);
        let valid_reuse = !e.surface.is_null()
            && IsWindow(e.surface) != 0
            && AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(e.surface), dpi) != 0;
        if valid_reuse && e.parked {
            // 显示器增减或位置变化后保持在虚拟桌面之外。
            let mut pos = RECT::default();
            if GetWindowRect(e.surface, &mut pos) != 0 && pos.left != x {
                SetWindowPos(e.surface, HWND_BOTTOM, x, 0, width, height, SWP_NOACTIVATE);
            }
            return SurfaceSync::Unchanged;
        }
        let pause = badge::pause_guard_for(self.hwnd as usize, badge::PAUSE_WAIT_TIMEOUT);
        if !pause.is_drained() {
            return SurfaceSync::Deferred;
        }
        if !e.surface.is_null() && !valid_reuse {
            if IsWindow(e.surface) != 0 {
                DestroyWindow(e.surface);
            }
            e.surface = null_mut();
        }
        let created_new = e.surface.is_null();
        let surface = if created_new {
            // 后台宿主也必须与 QQ 的 PMv1 容器同模式，否则 SetParent 会失败。
            let previous = SetThreadDpiAwarenessContext(dpi);
            if previous.is_null() {
                return SurfaceSync::Unchanged;
            }
            let created = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                null(),
                WS_POPUP | WS_CLIPCHILDREN,
                x,
                0,
                width,
                height,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            SetThreadDpiAwarenessContext(previous);
            if created.is_null() {
                return SurfaceSync::Unchanged;
            }
            disable_window_ime_tsf(created);
            if AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(created), dpi) == 0 {
                DestroyWindow(created);
                return SurfaceSync::Unchanged;
            }
            created
        } else {
            e.surface
        };
        SetParent(e.pane, surface);
        if GetParent(e.pane) != surface {
            if created_new {
                DestroyWindow(surface);
            }
            return SurfaceSync::Unchanged;
        }
        e.surface = surface;
        e.parked = true;
        e.gpu_child_missing_since = None;
        e.last_screen_pos.set(None);
        SetWindowPos(
            e.pane,
            null_mut(),
            0,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
        SetWindowPos(
            surface,
            HWND_BOTTOM,
            x,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if self.kind == Kind::Qq {
            self.fit_child();
            RedrawWindow(
                self.hwnd,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
        SurfaceSync::Unchanged
    }
    // QQ NT 的左、右、下三边各有 4 DIP 的客户区内边框，不在 Win32 非客户区中。
    unsafe fn frame_padding(&self) -> i32 {
        if self.kind == Kind::Qq {
            ui::scale(4, GetDpiForWindow(self.hwnd).max(96) as i32)
        } else {
            0
        }
    }
    unsafe fn content_rect(&self) -> Option<RECT> {
        let mut r = client_screen_rect(self.hwnd)?;
        let pad = self.frame_padding();
        r.left += pad;
        r.right -= pad;
        r.bottom -= pad;
        Some(r)
    }
    // 跨进程 SetParent 后宿主移动或离屏迁回均不会向 WS_CHILD 补发 WM_MOVE，
    // 导致微信(Qt)与 QQ(Electron/Chromium)内部缓存的屏幕坐标失步；按需异步补发真实客户区屏幕坐标。
    pub unsafe fn sync_screen_pos(&self) {
        let Some(e) = &self.embedded else { return };
        if self.parked() || !self.valid() || IsHungAppWindow(self.hwnd) != 0 {
            return;
        }
        let root = GetAncestor(self.hwnd, GA_ROOT);
        if root.is_null() || IsIconic(root) != 0 || IsWindowVisible(root) == 0 {
            return;
        }
        let Some(cr) = client_screen_rect(self.hwnd) else {
            return;
        };
        if self.kind == Kind::Qq {
            let mut pane = RECT::default();
            if GetWindowRect(e.pane, &mut pane) == 0
                || !self.content_rect().is_some_and(|content| EqualRect(&content, &pane) != 0)
            {
                e.last_screen_pos.set(None);
                return;
            }
        }
        let pos = (cr.left, cr.top);
        if e.last_screen_pos.get() == Some(pos) {
            return;
        }
        e.last_screen_pos.set(Some(pos));
        PostMessageW(self.hwnd, WM_MOVE, 0, pack_screen_point(pos.0, pos.1));
    }
    pub unsafe fn force_sync_screen_pos(&self) {
        if let Some(e) = &self.embedded {
            e.last_screen_pos.set(None);
        }
        self.sync_screen_pos();
    }
    // 异步缩放晚于 FIT_TIMER 重试预算时，sample() 兜底补发一次真实客户区屏幕坐标 WM_MOVE。
    pub unsafe fn sync_pending_screen_pos(&self) {
        let Some(e) = &self.embedded else { return };
        if self.parked()
            || e.last_screen_pos.get().is_some()
            || !self.valid()
            || IsHungAppWindow(self.hwnd) != 0
        {
            return;
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) != 0
            && pane_r.right - pane_r.left > 1
            && pane_r.bottom - pane_r.top > 1
            && self
                .content_rect()
                .is_some_and(|cr| EqualRect(&cr, &pane_r) != 0)
        {
            self.sync_screen_pos();
        }
    }
    // 返回 true 表示已对齐并完成同步（或无需重试）；false 表示刚投递异步缩放，需 FIT_TIMER 继续确认。
    pub unsafe fn fit_child(&self) -> bool {
        let Some(e) = &self.embedded else {
            return true;
        };
        let mut pane_r = RECT::default();
        // 新容器在首次布局前为 1×1 占位尺寸，禁止按占位尺寸缩放客户端。
        if e.hidden_by_close
            || (self.parked() && self.kind != Kind::Qq)
            || !self.valid()
            || GetWindowRect(e.pane, &mut pane_r) == 0
            || pane_r.right - pane_r.left <= 1
            || pane_r.bottom - pane_r.top <= 1
            || IsHungAppWindow(self.hwnd) != 0
        {
            return true;
        }
        // 已嵌入 QQ 若已切为经典模式，停止强行拉回嵌入尺寸，交由主循环脱离并引导用户切回效率模式。
        if self.kind == Kind::Qq && self.classic_mode_while_embedded() {
            return true;
        }
        // 兜底：若微信自身清除了 WS_VISIBLE（非覆盖窗路径），宿主可见时异步恢复显示，避免恢复宿主后空白。
        if self.kind == Kind::WeChat
            && GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE == 0
        {
            ShowWindowAsync(self.hwnd, SW_SHOW);
        }
        if IsIconic(self.hwnd) != 0 || IsZoomed(self.hwnd) != 0 {
            ShowWindowAsync(self.hwnd, SW_RESTORE);
        }
        let (width, height) = (pane_r.right - pane_r.left, pane_r.bottom - pane_r.top);
        let ins = super::nc_insets(self.hwnd);
        let pad = self.frame_padding();
        let (target_w, target_h) = (
            width + ins.left + ins.right + 2 * pad,
            height + ins.top + ins.bottom + pad,
        );
        let mut cur = RECT::default();
        let (cur_w, cur_h) = if GetWindowRect(self.hwnd, &mut cur) != 0 {
            (cur.right - cur.left, cur.bottom - cur.top)
        } else {
            (0, 0)
        };
        let (next_sync, step) = step_post_attach_sync(
            e.post_attach_sync.get(),
            cur_w,
            cur_h,
            target_w,
            target_h,
            Instant::now(),
        );
        e.post_attach_sync.set(next_sync);
        match step {
            PostAttachStep::StartNudge { nudge_w, target_h } => {
                e.last_screen_pos.set(None);
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    -ins.left - pad,
                    -ins.top,
                    nudge_w,
                    target_h,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                );
                return false;
            }
            PostAttachStep::WaitNudge => return false,
            PostAttachStep::RestoreTarget { target_w, target_h } => {
                e.last_screen_pos.set(None);
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    -ins.left - pad,
                    -ins.top,
                    target_w,
                    target_h,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                );
                RedrawWindow(
                    self.hwnd,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
                return false;
            }
            PostAttachStep::Normal => {}
        }
        if self
            .content_rect()
            .is_some_and(|cr| EqualRect(&cr, &pane_r) != 0)
        {
            self.sync_screen_pos();
            return true;
        }
        e.last_screen_pos.set(None);
        // 永远使用纯异步 SWP_ASYNCWINDOWPOS 且不传 SWP_FRAMECHANGED，彻底杜绝跨进程 SetParent 缩放死锁。
        // 异步调用后不立即读取过期坐标，交由有限次 FIT_TIMER / sample() 兜底 / EqualRect 成立路径补发真实 WM_MOVE。
        SetWindowPos(
            self.hwnd,
            null_mut(),
            -ins.left - pad,
            -ins.top,
            target_w,
            target_h,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
        );
        false
    }
    // 判断已嵌入子窗口是否相对父容器发生了纯平移（宽高不变），用于识别拖动客户端标题栏。
    pub unsafe fn move_offset(&self) -> Option<(i32, i32)> {
        let e = self.embedded.as_ref()?;
        if self.parked() || !self.valid() || IsHungAppWindow(self.hwnd) != 0 {
            return None;
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) == 0 {
            return None;
        }
        let cr = self.content_rect()?;
        let dw = (cr.right - cr.left) - (pane_r.right - pane_r.left);
        let dh = (cr.bottom - cr.top) - (pane_r.bottom - pane_r.top);
        let dx = cr.left - pane_r.left;
        let dy = cr.top - pane_r.top;
        if dw.abs() <= 2 && dh.abs() <= 2 && (dx != 0 || dy != 0) {
            Some((dx, dy))
        } else {
            None
        }
    }
    // 中止跨进程子窗口的内部拖动循环并将其异步归位回容器原点。
    pub unsafe fn cancel_drag_and_fit(&self) {
        if self.embedded.is_some() && self.valid() && IsHungAppWindow(self.hwnd) == 0 {
            PostMessageW(self.hwnd, WM_CANCELMODE, 0, 0);
            self.fit_child();
        }
    }
    pub unsafe fn inspect_control(&self, resizing: bool) -> Option<ControlAction> {
        let e = self.embedded.as_ref()?;
        if resizing || !self.valid() || IsHungAppWindow(self.hwnd) != 0 {
            return None;
        }
        if IsIconic(self.hwnd) != 0 {
            return Some(ControlAction::Minimize);
        }
        if IsZoomed(self.hwnd) != 0 {
            return Some(ControlAction::Maximize);
        }
        if GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE == 0 {
            return Some(ControlAction::Close);
        }
        // 用户按住鼠标左键拖动微信边缘时不抢尺寸，松手后再自动贴合容器。
        if primary_mouse_down() {
            return None;
        }
        // 同尺寸接入 1px 扰动期间跳过 Refit，由 FIT_TIMER 正常驱动恢复目标尺寸。
        if matches!(e.post_attach_sync.get(), PostAttachSync::Nudging { .. }) {
            return None;
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) != 0
            && (pane_r.right - pane_r.left) > 1
            && (pane_r.bottom - pane_r.top) > 1
            && self
                .content_rect()
                .is_some_and(|cr| EqualRect(&cr, &pane_r) == 0)
        {
            return Some(ControlAction::Refit);
        }
        None
    }
    pub unsafe fn place(
        &self,
        area: RECT,
        active: bool,
        visible: bool,
        resizing: bool,
        reorder: bool,
    ) {
        let Some(e) = &self.embedded else { return };
        if e.hidden_by_close || self.parked() || !self.valid() {
            self.sync_close_overlay(false);
            self.sync_edge_overlay(false, false);
            return;
        }
        if resizing && !active {
            self.sync_edge_overlay(false, false);
            return;
        }
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        if !visible {
            if badge::pause_guard_for(self.hwnd as usize, Duration::ZERO).is_drained() {
                ShowWindow(e.pane, SW_HIDE);
            } else {
                // 子窗正卡在 PrintWindow 内时，同步 ShowWindow(SW_HIDE) 会经隐式输入队列等待该子窗。
                SetWindowPos(
                    e.pane,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.sync_close_overlay(false);
            self.sync_edge_overlay(false, false);
            return;
        }
        // 缩放期间不改 Z-order；仅在连续拖拽缩放时传 SWP_NOCOPYBITS，避免还原/切换时刷白已缓存画面。
        let copy_flag = if resizing { SWP_NOCOPYBITS } else { 0 };
        let z_flags = if reorder && !resizing {
            SWP_NOACTIVATE
        } else {
            SWP_NOACTIVATE | SWP_NOZORDER
        };
        let show_flag = if GetWindowLongW(e.pane, GWL_STYLE) as u32 & WS_VISIBLE == 0 {
            SWP_SHOWWINDOW
        } else {
            0
        };
        SetWindowPos(
            e.pane,
            if active { HWND_TOP } else { HWND_BOTTOM },
            area.left,
            area.top,
            width,
            height,
            z_flags | show_flag | copy_flag,
        );
        if active && self.kind == Kind::Qq && IsWindowVisible(e.pane) != 0 {
            e.qq_has_been_selected.set(true);
        }
        self.sync_edge_overlay(active, visible);
        self.fit_child();
        self.sync_close_overlay(true);
    }
    // 嵌入区边缘缩放覆盖层：覆盖宿主左、右、下外边缘 6 DIP（顶部由页签栏接管），
    // 位于微信关闭覆盖窗之下、客户端之上，仅当前活动客户端可见且宿主非最大化时显示。
    unsafe fn sync_edge_overlay(&self, active: bool, visible: bool) {
        let Some(e) = &self.embedded else { return };
        if e.edge_overlay.is_null() || IsWindow(e.edge_overlay) == 0 {
            return;
        }
        let host = GetAncestor(e.pane, GA_ROOT);
        let show = active
            && visible
            && !e.parked
            && !e.hidden_by_close
            && self.valid()
            && IsWindowVisible(e.pane) != 0
            && !host.is_null()
            && IsWindowVisible(host) != 0
            && IsIconic(host) == 0
            && IsZoomed(host) == 0;
        if !show {
            if IsWindowVisible(e.edge_overlay) != 0 {
                SetWindowPos(
                    e.edge_overlay,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return;
        }
        let mut cr = RECT::default();
        if GetClientRect(e.pane, &mut cr) == 0 || cr.right <= 0 || cr.bottom <= 0 {
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        let dpi = GetDpiForWindow(e.pane).max(96) as i32;
        let border = ui::scale(EDGE_BORDER_DIP, dpi).max(EDGE_BORDER_DIP);
        if cr.right <= border * 2 || cr.bottom <= border * 2 {
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        let outer = CreateRectRgn(0, 0, cr.right, cr.bottom);
        if outer.is_null() {
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        let inner = CreateRectRgn(border, 0, cr.right - border, cr.bottom - border);
        if inner.is_null() || CombineRgn(outer, outer, inner, RGN_DIFF) == 0 {
            if !inner.is_null() {
                DeleteObject(inner);
            }
            DeleteObject(outer);
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        DeleteObject(inner);
        if SetWindowRgn(e.edge_overlay, outer, 0) == 0 {
            DeleteObject(outer);
            if IsWindowVisible(e.edge_overlay) != 0 {
                ShowWindow(e.edge_overlay, SW_HIDE);
            }
            return;
        }
        // 客户端可能原生把自身提升到兄弟顶层；每次布局恢复边缘层在客户窗之上，
        // 微信关闭层随后由 sync_close_overlay 置顶，保持 关闭层 > 边缘层 > 客户窗。
        SetWindowPos(
            e.edge_overlay,
            HWND_TOP,
            0,
            0,
            cr.right,
            cr.bottom,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    // 关闭覆盖窗：贴在 pane 客户区右上角 × 区域之上（微信 44×40 / QQ 34×38 DIP），仅在宿主可见且未停靠时显示。
    unsafe fn sync_close_overlay(&self, visible: bool) {
        let Some(e) = &self.embedded else { return };
        if e.overlay.is_null() || IsWindow(e.overlay) == 0 {
            return;
        }
        let hide_overlay = || {
            if IsWindowVisible(e.overlay) != 0 {
                SetWindowPos(
                    e.overlay,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        };
        let show = visible
            && !e.parked
            && !e.hidden_by_close
            && self.valid()
            && IsWindowVisible(e.pane) != 0;
        if !show {
            hide_overlay();
            return;
        }
        let mut pane_client = RECT::default();
        if GetClientRect(e.pane, &mut pane_client) == 0 {
            return;
        }
        let (width, height) = (pane_client.right, pane_client.bottom);
        let dpi = GetDpiForWindow(e.pane).max(96) as i32;
        let (w_dip, h_dip) = close_overlay_size_dip(self.kind);
        let bw = ui::scale(w_dip, dpi);
        let bh = ui::scale(h_dip, dpi);
        if width <= bw || height <= bh {
            hide_overlay();
            return;
        }
        SetWindowPos(
            e.overlay,
            HWND_TOP,
            width - bw,
            0,
            bw,
            bh,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    pub fn qq_tsf_dirty(&self) -> bool {
        self.kind == Kind::Qq
            && self
                .embedded
                .as_ref()
                .is_some_and(|e| e.qq_tsf_dirty.get())
    }
    pub unsafe fn pulse_qq_top_level_activation(
        &self,
        host: HWND,
        taskbar: &mut notify::TaskbarBadge,
    ) -> (QqPulseOutcome, Option<ScreenCurtain>) {
        if self.kind != Kind::Qq || !self.qq_tsf_dirty() {
            return (QqPulseOutcome::NotNeeded, None);
        }
        let Some(e) = &self.embedded else {
            return (QqPulseOutcome::NotNeeded, None);
        };
        let w = self.hwnd;
        if e.parked
            || e.hidden_by_close
            || !self.valid()
            || IsWindowVisible(w) == 0
            || IsWindowVisible(host) == 0
            || IsIconic(host) != 0
            || GetForegroundWindow() != host
            || GetParent(w) != e.pane
        {
            return (QqPulseOutcome::Skipped, None);
        }
        if IsHungAppWindow(w) != 0 {
            return (QqPulseOutcome::Busy, None);
        }
        let pause = badge::pause_guard_for(w as usize, Duration::from_millis(80));
        if !pause.is_drained() {
            return (QqPulseOutcome::Busy, None);
        }
        let mut pane_r = RECT::default();
        if GetWindowRect(e.pane, &mut pane_r) == 0 {
            return (QqPulseOutcome::Skipped, None);
        }
        if pane_r.right - pane_r.left <= 1 || pane_r.bottom - pane_r.top <= 1 {
            return (QqPulseOutcome::Busy, None);
        }
        let cur_style = GetWindowLongW(w, GWL_STYLE) as u32;
        let cur_ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
        let ins = super::nc_insets(w);
        let pad = self.frame_padding();
        let top_ex = (cur_ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW;
        let top_style = (cur_style & !WS_CHILD) | WS_POPUP | WS_VISIBLE;
        let top_x = pane_r.left - ins.left - pad;
        let top_y = pane_r.top - ins.top;
        let top_w = (pane_r.right - pane_r.left) + ins.left + ins.right + 2 * pad;
        let top_h = (pane_r.bottom - pane_r.top) + ins.top + ins.bottom + pad;
        let top_r = RECT {
            left: top_x,
            top: top_y,
            right: top_x + top_w,
            bottom: top_y + top_h,
        };
        UpdateWindow(host);
        let Some(curtain) = ScreenCurtain::capture_rect(host, curtain_cover_rect(pane_r, top_r)) else {
            return (QqPulseOutcome::Busy, None);
        };

        // 先清除 WS_CHILD 恢复为无任务栏按钮的顶层 popup 再脱离父容器，避免子窗被错误销毁或错序失焦。
        set_style(w, GWL_EXSTYLE, top_ex);
        set_style(w, GWL_STYLE, top_style);
        SetParent(w, null_mut());
        if GetParent(w) == e.pane {
            set_style(w, GWL_STYLE, cur_style);
            set_style(w, GWL_EXSTYLE, cur_ex);
            return (QqPulseOutcome::Busy, None);
        }
        SetWindowPos(
            w,
            HWND_TOP,
            top_x,
            top_y,
            top_w,
            top_h,
            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_NOREDRAW,
        );

        let qq_tid = GetWindowThreadProcessId(w, null_mut());
        let cur_tid = GetCurrentThreadId();
        let attached =
            qq_tid != 0 && qq_tid != cur_tid && AttachThreadInput(cur_tid, qq_tid, 1) != 0;
        let mut activated_ok = false;
        if attached || qq_tid == cur_tid {
            // 确保先在顶层态完成一次真实 WA_INACTIVE（触发 Chromium StoreFocusedView +
            // DetachTextInputClient + InputMethodWinTSF::OnBlur），并保证当前活动窗不是 w，
            // 随后的 SetActiveWindow(w) 才能触发 RestoreFocusedView -> TSFBridge::SetFocusedClient -> SetFocus(text_doc_mgr)。
            if GetActiveWindow() == w {
                SetActiveWindow(host);
            } else {
                let mut res = 0usize;
                SendMessageTimeoutW(
                    w,
                    WM_ACTIVATE,
                    WA_INACTIVE as usize,
                    0,
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    150,
                    &mut res,
                );
            }
            SetActiveWindow(w);
            activated_ok = GetActiveWindow() == w;
            if activated_ok {
                SetFocus(w);
            }
            if attached {
                AttachThreadInput(cur_tid, qq_tid, 0);
            }
        }

        // 先恢复 WS_CHILD 再迁回 pane（与 attach 一致），避免顶层窗 SetParent 触发额外 WA_INACTIVE。
        set_style(w, GWL_STYLE, cur_style);
        SetParent(w, e.pane);
        let mut pane_cr = RECT::default();
        GetClientRect(e.pane, &mut pane_cr);
        let target_w = pane_cr.right + ins.left + ins.right + 2 * pad;
        let target_h = pane_cr.bottom + ins.top + ins.bottom + pad;
        SetWindowPos(
            w,
            null_mut(),
            -ins.left - pad,
            -ins.top,
            target_w,
            target_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_NOREDRAW,
        );

        SetForegroundWindow(host);
        SetActiveWindow(host);
        SetFocus(w);
        self.hide_qq_tab(taskbar, true);
        self.sync_edge_overlay(true, true);
        self.sync_close_overlay(true);
        self.force_sync_screen_pos();
        if activated_ok {
            e.qq_tsf_dirty.set(false);
            (QqPulseOutcome::Pulsed, Some(curtain))
        } else {
            (QqPulseOutcome::Skipped, Some(curtain))
        }
    }
    pub unsafe fn focus_embedded(&self) -> bool {
        let Some(e) = &self.embedded else {
            return false;
        };
        if self.parked()
            || !self.valid()
            || IsHungAppWindow(self.hwnd) != 0
            || IsWindowVisible(e.pane) == 0
            || IsWindowVisible(self.hwnd) == 0
            || !badge::pause_guard_for(self.hwnd as usize, Duration::ZERO).is_drained()
        {
            return false;
        }
        let cur = GetFocus();
        if self.kind == Kind::Qq {
            if cur == self.hwnd || (!cur.is_null() && IsChild(self.hwnd, cur) != 0) {
                return true;
            }
            SetFocus(self.hwnd);
            let after = GetFocus();
            after == self.hwnd || (!after.is_null() && IsChild(self.hwnd, after) != 0)
        } else {
            if cur == self.hwnd || (!cur.is_null() && IsChild(self.hwnd, cur) != 0) {
                return true;
            }
            let target = if IsChild(self.hwnd, self.focus) != 0 && IsWindowVisible(self.focus) != 0 {
                self.focus
            } else {
                self.hwnd
            };
            SetFocus(target);
            let after = GetFocus();
            after == target
                || after == self.hwnd
                || (!after.is_null() && IsChild(self.hwnd, after) != 0)
        }
    }
    pub unsafe fn deactivate(&self) {
        if self.embedded.is_some() && self.valid() && IsHungAppWindow(self.hwnd) == 0 {
            // 微信需要显式失活才能恢复未读提醒。QQ 的 TSF 由正常的焦点消息处理。
            PostMessageW(self.hwnd, WM_NCACTIVATE, 0, 0);
            if self.kind != Kind::Qq {
                PostMessageW(self.hwnd, WM_ACTIVATE, WA_INACTIVE as usize, 0);
            }
        }
    }
    pub unsafe fn activate(&mut self) {
        if !self.valid() || self.hidden_by_close() {
            return;
        }
        // 已嵌入客户端自身清除了 WS_VISIBLE（如点自带 × 藏入原生托盘锁态），严禁强拉外壳。
        if self.embedded.is_some()
            && GetWindowLongW(self.hwnd, GWL_STYLE) as u32 & WS_VISIBLE == 0
        {
            return;
        }
        self.acknowledge();
        if IsIconic(self.hwnd) != 0 || (self.embedded.is_some() && IsZoomed(self.hwnd) != 0) {
            ShowWindow(self.hwnd, SW_RESTORE);
        }
        if self.embedded.is_none() {
            SetForegroundWindow(self.hwnd);
            return;
        }
        if IsHungAppWindow(self.hwnd) != 0 {
            return;
        }
        let focused = self.focus_embedded();
        if self.kind == Kind::Qq {
            // Chromium 对 WS_CHILD 忽略 WA_ACTIVE；仅刷非客户区与真实坐标，TSF 恢复交由顶层激活脉冲处理。
            if focused {
                PostMessageW(self.hwnd, WM_NCACTIVATE, 1, 0);
                self.force_sync_screen_pos();
            }
        } else {
            PostMessageW(self.hwnd, WM_NCACTIVATE, 1, 0);
            PostMessageW(self.hwnd, WM_ACTIVATE, WA_ACTIVE as usize, 0);
            self.force_sync_screen_pos();
        }
    }
}

#[cfg(test)]
#[path = "embed_tests.rs"]
mod tests;
