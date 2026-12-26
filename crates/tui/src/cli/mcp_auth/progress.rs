//! A single temporary stderr line while an interactive sign-in is pending.
//! No raw mode, hidden cursor, background task or detached timer.
use crate::cli::progress::{Line, INTERVAL};
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use tokio::sync::Notify;

const LABEL: &str = "Waiting for sign-in";

pub(super) async fn during<F: Future>(
    work: F,
    printed: Option<Arc<Notify>>,
    interactive: bool,
    data: &Path,
) -> F::Output {
    if !interactive {
        return work.await;
    }
    let Some(mut line) = Line::new(LABEL, data) else {
        return work.await;
    };
    tokio::pin!(work);
    if let Some(ready) = printed {
        tokio::select! {
            result = &mut work => return result,
            () = ready.notified() => {}
        }
    }
    loop {
        tokio::select! {
            biased;
            result = &mut work => return result,
            () = tokio::time::sleep(INTERVAL) => {
                if !line.tick() {
                    // Losing terminal geometry must not interrupt sign-in.
                    drop(line);
                    return work.await;
                }
            }
        }
    }
}
