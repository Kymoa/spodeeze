//! Copie sans verrou des derniers échantillons joués (mono), lue par le visualiseur.
//! Un seul écrivain (le thread audio) ; la lecture peut être légèrement incohérente, ce qui
//! est sans importance pour un affichage.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

pub const TAP_LEN: usize = 8192;

pub struct SampleTap {
    buf: Vec<AtomicU32>,
    write: AtomicUsize,
    sample_rate: AtomicU32,
}

impl SampleTap {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            buf: (0..TAP_LEN).map(|_| AtomicU32::new(0)).collect(),
            write: AtomicUsize::new(0),
            sample_rate: AtomicU32::new(44100),
        })
    }

    pub fn push(&self, sample: f32) {
        let w = self.write.load(Ordering::Relaxed);
        self.buf[w % TAP_LEN].store(sample.to_bits(), Ordering::Relaxed);
        self.write.store(w.wrapping_add(1), Ordering::Release);
    }

    pub fn set_sample_rate(&self, rate: u32) {
        self.sample_rate.store(rate.max(1), Ordering::Relaxed);
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed)
    }

    /// Remplit `out` avec les derniers échantillons, du plus ancien au plus récent
    /// (début complété par du silence si pas assez de données). `out.len()` <= `TAP_LEN`.
    pub fn snapshot(&self, out: &mut [f32]) {
        let n = out.len().min(TAP_LEN);
        let end = self.write.load(Ordering::Acquire);
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = if i < n && end + i >= n {
                f32::from_bits(self.buf[(end + i - n) % TAP_LEN].load(Ordering::Relaxed))
            } else {
                0.0
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instantane_ordonne_du_plus_ancien_au_plus_recent() {
        let tap = SampleTap::new();
        for i in 1..=5 {
            tap.push(i as f32);
        }
        let mut out = [9.0; 3];
        tap.snapshot(&mut out);
        assert_eq!(out, [3.0, 4.0, 5.0]);
    }

    #[test]
    fn debut_complete_par_du_silence() {
        let tap = SampleTap::new();
        tap.push(1.0);
        tap.push(2.0);
        let mut out = [9.0; 4];
        tap.snapshot(&mut out);
        assert_eq!(out, [0.0, 0.0, 1.0, 2.0]);
    }

    #[test]
    fn bouclage_du_tampon() {
        let tap = SampleTap::new();
        for i in 0..(TAP_LEN + 10) {
            tap.push(i as f32);
        }
        let mut out = [0.0; 2];
        tap.snapshot(&mut out);
        assert_eq!(out, [(TAP_LEN + 8) as f32, (TAP_LEN + 9) as f32]);
    }
}
