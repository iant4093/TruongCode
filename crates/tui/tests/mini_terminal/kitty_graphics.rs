use super::*;

const IMAGE: &str = "private-kitty.png";
const UPLOAD: &str = "\x1b_Ga=T,f=24,t=d,";
const DELETE: &str = "\x1b_Ga=d,d=I,i=";

fn fixture(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Pty::fixture_command(
        root,
        "http://127.0.0.1:1",
        args,
        None,
        None,
        Some("true"),
        None,
    );
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::write(
        paths.data_dir.join("tui-view.json"),
        r#"{"image_previews":true}"#,
    )
    .unwrap();
    cmd.env("TERM", "xterm-kitty").env("TERM_PROGRAM", "kitty");
    cmd
}

// Consume a complete upload in bounded steps instead of repeatedly
// scanning the growing PTY buffer for an end marker.
fn uploaded(term: &mut Pty) -> u32 {
    term.wait(UPLOAD);
    let start = term.mark;
    term.wait(";");
    let header = std::str::from_utf8(&term.bytes[start..term.mark - 1]).unwrap();
    assert!(header.contains(",C=1,z=1,q=2,"));
    let id = header
        .split(',')
        .find_map(|pair| pair.strip_prefix("i="))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    assert_ne!(id, 0);
    let mut more = header.ends_with("m=1");
    let mut data = String::new();
    loop {
        let start = term.mark;
        term.wait("\x1b\\");
        let payload = std::str::from_utf8(&term.bytes[start..term.mark - 2]).unwrap();
        assert!(!payload.is_empty() && payload.len() <= 4096);
        data.push_str(payload);
        if !more {
            break;
        }
        assert_eq!(payload.len(), 4096);
        let pos = term.mark;
        term.wait(";");
        let more_text = std::str::from_utf8(&term.bytes[pos..term.mark]).unwrap();
        assert!(matches!(more_text, "\x1b_Gq=2,m=1;" | "\x1b_Gq=2,m=0;"));
        more = more_text.ends_with("1;");
    }
    term.wait("\x1b8");
    let data = opencode_core::image::decode_base64(&data).unwrap();
    assert!(data.chunks_exact(3).all(|rgb| rgb == [37, 41, 43]));
    id
}

#[test]
fn kitty_graphics_bounds_a_large_staged_image_and_returns_to_the_same_private_thumbnail() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cmd = fixture(root, &[mode, "--kitty-graphics", "--color=always"]);
        let file = root.join("project").join(IMAGE);
        image::RgbImage::from_pixel(1600, 1200, image::Rgb([37, 41, 43]))
            .save(&file)
            .unwrap();
        let mut term = Pty::attach_with_size(cmd, false, geometry(35, 122));
        term.wait("RECENT_REPLY");
        term.send(format!("/attach {IMAGE}\r").as_bytes());
        term.wait_for_draft_frame("1 staged");
        let chip = uploaded(&mut term);
        fs::remove_file(file).unwrap();
        term.send(b"\x1b[200~DRAFT_STAYS\x1b[201~");
        term.wait_for_draft_frame("DRAFT_STAYS");
        let start = term.mark;
        term.send(b"\x1b[<0;61;30M\x1b[<0;61;30m");
        term.wait("Attachments");
        term.wait("1600×1200");
        term.wait(&format!("{DELETE}{chip},q=2"));
        let large = uploaded(&mut term);
        let wire = String::from_utf8_lossy(&term.bytes[start..term.mark]);
        assert_eq!(wire.matches(UPLOAD).count(), 1);
        assert!(
            wire.contains("s=480,v=360,"),
            "unexpected preview dimensions"
        );
        let start = term.mark;
        term.send(b"\x1b[27u");
        term.wait(&format!("{DELETE}{large},q=2"));
        let again = uploaded(&mut term);
        let wire = String::from_utf8_lossy(&term.bytes[start..term.mark]);
        assert!(wire.contains("s=96,v=72,"));
        assert!(!wire.contains('▀'));
        term.resize(36, 124);
        term.wait(&format!("{DELETE}{again},q=2"));
        let resized = uploaded(&mut term);
        term.shutdown();
        let output = String::from_utf8_lossy(&term.bytes);
        assert_eq!(output.matches(UPLOAD).count(), 4);
        assert_eq!(output.matches(DELETE).count(), 4);
        assert!(output.contains(&format!("{DELETE}{resized},q=2")));
        assert!(!output.contains("iVBOR") && !output.contains("\x1b_Ga=q"));
        let primary = Pty::primary(&term.bytes);
        for secret in [IMAGE, "DRAFT_STAYS", "\x1b_G", "1600×1200"] {
            assert!(!primary.contains(secret));
        }
    }
}

#[test]
fn kitty_graphics_requires_explicit_compatible_private_output() {
    for condition in ["default", "tmux", "screen", "unknown", "mono", "scrollback"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut args = if condition == "scrollback" {
            vec!["mini", "--scrollback"]
        } else {
            vec!["tui"]
        };
        if condition != "default" {
            args.push("--kitty-graphics");
        }
        if condition == "mono" {
            args.push("--mono");
        }
        let mut cmd = fixture(root, &args);
        match condition {
            "tmux" => {
                cmd.env("TMUX", "fixture");
            }
            "screen" => {
                cmd.env("STY", "fixture");
            }
            "unknown" => {
                cmd.env("TERM", "xterm-256color").env_remove("TERM_PROGRAM");
            }
            _ => {}
        }
        let file = root.join("project").join(IMAGE);
        image::RgbImage::from_pixel(7, 6, image::Rgb([37, 41, 43]))
            .save(file)
            .unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait(if condition == "scrollback" {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        });
        term.send(format!("/attach {IMAGE}\r").as_bytes());
        term.wait_for_draft_frame("1 staged");
        if condition != "mono" {
            term.wait_for_draft_frame("▀");
        }
        term.shutdown();
        assert!(
            !String::from_utf8_lossy(&term.bytes).contains("\x1b_G"),
            "{condition}"
        );
    }
}

#[test]
fn kitty_graphics_clears_owned_pixels_before_suspend_and_termination() {
    for signal in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut cmd = fixture(root, &["tui", "--kitty-graphics"]);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::write(paths.data_dir.join("tui-view.json"),
            r#"{"image_previews":true,"terminal_title":true,"cursor_shape":"bar","cursor_blink":true}"#).unwrap();
        image::RgbImage::from_pixel(8, 6, image::Rgb([37, 41, 43]))
            .save(paths.workspace_root.join(IMAGE))
            .unwrap();
        // SAFETY: restore only the private child signal disposition before exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::signal(libc::SIGTERM, libc::SIG_DFL) == libc::SIG_ERR {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut term = Pty::attach(cmd, false);
        term.wait("RECENT_REPLY");
        term.send(format!("/attach {IMAGE}\r").as_bytes());
        let first = uploaded(&mut term);
        if signal {
            finish_signal_terminal(&mut term, libc::SIGTERM);
        } else {
            term.send(b"\x1a");
            term.wait(LEAVE);
            term.wait(ENTER);
            let resumed = uploaded(&mut term);
            term.shutdown();
            let out = String::from_utf8_lossy(&term.bytes);
            assert!(out
                .rfind(&format!("{DELETE}{resumed},q=2"))
                .is_some_and(|pos| pos < out.rfind(LEAVE).unwrap()));
            assert_eq!(out.matches(DELETE).count(), 2);
        }
        let out = String::from_utf8_lossy(&term.bytes);
        assert!(out
            .find(&format!("{DELETE}{first},q=2"))
            .is_some_and(|pos| pos < out.find(LEAVE).unwrap()));
        assert!(!Pty::primary(&term.bytes).contains("\x1b_G"));
    }
}
