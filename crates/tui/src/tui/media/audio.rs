//! Explicit, local-only movie sound. The gallery owns exactly one output
//! handle. Cloning a modal or retaining a frame cannot keep it playing.
use crate::tui::thumbnail::animation::video::audio::Soundtrack;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc,
    },
    time::Duration,
};

#[cfg(any(target_os = "macos", windows))]
mod device;

#[cfg(test)]
mod tests;

#[cfg(any(target_os = "macos", windows, test))]
fn local(present: impl Fn(&str) -> bool) -> bool {
    crate::tui::clipboard::local_session(&present)
        && ![
            "MOSH_CONNECTION",
            "MOSH_IP",
            "MOSH_PORT",
            "MOSH_KEY",
            "SSH_ORIGINAL_COMMAND",
        ]
        .into_iter()
        .any(present)
}

pub(in crate::tui) fn available() -> bool {
    #[cfg(any(target_os = "macos", windows))]
    {
        local(|key| std::env::var_os(key).is_some())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}

pub(in crate::tui) struct Audio {
    volume: u8,
    enabled: bool,
    failed: bool,
    output: Option<Output>,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            volume: 60,
            enabled: false,
            failed: false,
            output: None,
        }
    }
}

impl Clone for Audio {
    fn clone(&self) -> Self {
        Self {
            volume: self.volume,
            ..Default::default()
        }
    }
}

impl PartialEq for Audio {
    fn eq(&self, other: &Self) -> bool {
        (self.volume, self.enabled, self.failed) == (other.volume, other.enabled, other.failed)
    }
}

impl Audio {
    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn compact_label(&self) -> String {
        if !available() {
            "Silent".into()
        } else if self.failed {
            "Audio unavailable".into()
        } else if self.enabled {
            format!("Volume {}%", self.volume)
        } else {
            format!("Muted · {}%", self.volume)
        }
    }

    pub(super) fn label(&self) -> String {
        if !available() {
            return "Silent".into();
        }
        if self.failed {
            return "Audio unavailable · M retry".into();
        }
        if self.enabled {
            return format!("{}% · M mute", self.volume);
        }
        format!("M unmute · {}%", self.volume)
    }

    pub(super) fn mute(&mut self) {
        self.output = None;
        self.enabled = false;
        self.failed = false;
    }

    pub(super) fn adjust(&mut self, key: char) {
        match key {
            'm' if self.enabled => self.mute(),
            'm' if available() => {
                self.enabled = true;
                self.failed = false;
            }
            '↑' => self.volume = (self.volume + 5).min(100),
            '↓' => self.volume = self.volume.saturating_sub(5),
            _ => {}
        }
    }

    /// Physical actions are the only way to open an output. Ticks can
    /// correct the clock and retire a failed device, never open one.
    pub(super) fn sync(
        &mut self,
        track: &Arc<Soundtrack>,
        time: Duration,
        end: Option<Duration>,
        action: bool,
    ) {
        self.update(track, time, end, action, |track, bus| {
            #[cfg(any(target_os = "macos", windows))]
            {
                !cfg!(test) && available() && device::open(track, bus)
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            {
                let _ = (track, bus);
                false
            }
        });
    }

    fn update(
        &mut self,
        track: &Arc<Soundtrack>,
        time: Duration,
        end: Option<Duration>,
        action: bool,
        start: impl FnOnce(Arc<Soundtrack>, Arc<Mixer>) -> bool,
    ) {
        let Some(end) = end.filter(|_| self.enabled) else {
            self.output = None;
            return;
        };
        if self.output.is_none() && action {
            let bus = Arc::new(Mixer::default());
            bus.sync(track.rate, time, end, self.volume, true);
            if start(track.clone(), bus.clone()) {
                self.output = Some(Output(bus));
            } else {
                self.mute();
                self.failed = true;
            }
            return;
        }
        if let Some(output) = &self.output {
            if output.0.stopped.load(Ordering::Acquire) {
                self.mute();
                self.failed = true;
                return;
            }
            output.0.sync(track.rate, time, end, self.volume, action);
        }
    }
}

struct Output(Arc<Mixer>);

impl Drop for Output {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::Release);
    }
}

/// No locks, allocation, channel sends or file access in the output
/// callback. Only the current frame and a small amount of slack are
/// authorized. A blocked terminal will fall silent on its own.
#[derive(Default)]
struct Mixer {
    stopped: AtomicBool,
    gain: AtomicU8,
    seek: AtomicU64,
    position: AtomicU64,
    through: AtomicU64,
}

impl Mixer {
    fn sync(&self, rate: u32, time: Duration, end: Duration, gain: u8, force: bool) {
        let frames = |t: Duration| (t.as_nanos() * u128::from(rate) / 1_000_000_000) as u64;
        let target = frames(time);
        self.gain.store(gain, Ordering::Relaxed);
        self.through
            .store(frames(end) + u64::from(rate) / 16, Ordering::Release);
        // A nonzero seek announces an absolute source frame plus one.
        if force || self.position.load(Ordering::Acquire).abs_diff(target) > u64::from(rate) / 10 {
            self.seek.store(target + 1, Ordering::Release);
        }
    }

    #[cfg(any(target_os = "macos", windows, test))]
    fn render(
        &self,
        track: &Soundtrack,
        head: &mut u64,
        rate: u32,
        channels: usize,
        mut frame: impl FnMut(usize, f32, f32),
        count: usize,
    ) {
        let rate = u64::from(rate);
        if let Some(offset) = self.seek.swap(0, Ordering::AcqRel).checked_sub(1) {
            *head = offset * rate;
        }
        let through = self.through.load(Ordering::Acquire);
        let gain = f32::from(self.gain.load(Ordering::Relaxed)) / (100.0 * 32768.0);
        for i in 0..count {
            let index = *head / rate;
            let Some(&a) = track
                .frames
                .get(index as usize)
                .filter(|_| index < through && !self.stopped.load(Ordering::Acquire))
            else {
                frame(i, 0., 0.);
                continue;
            };
            let b = track.frames.get(index as usize + 1).copied().unwrap_or(a);
            let fraction = (*head % rate) as f32 / rate as f32;
            let read = |side: usize| {
                let start = f32::from(a[side]);
                (start + (f32::from(b[side]) - start) * fraction) * gain
            };
            let (left, right) = (read(0), read(1));
            frame(
                i,
                if channels == 1 {
                    (left + right) * 0.5
                } else {
                    left
                },
                right,
            );
            *head += u64::from(track.rate);
        }
        self.position.store(*head / rate, Ordering::Release);
    }
}
