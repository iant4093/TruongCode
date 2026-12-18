//! Native Windows probes go through the same cmd.exe shell as user commands.
//! Encode the script to avoid quote and metacharacter rewriting by cmd.exe.
pub(crate) fn powershell(script: &str) -> String {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {}",
        opencode_core::image::encode_base64(&utf16)
    )
}
