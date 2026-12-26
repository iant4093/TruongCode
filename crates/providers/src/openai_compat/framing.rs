//! Some relays omit blank lines between JSON events. Probe for this
//! compatibility case only if another data line arrives. Standard SSE
//! events with a single data line pay nothing for boundary detection.

#[derive(Default)]
pub(super) struct Boundary {
    scanned: usize,
    depth: usize,
    probed: bool,
}

impl Boundary {
    /// Each previous data line ends in a real newline. A JSON string cannot
    /// cross that newline, even after a backslash. Only container depth can
    /// carry over. This is a negative filter, never a JSON validator.
    pub(super) fn candidate(&mut self, data: &str) -> bool {
        // A balanced prefix that failed decoding cannot become valid by
        // appending more lines. Keep it for the normal error at dispatch.
        if self.probed {
            return false;
        }
        let fragment = &data[self.scanned..];
        self.scanned = data.len();
        if fragment.trim().is_empty() {
            return false;
        }
        let mut string = false;
        let mut escape = false;
        for byte in fragment.bytes() {
            match byte {
                _ if escape => escape = false,
                b'\\' if string => escape = true,
                b'"' => string = !string,
                b'[' | b'{' if !string => self.depth += 1,
                b']' | b'}' if !string => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
        }
        if self.depth != 0 {
            return false;
        }
        self.probed = true;
        true
    }
}
