/// Smooth vocal noise gate with hysteresis, hold time, and soft floor attenuation.
pub struct NoiseGate {
    sample_rate: f32,
    env: f32,
    gain: f32,
    hold_remaining: u32,
    is_open: bool,
    env_attack: f32,
    env_release: f32,
    gain_attack: f32,
    gain_release: f32,
    hold_samples: u32,
    floor_gain: f32,
}

impl NoiseGate {
    pub fn new(sample_rate: f32, start_open: bool) -> Self {
        let sr = sample_rate.max(8000.0);
        let floor_gain = 0.01585;
        Self {
            sample_rate: sr,
            env: 0.0,
            gain: if start_open { 1.0 } else { floor_gain },
            hold_remaining: 0,
            is_open: start_open,
            env_attack: time_coeff(0.002, sr),
            env_release: time_coeff(0.045, sr),
            gain_attack: time_coeff(0.004, sr),
            gain_release: time_coeff(0.180, sr),
            hold_samples: (sr * 0.140) as u32,
            // -36 dB floor so background silence feels natural instead of jarring dead air
            floor_gain,
        }
    }

    #[inline]
    pub fn process(&mut self, input: f32, threshold_db: f32) -> f32 {
        // Threshold <= -64 dB disables the gate cleanly.
        if threshold_db <= -64.0 {
            self.gain += (1.0 - self.gain) * (1.0 - self.gain_attack);
            return input * self.gain;
        }

        let level = input.abs();
        let coeff = if level > self.env {
            self.env_attack
        } else {
            self.env_release
        };
        self.env = level + coeff * (self.env - level);
        if self.env < 1e-20 {
            self.env = 0.0;
        }

        let open_thresh = db_to_linear(threshold_db);
        let close_thresh = db_to_linear(threshold_db - 3.5);

        if self.env >= open_thresh {
            self.is_open = true;
            self.hold_remaining = self.hold_samples;
        } else if self.is_open {
            if self.env >= close_thresh {
                self.hold_remaining = self.hold_samples;
            } else if self.hold_remaining > 0 {
                self.hold_remaining -= 1;
            } else {
                self.is_open = false;
            }
        }

        let target_gain = if self.is_open { 1.0 } else { self.floor_gain };
        let g_coeff = if target_gain > self.gain {
            self.gain_attack
        } else {
            self.gain_release
        };
        self.gain = target_gain + g_coeff * (self.gain - target_gain);

        input * self.gain
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
}

#[inline]
fn time_coeff(seconds: f32, sample_rate: f32) -> f32 {
    (-1.0 / (seconds.max(1e-4) * sample_rate)).exp()
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}
