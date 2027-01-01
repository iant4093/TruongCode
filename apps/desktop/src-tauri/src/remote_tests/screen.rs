use super::*;
use crate::activity::ScreenHold;
use std::sync::atomic::AtomicUsize;

async fn fake_hold(active: &Arc<AtomicUsize>) -> Result<ScreenHold, String> {
    active.fetch_add(1, Ordering::SeqCst);
    let active = Arc::clone(active);
    Ok(ScreenHold::new(move || {
        active.fetch_sub(1, Ordering::SeqCst);
    }))
}

async fn no_acquisition() -> Result<ScreenHold, String> {
    panic!("unexpected display request")
}

#[tokio::test]
async fn remote_screen_is_opt_in_and_bound_to_this_running_server() {
    let control =
        RemoteControl::with_parts(MockBackend::new(), ScriptedTailscale::connected(), false);
    let active = Arc::new(AtomicUsize::new(0));
    let (_, started) = start_ephemeral(&control).await;
    let first = started.screen_revision.expect("revision");
    assert!(!started.keep_screen_active);
    assert_eq!(
        serde_json::to_value(&started).unwrap()["screenRevision"],
        first.to_string()
    );

    let error = control
        .set_screen_active(first, true, async { Err("declined".to_owned()) })
        .await;
    assert_eq!(error.unwrap_err(), "declined");
    let status = control.status().await;
    assert_eq!(status.screen_revision, Some(first));
    assert!(!status.keep_screen_active);
    let on = control
        .set_screen_active(first, true, fake_hold(&active))
        .await
        .unwrap();
    assert!(on.keep_screen_active);
    assert_ne!(on.screen_revision, Some(first));
    assert_eq!(active.load(Ordering::SeqCst), 1);
    let revision = on.screen_revision.unwrap();
    let refreshed = control.regenerate_pin().await.unwrap();
    assert!(refreshed.keep_screen_active);
    assert_eq!(refreshed.screen_revision, Some(revision));
    assert_ne!(refreshed.pairing_code, None);
    assert!(control
        .set_screen_active(first, false, no_acquisition())
        .await
        .is_err());
    assert!(control
        .set_screen_active(revision, true, no_acquisition())
        .await
        .is_err());
    assert_eq!(active.load(Ordering::SeqCst), 1);
    let off = control
        .set_screen_active(revision, false, no_acquisition())
        .await
        .unwrap();
    assert!(!off.keep_screen_active);
    assert_eq!(active.load(Ordering::SeqCst), 0);
    let revision = off.screen_revision.unwrap();
    control
        .set_screen_active(revision, true, fake_hold(&active))
        .await
        .unwrap();
    let stopped = control.stop().await;
    assert!(!stopped.keep_screen_active);
    assert!(stopped.screen_revision.is_none());
    assert_eq!(active.load(Ordering::SeqCst), 0);

    let (_, next) = start_ephemeral(&control).await;
    assert!(!next.keep_screen_active);
    assert_ne!(next.screen_revision, Some(revision));
    assert!(control
        .set_screen_active(revision, true, no_acquisition())
        .await
        .is_err());
    control
        .set_screen_active(next.screen_revision.unwrap(), true, fake_hold(&active))
        .await
        .unwrap();
    assert_eq!(active.load(Ordering::SeqCst), 1);
    control.shutdown().await;
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert!(control
        .set_screen_active(next.screen_revision.unwrap(), true, no_acquisition())
        .await
        .is_err());
}

#[tokio::test]
async fn remote_screen_late_acquisition_releases_only_its_own_hold() {
    let control =
        RemoteControl::with_parts(MockBackend::new(), ScriptedTailscale::connected(), false);
    let old = Arc::new(AtomicUsize::new(0));
    let new = Arc::new(AtomicUsize::new(0));
    let (_, started) = start_ephemeral(&control).await;
    let acquire = async {
        control.stop().await;
        let (_, next) = start_ephemeral(&control).await;
        control
            .set_screen_active(next.screen_revision.unwrap(), true, fake_hold(&new))
            .await
            .unwrap();
        fake_hold(&old).await
    };
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        control.set_screen_active(started.screen_revision.unwrap(), true, acquire),
    )
    .await
    .expect("stop never waits on main thread activation");
    assert!(result.is_err());
    assert_eq!(old.load(Ordering::SeqCst), 0);
    assert_eq!(new.load(Ordering::SeqCst), 1);
    assert!(control.status().await.keep_screen_active);
    control.stop().await;
    assert_eq!(new.load(Ordering::SeqCst), 0);
}
