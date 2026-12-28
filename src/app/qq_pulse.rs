use super::*;

pub(super) const QQ_PULSE_TIMER: usize = 16;
const QQ_PULSE_RETRY_MS: u32 = 25;
const QQ_PULSE_MAX_RETRIES: u8 = 40;
pub(super) const QQ_CURTAIN_TIMER: usize = 17;
const QQ_CURTAIN_HOLD_MS: u32 = 140;
pub(super) const RAIL_REVEAL_TIMER: usize = 18;
pub(super) const RAIL_REVEAL_DELAY_MS: u32 = 190;
const QQ_REVEAL_PULSE_DEFER_MS: u64 = 260;

pub(super) fn should_defer_qq_pulse(
    primary_mouse_down: bool,
    resizing: bool,
    client_dragging: bool,
    modal_open: bool,
    reveal_animating: bool,
) -> bool {
    primary_mouse_down || resizing || client_dragging || modal_open || reveal_animating
}

pub(super) fn should_retry_qq_pulse(
    host_visible: bool,
    host_iconic: bool,
    host_foreground: bool,
    current_parked: bool,
    defer_input: bool,
    retries: u8,
    max_retries: u8,
) -> bool {
    if !host_visible || host_iconic || retries >= max_retries {
        return false;
    }
    !host_foreground || current_parked || defer_input
}

impl App {
    pub(super) unsafe fn schedule_qq_tsf_pulse(&mut self) {
        if self.in_qq_pulse {
            return;
        }
        let need = self.current().is_some_and(|c| {
            c.kind == Kind::Qq
                && c.embedded.is_some()
                && c.valid()
                && !c.hidden_by_close()
                && c.qq_tsf_dirty()
        });
        if need {
            self.qq_pulse_retries = 0;
            PostMessageW(self.host, QQ_TSF_PULSE, 0, 0);
        }
    }

    pub(super) unsafe fn is_host_reveal_animating(&self, window_ms: u64) -> bool {
        !ui::reduced_motion()
            && self
                .host_reveal_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(window_ms))
    }

    pub(super) unsafe fn mark_host_reveal(&mut self) {
        if !ui::reduced_motion() {
            self.host_reveal_at = Some(Instant::now());
            self.rail_overlay.hide();
            SetTimer(self.host, RAIL_REVEAL_TIMER, RAIL_REVEAL_DELAY_MS, None);
        }
    }

    pub(super) unsafe fn clear_host_reveal(&mut self) {
        self.host_reveal_at = None;
        KillTimer(self.host, RAIL_REVEAL_TIMER);
    }

    pub(super) unsafe fn clear_qq_curtain(&mut self) {
        KillTimer(self.host, QQ_CURTAIN_TIMER);
        self.qq_curtain = None;
    }

    pub(super) unsafe fn run_qq_tsf_pulse(&mut self) {
        KillTimer(self.host, QQ_PULSE_TIMER);
        if self.in_qq_pulse
            || IsWindowVisible(self.host) == 0
            || IsIconic(self.host) != 0
        {
            return;
        }
        let Some(i) = self.active_index() else {
            self.qq_pulse_retries = 0;
            return;
        };
        if !self.clients[i].qq_tsf_dirty() {
            self.qq_pulse_retries = 0;
            return;
        }
        let host_fg = GetForegroundWindow() == self.host;
        let parked = self.clients[i].parked();
        let defer = should_defer_qq_pulse(
            primary_mouse_down(),
            self.resizing,
            self.client_drag.is_some(),
            self.modal_open,
            self.is_host_reveal_animating(QQ_REVEAL_PULSE_DEFER_MS),
        );
        if !host_fg || parked || defer {
            if should_retry_qq_pulse(
                true,
                false,
                host_fg,
                parked,
                defer,
                self.qq_pulse_retries,
                QQ_PULSE_MAX_RETRIES,
            ) {
                self.qq_pulse_retries += 1;
                SetTimer(self.host, QQ_PULSE_TIMER, QQ_PULSE_RETRY_MS, None);
            }
            return;
        }
        self.clear_qq_curtain();
        self.in_qq_pulse = true;
        self.control_guard = Some(Instant::now());
        let (outcome, curtain) =
            self.clients[i].pulse_qq_top_level_activation(self.host, &mut self.taskbar_badge);
        self.in_qq_pulse = false;
        match outcome {
            client::QqPulseOutcome::Busy => {
                if self.qq_pulse_retries < QQ_PULSE_MAX_RETRIES {
                    self.qq_pulse_retries += 1;
                    SetTimer(self.host, QQ_PULSE_TIMER, QQ_PULSE_RETRY_MS, None);
                }
            }
            client::QqPulseOutcome::Pulsed => {
                self.qq_pulse_retries = 0;
                self.sync_rail_overlay();
                self.rail_overlay.raise_above_host();
                if let Some(c) = curtain {
                    let _ = windows_sys::Win32::Graphics::Dwm::DwmFlush();
                    c.demote_below_rail(self.rail_overlay.hwnd());
                    self.qq_curtain = Some(c);
                    SetTimer(self.host, QQ_CURTAIN_TIMER, QQ_CURTAIN_HOLD_MS, None);
                }
            }
            client::QqPulseOutcome::NotNeeded | client::QqPulseOutcome::Skipped => {
                self.qq_pulse_retries = 0;
            }
        }
    }
}
