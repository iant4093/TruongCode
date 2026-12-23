//! Native placement for the single workbench. The settings window and
//! embedded browser have no access to this state or to window-management IPC.
mod geometry;
mod persistence;
#[cfg(test)]
mod tests;

pub(crate) use geometry::Frame;
use geometry::{fit, observe, Bounds, Mode, Screen};
use persistence::History;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tauri::{
    AppHandle, LogicalSize, Manager, Monitor, PhysicalPosition, PhysicalSize, Runtime,
    WebviewWindow, WindowEvent,
};

// Tao reports AppKit display origins multiplied by each screen's own
// backing factor. Use desktop points for the matching key on macOS.
fn origin(position: [i32; 2], scale: f64, appkit: bool) -> [i32; 2] {
    if appkit && scale.is_finite() && scale > 0. {
        position.map(|p| (f64::from(p) / scale).round() as i32)
    } else {
        position
    }
}

fn screen(monitor: &Monitor) -> Screen {
    let area = monitor.work_area();
    Screen {
        origin: origin(
            [monitor.position().x, monitor.position().y],
            monitor.scale_factor(),
            cfg!(target_os = "macos"),
        ),
        work: [area.position.x, area.position.y],
        size: [area.size.width, area.size.height],
        scale: monitor.scale_factor(),
    }
}

fn plan<R: Runtime>(
    window: &WebviewWindow<R>,
    saved: Option<geometry::Frame>,
) -> Option<geometry::Plan> {
    fit(saved, &displays(window))
}

fn displays<R: Runtime>(window: &WebviewWindow<R>) -> Vec<Screen> {
    let primary = window.primary_monitor().ok().flatten();
    let monitors = window.available_monitors().unwrap_or_default();
    primary.iter().chain(&monitors).map(screen).collect()
}

/// Chat windows share platform coordinate conversion, with a smaller minimum.
pub(crate) fn restore_chat<R: Runtime>(window: &WebviewWindow<R>, saved: Frame) {
    if let Some(plan) = geometry::fit_for(Some(saved), &displays(window), [480, 360]) {
        apply(window, plan);
    }
}

// AppKit converts physical arguments using the *current* display's
// backing scale. Send destination points there, and native desktop pixels
// on Windows, where each monitor has its own effective DPI.
fn coordinates(plan: geometry::Plan, appkit: bool) -> (tauri::Position, tauri::Size) {
    let [x, y] = plan.position;
    let [width, height] = plan.client;
    let position = PhysicalPosition::new(x, y);
    let size = PhysicalSize::new(width, height);
    if appkit {
        (
            position.to_logical::<f64>(plan.scale).into(),
            size.to_logical::<f64>(plan.scale).into(),
        )
    } else {
        (position.into(), size.into())
    }
}

fn apply<R: Runtime>(window: &WebviewWindow<R>, plan: geometry::Plan) {
    let (position, size) = coordinates(plan, cfg!(target_os = "macos"));
    let [min_w, min_h] = plan.minimum;
    if window.set_position(position).is_err() {
        let _ = window.center();
        return;
    }
    let _ = window.set_min_size(Some(LogicalSize::new(min_w, min_h)));
    let _ = window.set_size(size);
    if plan.maximized {
        let _ = window.maximize();
    }
}

pub(crate) fn open<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    let history = window
        .app_handle()
        .path()
        .app_local_data_dir()
        .ok()
        .map(History::open);
    open_with_history(window, history)
}

fn open_with_history<R: Runtime>(
    window: &WebviewWindow<R>,
    history: Option<Arc<History>>,
) -> tauri::Result<()> {
    let saved = history.as_ref().and_then(|h| h.latest());
    if let Some(history) = history {
        window.app_handle().manage(PlacementPending::default());
        window.app_handle().manage(history);
    }
    if let Some(target) = plan(window, saved) {
        apply(window, target);
    }
    // Even a corrupt file or an unavailable monitor must leave the native
    // centered fallback usable. Never restore minimized or hidden state.
    if !cfg!(windows) || !window.is_visible().unwrap_or(false) {
        window.show()?;
    }
    if saved.is_none() {
        // Preserve the initial normal size if maximize is the user's
        // first action and there has never been a move or resize event.
        remember(window);
    }
    Ok(())
}

fn mode(visible: bool, minimized: bool, fullscreen: bool, maximized: bool) -> Mode {
    if !visible || minimized || fullscreen {
        Mode::Ignore
    } else if maximized {
        Mode::Maximized
    } else {
        Mode::Normal
    }
}

pub(crate) fn capture<R: Runtime>(window: &WebviewWindow<R>, last: Option<Frame>) -> Option<Frame> {
    let state = mode(
        window.is_visible().ok()?,
        window.is_minimized().ok()?,
        window.is_fullscreen().ok()?,
        window.is_maximized().ok()?,
    );
    if state == Mode::Ignore {
        return None;
    }
    let display = window.current_monitor().ok()??;
    if (display.scale_factor() - window.scale_factor().ok()?).abs() > f64::EPSILON {
        // The native move and scale notifications have not converged yet.
        return None;
    }
    let pos = window.outer_position().ok()?;
    let client = window.inner_size().ok()?;
    let outer = window.outer_size().ok()?;
    observe(
        last,
        state,
        screen(&display),
        Bounds {
            position: [pos.x, pos.y],
            inner: [client.width, client.height],
            outer: [outer.width, outer.height],
        },
    )
}

fn remember<R: Runtime>(window: &WebviewWindow<R>) {
    let Some(history) = window.app_handle().try_state::<Arc<History>>() else {
        return;
    };
    if let Some(frame) = capture(window, history.latest()) {
        history.remember(frame);
    }
}

/// A burst of native geometry notifications only needs one read of the
/// settled frame. No window handle is retained by its own event listener.
#[derive(Default)]
struct PlacementPending(AtomicBool);

impl PlacementPending {
    fn begin(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }

    fn reset(&self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(crate) fn changes_frame(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::Resized(_) | WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. }
    )
}

pub(crate) fn on_event<R: Runtime>(app: &AppHandle<R>, event: &WindowEvent) {
    if !changes_frame(event)
        || !app
            .try_state::<PlacementPending>()
            .is_some_and(|s| s.begin())
    {
        return;
    }
    // Calling run_on_main_thread directly from a window listener executes
    // inline. Post from a worker instead. The lookup and all native getters
    // then run together outside the resize or close callback.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            handle.state::<PlacementPending>().reset();
            if let Some(window) = handle.get_webview_window("main") {
                remember(&window);
            }
        });
    });
}

/// Both normal quit and an in-place updater may end the event loop before
/// the debounce timer fires. Never query the OS window from this late hook.
pub(crate) async fn flush<R: Runtime>(app: &AppHandle<R>) {
    if let Some(history) = app.try_state::<Arc<History>>() {
        let _ = tokio::time::timeout(Duration::from_millis(500), history.flush()).await;
    }
}

/// The display where a tray or Dock window was hidden may no longer exist.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn reveal<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or("The workbench has closed.")?;
    let hidden = !window.is_visible().unwrap_or(true);
    let minimized = window.is_minimized().unwrap_or(true);
    let placement = if (hidden || minimized) && !window.is_fullscreen().unwrap_or(true) {
        let saved = app.try_state::<Arc<History>>().and_then(|h| h.latest());
        plan(&window, saved)
    } else {
        None
    };
    if minimized {
        let _ = window.unminimize();
    }
    if let Some(target) = placement {
        if window.is_maximized().unwrap_or(false) {
            let _ = window.unmaximize();
        }
        apply(&window, target);
    }
    window.show().map_err(|_| "Could not show the workbench.")?;
    #[cfg(windows)]
    crate::system_tray::visibility(app, false);
    let _ = window.set_focus();
    Ok(())
}
