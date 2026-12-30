use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_startup_sends_once_and_reopens_the_same_chat_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let (template, db, turns, titles) = continue_fixture(temp.path(), true).await;
        let open = |first: bool| {
            let mut cmd = Command::new(template.get_program());
            cmd.current_dir(template.get_current_dir().unwrap())
                .env_clear()
                .envs(
                    template
                        .get_envs()
                        .filter_map(|(key, value)| value.map(|v| (key, v))),
                )
                .args([mode, "--session", "ses_new"]);
            if first {
                cmd.args(["--prompt", "HELLO_NAMED"]);
            }
            Pty::attach(cmd, false)
        };
        let mut first = open(true);
        WorkbenchScreen::new().wait(&mut first, &["All done", "● ready"]);
        first.shutdown();
        let rows = db.list_sessions().unwrap();
        assert_eq!(rows.len(), 1);
        let first_id = rows[0].id;
        let name = "ses_new".parse().unwrap();
        assert_eq!(
            db.named_session(&name, &rows[0].workspace_path)
                .unwrap()
                .unwrap()
                .id,
            first_id
        );
        let saved = db.load_messages(first_id).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(
            saved[0].parts,
            [opencode_core::MessagePart::text("HELLO_NAMED")]
        );
        let mut reopened = open(false);
        WorkbenchScreen::new().wait(&mut reopened, &["All done", "● ready"]);
        reopened.shutdown();
        assert_eq!(turns.request_count(), 1);
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert_eq!(db.load_messages(first_id).unwrap(), saved);
        for bytes in [&first.bytes, &reopened.bytes] {
            let public = Pty::primary(bytes);
            assert!(!public.contains("HELLO_NAMED") && !public.contains("ses_new"));
        }
        turns.shutdown().await;
        titles.shutdown().await;
    }
}
