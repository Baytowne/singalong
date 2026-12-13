use crate::dsp::biquad::Biquad;

const BASE_SAMPLE_RATE: f32 = 44_100.0;
const STEREO_SPREAD_44K: usize = 23;

// Classic Freeverb prime-ish delay tunings at 44.1 kHz.
const COMB_TUNINGS_44K: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNINGS_44K: [usize; 4] = [556, 441, 341, 225];

struct CombFilter {
    buf: Vec<f32>,
    idx: usize,
    filter_store: f32,
}

impl CombFilter {
    fn new(size: usize) -> Self {
        Self {
            buf: vec![0.0; size.max(16)],
            idx: 0,
            filter_store: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp1: f32, damp2: f32) -> f32 {
        let output = self.buf[self.idx];
        self.filter_store = output * damp2 + self.filter_store * damp1;
        if self.filter_store.abs() < 1e-20 {
            self.filter_store = 0.0;
        }
        let next = input + self.filter_store * feedback;
        self.buf[self.idx] = if next.abs() < 1e-20 { 0.0 } else { next };
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        output
    }
}

struct AllpassFilter {
    buf: Vec<f32>,
    idx: usize,
}

impl AllpassFilter {
    fn new(size: usize) -> Self {
        Self {
            buf: vec![0.0; size.max(16)],
            idx: 0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let output = -input + buf_out;
        let next = input + buf_out * 0.5;
        self.buf[self.idx] = if next.abs() < 1e-20 { 0.0 } else { next };
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        output
    }
}

/// True stereo algorithmic vocal reverb with pre-delay and mud-trimming send high-pass.
pub struct StereoReverb {
    sample_rate: f32,
    send_hpf: Biquad,
    pre_delay_buf: Vec<f32>,
    pre_delay_idx: usize,
    combs_l: Vec<CombFilter>,
    combs_r: Vec<CombFilter>,
    allpasses_l: Vec<AllpassFilter>,
    allpasses_r: Vec<AllpassFilter>,
}

impl StereoReverb {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        let scale = sr / BASE_SAMPLE_RATE;
        let spread = ((STEREO_SPREAD_44K as f32) * scale).round().max(1.0) as usize;

        let combs_l = COMB_TUNINGS_44K
            .iter()
            .map(|&n| CombFilter::new(((n as f32) * scale).round() as usize))
            .collect();
        let combs_r = COMB_TUNINGS_44K
            .iter()
            .map(|&n| CombFilter::new(((n as f32) * scale).round() as usize + spread))
            .collect();
        let allpasses_l = ALLPASS_TUNINGS_44K
            .iter()
            .map(|&n| AllpassFilter::new(((n as f32) * scale).round() as usize))
            .collect();
        let allpasses_r = ALLPASS_TUNINGS_44K
            .iter()
            .map(|&n| AllpassFilter::new(((n as f32) * scale).round() as usize + spread))
            .collect();

        // Pre-delay buffer holds up to 60ms without reallocating.
        let pre_delay_cap = ((sr * 0.060).ceil() as usize).max(64) + 1;

        Self {
            sample_rate: sr,
            // Trim lows under 190 Hz entering the reverb tank so dry vocals stay clear.
            send_hpf: Biquad::high_pass(sr, 190.0, 0.707),
            pre_delay_buf: vec![0.0; pre_delay_cap],
            pre_delay_idx: 0,
            combs_l,
            combs_r,
            allpasses_l,
            allpasses_r,
        }
    }

    #[inline]
    pub fn process_mono_to_stereo(
        &mut self,
        input: f32,
        room_size: f32,
        damping: f32,
        pre_delay_ms: f32,
        width: f32,
    ) -> (f32, f32) {
        let send = self.send_hpf.process(input) * 0.032;

        // Pre-delay ring buffer read/write.
        let delay_samples = ((pre_delay_ms.clamp(0.0, 55.0) * 0.001) * self.sample_rate)
            .round()
            .min((self.pre_delay_buf.len() - 1) as f32) as usize;

        self.pre_delay_buf[self.pre_delay_idx] = send;
        let read_idx = (self.pre_delay_idx + self.pre_delay_buf.len() - delay_samples)
            % self.pre_delay_buf.len();
        let delayed = self.pre_delay_buf[read_idx];
        self.pre_delay_idx += 1;
        if self.pre_delay_idx >= self.pre_delay_buf.len() {
            self.pre_delay_idx = 0;
        }

        // Map room_size (0.20..0.92) to stable Freeverb feedback range (0.70..0.96).
        let feedback = 0.66 + room_size.clamp(0.15, 0.95) * 0.30;
        let damp1 = damping.clamp(0.05, 0.90) * 0.55;
        let damp2 = 1.0 - damp1;

        let mut out_l = 0.0;
        let mut out_r = 0.0;
        for comb in &mut self.combs_l {
            out_l += comb.process(delayed, feedback, damp1, damp2);
        }
        for comb in &mut self.combs_r {
            out_r += comb.process(delayed, feedback, damp1, damp2);
        }

        for ap in &mut self.allpasses_l {
            out_l = ap.process(out_l);
        }
        for ap in &mut self.allpasses_r {
            out_r = ap.process(out_r);
        }

        let w = width.clamp(0.0, 1.0);
        let wet1 = 0.5 * (1.0 + w);
        let wet2 = 0.5 * (1.0 - w);
        let stereo_l = out_l * wet1 + out_r * wet2;
        let stereo_r = out_r * wet1 + out_l * wet2;

        (stereo_l * 1.45, stereo_r * 1.45)
    }
}
