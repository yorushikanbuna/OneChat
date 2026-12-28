use super::*;
use super::super::embed::{pack_screen_point, should_unpark_on_missing_gpu_child, GPU_MISSING_DEBOUNCE_MS};
use super::super::overlays::{
    should_focus_on_pane_click, take_matching_synth_click_at, SYNTH_CLICK, SYNTH_CLICK_TTL_MS,
};
use std::sync::Mutex;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

#[test]
fn unread_session_filtering_rules() {
    assert!(parse_unread_label("1条未读"));
    assert!(parse_unread_label("99+条未读"));
    assert!(parse_unread_label("2条新消息"));
    assert!(parse_unread_label("3 unread"));
    assert!(parse_unread_label("1 unread message"));
    assert!(!parse_unread_label("0条未读"));
    assert!(!parse_unread_label("[3条] 通知内容"));
    assert!(!parse_unread_label("明天开会未读"));

    assert_eq!(
        wechat_cell_status("工作群\n[4条] 收到\n11:22\n消息免打扰\n"),
        WeChatCellStatus::Muted
    );
    assert_eq!(
        wechat_cell_status("通知群\n2条未读\n11:22\n消息免打扰"),
        WeChatCellStatus::Muted
    );
    assert_eq!(
        wechat_cell_status("Alice\n2条未读\n你好\n11:23"),
        WeChatCellStatus::NormalUnread
    );
    // 服务号摘要带 [3条] 但无独立未读行，交由后续头像红数字角标判定，避免误切纯红点服务号。
    assert_eq!(
        wechat_cell_status("服务号\n[3条] 账单提醒\n00:03"),
        WeChatCellStatus::NormalRead
    );

    assert!(qq_item_is_normal_unread(true, false, true, false));
    assert!(qq_item_is_normal_unread(true, false, false, false));
    assert!(qq_item_is_normal_unread(false, false, true, false));
    assert!(!qq_item_is_normal_unread(false, true, true, false));
    assert!(!qq_item_is_normal_unread(false, false, true, true));
    assert!(!qq_item_is_normal_unread(false, false, false, false));

    assert!(class_has_token(
        "q-badge-sub q-badge-num q-badge__red",
        "q-badge__red"
    ));
    assert!(!class_has_token(
        "q-badge-sub q-badge-num q-badge__grey",
        "q-badge__red"
    ));
    assert!(class_has_token(
        "recent-contact-item recent-contact-item--selected",
        "recent-contact-item"
    ));

    assert!(is_wechat_chat_tab_name("微信"));
    assert!(is_wechat_chat_tab_name("微信 3"));
    assert!(is_wechat_chat_tab_name("微信(99+)"));
    assert!(is_wechat_chat_tab_name("聊天 1"));
    assert!(is_wechat_chat_tab_name("Chats (2)"));
    assert!(is_wechat_chat_tab_name("WeChat"));
    assert!(!is_wechat_chat_tab_name("通讯录"));
    assert!(!is_wechat_chat_tab_name("发现"));

    for (x, y) in [(589, 184), (3225, 674), (-1920, -40), (0, 0)] {
        let lp = pack_screen_point(x, y);
        assert_eq!((lp & 0xffff) as i16 as i32, x);
        assert_eq!(((lp >> 16) & 0xffff) as i16 as i32, y);
    }
}

#[test]
fn unread_preview_parsers() {
    assert_eq!(
        parse_wechat_cell_preview("工作群\n[4条] 收到\n11:22\n消息免打扰\n"),
        None
    );
    assert_eq!(
        parse_wechat_cell_preview("服务号\n[3条] 账单提醒\n00:03"),
        None
    );
    assert_eq!(
        parse_wechat_cell_preview("张三\n2条未读\n晚上一起吃饭吗\n11:23"),
        Some(UnreadPreview {
            sender: "张三".into(),
            snippet: "晚上一起吃饭吗".into(),
        })
    );
    let qq_parts: Vec<String> = [
        "励行测试仪",
        "1条未读",
        "11:27",
        "[",
        "有新文件",
        "]",
        "肖迪：",
        "不是这么问的",
        "14",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        format_qq_preview_parts(&qq_parts),
        Some(UnreadPreview {
            sender: "励行测试仪".into(),
            snippet: "[有新文件] 肖迪：不是这么问的".into(),
        })
    );
    let qq_dot: Vec<String> = ["张三", "昨天23:56", "好的", "99+"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        format_qq_preview_parts(&qq_dot),
        Some(UnreadPreview {
            sender: "张三".into(),
            snippet: "好的".into(),
        })
    );
    assert_eq!(
        UnreadPreview {
            sender: "张三".into(),
            snippet: "收到".into(),
        }
        .summary(),
        "张三：收到"
    );
    // 防止“周报发你了”“周杰伦”等正文被时间戳过滤误伤，同时仍过滤真实星期/日期前缀。
    assert!(!is_timestamp_like("周报发你了"));
    assert!(!is_timestamp_like("周杰伦"));
    assert!(is_timestamp_like("周三"));
    assert!(is_timestamp_like("周一 09:30"));
    assert!(is_timestamp_like("昨天 15:34"));
    assert_eq!(
        parse_wechat_cell_preview("李四\n1条未读\n周报发你了\n周三"),
        Some(UnreadPreview {
            sender: "李四".into(),
            snippet: "周报发你了".into(),
        })
    );
    let qq_zhou: Vec<String> = ["王五", "1条未读", "周一 09:30", "周杰伦", "1"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        format_qq_preview_parts(&qq_zhou),
        Some(UnreadPreview {
            sender: "王五".into(),
            snippet: "周杰伦".into(),
        })
    );
}

#[cfg(test)]
static CLICK_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn pane_focus_gpu_debounce_and_post_click_release_guards() {
    let _serial = CLICK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 焦点已在子窗、等于 child、模态打开或拖动期间均不抢焦；正常点击首次获焦仍放行。
    assert!(should_focus_on_pane_click(false, false, false, false));
    assert!(!should_focus_on_pane_click(false, false, true, false));
    assert!(!should_focus_on_pane_click(false, false, false, true));
    assert!(!should_focus_on_pane_click(true, false, false, false));
    assert!(!should_focus_on_pane_click(false, true, false, false));

    // GPU 子窗短暂消失防抖：连续 3 次或 >=1.5s 才允许解除 park。
    let t0 = Instant::now();
    let mut state = None;
    assert!(!should_unpark_on_missing_gpu_child(&mut state, t0));
    assert!(!should_unpark_on_missing_gpu_child(
        &mut state,
        t0 + Duration::from_millis(450)
    ));
    assert!(should_unpark_on_missing_gpu_child(
        &mut state,
        t0 + Duration::from_millis(900)
    ));
    let mut state2 = None;
    assert!(!should_unpark_on_missing_gpu_child(&mut state2, t0));
    assert!(should_unpark_on_missing_gpu_child(
        &mut state2,
        t0 + Duration::from_millis(GPU_MISSING_DEBOUNCE_MS)
    ));

    // post_client_click 投递 WM_LBUTTONUP 前五项复查及 DOWN 后配对释放决策。
    assert!(allow_post_click_release(true, true, true, true, true));
    assert!(!allow_post_click_release(false, true, true, true, true));
    assert!(!allow_post_click_release(true, false, true, true, true));
    assert!(!allow_post_click_release(true, true, false, true, true));
    assert!(!allow_post_click_release(true, true, true, false, true));
    assert!(!allow_post_click_release(true, true, true, true, false));
    assert_eq!(
        decide_post_click_cleanup(true, true, true, true, true),
        PostClickAction {
            cancel_mode: false,
            button_up: true,
            ok: true,
        }
    );
    assert_eq!(
        decide_post_click_cleanup(false, true, true, true, true),
        PostClickAction {
            cancel_mode: false,
            button_up: true,
            ok: false,
        }
    );
    for (visible, parent_ok, embedded_ok) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        assert_eq!(
            decide_post_click_cleanup(true, true, visible, parent_ok, embedded_ok),
            PostClickAction {
                cancel_mode: true,
                button_up: true,
                ok: false,
            }
        );
    }
    assert_eq!(
        decide_post_click_cleanup(false, false, false, false, false),
        PostClickAction {
            cancel_mode: false,
            button_up: false,
            ok: false,
        }
    );

    // 自发合成点击严格受 cancel_gen、80ms TTL、物理主键未按下与返回清理约束，不误吞真实用户点击。
    record_synth_click_at(100, 50, 80, 7, 1000);
    assert!(!take_matching_synth_click_at(200, 50, 80, 1010, 7, false));
    assert!(!take_matching_synth_click_at(100, 60, 80, 1010, 7, false));
    assert!(!take_matching_synth_click_at(100, 50, 80, 1010, 7, true));
    assert!(take_matching_synth_click_at(100, 51, 79, 1050, 7, false));
    assert!(!take_matching_synth_click_at(100, 51, 79, 1060, 7, false));
    record_synth_click_at(100, 50, 80, 7, 1000);
    assert!(!take_matching_synth_click_at(100, 50, 80, 1010, 8, false));
    record_synth_click_at(100, 50, 80, 7, 1000);
    assert!(!take_matching_synth_click_at(
        100,
        50,
        80,
        1000 + SYNTH_CLICK_TTL_MS + 1,
        7,
        false
    ));
    record_synth_click_at(100, 50, 80, 7, 1000);
    clear_synth_click(100, 50, 80, 8);
    assert!(take_matching_synth_click_at(100, 50, 80, 1010, 7, false));
    record_synth_click_at(100, 50, 80, 7, 1000);
    clear_synth_click(100, 50, 80, 7);
    assert!(!take_matching_synth_click_at(100, 50, 80, 1010, 7, false));
}

#[test]
fn post_client_click_pairs_button_up_on_normal_and_cancel_paths() {
    let _serial = CLICK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let host = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            240,
            240,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let pane = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            200,
            200,
            host,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let child = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            200,
            200,
            pane,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let mut rect = RECT::default();
        GetWindowRect(child, &mut rect);
        let br = windows::Win32::Foundation::RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let scope = ClickScope {
            host,
            pane,
            hwnd: child,
            pid: GetCurrentProcessId(),
        };
        let drain_msgs = |w: HWND| -> Vec<u32> {
            let mut out = Vec::new();
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, w, 0, 0, PM_REMOVE) != 0 {
                if matches!(
                    msg.message,
                    WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_CANCELMODE
                ) {
                    out.push(msg.message);
                }
            }
            out
        };

        // 1) 正常放行：MOVE -> DOWN -> UP，返回 true，且退出时清理 SYNTH_CLICK 槽位。
        let g1 = cancel_focus_unread();
        assert!(post_client_click(child, br, g1, scope));
        assert_eq!(drain_msgs(child), vec![WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert!(SYNTH_CLICK.lock().unwrap().is_none());

        // 2) DOWN 后 cancel_gen 失效：仍配对补发 UP 且返回 false，并清理 SYNTH_CLICK 槽位。
        let g2 = cancel_focus_unread();
        let canceller = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(5));
            cancel_focus_unread();
        });
        assert!(!post_client_click(child, br, g2, scope));
        canceller.join().unwrap();
        assert_eq!(drain_msgs(child), vec![WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert!(SYNTH_CLICK.lock().unwrap().is_none());

        // 3) 窗口销毁后：不发无效消息并返回 false。
        DestroyWindow(host);
        let g3 = cancel_focus_unread();
        assert!(!post_client_click(child, br, g3, scope));
    }
}
