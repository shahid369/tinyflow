use crate::config::StopOn;
use crate::hotkey::HotkeyCommand;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct ChordConfig {
    pub vk_a: u32,
    pub vk_b: u32,
    pub vk_cancel: u32,
    pub chord_window: Duration,
    pub typing_cooldown: Duration,
    pub stop_on: StopOn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInput {
    pub vk: u32,
    pub is_down: bool,
    pub has_modifier: bool,
    pub now: Instant,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct KeyOutcome {
    /// True = suppress this event (do not forward to active window).
    pub suppress: bool,
    /// Buffered key events to re-inject immediately (with sentinel dwExtraInfo).
    pub reinject: Vec<(u32, bool)>,
    /// Optional recording command emitted by this transition.
    pub command: Option<HotkeyCommand>,
    /// Deadline after which `on_tick` must be called if still pending.
    pub next_deadline: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    PendingFirst { vk: u32, started_at: Instant },
    Recording { a_down: bool, b_down: bool },
}

/// Pure, Win32-free state machine implementing simultaneous two-key hold-to-talk chord detection.
pub struct ChordFsm {
    cfg: ChordConfig,
    state: State,
    paused: bool,
    swallow_a_up: bool,
    swallow_b_up: bool,
    last_other_key_at: Option<Instant>,
}

impl ChordFsm {
    pub fn new(cfg: ChordConfig) -> Self {
        Self {
            cfg,
            state: State::Idle,
            paused: false,
            swallow_a_up: false,
            swallow_b_up: false,
            last_other_key_at: None,
        }
    }

    pub fn set_paused(&mut self, paused: bool) -> KeyOutcome {
        self.paused = paused;
        let mut out = KeyOutcome::default();
        if paused {
            match self.state {
                State::PendingFirst { vk, .. } => {
                    out.reinject.push((vk, true));
                    self.state = State::Idle;
                }
                State::Recording { .. } => {
                    self.state = State::Idle;
                    out.command = Some(HotkeyCommand::CancelRecording);
                }
                State::Idle => {}
            }
            self.swallow_a_up = false;
            self.swallow_b_up = false;
        }
        out
    }

    #[cfg(test)]
    pub fn is_recording(&self) -> bool {
        matches!(self.state, State::Recording { .. })
    }

    pub fn pending_deadline(&self) -> Option<Instant> {
        match self.state {
            State::PendingFirst { started_at, .. } => Some(started_at + self.cfg.chord_window),
            _ => None,
        }
    }

    fn is_chord_key(&self, vk: u32) -> bool {
        vk == self.cfg.vk_a || vk == self.cfg.vk_b
    }

    fn in_typing_cooldown(&self, now: Instant) -> bool {
        if self.cfg.typing_cooldown.is_zero() {
            return false;
        }
        self.last_other_key_at
            .is_some_and(|t| now.saturating_duration_since(t) < self.cfg.typing_cooldown)
    }

    pub fn on_key(&mut self, ev: KeyInput) -> KeyOutcome {
        if self.paused {
            return KeyOutcome::default();
        }

        // First: absorb trailing KeyUps left over from a just-ended chord so they don't leak stray characters.
        if !ev.is_down && !matches!(self.state, State::Recording { .. }) {
            if ev.vk == self.cfg.vk_a && self.swallow_a_up {
                self.swallow_a_up = false;
                return KeyOutcome {
                    suppress: true,
                    next_deadline: self.pending_deadline(),
                    ..Default::default()
                };
            }
            if ev.vk == self.cfg.vk_b && self.swallow_b_up {
                self.swallow_b_up = false;
                return KeyOutcome {
                    suppress: true,
                    next_deadline: self.pending_deadline(),
                    ..Default::default()
                };
            }
        }

        match self.state {
            State::Idle => {
                if ev.is_down
                    && self.is_chord_key(ev.vk)
                    && !ev.has_modifier
                    && !self.in_typing_cooldown(ev.now)
                {
                    let started_at = ev.now;
                    self.state = State::PendingFirst {
                        vk: ev.vk,
                        started_at,
                    };
                    return KeyOutcome {
                        suppress: true,
                        next_deadline: Some(started_at + self.cfg.chord_window),
                        ..Default::default()
                    };
                }

                if ev.is_down && !self.is_chord_key(ev.vk) {
                    self.last_other_key_at = Some(ev.now);
                }
                KeyOutcome::default()
            }

            State::PendingFirst {
                vk: first_vk,
                started_at,
            } => {
                let partner_vk = if first_vk == self.cfg.vk_a {
                    self.cfg.vk_b
                } else {
                    self.cfg.vk_a
                };

                // Repeat of the same pending key while waiting: keep suppressing until timer resolves.
                if ev.is_down && ev.vk == first_vk && !ev.has_modifier {
                    if ev.now.saturating_duration_since(started_at) >= self.cfg.chord_window {
                        self.state = State::Idle;
                        return KeyOutcome {
                            reinject: vec![(first_vk, true)],
                            ..Default::default()
                        };
                    }
                    return KeyOutcome {
                        suppress: true,
                        next_deadline: Some(started_at + self.cfg.chord_window),
                        ..Default::default()
                    };
                }

                // Partner key arrived inside window -> chord activated!
                if ev.is_down && ev.vk == partner_vk && !ev.has_modifier {
                    if ev.now.saturating_duration_since(started_at) <= self.cfg.chord_window {
                        self.state = State::Recording {
                            a_down: true,
                            b_down: true,
                        };
                        return KeyOutcome {
                            suppress: true,
                            command: Some(HotkeyCommand::StartRecording),
                            ..Default::default()
                        };
                    }
                    // Window already elapsed; flush first key and pass partner normally.
                    self.state = State::Idle;
                    return KeyOutcome {
                        reinject: vec![(first_vk, true)],
                        ..Default::default()
                    };
                }

                // First key released before partner arrived -> normal single tap!
                if !ev.is_down && ev.vk == first_vk {
                    self.state = State::Idle;
                    return KeyOutcome {
                        suppress: true,
                        reinject: vec![(first_vk, true), (first_vk, false)],
                        ..Default::default()
                    };
                }

                // Any other key (or modifier-held chord key) arrived -> flush first key & pass through!
                if ev.is_down && !self.is_chord_key(ev.vk) {
                    self.last_other_key_at = Some(ev.now);
                }
                self.state = State::Idle;
                KeyOutcome {
                    reinject: vec![(first_vk, true)],
                    ..Default::default()
                }
            }

            State::Recording { a_down, b_down } => {
                // Cancel key aborts recording without pasting.
                if ev.is_down && ev.vk == self.cfg.vk_cancel {
                    self.swallow_a_up = a_down;
                    self.swallow_b_up = b_down;
                    self.state = State::Idle;
                    return KeyOutcome {
                        suppress: true,
                        command: Some(HotkeyCommand::CancelRecording),
                        ..Default::default()
                    };
                }

                // Suppress auto-repeat of chord keys during recording.
                if ev.is_down && self.is_chord_key(ev.vk) {
                    let (a_down, b_down) = if ev.vk == self.cfg.vk_a {
                        (true, b_down)
                    } else {
                        (a_down, true)
                    };
                    self.state = State::Recording { a_down, b_down };
                    return KeyOutcome {
                        suppress: true,
                        ..Default::default()
                    };
                }

                // Release of either chord key.
                if !ev.is_down && self.is_chord_key(ev.vk) {
                    let (new_a, new_b) = if ev.vk == self.cfg.vk_a {
                        (false, b_down)
                    } else {
                        (a_down, false)
                    };
                    let should_stop = match self.cfg.stop_on {
                        StopOn::AnyKeyUp => true,
                        StopOn::BothKeysUp => !new_a && !new_b,
                    };
                    if should_stop {
                        self.swallow_a_up = new_a;
                        self.swallow_b_up = new_b;
                        self.state = State::Idle;
                        return KeyOutcome {
                            suppress: true,
                            command: Some(HotkeyCommand::StopRecording),
                            ..Default::default()
                        };
                    }
                    self.state = State::Recording {
                        a_down: new_a,
                        b_down: new_b,
                    };
                    return KeyOutcome {
                        suppress: true,
                        ..Default::default()
                    };
                }

                // Ignore unrelated keys during hold-to-talk (let them pass or avoid chaos).
                KeyOutcome::default()
            }
        }
    }

    pub fn on_tick(&mut self, now: Instant) -> KeyOutcome {
        if let State::PendingFirst { vk, started_at } = self.state {
            if now.saturating_duration_since(started_at) >= self.cfg.chord_window {
                self.state = State::Idle;
                return KeyOutcome {
                    reinject: vec![(vk, true)],
                    ..Default::default()
                };
            }
            return KeyOutcome {
                next_deadline: Some(started_at + self.cfg.chord_window),
                ..Default::default()
            };
        }
        KeyOutcome::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: u32 = b'D' as u32;
    const F: u32 = b'F' as u32;
    const A: u32 = b'A' as u32;
    const ESC: u32 = 0x1B;

    fn cfg(stop_on: StopOn, cooldown_ms: u64) -> ChordConfig {
        ChordConfig {
            vk_a: D,
            vk_b: F,
            vk_cancel: ESC,
            chord_window: Duration::from_millis(50),
            typing_cooldown: Duration::from_millis(cooldown_ms),
            stop_on,
        }
    }

    fn key(vk: u32, is_down: bool, ms: u64, t0: Instant) -> KeyInput {
        KeyInput {
            vk,
            is_down,
            has_modifier: false,
            now: t0 + Duration::from_millis(ms),
        }
    }

    #[test]
    fn chord_d_then_f_starts_and_stops_and_swallows_trailing_up() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::AnyKeyUp, 0));

        let r1 = fsm.on_key(key(D, true, 0, t0));
        assert!(r1.suppress && r1.command.is_none());

        let r2 = fsm.on_key(key(F, true, 25, t0));
        assert!(r2.suppress);
        assert_eq!(r2.command, Some(HotkeyCommand::StartRecording));

        // Auto-repeat suppressed
        let rep = fsm.on_key(key(D, true, 300, t0));
        assert!(rep.suppress && rep.command.is_none());

        // Release D stops recording
        let r3 = fsm.on_key(key(D, false, 900, t0));
        assert!(r3.suppress);
        assert_eq!(r3.command, Some(HotkeyCommand::StopRecording));

        // Trailing F release is swallowed silently
        let r4 = fsm.on_key(key(F, false, 920, t0));
        assert!(r4.suppress && r4.reinject.is_empty() && r4.command.is_none());

        // Subsequent normal F key works cleanly
        let r5 = fsm.on_key(key(F, true, 1200, t0));
        assert!(r5.suppress);
        let r6 = fsm.on_key(key(F, false, 1220, t0));
        assert_eq!(r6.reinject, vec![(F, true), (F, false)]);
    }

    #[test]
    fn chord_f_then_d_reversed_works() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::AnyKeyUp, 0));

        fsm.on_key(key(F, true, 0, t0));
        let r2 = fsm.on_key(key(D, true, 40, t0));
        assert_eq!(r2.command, Some(HotkeyCommand::StartRecording));
    }

    #[test]
    fn slow_df_typing_flushes_d_and_passes_f() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::AnyKeyUp, 0));

        let r1 = fsm.on_key(key(D, true, 0, t0));
        assert!(r1.suppress);

        let tick = fsm.on_tick(t0 + Duration::from_millis(55));
        assert_eq!(tick.reinject, vec![(D, true)]);
        assert!(!fsm.is_recording());

        let r2 = fsm.on_key(key(F, true, 70, t0));
        assert!(r2.command.is_none());
    }

    #[test]
    fn fast_d_then_other_key_flushes_d_immediately() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::AnyKeyUp, 0));

        fsm.on_key(key(D, true, 0, t0));
        let r = fsm.on_key(key(A, true, 10, t0));
        assert!(!r.suppress);
        assert_eq!(r.reinject, vec![(D, true)]);
    }

    #[test]
    fn modified_keys_bypass_chord() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::AnyKeyUp, 0));

        let r = fsm.on_key(KeyInput {
            vk: D,
            is_down: true,
            has_modifier: true,
            now: t0,
        });
        assert!(!r.suppress && r.reinject.is_empty() && r.command.is_none());
    }

    #[test]
    fn typing_cooldown_prevents_mid_word_trigger() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::AnyKeyUp, 80));

        // Typing 'a' in "had for" or 'p' in "pdf"
        fsm.on_key(key(A, true, 0, t0));
        let r1 = fsm.on_key(key(D, true, 30, t0));
        assert!(!r1.suppress);
        let r2 = fsm.on_key(key(F, true, 45, t0));
        assert!(!r2.suppress && r2.command.is_none());
    }

    #[test]
    fn escape_cancels_recording_and_swallows_releases() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::AnyKeyUp, 0));

        fsm.on_key(key(D, true, 0, t0));
        fsm.on_key(key(F, true, 15, t0));
        let cancel = fsm.on_key(key(ESC, true, 500, t0));
        assert!(cancel.suppress);
        assert_eq!(cancel.command, Some(HotkeyCommand::CancelRecording));

        let up_d = fsm.on_key(key(D, false, 600, t0));
        let up_f = fsm.on_key(key(F, false, 620, t0));
        assert!(up_d.suppress && up_f.suppress);
    }

    #[test]
    fn both_keys_up_mode_waits_for_both_releases() {
        let t0 = Instant::now();
        let mut fsm = ChordFsm::new(cfg(StopOn::BothKeysUp, 0));

        fsm.on_key(key(D, true, 0, t0));
        fsm.on_key(key(F, true, 20, t0));
        let r1 = fsm.on_key(key(D, false, 400, t0));
        assert!(r1.suppress && r1.command.is_none());
        let r2 = fsm.on_key(key(F, false, 450, t0));
        assert!(r2.suppress && r2.command == Some(HotkeyCommand::StopRecording));
    }
}
