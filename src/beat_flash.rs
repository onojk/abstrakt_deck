//! Beat flash on details only (the explosion sparks).
//!
//! Driven by the tempo/PLL beat clock (phase in [0,1) from TempoTracker), not
//! raw onsets, so it locks to the groove. Each trigger picks a subset of
//! sparks by hash(spark id, trigger index); the envelope is a fast-attack
//! (~10 ms) exponential-decay ADSR. Skin, background, halos and distortion are
//! never touched — only the spark quads (and, faintly, their ghost) brighten.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum FlashMode {
    /// Hash-picked subset each trigger (chase feel).
    #[default]
    Random,
    /// Groups A/B on odd/even triggers.
    Alternating,
    /// A band of the subset width travels across the panel each trigger.
    Sweep,
    /// Every spark, lower intensity (accent only).
    All,
}

impl FlashMode {
    pub const ALL: [FlashMode; 4] = [FlashMode::Random, FlashMode::Alternating, FlashMode::Sweep, FlashMode::All];
    pub fn name(self) -> &'static str {
        match self {
            FlashMode::Random      => "Random subset",
            FlashMode::Alternating => "Alternating groups",
            FlashMode::Sweep       => "Sweep",
            FlashMode::All         => "All (accent)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum FlashSync {
    #[default]
    Beat,
    HalfBeat,
    Bar,
}

impl FlashSync {
    pub const ALL: [FlashSync; 3] = [FlashSync::Beat, FlashSync::HalfBeat, FlashSync::Bar];
    pub fn name(self) -> &'static str {
        match self { FlashSync::Beat => "Beat", FlashSync::HalfBeat => "Half-beat", FlashSync::Bar => "Bar" }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BeatFlashParams {
    pub enabled:         bool,
    /// Fraction of sparks per trigger (0..1).
    pub subset:          f32,
    pub mode:            FlashMode,
    pub intensity:       f32,
    /// Decay time constant, seconds.
    pub decay:           f32,
    /// Extra size + strength on the downbeat (bar start).
    pub downbeat_accent: f32,
    pub sync:            FlashSync,
    pub white_core:      bool,
    /// Strength of the echo on the ghost copies (rides the ghost feedback).
    pub ghost_echo:      f32,
}

impl Default for BeatFlashParams {
    fn default() -> Self {
        Self {
            enabled: true, subset: 0.25, mode: FlashMode::Random, intensity: 1.0,
            decay: 0.22, downbeat_accent: 1.0, sync: FlashSync::Beat, white_core: true,
            ghost_echo: 0.3,
        }
    }
}

impl BeatFlashParams {
    pub fn randomize(&mut self, rng: &mut impl rand::Rng) {
        self.mode      = FlashMode::ALL[rng.gen_range(0..FlashMode::ALL.len())];
        self.subset    = rng.gen_range(0.15..0.4);
        self.intensity = rng.gen_range(0.6..1.2);
        self.decay     = rng.gen_range(0.15..0.3);
        self.sync      = if rng.gen_bool(0.7) { FlashSync::Beat }
                         else if rng.gen_bool(0.5) { FlashSync::HalfBeat } else { FlashSync::Bar };
    }
}

/// Beats per bar for downbeats (no meter detection exists; 4/4 assumed).
const BEATS_PER_BAR: u64 = 4;
const ATTACK_S: f32 = 0.010;

/// Turns the PLL phase into flash triggers + an ADSR envelope.
#[derive(Debug, Clone, Default)]
pub struct BeatClock {
    prev_phase: Option<f32>,
    beat_index: u64,
    trigger_index: u64,
    downbeat: bool,
    since: f32,
    triggered: bool,
}

impl BeatClock {
    pub fn reset(&mut self) { *self = Self::default(); }

    /// `phase` = PLL beat phase when tempo is confidently locked, else None
    /// (no music → no flash). Deterministic in `dt`.
    pub fn step(&mut self, phase: Option<f32>, dt: f32, sync: FlashSync) {
        self.since += dt.max(0.0);
        let Some(ph) = phase else {
            self.prev_phase = None;
            self.triggered = false;
            return;
        };
        if let Some(prev) = self.prev_phase {
            let wrapped = ph < prev - 0.5;                 // new beat
            let half = !wrapped && prev < 0.5 && ph >= 0.5; // half-beat
            if wrapped { self.beat_index += 1; }
            let fire = match sync {
                FlashSync::Beat     => wrapped,
                FlashSync::HalfBeat => wrapped || half,
                FlashSync::Bar      => wrapped && self.beat_index % BEATS_PER_BAR == 0,
            };
            if fire {
                self.trigger_index += 1;
                self.downbeat = wrapped && self.beat_index % BEATS_PER_BAR == 0;
                self.since = 0.0;
                self.triggered = true;
            }
        }
        self.prev_phase = Some(ph);
    }

    /// Current envelope 0..1 (fast attack, exponential decay).
    pub fn envelope(&self, decay: f32) -> f32 {
        if !self.triggered { return 0.0; }
        let a = (self.since / ATTACK_S).min(1.0);
        a * (-(self.since - ATTACK_S).max(0.0) / decay.max(0.02)).exp()
    }

    pub fn trigger_index(&self) -> u64 { self.trigger_index }
    pub fn is_downbeat(&self) -> bool { self.downbeat }
}

fn hash01(a: u32, b: u64) -> f32 {
    let mut x = (a as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 31; x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9); x ^= x >> 29;
    (x >> 40) as f32 / (1u64 << 24) as f32
}

/// Flash amount for one spark (0 = untouched).
pub fn spark_flash(p: &BeatFlashParams, clock: &BeatClock, id: u32, uv_x: f32) -> f32 {
    if !p.enabled { return 0.0; }
    let env = clock.envelope(p.decay);
    if env <= 0.001 { return 0.0; }
    let trig = clock.trigger_index();
    let down = clock.is_downbeat();
    let sub = (p.subset * if down { 1.0 + 0.6 * p.downbeat_accent } else { 1.0 }).clamp(0.0, 1.0);
    let selected = match p.mode {
        FlashMode::Random      => hash01(id, trig) < sub,
        FlashMode::Alternating => ((hash01(id, 0) < 0.5) as u64 + trig) % 2 == 0,
        FlashMode::Sweep => {
            let bands = (1.0 / sub.max(0.05)).ceil();
            let band = (trig as f32 % bands) / bands;
            let x = uv_x.clamp(0.0, 0.9999);
            x >= band && x < band + 1.0 / bands
        }
        FlashMode::All => true,
    };
    if !selected { return 0.0; }
    let mut amp = p.intensity * if down { 1.0 + 0.5 * p.downbeat_accent } else { 1.0 };
    if p.mode == FlashMode::All { amp *= 0.6; }
    env * amp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_beats(clock: &mut BeatClock, beats: usize, sync: FlashSync) -> Vec<u64> {
        // 120 bpm at 60 fps: phase advances 1/30 per frame.
        let mut fired = vec![];
        let mut ph = 0.0f32;
        for _ in 0..beats * 30 {
            let before = clock.trigger_index();
            clock.step(Some(ph), 1.0 / 60.0, sync);
            if clock.trigger_index() != before { fired.push(clock.trigger_index()); }
            ph = (ph + 1.0 / 30.0).fract();
        }
        fired
    }

    #[test]
    fn locks_to_beat_and_half_beat_and_bar() {
        assert_eq!(run_beats(&mut BeatClock::default(), 8, FlashSync::Beat).len(), 7);
        assert_eq!(run_beats(&mut BeatClock::default(), 8, FlashSync::HalfBeat).len(), 15);
        // 9 beats of phase = 8 wraps → bar lines at beats 4 and 8.
        assert_eq!(run_beats(&mut BeatClock::default(), 9, FlashSync::Bar).len(), 2);
    }

    #[test]
    fn no_music_no_flash() {
        let mut c = BeatClock::default();
        for _ in 0..200 { c.step(None, 1.0 / 60.0, FlashSync::Beat); }
        assert_eq!(spark_flash(&BeatFlashParams::default(), &c, 1, 0.5), 0.0);
    }

    #[test]
    fn different_subsets_each_beat() {
        let p = BeatFlashParams::default();
        let mut c = BeatClock::default();
        let mut sets = vec![];
        let mut ph = 0.0f32;
        for f in 0..30 * 6 {
            c.step(Some(ph), 1.0 / 60.0, FlashSync::Beat);
            ph = (ph + 1.0 / 30.0).fract();
            // Sample 3 frames (50 ms) after each beat — past the 10 ms attack.
            if c.trigger_index() > 0 && f % 30 == 3 {
                let set: Vec<u32> = (0..200).filter(|&id| spark_flash(&p, &c, id, 0.5) > 0.0).collect();
                sets.push(set);
            }
        }
        assert!(sets.len() >= 3);
        for s in &sets { assert!(s.len() > 20 && s.len() < 110, "subset ~25-40%: {}", s.len()); }
        assert_ne!(sets[0], sets[1]);
        assert_ne!(sets[1], sets[2]);
    }

    #[test]
    fn envelope_attacks_fast_and_decays() {
        let mut c = BeatClock::default();
        c.step(Some(0.9), 0.0, FlashSync::Beat);
        c.step(Some(0.01), 0.0, FlashSync::Beat);
        assert!(c.envelope(0.22) < 0.01);
        c.step(Some(0.02), 0.010, FlashSync::Beat);
        assert!(c.envelope(0.22) > 0.95);
        c.step(Some(0.3), 0.5, FlashSync::Beat);
        assert!(c.envelope(0.22) < 0.15);
    }
}
