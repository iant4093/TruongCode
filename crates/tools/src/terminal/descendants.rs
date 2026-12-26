//! Close jobs that left the shell's foreground process group. The PTY
//! creates a new session with setsid(). A process outside that session
//! cannot join it. This also lets us recognize jobs reparented at hangup.
//!
//! No process-list command, inherited environment or PATH lookup is needed.

use std::time::{Duration, Instant};

type Pid = libc::pid_t;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const MAX_PIDS: usize = 16_384;
const MAX_JOBS: usize = 256;
const INSPECTION_BUDGET: Duration = Duration::from_millis(75);
const HANGUP_GRACE: Duration = Duration::from_millis(350);

pub(super) fn valid(pid: Pid) -> bool {
    pid > 1 && pid as u32 != std::process::id()
}

#[cfg(any(target_os = "linux", test))]
fn parse_pid(name: &[u8]) -> Option<Pid> {
    if name.len() > 10 || name.first() == Some(&b'0') || !name.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(name)
        .ok()?
        .parse::<Pid>()
        .ok()
        .filter(|pid| valid(*pid))
}

#[cfg(target_os = "macos")]
fn candidates() -> impl Iterator<Item = Pid> {
    let mut ids = vec![0; MAX_PIDS];
    let bytes = std::mem::size_of_val(ids.as_slice()) as libc::c_int;
    // SAFETY: the initialized, fixed-capacity pid_t buffer is writable
    // for exactly `bytes` through this synchronous libproc call.
    let count = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), bytes) };
    ids.into_iter()
        .take(usize::try_from(count).unwrap_or_default())
}

#[cfg(target_os = "linux")]
fn candidates() -> impl Iterator<Item = Pid> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .take(MAX_PIDS)
        .filter_map(|entry| parse_pid(entry.ok()?.file_name().as_encoded_bytes()))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn candidates() -> impl Iterator<Item = Pid> {
    std::iter::empty()
}

fn group_in_session(root: Pid, pid: Pid) -> Option<Pid> {
    if !valid(root) || !valid(pid) {
        return None;
    }
    // SAFETY: these kernel queries take only validated numeric IDs and
    // neither retain pointers nor send a signal. Reject errors and our
    // own group even if the terminal disappeared during inspection.
    unsafe {
        if libc::getsid(pid) != root {
            return None;
        }
        let group = libc::getpgid(pid);
        (valid(group) && group != libc::getpgrp()).then_some(group)
    }
}

pub(super) fn owns_group(root: Pid, group: Pid) -> bool {
    group_in_session(root, group) == Some(group)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    pid: Pid,
    group: Pid,
    #[cfg(target_os = "macos")]
    birth: (u64, u64),
}

impl Identity {
    fn read(root: Pid, pid: Pid) -> Option<Self> {
        let group = group_in_session(root, pid)?;
        #[cfg(target_os = "macos")]
        let birth = {
            let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            // SAFETY: the flavor matches the buffer type and size. Only
            // inspect its integer fields if libproc returned the full record.
            let info = unsafe {
                if libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    info.as_mut_ptr().cast(),
                    size,
                ) != size
                {
                    return None;
                }
                info.assume_init()
            };
            if info.pbi_pid != pid as u32
                || info.pbi_pgid != group as u32
                || info.pbi_start_tvsec == 0
                || info.pbi_start_tvusec >= 1_000_000
            {
                return None;
            }
            (info.pbi_start_tvsec, info.pbi_start_tvusec)
        };
        Some(Self {
            pid,
            group,
            #[cfg(target_os = "macos")]
            birth,
        })
    }

    fn matches(&self, current: Option<Self>) -> bool {
        current.as_ref() == Some(self)
    }
}

struct Target {
    identity: Identity,
    #[cfg(target_os = "linux")]
    handle: std::os::fd::OwnedFd,
}

impl Target {
    fn open(root: Pid, pid: Pid) -> Option<Self> {
        if pid == root {
            return None;
        }
        let identity = Identity::read(root, pid)?;
        #[cfg(target_os = "linux")]
        let handle = {
            use std::os::fd::{FromRawFd, OwnedFd};
            // SAFETY: pidfd_open takes a PID and zero flags. A successful
            // call transfers one new descriptor to the caller. Never fall
            // back to signaling a raw PID when the kernel lacks pidfds.
            let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
            let raw = i32::try_from(raw).ok().filter(|fd| *fd >= 0)?;
            // SAFETY: the descriptor has not been shared or wrapped yet.
            unsafe { OwnedFd::from_raw_fd(raw) }
        };
        Some(Self {
            identity,
            #[cfg(target_os = "linux")]
            handle,
        })
    }

    fn signal(&self, root: Pid, signal: libc::c_int) -> bool {
        let pid = self.identity.pid;
        if !self.identity.matches(Identity::read(root, pid)) {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            // SAFETY: positive individual PID, still in the original session
            // and group, with its microsecond birth stamp just revalidated.
            unsafe { libc::kill(pid, signal) == 0 }
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: the owned pidfd stays open throughout the syscall.
            // Null siginfo and zero flags select a normal process signal.
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    self.handle.as_raw_fd(),
                    signal,
                    std::ptr::null::<libc::siginfo_t>(),
                    0u32,
                ) == 0
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = signal;
            false
        }
    }
}

pub(super) struct Cleanup {
    root: Pid,
    jobs: Vec<Target>,
    deadline: Instant,
}

impl Cleanup {
    pub(super) fn hangup(root: Pid) -> Option<Self> {
        if !owns_group(root, root) {
            return None;
        }
        let until = Instant::now() + INSPECTION_BUDGET;
        let mut jobs = Vec::new();
        for pid in candidates() {
            if Instant::now() >= until || jobs.len() == MAX_JOBS {
                break;
            }
            if let Some(target) = Target::open(root, pid) {
                if target.signal(root, libc::SIGHUP) {
                    jobs.push(target);
                }
            }
        }
        (!jobs.is_empty()).then(|| Self {
            root,
            jobs,
            deadline: Instant::now() + HANGUP_GRACE,
        })
    }

    /// The PTY reader remains accountable for these jobs through shutdown.
    pub(super) fn finish(self) {
        std::thread::sleep(self.deadline.saturating_duration_since(Instant::now()));
        for target in self.jobs {
            target.signal(self.root, libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_ids_reject_special_targets_aliases_and_malformed_bytes() {
        for raw in [
            "",
            "0",
            "1",
            "00",
            "002",
            "-1",
            "-99",
            "+2",
            " 2",
            "2 ",
            "2\n3",
            "2\0",
            "１２",
            "2147483648",
            "4294967298",
            "self",
            "thread-self",
        ] {
            assert_eq!(parse_pid(raw.as_bytes()), None, "{raw:?}");
        }
        assert!(parse_pid(&[0xff]).is_none());
        assert!(parse_pid(std::process::id().to_string().as_bytes()).is_none());
        assert_eq!(parse_pid(b"2147483647"), Some(Pid::MAX));
        for invalid in [Pid::MIN, -1, 0, 1, std::process::id() as Pid] {
            assert!(!owns_group(invalid, 2));
            assert!(!owns_group(2, invalid));
            assert!(Cleanup::hangup(invalid).is_none());
        }
    }

    #[test]
    fn missing_changed_and_reused_job_identities_are_not_signal_targets() {
        let job = Identity {
            pid: 101,
            group: 104,
            #[cfg(target_os = "macos")]
            birth: (700, 12),
        };
        assert!(job.matches(Some(job)));
        assert!(!job.matches(None));
        assert!(!job.matches(Some(Identity { pid: 102, ..job })));
        assert!(!job.matches(Some(Identity { group: 105, ..job })));
        #[cfg(target_os = "macos")]
        assert!(!job.matches(Some(Identity {
            birth: (700, 13),
            ..job
        })));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn only_the_supervised_shells_stubborn_job_receives_delayed_escalation() {
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("ready");
        let pair = native_pty_system().openpty(PtySize::default()).unwrap();
        let mut command = CommandBuilder::new("/bin/sh");
        command.env_clear();
        command.cwd(directory.path());
        command.args([
            "-c",
            r#"trap '' HUP; /bin/sleep 5 & printf '%s' "$!" > ready; wait "$!""#,
        ]);
        let mut child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let root = child.process_id().unwrap() as Pid;
        let until = Instant::now() + Duration::from_secs(2);
        let job = loop {
            if let Some(pid) = std::fs::read(&marker)
                .ok()
                .and_then(|bytes| parse_pid(&bytes))
            {
                break pid;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        };
        let cleanup = Cleanup::hangup(root).expect("capture a real PTY job");
        assert_eq!(cleanup.jobs.len(), 1);
        assert_eq!(cleanup.jobs[0].identity.pid, job);
        assert!(Target::open(root, root).is_none());
        assert!(Target::open(job, root).is_none());
        assert!(child.try_wait().unwrap().is_none());
        cleanup.finish();
        // macOS holds the shell in exit while its last job notification
        // sits unread. Release the terminal after sending both signals.
        drop(pair.master);
        let until = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.signal().is_none());
        assert!(!status.success(), "the job should have been terminated");
        assert_eq!(status.exit_code(), 128 + libc::SIGKILL as u32);
    }
}
