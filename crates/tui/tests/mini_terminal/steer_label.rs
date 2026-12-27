use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_pending_steer_click_needs_fresh_review_to_park_privately() {
    for mini in [true, false] {
        let (_root, server, mut term, release) = held_queue_turn(mini, "review-label.jsonl").await;
        term.send(b"\x1b[200~PENDING_PRIVATE\x1b[201~");
        term.wait_for_draft_frame("PENDING_PRIVATE");
        term.send(b"\x13");
        term.wait("Ctrl+S Review pending");
        if mini {
            // Mouse capture is restricted to the private screen.
            term.send(F12);
            term.wait(ENTER);
            term.wait("Pending steer");
            term.wait("\x1b[?25l");
        }
        // The empty editor hides its cursor while a turn runs.
        let start = term.mark;
        term.resize(32, 114);
        term.wait("Pending steer");
        term.wait("\x1b[?25l");
        let frame = String::from_utf8_lossy(&term.bytes[start..term.mark]);
        assert!(!frame.contains("PENDING_PRIVATE"));
        let (x, y) = control_position(&frame, 32, 114, "Pending steer");
        // A terminal read may contain a click and typeahead together.
        // Only a fresh key after painting can park the visible receipt.
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m\x11").as_bytes());
        term.wait("Pending steer 1 of 1");
        term.wait("PENDING_PRIVATE");
        term.wait("Move to paused queue");
        term.wait("\x1b[?25l");
        term.send(b"\x11");
        term.wait("1 paused");
        term.wait("\x1b[?25l");
        term.send(b"\x18q");
        term.wait("Queued prompts");
        term.wait("PENDING_PRIVATE");
        term.wait("\x1b[?25l");
        term.send(b"\x1b");
        term.wait("1 paused");
        term.wait("\x1b[?25l");
        if mini {
            term.send(F12);
            term.wait(LEAVE);
            term.wait("Working");
        }
        release.send(()).unwrap();
        term.wait(if mini { "Ready" } else { "ready" });
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].body.contains("PENDING_PRIVATE"));
        let public = Pty::primary(&term.bytes);
        for private in [
            "PENDING_PRIVATE",
            "Pending steer",
            "Move to paused queue",
            "Queued prompts",
        ] {
            assert!(!public.contains(private), "{public}");
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_waiting_count_omits_pending_slot_and_never_requeues_it_on_click() {
    for mini in [true, false] {
        let (_root, server, mut term, release) = held_queue_turn(mini, "waiting-slot.jsonl").await;
        term.send(b"PENDING_ORIGINAL\x11REMAINING_PRIVATE\x11\x18q");
        term.wait("Queued prompts");
        term.wait("PENDING_ORIGINAL");
        term.wait("Ctrl+S Review steer");
        term.wait("\x1b[?25l");
        term.send(b"\x13");
        term.wait("Steer with queued prompt 1?");
        term.wait("Ctrl+Y Steer");
        term.wait("\x1b[?25l");
        term.send(b"\x19");
        if mini {
            term.wait("Ctrl+S Review pending");
            term.send(F12);
            term.wait(ENTER);
        }
        term.wait("1 paused");
        term.wait("\x1b[?25l");
        let start = term.mark;
        term.resize(33, 115);
        term.wait("Pending steer");
        term.wait("1 paused");
        term.wait("\x1b[?25l");
        let frame = String::from_utf8_lossy(&term.bytes[start..term.mark]);
        assert!(!frame.contains("PENDING_ORIGINAL") && !frame.contains("REMAINING_PRIVATE"));
        let (x, y) = control_position(&frame, 33, 115, "1 paused");
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m\r").as_bytes());
        term.wait("Queued prompts");
        term.wait("REMAINING_PRIVATE");
        term.wait("Read only while steering");
        term.wait("\x1b[?25l");
        term.send(b"\x1b[3~\x1b[3~\x13\x15\r");
        term.resize(32, 114);
        term.wait("Queued prompts");
        term.wait("REMAINING_PRIVATE");
        term.wait("Read only while steering");
        term.wait("\x1b[?25l");
        assert_eq!(server.request_count(), 1);
        term.send(b"\x1b");
        term.wait("Pending steer");
        term.wait("\x1b[?25l");
        if mini {
            term.send(F12);
            term.wait(LEAVE);
            term.wait("Working");
        }
        release.send(()).unwrap();
        term.wait(if mini { "Ready" } else { "ready" });
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].body.matches("PENDING_ORIGINAL").count(), 1);
        assert!(requests
            .iter()
            .all(|req| !req.body.contains("REMAINING_PRIVATE")));
        let public = Pty::primary(&term.bytes);
        for private in [
            "PENDING_ORIGINAL",
            "REMAINING_PRIVATE",
            "Queued prompts",
            "Read only while steering",
        ] {
            assert!(!public.contains(private), "{public}");
        }
        server.shutdown().await;
    }
}
