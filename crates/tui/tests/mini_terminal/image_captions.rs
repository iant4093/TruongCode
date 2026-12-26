use super::*;
use opencode_core::MessagePart;

fn verify(term: &mut Pty, screen: &mut WorkbenchScreen) {
    let caption = "[image: pixel.png] ×2";
    screen.check(
        term,
        &["[Image 1] and [Image 1]", caption, "A single pixel."],
        &["iVBOR", "▀"],
    );
    let body = screen.parser.screen().contents();
    assert_eq!(body.matches("pixel.png").count(), 1, "{body}");
    assert_eq!(body.matches("[Image 1]").count(), 2, "{body}");
}

#[test]
fn repeated_image_captions_are_private_and_survive_resize_without_rewriting_the_prompt() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let part = MessagePart::image(
        "image/png",
        opencode_core::encode_base64(&png.into_inner()),
        Some("pixel.png".into()),
    );
    for args in [
        &["tui"][..],
        &["mini", "--replay-limit", "2"],
        &["mini", "--quiet", "--replay-limit", "2"],
    ] {
        let root = tempfile::tempdir().unwrap();
        let cmd = Pty::fixture_command(
            root.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let row = db.list_sessions().unwrap().pop().unwrap();
        let prompt = "Look at [Image 1] and [Image 1]";
        db.append_message(&Message::new(
            row.id,
            Role::User,
            vec![MessagePart::text(prompt), part.clone(), part.clone()],
            row.created_at + 5,
        ))
        .unwrap();
        db.append_message(&Message::text(
            row.id,
            Role::Assistant,
            "A single pixel.",
            row.created_at + 6,
        ))
        .unwrap();
        let before = db.load_messages(row.id).unwrap();
        let mut term = Pty::attach(cmd, false);
        verify(&mut term, &mut WorkbenchScreen::new());
        for (rows, cols) in [(24u16, 60u16), (30, 108)] {
            let mut screen = WorkbenchScreen {
                parser: vt100::Parser::new(rows.try_into().unwrap(), cols.try_into().unwrap(), 0),
                parsed: term.bytes.len(),
            };
            term.resize(rows, cols);
            verify(&mut term, &mut screen);
        }
        term.shutdown();
        assert_eq!(db.load_messages(row.id).unwrap(), before);
        let public = Pty::primary(&term.bytes);
        for private in ["pixel.png", "[Image 1]", "×2", "A single pixel."] {
            assert!(!public.contains(private));
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("iVBOR"));
    }
}
