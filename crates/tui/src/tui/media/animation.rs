//! One selected clip. Timing is driven by the host input loop, so moving
//! away from an item leaves no running timer or background player.

use super::{AppState, MediaViewer, Overlay, Preview, Thumbnail, Uuid};
use crate::tui::thumbnail::animation::{Clip, Decoded};
use std::{sync::Arc, time::Instant};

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
        deadline: Option<Instant>,
    },
}

impl Motion {
    pub(in crate::tui) fn pause(&mut self) {
        match self {
            Self::Loading(_) => *self = Self::Still,
            Self::Loaded { deadline, .. } => *deadline = None,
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

    /// Return a decode ticket only for a new explicit play request.
    pub(in crate::tui) fn control(&mut self, key: char, now: Instant) -> Option<Arc<Uuid>> {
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
                    ',' | '.' => {
                        *deadline = None;
                        *completed = 0;
                        *index = (*index + if key == ',' { count - 1 } else { 1 }) % count;
                    }
                    _ => {}
                }
                None
            }
            _ => None,
        }
    }

    pub(in crate::tui) fn complete(&mut self, request: Uuid, result: Decoded, now: Instant) {
        if !matches!(self, Self::Loading(active) if **active == request) {
            return;
        }
        *self = match result {
            Ok(clip) => Self::Loaded {
                deadline: Some(now + clip.frames[0].1),
                index: 0,
                completed: 0,
                clip,
            },
            Err(reason) => Self::Failed(reason),
        };
    }

    fn tick(&mut self, now: Instant) -> bool {
        let Self::Loaded {
            clip,
            index,
            deadline,
            completed,
        } = self
        else {
            return false;
        };
        let Some(next) = *deadline else { return false };
        if now < next {
            return false;
        }
        if *index + 1 == clip.frames.len() {
            *completed = completed.saturating_add(1);
            if clip.loops == Some(*completed) {
                *deadline = None;
                return true;
            }
            *index = 0;
        } else {
            *index += 1;
        }
        // Avoid a burst of overdue draws on slow/remote terminals.
        *deadline =
            Some((next + clip.frames[*index].1).max(now + std::time::Duration::from_millis(16)));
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

    fn can_play(&self) -> bool {
        self.panel.is_none()
            && self.frame.is_some()
            && self.view.painted.is_some()
            && !self.removing()
            && self.animation_id().is_some()
    }
}

impl AppState {
    pub(in crate::tui) fn playable(&self) -> bool {
        matches!(&self.overlay, Overlay::Media(menu)
            if menu.can_play() && menu.opened_epoch == self.transcript_epoch)
            && self.media_visible()
    }

    pub(in crate::tui) fn animation_deadline(&self) -> Option<Instant> {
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
    use std::time::Duration;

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
