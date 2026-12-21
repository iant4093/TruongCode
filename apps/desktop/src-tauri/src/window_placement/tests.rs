use super::*;

const MAIN: Screen = Screen {
    origin: [0, 0],
    work: [0, 0],
    size: [1920, 1040],
    scale: 1.,
};
const LEFT: Screen = Screen {
    origin: [-3200, 0],
    work: [-3200, 32],
    size: [3200, 2096],
    scale: 2.,
};
const NORMAL: Bounds = Bounds {
    position: [-2960, 172],
    inner: [2400, 1600],
    outer: [2400, 1632],
};

fn normal() -> Frame {
    observe(None, Mode::Normal, LEFT, NORMAL).unwrap()
}

#[test]
fn initial_center_and_rescue_for_a_disconnected_monitor_both_fit_the_usable_area() {
    let initial = fit(None, &[MAIN]).unwrap();
    assert_eq!(initial.position, [320, 110]);
    assert_eq!(initial.client, [1280, 820]);
    assert_eq!(initial.minimum, [940., 620.]);
    assert!(!initial.maximized);
    let smaller = Screen {
        work: [0, 24],
        size: [1366, 720],
        ..MAIN
    };
    let fitted = fit(Some(normal()), &[smaller]).unwrap();
    assert_eq!(fitted.position, [83, 24]);
    assert_eq!(fitted.client, [1200, 704]);
    let tiny = Screen {
        size: [840, 510],
        scale: 1.5,
        ..MAIN
    };
    let compact = fit(Some(normal()), &[tiny]).unwrap();
    assert_eq!(compact.client, [840, 486]);
    assert_eq!(compact.position, [0, 0]);
    assert_eq!(compact.minimum, [560., 324.]);
    assert!(fit(None, &[]).is_none());
    assert!(fit(
        None,
        &[Screen {
            scale: f64::NAN,
            ..MAIN
        }]
    )
    .is_none());
    assert!(fit(
        None,
        &[Screen {
            size: [0, 1080],
            ..MAIN
        }]
    )
    .is_none());
    assert!(fit(
        None,
        &[Screen {
            work: [i32::MAX, 0],
            ..MAIN
        }]
    )
    .is_none());
}

#[test]
fn negative_origin_uses_monitor_local_dpi_and_the_current_taskbar() {
    let same = fit(Some(normal()), &[MAIN, LEFT]).unwrap();
    assert_eq!(same.client, NORMAL.inner);
    assert_eq!(same.position, NORMAL.position);
    let moved = Screen {
        work: [-3160, 60],
        scale: 1.25,
        ..LEFT
    };
    let fitted = fit(Some(normal()), &[MAIN, moved]).unwrap();
    assert_eq!(fitted.client, [1500, 1000]);
    assert_eq!(fitted.position, [-3010, 148]);
    let above = Screen {
        origin: [0, -1400],
        work: [48, -1378],
        size: [1952, 1340],
        ..MAIN
    };
    let clipped = Bounds {
        position: [-100, -1444],
        inner: [1100, 680],
        outer: [1120, 720],
    };
    let saved = observe(None, Mode::Normal, above, clipped).unwrap();
    assert_eq!(
        fit(Some(saved), &[MAIN, above]).unwrap().position,
        above.work
    );
    let edge = Bounds {
        position: [1432, -200],
        ..clipped
    };
    let saved = observe(None, Mode::Normal, above, edge).unwrap();
    assert_eq!(
        fit(Some(saved), &[MAIN, above]).unwrap().position,
        [880, -758]
    );
}

#[test]
fn minimize_tray_and_fullscreen_keep_the_normal_frame_and_maximized_flag() {
    let saved = normal();
    let zoomed = observe(
        Some(saved),
        mode(true, false, false, true),
        MAIN,
        Bounds {
            position: [-8, -8],
            inner: [1936, 1056],
            outer: [1936, 1056],
        },
    )
    .unwrap();
    let plan = fit(Some(zoomed), &[MAIN, LEFT]).unwrap();
    assert!(plan.maximized);
    assert_eq!(plan.client, [1200, 800]);
    assert_eq!(plan.position, [120, 70]);
    for state in [
        mode(false, false, false, true),
        mode(true, true, false, false),
        mode(true, false, true, false),
    ] {
        assert_eq!(state, Mode::Ignore);
        assert!(observe(Some(zoomed), state, MAIN, NORMAL).is_none());
    }
    for parked in [
        Bounds {
            position: [-32000, -32000],
            ..NORMAL
        },
        Bounds {
            inner: [0, 0],
            ..NORMAL
        },
    ] {
        assert!(observe(Some(saved), Mode::Normal, MAIN, parked).is_none());
    }
    let restored = observe(Some(zoomed), mode(true, false, false, false), LEFT, NORMAL).unwrap();
    assert_eq!(restored, saved);
    assert!(!fit(Some(restored), &[LEFT]).unwrap().maximized);
}

#[tokio::test]
async fn dock_or_tray_can_only_reveal_the_existing_main_and_update_flushes_the_latest_frame() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile");
    let history = History::open(path.clone());
    let app = tauri::test::mock_app();
    let other = tauri::WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    assert!(reveal(app.handle()).is_err());
    assert_eq!(other.label(), "settings");
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .visible(false)
        .build()
        .unwrap();
    open_with_history(&window, Some(history.clone())).unwrap();
    assert_eq!(app.webview_windows().len(), 2);
    assert!(reveal(app.handle()).is_ok());
    assert!(!path.exists());
    history.remember(normal());
    let maximized = observe(Some(normal()), Mode::Maximized, MAIN, NORMAL).unwrap();
    history.remember(maximized);
    // Fake monitor queries return None. Events must leave the most
    // recent good frame intact and never construct a fallback window.
    on_event(app.handle(), &WindowEvent::Focused(false));
    on_event(
        app.handle(),
        &WindowEvent::Resized(PhysicalSize::new(1000, 700)),
    );
    flush(app.handle()).await;
    assert_eq!(History::open(path.clone()).latest(), Some(maximized));
    assert_eq!(app.webview_windows().len(), 2);
    let restored = History::open(path);
    assert!(fit(restored.latest(), &[MAIN]).unwrap().maximized);
}

#[test]
fn appkit_uses_the_destination_backing_scale_while_windows_uses_desktop_pixels() {
    use tauri::{LogicalPosition, Position, Size};
    let screen = Screen {
        origin: origin(LEFT.origin, LEFT.scale, true),
        ..LEFT
    };
    let frame = observe(None, Mode::Normal, screen, NORMAL).unwrap();
    let target = fit(Some(frame), &[MAIN, screen]).unwrap();
    assert_eq!(
        coordinates(target, true),
        (
            Position::Logical(LogicalPosition::new(-1480., 86.)),
            Size::Logical(LogicalSize::new(1200., 800.))
        )
    );
    assert_eq!(
        coordinates(target, false),
        (
            Position::Physical(PhysicalPosition::new(-2960, 172)),
            Size::Physical(PhysicalSize::new(2400, 1600))
        )
    );
    // Same desktop points after the secondary display switches to 1x.
    let changed = Screen {
        origin: origin([-1600, 0], 1., true),
        work: [-1600, 16],
        size: [1600, 1048],
        scale: 1.,
    };
    let fitted = fit(Some(frame), &[MAIN, changed]).unwrap();
    assert_eq!(fitted.position, [-1480, 86]);
    assert_eq!(fitted.client, [1200, 800]);
    assert_eq!(origin(LEFT.origin, LEFT.scale, false), LEFT.origin);
}

#[test]
fn chat_frame_uses_smaller_minimum_and_clamps_to_the_current_screen() {
    let bounds = Bounds {
        position: [200, 100],
        inner: [560, 400],
        outer: [562, 422],
    };
    let saved = observe(None, Mode::Normal, MAIN, bounds).unwrap();
    let plan = geometry::fit_for(Some(saved), &[MAIN], [480, 360]).unwrap();
    assert_eq!(plan.client, [560, 400]);
    assert_eq!(plan.position, [200, 100]);
    assert_eq!(plan.minimum, [480., 360.]);
    let small = Screen {
        origin: [3000, 10],
        work: [3000, 10],
        size: [455, 310],
        scale: 1.5,
    };
    let plan = geometry::fit_for(Some(saved), &[small], [480, 360]).unwrap();
    assert!(plan.client[0] <= 455 && plan.client[1] <= 310);
    assert!(plan.position[0] >= 3000 && plan.position[1] >= 10);
}

#[test]
fn only_geometry_events_can_request_a_native_placement_sample() {
    assert!(changes_frame(&WindowEvent::Moved(PhysicalPosition::new(
        -100, 25
    ))));
    assert!(changes_frame(&WindowEvent::Resized(PhysicalSize::new(
        1200, 800
    ))));
    for event in [
        WindowEvent::Focused(true),
        WindowEvent::Focused(false),
        WindowEvent::Destroyed,
    ] {
        assert!(!changes_frame(&event));
    }
}

#[test]
fn geometry_callbacks_coalesce_until_the_main_loop_handles_the_sample() {
    let pending = PlacementPending::default();
    assert!(pending.begin());
    for _ in 0..20 {
        assert!(!pending.begin());
    }
    pending.reset();
    assert!(pending.begin());
}
