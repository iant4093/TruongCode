//! Windows containment shared by tools, terminals and integration servers.
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

/// A process group whose last owner terminates the job on drop.
#[derive(Clone)]
pub struct WindowsJob(Arc<OwnedHandle>);

impl WindowsJob {
    /// Assign a freshly spawned child. A failed assignment (for example, a
    /// restrictive parent job) leaves the caller responsible for direct kill.
    pub fn attach(process: BorrowedHandle<'_>) -> Option<Self> {
        // SAFETY: null attributes and name request a private, unnamed job.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: CreateJobObjectW gave us unique ownership of a live handle.
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: both handles are live. The information buffer matches the
        // requested class and is valid until the synchronous call returns.
        unsafe {
            if SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                std::mem::size_of_val(&info) as u32,
            ) == 0
                || AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) == 0
            {
                return None;
            }
        }
        Some(Self(Arc::new(job)))
    }

    /// Terminate all current members, including descendants.
    pub fn kill(&self) {
        // SAFETY: self keeps the job handle alive through this call.
        unsafe {
            TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}
