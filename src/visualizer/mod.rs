//! Visualiseur : analyse fréquentielle (RustFFT) et construction des tracés.
//! Fonctions pures, testables sans interface ni audio.

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;

pub const FFT_SIZE: usize = 2048;
/// Nombre de bandes de fréquences calculées (les barres en affichent la moitié).
pub const BANDS: usize = 64;
const FREQ_LOW: f32 = 40.0;
const FREQ_HIGH: f32 = 16000.0;
/// Plancher d'affichage : -70 dB = barre vide.
const FLOOR_DB: f32 = -70.0;

pub struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    window_sum: f32,
    buf: Vec<Complex<f32>>,
}

impl Analyzer {
    pub fn new() -> Self {
        let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        // Fenêtre de Hann : limite les fuites spectrales.
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (FFT_SIZE as f32 - 1.0)).cos())
            .collect();
        let window_sum = window.iter().sum();
        Self { fft, window, window_sum, buf: vec![Complex::new(0.0, 0.0); FFT_SIZE] }
    }

    /// Niveaux (0.0 à 1.0) de `count` bandes espacées logarithmiquement de 40 Hz à 16 kHz.
    /// `samples` : jusqu'à `FFT_SIZE` échantillons mono récents.
    pub fn bands(&mut self, samples: &[f32], sample_rate: u32, count: usize) -> Vec<f32> {
        for (i, c) in self.buf.iter_mut().enumerate() {
            let s = samples.get(i).copied().unwrap_or(0.0);
            *c = Complex::new(s * self.window[i], 0.0);
        }
        self.fft.process(&mut self.buf);

        // Amplitude : une sinusoïde d'amplitude 1 donne ~1 dans son bin.
        let norm = 2.0 / self.window_sum;
        let half = FFT_SIZE / 2;
        let sr = sample_rate.max(1) as f32;
        let high = FREQ_HIGH.min(sr / 2.0 * 0.95);
        let bin_of = |f: f32| f * FFT_SIZE as f32 / sr;

        (0..count)
            .map(|j| {
                let f0 = FREQ_LOW * (high / FREQ_LOW).powf(j as f32 / count as f32);
                let f1 = FREQ_LOW * (high / FREQ_LOW).powf((j + 1) as f32 / count as f32);
                let start = (bin_of(f0).floor() as usize).min(half - 1);
                let end = (bin_of(f1).ceil() as usize).clamp(start + 1, half);
                let peak = self.buf[start..end]
                    .iter()
                    .map(|c| c.norm() * norm)
                    .fold(0.0f32, f32::max);
                let db = 20.0 * peak.max(1e-6).log10();
                ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
            })
            .collect()
    }
}

/// Lissage : montée immédiate, descente progressive (effet « retombée » des barres).
pub fn smooth(prev: f32, new: f32) -> f32 {
    (prev * 0.88).max(new)
}

/// Regroupe les bandes par paires (max) : 64 -> 32 barres.
pub fn halve(levels: &[f32]) -> Vec<f32> {
    levels.chunks(2).map(|c| c.iter().copied().fold(0.0, f32::max)).collect()
}

fn pt(x: f32, y: f32) -> String {
    format!("{x:.1} {y:.1}")
}

/// Aire sous le spectre, dans un cadre `w` x `h`.
pub fn spectrum_path(levels: &[f32], w: f32, h: f32) -> String {
    if levels.len() < 2 {
        return String::new();
    }
    let step = w / (levels.len() - 1) as f32;
    let mut s = format!("M {}", pt(0.0, h));
    for (i, l) in levels.iter().enumerate() {
        s.push_str(&format!(" L {}", pt(i as f32 * step, h - l * h * 0.95)));
    }
    s.push_str(&format!(" L {} Z", pt(w, h)));
    s
}

/// Forme d'onde : `points` points choisis régulièrement parmi les échantillons.
pub fn wave_path(samples: &[f32], w: f32, h: f32, points: usize) -> String {
    if samples.len() < 2 || points < 2 {
        return String::new();
    }
    let step = samples.len() as f32 / points as f32;
    let mut s = String::new();
    for p in 0..points {
        let v = samples[((p as f32 * step) as usize).min(samples.len() - 1)];
        let y = h / 2.0 - (v * 1.6).clamp(-1.0, 1.0) * h / 2.0 * 0.95;
        s.push_str(if p == 0 { "M " } else { " L " });
        s.push_str(&pt(p as f32 * w / (points - 1) as f32, y));
    }
    s
}

/// Visualisation circulaire (symétrique gauche/droite), dans un carré de côté `size`.
pub fn circle_path(levels: &[f32], size: f32) -> String {
    if levels.is_empty() {
        return String::new();
    }
    let mirrored: Vec<f32> = levels.iter().chain(levels.iter().rev()).copied().collect();
    let c = size / 2.0;
    let (r0, r1) = (size * 0.2, size * 0.47);
    let n = mirrored.len();
    let mut s = String::new();
    for (i, l) in mirrored.iter().enumerate() {
        let a = 2.0 * PI * i as f32 / n as f32 - PI / 2.0;
        let r = r0 + (r1 - r0) * l;
        s.push_str(if i == 0 { "M " } else { " L " });
        s.push_str(&pt(c + r * a.cos(), c + r * a.sin()));
    }
    s.push_str(" Z");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, amp: f32, sr: f32) -> Vec<f32> {
        (0..FFT_SIZE).map(|n| amp * (2.0 * PI * freq * n as f32 / sr).sin()).collect()
    }

    #[test]
    fn silence_donne_zero_partout() {
        let mut a = Analyzer::new();
        let b = a.bands(&vec![0.0; FFT_SIZE], 44100, BANDS);
        assert_eq!(b.len(), BANDS);
        assert!(b.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn sinusoide_1khz_allume_la_bonne_bande() {
        let mut a = Analyzer::new();
        let b = a.bands(&sine(1000.0, 0.5, 44100.0), 44100, 32);
        let best = b.iter().enumerate().max_by(|x, y| x.1.partial_cmp(y.1).unwrap()).unwrap().0;
        // 1 kHz tombe vers la bande 17 sur 32 (échelle log 40 Hz - 16 kHz).
        assert!((16..=18).contains(&best), "bande max : {best}");
        assert!(b[best] > 0.8, "niveau : {}", b[best]);
    }

    #[test]
    fn lissage_monte_vite_et_retombe_lentement() {
        assert_eq!(smooth(0.2, 0.9), 0.9);
        let v = smooth(1.0, 0.0);
        assert!(v > 0.8 && v < 1.0);
    }

    #[test]
    fn regroupement_par_paires() {
        assert_eq!(halve(&[0.1, 0.5, 0.2, 0.0]), vec![0.5, 0.2]);
    }

    #[test]
    fn trace_spectre_ferme_avec_un_point_par_niveau() {
        let p = spectrum_path(&[0.0, 0.5, 1.0], 100.0, 50.0);
        assert!(p.starts_with("M 0.0 50.0"));
        assert!(p.ends_with("Z"));
        assert_eq!(p.matches('L').count(), 4); // 3 niveaux + retour en bas à droite
    }

    #[test]
    fn trace_onde_et_cercle() {
        let w = wave_path(&[0.0, 1.0, -1.0, 0.0], 100.0, 40.0, 4);
        assert_eq!(w.matches('L').count(), 3);
        let c = circle_path(&[0.5; 8], 400.0);
        assert!(c.starts_with("M ") && c.ends_with(" Z"));
        assert_eq!(c.matches('L').count(), 15); // 16 points miroirs
        assert!(spectrum_path(&[], 1.0, 1.0).is_empty());
    }
}
