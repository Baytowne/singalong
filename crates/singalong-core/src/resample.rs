use rtrb::Consumer;

/// Drift-resilient linear resampler bridging an input audio clock (`in_rate`)
/// to an output audio clock (`out_rate`) through a lock-free ring buffer.
///
/// Keeps live latency tightly bounded even when a USB mic and headset run on
/// separate hardware oscillators (common on Windows WASAPI).
pub struct ClockBridge {
    base_step: f64,
    phase: f64,
    prev: f32,
    curr: f32,
    primed: bool,
    target_fill: usize,
    max_fill: usize,
    last_good: f32,
}

impl ClockBridge {
    pub fn new(in_rate: u32, out_rate: u32, target_fill: usize) -> Self {
        let base_step = (in_rate.max(8000) as f64) / (out_rate.max(8000) as f64);
        let target = target_fill.max(32);
        Self {
            base_step,
            phase: 0.0,
            prev: 0.0,
            curr: 0.0,
            primed: false,
            target_fill: target,
            max_fill: (target * 4).max(2048),
            last_good: 0.0,
        }
    }

    /// Reads one resampled mono sample aligned to the output clock.
    /// Returns `(sample, underrun, overrun_dropped)`.
    #[inline]
    pub fn next_sample(&mut self, consumer: &mut Consumer<f32>) -> (f32, bool, usize) {
        let avail = consumer.slots();

        // Wait until a minimal jitter cushion is primed on startup.
        if !self.primed {
            if avail < self.target_fill {
                return (0.0, false, 0);
            }
            if let (Ok(s0), Ok(s1)) = (consumer.pop(), consumer.pop()) {
                self.prev = s0;
                self.curr = s1;
                self.phase = 0.0;
                self.primed = true;
            } else {
                return (0.0, false, 0);
            }
        }

        // If the input buffer built up far past target (e.g. OS sleep/callback hiccup),
        // jump forward to restore tight live latency.
        let mut dropped = 0usize;
        if avail > self.max_fill {
            let excess = avail.saturating_sub(self.target_fill);
            for _ in 0..excess {
                if let Ok(s) = consumer.pop() {
                    self.prev = self.curr;
                    self.curr = s;
                    dropped += 1;
                } else {
                    break;
                }
            }
            self.phase = 0.0;
        }

        // Gentle proportional drift control (+-0.35% max pitch-imperceptible rate nudge)
        // keeps latency locked near `target_fill` over hours of singing.
        let fill_now = consumer.slots() as f64;
        let err = (fill_now - self.target_fill as f64) / (self.target_fill as f64).max(64.0);
        let drift_adjust = (err * 0.0025).clamp(-0.0035, 0.0035);
        let step = self.base_step * (1.0 + drift_adjust);

        let frac = self.phase as f32;
        let out = self.prev + (self.curr - self.prev) * frac;
        self.last_good = out;

        self.phase += step;
        let mut underrun = false;
        while self.phase >= 1.0 {
            match consumer.pop() {
                Ok(next) => {
                    self.prev = self.curr;
                    self.curr = next;
                    self.phase -= 1.0;
                }
                Err(_) => {
                    // Graceful fade toward zero on momentary underrun to prevent harsh clicks.
                    self.prev = self.curr;
                    self.curr *= 0.92;
                    self.phase = 0.0;
                    underrun = true;
                    break;
                }
            }
        }

        (out, underrun, dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    #[test]
    fn resamples_44k_to_48k_smoothly() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(8192);
        let mut bridge = ClockBridge::new(44_100, 48_000, 128);

        for i in 0..2048 {
            let v = (i as f32 * 0.05).sin();
            prod.push(v).unwrap();
        }

        let mut samples = Vec::new();
        for _ in 0..1024 {
            let (s, underrun, _) = bridge.next_sample(&mut cons);
            assert!(!underrun);
            assert!(s.is_finite());
            samples.push(s);
        }
        let peak = samples.iter().fold(0.0_f32, |a, &b| a.max(b.abs()));
        assert!(peak > 0.85, "expected resampled sine peak > 0.85, got {peak}");
    }
}
