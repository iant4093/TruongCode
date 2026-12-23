//! A tool gesture starts and ends on a painted control. Transcript
//! selection, approval prompts and image activation take precedence.

use super::{Guard, Host, NoticeKind};
use crate::tui::tool_output::{ActivityTarget, Pointer, Target};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

impl Host {
    pub(super) fn toggle_activity(&mut self, target: ActivityTarget) {
        if !self.owns_tool_output() || !target.toggle(&mut self.state) {
            self.state.close_activity();
            self.state.push_notice(
                NoticeKind::Info,
                "That tool group changed or is unavailable.",
            );
        }
    }
    pub(super) fn tool_click(&mut self, mut pointer: Box<Pointer>, mouse: MouseEvent) -> bool {
        let point = (mouse.column, mouse.row);
        if mouse.modifiers.is_empty() {
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left)
                    if pointer.down(&self.state, point, &self.checkout_owner) =>
                {
                    self.state.tool_pointer = Some(pointer);
                    return true;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    if let Some(target) = pointer.release(&self.state, point, &self.checkout_owner)
                    {
                        let (source, inspect) = match target {
                            Target::Group(header) => {
                                self.state.activity_target = Some(Box::new(header.clone()));
                                self.toggle_activity(header);
                                return true;
                            }
                            Target::Tool(source, inspect) => (source, inspect),
                        };
                        if inspect {
                            // Reuse the exact keyboard owner, size, credential and
                            // one-shot pairing checks for the visible shortcut.
                            self.state.output_target = Some(Box::new(source.clone()));
                            self.inspect_tool_output(source);
                        } else if self.owns_tool_output() {
                            let result = source.disclose(&mut self.state, || {
                                Guard::new(&self.runtime, &self.secret_store).map_err(|_| {
                                    "Could not check protected values. Output withheld."
                                })
                            });
                            if let Err(reason) = result {
                                self.state.push_notice(NoticeKind::Warning, reason);
                            }
                        }
                        return true;
                    }
                }
                _ => {}
            }
        }
        // Moving or missing a control can leave the same frame on screen.
        // Keep that frame's targets, never the preceding gesture.
        pointer.cancel();
        self.state.tool_pointer = Some(pointer);
        false
    }
}
