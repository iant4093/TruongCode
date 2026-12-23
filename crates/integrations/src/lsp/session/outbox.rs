//! Nonblocking handoff to language-server stdin. A blocked server may be
//! holding a frame after removing it from the channel. Keep its byte budget
//! until the write and flush have finished or the transport is dropped.
use std::sync::Arc;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

// A source file is at most 2 MiB. Even JSON escaping each byte as a
// six-byte control sequence must leave room for its URI and RPC header.
const BYTE_LIMIT: usize = 16 * 1024 * 1024;
const FRAME_LIMIT: usize = 64;

pub(super) struct Frame {
    pub(super) bytes: Vec<u8>,
    _permit: OwnedSemaphorePermit,
}

pub(super) type Receiver = mpsc::Receiver<Frame>;

#[derive(Clone)]
pub(super) struct Sender {
    tx: mpsc::Sender<Frame>,
    bytes: Arc<Semaphore>,
}

pub(super) fn channel() -> (Sender, Receiver) {
    let (tx, rx) = mpsc::channel(FRAME_LIMIT);
    (
        Sender {
            tx,
            bytes: Arc::new(Semaphore::new(BYTE_LIMIT)),
        },
        rx,
    )
}

impl Sender {
    pub(super) fn enqueue(&self, bytes: Vec<u8>) -> bool {
        let Ok(size) = u32::try_from(bytes.capacity()) else {
            return false;
        };
        let Ok(permit) = self.bytes.clone().try_acquire_many_owned(size) else {
            return false;
        };
        self.tx
            .try_send(Frame {
                bytes,
                _permit: permit,
            })
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{writer_loop, RequestError, SessionInner};
    use super::*;
    use serde_json::Value;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;

    #[test]
    fn lsp_frame_bytes_cover_the_pending_write_and_release_on_drop() {
        let (sender, mut receiver) = channel();
        let limited = Sender {
            tx: sender.tx.clone(),
            bytes: Arc::new(Semaphore::new(10)),
        };
        assert!(limited.enqueue(vec![1; 6]));
        let writing = receiver.try_recv().unwrap();
        assert!(limited.enqueue(vec![2; 4]));
        assert!(!limited.enqueue(vec![3]));
        drop(writing);
        assert!(limited.enqueue(vec![3; 6]));
        assert!(!limited.enqueue(vec![4; 11]));
        drop(receiver);
        assert_eq!(limited.bytes.available_permits(), 10);
        assert!(!limited.enqueue(vec![5]));
        assert_eq!(limited.bytes.available_permits(), 10);
    }

    #[tokio::test]
    async fn blocked_server_overflow_cancels_the_writer_and_pending_requests() {
        let (inner, frames) = SessionInner::new(None);
        let (writer, mut server) = tokio::io::duplex(1);
        let job = tokio::spawn(writer_loop(inner.clone(), Box::new(writer), frames));
        let rpc = inner.clone();
        let wait = tokio::spawn(async move {
            rpc.request("initialize", Value::Null, Duration::from_secs(30))
                .await
        });
        let mut first = [0u8; 1];
        tokio::time::timeout(Duration::from_secs(3), server.read_exact(&mut first))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&first, b"C");
        // Leave the rest of the initialize request blocked on the pipe.
        for _ in 0..FRAME_LIMIT {
            assert!(inner.send_notification("test", Value::Null));
        }
        assert!(!inner.send_notification("over capacity", Value::Null));
        assert!(!inner.is_alive());
        tokio::time::timeout(Duration::from_secs(3), async {
            assert!(matches!(wait.await.unwrap(), Err(RequestError::Closed)));
            job.await.unwrap();
        })
        .await
        .unwrap();
    }
}
