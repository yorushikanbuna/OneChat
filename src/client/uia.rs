use super::*;
use super::avatar::{capture_avatar_from_rect, probe_wechat_rail_avatar};
use super::ocr::probe_wechat_preview_visual;
use super::overlays::{clear_synth_click, record_synth_click_at};
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, SyncSender};

use std::mem::ManuallyDrop;

fn sleep_until_cancel(total_ms: u64, cancel_gen: u64) -> bool {
    let mut left = total_ms;
    while left > 0 {
        if !focus_gen_active(cancel_gen) {
            return false;
        }
        let step = left.min(20);
        std::thread::sleep(Duration::from_millis(step));
        left -= step;
    }
    focus_gen_active(cancel_gen)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WeChatCellStatus {
    Muted,
    NormalUnread,
    NormalRead,
}

fn class_has_token(class_name: &str, token: &str) -> bool {
    class_name.split_whitespace().any(|t| t == token)
}

// 匹配独立未读标注（如 "1条未读"、"99+条未读"、"3 unread"），避免把摘要里的 "[3条]" 误当普通未读。
fn parse_unread_label(text: &str) -> bool {
    let s = text.trim();
    if s.is_empty() {
        return false;
    }
    if let Some(prefix) = s
        .strip_suffix("条未读")
        .or_else(|| s.strip_suffix("条新消息"))
    {
        let num = prefix.trim().strip_suffix('+').unwrap_or(prefix.trim());
        return !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
            && num.bytes().any(|b| b != b'0');
    }
    let lower = s.to_ascii_lowercase();
    if let Some(prefix) = lower
        .strip_suffix("unread messages")
        .or_else(|| lower.strip_suffix("unread message"))
        .or_else(|| lower.strip_suffix("unread"))
    {
        let num = prefix.trim().strip_suffix('+').unwrap_or(prefix.trim());
        return !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
            && num.bytes().any(|b| b != b'0');
    }
    false
}

fn wechat_cell_status(name: &str) -> WeChatCellStatus {
    let mut unread = false;
    for raw in name.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line == "消息免打扰"
            || line == "免打扰"
            || line.eq_ignore_ascii_case("muted")
            || line.contains("消息免打扰")
        {
            return WeChatCellStatus::Muted;
        }
        if parse_unread_label(line) {
            unread = true;
        }
    }
    if unread {
        WeChatCellStatus::NormalUnread
    } else {
        WeChatCellStatus::NormalRead
    }
}

fn qq_item_is_normal_unread(
    has_red_badge: bool,
    has_grey_badge: bool,
    has_unread_label: bool,
    has_no_disturb: bool,
) -> bool {
    has_red_badge || (has_unread_label && !has_grey_badge && !has_no_disturb)
}

unsafe fn variant_bstr(text: &str) -> windows::Win32::System::Variant::VARIANT {
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR};
    let mut v = VARIANT::default();
    v.Anonymous.Anonymous = ManuallyDrop::new(VARIANT_0_0 {
        vt: VT_BSTR,
        wReserved1: 0,
        wReserved2: 0,
        wReserved3: 0,
        Anonymous: VARIANT_0_0_0 {
            bstrVal: ManuallyDrop::new(windows::core::BSTR::from(text)),
        },
    });
    v
}

unsafe fn variant_i4(val: i32) -> windows::Win32::System::Variant::VARIANT {
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
    let mut v = VARIANT::default();
    v.Anonymous.Anonymous = ManuallyDrop::new(VARIANT_0_0 {
        vt: VT_I4,
        wReserved1: 0,
        wReserved2: 0,
        wReserved3: 0,
        Anonymous: VARIANT_0_0_0 { lVal: val },
    });
    v
}

// 仅通过 Windows 标准 UIA 读取窗口左上角头像按钮的公开 Name 与头像小区域，绝不读进程内存或聊天内容。
unsafe fn probe_account(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    hwnd: HWND,
    kind: Kind,
    want_avatar: bool,
    allow_screen: bool,
) -> Option<(Option<String>, Option<Avatar>)> {
    if kind == Kind::WeCom {
        return want_avatar
            .then(|| super::avatar::probe_wecom_avatar(hwnd, allow_screen))
            .flatten()
            .map(|avatar| (None, Some(avatar)));
    }
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::{
        TreeScope_Descendants, UIA_ButtonControlTypeId, UIA_ClassNamePropertyId,
        UIA_ControlTypePropertyId, UIA_ImageControlTypeId,
    };
    let root = uia
        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd))
        .ok()?;
    let find_by_class = |el: &windows::Win32::UI::Accessibility::IUIAutomationElement,
                         class_name: &str| {
        let mut val = variant_bstr(class_name);
        let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
        let _ = VariantClear(&mut val);
        cond.ok()
            .and_then(|c| el.FindFirst(TreeScope_Descendants, &c).ok())
    };
    let target = match kind {
        Kind::WeChat => find_by_class(&root, "mmui::ContactHeadView"),
        Kind::Qq => find_by_class(&root, "avatar user-avatar user-avatar--clip").or_else(|| {
            let card = find_by_class(&root, "user-profile-card topbar-profile")?;
            let val = variant_i4(UIA_ButtonControlTypeId.0);
            let cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &val)
                .ok()?;
            card.FindFirst(TreeScope_Descendants, &cond).ok()
        }),
        Kind::WeCom => None,
    };
    let Some(target) = target else {
        if kind == Kind::WeChat && want_avatar {
            let avatar = probe_wechat_rail_avatar(hwnd, allow_screen);
            if avatar.is_some() {
                return Some((None, avatar));
            }
        }
        return None;
    };
    if kind == Kind::WeChat && target.CurrentProcessId().ok()? != root.CurrentProcessId().ok()? {
        return None;
    }
    let account = target
        .CurrentName()
        .ok()
        .and_then(|s| parse_account_name(kind, &s.to_string()));
    if !want_avatar {
        return Some((account, None));
    }
    // QQ 优先定位头像容器内的纯图像子元素，避开外层容器角落的状态图标；微信直接取 ContactHeadView。
    let avatar_rect = if kind == Kind::Qq {
        let img_el = find_by_class(&target, "avatar-span").or_else(|| {
            let val = variant_i4(UIA_ImageControlTypeId.0);
            let cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &val)
                .ok()?;
            target.FindFirst(TreeScope_Descendants, &cond).ok()
        });
        img_el
            .and_then(|el| el.CurrentBoundingRectangle().ok())
            .filter(|r| (r.right - r.left) >= 18 && (r.bottom - r.top) >= 18)
            .or_else(|| target.CurrentBoundingRectangle().ok())
    } else {
        target.CurrentBoundingRectangle().ok()
    };
    let mut avatar = avatar_rect.and_then(|br| capture_avatar_from_rect(hwnd, kind, br, allow_screen));
    if avatar.is_some() && kind == Kind::WeChat
        && (target.CurrentBoundingRectangle().ok() != avatar_rect
            || parse_account_name(kind, &target.CurrentName().ok()?.to_string()) != account)
    {
        return None;
    }
    if avatar.is_none() && kind == Kind::WeChat {
        avatar = probe_wechat_rail_avatar(hwnd, allow_screen);
    }
    if account.is_none() && avatar.is_none() {
        return None;
    }
    Some((account, avatar))
}

unsafe fn find_by_str_prop(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    el: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    prop: windows::Win32::UI::Accessibility::UIA_PROPERTY_ID,
    value: &str,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::TreeScope_Descendants;
    let mut val = variant_bstr(value);
    let cond = uia.CreatePropertyCondition(prop, &val);
    let _ = VariantClear(&mut val);
    cond.ok()
        .and_then(|c| el.FindFirst(TreeScope_Descendants, &c).ok())
}

#[derive(Clone, Copy)]
struct ClickScope {
    host: HWND,
    pane: HWND,
    hwnd: HWND,
    pid: u32,
}

fn allow_post_click_release(
    cancel_active: bool,
    window_alive: bool,
    window_visible: bool,
    parent_unchanged: bool,
    still_active_embedded: bool,
) -> bool {
    cancel_active && window_alive && window_visible && parent_unchanged && still_active_embedded
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PostClickAction {
    cancel_mode: bool,
    button_up: bool,
    ok: bool,
}

fn decide_post_click_cleanup(
    cancel_active: bool,
    window_alive: bool,
    window_visible: bool,
    parent_unchanged: bool,
    still_active_embedded: bool,
) -> PostClickAction {
    if !window_alive {
        return PostClickAction {
            cancel_mode: false,
            button_up: false,
            ok: false,
        };
    }
    let ok = allow_post_click_release(
        cancel_active,
        window_alive,
        window_visible,
        parent_unchanged,
        still_active_embedded,
    );
    PostClickAction {
        cancel_mode: !parent_unchanged || !still_active_embedded || !window_visible,
        button_up: true,
        ok,
    }
}

// 向目标窗口异步投递客户区坐标点击（不移动用户物理鼠标指针），解决微信 4.x Qt UIA Invoke/Select 为空实现的问题。
unsafe fn post_client_click(
    target: HWND,
    br: windows::Win32::Foundation::RECT,
    cancel_gen: u64,
    scope: ClickScope,
) -> bool {
    if !focus_gen_active(cancel_gen)
        || br.right <= br.left
        || br.bottom <= br.top
        || IsWindow(target) == 0
        || IsWindowVisible(target) == 0
        || !is_active_embedded(scope.host, scope.pane, scope.hwnd, scope.pid)
    {
        return false;
    }
    let expected_parent = GetParent(target);
    let mut pt = POINT {
        x: (br.left + br.right) / 2,
        y: (br.top + br.bottom) / 2,
    };
    if ScreenToClient(target, &mut pt) == 0 {
        return false;
    }
    let mut cr = RECT::default();
    if GetClientRect(target, &mut cr) == 0
        || pt.x < 0
        || pt.y < 0
        || pt.x >= cr.right
        || pt.y >= cr.bottom
    {
        return false;
    }
    let lp = (((pt.y as u16) as usize) << 16 | (pt.x as u16) as usize) as isize;
    let mut pane_pt = POINT {
        x: (br.left + br.right) / 2,
        y: (br.top + br.bottom) / 2,
    };
    let recorded = if !scope.pane.is_null() && ScreenToClient(scope.pane, &mut pane_pt) != 0 {
        record_synth_click_at(
            scope.pane as usize,
            pane_pt.x,
            pane_pt.y,
            cancel_gen,
            GetTickCount64(),
        );
        Some((scope.pane as usize, pane_pt.x, pane_pt.y))
    } else {
        None
    };
    PostMessageW(target, WM_MOUSEMOVE, 0, lp);
    if PostMessageW(target, WM_LBUTTONDOWN, 1, lp) == 0 {
        if let Some((pane, x, y)) = recorded {
            clear_synth_click(pane, x, y, cancel_gen);
        }
        return false;
    }
    let slept_ok = sleep_until_cancel(25, cancel_gen);
    let cancel_active = slept_ok && focus_gen_active(cancel_gen);
    let window_alive = IsWindow(target) != 0;
    let window_visible = window_alive && IsWindowVisible(target) != 0;
    let parent_unchanged = window_alive && GetParent(target) == expected_parent;
    let still_active_embedded =
        window_alive && is_active_embedded(scope.host, scope.pane, scope.hwnd, scope.pid);
    let action = decide_post_click_cleanup(
        cancel_active,
        window_alive,
        window_visible,
        parent_unchanged,
        still_active_embedded,
    );
    if action.cancel_mode {
        PostMessageW(target, WM_CANCELMODE, 0, 0);
    }
    if action.button_up {
        PostMessageW(target, WM_LBUTTONUP, 0, lp);
    }
    if let Some((pane, x, y)) = recorded {
        clear_synth_click(pane, x, y, cancel_gen);
    }
    action.ok
}

unsafe fn activate_uia_element(
    scope: ClickScope,
    kind: Kind,
    el: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> bool {
    let hwnd = scope.hwnd;
    use windows::Win32::UI::Accessibility::{
        IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
        IUIAutomationSelectionItemPattern, UIA_InvokePatternId, UIA_LegacyIAccessiblePatternId,
        UIA_SelectionItemPatternId,
    };
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    let sel = el
        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        .ok();
    let is_selected = || {
        sel.as_ref()
            .and_then(|p| p.CurrentIsSelected().ok())
            .is_some_and(|b| b.as_bool())
    };
    if is_selected() {
        return true;
    }
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    let invoked = el
        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        .ok()
        .is_some_and(|p| p.Invoke().is_ok());
    if invoked {
        if kind == Kind::WeChat {
            // 真实微信 4.x Qt 的 Invoke/Select 对外返回 S_OK 但不切换会话，校验未选中则改走客户区坐标点击。
            if sel.is_some() {
                if !sleep_until_cancel(45, cancel_gen) {
                    return false;
                }
                if is_selected() {
                    return true;
                }
                if let Some(ref p) = sel {
                    if !focus_gen_active(cancel_gen) {
                        return false;
                    }
                    let _ = p.Select();
                    if !sleep_until_cancel(45, cancel_gen) {
                        return false;
                    }
                    if is_selected() {
                        return true;
                    }
                }
                if let Ok(br) = el.CurrentBoundingRectangle() {
                    if post_client_click(hwnd, br, cancel_gen, scope) {
                        return true;
                    }
                }
            }
            return true;
        }
        return true;
    }
    if let Some(ref p) = sel {
        if !focus_gen_active(cancel_gen) {
            return false;
        }
        if p.Select().is_ok() {
            if !sleep_until_cancel(45, cancel_gen) {
                return false;
            }
            if is_selected() {
                return true;
            }
        }
    }
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    if let Ok(br) = el.CurrentBoundingRectangle() {
        let click_target = if kind == Kind::Qq {
            let sub = FindWindowExW(hwnd, null_mut(), w!("Chrome_RenderWidgetHostHWND"), null());
            if sub.is_null() {
                hwnd
            } else {
                sub
            }
        } else {
            hwnd
        };
        if post_client_click(click_target, br, cancel_gen, scope) {
            return true;
        }
    }
    if !focus_gen_active(cancel_gen) {
        return false;
    }
    el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
        .ok()
        .is_some_and(|p| p.DoDefaultAction().is_ok())
}

unsafe fn is_active_embedded(host: HWND, pane: HWND, hwnd: HWND, pid: u32) -> bool {
    let mut cur_pid = 0;
    if GetWindowThreadProcessId(hwnd, &mut cur_pid) == 0
        || cur_pid != pid
        || IsHungAppWindow(hwnd) != 0
        || IsWindowVisible(host) == 0
        || IsIconic(host) != 0
    {
        return false;
    }
    if pane.is_null() {
        let mut wr = RECT::default();
        return GetAncestor(hwnd, GA_ROOT) == hwnd
            && GetWindow(hwnd, GW_OWNER).is_null()
            && IsWindowVisible(hwnd) != 0
            && IsIconic(hwnd) == 0
            && GetWindowRect(hwnd, &mut wr) != 0
            && wr.right > GetSystemMetrics(SM_XVIRTUALSCREEN);
    }
    if GetParent(hwnd) != pane || GetParent(pane) != host || IsWindowVisible(pane) == 0 {
        return false;
    }
    let mut r = RECT::default();
    if GetClientRect(pane, &mut r) == 0 || r.right <= 2 || r.bottom <= 2 {
        return false;
    }
    let mut pt = POINT {
        x: r.right / 2,
        y: r.bottom / 2,
    };
    ClientToScreen(pane, &mut pt) != 0
        && ScreenToClient(host, &mut pt) != 0
        && ChildWindowFromPointEx(host, pt, CWP_SKIPINVISIBLE) == pane
}

fn is_wechat_chat_tab_name(name: &str) -> bool {
    let t = name.trim();
    t.starts_with("微信")
        || t.starts_with("聊天")
        || t.to_ascii_lowercase().starts_with("chats")
        || t.eq_ignore_ascii_case("wechat")
}

unsafe fn wechat_table_has_session_cells(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    table: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> bool {
    let Ok(walker) = uia.ControlViewWalker() else {
        return false;
    };
    let mut cur = walker.GetFirstChildElement(table).ok();
    let mut checked = 0usize;
    while let Some(el) = cur {
        if checked >= 12 {
            break;
        }
        checked += 1;
        if el
            .CurrentClassName()
            .is_ok_and(|s| s.to_string() == "mmui::ChatSessionCell")
        {
            return true;
        }
        cur = walker.GetNextSiblingElement(&el).ok();
    }
    false
}

unsafe fn ensure_wechat_session_list(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    root: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    scope: ClickScope,
    cancel_gen: u64,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    let hwnd = scope.hwnd;
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::{
        TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId,
    };
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    let has_valid_rect = |el: &windows::Win32::UI::Accessibility::IUIAutomationElement| {
        el.CurrentBoundingRectangle()
            .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
    };
    let find_list = || {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if let Some(list) =
            find_by_str_prop(uia, root, UIA_AutomationIdPropertyId, "session_list")
                .filter(&has_valid_rect)
        {
            return Some(list);
        }
        // 回退匹配 mmui::XTableView 时必须校验子项为 ChatSessionCell，避免误命中「发现」「通讯录」页的列表。
        let mut val = variant_bstr("mmui::XTableView");
        let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
        let _ = VariantClear(&mut val);
        let all = cond
            .ok()
            .and_then(|c| root.FindAll(TreeScope_Descendants, &c).ok())?;
        let len = all.Length().unwrap_or(0).min(8);
        for idx in 0..len {
            if !focus_gen_active(cancel_gen) {
                return None;
            }
            let Ok(table) = all.GetElement(idx) else {
                continue;
            };
            if has_valid_rect(&table) && wechat_table_has_session_cells(uia, &table) {
                return Some(table);
            }
        }
        None
    };
    if let Some(list) = find_list() {
        return Some(list);
    }
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    // 当前可能停在发现/通讯录/收藏等非消息页，先点左侧「微信/聊天」导航项切回会话列表。
    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr) == 0 {
        return None;
    }
    let max_x = wr.left + (100 * GetDpiForWindow(hwnd).clamp(96, 480) as i32 + 48) / 96;
    let mut val = variant_bstr("mmui::XTabBarItem");
    let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
    let _ = VariantClear(&mut val);
    let click_and_wait = |btn: &windows::Win32::UI::Accessibility::IUIAutomationElement,
                          br: windows::Win32::Foundation::RECT| {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if !post_client_click(hwnd, br, cancel_gen, scope) {
            activate_uia_element(scope, Kind::WeChat, btn, cancel_gen);
        }
        // 热态切页约 80ms，从离屏恢复略慢；按 40ms 步进轮询至多 320ms 等待 session_list 就绪。
        for _ in 0..8 {
            if !sleep_until_cancel(40, cancel_gen) {
                return None;
            }
            if let Some(list) = find_list() {
                return Some(list);
            }
        }
        None
    };
    if let Ok(all) = cond
        .ok()
        .and_then(|c| root.FindAll(TreeScope_Descendants, &c).ok())
        .ok_or(())
    {
        let len = all.Length().unwrap_or(0).min(12);
        let mut fallback = None;
        let mut best_y = i32::MAX;
        for idx in 0..len {
            if !focus_gen_active(cancel_gen) {
                return None;
            }
            let Ok(btn) = all.GetElement(idx) else {
                continue;
            };
            let Ok(br) = btn.CurrentBoundingRectangle() else {
                continue;
            };
            if br.right <= br.left || br.bottom <= br.top || br.left >= max_x {
                continue;
            }
            let name = btn.CurrentName().map(|s| s.to_string()).unwrap_or_default();
            if is_wechat_chat_tab_name(&name) {
                return click_and_wait(&btn, br);
            }
            if br.top < best_y {
                best_y = br.top;
                fallback = Some((btn, br));
            }
        }
        if let Some((btn, br)) = fallback {
            return click_and_wait(&btn, br);
        }
    }
    None
}

unsafe fn uia_is_selected(el: &windows::Win32::UI::Accessibility::IUIAutomationElement) -> bool {
    use windows::Win32::UI::Accessibility::{
        IUIAutomationSelectionItemPattern, UIA_SelectionItemPatternId,
    };
    el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        .ok()
        .and_then(|p| p.CurrentIsSelected().ok())
        .is_some_and(|b| b.as_bool())
}

unsafe fn focus_wechat_unread(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    scope: ClickScope,
    after_current: bool,
    last_pos: Option<usize>,
    templates: &mut Option<badge::Templates>,
    cancel_gen: u64,
) -> Option<usize> {
    let hwnd = scope.hwnd;
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    let list = uia
        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd))
        .ok()
        .and_then(|root| ensure_wechat_session_list(uia, &root, scope, cancel_gen));
    let Some(list) = list else {
        if (after_current && last_pos.is_some())
            || !focus_gen_active(cancel_gen)
            || !is_active_embedded(scope.host, scope.pane, hwnd, scope.pid)
        {
            return None;
        }
        let tmpl = templates.get_or_insert_with(|| badge::Templates::build());
        let r = badge::locate_wechat_first_unread_click_rect(hwnd, tmpl)?;
        let screen_rect = windows::Win32::Foundation::RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        return post_client_click(hwnd, screen_rect, cancel_gen, scope).then_some(0);
    };
    let Ok(list_rect) = list.CurrentBoundingRectangle() else {
        return None;
    };
    let Ok(walker) = uia.ControlViewWalker() else {
        return None;
    };
    let mut items = Vec::new();
    let mut cur = walker.GetFirstChildElement(&list).ok();
    while let Some(el) = cur {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if items.len() >= 40 {
            break;
        }
        if let Ok(br) = el.CurrentBoundingRectangle() {
            if br.right > br.left
                && br.bottom > br.top
                && br.bottom > list_rect.top
                && br.top < list_rect.bottom
            {
                items.push((br.top, br, el.clone()));
            }
        }
        cur = walker.GetNextSiblingElement(&el).ok();
    }
    items.sort_by_key(|(top, _, _)| *top);

    let start_pos = if after_current {
        items
            .iter()
            .position(|(_, _, el)| uia_is_selected(el))
            .or(last_pos)
            .map(|p| p + 1)
            .unwrap_or(0)
    } else {
        0
    };

    let mut fallback_els = Vec::new();
    let mut fallback_pos = Vec::new();
    let mut fallback_rects = Vec::new();
    for (pos, (_, br, el)) in items.into_iter().enumerate().skip(start_pos) {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        let name = el.CurrentName().map(|s| s.to_string()).unwrap_or_default();
        match wechat_cell_status(&name) {
            WeChatCellStatus::Muted => continue,
            WeChatCellStatus::NormalUnread => {
                return activate_uia_element(scope, Kind::WeChat, &el, cancel_gen).then_some(pos);
            }
            WeChatCellStatus::NormalRead => {
                let mut tl = POINT {
                    x: br.left,
                    y: br.top,
                };
                let mut rb = POINT {
                    x: br.right,
                    y: br.bottom,
                };
                if ScreenToClient(hwnd, &mut tl) != 0 && ScreenToClient(hwnd, &mut rb) != 0 {
                    fallback_els.push(el);
                    fallback_pos.push(pos);
                    fallback_rects.push((tl.x, tl.y, rb.x, rb.y));
                }
            }
        }
    }
    if fallback_rects.is_empty() || !focus_gen_active(cancel_gen) {
        return None;
    }
    let tmpl = templates.get_or_insert_with(|| badge::Templates::build());
    let idx = badge::find_wechat_badge_row(hwnd, &fallback_rects, tmpl)?;
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    activate_uia_element(scope, Kind::WeChat, &fallback_els[idx], cancel_gen)
        .then_some(fallback_pos[idx])
}

unsafe fn find_qq_session_list(
    walker: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    scope: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    let mut q = VecDeque::new();
    q.push_back(scope.clone());
    let mut visited = 0usize;
    while let Some(cur) = q.pop_front() {
        if !focus_gen_active(cancel_gen) || visited >= 2000 {
            break;
        }
        visited += 1;
        if let Ok(cls) = cur.CurrentClassName() {
            let s = cls.to_string();
            if class_has_token(&s, "recent-contact-list")
                && cur
                    .CurrentBoundingRectangle()
                    .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
            {
                return Some(cur);
            }
            if class_has_token(&s, "ml-list") || class_has_token(&s, "chat-msg-area") {
                continue;
            }
        }
        let mut child = walker.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            if !focus_gen_active(cancel_gen) {
                return None;
            }
            q.push_back(ch.clone());
            child = walker.GetNextSiblingElement(&ch).ok();
        }
    }
    None
}

unsafe fn switch_qq_to_messages_tab(
    click_scope: ClickScope,
    walker: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    scope: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> bool {
    use windows::Win32::UI::Accessibility::{
        IUIAutomationTogglePattern, ToggleState_On, UIA_ButtonControlTypeId, UIA_TogglePatternId,
    };
    let mut q = VecDeque::new();
    q.push_back(scope.clone());
    let mut visited = 0usize;
    while let Some(cur) = q.pop_front() {
        if !focus_gen_active(cancel_gen) || visited >= 1200 {
            break;
        }
        visited += 1;
        let is_btn = cur
            .CurrentControlType()
            .is_ok_and(|t| t == UIA_ButtonControlTypeId);
        if is_btn {
            let cls = cur
                .CurrentClassName()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let name = cur.CurrentName().map(|s| s.to_string()).unwrap_or_default();
            if class_has_token(&cls, "nav-item")
                && (name.contains("消息") || name.to_ascii_lowercase().contains("message"))
            {
                if !focus_gen_active(cancel_gen) {
                    return false;
                }
                if let Ok(tp) =
                    cur.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                {
                    if tp.CurrentToggleState().ok() != Some(ToggleState_On) && tp.Toggle().is_ok() {
                        return true;
                    }
                }
                return activate_uia_element(click_scope, Kind::Qq, &cur, cancel_gen);
            }
        }
        let mut child = walker.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            if !focus_gen_active(cancel_gen) {
                return false;
            }
            q.push_back(ch.clone());
            child = walker.GetNextSiblingElement(&ch).ok();
        }
    }
    false
}

pub(super) fn is_timestamp_like(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if t == "刚刚" {
        return true;
    }
    for prefix in [
        "昨天", "前天", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日",
        "星期天", "周一", "周二", "周三", "周四", "周五", "周六", "周日", "周天",
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.starts_with(char::is_whitespace)
                || rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
                || rest.starts_with("上午")
                || rest.starts_with("下午")
                || rest.starts_with("晚上")
                || rest.starts_with("凌晨")
            {
                return true;
            }
        }
    }
    if let Some((h, m)) = t.split_once(':') {
        if (1..=2).contains(&h.len())
            && m.len() == 2
            && h.bytes().all(|b| b.is_ascii_digit())
            && m.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    let slash_parts: Vec<&str> = t.split('/').collect();
    if (2..=3).contains(&slash_parts.len())
        && slash_parts
            .iter()
            .all(|p| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    false
}

fn is_badge_count_token(s: &str) -> bool {
    let t = s.trim();
    let num = t.strip_suffix('+').unwrap_or(t);
    !num.is_empty() && num.len() <= 4 && num.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn parse_wechat_cell_preview(name: &str) -> Option<UnreadPreview> {
    if wechat_cell_status(name) != WeChatCellStatus::NormalUnread {
        return None;
    }
    let mut sender: Option<String> = None;
    let mut snippet = String::new();
    for raw in name.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if sender.is_none() {
            sender = Some(line.to_owned());
            continue;
        }
        if parse_unread_label(line) || is_timestamp_like(line) || line.contains("免打扰") {
            continue;
        }
        if snippet.is_empty() {
            snippet = line.to_owned();
            break;
        }
    }
    Some(UnreadPreview {
        sender: sender?,
        snippet,
    })
}

pub(crate) fn format_qq_preview_parts(parts: &[String]) -> Option<UnreadPreview> {
    let mut cleaned: Vec<&str> = parts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let sender = cleaned.remove(0).to_owned();
    while cleaned.last().is_some_and(|s| is_badge_count_token(s)) {
        cleaned.pop();
    }
    let mut snippet = String::new();
    for part in cleaned {
        if parse_unread_label(part)
            || is_timestamp_like(part)
            || part == "免打扰"
            || part == "消息免打扰"
        {
            continue;
        }
        let no_space_before = snippet.is_empty()
            || snippet.ends_with('[')
            || snippet.ends_with('：')
            || snippet.ends_with(':')
            || part == "]"
            || part == "："
            || part == ":";
        if !no_space_before && snippet.ends_with(']') {
            snippet.push(' ');
        }
        snippet.push_str(part);
    }
    Some(UnreadPreview { sender, snippet })
}

unsafe fn find_wechat_session_list_ro(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    root: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    use windows::Win32::System::Variant::VariantClear;
    use windows::Win32::UI::Accessibility::{
        TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId,
    };
    let has_valid_rect = |el: &windows::Win32::UI::Accessibility::IUIAutomationElement| {
        el.CurrentBoundingRectangle()
            .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
    };
    if let Some(list) =
        find_by_str_prop(uia, root, UIA_AutomationIdPropertyId, "session_list")
            .filter(&has_valid_rect)
    {
        return Some(list);
    }
    let mut val = variant_bstr("mmui::XTableView");
    let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &val);
    let _ = VariantClear(&mut val);
    let all = cond
        .ok()
        .and_then(|c| root.FindAll(TreeScope_Descendants, &c).ok())?;
    let len = all.Length().unwrap_or(0).min(8);
    for idx in 0..len {
        let Ok(table) = all.GetElement(idx) else {
            continue;
        };
        if has_valid_rect(&table) && wechat_table_has_session_cells(uia, &table) {
            return Some(table);
        }
    }
    None
}

unsafe fn qq_contact_item_unread_inner(
    raw: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    item: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: Option<u64>,
) -> bool {
    let mut q = VecDeque::new();
    q.push_back(item.clone());
    let (mut visited, mut has_red, mut has_grey, mut has_label, mut has_no_disturb) =
        (0usize, false, false, false, false);
    while let Some(cur) = q.pop_front() {
        if cancel_gen.is_some_and(|g| !focus_gen_active(g)) {
            return false;
        }
        if visited >= 80 {
            break;
        }
        visited += 1;
        let cls = cur
            .CurrentClassName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let name = cur.CurrentName().map(|s| s.to_string()).unwrap_or_default();
        if class_has_token(&cls, "q-badge__grey") || class_has_token(&cls, "q-badge__gray") {
            has_grey = true;
        } else if class_has_token(&cls, "q-badge__red") || class_has_token(&cls, "red-dot") {
            has_red = true;
        }
        if class_has_token(&cls, "no-disturb-icon") || name.trim() == "免打扰" {
            has_no_disturb = true;
        }
        if parse_unread_label(&name) {
            has_label = true;
        }
        let mut child = raw.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            if cancel_gen.is_some_and(|g| !focus_gen_active(g)) {
                return false;
            }
            q.push_back(ch.clone());
            child = raw.GetNextSiblingElement(&ch).ok();
        }
    }
    qq_item_is_normal_unread(has_red, has_grey, has_label, has_no_disturb)
}

unsafe fn qq_contact_item_unread(
    raw: &windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    item: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    cancel_gen: u64,
) -> bool {
    qq_contact_item_unread_inner(raw, item, Some(cancel_gen))
}

unsafe fn probe_unread_preview(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    hwnd: HWND,
    kind: Kind,
    templates: &mut Option<badge::Templates>,
    ocr_engine: &mut Option<windows::Media::Ocr::OcrEngine>,
) -> Option<UnreadPreview> {
    use windows::Win32::UI::Accessibility::{UIA_AutomationIdPropertyId, UIA_TextControlTypeId};
    let root = uia
        .ElementFromHandle(windows::Win32::Foundation::HWND(hwnd))
        .ok()?;
    let walker = uia.ControlViewWalker().ok()?;
    match kind {
        Kind::WeChat => {
            if let Some(list) = find_wechat_session_list_ro(uia, &root) {
                if let Ok(list_rect) = list.CurrentBoundingRectangle() {
                    let mut items = Vec::new();
                    let mut cur = walker.GetFirstChildElement(&list).ok();
                    while let Some(el) = cur {
                        if items.len() >= 15 {
                            break;
                        }
                        if let Ok(br) = el.CurrentBoundingRectangle() {
                            if br.right > br.left
                                && br.bottom > br.top
                                && br.bottom > list_rect.top
                                && br.top < list_rect.bottom
                            {
                                items.push((br.top, el.clone()));
                            }
                        }
                        cur = walker.GetNextSiblingElement(&el).ok();
                    }
                    items.sort_by_key(|(top, _)| *top);
                    for (_, el) in items {
                        let name = el.CurrentName().map(|s| s.to_string()).unwrap_or_default();
                        if let Some(preview) = super::parse_wechat_cell_preview(&name) {
                            return Some(preview);
                        }
                    }
                    return None;
                }
            }
            // 微信 4.x 未开启读屏时禁用 Qt UIA，回退至单行角标定位 + 系统离线 Windows.Media.Ocr。
            probe_wechat_preview_visual(hwnd, templates, ocr_engine)
        }
        Kind::WeCom => None,
        Kind::Qq => {
            let raw = uia.RawViewWalker().ok()?;
            let scope =
                find_by_str_prop(uia, &root, UIA_AutomationIdPropertyId, "RootWebArea")
                    .unwrap_or(root);
            let mut q = VecDeque::new();
            q.push_back(scope);
            let mut visited = 0usize;
            let mut list = None;
            while let Some(cur) = q.pop_front() {
                if visited >= 2000 {
                    break;
                }
                visited += 1;
                if let Ok(cls) = cur.CurrentClassName() {
                    let s = cls.to_string();
                    if class_has_token(&s, "recent-contact-list")
                        && cur
                            .CurrentBoundingRectangle()
                            .is_ok_and(|r| r.right > r.left && r.bottom > r.top)
                    {
                        list = Some(cur);
                        break;
                    }
                    if class_has_token(&s, "ml-list") || class_has_token(&s, "chat-msg-area") {
                        continue;
                    }
                }
                let mut child = walker.GetFirstChildElement(&cur).ok();
                while let Some(ch) = child {
                    q.push_back(ch.clone());
                    child = walker.GetNextSiblingElement(&ch).ok();
                }
            }
            let list = list?;
            let list_rect = list.CurrentBoundingRectangle().ok()?;
            let mut items = Vec::new();
            let mut lq = VecDeque::new();
            lq.push_back(list);
            let mut lv = 0usize;
            while let Some(cur) = lq.pop_front() {
                if lv >= 400 || items.len() >= 15 {
                    break;
                }
                lv += 1;
                let cls = cur
                    .CurrentClassName()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if class_has_token(&cls, "recent-contact-item") {
                    if let Ok(br) = cur.CurrentBoundingRectangle() {
                        if br.right > br.left
                            && br.bottom > br.top
                            && br.bottom > list_rect.top
                            && br.top < list_rect.bottom
                        {
                            items.push((br.top, cur));
                        }
                    }
                    continue;
                }
                let mut child = walker.GetFirstChildElement(&cur).ok();
                while let Some(ch) = child {
                    lq.push_back(ch.clone());
                    child = walker.GetNextSiblingElement(&ch).ok();
                }
            }
            items.sort_by_key(|(top, _)| *top);
            for (_, item) in items {
                if !qq_contact_item_unread_inner(&raw, &item, None) {
                    continue;
                }
                let mut parts = Vec::new();
                let mut tq = VecDeque::new();
                tq.push_back(item);
                let mut tv = 0usize;
                while let Some(cur) = tq.pop_front() {
                    if tv >= 80 {
                        break;
                    }
                    tv += 1;
                    let cls = cur
                        .CurrentClassName()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    if class_has_token(&cls, "q-badge-sub")
                        || class_has_token(&cls, "q-badge-num")
                        || class_has_token(&cls, "q-badge__red")
                        || class_has_token(&cls, "q-badge__grey")
                        || class_has_token(&cls, "q-badge__gray")
                    {
                        continue;
                    }
                    if cur
                        .CurrentControlType()
                        .is_ok_and(|t| t == UIA_TextControlTypeId)
                    {
                        if let Ok(nm) = cur.CurrentName() {
                            let s = nm.to_string();
                            if !s.trim().is_empty() {
                                parts.push(s);
                            }
                        }
                    }
                    let mut child = raw.GetFirstChildElement(&cur).ok();
                    while let Some(ch) = child {
                        tq.push_back(ch.clone());
                        child = raw.GetNextSiblingElement(&ch).ok();
                    }
                }
                if let Some(preview) = super::format_qq_preview_parts(&parts) {
                    return Some(preview);
                }
            }
            None
        }
    }
}

unsafe fn focus_qq_unread(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    click_scope: ClickScope,
    after_current: bool,
    last_pos: Option<usize>,
    cancel_gen: u64,
) -> Option<usize> {
    let hwnd = click_scope.hwnd;
    use windows::Win32::UI::Accessibility::UIA_AutomationIdPropertyId;
    if !focus_gen_active(cancel_gen) {
        return None;
    }
    let Ok(root) = uia.ElementFromHandle(windows::Win32::Foundation::HWND(hwnd)) else {
        return None;
    };
    let scope =
        find_by_str_prop(uia, &root, UIA_AutomationIdPropertyId, "RootWebArea").unwrap_or(root);
    let Ok(walker) = uia.ControlViewWalker() else {
        return None;
    };
    let Ok(raw) = uia.RawViewWalker() else {
        return None;
    };
    let list = match find_qq_session_list(&walker, &scope, cancel_gen) {
        Some(el) => el,
        None => {
            if !switch_qq_to_messages_tab(click_scope, &walker, &scope, cancel_gen) {
                return None;
            }
            if !sleep_until_cancel(120, cancel_gen) {
                return None;
            }
            let Some(el) = find_qq_session_list(&walker, &scope, cancel_gen) else {
                return None;
            };
            el
        }
    };
    let Ok(list_rect) = list.CurrentBoundingRectangle() else {
        return None;
    };
    let mut items = Vec::new();
    let mut q = VecDeque::new();
    q.push_back(list);
    let mut visited = 0usize;
    while let Some(cur) = q.pop_front() {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if visited >= 400 || items.len() >= 40 {
            break;
        }
        visited += 1;
        let cls = cur
            .CurrentClassName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        if class_has_token(&cls, "recent-contact-item") {
            if let Ok(br) = cur.CurrentBoundingRectangle() {
                if br.right > br.left
                    && br.bottom > br.top
                    && br.bottom > list_rect.top
                    && br.top < list_rect.bottom
                {
                    items.push((br.top, cls, cur));
                }
            }
            continue;
        }
        let mut child = walker.GetFirstChildElement(&cur).ok();
        while let Some(ch) = child {
            q.push_back(ch.clone());
            child = walker.GetNextSiblingElement(&ch).ok();
        }
    }
    items.sort_by_key(|(top, _, _)| *top);
    let start_pos = if after_current {
        items
            .iter()
            .position(|(_, cls, _)| class_has_token(cls, "recent-contact-item--selected"))
            .or(last_pos)
            .map(|p| p + 1)
            .unwrap_or(0)
    } else {
        0
    };
    for (pos, (_, cls, item)) in items.into_iter().enumerate().skip(start_pos) {
        if !focus_gen_active(cancel_gen) {
            return None;
        }
        if qq_contact_item_unread(&raw, &item, cancel_gen) {
            if class_has_token(&cls, "recent-contact-item--selected") {
                return (!after_current).then_some(pos);
            }
            if activate_uia_element(click_scope, Kind::Qq, &item, cancel_gen) {
                if !sleep_until_cancel(60, cancel_gen) {
                    return Some(pos);
                }
                let selected_now = item
                    .CurrentClassName()
                    .map(|s| class_has_token(&s.to_string(), "recent-contact-item--selected"))
                    .unwrap_or(true);
                if !selected_now && focus_gen_active(cancel_gen) {
                    if let Ok(br) = item.CurrentBoundingRectangle() {
                        let sub = FindWindowExW(
                            hwnd,
                            null_mut(),
                            w!("Chrome_RenderWidgetHostHWND"),
                            null(),
                        );
                        post_client_click(
                            if sub.is_null() { hwnd } else { sub },
                            br,
                            cancel_gen,
                            click_scope,
                        );
                    }
                }
                return Some(pos);
            }
            return None;
        }
    }
    None
}

unsafe fn focus_unread_with_retry(
    uia: &windows::Win32::UI::Accessibility::IUIAutomation,
    host: HWND,
    pane: HWND,
    hwnd: HWND,
    pid: u32,
    kind: Kind,
    after_current: bool,
    last_pos: Option<usize>,
    templates: &mut Option<badge::Templates>,
    cancel_gen: u64,
) -> Option<Option<usize>> {
    let delays: &[u64] = if after_current {
        &[30]
    } else {
        &[100, 180, 260]
    };
    for &delay_ms in delays {
        if !sleep_until_cancel(delay_ms, cancel_gen) {
            return Some(None); // 已被用户点击对话或新切号取消，立即中止
        }
        if !is_active_embedded(host, pane, hwnd, pid) {
            return Some(None); // 用户已切走或弹出，直接放弃不再回退
        }
        let scope = ClickScope {
            host,
            pane,
            hwnd,
            pid,
        };
        let found = match kind {
            Kind::WeChat => {
                focus_wechat_unread(uia, scope, after_current, last_pos, templates, cancel_gen)
            }
            Kind::Qq => focus_qq_unread(uia, scope, after_current, last_pos, cancel_gen),
            Kind::WeCom => return Some(None),
        };
        if let Some(pos) = found {
            return Some(Some(pos));
        }
        if !focus_gen_active(cancel_gen) {
            return Some(None);
        }
    }
    None
}

pub fn account_worker(host: HWND) -> (SyncSender<UiaRequest>, Receiver<AccountResult>) {
    let owner = host as usize;
    let (tx, rx) = mpsc::sync_channel::<UiaRequest>(32);
    let (out_tx, out_rx) = mpsc::channel::<AccountResult>();
    std::thread::spawn(move || unsafe {
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        };
        use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let uia =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        let mut templates: Option<badge::Templates> = None;
        let mut ocr_engine: Option<windows::Media::Ocr::OcrEngine> = None;
        let mut last_focused: std::collections::HashMap<(usize, u64), usize> =
            std::collections::HashMap::new();
        while let Ok(job) = rx.recv() {
            let Some(ref uia) = uia else {
                continue;
            };
            match job {
                UiaRequest::ProbeAccount {
                    id,
                    avatar_at,
                    allow_screen,
                    hwnd,
                    pid,
                    kind,
                } => {
                    let hwnd_ptr = hwnd as HWND;
                    let mut cur_pid = 0;
                    if GetWindowThreadProcessId(hwnd_ptr, &mut cur_pid) == 0
                        || cur_pid != pid
                        || IsHungAppWindow(hwnd_ptr) != 0
                    {
                        continue;
                    }
                    if let Some((account, avatar)) =
                        probe_account(uia, hwnd_ptr, kind, avatar_at.is_some(), allow_screen)
                    {
                        if out_tx
                            .send(AccountResult {
                                id,
                                avatar_at,
                                hwnd,
                                pid,
                                account,
                                avatar,
                                preview: None,
                            })
                            .is_ok()
                        {
                            PostMessageW(owner as _, ACCOUNT_READY, 0, 0);
                        }
                    }
                }
                UiaRequest::ProbePreview {
                    id,
                    hwnd,
                    pid,
                    kind,
                } => {
                    let hwnd_ptr = hwnd as HWND;
                    let mut cur_pid = 0;
                    if GetWindowThreadProcessId(hwnd_ptr, &mut cur_pid) == 0
                        || cur_pid != pid
                        || IsHungAppWindow(hwnd_ptr) != 0
                    {
                        continue;
                    }
                    let preview =
                        probe_unread_preview(uia, hwnd_ptr, kind, &mut templates, &mut ocr_engine);
                    if out_tx
                        .send(AccountResult {
                            id,
                            avatar_at: None,
                            hwnd,
                            pid,
                            account: None,
                            avatar: None,
                            preview: Some(preview),
                        })
                        .is_ok()
                    {
                        PostMessageW(owner as _, ACCOUNT_READY, 0, 0);
                    }
                }
                UiaRequest::FocusUnread {
                    hwnd,
                    pid,
                    generation,
                    cancel_gen,
                    kind,
                    pane,
                    after_current,
                } => {
                    if !focus_gen_active(cancel_gen) {
                        continue;
                    }
                    let prev = last_focused.get(&(hwnd, generation)).copied();
                    match focus_unread_with_retry(
                        uia,
                        owner as HWND,
                        pane as HWND,
                        hwnd as HWND,
                        pid,
                        kind,
                        after_current,
                        prev,
                        &mut templates,
                        cancel_gen,
                    ) {
                        Some(Some(pos)) => {
                            last_focused.insert((hwnd, generation), pos);
                        }
                        Some(None) => {}
                        None => {
                            last_focused.remove(&(hwnd, generation));
                            if after_current && focus_gen_active(cancel_gen) {
                                PostMessageW(owner as _, NEXT_UNREAD_MISS, hwnd, generation as isize);
                            }
                        }
                    }
                }
            }
        }
        if init {
            CoUninitialize();
        }
    });
    (tx, out_rx)
}

#[cfg(test)]
#[path = "uia_tests.rs"]
mod tests;
