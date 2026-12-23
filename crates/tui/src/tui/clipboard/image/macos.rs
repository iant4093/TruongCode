//! Native read on the isolated clipboard thread. Only owned, bounded byte
//! copies leave the autorelease pool. A file selection is never read as text.
use super::{Result, Source, EMPTY, INVALID, MAX_BITMAP, MAX_MESSAGE_IMAGE_BYTES, TOO_LARGE};
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSPasteboard;
use objc2_foundation::{ns_string, NSArray};

pub(super) fn read(allow_text: bool) -> Result<Source> {
    autoreleasepool(|_| {
        let clipboard = NSPasteboard::generalPasteboard();
        let revision = clipboard.changeCount();
        if allow_text
            && clipboard
                .availableTypeFromArray(&NSArray::from_slice(&[
                    ns_string!("public.file-url"),
                    ns_string!("NSFilenamesPboardType"),
                ]))
                .is_some()
        {
            return Err(super::FILES);
        }
        for (mime, cap, format) in [
            (
                ns_string!("public.png"),
                MAX_MESSAGE_IMAGE_BYTES,
                Source::Png as fn(Vec<u8>) -> Source,
            ),
            (
                ns_string!("public.jpeg"),
                MAX_MESSAGE_IMAGE_BYTES,
                Source::Jpeg,
            ),
            (ns_string!("public.tiff"), MAX_BITMAP, Source::Tiff),
        ] {
            if let Some(data) = clipboard.dataForType(mime) {
                if clipboard.changeCount() != revision {
                    return Err("Clipboard changed. Try pasting again.");
                }
                if data.is_empty() {
                    return Err(INVALID);
                }
                if data.len() > cap {
                    return Err(TOO_LARGE);
                }
                return Ok(format(data.to_vec()));
            }
        }
        if allow_text {
            let data = clipboard
                .dataForType(ns_string!("public.utf8-plain-text"))
                .ok_or(super::NO_PASTE)?;
            if clipboard.changeCount() != revision {
                return Err("Clipboard changed. Try pasting again.");
            }
            if data.len() > super::MAX_PASTE_BYTES {
                return Err(super::LARGE_TEXT);
            }
            return super::utf8(data.to_vec());
        }
        Err(EMPTY)
    })
}
