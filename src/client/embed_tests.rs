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
fn qq_and_wecom_never_enter_embed_path() {
    for kind in [Kind::Qq, Kind::WeCom] {
        let mut c = crate::app::test_client(1);
        c.kind = kind;
        assert_eq!(unsafe { c.attach(null_mut()) }, Err("该应用使用原生顶层贴靠"));
        assert!(c.embedded.is_none());
    }
}
