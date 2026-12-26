//! Stop-aware Unix PTY master I/O. A readiness event is only a hint.
//! A terminal flush can consume the bytes between poll and the actual read.
//! Since duplicated descriptors share status flags, both directions must
//! tolerate EAGAIN. Closing an input handle must never inject a newline.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::{ReaderChunk, READER_POLL_MS, READ_CHUNK_BYTES};

pub(super) struct Input {
    file: File,
    stop: Arc<AtomicBool>,
}

pub(super) fn open(fd: BorrowedFd<'_>, stop: Arc<AtomicBool>) -> io::Result<(File, Input)> {
    let reader = File::from(fd.try_clone_to_owned()?);
    let writer = reader.try_clone()?;
    let raw = reader.as_raw_fd();
    // SAFETY: reader owns the live file description for both synchronous
    // fcntl calls. F_GETFL takes no argument, F_SETFL takes the status flags.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok((reader, Input { file: writer, stop }))
}

fn ready(file: &File, events: libc::c_short, stop: &AtomicBool) -> io::Result<bool> {
    let mut descriptor = libc::pollfd {
        fd: file.as_raw_fd(),
        events,
        revents: 0,
    };
    while !stop.load(Ordering::Acquire) {
        // SAFETY: The borrowed file keeps the descriptor live and poll
        // receives a single writable pollfd for this call.
        let result = unsafe { libc::poll(&mut descriptor, 1, READER_POLL_MS) };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if result == 0 {
            continue;
        }
        if descriptor.revents & events != 0 {
            return Ok(!stop.load(Ordering::Acquire));
        }
        if descriptor.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
    }
    Ok(false)
}

pub(super) fn read(file: &mut File, buffer: &mut [u8], stop: &AtomicBool) -> ReaderChunk {
    loop {
        match ready(file, libc::POLLIN, stop) {
            Ok(true) => {}
            Ok(false) => return ReaderChunk::Stop,
            Err(_) => return ReaderChunk::Eof,
        }
        match file.read(buffer) {
            Ok(0) => return ReaderChunk::Eof,
            Ok(count) => return ReaderChunk::Data(count),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            Err(_) => return ReaderChunk::Eof,
        }
    }
}

pub(super) fn discard_pending(file: &mut File) {
    let mut buffer = [0; READ_CHUNK_BYTES];
    for _ in 0..8 {
        match file.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        while !self.stop.load(Ordering::Acquire) {
            match self.file.write(bytes) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if !ready(&self.file, libc::POLLOUT, &self.stop)? {
                        break;
                    }
                }
                result => return result,
            }
        }
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn stale_readiness_does_not_block_and_closing_the_writer_adds_no_bytes() {
        let (server, mut peer) = UnixStream::pair().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut reader, writer) = open(server.as_fd(), Arc::clone(&stop)).unwrap();
        peer.write_all(b"pending").unwrap();
        assert!(ready(&reader, libc::POLLIN, &stop).unwrap());
        discard_pending(&mut reader);
        let mut byte = [0];
        assert_eq!(
            reader.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        peer.write_all(b"x").unwrap();
        assert!(matches!(
            read(&mut reader, &mut byte, &stop),
            ReaderChunk::Data(1)
        ));
        assert_eq!(byte, [b'x']);
        stop.store(true, Ordering::Release);
        assert!(matches!(
            read(&mut reader, &mut byte, &stop),
            ReaderChunk::Stop
        ));
        drop(writer);
        peer.set_nonblocking(true).unwrap();
        assert_eq!(
            peer.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn slow_peer_gets_each_byte_once_and_a_saturated_writer_can_be_stopped() {
        let (server, mut peer) = UnixStream::pair().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (_reader, mut writer) = open(server.as_fd(), Arc::clone(&stop)).unwrap();
        let data: Vec<_> = (0..super::super::MAX_WRITE_BYTES)
            .map(|i| (i % 251) as u8)
            .collect();
        let expected = data.clone();
        let (drained, fill) = mpsc::channel();
        let (full, written) = mpsc::channel();
        let (done, result) = mpsc::channel();
        let worker = thread::spawn(move || {
            writer.write_all(&data).unwrap();
            writer.flush().unwrap();
            fill.recv_timeout(Duration::from_secs(5)).unwrap();
            // Keep writing only until the socket buffer is full.
            let bytes = [0u8; 16384];
            loop {
                match writer.file.write(&bytes) {
                    Ok(n) if n > 0 => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    other => panic!("unexpected fill result {other:?}"),
                }
            }
            full.send(()).unwrap();
            done.send(writer.write_all(&bytes).unwrap_err().kind())
                .unwrap();
        });
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut actual = vec![0; expected.len()];
        peer.read_exact(&mut actual).unwrap();
        assert!(actual == expected);
        drained.send(()).unwrap();
        written.recv_timeout(Duration::from_secs(5)).unwrap();
        stop.store(true, Ordering::Release);
        assert_eq!(
            result.recv_timeout(Duration::from_secs(2)).unwrap(),
            io::ErrorKind::BrokenPipe
        );
        worker.join().unwrap();
    }
}
