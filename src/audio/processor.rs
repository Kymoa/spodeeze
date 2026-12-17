//! Enveloppe d'une source rodio : applique l'égaliseur puis copie le signal pour le visualiseur.

use super::eq::{EqShared, Equalizer};
use super::tap::SampleTap;
use rodio::source::SeekError;
use rodio::{ChannelCount, Sample, SampleRate, Source};
use std::sync::Arc;
use std::time::Duration;

pub struct Processed<S: Source> {
    inner: S,
    eq: Equalizer,
    tap: Arc<SampleTap>,
    channels: usize,
    channel: usize,
    acc: f32,
}

impl<S: Source> Processed<S> {
    pub fn new(inner: S, eq: Arc<EqShared>, tap: Arc<SampleTap>) -> Self {
        let channels = inner.channels().get() as usize;
        let rate = inner.sample_rate().get();
        tap.set_sample_rate(rate);
        Self {
            eq: Equalizer::new(eq, rate, channels),
            inner,
            tap,
            channels: channels.max(1),
            channel: 0,
            acc: 0.0,
        }
    }
}

impl<S: Source> Iterator for Processed<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        let x = self.inner.next()?;
        let y = self.eq.process(self.channel, x);
        self.acc += y;
        self.channel += 1;
        if self.channel >= self.channels {
            // Une trame complète : on envoie sa moyenne (mono) au visualiseur.
            self.tap.push(self.acc / self.channels as f32);
            self.acc = 0.0;
            self.channel = 0;
        }
        Some(y)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Processed<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    // Indispensable : sans cela, le déplacement dans le morceau ne fonctionnerait plus.
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.channel = 0;
        self.acc = 0.0;
        Ok(())
    }
}
