//! Keep a separate pending call for each unambiguous new header. Some
//! compatible Chat servers assign index zero to every parallel tool. A
//! synthetic index in the same number space would collide with a later real
//! index and could concatenate the wrong arguments.
use super::ResponseState;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Slot {
    pub wire: u64,
    occurrence: usize,
}

impl Slot {
    fn first(wire: u64) -> Self {
        Self {
            wire,
            occurrence: 0,
        }
    }
}

impl<B: AsRef<[u8]>> ResponseState<B> {
    fn latest_slot(&self, wire: u64) -> Slot {
        let first = Slot::first(wire);
        let end = Slot {
            wire,
            occurrence: usize::MAX,
        };
        self.tools
            .range(first..=end)
            .next_back()
            .map_or(first, |(slot, _)| *slot)
    }

    pub(super) fn chat_slot(
        &mut self,
        explicit: Option<u64>,
        id: Option<&str>,
        position: usize,
        batch_len: usize,
        new_header: bool,
    ) -> Result<Slot, &'static str> {
        // A repeated id disambiguates even a sparse or reordered update.
        // It cannot transfer a started tool to a different wire index.
        if let Some(slot) = id.and_then(|id| {
            self.tools
                .iter()
                .find_map(|(slot, call)| (call.id.as_deref() == Some(id)).then_some(*slot))
        }) {
            if explicit.is_some_and(|index| index != slot.wire) {
                return Err("Provider reused a tool call ID across indexes.");
            }
            return Ok(slot);
        }
        if let Some(wire) = explicit {
            let current = self.latest_slot(wire);
            if new_header
                && self
                    .tools
                    .get(&current)
                    .is_some_and(|c| c.started_call_id.is_some())
            {
                // Older calls stay addressable by their IDs. A continuation
                // with just an index belongs to its most recent header.
                return Ok(Slot {
                    wire,
                    occurrence: current.occurrence + 1,
                });
            }
            return Ok(current);
        }
        let fallback = if batch_len > 1 {
            self.latest_slot(position as u64)
        } else {
            self.last_tool_index
                .unwrap_or_else(|| Slot::first(position as u64))
        };
        if id.is_some() && self.tools.get(&fallback).is_some_and(|c| c.id.is_some()) {
            while self.tools.contains_key(&Slot::first(self.next_free_index)) {
                self.next_free_index += 1;
            }
            return Ok(Slot::first(self.next_free_index));
        }
        Ok(fallback)
    }
}

#[cfg(test)]
mod tests;
