use super::*;

impl App {
    pub(super) unsafe fn queue_modal(&mut self, modal: PendingModal) {
        if self.modal_open {
            return;
        }
        self.clear_qq_curtain();
        self.hover_card.hide();
        self.tray_popup.hide();
        self.pending_modal = Some(modal);
        PostMessageW(self.host, MODAL_TRIGGER, 0, 0);
    }

    fn manage_rows(&self) -> Vec<dialogs::ManageRow> {
        self.clients
            .iter()
            .map(|c| dialogs::ManageRow {
                id: c.id,
                kind: c.kind,
                name: c.name(),
                pid: c.pid,
                embedded: c.embedded.is_some(),
                failed: c.failed,
            })
            .collect()
    }

    fn manage_summary(&self) -> String {
        let attached = self.clients.iter().filter(|c| c.embedded.is_some()).count();
        let free = self.clients.len().saturating_sub(attached);
        format!("已接入 {attached} 个，独立运行 {free} 个")
    }
}

// 在释放 APP 可变借用后执行弹窗，彻底避免重入期间丢事件，并在弹窗返回后按稳定 ID 再次验证目标。
pub(super) unsafe fn run_pending_modal(host: HWND) {
    let extracted = APP.with(|cell| {
        let mut state = cell.try_borrow_mut().ok()?;
        let app = state.as_mut()?;
        if app.modal_open {
            return None;
        }
        let modal = app.pending_modal.take()?;
        app.clear_qq_curtain();
        app.modal_open = true;
        client::set_pane_modal_open(true);
        let keep_rail = matches!(
            modal,
            PendingModal::TrayMenu | PendingModal::AccountMenu(..) | PendingModal::RailMoreMenu(_)
        );
        app.keep_rail_during_modal = keep_rail;
        if !keep_rail {
            app.rail_overlay.hide();
        }
        let dark = app.dark;
        let theme = app.settings.theme;
        let unread_items = app.unread_items();
        let only_unread = app.only_unread;
        let settings_snap = app.settings_snap(None);
        if matches!(modal, PendingModal::AddDialog) {
            app.scan();
        }
        let manage_init = (app.manage_rows(), app.manage_summary(), app.qq_classic_count);
        let rename_init = match &modal {
            PendingModal::RenameAccount(cid) => app.index_of(*cid).map(|i| {
                let c = &app.clients[i];
                let tone = c.tone.unwrap_or_else(|| c.number.saturating_sub(1)) % ui::TONES.len();
                (
                    c.note.clone(),
                    c.name().to_owned(),
                    tone,
                    c.badge_mode,
                    c.account_avatar.is_some(),
                    c.avatar_path.clone(),
                )
            }),
            _ => None,
        };
        let extra = match &modal {
            PendingModal::AccountMenu(cid, _) => app.index_of(*cid).map(|i| {
                let c = &app.clients[i];
                let st = if c.embedded.is_some() {
                    "已接入"
                } else {
                    "独立窗口"
                };
                format!("{}\n{} · {st}\n{}", c.name(), c.kind.label(), c.embedded.is_some() as u8)
            }),
            _ => None,
        };
        Some((
            modal,
            dark,
            theme,
            unread_items,
            only_unread,
            settings_snap,
            manage_init,
            rename_init,
            extra,
        ))
    });
    let Some((
        modal,
        dark,
        theme,
        unread_items,
        only_unread,
        settings_snap,
        manage_init,
        rename_init,
        extra,
    )) = extracted
    else {
        return;
    };
    let mut followup: Option<PendingModal> = None;
    let mut do_exit = false;
    match modal {
        PendingModal::TrayMenu => {
            desktop::menu(host, theme, dark, &unread_items, None);
        }
        PendingModal::SettingsDialog => {
            let next = dialogs::show_settings(
                host,
                settings_snap,
                |dlg| ACTIVE_DLG.set(dlg),
                &mut |dlg, act| {
                    let mut status_msg = None;
                    match act {
                        dialogs::SettingsAction::Refresh => {}
                        dialogs::SettingsAction::SetTheme(id) => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.settings.theme = id;
                                        app.theme();
                                        app.save();
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::ToggleAutostart => {
                            let currently_on = desktop::autostart();
                            let cur_dark = APP.with(|c| {
                                c.try_borrow()
                                    .ok()
                                    .and_then(|s| s.as_ref().map(|a| a.dark))
                                    .unwrap_or(dark)
                            });
                            let ok = if !currently_on {
                                dialogs::show_confirm(
                                    dlg,
                                    cur_dark,
                                    "启用开机自动启动？",
                                    "将在当前用户登录项添加 OneChat。\n不会自动登录微信或 QQ 账号。",
                                    "启用",
                                    false,
                                )
                            } else {
                                true
                            };
                            if ok {
                                if let Err(e) = desktop::toggle_startup() {
                                    status_msg = Some(format!("启动项未更改：{e}"));
                                }
                            }
                        }
                        dialogs::SettingsAction::FixAutostart => {
                            status_msg = Some(match desktop::fix_autostart_issue() {
                                Ok(()) => "已修复开机启动项".to_owned(),
                                Err(e) => format!("无法修复开机启动项（{e}）"),
                            });
                        }
                        dialogs::SettingsAction::ToggleBossKey => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.settings.boss_key_enabled =
                                            !app.settings.boss_key_enabled;
                                        app.sync_boss_key();
                                        app.save();
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::ToggleAutoAttach => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        let next_val = !app.settings.auto_attach_enabled();
                                        app.settings.auto_attach_authorized = Some(next_val);
                                        app.save();
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::ToggleAutoCheckUpdate => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.settings.auto_check_update =
                                            !app.settings.auto_check_update;
                                        app.sync_update_timers(false);
                                        app.save();
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::ToggleHideClientTray => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.settings.hide_client_tray =
                                            !app.settings.hide_client_tray;
                                        app.native_tray.sync(
                                            &app.clients,
                                            app.settings.hide_client_tray,
                                            app.qq_classic_count,
                                        );
                                        app.save();
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::CheckUpdate => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.start_update_check(true);
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::StartUpdate => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.start_update_download();
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::CancelUpdate => {
                            APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.cancel_update_download();
                                    }
                                }
                            });
                        }
                        dialogs::SettingsAction::OpenReleasePage => {
                            let url = APP.with(|cell| {
                                cell.try_borrow()
                                    .ok()
                                    .and_then(|s| s.as_ref().map(|a| a.current_release_url()))
                                    .unwrap_or_else(|| updater::DEFAULT_RELEASE_PAGE.to_owned())
                            });
                            updater::open_release_page(dlg, &url);
                        }
                        _ => {}
                    }
                    APP.with(|cell| {
                        if let Ok(s) = cell.try_borrow() {
                            if let Some(app) = s.as_ref() {
                                return app.settings_snap(status_msg);
                            }
                        }
                        dialogs::SettingsSnap {
                            theme,
                            dark,
                            autostart: desktop::autostart(),
                            autostart_issue: desktop::check_autostart_issue(),
                            boss_key_enabled: true,
                            boss_key_conflict: false,
                            auto_attach: true,
                            auto_check_update: true,
                            hide_client_tray: true,
                            current_version: updater::CURRENT_VERSION.to_owned(),
                            update: updater::UpdateView::Idle,
                            status: status_msg,
                        }
                    })
                },
            );
            ACTIVE_DLG.set(null_mut());
            match next {
                Some(dialogs::SettingsAction::OpenManage) => {
                    followup = Some(PendingModal::ManageDialog);
                }
                Some(dialogs::SettingsAction::OpenShortcuts) => {
                    followup = Some(PendingModal::ShortcutsDialog);
                }
                Some(dialogs::SettingsAction::RequestExit) => {
                    let cur_dark = APP.with(|c| {
                        c.try_borrow()
                            .ok()
                            .and_then(|s| s.as_ref().map(|a| a.dark))
                            .unwrap_or(dark)
                    });
                    if dialogs::show_confirm(
                        host,
                        cur_dark,
                        "退出 OneChat？",
                        "已接入的窗口将恢复独立运行。\n微信和 QQ 会保持登录，不会被关闭。",
                        "退出",
                        true,
                    ) {
                        do_exit = true;
                    }
                }
                _ => {}
            }
        }
        PendingModal::ManageDialog => {
            let next = dialogs::show_manage(
                host,
                dark,
                manage_init.0,
                manage_init.1,
                manage_init.2,
                |dlg| ACTIVE_DLG.set(dlg),
                &mut |act| {
                    APP.with(|cell| {
                        let Ok(mut state) = cell.try_borrow_mut() else {
                            return (vec![], String::new(), 0);
                        };
                        let Some(app) = state.as_mut() else {
                            return (vec![], String::new(), 0);
                        };
                        let status = match act {
                            dialogs::ManageAction::Refresh => {
                                app.scan();
                                dialogs::manage_refresh_status(
                                    app.clients.len(),
                                    app.qq_classic_count,
                                )
                            }
                            dialogs::ManageAction::Attach(cid) => {
                                if app.index_of(cid).is_none() {
                                    "该窗口已关闭".to_owned()
                                } else if app.dock_by_id(cid) {
                                    app.manage_summary()
                                } else {
                                    "接入失败，请确认窗口响应后重试".to_owned()
                                }
                            }
                            dialogs::ManageAction::Detach(cid) => {
                                if app.index_of(cid).is_none() {
                                    "该窗口已关闭".to_owned()
                                } else if app.pop_by_id(cid) {
                                    app.manage_summary()
                                } else {
                                    "窗口未能弹出，请稍后重试".to_owned()
                                }
                            }
                            dialogs::ManageAction::Locate(cid) => {
                                if app.index_of(cid).is_none() {
                                    "该窗口已关闭".to_owned()
                                } else {
                                    app.locate_by_id(cid);
                                    "已将独立窗口置于前台".to_owned()
                                }
                            }
                            dialogs::ManageAction::AttachAll(ids) => {
                                let (ok, fail) = app.dock_ids(&ids);
                                if fail > 0 {
                                    format!("已接入 {ok} 个，{fail} 个需要重试")
                                } else {
                                    format!("已接入 {ok} 个窗口")
                                }
                            }
                            _ => app.manage_summary(),
                        };
                        (app.manage_rows(), status, app.qq_classic_count)
                    })
                },
            );
            ACTIVE_DLG.set(null_mut());
            match next {
                Some(dialogs::ManageAction::OpenAdd) => followup = Some(PendingModal::AddDialog),
                Some(dialogs::ManageAction::BackSettings) => {
                    followup = Some(PendingModal::SettingsDialog);
                }
                _ => {}
            }
        }
        PendingModal::AddDialog => {
            let candidates: Vec<dialogs::ManageRow> = manage_init
                .0
                .into_iter()
                .filter(|r| !r.embedded)
                .collect();
            dialogs::show_add(
                host,
                dark,
                candidates,
                manage_init.2,
                |dlg| ACTIVE_DLG.set(dlg),
                &mut |act| match act {
                    dialogs::AddAction::Launch(kind) => {
                        if let Err(e) = desktop::launch(host, kind) {
                            let (list, classic) = APP.with(|cell| {
                                if let Ok(mut s) = cell.try_borrow_mut() {
                                    if let Some(app) = s.as_mut() {
                                        app.show_toast(format!("无法启动{}：{e}", kind.label()));
                                        let list = app
                                            .manage_rows()
                                            .into_iter()
                                            .filter(|r| !r.embedded)
                                            .collect();
                                        return (list, app.qq_classic_count);
                                    }
                                }
                                (vec![], 0)
                            });
                            return (list, classic, false);
                        }
                        APP.with(|cell| {
                            if let Ok(mut s) = cell.try_borrow_mut() {
                                if let Some(app) = s.as_mut() {
                                    app.show_toast(format!("正在启动{}，登录后可接入", kind.label()));
                                }
                            }
                        });
                        (vec![], 0, true)
                    }
                    dialogs::AddAction::Refresh => APP.with(|cell| {
                        let Ok(mut s) = cell.try_borrow_mut() else {
                            return (vec![], 0, false);
                        };
                        let Some(app) = s.as_mut() else {
                            return (vec![], 0, false);
                        };
                        app.scan();
                        let list = app.manage_rows().into_iter().filter(|r| !r.embedded).collect();
                        (list, app.qq_classic_count, false)
                    }),
                    dialogs::AddAction::Locate(cid) => APP.with(|cell| {
                        let Ok(mut s) = cell.try_borrow_mut() else {
                            return (vec![], 0, false);
                        };
                        let Some(app) = s.as_mut() else {
                            return (vec![], 0, false);
                        };
                        app.locate_by_id(cid);
                        let list = app.manage_rows().into_iter().filter(|r| !r.embedded).collect();
                        (list, app.qq_classic_count, false)
                    }),
                    dialogs::AddAction::Attach(cid) => APP.with(|cell| {
                        let Ok(mut s) = cell.try_borrow_mut() else {
                            return (vec![], 0, false);
                        };
                        let Some(app) = s.as_mut() else {
                            return (vec![], 0, false);
                        };
                        let ok = app.dock_by_id(cid);
                        let list = app.manage_rows().into_iter().filter(|r| !r.embedded).collect();
                        (list, app.qq_classic_count, ok)
                    }),
                },
            );
            ACTIVE_DLG.set(null_mut());
        }
        PendingModal::ShortcutsDialog => {
            if dialogs::show_shortcuts(host, dark) {
                followup = Some(PendingModal::SettingsDialog);
            }
        }
        PendingModal::RenameAccount(cid) => {
            if let Some((current_note, display_name, tone, mode, has_account_avatar, avatar_path)) =
                rename_init
            {
                if let Some(res) = desktop::rename(
                    host,
                    &current_note,
                    &display_name,
                    tone,
                    mode,
                    has_account_avatar,
                    avatar_path.as_deref(),
                    dark,
                ) {
                    APP.with(|cell| {
                        if let Ok(mut state) = cell.try_borrow_mut() {
                            if let Some(app) = state.as_mut() {
                                if let Some(idx) = app.index_of(cid) {
                                    app.clients[idx].note = res.note.clone();
                                    app.clients[idx].tone = Some(res.tone);
                                    app.clients[idx].badge_mode = res.mode;
                                    app.clients[idx].avatar_path = res.avatar_path.clone();
                                    let prof = desktop::AccountProfile {
                                        tone: Some(res.tone),
                                        show_name: res.mode == desktop::BadgeMode::Initial,
                                        mode: Some(res.mode),
                                        avatar_path: res.avatar_path,
                                    };
                                    let c = &app.clients[idx];
                                    app.settings.set_note(c, &res.note);
                                    app.settings.set_profile(c, prof);
                                    app.settings.remember(&app.clients);
                                    app.save();
                                    if res.mode == desktop::BadgeMode::Account {
                                        schedule_manual_avatar_refresh(
                                            &mut app.clients[idx],
                                            Instant::now(),
                                        );
                                        app.probe_accounts();
                                    }
                                    app.refresh_list();
                                    app.layout();
                                    app.show_toast("账号备注与标识已保存");
                                }
                            }
                        }
                    });
                }
            }
        }
        PendingModal::AccountMenu(cid, anchor) => {
            if let Some(packed) = extra {
                let mut lines = packed.lines();
                let title = lines.next().unwrap_or("").to_owned();
                let subtitle = lines.next().unwrap_or("").to_owned();
                let attached = lines.next() == Some("1");
                let mut rows = vec![
                    ui::PopoverRow::Identity { title, subtitle },
                    ui::PopoverRow::Action {
                        id: 1,
                        label: "切换到此账号",
                        icon: ui::PopoverIcon::Switch,
                        checked: false,
                        toggle: None,
                        danger: false,
                    },
                    ui::PopoverRow::Action {
                        id: 2,
                        label: "修改备注与标识",
                        icon: ui::PopoverIcon::Edit,
                        checked: false,
                        toggle: None,
                        danger: false,
                    },
                ];
                if !only_unread {
                    rows.push(ui::PopoverRow::Action {
                        id: 3,
                        label: "移到首位",
                        icon: ui::PopoverIcon::Pin,
                        checked: false,
                        toggle: None,
                        danger: false,
                    });
                }
                if !attached {
                    rows.push(ui::PopoverRow::Action {
                        id: 4,
                        label: "定位窗口",
                        icon: ui::PopoverIcon::Locate,
                        checked: false,
                        toggle: None,
                        danger: false,
                    });
                }
                rows.push(ui::PopoverRow::Divider);
                rows.push(ui::PopoverRow::Action {
                    id: if attached { 5 } else { 6 },
                    label: if attached { "弹出窗口" } else { "接入窗口" },
                    icon: if attached {
                        ui::PopoverIcon::Detach
                    } else {
                        ui::PopoverIcon::Dock
                    },
                    checked: false,
                    toggle: None,
                    danger: false,
                });
                let choice = ui::show_popover_sized(host, dark, "账号菜单", rows, anchor, 188, true);
                if let Some(act) = choice {
                    APP.with(|cell| {
                        if let Ok(mut state) = cell.try_borrow_mut() {
                            if let Some(app) = state.as_mut() {
                                app.modal_open = false;
                                app.keep_rail_during_modal = false;
                                client::set_pane_modal_open(false);
                                match act {
                                    1 => {
                                        if let Some(idx) = app.index_of(cid) {
                                            app.select_account(idx);
                                        }
                                    }
                                    2 => app.queue_modal(PendingModal::RenameAccount(cid)),
                                    3 => {
                                        app.pin_first_by_id(cid);
                                        app.focus_current_client(false);
                                    }
                                    4 => app.locate_by_id(cid),
                                    5 => {
                                        app.pop_by_id(cid);
                                    }
                                    6 => {
                                        app.dock_by_id(cid);
                                    }
                                    _ => {}
                                }
                                app.sync_rail_overlay();
                            }
                        }
                    });
                    return;
                }
            }
        }
        PendingModal::RailMoreMenu(anchor) => {
            APP.with(|cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    if let Some(app) = state.as_mut() {
                        app.rail_overlay.set_more_open(true);
                    }
                }
            });
            let rows = vec![
                ui::PopoverRow::Action {
                    id: ui::FILTER_UNREAD,
                    label: if only_unread { "显示全部账号" } else { "只看未读" },
                    icon: ui::PopoverIcon::None,
                    checked: only_unread,
                    toggle: Some(only_unread),
                    danger: false,
                },
                ui::PopoverRow::Action {
                    id: ui::NEXT_UNREAD,
                    label: "下一个未读",
                    icon: ui::PopoverIcon::Switch,
                    checked: false,
                    toggle: None,
                    danger: false,
                },
                ui::PopoverRow::Divider,
                ui::PopoverRow::Action {
                    id: ui::LAUNCH,
                    label: "添加账号",
                    icon: ui::PopoverIcon::Dock,
                    checked: false,
                    toggle: None,
                    danger: false,
                },
                ui::PopoverRow::Action {
                    id: ui::MANAGE_WINDOWS,
                    label: "窗口管理",
                    icon: ui::PopoverIcon::Restore,
                    checked: false,
                    toggle: None,
                    danger: false,
                },
                ui::PopoverRow::Action {
                    id: ui::MENU,
                    label: "设置",
                    icon: ui::PopoverIcon::Edit,
                    checked: false,
                    toggle: None,
                    danger: false,
                },
            ];
            let choice = ui::show_popover_sized(host, dark, "更多操作", rows, Some(anchor), 184, true);
            APP.with(|cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    if let Some(app) = state.as_mut() {
                        app.rail_overlay.set_more_open(false);
                    }
                }
            });
            if let Some(act) = choice {
                APP.with(|cell| {
                    if let Ok(mut state) = cell.try_borrow_mut() {
                        if let Some(app) = state.as_mut() {
                            app.modal_open = false;
                            app.keep_rail_during_modal = false;
                            client::set_pane_modal_open(false);
                            app.command(act, 0);
                            app.sync_rail_overlay();
                        }
                    }
                });
                return;
            }
        }
    }
    APP.with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            if let Some(app) = state.as_mut() {
                app.modal_open = false;
                app.keep_rail_during_modal = false;
                client::set_pane_modal_open(false);
                app.sync_rail_overlay();
                if app.pending_apply.is_some() {
                    app.apply_staged_update();
                } else if do_exit {
                    app.command(desktop::EXIT, 0);
                } else if let Some(next_modal) = followup {
                    app.queue_modal(next_modal);
                } else if GetActiveWindow() == host || GetFocus() == host {
                    app.focus_current_client(true);
                    app.schedule_qq_tsf_pulse();
                }
            }
        }
    });
}
