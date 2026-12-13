use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetId {
    StudioBooth,
    AcappellaRoom,
    ConcertHall,
    RawDirect,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VocalParams {
    pub preset: PresetId,
    /// Output vocal level in dB (-24.0 to +12.0).
    pub voice_gain_db: f32,
    /// Wet reverb blend (0.0 to 0.75).
    pub reverb_mix: f32,
    /// Noise gate threshold in dB (-65.0 to -18.0). Values <= -64.0 disable the gate.
    pub gate_threshold_db: f32,
    /// Enables high-pass filter, vocal leveling compressor, and presence/air EQ.
    pub polish_enabled: bool,
    /// Reverb decay / room size (0.20 to 0.92).
    pub room_size: f32,
    /// Reverb high-frequency damping (0.10 to 0.85).
    pub room_damping: f32,
    /// Reverb pre-delay in ms (0.0 to 50.0) to keep dry consonants clear.
    pub pre_delay_ms: f32,
    /// Stereo spread of the reverb tail (0.0 to 1.0).
    pub stereo_width: f32,
}

impl Default for VocalParams {
    fn default() -> Self {
        Self::for_preset(PresetId::StudioBooth)
    }
}

impl VocalParams {
    pub fn for_preset(preset: PresetId) -> Self {
        match preset {
            PresetId::StudioBooth => Self {
                preset,
                voice_gain_db: 1.5,
                reverb_mix: 0.18,
                gate_threshold_db: -48.0,
                polish_enabled: true,
                room_size: 0.50,
                room_damping: 0.56,
                pre_delay_ms: 18.0,
                stereo_width: 0.75,
            },
            PresetId::AcappellaRoom => Self {
                preset,
                voice_gain_db: 2.0,
                reverb_mix: 0.28,
                gate_threshold_db: -50.0,
                polish_enabled: true,
                room_size: 0.68,
                room_damping: 0.36,
                pre_delay_ms: 24.0,
                stereo_width: 0.90,
            },
            PresetId::ConcertHall => Self {
                preset,
                voice_gain_db: 2.0,
                reverb_mix: 0.40,
                gate_threshold_db: -48.0,
                polish_enabled: true,
                room_size: 0.84,
                room_damping: 0.26,
                pre_delay_ms: 34.0,
                stereo_width: 1.0,
            },
            PresetId::RawDirect => Self {
                preset,
                voice_gain_db: 0.0,
                reverb_mix: 0.0,
                gate_threshold_db: -65.0,
                polish_enabled: false,
                room_size: 0.35,
                room_damping: 0.50,
                pre_delay_ms: 0.0,
                stereo_width: 0.50,
            },
        }
    }

    pub fn clamped(mut self) -> Self {
        self.voice_gain_db = self.voice_gain_db.clamp(-24.0, 12.0);
        self.reverb_mix = self.reverb_mix.clamp(0.0, 0.75);
        self.gate_threshold_db = self.gate_threshold_db.clamp(-65.0, -18.0);
        self.room_size = self.room_size.clamp(0.20, 0.92);
        self.room_damping = self.room_damping.clamp(0.10, 0.85);
        self.pre_delay_ms = self.pre_delay_ms.clamp(0.0, 50.0);
        self.stereo_width = self.stereo_width.clamp(0.0, 1.0);
        self
    }
}

/// Lock-free parameter store shared between the UI thread and real-time audio callbacks.
pub struct AtomicParams {
    voice_gain_db: AtomicU32,
    reverb_mix: AtomicU32,
    gate_threshold_db: AtomicU32,
    polish_enabled: AtomicBool,
    room_size: AtomicU32,
    room_damping: AtomicU32,
    pre_delay_ms: AtomicU32,
    stereo_width: AtomicU32,
    preset: AtomicU32,
}

impl AtomicParams {
    pub fn new(initial: VocalParams) -> Self {
        let p = initial.clamped();
        Self {
            voice_gain_db: AtomicU32::new(p.voice_gain_db.to_bits()),
            reverb_mix: AtomicU32::new(p.reverb_mix.to_bits()),
            gate_threshold_db: AtomicU32::new(p.gate_threshold_db.to_bits()),
            polish_enabled: AtomicBool::new(p.polish_enabled),
            room_size: AtomicU32::new(p.room_size.to_bits()),
            room_damping: AtomicU32::new(p.room_damping.to_bits()),
            pre_delay_ms: AtomicU32::new(p.pre_delay_ms.to_bits()),
            stereo_width: AtomicU32::new(p.stereo_width.to_bits()),
            preset: AtomicU32::new(preset_to_u32(p.preset)),
        }
    }

    pub fn store(&self, params: VocalParams) {
        let p = params.clamped();
        self.voice_gain_db
            .store(p.voice_gain_db.to_bits(), Ordering::Relaxed);
        self.reverb_mix
            .store(p.reverb_mix.to_bits(), Ordering::Relaxed);
        self.gate_threshold_db
            .store(p.gate_threshold_db.to_bits(), Ordering::Relaxed);
        self.polish_enabled
            .store(p.polish_enabled, Ordering::Relaxed);
        self.room_size
            .store(p.room_size.to_bits(), Ordering::Relaxed);
        self.room_damping
            .store(p.room_damping.to_bits(), Ordering::Relaxed);
        self.pre_delay_ms
            .store(p.pre_delay_ms.to_bits(), Ordering::Relaxed);
        self.stereo_width
            .store(p.stereo_width.to_bits(), Ordering::Relaxed);
        self.preset
            .store(preset_to_u32(p.preset), Ordering::Relaxed);
    }

    pub fn load(&self) -> VocalParams {
        VocalParams {
            preset: u32_to_preset(self.preset.load(Ordering::Relaxed)),
            voice_gain_db: f32::from_bits(self.voice_gain_db.load(Ordering::Relaxed)),
            reverb_mix: f32::from_bits(self.reverb_mix.load(Ordering::Relaxed)),
            gate_threshold_db: f32::from_bits(self.gate_threshold_db.load(Ordering::Relaxed)),
            polish_enabled: self.polish_enabled.load(Ordering::Relaxed),
            room_size: f32::from_bits(self.room_size.load(Ordering::Relaxed)),
            room_damping: f32::from_bits(self.room_damping.load(Ordering::Relaxed)),
            pre_delay_ms: f32::from_bits(self.pre_delay_ms.load(Ordering::Relaxed)),
            stereo_width: f32::from_bits(self.stereo_width.load(Ordering::Relaxed)),
        }
    }
}

fn preset_to_u32(preset: PresetId) -> u32 {
    match preset {
        PresetId::StudioBooth => 0,
        PresetId::AcappellaRoom => 1,
        PresetId::ConcertHall => 2,
        PresetId::RawDirect => 3,
    }
}

fn u32_to_preset(val: u32) -> PresetId {
    match val {
        1 => PresetId::AcappellaRoom,
        2 => PresetId::ConcertHall,
        3 => PresetId::RawDirect,
        _ => PresetId::StudioBooth,
    }
}
