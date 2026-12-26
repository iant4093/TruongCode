use super::*;
use crate::tui::tabs::Tabs;
use opencode_storage::repository::SessionRecord;
use uuid::Uuid;

fn id(number: u128, created_at: i64) -> Identity {
    let mut tabs = Tabs::default();
    let row = SessionRecord {
        id: Uuid::from_u128(number),
        parent_id: None,
        title: "PRIVATE\x1b]2;bad\x07".into(),
        model_id: "private model".into(),
        workspace_path: "/private".into(),
        mode: opencode_core::AgentMode::Build,
        created_at,
        updated_at: created_at,
    };
    assert!(tabs.register_handoff(&row));
    tabs.find(row.id).unwrap().identity()
}

#[test]
fn program_status_emits_only_changed_records_and_uses_opaque_run_numbers() {
    use RunState::*;
    use State::Active;
    let armed = AtomicBool::new(false);
    let mut screen = Screen::default();
    let mut send = |frame: Option<&[(Identity, State)]>| {
        let mut out = vec![];
        screen.write(&mut out, &armed, frame).unwrap();
        String::from_utf8(out).unwrap()
    };
    let a = id(123, 1);
    let b = id(200, 1);
    let other = id(123, 2);
    assert_eq!(send(None), "");
    assert_eq!(send(Some(&[])), "\x1b]7501;state=idle:app=truongcode\x1b\\");
    assert_eq!(
        send(Some(&[(a, Active(Running)), (b, Active(Permission))])),
        concat!(
            "\x1b]7501;state=blocked:kind=permission:app=truongcode\x1b\\",
            "\x1b]7501;state=working:app=truongcode:id=t1\x1b\\",
            "\x1b]7501;state=blocked:kind=permission:app=truongcode:id=t2\x1b\\"
        )
    );
    assert_eq!(
        send(Some(&[(a, Active(Running)), (b, Active(Permission))])),
        ""
    );
    assert_eq!(
        send(Some(&[(b, Active(Permission)), (a, Active(Running))])),
        ""
    );
    assert_eq!(
        send(Some(&[(b, Active(Permission)), (a, Active(Question))])),
        concat!(
            "\x1b]7501;state=blocked:app=truongcode\x1b\\",
            "\x1b]7501;state=blocked:kind=question:app=truongcode:id=t1\x1b\\"
        )
    );
    assert_eq!(
        send(Some(&[(a, Active(Input))])),
        concat!(
            "\x1b]7501;state=clear:id=t2\x1b\\",
            "\x1b]7501;state=blocked:app=truongcode:id=t1\x1b\\"
        )
    );
    assert_eq!(
        send(Some(&[(other, Active(Running))])),
        concat!(
            "\x1b]7501;state=clear:id=t1\x1b\\",
            "\x1b]7501;state=working:app=truongcode\x1b\\",
            "\x1b]7501;state=working:app=truongcode:id=t3\x1b\\"
        )
    );
    assert_eq!(send(None), "\x1b]7501;state=clear\x1b\\");
    assert_eq!(send(None), "");
    assert!(!armed.load(Ordering::Acquire));
}

#[test]
fn program_status_recovers_after_editor_and_disarms_one_failed_sink() {
    let armed = AtomicBool::new(false);
    let mut screen = Screen::default();
    let mut out = vec![];
    screen.write(&mut out, &armed, Some(&[])).unwrap();
    clear(&mut out, &armed).unwrap();
    clear(&mut out, &armed).unwrap();
    screen.write(&mut out, &armed, Some(&[])).unwrap();
    assert_eq!(
        out,
        concat!(
            "\x1b]7501;state=idle:app=truongcode\x1b\\",
            "\x1b]7501;state=clear\x1b\\",
            "\x1b]7501;state=idle:app=truongcode\x1b\\"
        )
        .as_bytes()
    );
    let mut short = [0; 3];
    let next = [(id(999, 5), State::Active(RunState::Running))];
    assert!(screen
        .write(&mut &mut short[..], &armed, Some(&next))
        .is_err());
    assert!(armed.load(Ordering::Acquire));
    out.clear();
    screen.write(&mut out, &armed, Some(&next)).unwrap();
    assert!(out.is_empty());
    clear(&mut out, &armed).unwrap();
    assert_eq!(out, b"\x1b]7501;state=clear\x1b\\");
}

#[test]
fn program_status_unread_results_rank_below_work_and_keep_the_same_anonymous_id() {
    use State::{Active, Unseen};
    let (a, b, c, d) = (id(31, 1), id(32, 1), id(33, 1), id(34, 1));
    let working = Active(RunState::Running);
    let waiting = Active(RunState::Question);
    let done = Unseen(TerminalResult::Done);
    let error = Unseen(TerminalResult::Error);
    let armed = AtomicBool::new(false);
    let mut screen = Screen::default();
    let mut send = |frame: &[(Identity, State)]| {
        let mut out = vec![];
        screen.write(&mut out, &armed, Some(frame)).unwrap();
        String::from_utf8(out).unwrap()
    };
    send(&[(a, working), (b, working), (c, working), (d, working)]);
    assert_eq!(
        send(&[(a, done), (b, error), (c, working), (d, waiting)]),
        concat!(
            "\x1b]7501;state=blocked:kind=question:app=truongcode\x1b\\",
            "\x1b]7501;state=done:app=truongcode:id=t1\x1b\\",
            "\x1b]7501;state=error:app=truongcode:id=t2\x1b\\",
            "\x1b]7501;state=blocked:kind=question:app=truongcode:id=t4\x1b\\"
        )
    );
    assert_eq!(
        send(&[(c, working), (b, error), (a, done)]),
        "\x1b]7501;state=clear:id=t4\x1b\\\x1b]7501;state=working:app=truongcode\x1b\\"
    );
    assert_eq!(
        send(&[(b, error), (a, done)]),
        "\x1b]7501;state=clear:id=t3\x1b\\\x1b]7501;state=error:app=truongcode\x1b\\"
    );
    assert_eq!(send(&[(a, done), (b, error)]), "");
    assert_eq!(
        send(&[(a, done)]),
        "\x1b]7501;state=clear:id=t2\x1b\\\x1b]7501;state=done:app=truongcode\x1b\\"
    );
    assert_eq!(
        send(&[]),
        "\x1b]7501;state=clear:id=t1\x1b\\\x1b]7501;state=idle:app=truongcode\x1b\\"
    );
}
