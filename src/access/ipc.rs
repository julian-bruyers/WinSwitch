//! Single controller endpoint. The first-instance flag also acts as a machine lock.
use super::{
    event::{Event, wait},
    wide,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    ptr::null_mut,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, SECURITY_ATTRIBUTES},
    Storage::FileSystem::*,
    System::{IO::*, Pipes::*},
};

const PIPE: &str = r"\\.\pipe\WinSwitch-v1";
#[derive(Serialize, Deserialize, Debug)]
pub enum Request {
    Status,
    Stop(String),
    Renew(String, String),
}

pub struct Endpoint(File);
impl Endpoint {
    pub fn bind() -> Result<Self> {
        Self::create(PIPE, "D:P(A;;GA;;;SY)(A;;GA;;;BA)")
    }

    fn create(name: &str, permissions: &str) -> Result<Self> {
        let mut descriptor = null_mut();
        let acl = wide(permissions);
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let h = CreateNamedPipeW(
                wide(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_REJECT_REMOTE_CLIENTS | PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                1,
                8192,
                8192,
                0,
                &sa,
            );
            let e = io::Error::last_os_error();
            LocalFree(descriptor);
            if h == INVALID_HANDLE_VALUE {
                return Err(e.into());
            }
            Ok(Self(File::from_raw_handle(h)))
        }
    }

    /// Wait for a client, service stop, or temporary owner exit.
    pub(crate) fn serve(
        &mut self,
        cancel: &[HANDLE],
        handler: impl FnOnce(Request) -> String,
    ) -> Result<bool> {
        let handle = self.0.as_raw_handle();
        match operation(handle, cancel, None, |op| unsafe {
            ConnectNamedPipe(handle, op)
        }) {
            Ok(None) => return Ok(false),
            Ok(Some(_)) => {}
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => {}
            Err(e) if matches!(e.raw_os_error(), Some(n) if n == ERROR_NO_DATA as i32 || n == ERROR_BROKEN_PIPE as i32) =>
            {
                unsafe { DisconnectNamedPipe(handle) };
                return Ok(true);
            }
            Err(e) => return Err(e.into()),
        }
        let mut buffer = [0; 4096];
        let timeout = Duration::from_secs(2);
        if let Ok(n) = read(handle, &mut buffer, timeout)
            && let Ok(request) = serde_json::from_slice(&buffer[..n])
        {
            let reply = handler(request);
            if write(handle, reply.as_bytes(), timeout).is_ok() {
                // Acknowledge delivery before DisconnectNamedPipe discards buffers.
                let _ = read(handle, &mut buffer, timeout);
            }
        }
        unsafe { DisconnectNamedPipe(handle) };
        Ok(true)
    }
}

// All callers retain their buffers until completion. Cancellation only requests
// termination, so drain pending I/O before releasing OVERLAPPED or its event.
fn operation(
    pipe: HANDLE,
    cancel: &[HANDLE],
    timeout: Option<Duration>,
    initiate: impl FnOnce(*mut OVERLAPPED) -> i32,
) -> io::Result<Option<usize>> {
    let ready = Event::new()?;
    let mut handles = cancel.to_vec();
    handles.push(ready.handle());
    let mut op = OVERLAPPED {
        hEvent: ready.handle(),
        ..Default::default()
    };
    let ptr = &raw mut op;
    let mut bytes = 0;
    if initiate(ptr) == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return Err(err);
        }
        let outcome = wait(&handles, timeout);
        if !matches!(outcome, Ok(Some(index)) if index == cancel.len()) {
            unsafe {
                CancelIoEx(pipe, ptr);
                GetOverlappedResult(pipe, ptr, &mut bytes, 1);
            }
            return match outcome? {
                Some(_) => Ok(None),
                None => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Controller did not respond",
                )),
            };
        }
    }
    if unsafe { GetOverlappedResult(pipe, ptr, &mut bytes, 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(bytes as usize))
}

fn read(pipe: HANDLE, bytes: &mut [u8], timeout: Duration) -> io::Result<usize> {
    operation(pipe, &[], Some(timeout), |op| unsafe {
        ReadFile(pipe, bytes.as_mut_ptr(), bytes.len() as u32, null_mut(), op)
    })?
    .ok_or_else(|| io::ErrorKind::Interrupted.into())
}

fn write(pipe: HANDLE, bytes: &[u8], timeout: Duration) -> io::Result<()> {
    let n = operation(pipe, &[], Some(timeout), |op| unsafe {
        WriteFile(pipe, bytes.as_ptr(), bytes.len() as u32, null_mut(), op)
    })?;
    if n != Some(bytes.len()) {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

pub fn request(cmd: Request) -> Result<String> {
    exchange(PIPE, cmd)
}

fn exchange(name: &str, cmd: Request) -> Result<String> {
    let pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION | FILE_FLAG_OVERLAPPED)
        .open(name)?;
    let bytes = serde_json::to_vec(&cmd)?;
    ensure!(bytes.len() <= 4096, "Request too large");
    let handle = pipe.as_raw_handle();
    let timeout = Duration::from_secs(4);
    write(handle, &bytes, timeout)?;
    let mut buf = [0; 8192];
    let count = read(handle, &mut buf, timeout)?;
    let _ = write(handle, b"ack", timeout);
    Ok(String::from_utf8(buf[..count].to_vec())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    #[test]
    fn real_local_pipe_round_trip() -> Result<()> {
        let name = format!(r"\\.\pipe\WinSwitch-test-{}", std::process::id());
        let acl = "D:P(A;;GA;;;OW)";
        let mut endpoint = Endpoint::create(&name, acl)?;
        assert!(Endpoint::create(&name, acl).is_err());
        for request in [
            Request::Status,
            Request::Renew("one".into(), "bridge".into()),
            Request::Stop("two".into()),
        ] {
            let expected = format!("{request:?}");
            let path = name.clone();
            let child = thread::spawn(move || exchange(&path, request));
            assert!(endpoint.serve(&[], |r| format!("{r:?}"))?);
            assert_eq!(child.join().unwrap()?, expected);
        }
        let stop = Event::new()?;
        stop.set();
        assert!(!endpoint.serve(&[stop.handle()], |_| panic!("unexpected client"))?);
        Ok(())
    }
}
