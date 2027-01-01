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
    assert!(reveal_main(&other, Focus::Required).is_err());
    assert_eq!(other.label(), "settings");
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .visible(false)
        .build()
        .unwrap();
    open_with_history(&window, Some(history.clone())).unwrap();
    assert_eq!(app.webview_windows().len(), 2);
    assert!(reveal(app.handle()).is_ok());
    assert!(reveal_main(&window, Focus::Required).is_ok());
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
fn settings_reports_activation_errors_while_tray_keeps_best_effort_focus() {
    assert!(Focus::Required.check(Ok(())).is_ok());
    assert!(Focus::BestEffort.check(Ok(())).is_ok());
    assert!(Focus::Required
        .check(Err(tauri::Error::WindowNotFound))
        .is_err());
    assert!(Focus::BestEffort
        .check(Err(tauri::Error::WindowNotFound))
        .is_ok());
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
fn fresh_chat_and_settings_fit_fractional_work_areas_before_the_builder_centers() {
    let display = Screen {
        origin: [-1920, -1200],
        work: [-1920, -1152],
        size: [1920, 1032],
        scale: 1.5,
    };
    assert_eq!(
        geometry::child_size(Some(display), [780.; 2], CHAT_MINIMUM),
        ([780., 688.], [480., 360.])
    );
    assert_eq!(
        geometry::child_size(Some(display), [954., 724.], [740, 520]),
        ([954., 688.], [740., 520.])
    );
    // A remembered Settings size can exceed both axes. The taskbar has
    // already been excluded from the native work area.
    let short = Screen {
        origin: [0, 0],
        work: [40, 0],
        size: [1326, 720],
        ..display
    };
    assert_eq!(
        geometry::child_size(Some(short), [1600., 1180.], [740, 520]),
        ([884., 480.], [740., 480.])
    );
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        for size in [[1366, 729], [895, 972], [641, 423]] {
            let screen = Screen {
                size,
                scale,
                ..display
            };
            for (request, minimum) in [([780.; 2], CHAT_MINIMUM), ([954., 724.], [740, 520])] {
                let (client, limit) = geometry::child_size(Some(screen), request, minimum);
                for i in 0..2 {
                    assert!(limit[i] > 0. && limit[i] <= client[i]);
                    assert_eq!(
                        (client[i] * scale).round() as u32,
                        size[i].min((request[i] * scale).round() as u32)
                    );
                    assert_eq!(
                        (limit[i] * scale).round() as u32,
                        size[i].min((f64::from(minimum[i]) * scale).round() as u32)
                    );
                }
            }
        }
    }
}

#[test]
fn child_defaults_survive_absent_displays_and_valid_chat_restores_use_the_saved_monitor() {
    for screen in [
        None,
        Some(MAIN),
        Some(Screen {
            scale: f64::NAN,
            ..MAIN
        }),
        Some(Screen {
            size: [0, 360],
            ..MAIN
        }),
    ] {
        assert_eq!(
            geometry::child_size(screen, [780.; 2], CHAT_MINIMUM),
            ([780.; 2], [480., 360.])
        );
        assert_eq!(
            geometry::child_size(screen, [954., 724.], [740, 520]),
            ([954., 724.], [740., 520.])
        );
    }
    let compact = Screen {
        size: [800, 602],
        scale: 2.,
        ..MAIN
    };
    assert_eq!(
        geometry::child_size(Some(compact), [780.; 2], CHAT_MINIMUM),
        ([400., 301.], [400., 301.])
    );
    let saved = geometry::fit_for(Some(normal()), &[compact, LEFT], CHAT_MINIMUM).unwrap();
    assert_eq!(saved.client, NORMAL.inner);
    assert_eq!(saved.position, NORMAL.position);
    assert_eq!(saved.minimum, [480., 360.]);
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

fn detached() -> geometry::Placement {
    let primary = geometry::Display {
        screen: MAIN,
        position: [0, 0],
        size: [1920, 1080],
    };
    geometry::Placement {
        bounds: Bounds {
            position: [-2400, 72],
            inner: [710, 416],
            outer: [712, 438],
        },
        scale: 1.,
        current: Some(primary),
        primary,
        displays: vec![primary],
    }
}

#[test]
fn disconnected_windows_keep_their_client_size_and_child_specific_limits() {
    let placement = detached();
    for (minimum, client, position) in [
        (geometry::MINIMUM, [940, 620], [489, 199]),
        (crate::settings_window::MINIMUM, [740, 520], [589, 249]),
        (CHAT_MINIMUM, [710, 416], [604, 301]),
    ] {
        let plan = geometry::recover(|| Some(placement.clone()), minimum, false).unwrap();
        assert_eq!(plan.client, client);
        assert_eq!(plan.minimum, minimum.map(f64::from));
        assert_eq!(plan.position, position);
        assert!(!plan.maximized);
    }
    let mut placement = detached();
    placement.primary.screen.scale = 1.5;
    placement.primary.screen.work = [40, 0];
    placement.primary.screen.size = [1326, 720];
    placement.displays = vec![placement.primary];
    placement.current = None;
    let plan = geometry::recover(|| Some(placement.clone()), geometry::MINIMUM, true).unwrap();
    assert_eq!(plan.position, [40, 0]);
    assert_eq!(plan.client, [1323, 687]);
    assert_eq!(plan.minimum, [882., 458.]);
    // The live title bar still takes 33 physical pixels even when that
    // exceeds the historical estimate cap on an unusually short display.
    placement.primary.screen.size[1] = 122;
    placement.displays[0] = placement.primary;
    let plan = geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, true).unwrap();
    assert_eq!(plan.client[1], 89);
    placement.primary.screen.size[1] = 33;
    placement.displays[0] = placement.primary;
    assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, true).is_none());
}

#[test]
fn a_single_outer_pixel_on_any_display_including_the_taskbar_blocks_recovery() {
    let mut placement = detached();
    placement.displays.push(geometry::Display {
        screen: LEFT,
        position: LEFT.origin,
        size: [3200, 2160],
    });
    for position in [
        [-3911, 0],   // frame border on the left monitor
        [1919, 1079], // bottom right of the primary, outside work area
        [0, -437],
        [-3200, 2159],
        [-2500, 50],
    ] {
        placement.bounds.position = position;
        assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, false).is_none());
    }
    placement.bounds.position = [-3912, 0];
    assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, false).is_some());
}

#[test]
fn appkit_checks_each_display_and_the_outer_frame_in_desktop_points() {
    let mut placement = detached();
    assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, true).is_none());
    placement.current = None;
    placement.displays.push(geometry::Display {
        screen: Screen {
            origin: [-1600, 0],
            ..LEFT
        },
        position: [-3200, 0],
        size: [3200, 2160],
    });
    // The left monitor ends at -1600 points, not -3200.
    assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, true).is_some());
    placement.bounds.position = [-2311, 0];
    assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, true).is_none());
    // A Retina frame at x=3839 still overlaps the 1x primary.
    placement.scale = 2.;
    placement.bounds.position = [3839, 200];
    assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, true).is_none());
    placement.bounds.position = [3900, 200];
    assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, true).is_some());
}

#[test]
fn unknown_or_contradictory_geometry_never_moves_a_visible_window() {
    let valid = detached();
    let rejected = |placement: geometry::Placement| {
        assert!(geometry::recover(|| Some(placement.clone()), CHAT_MINIMUM, false).is_none());
    };
    for bounds in [
        Bounds {
            position: [i32::MIN, 0],
            ..valid.bounds
        },
        Bounds {
            position: [-32000; 2],
            ..valid.bounds
        },
        Bounds {
            position: [i32::MAX, 0],
            ..valid.bounds
        },
        Bounds {
            inner: [0, 620],
            ..valid.bounds
        },
        Bounds {
            outer: [709, 438],
            ..valid.bounds
        },
        Bounds {
            outer: [710, 812],
            ..valid.bounds
        },
    ] {
        rejected(geometry::Placement {
            bounds,
            ..valid.clone()
        });
    }
    for scale in [0., 1.25, f64::NAN] {
        rejected(geometry::Placement {
            scale,
            ..valid.clone()
        });
    }
    rejected(geometry::Placement {
        current: None,
        ..valid.clone()
    });
    rejected(geometry::Placement {
        displays: vec![],
        ..valid.clone()
    });
    for display in [
        geometry::Display {
            size: [1920, 0],
            ..valid.primary
        },
        geometry::Display {
            position: [i32::MAX, 0],
            ..valid.primary
        },
        geometry::Display {
            size: [2048, 1080],
            ..valid.primary
        },
        geometry::Display {
            screen: Screen {
                scale: f64::NAN,
                ..MAIN
            },
            ..valid.primary
        },
    ] {
        rejected(geometry::Placement {
            displays: vec![valid.primary, display],
            ..valid.clone()
        });
    }
}

#[test]
fn a_late_drag_resize_visibility_or_monitor_change_cancels_the_recovery() {
    let first = detached();
    let mut moved = first.clone();
    moved.bounds.position[0] += 1;
    let mut resized = first.clone();
    resized.bounds.inner[1] -= 1;
    let mut changed = first.clone();
    changed.displays[0].screen.size[1] -= 1;
    for second in [None, Some(moved), Some(resized), Some(changed)] {
        let mut samples = [Some(first.clone()), second].into_iter();
        assert!(geometry::recover(|| samples.next().flatten(), CHAT_MINIMUM, false).is_none());
        assert!(samples.next().is_none());
    }
    let mut reads = 0;
    let mut visible = first.clone();
    visible.bounds.position = [200, 40];
    assert!(geometry::recover(
        || {
            reads += 1;
            Some(visible.clone())
        },
        CHAT_MINIMUM,
        false
    )
    .is_none());
    assert_eq!(reads, 1);
}
