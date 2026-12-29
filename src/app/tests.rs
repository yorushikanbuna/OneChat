use super::*;
use super::tray_badge::{
    badge_timer_interval_ms, fast_badge_ms, next_preview_probe_delay_secs,
    pick_unread_target, resolve_open_account_target, should_ignore_tray_click,
    should_emit_desktop_balloon, should_skip_badge_sample, switch_quiet_ms,
    tray_dblclick_window_ms, QQ_FAST_BADGE_MS,
    QQ_PARKED_SAMPLE_MS, SWITCH_QUIET_MS, WECHAT_SWITCH_QUIET_MS,
};

#[test]
fn unread_target_prefers_higher_count_then_sidebar_order() {
    assert_eq!(pick_unread_target(&[]), None);
    // 甲有 8 条、乙有 1 条 -> 选甲(0)
    assert_eq!(pick_unread_target(&[(0, 8), (1, 1)]), Some(0));
    // 甲有 1 条、乙有 8 条 -> 选乙(1)
    assert_eq!(pick_unread_target(&[(0, 1), (1, 8)]), Some(1));
    // 同数按侧栏顺序靠前者优先 -> 选 0
    assert_eq!(pick_unread_target(&[(0, 3), (1, 3), (2, 1)]), Some(0));
    // 纯红点保底计 1，同为红点按侧栏顺序优先
    assert_eq!(pick_unread_target(&[(1, 1), (2, 1)]), Some(1));
}

#[test]
fn open_account_target_checks_stable_id_embedded_and_valid() {
    let clients = [
        (100u64, true, true),
        (200u64, false, true),  // 已弹出
        (300u64, true, false),  // 窗口已失效/退出
        (400u64, true, true),
    ];
    assert_eq!(resolve_open_account_target(&clients, 100), Some(0));
    assert_eq!(resolve_open_account_target(&clients, 400), Some(3));
    assert_eq!(resolve_open_account_target(&clients, 200), None);
    assert_eq!(resolve_open_account_target(&clients, 300), None);
    assert_eq!(resolve_open_account_target(&clients, 999), None);

    // 侧栏拖拽重排后按稳定 ID 仍精准路由到新下标，而非错位旧下标。
    let reordered = [(400u64, true, true), (100u64, true, true)];
    assert_eq!(resolve_open_account_target(&reordered, 400), Some(0));
    assert_eq!(resolve_open_account_target(&reordered, 100), Some(1));
}

fn test_client(number: usize) -> Client {
    Client {
        id: client::next_client_id(),
        generation: client::next_generation(),
        kind: client::Kind::WeChat,
        hwnd: null_mut(),
        pid: 1,
        start_time: 1,
        key: String::new(),
        account: None,
        account_probes: 0,
        number,
        note: String::new(),
        tone: None,
        badge_mode: desktop::BadgeMode::Account,
        avatar_path: None,
        account_avatar: None,
        avatar_probe_at: None,
        avatar_rechecks_left: 0,
        badge: false,
        badge_count: 0,
        flash: false,
        tray_flash: false,
        count: 0,
        pending: None,
        failed: None,
        native_dock: None,
        unread_preview: None,
        preview_probe_at: None,
        preview_sig: None,
        preview_empty_retries: 0,
        last_notified_preview: None,
        notify_armed: false,
    }
}

fn test_docked_client() -> Client {
    let mut c = test_client(1);
    c.native_dock = Some(client::NativeDock {
        placement: WINDOWPLACEMENT::default(),
        orig_exstyle: 0,
        was_visible: true,
        parked: false,
        hidden_by_onechat: false,
        qq_tray_target: None,
        last_qq_wake: None,
        cached_insets: client::FrameInsets::default(),
        last_target_rect: None,
        last_badge_sample: None,
        self_move_until: None,
        self_hide_until: None,
    });
    c
}

#[test]
fn empty_badge_clears_shell_flash_and_pending() {
    let mut c = test_docked_client();
    c.flash = true;
    c.notify();
    assert!(c.notify_armed);

    assert_eq!(c.set_badge(badge::Badge::None), (true, false));
    assert!(!c.flash);
    assert!(c.pending.is_none());
    assert!(!c.notify_armed);
    assert_eq!(c.set_badge(badge::Badge::None), (false, false));

    c.set_tray_flash(true);
    assert_eq!(c.set_badge(badge::Badge::None), (false, false));
    assert!(c.tray_flash);
    c.set_tray_flash(false);
    c.set_count(1);
    c.flash = true;
    assert_eq!(c.set_badge(badge::Badge::None), (false, false));
    assert!(c.flash);
}

#[test]
fn taskbar_activation_only_toggles_a_visible_foreground_pair() {
    let eligible = |kind, cursor_on_buttons, last_was_pair, restored| {
        should_toggle_minimize_on_taskbar_activate(
            true, false, kind, true, false, true, cursor_on_buttons, last_was_pair, restored,
        )
    };
    assert!(eligible(WA_ACTIVE, true, true, false), "聊天时点击任务栏");
    assert!(!eligible(WA_ACTIVE, true, false, false), "从其他应用唤起");
    assert!(!eligible(WA_ACTIVE, true, true, true), "刚恢复尚在保护期");
    assert!(!eligible(WA_CLICKACTIVE, true, true, false), "直接点击顶栏");
    assert!(!eligible(WA_ACTIVE, false, true, false), "Alt+Tab 或托盘/缩略图激活");
    assert!(!should_toggle_minimize_on_taskbar_activate(
        false, false, WA_ACTIVE, true, false, true, true, true, false,
    ));
    assert!(!should_toggle_minimize_on_taskbar_activate(
        true, true, WA_ACTIVE, true, false, true, true, true, false,
    ));
    assert!(!should_toggle_minimize_on_taskbar_activate(
        true, false, WA_ACTIVE, false, false, true, true, true, false,
    ));
    assert!(!should_toggle_minimize_on_taskbar_activate(
        true, false, WA_ACTIVE, true, true, true, true, true, false,
    ));
    assert!(!should_toggle_minimize_on_taskbar_activate(
        true, false, WA_ACTIVE, true, false, false, true, true, false,
    ));
}

#[test]
fn clear_transient_unread_preserves_real_badges_and_preview_until_zero() {
    let mut c = test_docked_client();
    c.set_count(2);
    c.set_badge(badge::Badge::Count(3));
    c.set_tray_flash(true);
    c.flash = true;
    let key = (3, "甲".to_owned(), "未读消息".to_owned());
    c.unread_preview = Some(client::UnreadPreview {
        sender: key.1.clone(),
        snippet: key.2.clone(),
    });
    c.last_notified_preview = Some(key.clone());

    assert!(c.clear_transient_unread());
    assert!(!c.clear_transient_unread());
    assert!(!c.flash && !c.tray_flash && c.pending.is_none() && !c.notify_armed);
    assert!(c.badge && c.unread());
    assert_eq!((c.count, c.badge_count), (2, 3));
    assert_eq!(c.last_notified_preview.as_ref(), Some(&key));
    assert!(c.unread_preview.is_some());

    c.flash = true;
    c.notify();
    c.acknowledge();
    assert!(!c.notify_armed);
    assert_eq!(c.last_notified_preview.as_ref(), Some(&key));
    assert!(c.unread_preview.is_some());
    c.set_badge(badge::Badge::None);
    assert_eq!(c.last_notified_preview.as_ref(), Some(&key));
    c.set_count(0);
    assert!(!c.unread());
    assert!(c.last_notified_preview.is_none());
    assert!(c.unread_preview.is_none());
}

#[test]
fn desktop_balloon_requires_enabled_notifications_and_new_unread_while_away() {
    let old = (1, "甲".to_owned(), "[图片]".to_owned());
    let next = (2, old.1.clone(), old.2.clone());
    assert!(!should_emit_desktop_balloon(false, true, true, None, &next));
    assert!(!should_emit_desktop_balloon(true, false, true, None, &next));
    assert!(!should_emit_desktop_balloon(true, true, false, Some(&old), &next));
    assert!(!should_emit_desktop_balloon(true, true, true, Some(&old), &old));
    assert!(should_emit_desktop_balloon(true, true, true, Some(&old), &next));
}

#[test]
fn desktop_balloon_without_a_preview_uses_the_unread_count() {
    let dot = (0, String::new(), String::new());
    let counted = (1, String::new(), String::new());
    assert!(should_emit_desktop_balloon(true, true, true, None, &dot));
    assert!(!should_emit_desktop_balloon(true, true, true, Some(&dot), &dot));
    assert!(should_emit_desktop_balloon(true, true, true, Some(&dot), &counted));
}

#[test]
fn settings_default_to_unified_notifications_and_theme_header_color() {
    let settings: Settings = serde_json::from_str(r#"{"hide_client_tray":false}"#).unwrap();
    assert!(settings.unified_notifications);
    assert_eq!(settings.header_color, None);
    assert!(!settings.hide_client_tray);
    let custom: Settings = serde_json::from_str(
        r#"{"unified_notifications":false,"header_color":1585158}"#,
    ).unwrap();
    let json = serde_json::to_value(&custom).unwrap();
    assert_eq!(json["unified_notifications"].as_bool(), Some(false));
    assert_eq!(json["header_color"].as_u64(), Some(1585158));
}

#[test]
fn avatar_result_rejects_old_request_or_reused_window() {
    let mut c = test_client(1);
    let at = Instant::now();
    c.avatar_probe_at = Some(at);
    let reply = client::AccountResult {
        id: c.id,
        hwnd: c.hwnd as usize,
        pid: c.pid,
        avatar_at: Some(at),
        account: None,
        avatar: None,
        preview: None,
    };
    assert!(reply.matches(&c));
    c.avatar_probe_at = Some(at + Duration::from_millis(1));
    assert!(!reply.matches(&c));
    c.avatar_probe_at = Some(at);
    c.id = client::next_client_id();
    assert!(!reply.matches(&c));
}

#[test]
fn free_number_reuses_smallest_gap() {
    let make = test_client;
    assert_eq!(next_free_number(&[]), 1);
    assert_eq!(next_free_number(&[make(1), make(2)]), 3);
    assert_eq!(next_free_number(&[make(1), make(3)]), 2);
    assert_eq!(next_free_number(&[make(2), make(3)]), 1);
}

#[test]
fn badge_sample_quiet_period_and_qq_parked_throttle() {
    assert_eq!(switch_quiet_ms(false), 250);
    assert_eq!(switch_quiet_ms(true), 750);
    assert_eq!(QQ_PARKED_SAMPLE_MS, 800);
    assert_eq!(fast_badge_ms(false), 200);
    assert_eq!(fast_badge_ms(true), 240);

    let t0 = Instant::now();
    let switch_at = Some(t0);
    // 微信切号冷静期 250ms：249ms 内跳过，250ms 放行。
    assert!(should_skip_badge_sample(false, false, t0, switch_at, None));
    assert!(should_skip_badge_sample(
        false,
        false,
        t0 + Duration::from_millis(WECHAT_SWITCH_QUIET_MS - 1),
        switch_at,
        None
    ));
    assert!(!should_skip_badge_sample(
        false,
        false,
        t0 + Duration::from_millis(WECHAT_SWITCH_QUIET_MS),
        switch_at,
        None
    ));
    // QQ 切号冷静期仍保持 750ms：250ms/749ms 跳过（含前台快速补采路径 parked=false），750ms 放行。
    assert!(should_skip_badge_sample(
        true,
        false,
        t0 + Duration::from_millis(QQ_FAST_BADGE_MS as u64),
        switch_at,
        None
    ));
    assert!(should_skip_badge_sample(
        true,
        true,
        t0 + Duration::from_millis(WECHAT_SWITCH_QUIET_MS),
        switch_at,
        None
    ));
    assert!(should_skip_badge_sample(
        true,
        true,
        t0 + Duration::from_millis(SWITCH_QUIET_MS - 1),
        switch_at,
        None
    ));
    let after_quiet = t0 + Duration::from_millis(SWITCH_QUIET_MS);
    assert!(!should_skip_badge_sample(false, false, after_quiet, switch_at, None));
    assert!(!should_skip_badge_sample(true, true, after_quiet, switch_at, None));
    // 后台 parked QQ 在 800ms 周期内降频跳过，非 parked QQ 或 parked 微信不受此限制。
    assert!(should_skip_badge_sample(
        true,
        true,
        after_quiet + Duration::from_millis(QQ_PARKED_SAMPLE_MS - 1),
        switch_at,
        Some(after_quiet)
    ));
    assert!(!should_skip_badge_sample(
        true,
        true,
        after_quiet + Duration::from_millis(QQ_PARKED_SAMPLE_MS),
        switch_at,
        Some(after_quiet)
    ));
    assert!(!should_skip_badge_sample(
        true,
        false,
        after_quiet + Duration::from_millis(100),
        switch_at,
        Some(after_quiet)
    ));
    assert!(!should_skip_badge_sample(
        false,
        true,
        after_quiet + Duration::from_millis(100),
        switch_at,
        Some(after_quiet)
    ));
}

#[test]
fn tray_double_click_debounce_and_window_boundary() {
    let t0 = Instant::now();
    let win = tray_dblclick_window_ms(500);
    assert_eq!(tray_dblclick_window_ms(0), 250);
    assert_eq!(tray_dblclick_window_ms(120), 250);
    assert_eq!(tray_dblclick_window_ms(380), 380);
    assert_eq!(tray_dblclick_window_ms(900), 500);

    // 真实 Win32 双击序列 UP -> DBLCLK -> UP：第 1 次 UP 放行，DBLCLK 与紧随的单次 UP 被忽略。
    let mut last_open = None;
    let mut skip_next_up = false;
    assert!(!should_ignore_tray_click(
        WM_LBUTTONUP,
        t0,
        &mut last_open,
        &mut skip_next_up,
        win
    ));
    assert!(should_ignore_tray_click(
        WM_LBUTTONDBLCLK,
        t0 + Duration::from_millis(60),
        &mut last_open,
        &mut skip_next_up,
        win
    ));
    assert!(skip_next_up);
    // 即使双击余振 UP 延迟超过时间窗，紧随 DBLCLK 的那一次 UP 仍被吞掉且复位标志。
    assert!(should_ignore_tray_click(
        WM_LBUTTONUP,
        t0 + Duration::from_millis(win + 200),
        &mut last_open,
        &mut skip_next_up,
        win
    ));
    assert!(!skip_next_up);
    // 复位后的独立单击（已超时间窗）正常放行。
    assert!(!should_ignore_tray_click(
        WM_LBUTTONUP,
        t0 + Duration::from_millis(win + 201),
        &mut last_open,
        &mut skip_next_up,
        win
    ));

    // 时间窗内连发 UP -> UP：窗口边界前忽略，到达窗口边界放行。
    let mut last_open = None;
    let mut skip_next_up = false;
    assert!(!should_ignore_tray_click(
        WM_LBUTTONUP,
        t0,
        &mut last_open,
        &mut skip_next_up,
        win
    ));
    assert!(should_ignore_tray_click(
        WM_LBUTTONUP,
        t0 + Duration::from_millis(win - 1),
        &mut last_open,
        &mut skip_next_up,
        win
    ));
    assert!(!should_ignore_tray_click(
        WM_LBUTTONUP,
        t0 + Duration::from_millis(win),
        &mut last_open,
        &mut skip_next_up,
        win
    ));
}

#[test]
fn avatar_recheck_budget_and_convergence() {
    let make_avatar = |bg: [u8; 3], fg: [u8; 3]| -> client::Avatar {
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
        client::extract_avatar(&buf, side, side, 0, 0, side, side, client::Kind::WeChat)
            .expect("avatar should extract")
    };
    let gray = || make_avatar([128, 128, 128], [255, 255, 255]);
    let color = || make_avatar([24, 24, 237], [255, 255, 255]);
    let t0 = Instant::now();

    // 1) 灰阶首次捕获排 2 次复核，后续变彩色立即收敛清零。
    let mut c = test_client(1);
    assert!(apply_avatar_update(&mut c, gray(), t0));
    assert_eq!(c.avatar_rechecks_left, 2);
    assert_eq!(c.avatar_probe_at, Some(t0 + Duration::from_secs(2)));
    let t1 = t0 + Duration::from_secs(2);
    assert!(!prepare_avatar_probe(&mut c, t0 + Duration::from_secs(1)));
    assert!(prepare_avatar_probe(&mut c, t1));
    record_avatar_probe_sent(&mut c, Some(t1 + Duration::from_secs(2)));
    assert_eq!(c.avatar_rechecks_left, 1);
    assert!(apply_avatar_update(&mut c, color(), t1));
    assert_eq!(c.avatar_rechecks_left, 0);
    assert_eq!(c.avatar_probe_at, None);
    assert!(!prepare_avatar_probe(&mut c, t1 + Duration::from_secs(10)));

    // 2) 纯黑白真头像耗尽 2 次预算后置 None，不再轮询。
    let mut bw = test_client(2);
    assert!(apply_avatar_update(&mut bw, gray(), t0));
    let t1 = t0 + Duration::from_secs(2);
    assert!(prepare_avatar_probe(&mut bw, t1));
    record_avatar_probe_sent(&mut bw, Some(t1 + Duration::from_secs(2)));
    assert!(!apply_avatar_update(&mut bw, gray(), t1));
    assert_eq!(bw.avatar_rechecks_left, 1);
    assert_eq!(bw.avatar_probe_at, Some(t1 + Duration::from_secs(4)));
    let t2 = t1 + Duration::from_secs(4);
    assert!(prepare_avatar_probe(&mut bw, t2));
    record_avatar_probe_sent(&mut bw, Some(t2 + Duration::from_secs(2)));
    assert_eq!(bw.avatar_rechecks_left, 0);
    assert!(!apply_avatar_update(&mut bw, gray(), t2));
    assert_eq!(bw.avatar_probe_at, None);
    assert!(!prepare_avatar_probe(&mut bw, t2 + Duration::from_secs(10)));

    // 3) 后台丢包/返回 None 扣完预算后自动清 None 停止，不死循环。
    let mut dropped = test_client(3);
    assert!(apply_avatar_update(&mut dropped, gray(), t0));
    let t1 = t0 + Duration::from_secs(2);
    assert!(prepare_avatar_probe(&mut dropped, t1));
    record_avatar_probe_sent(&mut dropped, Some(t1 + Duration::from_secs(2)));
    assert_eq!(dropped.avatar_rechecks_left, 1);
    let t2 = t1 + Duration::from_secs(2);
    assert!(prepare_avatar_probe(&mut dropped, t2));
    record_avatar_probe_sent(&mut dropped, Some(t2 + Duration::from_secs(2)));
    assert_eq!(dropped.avatar_rechecks_left, 0);
    let t3 = t2 + Duration::from_secs(2);
    assert!(!prepare_avatar_probe(&mut dropped, t3));
    assert_eq!(dropped.avatar_probe_at, None);

    // 4) 接入后对已缓存灰阶图重排 2 次复核，且手动切回 BadgeMode::Account 仍立即刷新。
    schedule_avatar_recheck_on_dock(&mut bw, t3);
    assert_eq!(bw.avatar_rechecks_left, 2);
    assert_eq!(bw.avatar_probe_at, Some(t3 + Duration::from_millis(200)));
    assert!(prepare_avatar_probe(&mut bw, t3 + Duration::from_millis(200)));

    let mut manual = test_client(4);
    assert!(apply_avatar_update(&mut manual, color(), t0));
    manual.avatar_rechecks_left = 0;
    manual.avatar_probe_at = None;
    schedule_manual_avatar_refresh(&mut manual, t3);
    assert_eq!(manual.avatar_rechecks_left, 1);
    assert!(prepare_avatar_probe(&mut manual, t3));
    record_avatar_probe_sent(&mut manual, Some(t3 + Duration::from_secs(2)));
    assert_eq!(manual.avatar_rechecks_left, 0);
}

#[test]
fn badge_timer_backs_off_only_when_away_for_over_ten_seconds() {
    assert_eq!(badge_timer_interval_ms(true, false, 30_000), 450);
    for (visible, iconic) in [(false, false), (true, true), (false, true)] {
        assert_eq!(badge_timer_interval_ms(visible, iconic, 0), 450);
        assert_eq!(badge_timer_interval_ms(visible, iconic, 10_000), 450);
        assert_eq!(badge_timer_interval_ms(visible, iconic, 10_001), 600);
    }
}

#[test]
fn preview_probe_policy_reacts_to_signatures_and_backs_off_when_stable() {
    use Kind::{Qq, WeChat};
    assert_eq!(next_preview_probe_delay_secs(WeChat, true, true, 6), 0);
    assert_eq!(next_preview_probe_delay_secs(Qq, true, false, 0), 0);
    assert_eq!(next_preview_probe_delay_secs(Qq, false, true, 0), 6);
    assert_eq!(next_preview_probe_delay_secs(Qq, false, false, 4), 2);
    assert_eq!(next_preview_probe_delay_secs(WeChat, false, true, 0), 60);
    assert_eq!(
        [0, 1, 2, 3, 255].map(|n| next_preview_probe_delay_secs(WeChat, false, false, n)),
        [2, 4, 8, 60, 60]
    );
}
