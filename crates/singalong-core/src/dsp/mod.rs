pub mod biquad;
pub mod comp;
pub mod gate;
pub mod limiter;
pub mod reverb;

use crate::dsp::biquad::Biquad;
use crate::dsp::comp::VocalCompressor;
use crate::dsp::gate::NoiseGate;
use crate::dsp::limiter::SafetyLimiter;
use crate::dsp::reverb::StereoReverb;
use crate::params::VocalParams;

/// Complete real-time mono-in, stereo-out vocal processing chain.
/// Zero heap allocations occur inside `process_sample`.
pub struct VocalChain {
    hpf: Biquad,
    presence_eq: Biquad,
    air_shelf: Biquad,
    gate: NoiseGate,
    compressor: VocalCompressor,
    reverb: StereoReverb,
    limiter: SafetyLimiter,
    smooth_gain: f32,
    smooth_reverb_mix: f32,
    param_smooth_coeff: f32,
}

impl VocalChain {
    pub fn new(sample_rate: f32, initial: VocalParams) -> Self {
        let sr = sample_rate.max(8000.0);
        let init = initial.clamped();
        Self {
            hpf: Biquad::high_pass(sr, 85.0, 0.707),
            presence_eq: Biquad::peaking_eq(sr, 3_200.0, 1.15, 2.2),
            air_shelf: Biquad::high_shelf(sr, 9_500.0, 0.7, 2.0),
            gate: NoiseGate::new(sr, init.gate_threshold_db <= -64.0),
            compressor: VocalCompressor::new(sr),
            reverb: StereoReverb::new(sr),
            limiter: SafetyLimiter::default(),
            smooth_gain: db_to_linear(init.voice_gain_db),
            smooth_reverb_mix: init.reverb_mix,
            param_smooth_coeff: (-1.0 / (0.015 * sr)).exp(),
        }
    }

    /// Processes one mono microphone sample and returns `(left, right, clipped)`.
    #[inline]
    pub fn process_sample(&mut self, input: f32, params: &VocalParams) -> (f32, f32, bool) {
        let x = if input.is_finite() { input } else { 0.0 };

        // Smooth UI slider changes so moving faders never produces clicks.
        let target_gain = db_to_linear(params.voice_gain_db);
        self.smooth_gain = target_gain + self.param_smooth_coeff * (self.smooth_gain - target_gain);
        self.smooth_reverb_mix = params.reverb_mix
            + self.param_smooth_coeff * (self.smooth_reverb_mix - params.reverb_mix);

        // 1. Sub-vocal rumble high-pass + noise gate.
        let clean = if params.polish_enabled {
            self.hpf.process(x)
        } else {
            x
        };
        let gated = self.gate.process(clean, params.gate_threshold_db);

        // 2. Vocal polish: optical leveling compressor + subtle studio presence & air.
        let dry = if params.polish_enabled {
            let leveled = self.compressor.process(gated);
            let present = self.presence_eq.process(leveled);
            self.air_shelf.process(present)
        } else {
            gated
        };

        // 3. Stereo vocal reverb (always ticked to keep tail smooth when dialing mix up/down).
        let (wet_l, wet_r) = self.reverb.process_mono_to_stereo(
            dry,
            params.room_size,
            params.room_damping,
            params.pre_delay_ms,
            params.stereo_width,
        );

        let wet = self.smooth_reverb_mix;
        let dry_mix = (1.0 - wet * 0.38).max(0.5);
        let pre_l = (dry * dry_mix + wet_l * wet) * self.smooth_gain;
        let pre_r = (dry * dry_mix + wet_r * wet) * self.smooth_gain;

        // 4. Transparent safety limiter protects ears from spikes or feedback.
        let (out_l, clip_l) = self.limiter.process(pre_l);
        let (out_r, clip_r) = self.limiter.process(pre_r);

        (out_l, out_r, clip_l || clip_r)
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.compressor.gain_reduction_db()
    }
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::PresetId;
    use std::f32::consts::PI;

    #[test]
    fn silence_stays_silent() {
        let params = VocalParams::for_preset(PresetId::StudioBooth);
        let mut chain = VocalChain::new(48_000.0, params);
        for _ in 0..4800 {
            let (l, r, clipped) = chain.process_sample(0.0, &params);
            assert_eq!(l, 0.0);
            assert_eq!(r, 0.0);
            assert!(!clipped);
        }
    }

    #[test]
    fn limiter_clamps_extreme_spikes_and_nans() {
        let params = VocalParams::for_preset(PresetId::RawDirect);
        let mut chain = VocalChain::new(48_000.0, params);

        let (l, r, clipped) = chain.process_sample(15.0, &params);
        assert!(l.abs() <= 0.961);
        assert!(r.abs() <= 0.961);
        assert!(clipped);

        let (nl, nr, _) = chain.process_sample(f32::NAN, &params);
        assert!(nl.is_finite());
        assert!(nr.is_finite());
    }

    #[test]
    fn reverb_produces_stereo_tail_after_impulse() {
        let params = VocalParams::for_preset(PresetId::ConcertHall);
        let mut chain = VocalChain::new(48_000.0, params);

        // Feed a short 25ms vocal-range tone burst so gate opens and reverb builds.
        for i in 0..1200 {
            let s = 0.45 * (2.0 * PI * 440.0 * (i as f32) / 48_000.0).sin();
            chain.process_sample(s, &params);
        }

        // Feed silence and measure the reverb tail energy + stereo decorrelation.
        let mut tail_energy = 0.0_f32;
        let mut stereo_diff = 0.0_f32;
        for _ in 0..12_000 {
            let (l, r, _) = chain.process_sample(0.0, &params);
            tail_energy += l * l + r * r;
            stereo_diff += (l - r).abs();
        }
        assert!(tail_energy > 0.5, "expected audible reverb tail, got {tail_energy}");
        assert!(stereo_diff > 0.1, "expected stereo width in reverb tail, got {stereo_diff}");
    }

    #[test]
    fn gate_attenuates_low_noise_floor() {
        let mut params = VocalParams::for_preset(PresetId::RawDirect);
        params.gate_threshold_db = -30.0;
        let mut chain = VocalChain::new(48_000.0, params);

        // -50 dBFS noise signal (~0.00316 amplitude) should be pushed down near gate floor.
        let mut max_out = 0.0_f32;
        for i in 0..24_000 {
            let s = 0.003 * (2.0 * PI * 300.0 * (i as f32) / 48_000.0).sin();
            let (l, _, _) = chain.process_sample(s, &params);
            if i > 16_000 {
                max_out = max_out.max(l.abs());
            }
        }
        assert!(
            max_out < 0.0005,
            "expected noise gate to attenuate -50dB hum, max_out={max_out}"
        );
    }

    #[test]
    fn hpf_attenuates_sub_bass_rumble() {
        let mut params = VocalParams::for_preset(PresetId::StudioBooth);
        params.reverb_mix = 0.0;
        params.gate_threshold_db = -65.0;
        params.voice_gain_db = 0.0;
        let mut chain = VocalChain::new(48_000.0, params);

        // Compare 25 Hz rumble vs 1000 Hz vocal tone.
        let mut low_rms = 0.0_f32;
        for i in 0..16_000 {
            let s = 0.1 * (2.0 * PI * 25.0 * (i as f32) / 48_000.0).sin();
            let (l, _, _) = chain.process_sample(s, &params);
            if i >= 8_000 {
                low_rms += l * l;
            }
        }

        let mut chain_mid = VocalChain::new(48_000.0, params);
        let mut mid_rms = 0.0_f32;
        for i in 0..16_000 {
            let s = 0.1 * (2.0 * PI * 1000.0 * (i as f32) / 48_000.0).sin();
            let (l, _, _) = chain_mid.process_sample(s, &params);
            if i >= 8_000 {
                mid_rms += l * l;
            }
        }

        assert!(
            low_rms < mid_rms * 0.05,
            "expected 25Hz rumble to be strongly attenuated vs 1kHz (low={low_rms}, mid={mid_rms})"
        );
    }
}
