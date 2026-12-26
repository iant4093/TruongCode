//! A single optional AAC track for an already selected local movie.
//! One to two channels and at most 120 s at 48 kHz, stored as stereo i16.
//! Unknown layouts and mismatched durations are silently omitted.
use std::{sync::Arc, time::Duration};
use symphonia::core::{
    codecs::audio::{well_known::CODEC_ID_AAC, AudioDecoder},
    formats::Track,
    packet::Packet,
};

#[derive(PartialEq)]
pub(in crate::tui) struct Soundtrack {
    pub(in crate::tui) rate: u32,
    pub(in crate::tui) frames: Vec<[i16; 2]>,
}

pub(super) struct Decoder {
    track: u32,
    decoder: Box<dyn AudioDecoder>,
    pcm: Soundtrack,
    channels: usize,
}

impl Decoder {
    pub(super) fn new(track: &Track) -> Option<Self> {
        let params = track.codec_params.as_ref()?.audio()?;
        if params.codec != CODEC_ID_AAC {
            return None;
        }
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &Default::default())
            .ok()?;
        let params = decoder.codec_params();
        let rate = params.sample_rate?;
        let channels = params.channels.as_ref()?.count();
        if !(8_000..=48_000).contains(&rate) || !(1..=2).contains(&channels) {
            return None;
        }
        Some(Self {
            track: track.id,
            decoder,
            pcm: Soundtrack {
                rate,
                frames: Vec::new(),
            },
            channels,
        })
    }

    pub(super) fn consume(&mut self, packet: &Packet) -> Option<()> {
        if packet.track_id != self.track {
            return Some(());
        }
        if packet.data.len() > 64 * 1024 {
            return None;
        }
        let buffer = self.decoder.decode(packet).ok()?;
        if buffer.spec().rate() != self.pcm.rate
            || buffer.spec().channels().count() != self.channels
            || buffer.frames() > 2048
            || buffer.samples_interleaved() != buffer.frames() * self.channels
        {
            return None;
        }
        let mut samples = [0i16; 4096];
        let data = samples.get_mut(..buffer.samples_interleaved())?;
        buffer.copy_to_slice_interleaved(&mut *data);
        let len = buffer.frames();
        if self.pcm.frames.len().checked_add(len)?
            > self.pcm.rate as usize * (super::MAX_VIDEO.as_secs() as usize + 1)
        {
            return None;
        }
        self.pcm.frames.try_reserve(len).ok()?;
        self.pcm.frames.extend(
            data.chunks_exact(self.channels)
                .map(|channels| [channels[0], channels[self.channels - 1]]),
        );
        Some(())
    }

    pub(super) fn finish(mut self, duration: Duration) -> Option<Arc<Soundtrack>> {
        let rate = self.pcm.rate;
        let end = ((duration.as_nanos() * u128::from(rate)) / 1_000_000_000) as usize;
        if end == 0 || self.pcm.frames.is_empty() || self.pcm.frames.len().abs_diff(end) > 2048 {
            return None;
        }
        self.pcm.frames.truncate(end);
        Some(Arc::new(self.pcm))
    }
}
