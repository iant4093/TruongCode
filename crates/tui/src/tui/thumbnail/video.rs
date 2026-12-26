//! Local AVC preview. The only input is one already-approved attachment.
//! A cursor over its bytes cannot follow URLs or external media references.
//! Reduce display-ordered frames directly from YUV into terminal-sized RGB.
use super::{Clip, Decoded, Thumbnail};
use opencode_core::{
    image::decode_base64,
    recording::{validate_recording_bytes, MAX_ENCODED_RECORDING_LEN, MAX_RECORDING_BYTES},
};
use rust_h264::{
    decoder::OrderedDecoder,
    nal::{parse_avcc, parse_avcc_config, parse_sps_info, NalUnitType, SpsInfo},
};
use std::{
    io::Cursor,
    sync::Arc,
    time::{Duration, Instant},
};
use symphonia::{
    core::{
        codecs::video::well_known::{
            extra_data::VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG, CODEC_ID_H264,
        },
        formats::{FormatReader, TrackType},
        io::MediaSourceStream,
    },
    default::formats::IsoMp4Reader,
};

#[path = "video/audio.rs"]
pub(in crate::tui) mod audio;
#[path = "video/color.rs"]
mod color;
#[cfg(test)]
#[path = "video/tests.rs"]
pub(in crate::tui) mod tests;

const INVALID: &str = "Unsupported video";
const LIMIT: &str = "Video exceeds preview limits";
const FRAMES: usize = 480;
const MAX_PIXELS: u64 = 2048 * 1088;
const MAX_WORK: u64 = 1024 * 1024 * 1024;
const MAX_VIDEO: Duration = Duration::from_secs(120);
const MAX_TIME: Duration = Duration::from_secs(12);
type Result<T> = std::result::Result<T, &'static str>;

/// A track may contain many tiny packets or several references to one
/// byte range. Bound the entire read, the packet count and the decoded work.
pub(in crate::tui) fn decode(mime: &str, data: &str, current: impl Fn() -> bool) -> Decoded {
    if !matches!(mime, "video/mp4" | "video/quicktime")
        || data.len() > MAX_ENCODED_RECORDING_LEN
        || !current()
    {
        return Err(INVALID);
    }
    let bytes = decode_base64(data).map_err(|_| INVALID)?;
    decode_bytes(mime, bytes, current)
}

pub(in crate::tui) fn decode_bytes(
    mime: &str,
    bytes: Vec<u8>,
    current: impl Fn() -> bool,
) -> Decoded {
    let started = Instant::now();
    if !matches!(mime, "video/mp4" | "video/quicktime") || !current() {
        return Err(INVALID);
    }
    validate_recording_bytes(mime, &bytes).map_err(|_| INVALID)?;
    inspect_movie(&bytes)?;
    if !current() {
        return Err(LIMIT);
    }
    let input = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut reader = IsoMp4Reader::try_new(input, Default::default()).map_err(|_| INVALID)?;
    if reader.tracks().len() > 8 {
        return Err(LIMIT);
    }
    let track = reader.default_track(TrackType::Video).ok_or(INVALID)?;
    let track_id = track.id;
    let clock = track.time_base.ok_or(INVALID)?;
    let video = track
        .codec_params
        .as_ref()
        .and_then(|codec| codec.video())
        .ok_or(INVALID)?;
    if video.codec != CODEC_ID_H264 {
        return Err(INVALID);
    }
    let config = video
        .extra_data
        .iter()
        .find(|item| item.id == VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG)
        .ok_or(INVALID)?;
    let avc = parse_avcc_config(&config.data).map_err(|_| INVALID)?;
    let [sps] = avc.sps_nals.as_slice() else {
        return Err(INVALID);
    };
    if sps.nal_unit_type != NalUnitType::Sps
        || avc.pps_nals.is_empty()
        || avc.pps_nals.len() > 8
        || avc
            .pps_nals
            .iter()
            .any(|unit| unit.nal_unit_type != NalUnitType::Pps)
        || !matches!(avc.length_size, 1 | 2 | 4)
    {
        return Err(INVALID);
    }
    // Validate the *coded* dimensions and reference surfaces, not merely
    // the (potentially much smaller) container label or cropped dimensions.
    let info = parse_sps_info(sps).map_err(|_| INVALID)?;
    let pixels = check_size(&info)?;
    let mut decoder = OrderedDecoder::<Duration>::with_max_depth(6);
    for nal in avc.sps_nals.iter().chain(&avc.pps_nals) {
        decoder
            .decode_nal_with_meta(nal, Duration::ZERO)
            .map_err(|_| INVALID)?;
    }
    let mut audio = reader
        .default_track(TrackType::Audio)
        .and_then(audio::Decoder::new);
    let length_size = avc.length_size;
    let mut remaining = MAX_RECORDING_BYTES;
    let mut samples = Vec::new();
    let mut duration = Duration::ZERO;
    for _ in 0..16_384 {
        if !current() || started.elapsed() > MAX_TIME {
            return Err(LIMIT);
        }
        let Some(packet) = reader.next_packet().map_err(|_| INVALID)? else {
            if samples.is_empty() {
                return Err(INVALID);
            }
            let soundtrack = audio.and_then(|d| d.finish(duration));
            return render(
                decoder,
                &info,
                length_size,
                samples,
                duration,
                soundtrack,
                || current() && started.elapsed() <= MAX_TIME,
            );
        };
        remaining = remaining.checked_sub(packet.data.len()).ok_or(LIMIT)?;
        if packet.track_id != track_id {
            // A silent preview remains usable with an unsupported or
            // incomplete audio track. No output device is involved here.
            if audio.as_mut().is_some_and(|d| d.consume(&packet).is_none()) {
                audio = None;
            }
            continue;
        }
        let micros = clock.calc_duration(packet.dur).ok_or(INVALID)?.as_micros();
        let delay = Duration::from_micros(u64::try_from(micros).map_err(|_| INVALID)?);
        duration = duration.saturating_add(delay);
        if delay.is_zero()
            || duration > MAX_VIDEO
            || samples.len() >= 3600
            || (samples.len() as u64 + 1) * pixels > MAX_WORK
        {
            return Err(LIMIT);
        }
        samples.push((packet.data, delay));
    }
    Err(LIMIT)
}

// Enforce a separate budget for tables, tags and artwork before creating
// a demuxer. A local preview uses a single non-fragmented movie and never
// needs network segments. Unknown ordinary metadata counts too.
fn inspect_movie(mut input: &[u8]) -> Result<()> {
    let mut budget = 1024usize * 1024;
    let mut movie = false;
    let mut media = false;
    for _ in 0..256 {
        if input.is_empty() {
            return if movie && media { Ok(()) } else { Err(INVALID) };
        }
        let (kind, payload, rest) = atom(input)?;
        if kind == b"mdat" {
            media |= !payload.is_empty();
        } else {
            budget = budget.checked_sub(input.len() - rest.len()).ok_or(LIMIT)?;
            match kind {
                b"moov" if !movie => {
                    movie = true;
                    let mut nested = payload;
                    let mut tracks = 0;
                    for _ in 0..256 {
                        if nested.is_empty() {
                            break;
                        }
                        let (key, _, next) = atom(nested)?;
                        match key {
                            b"trak" => tracks += 1,
                            b"mvex" => return Err(INVALID),
                            _ => {}
                        }
                        nested = next;
                    }
                    if !nested.is_empty() || !(1..=8).contains(&tracks) {
                        return Err(LIMIT);
                    }
                }
                b"moov" | b"moof" => return Err(INVALID),
                _ => {}
            }
        }
        input = rest;
    }
    Err(LIMIT)
}

type Atom<'a> = (&'a [u8], &'a [u8], &'a [u8]);

fn atom(input: &[u8]) -> Result<Atom<'_>> {
    let kind = input.get(4..8).ok_or(INVALID)?;
    let (start, len) = match u32::from_be_bytes(
        input
            .get(..4)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?,
    ) {
        0 => (8, input.len()),
        1 => {
            let size = u64::from_be_bytes(
                input
                    .get(8..16)
                    .ok_or(INVALID)?
                    .try_into()
                    .map_err(|_| INVALID)?,
            );
            (16, usize::try_from(size).map_err(|_| LIMIT)?)
        }
        n => (8, n as usize),
    };
    Ok((
        kind,
        input.get(start..len).ok_or(INVALID)?,
        input.get(len..).ok_or(INVALID)?,
    ))
}

fn check_size(info: &SpsInfo) -> Result<u64> {
    let pixels = u64::from(info.coded_width) * u64::from(info.coded_height);
    if pixels > MAX_PIXELS
        || info.coded_width > 2048
        || info.coded_height > 2048
        || !(1..=info.coded_width).contains(&info.width)
        || !(1..=info.coded_height).contains(&info.height)
        || !info.progressive
        || info.bit_depth_luma != 8
        || info.bit_depth_chroma != 8
        || info.chroma_format != 1
        || info.reference_frames > 6
        || info.max_reorder_frames.is_some_and(|n| n > 6)
    {
        return Err(LIMIT);
    }
    Ok(pixels)
}

// Demuxed AVC samples must contain one complete picture. Inspect lengths
// before allocating a list of NALs and never accept a mid-stream SPS/PPS
// change that could invalidate our decoder allocation budget.
fn check_packet(mut data: &[u8], length_size: usize, initial: bool) -> Result<usize> {
    if data.len() > 4 * 1024 * 1024 || !matches!(length_size, 1 | 2 | 4) {
        return Err(LIMIT);
    }
    let mut nals = 0;
    let mut picture = false;
    while !data.is_empty() {
        let (size, payload) = data.split_at_checked(length_size).ok_or(INVALID)?;
        let size = size
            .iter()
            .fold(0usize, |n, byte| (n << 8) | usize::from(*byte));
        let (nal, next) = payload.split_at_checked(size).ok_or(INVALID)?;
        nals += 1;
        if nals > 128 {
            return Err(LIMIT);
        }
        let header = *nal.first().ok_or(INVALID)?;
        if header & 0x80 != 0 {
            return Err(INVALID);
        }
        match header & 31 {
            kind @ (1 | 5) => {
                // A one bit is the unsigned Exp-Golomb code for first_mb=0.
                let first = nal.get(1).ok_or(INVALID)? & 0x80 != 0;
                if first == picture || (initial && kind != 5) {
                    return Err(INVALID);
                }
                picture = true;
            }
            6 | 9..=12 => {}
            _ => return Err(INVALID),
        }
        data = next;
    }
    if !picture {
        return Err(INVALID);
    }
    Ok(nals)
}

fn render(
    mut decoder: OrderedDecoder<Duration>,
    info: &SpsInfo,
    length_size: usize,
    samples: Vec<(Box<[u8]>, Duration)>,
    duration: Duration,
    audio: Option<Arc<audio::Soundtrack>>,
    current: impl Fn() -> bool,
) -> Decoded {
    let count = samples.len();
    let mut seen = 0;
    let mut frames: Vec<(Thumbnail, Duration)> = Vec::new();
    let interval = (duration / FRAMES as u32).max(Duration::from_millis(42));
    let mut append = |(frame, delay): (rust_h264::decoder::Frame, Duration)| {
        if !current() {
            return Err(LIMIT);
        }
        seen += 1;
        if seen > count {
            return Err(INVALID);
        }
        let full = frames.len() == FRAMES;
        if let Some((_, hold)) = frames.last_mut() {
            if *hold < interval || full {
                *hold += delay;
                return Ok(());
            }
        }
        frames.push((color::thumbnail(&frame, info).ok_or(INVALID)?, delay));
        Ok(())
    };
    for (index, (data, delay)) in samples.into_iter().enumerate() {
        if !current() {
            return Err(LIMIT);
        }
        let expected = check_packet(&data, length_size, index == 0)?;
        let units = parse_avcc(&data, length_size);
        if units.len() != expected {
            return Err(INVALID);
        }
        for nal in units {
            if !matches!(
                nal.nal_unit_type,
                NalUnitType::Slice | NalUnitType::SliceIdr
            ) {
                continue;
            }
            let ready = decoder
                .decode_nal_with_meta(&nal, delay)
                .map_err(|_| INVALID)?;
            for frame in ready {
                append(frame)?;
            }
        }
    }
    for frame in decoder.flush_with_meta() {
        append(frame)?;
    }
    if seen != count || frames.is_empty() {
        return Err(INVALID);
    }
    Ok(Arc::new(Clip {
        frames,
        loops: Some(1),
        audio,
    }))
}
