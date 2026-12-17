//! Égalisation du volume entre morceaux : gain propre à chaque piste.
//!
//! On lit d'abord les étiquettes ReplayGain du fichier. Sans étiquette, on mesure le niveau
//! moyen (RMS) du début du morceau et on le ramène vers un niveau cible, sans jamais saturer.

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use rodio::{Decoder, Source};
use std::fs::File;

/// Niveau RMS visé, en dBFS.
const TARGET_DB: f32 = -18.0;
/// Durée analysée au début du morceau.
const ANALYSE_SECS: f32 = 90.0;
const MIN_GAIN: f32 = 0.25;
const MAX_GAIN: f32 = 2.0;

/// Gain (multiplicateur linéaire) lu dans les étiquettes ReplayGain, ex. « -6.54 dB ».
pub fn tag_gain(path: &str) -> Option<f32> {
    let tagged = lofty::read_from_path(path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let raw = tag.get_string(ItemKey::ReplayGainTrackGain)?;
    let db: f32 = raw.trim().trim_end_matches("dB").trim_end_matches("db").trim().parse().ok()?;
    Some(db_to_linear(db).clamp(MIN_GAIN, MAX_GAIN))
}

/// Mesure le niveau du début du morceau et en déduit un gain.
pub fn analyse(path: &str) -> Option<f32> {
    let file = File::open(path).ok()?;
    let source = Decoder::try_from(file).ok()?;
    let rate = source.sample_rate().get() as f32;
    let channels = source.channels().get() as f32;
    let max_samples = (ANALYSE_SECS * rate * channels) as usize;
    let mut sum = 0.0f64;
    let mut peak = 0.0f32;
    let mut n = 0usize;
    for s in source.take(max_samples) {
        sum += (s as f64) * (s as f64);
        peak = peak.max(s.abs());
        n += 1;
    }
    gain_from_levels(sum, n, peak)
}

/// Calcul pur : somme des carrés, nombre d'échantillons et crête → gain.
pub fn gain_from_levels(sum_squares: f64, count: usize, peak: f32) -> Option<f32> {
    if count < 1000 {
        return None;
    }
    let rms = (sum_squares / count as f64).sqrt() as f32;
    if rms < 1e-4 {
        return None; // silence
    }
    let rms_db = 20.0 * rms.log10();
    let mut gain = db_to_linear(TARGET_DB - rms_db).clamp(MIN_GAIN, MAX_GAIN);
    if peak > 0.0 {
        gain = gain.min(0.98 / peak); // ne jamais saturer
    }
    Some(gain)
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morceau_trop_fort_est_baisse() {
        // RMS ≈ 0,5 (-6 dB) : il faut baisser d'environ 12 dB.
        let g = gain_from_levels(0.25 * 100_000.0, 100_000, 0.6).unwrap();
        assert!((MIN_GAIN..0.5).contains(&g), "{g}");
    }

    #[test]
    fn morceau_faible_est_remonte_sans_saturer() {
        // RMS ≈ 0,05, crête 0,4 : remonté, mais pas au-delà de 0,98 / 0,4.
        let g = gain_from_levels(0.0025 * 100_000.0, 100_000, 0.4).unwrap();
        assert!(g > 1.0 && g <= 0.98 / 0.4 + 1e-4, "{g}");
    }

    #[test]
    fn silence_ou_trop_court_ne_donne_rien() {
        assert!(gain_from_levels(0.0, 100_000, 0.0).is_none());
        assert!(gain_from_levels(10.0, 10, 1.0).is_none());
    }
}
