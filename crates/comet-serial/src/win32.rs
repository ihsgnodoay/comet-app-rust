//! Windows 重叠读。超时后取消，并等到这次读结束，再允许关闭句柄。
//! 取消和完成同时发生时，已经读到的字节仍然返回。

use std::io;

use windows::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::PCWSTR;

const READ_WAIT_MS: u32 = 40;
const WRITE_WAIT_MS: u32 = 2000;
const ERROR_IO_PENDING: u32 = 997;
const ERROR_OPERATION_ABORTED: u32 = 995;

pub struct OverlappedReader {
    event: HANDLE,
    overlapped: OVERLAPPED,
}

impl OverlappedReader {
    pub fn new() -> io::Result<Self> {
        let event = unsafe { CreateEventW(None, true, false, None) }.map_err(io_err)?;
        Ok(Self {
            event,
            overlapped: unsafe { std::mem::zeroed() },
        })
    }

    pub fn read(&mut self, handle: HANDLE, buffer: &mut [u8]) -> io::Result<usize> {
        let mut available = 0u32;
        if unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) }.is_ok() {
            if available == 0 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                return Ok(0);
            }
        }
        unsafe {
            if ResetEvent(self.event).is_err() {
                return Err(io::Error::other("ResetEvent 失败"));
            }
            self.overlapped = std::mem::zeroed();
            self.overlapped.hEvent = self.event;
            let mut read = 0u32;
            let pending = ReadFile(handle, Some(buffer), Some(&mut read), Some(&mut self.overlapped));
            if pending.is_ok() {
                return Ok(read as usize);
            }
            let code = GetLastError().0;
            if code != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let wait = WaitForSingleObject(self.event, READ_WAIT_MS);
            let timed_out = wait == WAIT_TIMEOUT;
            if wait != WAIT_OBJECT_0 && !timed_out {
                return Err(io::Error::other(format!("WaitForSingleObject {wait:?}")));
            }
            if timed_out {
                let _ = CancelIoEx(handle, Some(&self.overlapped));
            }
            let mut done = 0u32;
            if GetOverlappedResult(handle, &self.overlapped, &mut done, true).is_ok() {
                return Ok(done as usize);
            }
            let code = GetLastError().0;
            if code == ERROR_OPERATION_ABORTED {
                // 只有我们主动 CancelIoEx 的超时才当作“没数据”；
                // 未超时却被系统取消，说明设备被拔出/句柄失效，要向上报断开。
                if timed_out {
                    return Ok(0);
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }
}

impl Drop for OverlappedReader {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

pub fn open_path(path: &str, read_write: bool) -> io::Result<HANDLE> {
    let wide = wide_path(path);
    let access = if read_write {
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    } else {
        FILE_GENERIC_READ
    };
    unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
            None,
        )
        .map_err(io_err)
    }
}

pub fn write_all(handle: HANDLE, data: &[u8]) -> io::Result<usize> {
    write_all_with_timeout(handle, data, WRITE_WAIT_MS)
}

/// 重叠写必须等 IRP 真正结束才能返回：OVERLAPPED 在栈上、事件句柄在本函数里创建，
/// 在写仍处于 pending 时提前返回，内核完成后会写入已失效的栈内存，导致串口进程崩溃。
fn write_all_with_timeout(handle: HANDLE, data: &[u8], timeout_ms: u32) -> io::Result<usize> {
    let event = unsafe { CreateEventW(None, true, false, None) }.map_err(io_err)?;
    let mut total = 0usize;
    let mut outcome = Ok(0usize);
    while total < data.len() {
        match write_once(handle, &data[total..], event, timeout_ms) {
            Ok(0) => {
                outcome = Err(io::Error::new(io::ErrorKind::TimedOut, "发送超时"));
                break;
            }
            Ok(count) => {
                total += count;
                outcome = Ok(total);
            }
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(event);
    }
    outcome
}

fn write_once(handle: HANDLE, data: &[u8], event: HANDLE, timeout_ms: u32) -> io::Result<usize> {
    if unsafe { ResetEvent(event) }.is_err() {
        return Err(io::Error::other("ResetEvent 失败"));
    }
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.hEvent = event;
    let mut written = 0u32;
    unsafe {
        match WriteFile(handle, Some(data), Some(&mut written), Some(&mut overlapped)) {
            Ok(()) => return Ok(written as usize),
            Err(error) if win32_code(&error) == ERROR_IO_PENDING => {}
            Err(error) => return Err(io_err(error)),
        }
        let wait = WaitForSingleObject(event, timeout_ms);
        if wait == WAIT_OBJECT_0 {
            let mut done = 0u32;
            return match GetOverlappedResult(handle, &overlapped, &mut done, false) {
                Ok(()) => Ok(done as usize),
                Err(error) => Err(io_err(error)),
            };
        }
        // 超时或等待失败：取消这次写，并且必须等 IRP 结束后再返回，避免 OVERLAPPED 被提前释放。
        let _ = CancelIoEx(handle, Some(&overlapped));
        let mut done = 0u32;
        let _ = GetOverlappedResult(handle, &overlapped, &mut done, true);
        if wait == WAIT_TIMEOUT {
            Err(io::Error::new(io::ErrorKind::TimedOut, "发送超时"))
        } else {
            Err(io::Error::other(format!("WaitForSingleObject {wait:?}")))
        }
    }
}

/// windows-rs 返回的是 HRESULT（Win32 错误码会被包装成 0x8007xxxx），需要还原成 Win32 错误码。
fn win32_code(error: &windows::core::Error) -> u32 {
    let hr = error.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

fn wide_path(path: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(path).encode_wide().chain(std::iter::once(0)).collect()
}

fn io_err(error: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(win32_code(&error) as i32)
}

pub fn is_pipe(path: &str) -> bool {
    path.starts_with(r"\\.\pipe\") || path.starts_with(r"\\.\\pipe\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Duration;
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    #[test]
    fn overlapped_read_keeps_every_byte() {
        let name = format!(r"\\.\pipe\comet-read-{}", std::process::id());
        let wide: Vec<u16> = wide_path(&name);
        let server = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(1),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                None,
            )
        };
        assert!(!server.is_invalid(), "pipe");
        let client_name = name.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let mut file = std::fs::OpenOptions::new().write(true).open(&client_name).expect("client");
            let payload = sample_payload();
            for offset in (0..payload.len()).step_by(7) {
                let end = (offset + 7).min(payload.len());
                file.write_all(&payload[offset..end]).unwrap();
                file.flush().unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        unsafe {
            let _ = ConnectNamedPipe(server, None);
        }
        let mut reader = OverlappedReader::new().unwrap();
        let mut got = Vec::new();
        let expected = sample_payload();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while got.len() < expected.len() && std::time::Instant::now() < deadline {
            let mut buf = [0u8; 4096];
            let count = reader.read(server, &mut buf).unwrap();
            if count > 0 {
                got.extend_from_slice(&buf[..count]);
            }
        }
        writer.join().unwrap();
        unsafe {
            let _ = CloseHandle(server);
        }
        assert_eq!(got, expected);
        let mut text = comet_core::SerialText::new(comet_core::ReceiveEncoding::Utf8);
        let mut lines = text.push(&got);
        lines.extend(text.flush());
        let texts: Vec<_> = lines.iter().map(|line| line.text.clone()).collect();
        assert!(texts.iter().any(|line| line.contains("屏幕上电时间")));
        assert_eq!(texts.last().map(String::as_str), Some("Checking register 80CDh ..."));
    }

    #[test]
    fn client_overlapped_read_sees_server_bytes() {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        let name = format!(r"\\.\pipe\comet-client-{}", std::process::id());
        let wide = wide_path(&name);
        let server = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(2),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                None,
            )
        };
        assert!(!server.is_invalid());
        let payload = b"ping-bytes\r\n".to_vec();
        let raw = server.0 as usize;
        let to_write = payload.clone();
        std::thread::spawn(move || {
            let server = HANDLE(raw as *mut std::ffi::c_void);
            unsafe { let _ = ConnectNamedPipe(server, None); }
            std::thread::sleep(Duration::from_millis(100));
            let mut written = 0u32;
            unsafe {
                let _ = windows::Win32::Storage::FileSystem::WriteFile(
                    server,
                    Some(&to_write),
                    Some(&mut written),
                    None,
                );
            }
            std::thread::sleep(Duration::from_millis(500));
            unsafe { let _ = CloseHandle(server); }
        });
        std::thread::sleep(Duration::from_millis(30));
        let client = open_path(&name, false).expect("client");
        let mut reader = OverlappedReader::new().unwrap();
        let mut got = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut last_error = None;
        while got.len() < payload.len() && std::time::Instant::now() < deadline {
            let mut buf = [0u8; 64];
            match reader.read(client, &mut buf) {
                Ok(0) => {}
                Ok(count) => got.extend_from_slice(&buf[..count]),
                Err(error) => {
                    last_error = Some(error.to_string());
                    break;
                }
            }
        }
        unsafe { let _ = CloseHandle(client); }
        assert_eq!(got, payload, "{last_error:?}");
    }

    #[test]
    fn client_reads_data_already_buffered() {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        let name = format!(r"\\.\pipe\comet-buffered-{}", std::process::id());
        let wide = wide_path(&name);
        let server = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(2),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                None,
            )
        };
        assert!(!server.is_invalid());
        let payload = b"buffered-bytes\r\n".to_vec();
        let raw = server.0 as usize;
        let to_write = payload.clone();
        std::thread::spawn(move || {
            let server = HANDLE(raw as *mut std::ffi::c_void);
            unsafe { let _ = ConnectNamedPipe(server, None); }
            let mut written = 0u32;
            unsafe {
                let _ = windows::Win32::Storage::FileSystem::WriteFile(server, Some(&to_write), Some(&mut written), None);
            }
            std::thread::sleep(Duration::from_millis(800));
            unsafe { let _ = CloseHandle(server); }
        });
        let client = open_path(&name, false).expect("client");
        std::thread::sleep(Duration::from_millis(50));
        let mut reader = OverlappedReader::new().unwrap();
        let mut buf = [0u8; 64];
        let got = reader.read(client, &mut buf).expect("read");
        unsafe { let _ = CloseHandle(client); }
        assert_eq!(&buf[..got], payload.as_slice());
    }

    #[test]
    fn overlapped_write_waits_for_pending_completion() {
        let name = format!(r"\\.\pipe\comet-write-{}", std::process::id());
        let wide = wide_path(&name);
        let server = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(3),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                65536,
                65536,
                0,
                None,
            )
        };
        assert!(!server.is_invalid(), "pipe");
        let raw = server.0 as usize;
        let payload = vec![b'x'; 200_000];
        let expected = payload.len();
        let reader = std::thread::spawn(move || {
            let server = HANDLE(raw as *mut std::ffi::c_void);
            unsafe {
                let _ = ConnectNamedPipe(server, None);
            }
            // 延迟读取，保证客户端第一次 WriteFile 处于 pending 状态。
            std::thread::sleep(Duration::from_millis(200));
            let mut got = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while got.len() < expected && std::time::Instant::now() < deadline {
                let mut buf = [0u8; 4096];
                let mut count = 0u32;
                let r = unsafe { ReadFile(server, Some(&mut buf), Some(&mut count), None) };
                if r.is_err() || count == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                got.extend_from_slice(&buf[..count as usize]);
            }
            unsafe {
                let _ = CloseHandle(server);
            }
            got
        });
        std::thread::sleep(Duration::from_millis(30));
        let client = open_path(&name, true).expect("client");
        let written = write_all(client, &payload).expect("write");
        assert_eq!(written, payload.len());
        let got = reader.join().unwrap();
        unsafe {
            let _ = CloseHandle(client);
        }
        assert_eq!(got.len(), payload.len());
        assert!(got.iter().all(|&b| b == b'x'));
    }

    #[test]
    fn overlapped_write_times_out_and_cancels() {
        let name = format!(r"\\.\pipe\comet-write-timeout-{}", std::process::id());
        let wide = wide_path(&name);
        let server = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(3),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                None,
            )
        };
        assert!(!server.is_invalid(), "pipe");
        let raw = server.0 as usize;
        let reader = std::thread::spawn(move || {
            let server = HANDLE(raw as *mut std::ffi::c_void);
            unsafe {
                let _ = ConnectNamedPipe(server, None);
            }
            // 不读取：写端 buffer 写满后挂起，只能靠超时取消。
            std::thread::sleep(Duration::from_millis(1200));
            unsafe {
                let _ = CloseHandle(server);
            }
        });
        std::thread::sleep(Duration::from_millis(30));
        let client = open_path(&name, true).expect("client");
        let payload = vec![b'y'; 200_000];
        let error = write_all_with_timeout(client, &payload, 150).expect_err("应该超时");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        unsafe {
            let _ = CloseHandle(client);
        }
        reader.join().unwrap();
    }

    fn sample_payload() -> Vec<u8> {
        let mut payload = Vec::new();
        for index in 0..25 {
            let register = 0x80c0 + index * 0x100;
            payload.extend(format!("Checking register {register:X}h ...\r\n").into_bytes());
        }
        payload.extend("[INFO] 屏幕上电时间: 2026/12/09 16:17:24\r\n".as_bytes());
        payload.extend("Checking register 80CDh ...\r\n".as_bytes());
        payload
    }
}
