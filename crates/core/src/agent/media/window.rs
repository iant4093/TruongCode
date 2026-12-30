//! Replay the same attachment cut on each request so a small follow-up
//! does not evict part of a group the model just received.
use crate::recording::MAX_MESSAGE_RECORDINGS;
use crate::{InputMedia, Message, MessagePart, Role};
use std::collections::{HashSet, VecDeque};
use uuid::Uuid;

const MIB: usize = 1024 * 1024;

#[derive(Default, Clone, Copy)]
struct Budget {
    count: usize,
    bytes: usize,
}

impl Budget {
    fn add(&mut self, bytes: usize) {
        self.count += 1;
        self.bytes = self.bytes.saturating_add(bytes);
    }

    fn exceeds(self, ceiling: Self) -> bool {
        self.count > ceiling.count || self.bytes > ceiling.bytes
    }
}

struct Window {
    trigger: Budget,
    target: Budget,
    kept: Budget,
    unseen: Budget,
    // Only removable items need an entry. A fresh upload counts against
    // the budget but can never be displaced by a later tool result.
    eligible: VecDeque<usize>,
    seen: usize,
    removed: usize,
}

impl Window {
    fn new(trigger: Budget, target: Budget) -> Self {
        Self {
            trigger,
            target,
            unseen: Budget::default(),
            kept: Budget::default(),
            eligible: VecDeque::new(),
            seen: 0,
            removed: 0,
        }
    }

    fn answered(&mut self) {
        self.seen = self.eligible.len();
        self.unseen = Budget::default();
    }

    fn add(&mut self, bytes: usize, reserved: bool) {
        self.unseen.add(bytes);
        self.kept.add(bytes);
        if !reserved {
            self.eligible.push_back(bytes);
        }
        if !self.kept.exceeds(self.trigger) {
            return;
        }

        // Trim to the lower target, stopping at the last assistant reply
        // if the entire unseen group fits. A group that overflows by
        // itself must also shrink. Provider rejection limits run later.
        while self.seen > 0 && self.kept.exceeds(self.target) {
            self.evict();
            self.seen -= 1;
        }
        // Earlier explicit uploads can still occupy slots. In that
        // case make just enough room, without discarding an extra tool
        // result that would fit alongside them.
        if self.kept.exceeds(self.trigger) {
            let ceiling = if self.unseen.exceeds(self.trigger) {
                self.target
            } else {
                self.trigger
            };
            while !self.eligible.is_empty() && self.kept.exceeds(ceiling) {
                self.evict();
            }
        }
    }

    fn evict(&mut self) {
        if let Some(bytes) = self.eligible.pop_front() {
            self.kept.count -= 1;
            self.kept.bytes -= bytes;
            self.removed += 1;
        }
    }

    fn omit_next(&mut self) -> bool {
        if self.removed == 0 {
            return false;
        }
        self.removed -= 1;
        true
    }
}

pub(super) fn project(
    messages: &mut [Message],
    previous: &HashSet<Uuid>,
    rules: &InputMedia,
) -> bool {
    let mut images = Window::new(
        Budget {
            count: usize::MAX,
            bytes: 25 * MIB,
        },
        Budget {
            count: usize::MAX,
            bytes: 15 * MIB,
        },
    );
    let mut recordings = Window::new(
        Budget {
            count: MAX_MESSAGE_RECORDINGS,
            bytes: 60 * MIB,
        },
        Budget {
            count: 2,
            bytes: 30 * MIB,
        },
    );
    let mut changed = false;
    for row in &mut *messages {
        let current = !previous.contains(&row.id);
        for part in &mut row.parts {
            match part {
                MessagePart::Image { data, .. } => images.add(data.len(), current),
                MessagePart::Recording {
                    media_type, data, ..
                } => {
                    if current || rules.permits_recording(media_type) {
                        recordings.add(data.len(), current);
                    } else {
                        *part = omitted_recording(
                            media_type,
                            "the selected model or endpoint cannot accept this format",
                        );
                        changed = true;
                    }
                }
                MessagePart::ToolResult {
                    images: shots,
                    recordings: clips,
                    ..
                } => {
                    for shot in shots {
                        images.add(shot.data.len(), false);
                    }
                    for clip in clips {
                        recordings.add(clip.data.len(), false);
                    }
                }
                _ => {}
            }
        }
        if row.role == Role::Assistant {
            images.answered();
            recordings.answered();
        }
    }
    if images.removed == 0 && recordings.removed == 0 {
        return changed;
    }
    for row in messages {
        let earlier = previous.contains(&row.id);
        for part in &mut row.parts {
            match part {
                MessagePart::Image { .. } if earlier && images.omit_next() => {
                    *part = MessagePart::text("[Earlier image omitted to fit the request. Ask the user to attach it again if needed.]");
                }
                MessagePart::Recording { media_type, .. } if earlier && recordings.omit_next() => {
                    *part = omitted_recording(
                        media_type,
                        "the recording history exceeds the request limit",
                    );
                }
                MessagePart::ToolResult {
                    images: shots,
                    recordings: clips,
                    output,
                    ..
                } => {
                    let before = (shots.len(), clips.len());
                    shots.retain(|_| !images.omit_next());
                    clips.retain(|_| !recordings.omit_next());
                    if shots.len() < before.0 {
                        output.push_str("\n[Tool images omitted to fit the current prompt.]");
                    }
                    if clips.len() < before.1 {
                        output.push_str("\n[Tool recording omitted to fit the current prompt.]");
                    }
                }
                _ => {}
            }
        }
    }
    true
}

fn omitted_recording(media_type: &str, reason: &str) -> MessagePart {
    let kind = if media_type.starts_with("video/") {
        "video"
    } else {
        "audio"
    };
    MessagePart::text(format!(
        "[Earlier {kind} omitted because {reason}. Ask the user to attach it again if needed.]"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RecordingInput, ToolResultImage};

    #[test]
    fn recent_images_survive_together_and_old_tool_pairs_keep_their_caption() {
        let session = Uuid::new_v4();
        let mut rows = [
            Message::new(
                session,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "shot",
                    "read",
                    serde_json::json!({}),
                )],
                1,
            ),
            Message::new(
                session,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "shot",
                    "read",
                    "caption",
                    false,
                    false,
                    (0..2)
                        .map(|_| ToolResultImage::new("image/png", "a".repeat(4 * MIB), None))
                        .collect(),
                )],
                2,
            ),
            Message::new(session, Role::Assistant, vec![MessagePart::text("next")], 3),
            Message::new(
                session,
                Role::User,
                vec![MessagePart::image("image/png", "b".repeat(9 * MIB), None)],
                4,
            ),
            Message::new(
                session,
                Role::User,
                vec![
                    MessagePart::document("application/pdf", "unchanged", None),
                    MessagePart::image("image/png", "c".repeat(9 * MIB), None),
                ],
                5,
            ),
        ];
        let previous = rows.iter().map(|row| row.id).collect();
        assert!(project(&mut rows, &previous, &InputMedia::default()));
        assert!(
            matches!(&rows[0].parts[0], MessagePart::ToolCall {call_id, ..} if call_id == "shot")
        );
        assert!(
            matches!(&rows[1].parts[0], MessagePart::ToolResult {call_id, output, images, ..}
            if call_id == "shot" && images.is_empty() && output.starts_with("caption\n[Tool images omitted"))
        );
        assert!(
            matches!(&rows[3].parts[0], MessagePart::Image {data, ..} if data.starts_with('b'))
        );
        assert!(matches!(&rows[4].parts[0], MessagePart::Document {data, ..} if data=="unchanged"));
        assert!(
            matches!(&rows[4].parts[1], MessagePart::Image {data, ..} if data.starts_with('c'))
        );
        assert!(!project(&mut rows, &previous, &InputMedia::default()));
    }

    #[test]
    fn count_and_byte_edges_preserve_pinned_uploads_but_trim_an_oversized_group() {
        let clips = || {
            Window::new(
                Budget {
                    count: 4,
                    bytes: 60,
                },
                Budget {
                    count: 2,
                    bytes: 30,
                },
            )
        };
        let mut group = clips();
        for _ in 0..4 {
            group.add(15, false);
        }
        assert_eq!(group.removed, 0);
        group.add(1, false);
        assert_eq!(group.removed, 3);
        assert_eq!(group.kept.bytes, 16);

        let mut by_size = clips();
        by_size.add(21, false);
        by_size.answered();
        by_size.add(20, false);
        by_size.add(20, false);
        assert_eq!(by_size.removed, 1);
        assert_eq!(by_size.kept.bytes, 40);

        let mut pinned = clips();
        pinned.add(61, true);
        pinned.answered();
        pinned.add(1, false);
        assert_eq!(pinned.kept.bytes, 61);
        assert_eq!(pinned.removed, 1);
    }

    #[test]
    fn unsupported_video_is_not_counted_when_audio_is_still_allowed() {
        let session = Uuid::new_v4();
        let mut rows = [Message::new(
            session,
            Role::User,
            vec![
                MessagePart::recording("audio/wav", "first", None),
                MessagePart::recording("video/mp4", "private", None),
                MessagePart::recording("audio/wav", "second", None),
                MessagePart::recording("audio/wav", "third", None),
                MessagePart::recording("audio/wav", "fourth", None),
            ],
            1,
        )];
        let earlier = HashSet::from([rows[0].id]);
        let rules = InputMedia {
            recordings: Some(RecordingInput::Audio),
            ..Default::default()
        };
        assert!(project(&mut rows, &earlier, &rules));
        assert!(
            matches!(&rows[0].parts[1], MessagePart::Text { text } if text.contains("Earlier video omitted") && !text.contains("private"))
        );
        assert_eq!(
            rows[0]
                .parts
                .iter()
                .filter(|part| matches!(part, MessagePart::Recording { .. }))
                .count(),
            4
        );
    }
}
