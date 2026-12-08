//! Animation state machine: `Idle → Scrambling → Revealing → Done | Failed`.
//!
//! The machine advances in ticks, never wall-clock time, so the same seed and
//! the same sequence of events always yield the same frames.

pub mod frame;
pub mod glyph;

pub use glyph::GlyphSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Encrypt,
    Decrypt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// Phase 1: gpg is running (or the minimum scramble time has not passed).
    Scrambling {
        start: u64,
    },
    /// Phase 2: the result is being revealed over `len` ticks.
    Revealing {
        start: u64,
        len: u64,
    },
    Done,
    Failed,
}

/// What phase 1 should transition to once allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Success { target_chars: usize },
    Failure,
}

#[derive(Debug, Clone)]
pub struct Timing {
    pub tick_ms: u64,
    pub speed: f64,
    pub enabled: bool,
}

impl Timing {
    pub fn ticks(&self, ms: f64) -> u64 {
        let ms = ms / self.speed.clamp(0.1, 10.0);
        ((ms / self.tick_ms.max(1) as f64).ceil() as u64).max(1)
    }
}

pub const SCRAMBLE_MIN_MS: f64 = 300.0;
pub const REVEAL_MIN_MS: f64 = 500.0;
pub const REVEAL_MAX_MS: f64 = 1500.0;
pub const REVEAL_MS_PER_CHAR: f64 = 4.0;

#[derive(Debug, Clone)]
pub struct Anim {
    pub kind: Kind,
    pub phase: Phase,
    pub tick: u64,
    pub run: u64,
    pub seed: u64,
    pub timing: Timing,
    pending: Option<Pending>,
    skip_requested: bool,
}

impl Anim {
    pub fn new(seed: u64, timing: Timing) -> Self {
        Self {
            kind: Kind::Encrypt,
            phase: Phase::Idle,
            tick: 0,
            run: 0,
            seed,
            timing,
            pending: None,
            skip_requested: false,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.phase,
            Phase::Scrambling { .. } | Phase::Revealing { .. }
        )
    }

    pub fn is_waiting_for_result(&self) -> bool {
        matches!(self.phase, Phase::Scrambling { .. }) && self.pending.is_none()
    }

    pub fn scramble_ticks(&self) -> u64 {
        self.timing.ticks(SCRAMBLE_MIN_MS)
    }

    pub fn reveal_ticks(&self, chars: usize) -> u64 {
        let ms = (REVEAL_MIN_MS + REVEAL_MS_PER_CHAR * chars as f64).min(REVEAL_MAX_MS);
        self.timing.ticks(ms)
    }

    /// Begin a new run (phase 1).
    pub fn start(&mut self, kind: Kind) {
        self.kind = kind;
        self.run += 1;
        self.pending = None;
        self.skip_requested = !self.timing.enabled;
        self.phase = Phase::Scrambling { start: self.tick };
    }

    /// gpg finished successfully; the result has `target_chars` chars.
    pub fn succeed(&mut self, target_chars: usize) {
        if matches!(self.phase, Phase::Scrambling { .. }) {
            self.pending = Some(Pending::Success { target_chars });
            self.advance();
        }
    }

    /// gpg failed.
    pub fn fail(&mut self) {
        if matches!(self.phase, Phase::Scrambling { .. }) {
            self.pending = Some(Pending::Failure);
            self.advance();
        }
    }

    /// Jump to the end. If gpg is still running, finish as soon as it returns.
    pub fn skip(&mut self) {
        self.skip_requested = true;
        self.advance();
    }

    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
        self.pending = None;
        self.skip_requested = false;
    }

    /// Abandon the current run: back to Idle, and results still in flight for
    /// the old run number will be ignored.
    pub fn cancel(&mut self) {
        self.run += 1;
        self.reset();
    }

    pub fn on_tick(&mut self) {
        self.tick += 1;
        self.advance();
    }

    fn advance(&mut self) {
        match self.phase {
            Phase::Scrambling { start } => {
                let Some(p) = self.pending else { return };
                if !self.skip_requested && self.tick - start < self.scramble_ticks() {
                    return;
                }
                self.pending = None;
                self.phase = match p {
                    Pending::Failure => Phase::Failed,
                    Pending::Success { .. } if self.skip_requested => Phase::Done,
                    Pending::Success { target_chars } => Phase::Revealing {
                        start: self.tick,
                        len: self.reveal_ticks(target_chars),
                    },
                };
            }
            Phase::Revealing { start, len } => {
                if self.skip_requested || self.tick - start >= len {
                    self.phase = Phase::Done;
                }
            }
            Phase::Idle | Phase::Done | Phase::Failed => {}
        }
    }

    /// Progress in [0, 1] for the status-bar meter.
    pub fn progress(&self) -> f64 {
        match self.phase {
            Phase::Idle => 0.0,
            Phase::Scrambling { start } => {
                let t = (self.tick - start) as f64 / self.scramble_ticks() as f64;
                (t * 0.5).min(0.45)
            }
            Phase::Revealing { start, len } => {
                0.5 + 0.5 * ((self.tick - start) as f64 / len as f64).min(1.0)
            }
            Phase::Done | Phase::Failed => 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anim() -> Anim {
        Anim::new(
            42,
            Timing {
                tick_ms: 50,
                speed: 1.0,
                enabled: true,
            },
        )
    }

    #[test]
    fn full_success_path() {
        let mut a = anim();
        assert_eq!(a.phase, Phase::Idle);
        a.start(Kind::Encrypt);
        assert!(matches!(a.phase, Phase::Scrambling { .. }));
        assert!(a.is_waiting_for_result());
        // result arrives immediately, but the minimum scramble time (6 ticks) holds
        a.succeed(10);
        assert!(matches!(a.phase, Phase::Scrambling { .. }));
        for _ in 0..5 {
            a.on_tick();
            assert!(matches!(a.phase, Phase::Scrambling { .. }));
        }
        a.on_tick();
        let Phase::Revealing { len, .. } = a.phase else {
            panic!("expected Revealing, got {:?}", a.phase)
        };
        assert_eq!(len, 11); // (500 + 40)ms / 50ms
        for _ in 0..len {
            a.on_tick();
        }
        assert_eq!(a.phase, Phase::Done);
        assert_eq!(a.progress(), 1.0);
    }

    #[test]
    fn scramble_loops_until_result() {
        let mut a = anim();
        a.start(Kind::Decrypt);
        for _ in 0..200 {
            a.on_tick();
        }
        assert!(matches!(a.phase, Phase::Scrambling { .. }));
        assert!(a.progress() <= 0.45);
        a.succeed(5);
        assert!(matches!(a.phase, Phase::Revealing { .. }));
    }

    #[test]
    fn failure_path() {
        let mut a = anim();
        a.start(Kind::Decrypt);
        a.fail();
        for _ in 0..6 {
            a.on_tick();
        }
        assert_eq!(a.phase, Phase::Failed);
    }

    #[test]
    fn skip_before_and_after_result() {
        let mut a = anim();
        a.start(Kind::Encrypt);
        a.skip(); // gpg still running: cannot finish yet
        assert!(matches!(a.phase, Phase::Scrambling { .. }));
        a.succeed(100);
        assert_eq!(a.phase, Phase::Done);

        a.start(Kind::Encrypt);
        for _ in 0..6 {
            a.on_tick();
        }
        a.succeed(100);
        assert!(matches!(a.phase, Phase::Revealing { .. }));
        a.skip();
        assert_eq!(a.phase, Phase::Done);
    }

    #[test]
    fn cancel_bumps_run_and_ignores_late_results() {
        let mut a = anim();
        a.start(Kind::Decrypt);
        let run = a.run;
        a.cancel();
        assert_eq!(a.phase, Phase::Idle);
        assert_ne!(a.run, run);
        a.succeed(10); // late result for the cancelled run
        assert_eq!(a.phase, Phase::Idle);
    }

    #[test]
    fn disabled_animation_completes_immediately() {
        let mut a = anim();
        a.timing.enabled = false;
        a.start(Kind::Encrypt);
        a.succeed(10);
        assert_eq!(a.phase, Phase::Done);
        a.start(Kind::Decrypt);
        a.fail();
        assert_eq!(a.phase, Phase::Failed);
    }

    #[test]
    fn reveal_time_is_capped_and_scaled() {
        let mut a = anim();
        assert_eq!(a.reveal_ticks(1_000_000), 30);
        a.timing.speed = 2.0;
        assert_eq!(a.reveal_ticks(1_000_000), 15);
        assert_eq!(a.scramble_ticks(), 3);
    }
}
