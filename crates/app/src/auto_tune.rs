//! Hands-off automatic room tuning.
//!
//! The user arms one confirmed session. The app then:
//! 1. points the WING RTA at the measurement input,
//! 2. brings the mic preamp into a usable range (and raises the oscillator if
//!    the preamp is already at maximum),
//! 3. measures, solves, snapshots and applies the GEQ,
//! 4. measures again and repeats until the response is close enough,
//! 5. restores the console RTA/oscillator settings and posts a macOS
//!    notification.
//!
//! Every GEQ write still uses the transactional apply path. Stopping the run
//! mutes the oscillator and restores the RTA configuration immediately.

use std::process::Command;
use std::time::{Duration, Instant};

use crate::wing_service::{GAIN_MAX_DB, GAIN_MIN_DB, GAIN_WINDOW_HIGH_DB, GAIN_WINDOW_LOW_DB};
use crate::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoPhase {
    Preparing,
    Gain,
    Measure,
    Analyze,
    Apply,
    Verify,
    Done,
    Failed,
    Cancelled,
}

impl AutoPhase {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Preparing => "Preparing the console",
            Self::Gain => "Setting the mic gain and noise level",
            Self::Measure => "Measuring the room",
            Self::Analyze => "Building the correction",
            Self::Apply => "Writing and verifying the GEQ",
            Self::Verify => "Measuring the result",
            Self::Done => "Room tune complete",
            Self::Failed => "Automatic tune stopped",
            Self::Cancelled => "Automatic tune cancelled",
        }
    }

    pub(crate) fn running(self) -> bool {
        !matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

pub(crate) struct AutoRun {
    pub(crate) id: u64,
    pub(crate) phase: AutoPhase,
    pub(crate) pass: u8,
    pub(crate) max_passes: u8,
    pub(crate) attempts: u8,
    pub(crate) gain_steps: u8,
    pub(crate) baseline_rms: Option<f64>,
    pub(crate) last_rms: Option<f64>,
    pub(crate) gain_before: Option<f64>,
    pub(crate) oscillator_before: Option<f64>,
    pub(crate) rta_original: Option<RtaConfig>,
    pub(crate) settle_until: Option<Instant>,
    pub(crate) next_at: Option<Instant>,
    pub(crate) started: Instant,
    pub(crate) summary: String,
}

impl AutoRun {
    fn new(id: u64, max_passes: u8) -> Self {
        Self {
            id,
            phase: AutoPhase::Preparing,
            pass: 0,
            max_passes: max_passes.clamp(1, 5),
            attempts: 0,
            gain_steps: 0,
            baseline_rms: None,
            last_rms: None,
            gain_before: None,
            oscillator_before: None,
            rta_original: None,
            settle_until: None,
            next_at: None,
            started: Instant::now(),
            summary: String::new(),
        }
    }

    fn prepare_succeeded(&mut self, gain: f64, oscillator_before: f64) {
        self.phase = AutoPhase::Gain;
        self.gain_before = Some(gain);
        self.oscillator_before = Some(oscillator_before);
        self.settle_until = Some(Instant::now() + Duration::from_millis(900));
    }
}

impl AutoEqApp {
    pub(crate) fn can_auto_tune(&self) -> bool {
        self.can_measure()
            && self.target.validate().is_ok()
            && self.rta_live()
            && self.stereo_solo_ready()
            && self.live_other_oscillator().is_none()
            && !self.balance_running
            && !self.awaiting_apply
            && !self.center_match.awaiting_confirmation
            && self.center_match.pending_trim.is_none()
            && !self
                .auto_run
                .as_ref()
                .map(|r| r.phase.running())
                .unwrap_or(false)
    }

    pub(crate) fn auto_active(&self) -> bool {
        self.auto_run
            .as_ref()
            .map(|run| run.phase.running())
            .unwrap_or(false)
    }

    pub(crate) fn begin_auto_tune(&mut self) {
        if !self.can_auto_tune() {
            if self.settings.stereo_pair && !self.stereo_solo_ready() {
                self.error(format!(
                    "Solo the {} speaker before tuning it. Without a solo, both speakers feed \
                     the microphone and the correction would be wrong.",
                    self.settings.pair_side.label()
                ));
            } else {
                self.error(
                    "Automatic tune needs a connected WING, a streaming RTA, a selected GEQ and a \
                     destination. Finish Setup first.",
                );
            }
            return;
        }
        let run_id = self.next_auto_id;
        self.next_auto_id = self.next_auto_id.wrapping_add(1).max(1);
        self.late_prepare_restore = None;
        // Every entry point funnels to the room-tune surface, where the live
        // phase, pass count and Stop button are visible. Starting from Review
        // must not leave the volunteer staring at a stale page while the
        // console is being changed.
        self.tab = Tab::Start;
        self.auto_run = Some(AutoRun::new(run_id, self.settings.auto_passes));
        self.proposal = None;
        self.proposal_expected = None;
        self.measurement_usable = false;
        self.ensure_writes();
        self.wing.send(WingCommand::PrepareAuto {
            run_id,
            rta_channel: self.settings.mic_channel,
            oscillator: self.oscillator_config(),
        });
        self.ok("Preparing the wireless automatic tune…");
    }

    pub(crate) fn auto_prepared(&mut self, run_id: u64, result: Result<(RtaConfig, f64), String>) {
        let accepted = self
            .auto_run
            .as_ref()
            .map(|run| run.id == run_id && run.phase == AutoPhase::Preparing)
            .unwrap_or(false);
        if !accepted {
            // Stop may have arrived while the worker was still preparing. The
            // worker has already repointed the RTA and started the oscillator,
            // so undo that here instead of attaching it to a cancelled run.
            if !self.auto_active()
                && !self.measure_state.active()
                && !self.balance_running
                && !self.awaiting_apply
            {
                if let Ok((previous, _)) = result {
                    let index = self.settings.oscillator_index;
                    self.ensure_writes();
                    self.wing.send(WingCommand::RestoreRta(previous));
                    self.wing.send(WingCommand::StopOscillator(index));
                    self.wing.send(WingCommand::EnableWrites(false));
                    self.osc_started = false;
                    self.rta_config_before = None;
                }
            }
            return;
        }
        match result {
            Ok((previous, gain)) => {
                if let Some(run) = self.auto_run.as_mut() {
                    run.rta_original = Some(previous.clone());
                    run.prepare_succeeded(gain, self.settings.oscillator_level_db);
                }
                self.rta_config_before = Some(previous);
                self.input_gain = Some(gain);
                self.osc_started = true;
                self.ok(format!(
                    "Noise is running. Current mic preamp gain: {gain:+.1} dB; setting the \
                     measurement level…"
                ));
            }
            Err(e) => self.auto_fail(format!("Could not prepare the automatic tune: {e}")),
        }
    }

    pub(crate) fn auto_measurement_finished(&mut self) {
        if let Some(run) = self.auto_run.as_mut() {
            let next = phase_after_measurement(run.phase);
            if next != run.phase {
                run.phase = next;
                run.next_at = Some(Instant::now());
            }
        }
    }

    pub(crate) fn auto_apply_finished(&mut self, success: bool) {
        let Some(run) = self.auto_run.as_mut() else {
            return;
        };
        if run.phase != AutoPhase::Apply {
            return;
        }
        if success {
            run.pass = run.pass.saturating_add(1);
            run.phase = AutoPhase::Verify;
            run.next_at = Some(Instant::now() + Duration::from_millis(1200));
            let pass = run.pass;
            self.ok(format!(
                "Pass {pass} written and verified; measuring the result…"
            ));
        } else {
            self.auto_fail("The GEQ write did not verify; the automatic tune stopped.".into());
        }
    }

    pub(crate) fn stop_auto_tune(&mut self) {
        let Some(run) = self.auto_run.as_mut() else {
            return;
        };
        if !run.phase.running() {
            return;
        }
        run.phase = AutoPhase::Cancelled;
        run.summary = "Stopped by the user.".into();
        run.next_at = None;
        if self.measure_state.active() {
            self.late_prepare_restore = self
                .auto_run
                .as_ref()
                .and_then(|run| run.rta_original.clone());
        }
        self.measure_state = MeasureState::Idle;
        self.osc_started = false;
        self.awaiting_apply = false;
        let reason = "Automatic tune stopped. The oscillator is muted and the WING RTA settings \
                      were restored."
            .to_string();
        self.auto_stop_noise_restore();
        self.ok(reason);
    }

    pub(crate) fn tick_auto_tune(&mut self) {
        let Some(run) = self.auto_run.as_ref() else {
            return;
        };
        let phase = run.phase;
        let next_at = run.next_at;
        let settle_until = run.settle_until;
        let now = Instant::now();

        match phase {
            AutoPhase::Preparing => {
                if now.duration_since(run.started) > Duration::from_secs(20) {
                    self.auto_fail(
                        "The console did not prepare the automatic tune in time.".into(),
                    );
                }
            }
            AutoPhase::Gain => {
                if settle_until.is_some_and(|t| now < t) {
                    return;
                }
                self.tick_auto_gain();
            }
            AutoPhase::Measure => {
                if next_at.is_some_and(|t| now < t) {
                    return;
                }
                if self.measure_state.active() {
                    return;
                }
                if !self.can_measure() {
                    self.auto_fail(
                        "The measurement setup changed while the automatic tune was running."
                            .into(),
                    );
                    return;
                }
                self.begin_measurement();
                if !self.measure_state.active() {
                    self.auto_fail("The automatic measurement could not start.".into());
                }
            }
            AutoPhase::Analyze => {
                if next_at.is_some_and(|t| now < t) {
                    return;
                }
                self.tick_auto_analyze();
            }
            AutoPhase::Apply => {
                if next_at.is_some_and(|t| now > t) {
                    self.auto_fail("The GEQ write timed out.".into());
                }
            }
            AutoPhase::Verify => {
                if next_at.is_some_and(|t| now < t) {
                    return;
                }
                if self.measure_state.active() {
                    return;
                }
                if !self.can_measure() {
                    self.auto_fail(
                        "The measurement setup changed before the verification pass.".into(),
                    );
                    return;
                }
                self.begin_measurement();
                if !self.measure_state.active() {
                    self.auto_fail("The verification measurement could not start.".into());
                }
            }
            AutoPhase::Done | AutoPhase::Failed | AutoPhase::Cancelled => {}
        }
    }

    fn tick_auto_gain(&mut self) {
        let Some(run) = self.auto_run.as_ref() else {
            return;
        };
        if run.started.elapsed() > Duration::from_secs(90) {
            self.auto_fail("Gain setup took too long; the automatic tune stopped.".into());
            return;
        }
        let some_frame = self
            .rta_frame
            .as_ref()
            .filter(|_| {
                self.rta_last_seen
                    .map(|t| t.elapsed() < Duration::from_secs(1))
                    .unwrap_or(false)
            })
            .cloned();
        let Some(frame) = some_frame else {
            if run.started.elapsed() > Duration::from_secs(20) {
                self.auto_fail("The WING RTA stopped streaming during gain setup.".into());
            }
            return;
        };
        let level = frame.input_db;
        let gain = self.input_gain.unwrap_or(0.0);
        let osc_level = self.settings.oscillator_level_db;

        // Aim for a healthy, non-clipping channel level. The WING preamp is
        // adjusted first; only when it is already at an endpoint does the
        // oscillator level become the coarse control.
        let target_low = GAIN_WINDOW_LOW_DB;
        let target_high = GAIN_WINDOW_HIGH_DB;
        if level < target_low {
            if gain < GAIN_MAX_DB {
                if run.gain_steps >= 12 {
                    self.auto_fail("The mic preamp could not reach the target level.".into());
                    return;
                }
                self.wing.send(WingCommand::SetInputGain {
                    channel: self.settings.mic_channel,
                    gain_db: (gain + 3.0).min(GAIN_MAX_DB),
                });
                if let Some(run) = self.auto_run.as_mut() {
                    run.gain_steps += 1;
                    run.settle_until = Some(Instant::now() + Duration::from_millis(900));
                    run.phase = AutoPhase::Gain;
                }
                return;
            }
            if osc_level < -6.0 {
                self.change_noise_level((osc_level + 3.0).min(-6.0));
                if let Some(run) = self.auto_run.as_mut() {
                    run.settle_until = Some(Instant::now() + Duration::from_millis(1000));
                }
                return;
            }
            self.auto_fail(
                "The mic level is still too low with the preamp and oscillator at maximum. Check \
                 the microphone, phantom power and WING input routing."
                    .into(),
            );
            return;
        }
        if level > target_high {
            if gain > GAIN_MIN_DB {
                if run.gain_steps >= 12 {
                    self.auto_fail("The mic preamp could not reach the target level.".into());
                    return;
                }
                self.wing.send(WingCommand::SetInputGain {
                    channel: self.settings.mic_channel,
                    gain_db: (gain - 3.0).max(GAIN_MIN_DB),
                });
                if let Some(run) = self.auto_run.as_mut() {
                    run.gain_steps += 1;
                    run.settle_until = Some(Instant::now() + Duration::from_millis(900));
                }
                return;
            }
            if osc_level > -40.0 {
                self.change_noise_level((osc_level - 3.0).max(-40.0));
                if let Some(run) = self.auto_run.as_mut() {
                    run.settle_until = Some(Instant::now() + Duration::from_millis(1000));
                }
                return;
            }
            self.auto_fail(
                "The mic input is still too hot with the preamp and oscillator at minimum.".into(),
            );
            return;
        }

        // The level is usable. Start the first measurement; the documented
        // measurement path re-verifies the insert and GEQ before unmuting.
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        if let Some(run) = self.auto_run.as_mut() {
            run.phase = AutoPhase::Measure;
            run.pass = 0;
            run.next_at = Some(Instant::now() + Duration::from_millis(150));
        }
        self.ok(format!(
            "Input level set at {level:.1} dB; starting pass 1 of {}…",
            self.settings.auto_passes.clamp(1, 5)
        ));
    }

    fn tick_auto_analyze(&mut self) {
        let Some(run) = self.auto_run.as_ref() else {
            return;
        };
        if !self.measurement_usable {
            if run.attempts == 0 {
                if let Some(run) = self.auto_run.as_mut() {
                    run.attempts = 1;
                    run.phase = AutoPhase::Measure;
                    run.next_at = Some(Instant::now() + Duration::from_millis(1200));
                }
                self.ok("Measurement failed quality checks; retrying once…");
            } else {
                self.auto_fail(
                    "The room measurement failed its quality checks twice. Check the mic input, \
                     gain and background noise."
                        .into(),
                );
            }
            return;
        }
        self.generate_proposal();
        let Some(proposal) = self.proposal.clone() else {
            self.auto_fail("The correction could not be generated; the tune stopped.".into());
            return;
        };
        let measured_rms = proposal.rms_error_before_db;
        let baseline = if let Some(run) = self.auto_run.as_mut() {
            *run.baseline_rms.get_or_insert(measured_rms)
        } else {
            measured_rms
        };
        if let Some(run) = self.auto_run.as_mut() {
            run.last_rms = Some(measured_rms);
        }
        // Compare the measured response, not the solver's prediction. The
        // prediction only describes the next proposal; this measurement is what
        // the room actually did after the previous apply.
        let done = auto_should_finish(
            proposal.bands_changed,
            measured_rms,
            baseline,
            self.auto_run.as_ref().map(|r| r.pass).unwrap_or(0),
            self.auto_run.as_ref().map(|r| r.max_passes).unwrap_or(0),
        );
        if done {
            self.auto_succeed();
            return;
        }
        self.begin_apply();
        if self.awaiting_apply {
            if let Some(run) = self.auto_run.as_mut() {
                run.phase = AutoPhase::Apply;
                run.next_at = Some(Instant::now() + Duration::from_secs(30));
            }
            self.ok(format!(
                "Applying pass {} ({} bands)…",
                self.auto_run.as_ref().map(|r| r.pass).unwrap_or(1),
                proposal.bands_changed
            ));
        } else {
            self.auto_fail("The correction could not be applied.".into());
        }
    }

    fn change_noise_level(&mut self, level: f64) {
        self.settings.oscillator_level_db = level.clamp(-40.0, -6.0);
        let config = self.oscillator_config();
        self.ensure_writes();
        self.wing.send(WingCommand::ConfigureOscillator(config));
    }

    fn auto_succeed(&mut self) {
        let goal = self.goal_label();
        let Some(run) = self.auto_run.as_mut() else {
            return;
        };
        let baseline = run.baseline_rms;
        let last = run.last_rms;
        let pass = run.pass;
        run.phase = AutoPhase::Done;
        run.next_at = None;
        let side = if self.settings.stereo_pair {
            format!(
                " {} speaker",
                self.settings.pair_side.label().to_lowercase()
            )
        } else {
            String::new()
        };
        run.summary = match (baseline, last) {
            (Some(before), Some(after)) => format!(
                "Finished {pass} pass(es){side}. RMS error {before:.2} → {after:.2} dB toward {goal}."
            ),
            _ => format!("Finished {pass} pass(es){side}."),
        };
        let summary = run.summary.clone();
        self.auto_stop_noise_restore();
        notify_completion("WING AutoEQ finished", &summary);
        self.ok(summary);
    }

    pub(crate) fn auto_fail(&mut self, reason: String) {
        if let Some(run) = self.auto_run.as_mut() {
            if !run.phase.running() {
                return;
            }
            run.phase = AutoPhase::Failed;
            run.next_at = None;
            run.summary = reason.clone();
        } else {
            return;
        }
        if self.measure_state.active() {
            self.late_prepare_restore = self
                .auto_run
                .as_ref()
                .and_then(|run| run.rta_original.clone());
        }
        self.measure_state = MeasureState::Idle;
        self.osc_started = false;
        self.awaiting_apply = false;
        self.auto_stop_noise_restore();
        notify_completion("WING AutoEQ stopped", &reason);
        self.error(reason);
    }

    fn auto_stop_noise_restore(&mut self) {
        let (oscillator_before, rta_original) = self
            .auto_run
            .as_mut()
            .map(|run| (run.oscillator_before.take(), run.rta_original.take()))
            .unwrap_or((None, None));
        let index = self.settings.oscillator_index;
        self.wing.send(WingCommand::StopOscillator(index));
        if let Some(level) = oscillator_before {
            self.settings.oscillator_level_db = level;
            let mut config = self.oscillator_config();
            config.level_db = level;
            self.ensure_writes();
            self.wing.send(WingCommand::ConfigureOscillator(config));
            self.wing.send(WingCommand::StopOscillator(index));
        }
        if let Some(config) = rta_original {
            self.ensure_writes();
            self.wing.send(WingCommand::RestoreRta(config));
        }
        self.wing.send(WingCommand::EnableWrites(false));
        self.rta_config_before = None;
        self.osc_started = false;
    }
}

fn notify_completion(title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let escape = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\" sound name \"Glass\"",
            escape(body),
            escape(title)
        );
        let _ = Command::new("osascript").arg("-e").arg(script).spawn();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (title, body);
    }
}

fn phase_after_measurement(phase: AutoPhase) -> AutoPhase {
    if matches!(phase, AutoPhase::Measure | AutoPhase::Verify) {
        AutoPhase::Analyze
    } else {
        phase
    }
}

fn auto_should_finish(
    bands_changed: usize,
    measured_rms: f64,
    baseline_rms: f64,
    pass: u8,
    max_passes: u8,
) -> bool {
    bands_changed == 0
        || measured_rms <= 1.0
        || (pass > 0 && baseline_rms - measured_rms <= 0.5)
        || pass >= max_passes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_normal_and_verification_measurements_advance_to_analysis() {
        assert_eq!(
            phase_after_measurement(AutoPhase::Measure),
            AutoPhase::Analyze
        );
        assert_eq!(
            phase_after_measurement(AutoPhase::Verify),
            AutoPhase::Analyze
        );
        assert_eq!(phase_after_measurement(AutoPhase::Gain), AutoPhase::Gain);
    }

    #[test]
    fn auto_pass_count_is_bounded() {
        assert_eq!(AutoRun::new(1, 0).max_passes, 1);
        assert_eq!(AutoRun::new(1, 99).max_passes, 5);
    }

    #[test]
    fn accepted_preparation_enters_gain_setup() {
        let mut run = AutoRun::new(1, 3);
        run.prepare_succeeded(-10.0, -20.0);
        assert_eq!(run.phase, AutoPhase::Gain);
        assert_eq!(run.gain_before, Some(-10.0));
        assert_eq!(run.oscillator_before, Some(-20.0));
    }

    #[test]
    fn finishes_on_target_exhausted_passes_or_no_improvement() {
        assert!(auto_should_finish(0, 8.0, 8.0, 0, 3));
        assert!(auto_should_finish(5, 1.0, 8.0, 0, 3));
        assert!(!auto_should_finish(5, 4.8, 5.0, 0, 3));
        assert!(auto_should_finish(5, 4.9, 5.0, 1, 3));
        assert!(auto_should_finish(5, 4.0, 5.0, 3, 3));
        assert!(!auto_should_finish(5, 4.0, 5.0, 2, 3));
    }
}
