use super::*;

fn feed(sink: Arc<dyn TerminalEventSink>, data: Vec<u8>, closed: bool) {
    let manager = TerminalManager::new(sink);
    let mut reader = Reader::Blocking(Box::new(std::io::Cursor::new(data)));
    drain_output(
        &manager.shared,
        "owner",
        &mut reader,
        &AtomicBool::new(closed),
    );
}

#[test]
fn native_sink_keeps_bounded_binary_chunks_without_encoding_or_decoding() {
    #[derive(Default)]
    struct Raw(Mutex<Vec<Vec<u8>>>);
    impl TerminalEventSink for Raw {
        fn output(&self, _: &TerminalOutputEvent) {
            panic!("unexpected encoded fallback");
        }
        fn bytes(&self, id: &str, bytes: &[u8]) {
            assert_eq!(id, "owner");
            assert!(bytes.len() <= READ_CHUNK_BYTES);
            self.0.lock().unwrap().push(bytes.to_vec());
        }
        fn exit(&self, _: &TerminalExitEvent) {}
    }

    let sink = Arc::new(Raw::default());
    let mut payload = vec![0xff; READ_CHUNK_BYTES - 1];
    payload.extend_from_slice("🌊\0".as_bytes());
    feed(sink.clone(), payload.clone(), false);
    feed(sink.clone(), b"discard after close".to_vec(), true);
    let chunks = sink.0.lock().unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks.concat(), payload);
}

#[test]
fn default_sink_delivers_the_original_base64_envelope() {
    struct Encoded(mpsc::Sender<TerminalOutputEvent>);
    impl TerminalEventSink for Encoded {
        fn output(&self, event: &TerminalOutputEvent) {
            self.0.send(event.clone()).unwrap();
        }
        fn exit(&self, _: &TerminalExitEvent) {}
    }
    let (tx, rx) = mpsc::channel();
    feed(Arc::new(Encoded(tx)), vec![0, 255, 128, 0x0d], false);
    let event = rx.recv().unwrap();
    assert_eq!(event.id, "owner");
    assert_eq!(event.data_base64, "AP+ADQ==");
    assert!(rx.try_recv().is_err());
}
