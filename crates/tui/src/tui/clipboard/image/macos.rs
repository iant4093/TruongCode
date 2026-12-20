//! Native read on the isolated clipboard thread. Only owned, bounded byte
//! copies leave the autorelease pool. Ignore URLs, filenames and plain text.
use super::{Result, Source, EMPTY, INVALID, MAX_BITMAP, MAX_MESSAGE_IMAGE_BYTES, TOO_LARGE};
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSPasteboard;
use objc2_foundation::ns_string;

pub(super) fn read() -> Result<Source> {
    autoreleasepool(|_| {
        let clipboard = NSPasteboard::generalPasteboard();
        let revision = clipboard.changeCount();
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
        Err(EMPTY)
    })
}
