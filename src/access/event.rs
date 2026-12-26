//! Manual-reset Windows events shared by the service, IPC and NIC watcher.
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null,
    time::Duration,
};
use windows_sys::Win32::{Foundation::*, System::Threading::*};

pub(crate) struct Event(OwnedHandle);

impl Event {
    pub fn new() -> io::Result<Self> {
        let h = unsafe { CreateEventW(null(), 1, 0, null()) };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(h) }))
    }

    pub fn handle(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    pub fn set(&self) {
        unsafe {
            SetEvent(self.handle());
        }
    }

    pub fn reset(&self) {
        unsafe {
            ResetEvent(self.handle());
        }
    }

    pub fn signalled(&self) -> bool {
        unsafe { WaitForSingleObject(self.handle(), 0) != WAIT_TIMEOUT }
    }
}

/// Handles are borrowed until the wait completes. Put stop handles first.
pub(crate) fn wait(handles: &[HANDLE], timeout: Option<Duration>) -> io::Result<Option<usize>> {
    let ms = timeout.map_or(INFINITE, |t| {
        t.as_millis().min((INFINITE - 1) as u128) as u32
    });
    let result = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, ms) };
    match result {
        WAIT_TIMEOUT => Ok(None),
        WAIT_FAILED => Err(io::Error::last_os_error()),
        index if (index as usize) < handles.len() => Ok(Some(index as usize)),
        _ => Err(io::Error::other("Unexpected Windows wait result")),
    }
}
