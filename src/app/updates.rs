use super::*;

pub(super) const UPDATE_DELAY_TIMER: usize = 13;
pub(super) const UPDATE_PERIOD_TIMER: usize = 14;

const UPDATE_DELAY_MS: u32 = 30_000;
const UPDATE_PERIOD_MS: u32 = 6 * 60 * 60 * 1000;

impl App {
    pub(super) fn has_available_update(&self) -> bool {
        match &self.update_state {
            UpdateState::Available(_)
            | UpdateState::Downloading { .. }
            | UpdateState::Applying(_) => true,
            UpdateState::Checking { had_available, .. } => *had_available,
            UpdateState::Error { retry_info, .. } => retry_info.is_some(),
            UpdateState::Idle | UpdateState::UpToDate => false,
        }
    }

    fn update_view(&self) -> updater::UpdateView {
        match &self.update_state {
            UpdateState::Idle => updater::UpdateView::Idle,
            UpdateState::Checking { manual: true, .. } => updater::UpdateView::Checking,
            UpdateState::Checking { manual: false, .. } => {
                if let Some(info) = &self.last_available {
                    updater::UpdateView::Available {
                        version: info.version.clone(),
                        html_url: info.html_url.clone(),
                    }
                } else {
                    updater::UpdateView::Idle
                }
            }
            UpdateState::UpToDate => updater::UpdateView::UpToDate,
            UpdateState::Available(info) => updater::UpdateView::Available {
                version: info.version.clone(),
                html_url: info.html_url.clone(),
            },
            UpdateState::Downloading {
                info,
                downloaded,
                total,
            } => updater::UpdateView::Downloading {
                version: info.version.clone(),
                downloaded: *downloaded,
                total: *total,
            },
            UpdateState::Applying(info) => updater::UpdateView::Applying {
                version: info.version.clone(),
            },
            UpdateState::Error {
                message,
                release_url,
                retry_info,
            } => updater::UpdateView::Error {
                message: message.clone(),
                release_url: release_url.clone(),
                can_retry_download: retry_info.is_some(),
            },
        }
    }

    pub(super) unsafe fn settings_snap(&self, status: Option<String>) -> dialogs::SettingsSnap {
        dialogs::SettingsSnap {
            theme: self.settings.theme,
            dark: self.dark,
            autostart: desktop::autostart(),
            autostart_issue: desktop::check_autostart_issue(),
            boss_key_enabled: self.settings.boss_key_enabled,
            boss_key_conflict: self.boss_key_conflict,
            auto_attach: self.settings.auto_attach_enabled(),
            auto_check_update: self.settings.auto_check_update,
            hide_client_tray: self.settings.hide_client_tray,
            current_version: updater::CURRENT_VERSION.to_owned(),
            update: self.update_view(),
            status,
        }
    }

    pub(crate) unsafe fn sync_update_timers(&self, initial: bool) {
        if self.settings.auto_check_update {
            if initial {
                SetTimer(self.host, UPDATE_DELAY_TIMER, UPDATE_DELAY_MS, None);
            }
            SetTimer(self.host, UPDATE_PERIOD_TIMER, UPDATE_PERIOD_MS, None);
        } else {
            KillTimer(self.host, UPDATE_DELAY_TIMER);
            KillTimer(self.host, UPDATE_PERIOD_TIMER);
        }
    }

    pub(super) unsafe fn start_update_check(&mut self, manual: bool) {
        if self.updating
            || matches!(
                self.update_state,
                UpdateState::Checking { .. }
                    | UpdateState::Downloading { .. }
                    | UpdateState::Applying(_)
            )
        {
            return;
        }
        let had_available = self.last_available.is_some();
        self.update_state = UpdateState::Checking {
            manual,
            had_available,
        };
        updater::spawn_check(
            self.host,
            self.update_tx.clone(),
            updater::DEFAULT_RELEASE_PAGE.to_owned(),
            self.update_etag.clone(),
            manual,
        );
        if manual {
            self.redraw_host();
        }
    }

    pub(super) unsafe fn start_update_download(&mut self) {
        if self.updating
            || matches!(
                self.update_state,
                UpdateState::Downloading { .. } | UpdateState::Applying(_)
            )
        {
            return;
        }
        let target = match &self.update_state {
            UpdateState::Available(info) => Some(info.clone()),
            UpdateState::Error {
                retry_info: Some(info),
                ..
            } => Some(info.clone()),
            _ => self.last_available.clone(),
        };
        let Some(info) = target else {
            return;
        };
        let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        else {
            self.update_state = UpdateState::Error {
                message: "无法定位当前程序目录".into(),
                release_url: info.html_url,
                retry_info: None,
            };
            return;
        };
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.download_cancel = Some(cancel.clone());
        self.update_state = UpdateState::Downloading {
            total: info.asset_size,
            downloaded: 0,
            info: info.clone(),
        };
        updater::spawn_download(self.host, self.update_tx.clone(), info, exe_dir, cancel);
        self.redraw_host();
    }

    pub(super) fn cancel_update_download(&mut self) {
        if let Some(flag) = &self.download_cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn current_release_url(&self) -> String {
        match &self.update_state {
            UpdateState::Available(info)
            | UpdateState::Downloading { info, .. }
            | UpdateState::Applying(info) => info.html_url.clone(),
            UpdateState::Error { release_url, .. } => release_url.clone(),
            _ => self
                .last_available
                .as_ref()
                .map_or_else(|| updater::DEFAULT_RELEASE_PAGE.to_owned(), |i| i.html_url.clone()),
        }
    }

    pub(super) unsafe fn handle_update_events(&mut self) {
        let mut changed = false;
        while let Ok(ev) = self.update_rx.try_recv() {
            changed = true;
            match ev {
                updater::WorkerEvent::CheckDone { manual, result } => match result {
                    Ok(updater::CheckOutcome::UpdateAvailable { info, etag }) => {
                        if etag.is_some() {
                            self.update_etag = etag;
                        }
                        self.last_available = Some(info.clone());
                        self.update_state = UpdateState::Available(info);
                    }
                    Ok(updater::CheckOutcome::UpToDate { etag, .. }) => {
                        if etag.is_some() {
                            self.update_etag = etag;
                        }
                        self.last_available = None;
                        self.update_state = if manual {
                            UpdateState::UpToDate
                        } else {
                            UpdateState::Idle
                        };
                    }
                    Ok(updater::CheckOutcome::NotModified) => {
                        self.update_state = if let Some(info) = self.last_available.clone() {
                            UpdateState::Available(info)
                        } else if manual {
                            UpdateState::UpToDate
                        } else {
                            UpdateState::Idle
                        };
                    }
                    Err(e) => {
                        if manual {
                            self.update_state = UpdateState::Error {
                                message: e.to_string(),
                                release_url: updater::DEFAULT_RELEASE_PAGE.to_owned(),
                                retry_info: None,
                            };
                        } else {
                            // 定时静默检查失败时静默忽略，保留先前已知状态。
                            self.update_state = if let Some(info) = self.last_available.clone() {
                                UpdateState::Available(info)
                            } else {
                                UpdateState::Idle
                            };
                        }
                    }
                },
                updater::WorkerEvent::DownloadProgress { downloaded, total } => {
                    if let UpdateState::Downloading {
                        downloaded: d,
                        total: t,
                        ..
                    } = &mut self.update_state
                    {
                        *d = downloaded;
                        if total > 0 {
                            *t = total;
                        }
                    }
                }
                updater::WorkerEvent::DownloadDone { info, result } => {
                    self.download_cancel = None;
                    match result {
                        Ok(staged_path) => {
                            if !self.updating {
                                self.update_state = UpdateState::Applying(info.clone());
                                self.pending_apply = Some((info, staged_path));
                            }
                        }
                        Err(updater::UpdateError::Cancelled) => {
                            self.update_state = UpdateState::Available(info);
                        }
                        Err(e) => {
                            let retry_info = (!matches!(e, updater::UpdateError::ReadOnlyDir(_)))
                                .then_some(info.clone());
                            self.update_state = UpdateState::Error {
                                message: e.to_string(),
                                release_url: info.html_url,
                                retry_info,
                            };
                        }
                    }
                }
            }
        }
        if !changed {
            return;
        }
        self.redraw_host();
        let dlg = ACTIVE_DLG.get();
        if !dlg.is_null() && IsWindow(dlg) != 0 {
            PostMessageW(dlg, ui::DIALOG_REFRESH, 0, 0);
        }
        if self.pending_apply.is_some() && !self.modal_open {
            self.apply_staged_update();
        }
    }

    pub(super) unsafe fn apply_staged_update(&mut self) {
        if self.updating {
            return;
        }
        let Some((info, staged_path)) = self.pending_apply.take() else {
            return;
        };
        let Ok(current_exe) = std::env::current_exe() else {
            self.update_state = UpdateState::Error {
                message: "无法获取当前程序路径".into(),
                release_url: info.html_url,
                retry_info: None,
            };
            self.redraw_host();
            return;
        };
        self.updating = true;
        let reattach: Vec<updater::ReattachTarget> = self
            .clients
            .iter()
            .filter(|c| c.embedded.is_some() && c.valid())
            .map(|c| updater::ReattachTarget {
                hwnd: c.hwnd as usize,
                pid: c.pid,
                start_time: c.start_time,
            })
            .collect();
        self.save_window_rect();
        self.settings.remember(&self.clients);
        let _ = self.settings.save();
        if !self.release() {
            self.updating = false;
            self.update_state = UpdateState::Error {
                message: "有已嵌入窗口未能恢复，已取消原地更新。".into(),
                release_url: info.html_url.clone(),
                retry_info: Some(info),
            };
            self.redraw_host();
            return;
        }
        let old_exe = match updater::replace_exe_files(&current_exe, &staged_path) {
            Ok(old) => old,
            Err(e) => {
                self.updating = false;
                self.update_state = UpdateState::Error {
                    message: e.to_string(),
                    release_url: info.html_url.clone(),
                    retry_info: Some(info),
                };
                self.redraw_host();
                self.show_toast(e.to_string());
                return;
            }
        };
        let old_pid = windows_sys::Win32::System::Threading::GetCurrentProcessId();
        if let Err(e) = updater::launch_updated_exe(&current_exe, old_pid, &reattach) {
            updater::rollback_exe_files(&current_exe, &staged_path, &old_exe);
            self.updating = false;
            self.update_state = UpdateState::Error {
                message: e.to_string(),
                release_url: info.html_url.clone(),
                retry_info: Some(info),
            };
            self.redraw_host();
            self.show_toast(e.to_string());
            return;
        }
        let host = self.host;
        KillTimer(host, UPDATE_DELAY_TIMER);
        KillTimer(host, UPDATE_PERIOD_TIMER);
        DeregisterShellHookWindow(host);
        self.pulse.sync(host, false);
        self.taskbar_badge.sync(host, 0);
        self.tray_popup.hide();
        if self.tray {
            desktop::tray(host, NIM_DELETE, &[], self.pulse.icon(), false);
        }
        DestroyWindow(host);
    }
}
