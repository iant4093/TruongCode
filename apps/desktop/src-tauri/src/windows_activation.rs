//! A second ordinary launch can restore the existing Windows workbench,
//! including a tray window. The handoff carries only a request to show.
//! Neither process reads the other process's paths or command line.

#[cfg(windows)]
mod native;
#[cfg(windows)]
pub use native::Unavailable;
#[cfg(windows)]
pub(super) use native::{acquire, Launch, Listener};

use std::ffi::OsStr;

// Exact, length-delimited OS strings avoid lossy conversion. The executable,
// startup workspace and profile must all agree. Only an opaque, session-local
// event name is shared. The chosen project can subsequently change in-app.
fn name(parts: &[&OsStr]) -> String {
    let mut digest = blake3::Hasher::new();
    for part in parts {
        let bytes = part.as_encoded_bytes();
        digest.update(&(bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    format!(r"Local\TruongCode.Show.v1.{}", digest.finalize().to_hex())
}

/// A toolkit show request can succeed while the native window remains
/// hidden. Only the actual visible, non-iconic state acknowledges a launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Visibility {
    Hidden,
    Minimized,
    Visible,
}

fn confirm_visibility(
    inspect: impl Fn() -> Option<Visibility>,
    restore: impl FnOnce(Visibility),
) -> bool {
    let Some(state) = inspect() else { return false };
    if state == Visibility::Visible {
        return true;
    }
    restore(state);
    inspect() == Some(Visibility::Visible)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_requires_a_visible_workbench_after_native_restore() {
        use std::cell::Cell;
        use Visibility::{Hidden, Minimized, Visible};
        for before in [Hidden, Minimized] {
            for after in [None, Some(Hidden), Some(Minimized), Some(Visible)] {
                let state = Cell::new(Some(before));
                let acknowledged = confirm_visibility(
                    || state.get(),
                    |observed| {
                        assert_eq!(observed, before);
                        state.set(after);
                    },
                );
                assert_eq!(state.get(), after);
                assert_eq!(acknowledged, after == Some(Visible));
            }
        }
        assert!(confirm_visibility(
            || Some(Visible),
            |_| panic!("already visible")
        ));
        assert!(!confirm_visibility(
            || None,
            |_| panic!("unavailable window")
        ));
    }

    #[test]
    fn activation_scope_is_local_opaque_and_separates_installations_workspaces_and_profiles() {
        let fields = [
            "private installer",
            "project 一",
            "config",
            "data",
            "webview",
        ];
        let key = |values: [&str; 5]| name(&values.map(OsStr::new));
        let original = key(fields);
        assert!(original.starts_with(r"Local\TruongCode.Show."));
        assert!(original.len() < 200);
        assert_eq!(original, key(fields));
        for i in 0..fields.len() {
            assert!(!original.contains(fields[i]));
            let mut other = fields;
            other[i] = "another";
            assert_ne!(key(other), original);
        }
        assert_ne!(
            name(&["ab".as_ref(), "c".as_ref()]),
            name(&["a".as_ref(), "bc".as_ref()])
        );
    }
}
