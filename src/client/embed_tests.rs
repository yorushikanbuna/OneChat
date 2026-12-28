use super::*;

#[test]
fn restore_placement_reveals_minimized_only_when_requested() {
    let make = |cmd: SHOW_WINDOW_CMD, flags: u32| WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags,
        showCmd: cmd as u32,
        ..Default::default()
    };
    for cmd in [
        SW_SHOWMINIMIZED,
        SW_MINIMIZE,
        SW_SHOWMINNOACTIVE,
        SW_FORCEMINIMIZE,
        SW_HIDE,
    ] {
        // 退出释放（reveal = false）保留原始最小化/隐藏态
        assert_eq!(restore_placement(make(cmd, 0), false).showCmd, cmd as u32);
        // 主动弹出（reveal = true）普通最小化还原为 SW_SHOWNORMAL
        assert_eq!(
            restore_placement(make(cmd, 0), true).showCmd,
            SW_SHOWNORMAL as u32
        );
        // 带 WPF_RESTORETOMAXIMIZED 还原为 SW_SHOWMAXIMIZED
        assert_eq!(
            restore_placement(make(cmd, WPF_RESTORETOMAXIMIZED), true).showCmd,
            SW_SHOWMAXIMIZED as u32
        );
    }
    // 正常态与最大化态保持不变
    assert_eq!(
        restore_placement(make(SW_SHOWNORMAL, 0), true).showCmd,
        SW_SHOWNORMAL as u32
    );
    assert_eq!(
        restore_placement(make(SW_SHOWMAXIMIZED, 0), true).showCmd,
        SW_SHOWMAXIMIZED as u32
    );
}

#[test]
fn step_post_attach_sync_transitions() {
    let t0 = Instant::now();

    // 1) None 状态直通
    assert_eq!(
        step_post_attach_sync(PostAttachSync::None, 1490, 949, 1490, 949, t0),
        (PostAttachSync::None, PostAttachStep::Normal)
    );

    // 2) Pending 且宽高不同 -> 直接置 None 走常规贴合
    assert_eq!(
        step_post_attach_sync(PostAttachSync::Pending, 860, 620, 1490, 949, t0),
        (PostAttachSync::None, PostAttachStep::Normal)
    );
    assert_eq!(
        step_post_attach_sync(PostAttachSync::Pending, 1490, 948, 1490, 949, t0),
        (PostAttachSync::None, PostAttachStep::Normal)
    );

    // 3) Pending 且同尺寸 -> 进入 Nudging 并减 1px 宽
    let (nudging, step) =
        step_post_attach_sync(PostAttachSync::Pending, 1490, 949, 1490, 949, t0);
    assert_eq!(
        nudging,
        PostAttachSync::Nudging {
            nudge_w: 1489,
            target_w: 1490,
            target_h: 949,
            started_at: t0,
        }
    );
    assert_eq!(
        step,
        PostAttachStep::StartNudge {
            nudge_w: 1489,
            target_h: 949,
        }
    );
    // 宽度边界保底 >= 1
    assert_eq!(
        step_post_attach_sync(PostAttachSync::Pending, 1, 100, 1, 100, t0).1,
        PostAttachStep::StartNudge {
            nudge_w: 1,
            target_h: 100,
        }
    );

    // 4) 超时窗内未观测到 nudge_w -> WaitNudge 不抢跑恢复
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1490,
            949,
            1490,
            949,
            t0 + Duration::from_millis(5)
        ),
        (nudging, PostAttachStep::WaitNudge)
    );
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1490,
            949,
            1490,
            949,
            t0 + Duration::from_millis(POST_ATTACH_NUDGE_TIMEOUT_MS - 1)
        ),
        (nudging, PostAttachStep::WaitNudge)
    );

    // 5) 观测到 cur_w == nudge_w -> 立刻置 None 并恢复 target_w
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1489,
            949,
            1490,
            949,
            t0 + Duration::from_millis(12)
        ),
        (
            PostAttachSync::None,
            PostAttachStep::RestoreTarget {
                target_w: 1490,
                target_h: 949,
            }
        )
    );

    // 6) 达到 350ms 超时未观测到 nudge_w -> 兜底置 None 并恢复 target_w
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1490,
            949,
            1490,
            949,
            t0 + Duration::from_millis(POST_ATTACH_NUDGE_TIMEOUT_MS)
        ),
        (
            PostAttachSync::None,
            PostAttachStep::RestoreTarget {
                target_w: 1490,
                target_h: 949,
            }
        )
    );

    // 7) 目标尺寸变更（宽或高变化） -> 取消 nudge，置 None 走常规贴合
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1489,
            949,
            1500,
            949,
            t0 + Duration::from_millis(20)
        ),
        (PostAttachSync::None, PostAttachStep::Normal)
    );
    assert_eq!(
        step_post_attach_sync(
            nudging,
            1489,
            949,
            1490,
            960,
            t0 + Duration::from_millis(20)
        ),
        (PostAttachSync::None, PostAttachStep::Normal)
    );
}

#[test]
fn qq_deactivate_preserves_existing_tsf_dirty_state() {
    let mut c = crate::app::test_client(1);
    c.kind = Kind::Qq;
    c.embedded = Some(Embedded {
        pane: null_mut(),
        surface: null_mut(),
        overlay: null_mut(),
        edge_overlay: null_mut(),
        parked: false,
        hidden_by_close: false,
        last_badge_sample: None,
        gpu_child_missing_since: None,
        attached_at: 0,
        orig_parent: null_mut(),
        was_visible: true,
        placement: WINDOWPLACEMENT::default(),
        style: 0,
        exstyle: 0,
        last_screen_pos: Cell::new(None),
        post_attach_sync: Cell::new(PostAttachSync::None),
        qq_tsf_dirty: Cell::new(false),
        qq_has_been_selected: Cell::new(false),
    });
    unsafe {
        c.deactivate();
    }
    assert!(!c.qq_tsf_dirty());
    c.embedded.as_ref().unwrap().qq_tsf_dirty.set(true);
    unsafe {
        c.deactivate();
    }
    assert!(c.qq_tsf_dirty());
}

#[test]
fn wecom_native_window_never_enters_embed_path() {
    let mut c = crate::app::test_client(1);
    c.kind = Kind::WeCom;
    assert_eq!(unsafe { c.attach(null_mut()) }, Err("请从页签打开企业微信原生窗口"));
    assert!(c.embedded.is_none());
}
