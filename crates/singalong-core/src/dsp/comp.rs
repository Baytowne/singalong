/// Soft-knee optical-style vocal leveling compressor.
pub struct VocalCompressor {
    threshold_db: f32,
    ratio: f32,
    knee_db: f32,
    makeup_linear: f32,
    env_db: f32,
    attack_coeff: f32,
    release_coeff: f32,
    last_gain_reduction_db: f32,
}

impl VocalCompressor {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        Self {
            threshold_db: -18.0,
            ratio: 3.0,
            knee_db: 6.0,
            makeup_linear: 10.0_f32.powf(2.5 / 20.0),
            env_db: -96.0,
            attack_coeff: (-1.0 / (0.008 * sr)).exp(),
            release_coeff: (-1.0 / (0.115 * sr)).exp(),
            last_gain_reduction_db: 0.0,
        }
    }

    #[inline]
    pub fn process(&mut self, input: f32) -> f32 {
        let abs = input.abs().max(1e-6);
        let in_db = 20.0 * abs.log10();

        let coeff = if in_db > self.env_db {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env_db = in_db + coeff * (self.env_db - in_db);

        let over_db = self.env_db - self.threshold_db;
        let half_knee = self.knee_db * 0.5;
        let slope = 1.0 - (1.0 / self.ratio);

        let reduction_db = if over_db <= -half_knee {
            0.0
        } else if over_db >= half_knee {
            over_db * slope
        } else {
            let x = over_db + half_knee;
            slope * (x * x) / (2.0 * self.knee_db)
        };

        self.last_gain_reduction_db = reduction_db;
        let gain = 10.0_f32.powf(-reduction_db / 20.0) * self.makeup_linear;
        input * gain
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.last_gain_reduction_db
    }
}
