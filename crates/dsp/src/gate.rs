use crate::SAMPLE_RATE;

/// Keeps the gate open through the pauses between words.
const HOLD_SAMPLES: usize = SAMPLE_RATE as usize * 3 / 10;
/// How far below the opening threshold the level must fall before the gate closes.
const HYSTERESIS: f32 = 0.5;

/// When the microphone is transmitted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GateMode {
    Closed,
    Open,
    /// Opens by itself while the peak level is at or above this (0.0 to 1.0).
    Voice {
        threshold: f32,
    },
}

/// What to do with a block after [`Gate::process`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transmit {
    Nothing,
    Block {
        /// First block after a silence.
        start: bool,
        /// Last block before a silence.
        end: bool,
    },
}

/// Decides which microphone blocks are sent, with short fades to avoid clicks.
pub struct Gate {
    open: bool,
    hold: usize,
}

impl Gate {
    pub fn new() -> Self {
        Self {
            open: false,
            hold: 0,
        }
    }

    pub fn process(&mut self, mode: GateMode, block: &mut [f32]) -> Transmit {
        let was_open = self.open;
        self.open = self.should_open(mode, block);
        match (was_open, self.open) {
            (false, false) => return Transmit::Nothing,
            (false, true) => fade(block, |progress| progress),
            (true, false) => fade(block, |progress| 1.0 - progress),
            (true, true) => {}
        }
        Transmit::Block {
            start: !was_open,
            end: !self.open,
        }
    }

    fn should_open(&mut self, mode: GateMode, block: &[f32]) -> bool {
        let threshold = match mode {
            GateMode::Closed => {
                self.hold = 0;
                return false;
            }
            GateMode::Open => return true,
            GateMode::Voice { threshold } if self.open => threshold * HYSTERESIS,
            GateMode::Voice { threshold } => threshold,
        };
        let peak = block.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
        if peak >= threshold {
            self.hold = HOLD_SAMPLES;
        } else {
            self.hold = self.hold.saturating_sub(block.len());
        }
        self.hold > 0
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

fn fade(block: &mut [f32], gain: impl Fn(f32) -> f32) {
    let len = block.len() as f32;
    for (index, sample) in block.iter_mut().enumerate() {
        *sample *= gain((index + 1) as f32 / len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VOICE: GateMode = GateMode::Voice { threshold: 0.1 };

    #[test]
    fn voice_opens_at_once_and_closes_after_the_hold_time() {
        let mut gate = Gate::new();
        assert_eq!(gate.process(VOICE, &mut [0.01; 480]), Transmit::Nothing);
        let start = Transmit::Block {
            start: true,
            end: false,
        };
        assert_eq!(gate.process(VOICE, &mut [0.5; 480]), start);
        let mut quiet_blocks = 0;
        loop {
            quiet_blocks += 1;
            match gate.process(VOICE, &mut [0.0; 480]) {
                Transmit::Block { end: true, .. } => break,
                Transmit::Block { .. } => {}
                Transmit::Nothing => panic!("closed without marking the end"),
            }
        }
        assert_eq!(quiet_blocks, HOLD_SAMPLES / 480);
        assert_eq!(gate.process(VOICE, &mut [0.0; 480]), Transmit::Nothing);
    }

    #[test]
    fn closing_fades_out_the_last_block() {
        let mut gate = Gate::new();
        gate.process(GateMode::Open, &mut [1.0; 128]);
        let mut last = [1.0; 128];
        gate.process(GateMode::Closed, &mut last);
        assert!(last[0] > 0.98);
        assert_eq!(last[127], 0.0);
        assert!(last.is_sorted_by(|a, b| a >= b));
    }
}
