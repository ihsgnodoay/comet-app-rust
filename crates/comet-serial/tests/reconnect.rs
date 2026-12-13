use std::time::{Duration, Instant};

use comet_core::Settings;
use comet_serial::{Reply, SerialHost};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{WriteFile, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::core::PCWSTR;

#[test]
fn stalled_open_is_killed_and_the_next_worker_reads() {
    let name = format!(r"\\.\pipe\comet-host-{}", std::process::id());
    let wide: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(std::ffi::OsStr::new(&name))
        .chain(std::iter::once(0))
        .collect();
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
    assert!(!server.is_invalid(), "创建命名管道失败");
    let payload = "检查寄存器 80C0h\r\n下一行\r\n".as_bytes().to_vec();
    let raw = server.0 as usize;
    let (log_tx, log_rx) = std::sync::mpsc::channel();
    let to_write = payload.clone();
    std::thread::spawn(move || {
        let server = HANDLE(raw as *mut std::ffi::c_void);
        let connected = unsafe { ConnectNamedPipe(server, None) };
        let _ = log_tx.send(format!("connect {connected:?}"));
        for offset in (0..to_write.len()).step_by(7) {
            let end = (offset + 7).min(to_write.len());
            let mut written = 0u32;
            let write = unsafe { WriteFile(server, Some(&to_write[offset..end]), Some(&mut written), None) };
            let _ = log_tx.send(format!("write {write:?} {written}"));
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(800));
        unsafe { let _ = CloseHandle(server); }
    });

    let host = SerialHost::spawn(
        env!("CARGO_BIN_EXE_comet-serial-worker").into(),
        Duration::from_millis(400),
        Duration::from_secs(2),
    );
    let mut config = Settings::default().serial;
    config.path = "COMET_STALL".into();
    assert!(host.open(config.clone()).is_err());

    config.path = name;
    host.open(config).expect("命名管道应该能打开");
    let mut got = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    while got.len() < payload.len() && Instant::now() < deadline {
        match host.try_event() {
            Some(Reply::Data { data }) => got.extend(data),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let mut notes = Vec::new();
    while let Ok(note) = log_rx.try_recv() {
        notes.push(note);
    }
    assert_eq!(got, payload, "writer {notes:?}");
    host.shutdown();
}
