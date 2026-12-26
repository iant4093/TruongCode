//! One selected clip. Timing is driven by the host input loop, so moving
//! away from an item leaves no running timer or background player.

use super::{AppState, MediaViewer, Overlay, Preview, Thumbnail, Uuid};
use crate::tui::thumbnail::animation::{Clip, Decoded};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Default, PartialEq)]
pub(in crate::tui) enum Motion {
    #[default]
    Still,
    Loading(Arc<Uuid>),
    Failed(&'static str),
    Loaded {
        clip: Arc<Clip>,
        index: usize,
        completed: u32,
        looping: bool,
        deadline: Option<Instant>,
        audio: super::audio::Audio,
    },
}

impl Motion {
    pub(in crate::tui) fn pause(&mut self) {
        match self {
            Self::Loading(_) => *self = Self::Still,
            Self::Loaded {
                deadline, audio, ..
            } => {
                *deadline = None;
                audio.mute();
            }
            _ => {}
        }
    }

    pub(in crate::tui) fn frame(&self) -> Option<&Thumbnail> {
        match self {
            Self::Loaded { clip, index, .. } => Some(&clip.frames[*index].0),
            _ => None,
        }
    }

    pub(in crate::tui) fn label(&self) -> String {
        match self {
            Self::Still => "Space play".to_owned(),
            Self::Failed(reason) => (*reason).to_owned(),
            Self::Loading(_) => "Loading · Space cancel".to_owned(),
            Self::Loaded {
                clip,
                index,
                deadline,
                ..
            } => {
                let action = if deadline.is_some() { "pause" } else { "play" };
                format!("Space {action} · {}/{}", index + 1, clip.frames.len())
            }
        }
    }

    pub(in crate::tui) fn has_audio(&self) -> bool {
        matches!(self,Self::Loaded {clip,..} if clip.audio.is_some()) && super::audio::available()
    }

    fn sync_audio(&mut self, now: Instant, action: bool) {
        let Self::Loaded {
            clip,
            index,
            deadline,
            audio,
            ..
        } = self
        else {
            return;
        };
        let Some(track) = &clip.audio else { return };
        let end: Duration = clip.frames[..=*index].iter().map(|(_, delay)| *delay).sum();
        let span = clip.frames[*index].1;
        let remaining = deadline.map_or(span, |next| next.saturating_duration_since(now).min(span));
        audio.sync(
            track,
            end.saturating_sub(remaining),
            deadline.map(|_| end),
            action,
        );
    }

    pub(in crate::tui) fn video_status(&self, compact: bool) -> Option<(bool, String, String)> {
        let Self::Loaded {
            clip,
            index,
            deadline,
            completed,
            looping,
            audio,
        } = self
        else {
            return None;
        };
        let stamp = |n: usize| {
            let t: Duration = clip.frames.iter().take(n).map(|(_, delay)| *delay).sum();
            format!(
                "{}:{:02}.{}",
                t.as_secs() / 60,
                t.as_secs() % 60,
                t.subsec_millis() / 100
            )
        };
        let cursor = if *completed == 0 {
            *index
        } else {
            clip.frames.len()
        };
        let repeat = if *looping { " · Loop" } else { "" };
        let sound = if clip.audio.is_none() {
            "Silent".to_owned()
        } else if compact {
            audio.compact_label()
        } else {
            audio.label()
        };
        Some((
            deadline.is_some(),
            format!("{}/{}", stamp(cursor), stamp(clip.frames.len())),
            format!("{sound}{repeat}"),
        ))
    }

    pub(in crate::tui) fn video_label(&self) -> String {
        let Some((playing, clock, sound)) = self.video_status(false) else {
            return self.label();
        };
        let action = if playing { "pause" } else { "play" };
        format!("Space {action} · {clock} · {sound}")
    }

    /// Return a decode ticket only for a new explicit play request.
    pub(in crate::tui) fn control(&mut self, key: char, now: Instant) -> Option<Arc<Uuid>> {
        self.apply(key, now, true)
    }

    pub(super) fn pointer_control(&mut self, key: char, now: Instant) {
        // A pointer may pause a soundtrack but can never open an output
        // device. Resume with a physical key if sound was enabled.
        if !matches!(self, Self::Loaded { .. })
            || key == ' '
                && matches!(self, Self::Loaded { deadline: None, audio, .. } if audio.enabled())
        {
            return;
        }
        self.apply(key, now, false);
    }

    fn apply(&mut self, key: char, now: Instant, physical: bool) -> Option<Arc<Uuid>> {
        match self {
            Self::Still | Self::Failed(_) if key == ' ' => {
                let request = Arc::new(Uuid::new_v4());
                *self = Self::Loading(request.clone());
                Some(request)
            }
            Self::Loading(_) if key == ' ' => {
                self.pause();
                None
            }
            Self::Loaded {
                clip,
                index,
                deadline,
                completed,
                looping,
                audio,
            } => {
                let count = clip.frames.len();
                match key {
                    ' ' if deadline.is_none() => {
                        if clip.loops == Some(*completed) {
                            *completed = 0;
                            *index = 0;
                        }
                        *deadline = Some(now + clip.frames[*index].1);
                    }
                    ' ' => *deadline = None,
                    'l' => *looping = !*looping,
                    'm' | '↑' | '↓' if clip.audio.is_some() => audio.adjust(key),
                    '<' | '>' | '0'..='9' => {
                        let elapsed: Duration =
                            clip.frames[..*index].iter().map(|(_, delay)| *delay).sum();
                        let jump = Duration::from_secs(5);
                        let target = match key.to_digit(10) {
                            Some(part) => {
                                clip.frames
                                    .iter()
                                    .map(|(_, delay)| *delay)
                                    .sum::<Duration>()
                                    * part
                                    / 10
                            }
                            None if key == '<' => elapsed.saturating_sub(jump),
                            None => elapsed + jump,
                        };
                        let mut end = Duration::ZERO;
                        *index = clip
                            .frames
                            .iter()
                            .position(|(_, delay)| {
                                end += *delay;
                                end > target
                            })
                            .unwrap_or(count - 1);
                        *completed = 0;
                        if deadline.is_some() {
                            *deadline = Some(now + clip.frames[*index].1);
                        }
                    }
                    ',' | '.' => {
                        *deadline = None;
                        *completed = 0;
                        *index = (*index + if key == ',' { count - 1 } else { 1 }) % count;
                    }
                    _ => {}
                }
                self.sync_audio(now, physical);
                None
            }
            _ => None,
        }
    }

    pub(in crate::tui) fn complete(
        &mut self,
        request: Uuid,
        result: Decoded,
        now: Instant,
    ) -> bool {
        if !matches!(self, Self::Loading(active) if **active == request) {
            return false;
        }
        *self = match result {
            Ok(clip) => Self::Loaded {
                deadline: Some(now + clip.frames[0].1),
                index: 0,
                completed: 0,
                looping: false,
                audio: Default::default(),
                clip,
            },
            Err(reason) => Self::Failed(reason),
        };
        true
    }

    fn tick(&mut self, now: Instant) -> bool {
        let Self::Loaded {
            clip,
            index,
            deadline,
            completed,
            looping,
            audio,
        } = self
        else {
            return false;
        };
        let Some(next) = *deadline else { return false };
        if now < next {
            return false;
        }
        if *index + 1 == clip.frames.len() {
            *completed = if *looping {
                0
            } else {
                completed.saturating_add(1)
            };
            if clip.loops == Some(*completed) {
                *deadline = None;
                audio.mute();
                return true;
            }
            *index = 0;
        } else {
            *index += 1;
        }
        // Avoid a burst of overdue draws on slow/remote terminals.
        *deadline =
            Some((next + clip.frames[*index].1).max(now + std::time::Duration::from_millis(16)));
        self.sync_audio(now, false);
        true
    }
}

impl MediaViewer {
    pub(in crate::tui) fn animation_id(&self) -> Option<blake3::Hash> {
        let Preview::Ready(still) = &self.preview else {
            return None;
        };
        still.animation
    }

    pub(in crate::tui) fn video(&self) -> bool {
        self.item().is_some_and(|item| {
            (matches!(item.source, super::Source::Staged(_)) || item.recording.is_some())
                && matches!(item.mime, "video/mp4" | "video/quicktime")
        })
    }

    fn can_play(&self) -> bool {
        self.panel.is_none()
            && self.frame.is_some()
            && self.view.painted.is_some()
            && !self.removing()
            && (self.animation_id().is_some() || self.video())
    }
}

impl AppState {
    pub(in crate::tui) fn playable(&self) -> bool {
        matches!(&self.overlay, Overlay::Media(menu)
            if menu.can_play() && menu.opened_epoch == self.transcript_epoch)
            && self.media_visible()
    }

    pub(in crate::tui) fn animation_deadline(&self) -> Option<Instant> {
        if let Some(pip) = &self.pip {
            // Recheck the chat even while paused or stopped on the last frame.
            return Some(match &pip.viewer.motion {
                Motion::Loaded {
                    deadline: Some(next),
                    ..
                } => (*next).min(pip.check_at),
                _ => pip.check_at,
            });
        }
        if !self.playable() {
            return None;
        }
        match &self.overlay {
            Overlay::Media(menu) => match &menu.motion {
                Motion::Loaded { deadline, .. } => *deadline,
                _ => None,
            },
            _ => None,
        }
    }

    pub(in crate::tui) fn advance_animation(&mut self, now: Instant) -> bool {
        if let Some(player) = &mut self.pip {
            return player.viewer.motion.tick(now);
        }
        if !self.playable() {
            return false;
        }
        if let Overlay::Media(menu) = &mut self.overlay {
            menu.motion.tick(now)
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_playback_stops_on_the_final_frame_and_explicit_replay_rewinds() {
        let delay = Duration::from_millis(80);
        let frames = [20, 180]
            .into_iter()
            .map(|red| {
                (
                    Thumbnail {
                        original: (1, 1),
                        pixels: image::RgbaImage::from_pixel(1, 1, image::Rgba([red, 0, 0, 255])),
                        animation: None,
                        still: None,
                    },
                    delay,
                )
            })
            .collect();
        let now = Instant::now();
        let mut motion = Motion::Still;
        let ticket = motion.control(' ', now).unwrap();
        motion.complete(
            *ticket,
            Ok(Arc::new(Clip {
                frames,
                loops: Some(2),
                audio: None,
            })),
            now,
        );
        for (i, expected) in [180, 20, 180, 180].into_iter().enumerate() {
            assert!(motion.tick(now + delay * (i as u32 + 1)));
            assert_eq!(motion.frame().unwrap().pixels.get_pixel(0, 0)[0], expected);
        }
        assert!(!motion.tick(now + delay * 5));
        motion.control(' ', now + delay * 6);
        assert_eq!(motion.frame().unwrap().pixels.get_pixel(0, 0)[0], 20);
        assert!(motion.tick(now + delay * 7));
    }
}
