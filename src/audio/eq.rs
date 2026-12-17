//! Égaliseur graphique 10 bandes : vrais filtres « peaking » (biquad) appliqués au signal.
//! Les réglages sont partagés (atomiques) entre l'interface et le thread audio, sans verrou.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

pub const BANDS: usize = 10;
pub const FREQS: [f32; BANDS] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
pub const LABELS: [&str; BANDS] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
pub const MAX_GAIN_DB: f32 = 12.0;
/// Facteur de qualité : environ une octave de largeur par bande.
const Q: f64 = 1.41;

pub const PRESETS: [(&str, [f32; BANDS]); 8] = [
    ("Neutre", [0.0; BANDS]),
    ("Rock", [4.0, 3.0, 2.0, -1.0, -2.0, -1.0, 2.0, 3.5, 4.0, 4.5]),
    ("Pop", [-1.0, 1.0, 3.0, 4.0, 3.0, 0.0, -1.0, -1.0, 1.0, 2.0]),
    ("Jazz", [3.0, 2.0, 1.0, 2.0, -2.0, -2.0, 0.0, 1.0, 2.0, 3.0]),
    ("Classique", [4.0, 3.0, 2.0, 1.0, -1.0, -1.0, 0.0, 2.0, 3.0, 4.0]),
    ("Basses", [6.0, 5.0, 4.0, 2.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Aigus", [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.5, 4.0, 5.0, 6.0]),
    ("Voix", [-3.0, -2.0, -1.0, 1.0, 3.0, 4.0, 3.0, 1.0, 0.0, -1.0]),
];

/// Index de liste déroulante : 0 = « Personnalisé », sinon préréglage + 1.
pub fn preset_index(gains: &[f32; BANDS]) -> usize {
    PRESETS
        .iter()
        .position(|(_, g)| g.iter().zip(gains).all(|(a, b)| (a - b).abs() < 0.01))
        .map(|i| i + 1)
        .unwrap_or(0)
}

/// `"0.0,1.5,..."` : format de sauvegarde dans les réglages.
pub fn format_gains(gains: &[f32; BANDS]) -> String {
    gains.iter().map(|g| format!("{g:.1}")).collect::<Vec<_>>().join(",")
}

pub fn parse_gains(s: &str) -> Option<[f32; BANDS]> {
    let values: Vec<f32> = s.split(',').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
    let arr: [f32; BANDS] = values.try_into().ok()?;
    Some(arr.map(|g| g.clamp(-MAX_GAIN_DB, MAX_GAIN_DB)))
}

/// Réglages partagés UI <-> audio.
pub struct EqShared {
    enabled: AtomicBool,
    gains: [AtomicU32; BANDS],
    /// Incrémenté à chaque changement : le thread audio recalcule alors ses filtres.
    version: AtomicU32,
}

impl EqShared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            enabled: AtomicBool::new(false),
            gains: std::array::from_fn(|_| AtomicU32::new(0f32.to_bits())),
            version: AtomicU32::new(0),
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn gains(&self) -> [f32; BANDS] {
        std::array::from_fn(|i| f32::from_bits(self.gains[i].load(Ordering::Relaxed)))
    }

    pub fn set_gain(&self, band: usize, db: f32) {
        if band < BANDS {
            self.gains[band].store(db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB).to_bits(), Ordering::Relaxed);
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    pub fn set_gains(&self, gains: &[f32; BANDS]) {
        for (i, g) in gains.iter().enumerate() {
            self.gains[i].store(g.clamp(-MAX_GAIN_DB, MAX_GAIN_DB).to_bits(), Ordering::Relaxed);
        }
        self.version.fetch_add(1, Ordering::Release);
    }
}

#[derive(Clone, Copy)]
struct Coeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Clone, Copy, Default)]
struct State {
    z1: f64,
    z2: f64,
}

/// Filtre « peaking EQ » (Audio EQ Cookbook de R. Bristow-Johnson).
fn peaking(freq: f64, gain_db: f64, fs: f64) -> Coeffs {
    let a = 10f64.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * freq / fs;
    let alpha = w0.sin() / (2.0 * Q);
    let cos = w0.cos();
    let a0 = 1.0 + alpha / a;
    Coeffs {
        b0: (1.0 + alpha * a) / a0,
        b1: (-2.0 * cos) / a0,
        b2: (1.0 - alpha * a) / a0,
        a1: (-2.0 * cos) / a0,
        a2: (1.0 - alpha / a) / a0,
    }
}

/// Traitement échantillon par échantillon, un jeu de filtres par canal.
pub struct Equalizer {
    shared: Arc<EqShared>,
    version: u32,
    was_enabled: bool,
    sample_rate: f64,
    coeffs: [Option<Coeffs>; BANDS],
    state: Vec<[State; BANDS]>,
}

impl Equalizer {
    pub fn new(shared: Arc<EqShared>, sample_rate: u32, channels: usize) -> Self {
        let mut eq = Self {
            version: shared.version.load(Ordering::Acquire),
            shared,
            was_enabled: false,
            sample_rate: sample_rate.max(1) as f64,
            coeffs: [None; BANDS],
            state: vec![[State::default(); BANDS]; channels.max(1)],
        };
        eq.recompute();
        eq
    }

    fn recompute(&mut self) {
        let gains = self.shared.gains();
        for i in 0..BANDS {
            let f = FREQS[i] as f64;
            // Bande neutre ou trop proche de la fréquence de Nyquist : on la saute.
            self.coeffs[i] = if gains[i].abs() < 0.05 || f >= self.sample_rate * 0.45 {
                None
            } else {
                Some(peaking(f, gains[i] as f64, self.sample_rate))
            };
        }
    }

    /// Traite un échantillon du canal `channel`. Désactivé = signal inchangé.
    pub fn process(&mut self, channel: usize, x: f32) -> f32 {
        if !self.shared.enabled() {
            self.was_enabled = false;
            return x;
        }
        if !self.was_enabled {
            // Évite un « clic » dû à des états de filtre périmés à la réactivation.
            for ch in &mut self.state {
                *ch = [State::default(); BANDS];
            }
            self.was_enabled = true;
        }
        let v = self.shared.version.load(Ordering::Acquire);
        if v != self.version {
            self.version = v;
            self.recompute();
        }
        let ch = channel % self.state.len();
        let mut s = x as f64;
        for (c, st) in self.coeffs.iter().zip(self.state[ch].iter_mut()) {
            if let Some(c) = c {
                let y = c.b0 * s + st.z1;
                st.z1 = c.b1 * s - c.a1 * y + st.z2;
                st.z2 = c.b2 * s - c.a2 * y;
                s = y;
            }
        }
        (s as f32).clamp(-1.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rapport d'amplitude (sortie / entrée) d'une sinusoïde `freq` avec un seul réglage actif.
    fn measure(band: usize, gain: f32, freq: f64) -> f64 {
        let shared = EqShared::new();
        shared.set_enabled(true);
        let mut g = [0.0; BANDS];
        g[band] = gain;
        shared.set_gains(&g);
        let mut eq = Equalizer::new(shared, 44100, 1);
        let amp = 0.1;
        let mut peak: f64 = 0.0;
        for n in 0..44100 {
            let x = (amp * (2.0 * PI * freq * n as f64 / 44100.0).sin()) as f32;
            let y = eq.process(0, x) as f64;
            if n > 40000 {
                peak = peak.max(y.abs());
            }
        }
        peak / amp
    }

    #[test]
    fn renforcement_de_12_db_multiplie_environ_par_4() {
        let r = measure(5, 12.0, 1000.0);
        assert!(r > 3.7 && r < 4.2, "rapport mesuré : {r}");
    }

    #[test]
    fn attenuation_de_12_db_divise_environ_par_4() {
        let r = measure(5, -12.0, 1000.0);
        assert!(r > 0.22 && r < 0.28, "rapport mesuré : {r}");
    }

    #[test]
    fn une_bande_ne_touche_pas_les_frequences_eloignees() {
        let r = measure(0, 12.0, 4000.0); // bande 31 Hz, signal à 4 kHz
        assert!(r > 0.95 && r < 1.05, "rapport mesuré : {r}");
    }

    #[test]
    fn desactive_laisse_le_signal_intact() {
        let shared = EqShared::new();
        shared.set_gains(&[12.0; BANDS]);
        let mut eq = Equalizer::new(shared, 44100, 2);
        assert_eq!(eq.process(0, 0.25), 0.25);
        assert_eq!(eq.process(1, -0.5), -0.5);
    }

    #[test]
    fn gains_serialises_et_bornes() {
        let g = [1.5, -2.0, 0.0, 3.0, 0.5, 0.0, 0.0, 0.0, 12.0, -12.0];
        assert_eq!(parse_gains(&format_gains(&g)), Some(g));
        assert_eq!(parse_gains("1,2,3"), None);
        assert_eq!(parse_gains("a,b,c,d,e,f,g,h,i,j"), None);
        assert_eq!(parse_gains("99,0,0,0,0,0,0,0,0,-99").unwrap()[0], MAX_GAIN_DB);
    }

    #[test]
    fn detection_du_prereglage() {
        assert_eq!(preset_index(&[0.0; BANDS]), 1); // Neutre
        assert_eq!(preset_index(&PRESETS[2].1), 3); // Pop
        let mut perso = PRESETS[2].1;
        perso[0] += 1.0;
        assert_eq!(preset_index(&perso), 0);
    }
}
