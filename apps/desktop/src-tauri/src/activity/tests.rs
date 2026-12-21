use super::*;
use crate::questions::{
    PendingQuestion, QuestionBroker, QuestionEventSink, QuestionPrompt, QuestionResolved,
};
use crate::secret_requests::{NullSecretRequestSink, SecretRequestBroker, ValidatedSecretRequest};
use opencode_integrations::env_secrets::EnvSecretScope;

fn record() -> (Activity, Arc<Mutex<Vec<bool>>>) {
    let output = Arc::new(Mutex::new(Vec::new()));
    let trace = output.clone();
    (
        Activity::new(move |on| trace.lock().unwrap().push(on)),
        output,
    )
}

fn run(a: &Activity, session: Uuid) -> (Uuid, Lease) {
    let lease = a.begin(Some(session));
    let Some((_, Resource::Task(id))) = &lease.0 else {
        panic!("missing lease")
    };
    (*id, lease)
}

#[test]
fn overlapping_turns_and_independent_reviews_share_one_request() {
    let (a, log) = record();
    let (x, y) = (Uuid::new_v4(), Uuid::new_v4());
    let (_, first) = run(&a, x);
    let (_, other) = run(&a, y);
    let waiting = a.wait(x);
    let aside = a.independent();
    drop(other);
    assert_eq!(log.lock().unwrap().as_slice(), [true]);
    drop(aside);
    assert_eq!(log.lock().unwrap().as_slice(), [true, false]);
    drop(first);
    drop(waiting);
    assert_eq!(log.lock().unwrap().as_slice(), [true, false]);
}

#[test]
fn completed_worker_in_transit_never_parks_the_parent() {
    let (a, log) = record();
    let c = a.0.as_ref().unwrap();
    let session = Uuid::new_v4();
    let (root, turn) = run(&a, session);
    let worker = c.child(root, session, Uuid::new_v4(), true);
    let join = c.joining(root, session);
    drop(worker);
    assert_eq!(*log.lock().unwrap(), [true]);
    drop(join);
    drop(turn);
    assert_eq!(*log.lock().unwrap(), [true, false]);
}

#[test]
fn independent_running_tool_keeps_the_turn_awake_during_input() {
    let (a, log) = record();
    let c = a.0.as_ref().unwrap();
    let x = Uuid::new_v4();
    let (root, turn) = run(&a, x);
    let first = c.executing(root, x);
    let second = c.executing(root, x);
    let question = a.wait(x);
    assert_eq!(*log.lock().unwrap(), [true]);
    drop(second);
    assert_eq!(*log.lock().unwrap(), [true, false]);
    drop(question);
    drop(first);
    drop(turn);
    assert_eq!(*log.lock().unwrap(), [true, false, true, false]);
}

#[test]
fn nested_foreground_wait_releases_on_last_parallel_worker_exit() {
    let (a, log) = record();
    let c = a.0.as_ref().unwrap();
    let (x, y, z, w) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (id, turn) = run(&a, x);
    let foreground = c.child(id, x, y, false);
    let nested = c.child(id, y, z, false);
    let parallel = c.child(id, y, w, true);
    let wait = c.wait(Some(id), z);
    assert_eq!(log.lock().unwrap().as_slice(), [true]);
    drop(parallel);
    assert_eq!(log.lock().unwrap().as_slice(), [true, false]);
    drop(wait);
    drop(nested);
    drop(foreground);
    drop(turn);
    assert_eq!(log.lock().unwrap().as_slice(), [true, false, true, false]);
}

#[test]
fn live_parent_continues_through_parallel_wait_and_abort_discards_orphans() {
    let (a, log) = record();
    let c = a.0.as_ref().unwrap();
    let (parent, child) = (Uuid::new_v4(), Uuid::new_v4());
    let (id, turn) = run(&a, parent);
    let worker = c.child(id, parent, child, true);
    let wait = c.wait(Some(id), child);
    assert_eq!(log.lock().unwrap().as_slice(), [true]);
    let parent_wait = a.wait(parent);
    assert_eq!(log.lock().unwrap().as_slice(), [true, false]);
    drop(wait);
    drop(turn);
    assert_eq!(log.lock().unwrap().as_slice(), [true, false, true, false]);
    let (_, second) = run(&a, parent);
    drop(parent_wait);
    drop(worker);
    let _stale_wait = c.wait(Some(id), parent);
    let _stale_worker = c.child(id, parent, child, false);
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [true, false, true, false, true]
    );
    drop(second);
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [true, false, true, false, true, false]
    );
}

#[test]
fn late_question_notification_cannot_park_already_answered_work() {
    struct Late {
        published: std::sync::mpsc::SyncSender<Uuid>,
        release: Arc<std::sync::Barrier>,
    }
    impl QuestionEventSink for Late {
        fn asked(&self, pending: &PendingQuestion) {
            self.published.send(pending.id).unwrap();
            self.release.wait();
        }
        fn resolved(&self, _: &QuestionResolved) {}
    }
    let (a, log) = record();
    let session = Uuid::new_v4();
    let (_, turn) = run(&a, session);
    let release = Arc::new(std::sync::Barrier::new(2));
    let (published, rx) = std::sync::mpsc::sync_channel(1);
    let broker = Arc::new(
        QuestionBroker::new(Arc::new(Late {
            published,
            release: release.clone(),
        }))
        .with_activity(a.clone()),
    );
    let asking = broker.clone();
    let job = std::thread::spawn(move || {
        asking.ask(
            session,
            "one".into(),
            vec![QuestionPrompt {
                question: "Continue?".into(),
                header: None,
                options: vec![],
                multiple: false,
                custom: true,
            }],
        )
    });
    let id = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    assert_eq!(log.lock().unwrap().as_slice(), [true, false]);
    broker.skip(id).unwrap();
    assert_eq!(log.lock().unwrap().as_slice(), [true, false, true]);
    release.wait();
    assert_eq!(job.join().unwrap().unwrap().id(), id);
    drop(turn);
    assert_eq!(log.lock().unwrap().as_slice(), [true, false, true, false]);
}

#[test]
fn multiple_prompt_guards_must_all_finish_and_cannot_resume_another_turn() {
    let (a, log) = record();
    let session = Uuid::new_v4();
    let (_, turn) = run(&a, session);
    let broker = Arc::new(
        SecretRequestBroker::new(Arc::new(NullSecretRequestSink)).with_activity(a.clone()),
    );
    let ask = || {
        broker
            .ask(
                session,
                "local".into(),
                std::path::PathBuf::new(),
                ValidatedSecretRequest {
                    name: "TEST_VALUE".into(),
                    reason: None,
                    scope: EnvSecretScope::Project,
                },
            )
            .unwrap()
    };
    let secret = ask();
    let question = a.wait(session);
    broker.skip(secret.id()).unwrap();
    assert_eq!(log.lock().unwrap().as_slice(), [true, false]);
    drop(question);
    let orphan = ask();
    drop(turn);
    let (_, next) = run(&a, session);
    let still_pending = a.wait(session);
    broker.skip(orphan.id()).unwrap();
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [true, false, true, false, true, false]
    );
    drop(still_pending);
    drop(next);
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [true, false, true, false, true, false, true, false]
    );
}

#[tokio::test]
async fn abort_and_shutdown_release_leases_and_late_work_is_ignored() {
    let (a, log) = record();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = a.clone();
    let running = tokio::spawn(async move {
        let _lease = task.independent();
        let _ = tx.send(());
        std::future::pending::<()>().await;
    });
    rx.await.unwrap();
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    let last = a.independent();
    a.close();
    a.close();
    drop(last);
    drop(a.independent());
    assert_eq!(log.lock().unwrap().as_slice(), [true, false, true, false]);
}
