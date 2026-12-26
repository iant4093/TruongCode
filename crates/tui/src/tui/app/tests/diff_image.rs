use super::{
    fork_picker::draw,
    git_diff::{open, panel, response},
    new_worktree::{git, init},
    *,
};
use crate::tui::media::Preview;
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{self, Down, Drag, ScrollUp, Up},
};
use image::{ImageFormat, RgbaImage};
use ratatui::layout::Rect;
use std::{fs, io::Cursor};

fn bytes(format: ImageFormat, shade: u8) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let image = RgbaImage::from_fn(16, 8, |x, _| {
        if x < 8 {
            image::Rgba([shade, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 170, 255])
        }
    });
    image::DynamicImage::ImageRgba8(image)
        .to_rgb8()
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

fn repo(provider: &MockAnthropic) -> TuiFixture {
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    f
}

fn visible(host: &Host) -> bool {
    panel(host)
        .preview
        .as_ref()
        .is_some_and(|window| matches!(window.preview, Preview::Ready(_)))
}

fn mouse(kind: MouseEventKind, rect: Rect) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column: rect.x,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    })
}

async fn click(host: &mut Host, rect: Rect) {
    host.handle_terminal_event(mouse(Down(Left), rect)).await;
    host.handle_terminal_event(mouse(Up(Left), rect)).await;
}

async fn load(host: &mut Host) -> Background {
    let card = draw(host, 106, 30);
    assert!(card.contains("Click to enlarge"), "{card}");
    host_key_plain(host, KeyCode::Enter).await;
    let pending = draw(host, 106, 30);
    assert!(pending.contains("Opening image"), "{pending}");
    response(host).await
}

#[tokio::test]
async fn changed_image_is_opt_in_bounded_and_local_and_escape_restores_the_review() {
    let provider = MockAnthropic::start().await;
    let f = repo(&provider);
    let path = f.workspace.join("card.PNG");
    let encoded = bytes(ImageFormat::Png, 200);
    fs::write(&path, &encoded).unwrap();
    let mut host = test_host(&f).await;
    let transcript = host.state.transcript.len();
    open(&mut host, "/diff worktree").await;
    assert_eq!(panel(&host).files.len(), 1);
    assert!(panel(&host).preview.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(
        panel(&host).preview.is_none(),
        "no pre-paint keyboard activation"
    );
    let row = draw(&mut host, 116, 30);
    assert!(
        row.contains("card.PNG") && row.contains("PNG ") && !row.contains("Empty file"),
        "{row}"
    );
    host_key_plain(&mut host, KeyCode::Char('m')).await;
    assert!(panel(&host).current().unwrap().reviewed);
    assert!(panel(&host).review_file().is_none());
    let message = load(&mut host).await;
    host.handle_background(message).await;
    let image = draw(&mut host, 94, 25);
    assert!(
        image.contains("Image 1 of 1")
            && image.contains("16×8")
            && image.contains("▀")
            && image.contains("card.PNG"),
        "{image}"
    );
    assert!(visible(&host));
    let Preview::Ready(image) = &panel(&host).preview.as_ref().unwrap().preview else {
        panic!("decoded still")
    };
    assert_eq!(image.pixels.get_pixel(0, 0).0, [200, 0, 0, 255]);
    assert_eq!(image.pixels.get_pixel(15, 0).0, [0, 0, 170, 255]);
    for (key, label) in [('+', "Zoom "), ('r', "Fit"), ('f', "Fill")] {
        host_key_plain(&mut host, KeyCode::Char(key)).await;
        let screen = draw(&mut host, 104, 27);
        assert!(screen.contains(label), "{screen}");
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    let screen = draw(&mut host, 108, 22);
    assert!(
        screen.contains("Click to enlarge")
            && screen.contains("1 reviewed")
            && !screen.contains("Image 1"),
        "{screen}"
    );
    assert!(panel(&host).preview.is_none() && panel(&host).loading.is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.transcript.len(), transcript);
    assert!(host.state.composer.text().is_empty());
    assert_eq!(fs::read(&path).unwrap(), encoded);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_image_click_requires_painted_card_and_matching_release_and_discards_late_results()
{
    let provider = MockAnthropic::start().await;
    let f = repo(&provider);
    fs::write(f.workspace.join("photo.jpg"), bytes(ImageFormat::Jpeg, 155)).unwrap();
    let mut host = test_host(&f).await;
    host.state.view.mouse_capture = true;
    open(&mut host, "/diff worktree").await;
    draw(&mut host, 114, 26);
    let hit = panel(&host).painted.image.unwrap().0;
    host.handle_terminal_event(mouse(Down(Left), hit)).await;
    host.handle_terminal_event(mouse(Drag(Left), hit)).await;
    host.handle_terminal_event(mouse(Up(Left), hit)).await;
    assert!(panel(&host).preview.is_none());
    host.handle_terminal_event(mouse(Down(Left), hit)).await;
    host.handle_terminal_event(Event::Resize(87, 27)).await;
    host.handle_terminal_event(mouse(Up(Left), hit)).await;
    assert!(panel(&host).preview.is_none());
    draw(&mut host, 114, 26);
    let hit = panel(&host).painted.image.unwrap().0;
    click(&mut host, hit).await;
    assert!(panel(&host).loading.is_some());
    let old = response(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    let live = load(&mut host).await;
    host.handle_background(old).await;
    assert!(!visible(&host) && panel(&host).loading.is_some());
    host.handle_background(live).await;
    assert!(visible(&host));
    draw(&mut host, 114, 26);
    let view = panel(&host).painted.viewport.unwrap();
    host.handle_terminal_event(mouse(ScrollUp, view)).await;
    let frame = draw(&mut host, 114, 26);
    assert!(frame.contains("Zoom "), "{frame}");
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(panel(&host).preview.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_image_disallows_branch_denied_hidden_oversize_links_and_deleted_paths() {
    let provider = MockAnthropic::start().await;
    let f = repo(&provider);
    f.write_global_config(
        "[permissions]\nread = { '**/private' = 'deny' }\nglob = { '**/secret.png' = 'deny' }\n",
    );
    git(&f, &["checkout", "-qb", "new-branch"]);
    let png = bytes(ImageFormat::Png, 55);
    for path in ["deleted.png", "old.png", "tracked.png"] {
        fs::write(f.workspace.join(path), &png).unwrap();
    }
    // Both PNGs can have the same byte length. On Git builds with
    // coarse file times, indexing and rewriting within one tick can
    // make the edit invisible to Git. Give the *baseline* an older
    // timestamp, leaving the real worktree edit and index untouched.
    let tracked = f.workspace.join("tracked.png");
    fs::File::options()
        .write(true)
        .open(&tracked)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
        .unwrap();
    git(&f, &["add", "deleted.png", "old.png", "tracked.png"]);
    git(&f, &["commit", "-qm", "before"]);
    git(&f, &["mv", "old.png", "renamed.png"]);
    git(&f, &["rm", "deleted.png"]);
    for name in [
        "private/forbidden.png",
        ".hidden/image.png",
        "secret.png",
        "test.credentials.png",
        "unrelated.bin",
        "tui-test-key.png",
    ] {
        let path = f.workspace.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &png).unwrap();
    }
    fs::write(&tracked, bytes(ImageFormat::Png, 33)).unwrap();
    assert_ne!(fs::read(&tracked).unwrap(), png);
    assert_eq!(
        git(
            &f,
            &[
                "-c",
                "diff.autoRefreshIndex=false",
                "diff",
                "--name-status",
                "HEAD",
                "--",
                "tracked.png"
            ]
        ),
        "M\ttracked.png"
    );
    let large = fs::File::create(f.workspace.join("large.png")).unwrap();
    large
        .set_len(opencode_core::document::MAX_MESSAGE_IMAGE_BYTES as u64 + 1)
        .unwrap();
    drop(large);
    let outside = f.workspace.parent().unwrap().join("other.png");
    fs::write(&outside, &png).unwrap();
    fs::hard_link(&outside, f.workspace.join("alias.png")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, f.workspace.join("link.png")).unwrap();
    let mut host = test_host(&f).await;
    open(&mut host, "/diff worktree").await;
    let screen = draw(&mut host, 116, 35);
    let paths: Vec<_> = panel(&host)
        .files
        .iter()
        .filter(|file| file.raster.is_some())
        .map(|file| file.path.as_str())
        .collect();
    assert!(!panel(&host).limited, "{screen}");
    assert_eq!(paths, ["tracked.png"], "{screen}");
    for path in [
        "forbidden",
        "secret.png",
        "credentials",
        "alias.png",
        "link.png",
        "tui-test-key",
        "large.png",
        ".hidden",
        "deleted.png",
    ] {
        assert!(!screen.contains(path), "{screen}");
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    open(&mut host, "/diff branch").await;
    assert!(panel(&host).files.iter().all(|file| file.raster.is_none()));
    assert!(!draw(&mut host, 114, 27).contains("Click to enlarge"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_image_never_decodes_a_mismatched_type_or_an_uncommitted_file_now_saved_in_head() {
    let provider = MockAnthropic::start().await;
    for commit in [false, true] {
        let f = repo(&provider);
        let kind = if commit {
            ImageFormat::Gif
        } else {
            ImageFormat::Png
        };
        fs::write(f.workspace.join("frame.gif"), bytes(kind, 23)).unwrap();
        let mut host = test_host(&f).await;
        open(&mut host, "/diff worktree").await;
        if commit {
            git(&f, &["add", "frame.gif"]);
            git(&f, &["commit", "-qm", "saved"]);
        }
        let message = load(&mut host).await;
        host.handle_background(message).await;
        let frame = draw(&mut host, 106, 28);
        assert!(
            frame.contains("Preview unavailable") && !frame.contains('▀'),
            "{frame}"
        );
        assert!(!visible(&host));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(panel(&host).preview.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_image_rechecks_owner_access_and_file_generation_at_dispatch_and_delivery() {
    let provider = MockAnthropic::start().await;
    for change in [
        "replaced", "before", "after", "policy", "agent", "secret", "link",
    ] {
        let f = repo(&provider);
        let path = f.workspace.join("sensitive-frame.webp");
        let data = bytes(ImageFormat::WebP, 72);
        fs::write(&path, &data).unwrap();
        let mut host = test_host(&f).await;
        open(&mut host, "/diff worktree").await;
        if change == "before" {
            fs::write(&path, [0; 31]).unwrap();
        }
        let message = load(&mut host).await;
        match change {
            "replaced" => {
                fs::rename(&path, f.workspace.join("other.webp")).unwrap();
                fs::write(&path, &data).unwrap();
            }
            "before" => {}
            "after" => fs::write(&path, [0; 47]).unwrap(),
            "policy" => f.write_global_config(
                "[permissions]\nread = { '**/sensitive-frame.webp' = 'deny' }\n",
            ),
            "agent" => host.active_agent = Some("changed-owner".to_owned()),
            "secret" => {
                use opencode_integrations::env_secrets::EnvSecretScope;
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "REVIEW_TOKEN",
                        "sensitive-frame",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "link" => fs::hard_link(&path, f.workspace.join("also.webp")).unwrap(),
            _ => unreachable!(),
        }
        host.handle_background(message).await;
        assert!(
            host.state.displayed_diff().is_none(),
            "stale review still shown for {change}"
        );
        let screen = draw(&mut host, 106, 30);
        assert!(
            !screen.contains("sensitive-frame") && !screen.contains("Image 1 of 1"),
            "{change}: {screen}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_image_limits_and_credential_changes_during_review_withhold_the_card() {
    let provider = MockAnthropic::start().await;
    for truncated in [true, false] {
        let f = repo(&provider);
        fs::write(
            f.workspace.join("hide-card.png"),
            bytes(ImageFormat::Png, 72),
        )
        .unwrap();
        if truncated {
            f.write_workspace_file("large.txt", &"a".repeat(90_000));
        }
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/diff worktree").await;
        let reply = response(&mut host).await;
        if !truncated {
            use opencode_integrations::env_secrets::EnvSecretScope;
            host.secret_store
                .set(
                    &host.runtime.workspace_root,
                    "CARD_TOKEN",
                    "hide-card",
                    EnvSecretScope::Project,
                )
                .unwrap();
        }
        host.handle_background(reply).await;
        assert_eq!(panel(&host).limited, truncated);
        let screen = draw(&mut host, 106, 30);
        assert!(
            !screen.contains("hide-card") && !screen.contains("Click to enlarge"),
            "{screen}"
        );
        assert!(panel(&host).files.iter().all(|f| f.raster.is_none()));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn untracked_hard_link_is_filtered_before_it_can_suppress_an_unrelated_image() {
    use opencode_storage::{git_review::review_git_changes_guarded, review::ReviewSource};
    let provider = MockAnthropic::start().await;
    let f = repo(&provider);
    let original = f.workspace.parent().unwrap().join("outside.png");
    let external = bytes(ImageFormat::Png, 224);
    fs::write(&original, &external).unwrap();
    fs::hard_link(&original, f.workspace.join("alias.png")).unwrap();
    fs::write(f.workspace.join("visible.png"), bytes(ImageFormat::Png, 17)).unwrap();

    // A caller which fails to prefilter links gets an incomplete review.
    // Storage must never turn that failure into permission to show a file.
    let raw = review_git_changes_guarded(
        &f.workspace,
        Uuid::nil(),
        ReviewSource::Uncommitted,
        None,
        |_| true,
    )
    .unwrap();
    assert!(raw.totals.truncated);
    assert!(raw
        .files
        .iter()
        .any(|row| row.path == "alias.png" && row.truncated && row.diff.is_empty()));
    assert!(raw
        .files
        .iter()
        .any(|row| row.path == "visible.png" && row.binary && !row.truncated));

    let mut host = test_host(&f).await;
    open(&mut host, "/diff worktree").await;
    let screen = draw(&mut host, 108, 26);
    assert!(
        !panel(&host).limited && !screen.contains("alias.png"),
        "{screen}"
    );
    assert_eq!(panel(&host).files.len(), 1);
    assert_eq!(panel(&host).files[0].path, "visible.png");
    let message = load(&mut host).await;
    host.handle_background(message).await;
    let Preview::Ready(thumb) = &panel(&host).preview.as_ref().unwrap().preview else {
        panic!("expected the independent file")
    };
    assert_eq!(thumb.pixels.get_pixel(0, 0).0, [17, 0, 0, 255]);
    assert_eq!(fs::read(original).unwrap(), external);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
