//! Output-only CPAL bridge. Device negotiation and destruction happen
//! off the input thread. Never pick a microphone or change system volume.
use super::{Arc, Mixer, Ordering, Soundtrack};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, FromSample, OutputCallbackInfo, SampleFormat, SizedSample, Stream, StreamConfig,
};
use std::{thread, time::Duration};
use tokio::sync::Semaphore;

static DEVICES: Semaphore = Semaphore::const_new(1);

pub(super) fn open(track: Arc<Soundtrack>, bus: Arc<Mixer>) -> bool {
    thread::Builder::new()
        .name("terminal-output".into())
        .spawn(move || {
            // A prior clip can be tearing down. Wait briefly off the input loop.
            for _ in 0..25 {
                if bus.stopped.load(Ordering::Acquire) {
                    return;
                }
                if let Ok(permit) = DEVICES.try_acquire() {
                    let stream = start(track, &bus);
                    if let Some(stream) = stream {
                        while !bus.stopped.load(Ordering::Acquire) {
                            thread::sleep(Duration::from_millis(20));
                        }
                        drop(stream);
                    }
                    bus.stopped.store(true, Ordering::Release);
                    drop(permit);
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
            bus.stopped.store(true, Ordering::Release);
        })
        .is_ok()
}

fn start(track: Arc<Soundtrack>, bus: &Arc<Mixer>) -> Option<Stream> {
    let device = cpal::default_host().default_output_device()?;
    let config = device.default_output_config().ok()?;
    if !(1..=8).contains(&config.channels()) || !(8000..=192000).contains(&config.sample_rate()) {
        return None;
    }
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config.into(), track, bus),
        SampleFormat::F64 => build::<f64>(&device, config.into(), track, bus),
        SampleFormat::I16 => build::<i16>(&device, config.into(), track, bus),
        SampleFormat::I32 => build::<i32>(&device, config.into(), track, bus),
        SampleFormat::U16 => build::<u16>(&device, config.into(), track, bus),
        _ => None,
    }?;
    if bus.stopped.load(Ordering::Acquire) {
        return None;
    }
    stream.play().ok()?;
    Some(stream)
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    track: Arc<Soundtrack>,
    bus: &Arc<Mixer>,
) -> Option<Stream> {
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let mut head = 0;
    let render = bus.clone();
    let failed = bus.clone();
    device
        .build_output_stream(
            config,
            move |out: &mut [T], _: &OutputCallbackInfo| {
                out.fill(T::from_sample(0.));
                let n = out.len() / channels;
                render.render(
                    &track,
                    &mut head,
                    rate,
                    channels,
                    |i, left, right| {
                        out[i * channels] = T::from_sample(left);
                        if channels > 1 {
                            out[i * channels + 1] = T::from_sample(right);
                        }
                    },
                    n,
                );
            },
            move |_| {
                failed.stopped.store(true, Ordering::Release);
            },
            Some(Duration::from_secs(2)),
        )
        .ok()
}
