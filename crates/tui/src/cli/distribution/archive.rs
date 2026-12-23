//! Extract a single signed CLI into memory. Never unpack paths from an
//! archive onto disk or run the downloaded executable as a version probe.

use std::io::{Cursor, Read};

use flate2::bufread::GzDecoder;

use super::CliError;

const MAX_BINARY: u64 = 192 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Platform {
    Mac,
    Windows,
    WindowsArm,
}

impl Platform {
    pub(super) fn current() -> Result<Self, CliError> {
        Self::for_target(std::env::consts::OS, std::env::consts::ARCH)
    }

    fn for_target(os: &str, arch: &str) -> Result<Self, CliError> {
        match (os,arch) {
            ("macos", "aarch64") => Ok(Self::Mac),
            ("windows", "x86_64") => Ok(Self::Windows),
            ("windows", "aarch64") => Ok(Self::WindowsArm),
            _ => Err(CliError::Message(
                "Standalone CLI updates are available for Apple silicon, Windows x64 and Windows ARM64.".into(),
            )),
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Mac => "darwin-aarch64",
            Self::Windows => "windows-x86_64",
            Self::WindowsArm => "windows-aarch64",
        }
    }

    pub(super) fn archive(self) -> &'static str {
        match self {
            Self::Mac => "TruongCode-CLI-macOS-arm64.tar.gz",
            Self::Windows => "TruongCode-CLI-Windows-x64.zip",
            Self::WindowsArm => "TruongCode-CLI-Windows-arm64.zip",
        }
    }

    fn matches_binary(self, bytes: &[u8]) -> bool {
        match self {
            // MH_MAGIC_64, CPU_TYPE_ARM64 and MH_EXECUTE.
            Self::Mac => {
                bytes.starts_with(&[0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1])
                    && bytes.get(12..16) == Some(&2u32.to_le_bytes()[..])
            }
            Self::Windows | Self::WindowsArm => {
                let signature = if self == Self::WindowsArm {
                    b"PE\0\0\x64\xaa"
                } else {
                    b"PE\0\0\x64\x86"
                };
                let Some(offset) = bytes.get(60..64).and_then(|b| <[u8; 4]>::try_from(b).ok())
                else {
                    return false;
                };
                let at = u32::from_le_bytes(offset) as usize;
                bytes.starts_with(b"MZ")
                    && at >= 64
                    && bytes
                        .get(at..)
                        .is_some_and(|header| header.starts_with(signature))
            }
        }
    }
}

fn malformed() -> CliError {
    CliError::Message("Expected one signed CLI executable for this platform.".into())
}

fn read_file(input: impl Read, length: u64) -> Result<Vec<u8>, CliError> {
    if !(1..=MAX_BINARY).contains(&length) {
        return Err(malformed());
    }
    let mut bytes = Vec::new();
    input
        .take(length + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| malformed())?;
    if bytes.len() as u64 != length {
        return Err(malformed());
    }
    Ok(bytes)
}

fn mac_archive(bytes: &[u8]) -> Result<Vec<u8>, CliError> {
    let decoder = GzDecoder::new(bytes).take(MAX_BINARY + 1024 * 1024);
    let mut archive = tar::Archive::new(decoder);
    let binary = {
        let mut entries = archive.entries().map_err(|_| malformed())?;
        let file = entries
            .next()
            .ok_or_else(malformed)?
            .map_err(|_| malformed())?;
        let size = file.size();
        if !file.header().entry_type().is_file() || file.path_bytes().as_ref() != b"opencode-rs" {
            return Err(malformed());
        }
        let binary = read_file(file, size)?;
        if entries.next().is_some() {
            return Err(malformed());
        }
        binary
    };
    // Finish the gzip stream including the checksum. Only tar zero padding
    // may follow the single entry, with no second compressed stream.
    let mut tail = archive.into_inner();
    let mut padding = [0; 8192];
    loop {
        let n = tail.read(&mut padding).map_err(|_| malformed())?;
        if n == 0 {
            break;
        }
        if padding[..n].iter().any(|&byte| byte != 0) {
            return Err(malformed());
        }
    }
    if tail.limit() == 0 || !tail.into_inner().into_inner().is_empty() {
        return Err(malformed());
    }
    Ok(binary)
}

fn windows_archive(bytes: &[u8]) -> Result<Vec<u8>, CliError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| malformed())?;
    if archive.len() != 1 {
        return Err(malformed());
    }
    let file = archive.by_index(0).map_err(|_| malformed())?;
    if file.name_raw() != b"opencode-rs.exe" || !file.is_file() || file.encrypted() {
        return Err(malformed());
    }
    let size = file.size();
    read_file(file, size)
}

pub(super) fn extract(platform: Platform, bytes: &[u8]) -> Result<Vec<u8>, CliError> {
    let binary = match platform {
        Platform::Mac => mac_archive(bytes),
        Platform::Windows | Platform::WindowsArm => windows_archive(bytes),
    }?;
    if !platform.matches_binary(&binary) {
        return Err(malformed());
    }
    Ok(binary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn mach() -> Vec<u8> {
        let mut bytes = vec![0; 256];
        bytes[..8].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1]);
        bytes[12] = 2;
        bytes
    }

    fn pe() -> Vec<u8> {
        let mut bytes = vec![0; 256];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 96;
        bytes[96..102].copy_from_slice(b"PE\0\0\x64\x86");
        bytes
    }

    fn tarball(name: &str, bytes: &[u8], extra: bool) -> Vec<u8> {
        let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        archive.append_data(&mut header, name, bytes).unwrap();
        if extra {
            archive.append_data(&mut header, "second", bytes).unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap()
    }

    fn zipped(name: &str, bytes: &[u8], extra: bool) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        archive.start_file(name, options).unwrap();
        archive.write_all(bytes).unwrap();
        if extra {
            archive.start_file("second.exe", options).unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    #[test]
    fn only_one_arm64_executable_is_accepted_from_the_signed_mac_archive() {
        let mac = Platform::Mac;
        let mut valid = tarball("opencode-rs", &mach(), false);
        assert_eq!(extract(mac, &valid).unwrap(), mach());
        assert!(extract(mac, &tarball("sub/opencode-rs", &mach(), false)).is_err());
        assert!(extract(mac, &tarball("opencode-rs", &pe(), false)).is_err());
        assert!(extract(mac, &tarball("opencode-rs", &mach(), true)).is_err());
        assert!(extract(mac, &valid[..valid.len() - 4]).is_err());
        valid.extend_from_slice(&tarball("opencode-rs", &mach(), false));
        assert!(extract(mac, &valid).is_err());
    }

    #[test]
    fn windows_cli_requires_the_expected_file_name_architecture_and_archive_shape() {
        let win = Platform::Windows;
        let name = "opencode-rs.exe";
        let valid = zipped(name, &pe(), false);
        assert_eq!(extract(win, &valid).unwrap(), pe());
        assert!(extract(win, &zipped(name, &pe(), true)).is_err());
        assert!(extract(win, &zipped(name, &mach(), false)).is_err());
        assert!(extract(win, &zipped("../opencode-rs.exe", &pe(), false)).is_err());
        let mut wrong = pe();
        wrong[100] = 0;
        assert!(extract(win, &zipped(name, &wrong, false)).is_err());
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .add_symlink(name, "other", SimpleFileOptions::default())
            .unwrap();
        assert!(extract(win, &archive.finish().unwrap().into_inner()).is_err());
        assert!(extract(win, &valid[..10]).is_err());
    }

    #[test]
    fn signed_cli_platforms_resolve_by_os_and_executable_architecture() {
        for (os, arch, expected) in [
            ("macos", "aarch64", Platform::Mac),
            ("windows", "x86_64", Platform::Windows),
            ("windows", "aarch64", Platform::WindowsArm),
        ] {
            assert_eq!(Platform::for_target(os, arch).unwrap(), expected);
        }
        for (os, arch) in [
            ("macos", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86"),
        ] {
            assert!(Platform::for_target(os, arch).is_err());
        }
    }

    #[test]
    fn windows_cli_updates_cannot_exchange_arm64_and_x64_executables() {
        let win = Platform::Windows;
        let arm = Platform::WindowsArm;
        let name = "opencode-rs.exe";
        let mut native = pe();
        native[100..102].copy_from_slice(&0xaa64u16.to_le_bytes());
        let archive = zipped(name, &native, false);
        assert_eq!(extract(arm, &archive).unwrap(), native);
        assert!(extract(win, &archive).is_err());
        assert!(extract(arm, &zipped(name, &pe(), false)).is_err());
        assert!(extract(arm, &zipped(name, &native, true)).is_err());
        assert!(extract(arm, &zipped("other.exe", &native, false)).is_err());
        assert!(extract(arm, &zipped(name, &native[..101], false)).is_err());
        assert_eq!(arm.archive(), "TruongCode-CLI-Windows-arm64.zip");
        assert_eq!(arm.key(), "windows-aarch64");
    }

    #[test]
    fn declared_and_actual_lengths_are_both_enforced() {
        assert!(read_file(&b"x"[..], 0).is_err());
        assert!(read_file(&b"x"[..], MAX_BINARY + 1).is_err());
        assert!(read_file(&b"!"[..], 2).is_err());
        assert!(read_file(&b"hi"[..], 1).is_err());
    }
}
