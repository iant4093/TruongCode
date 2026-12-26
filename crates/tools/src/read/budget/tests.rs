use super::*;
use tokio::sync::oneshot;

#[tokio::test]
async fn a_detached_pdf_parser_owns_its_slot_until_it_releases_the_input() {
    let pool = Arc::new(Semaphore::new(1));
    let cancel = CancellationToken::new();
    let slot = PdfSlot::acquire(&pool, &cancel).await.unwrap();
    let (entered, ready) = oneshot::channel();
    let (release, wait) = oneshot::channel::<()>();
    let worker = slot.spawn(move || {
        let _ = entered.send(());
        let _ = wait.blocking_recv();
    });
    ready.await.unwrap();
    // Timing out the outer read drops its JoinHandle. The parser may
    // still be in a non-interruptible operation on the current page.
    drop(worker);
    cancel.cancel();
    assert_eq!(pool.available_permits(), 0);
    let next = CancellationToken::new();
    let queued = PdfSlot::acquire(&pool, &next);
    tokio::pin!(queued);
    tokio::select! {
        biased;
        _ = &mut queued => panic!("a second parser was admitted before the first returned"),
        _ = std::future::ready(()) => {}
    }
    release.send(()).unwrap();
    let acquired = queued.await.unwrap();
    assert_eq!(pool.available_permits(), 0);
    drop(acquired);
    assert_eq!(pool.available_permits(), 1);
}

#[tokio::test]
async fn cancelling_before_or_during_pdf_admission_never_consumes_a_free_slot() {
    let pool = Arc::new(Semaphore::new(1));
    let cancel = CancellationToken::new();
    let slot = PdfSlot::acquire(&pool, &cancel).await.unwrap();
    let queued = PdfSlot::acquire(&pool, &cancel);
    tokio::pin!(queued);
    tokio::select! {
        biased;
        _ = &mut queued => panic!("queued worker must await a slot"),
        _ = std::future::ready(()) => {}
    }
    cancel.cancel();
    assert!(matches!(queued.await, Err(ToolError::Cancelled)));
    drop(slot);
    assert!(matches!(
        PdfSlot::acquire(&pool, &cancel).await,
        Err(ToolError::Cancelled)
    ));
    assert_eq!(pool.available_permits(), 1);
}
