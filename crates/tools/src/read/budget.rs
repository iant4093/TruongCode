//! Both PDF paths buffer the file and construct a document tree. A detached
//! parser still holds these allocations, even after the caller has moved on.
use opencode_core::ToolError;
use std::sync::{Arc, LazyLock};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::PDF_EXTRACT_TIMEOUT;

// Two in-flight extractions can already hold 64 MiB of compressed input.
// Keep this separate from directory scans and ordinary text reads.
static PARSERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(2)));

pub(super) struct PdfSlot(OwnedSemaphorePermit);

impl PdfSlot {
    pub(super) async fn reserve(cancel: &CancellationToken) -> Result<Self, ToolError> {
        Self::acquire(&PARSERS, cancel).await
    }

    async fn acquire(pool: &Arc<Semaphore>, cancel: &CancellationToken) -> Result<Self, ToolError> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ToolError::Cancelled),
            result = tokio::time::timeout(PDF_EXTRACT_TIMEOUT, pool.clone().acquire_owned()) => {
                match result {
                    Ok(Ok(permit)) => Ok(Self(permit)),
                    Ok(Err(_)) => Err(ToolError::Cancelled),
                    Err(_) => Err(ToolError::InvalidInput(
                        "PDF readers are still busy. Retry this file after the other reads finish.".into()
                    )),
                }
            }
        }
    }

    pub(super) fn spawn<T: Send + 'static>(
        self,
        parse: impl FnOnce() -> T + Send + 'static,
    ) -> JoinHandle<T> {
        tokio::task::spawn_blocking(move || {
            let _permit = self.0;
            parse()
        })
    }
}

#[cfg(test)]
mod tests;
