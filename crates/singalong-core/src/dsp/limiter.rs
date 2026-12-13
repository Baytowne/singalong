/// Transparent soft-knee safety limiter that prevents harsh digital clipping or feedback spikes.
pub struct SafetyLimiter {
    threshold: f32,
    ceiling: f32,
}

impl Default for SafetyLimiter {
    fn default() -> Self {
        Self {
            // Soft saturation begins around -2.2 dBFS; strict ceiling at -0.35 dBFS.
            threshold: 0.78,
            ceiling: 0.96,
        }
    }
}

impl SafetyLimiter {
    #[inline]
    pub fn process(&self, sample: f32) -> (f32, bool) {
        if !sample.is_finite() {
            return (0.0, true);
        }
        let abs = sample.abs();
        if abs <= self.threshold {
            return (sample, false);
        }
        let headroom = self.ceiling - self.threshold;
        let excess = abs - self.threshold;
        let shaped = self.threshold + headroom * (excess / headroom).tanh();
        let clamped = shaped.min(self.ceiling).copysign(sample);
        (clamped, abs >= self.ceiling)
    }
}
