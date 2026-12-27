//! Quit, signal and panic restoration share only the numeric IDs of
//! placements on our private screen. No pixels live in global state.
use crate::tui::thumbnail::Thumbnail;
use opencode_core::document::MAX_MESSAGE_IMAGES as SLOTS;
use ratatui::layout::{Rect, Size};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Weak,
    },
};
use uuid::Uuid;
mod wire;

pub(crate) fn supported() -> bool {
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && super::keyboard::compatible(
            std::env::var("TERM").ok().as_deref(),
            std::env::var("TERM_PROGRAM").ok().as_deref(),
            std::env::var_os("TMUX").is_some() || std::env::var_os("STY").is_some(),
        )
}

pub(in crate::tui) struct Tile {
    pub(in crate::tui) image: Arc<Thumbnail>,
    pub(in crate::tui) area: Rect,
    pub(in crate::tui) size: Size,
    pub(in crate::tui) crop: Rect,
    pub(in crate::tui) viewer: bool,
    pub(in crate::tui) background: [u8; 3],
}

struct Placement {
    id: u32,
    pixels: Weak<Thumbnail>,
    area: Rect,
    size: Size,
    crop: Rect,
    viewer: bool,
    background: [u8; 3],
}

impl Placement {
    fn matches(&self, tile: &Tile, id: u32) -> bool {
        self.id == id
            && self.pixels.ptr_eq(&Arc::downgrade(&tile.image))
            && self.area == tile.area
            && self.size == tile.size
            && self.crop == tile.crop
            && self.viewer == tile.viewer
            && self.background == tile.background
    }
}

type Slots = [AtomicU32; SLOTS];
static OWNED: Slots = [const { AtomicU32::new(0) }; SLOTS];

#[derive(Default)]
pub(in crate::tui) struct Screen {
    last: [Option<Placement>; SLOTS],
}

impl Screen {
    pub(in crate::tui) fn sync(
        &mut self,
        out: &mut impl Write,
        tiles: Vec<Tile>,
    ) -> io::Result<()> {
        self.update(out, &tiles, &OWNED)
    }

    fn update(&mut self, out: &mut impl Write, tiles: &[Tile], owned: &Slots) -> io::Result<()> {
        let mut changed = false;
        for (index, (last, slot)) in self.last.iter_mut().zip(owned).enumerate() {
            let active = slot.load(Ordering::Acquire);
            let next = tiles.get(index);
            if let (Some(old), Some(tile)) = (&last, next) {
                if old.matches(tile, active) {
                    continue;
                }
            }
            *last = None;
            if active != 0 {
                wire::delete(out, active)?;
                slot.store(0, Ordering::Release);
                changed = true;
            }
            let Some(tile) = next else {
                continue;
            };
            // Random process-local ID with disjoint low bits per slot.
            // Never clear any other terminal graphics, even on failure.
            let id = (Uuid::new_v4().as_u128() as u32 & 0x7fff_fff0) | (index as u32 + 1);
            slot.store(id, Ordering::Release);
            wire::place(out, id, tile)?;
            changed = true;
            *last = Some(Placement {
                id,
                pixels: Arc::downgrade(&tile.image),
                area: tile.area,
                size: tile.size,
                crop: tile.crop,
                viewer: tile.viewer,
                background: tile.background,
            });
        }
        if changed {
            out.flush()?;
        }
        Ok(())
    }
}

fn clear(out: &mut impl Write, owned: &Slots) -> io::Result<()> {
    let mut result = Ok(());
    let mut changed = false;
    for slot in owned {
        let id = slot.swap(0, Ordering::AcqRel);
        if id != 0 {
            changed = true;
            result = result.and(wire::delete(out, id));
        }
    }
    if changed {
        result.and(out.flush())
    } else {
        result
    }
}

pub(super) fn restore(out: &mut impl Write) -> io::Result<()> {
    clear(out, &OWNED)
}

#[cfg(test)]
mod tests;
