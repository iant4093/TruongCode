//! The built-in tools and runner share the same caps and spill handling.
pub use opencode_core::agent::truncate::{
    preview, truncate_tool_output, truncate_tool_output_to, TruncatedOutput, MAX_TOOL_OUTPUT_BYTES,
    MAX_TOOL_OUTPUT_LINES,
};
