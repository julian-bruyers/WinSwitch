use anyhow::{Context, Result, bail};
use std::{
    io::Read,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    System::SystemInformation::GetSystemDirectoryW, UI::Shell::IsUserAnAdmin,
};
pub(crate) mod event;
pub mod ipc;
pub fn admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn system(name: &str) -> PathBuf {
    let mut buf = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), 512) } as usize;
    assert!((1..512).contains(&n));
    PathBuf::from(String::from_utf16_lossy(&buf[..n])).join(name)
}
pub fn capture(name: &str, args: &[&str], seconds: u64) -> Result<Output> {
    capture_until(name, args, seconds, None)
}
pub(crate) fn capture_until(
    name: &str,
    args: &[&str],
    seconds: u64,
    stop: Option<&event::Event>,
) -> Result<Output> {
    let mut child = Command::new(system(name))
        .args(args)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Run {name}"))?;
    fn drain(mut r: impl Read + Send + 'static) -> thread::JoinHandle<std::io::Result<Vec<u8>>> {
        thread::spawn(move || {
            let mut buf = Vec::new();
            r.read_to_end(&mut buf)?;
            Ok(buf)
        })
    }
    let out = drain(child.stdout.take().unwrap());
    let err = drain(child.stderr.take().unwrap());
    let mut handles = Vec::new();
    if let Some(s) = stop {
        handles.push(s.handle());
    }
    handles.push(child.as_raw_handle());
    let result = event::wait(&handles, Some(Duration::from_secs(seconds)));
    if matches!(result, Ok(Some(i)) if i==handles.len()-1) {
        Ok(Output {
            status: child.wait()?,
            stdout: out.join().unwrap()?,
            stderr: err.join().unwrap()?,
        })
    } else {
        let _ = child.kill();
        let _ = child.wait();
        if result?.is_some() {
            bail!("Stopping")
        }
        bail!("{name} timed out. Check current state before retrying.")
    }
}
pub fn netsh(args: &[&str]) -> Result<String> {
    let args: Vec<_> = std::iter::once("bridge")
        .chain(args.iter().copied())
        .collect();
    let out = capture("netsh.exe", &args, 20)?;
    let bytes = &out.stdout;
    let s = if bytes.starts_with(&[255, 254]) || bytes.get(1) == Some(&0) {
        String::from_utf16_lossy(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    if !out.status.success() {
        if args[1] == "show" && s.contains("GUID") && !s.contains('{') {
            bail!(
                "Windows returned no adapter rows ({}). Check administrator rights, Ethernet links and driver support.",
                out.status
            );
        }
        bail!(
            "netsh bridge {} failed: {} {}",
            args[1],
            s.trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        )
    }
    Ok(s)
}
