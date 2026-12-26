use super::*;

#[test]
fn physical_changed_image_stays_in_private_review_and_returns_to_its_card() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let url = "http://127.0.0.1:1";
        let mut term = if mini {
            Pty::launch(root.path(), url, &["--no-replay"])
        } else {
            Pty::launch_mode(root.path(), url, &["tui"], None, None)
        };
        let ready = if mini {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        };
        term.wait(ready);
        let project = review_repository(root.path());
        let file = project.join("review-raster.png");
        let img = image::RgbImage::from_fn(8, 4, |x, _| {
            if x < 4 {
                image::Rgb([215u8, 20, 20])
            } else {
                image::Rgb([23u8, 87, 220])
            }
        });
        img.save(&file).unwrap();
        let original = fs::read(&file).unwrap();
        term.send(b"/diff worktree\r");
        let mut screen = WorkbenchScreen::new();
        let instruction = "Click to enlarge";
        let name = "review-raster.png";
        screen.wait(&mut term, &[name, instruction, "PNG "]);
        if mini {
            term.send(b"\r");
        } else {
            let contents = screen.parser.screen().contents();
            let (column, row) = contents
                .lines()
                .enumerate()
                .find_map(|(i, line)| {
                    let (left, _) = line.split_once(instruction)?;
                    Some((left.chars().count() + 2, i + 1))
                })
                .unwrap();
            term.send(format!("\x1b[<0;{column};{row}M\x1b[<0;{column};{row}m").as_bytes());
        }
        screen.wait(&mut term, &["Image 1 of 1", name, "8×4", "▀", "Fit"]);
        term.send(b"+");
        screen.wait(&mut term, &["Zoom ", "8×4", "%"]);
        term.send(b"\x1b");
        screen.check(&mut term, &[name, instruction], &["Image 1 of 1"]);
        term.send(b"q");
        term.wait(ready);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [name, instruction, "Image 1 of 1"] {
            assert!(!public.contains(private), "public preview: {private}");
        }
        assert_eq!(fs::read(file).unwrap(), original);
    }
}
