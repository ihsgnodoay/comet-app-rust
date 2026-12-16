use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use comet_core::SerialConfig;
use windows::Win32::Devices::Communication::{
    BuildCommDCBW, EscapeCommFunction, GetCommModemStatus, SetCommState, SetCommTimeouts, CLRDTR,
    CLRRTS, COMMTIMEOUTS, DCB, MODEM_STATUS_FLAGS, MS_CTS_ON, MS_DSR_ON, MS_RLSD_ON, SETDTR, SETRTS,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::IO::CancelIoEx;
use windows::core::PCWSTR;

use crate::protocol::{encode, FrameReader, Modem, Reply, Request};
use crate::win32::{self, OverlappedReader};

type Out = Arc<Mutex<std::io::Stdout>>;

fn send(out: &Out, reply: &Reply) -> io::Result<()> {
    let bytes = encode(reply)?;
    let mut guard = out.lock().unwrap();
    guard.write_all(&bytes)?;
    guard.flush()
}

pub fn run() -> io::Result<()> {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let mut frames = FrameReader::new(std::io::stdin().lock());
    let mut open: Option<OpenPort> = None;
    loop {
        let Some(frame) = frames.next_frame()? else { break };
        let request: Request = serde_json::from_slice(&frame).map_err(io::Error::other)?;
        match request {
            Request::Shutdown => break,
            Request::Open { config } => {
                if let Some(port) = open.take() {
                    port.shutdown();
                }
                if config.path == "COMET_STALL" {
                    std::thread::sleep(Duration::from_secs(60));
                    send(&out, &Reply::Result { error: Some("打开超时".into()), signals: None })?;
                    continue;
                }
                match OpenPort::open(&config, out.clone()) {
                    Ok(mut port) => {
                        let signals = port.signals();
                        send(&out, &Reply::Result { error: None, signals: Some(signals) })?;
                        open = Some(port);
                    }
                    Err(error) => {
                        send(&out, &Reply::Result { error: Some(error.to_string()), signals: None })?;
                    }
                }
            }
            Request::Close => {
                if let Some(port) = open.take() {
                    port.shutdown();
                }
                send(&out, &Reply::Result { error: None, signals: None })?;
            }
            Request::Write { data } => {
                let reply = match open.as_ref() {
                    Some(port) => match win32::write_all(port.handle, &data) {
                        Ok(_) => Reply::Result { error: None, signals: None },
                        Err(error) => Reply::Result { error: Some(error.to_string()), signals: None },
                    },
                    None => Reply::Result { error: Some("未连接".into()), signals: None },
                };
                send(&out, &reply)?;
            }
            Request::Signals { dtr, rts } => {
                send(&out, &Reply::SettingSignals)?;
                let reply = match open.as_mut() {
                    Some(port) => match port.set_signals(dtr, rts) {
                        Ok(signals) => Reply::Result { error: None, signals: Some(signals) },
                        Err(error) => Reply::Result { error: Some(error.to_string()), signals: None },
                    },
                    None => Reply::Result { error: Some("未连接".into()), signals: None },
                };
                send(&out, &reply)?;
            }
        }
    }
    if let Some(port) = open {
        port.shutdown();
    }
    Ok(())
}

struct OpenPort {
    handle: HANDLE,
    stop: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
    dtr: bool,
    rts: bool,
    pipe: bool,
}

impl OpenPort {
    fn open(config: &SerialConfig, out: Out) -> io::Result<Self> {
        let pipe = win32::is_pipe(&config.path);
        let path = if pipe || config.path.starts_with(r"\\.\") {
            config.path.clone()
        } else {
            format!(r"\\.\{}", config.path)
        };
        let handle = win32::open_path(&path, !pipe)?;
        if !pipe {
            if let Err(error) = configure(handle, config) {
                unsafe { let _ = CloseHandle(handle); }
                return Err(error);
            }
        }
        let mut port = Self {
            handle,
            stop: Arc::new(AtomicBool::new(false)),
            reader: None,
            dtr: config.dtr,
            rts: config.rts,
            pipe,
        };
        if !pipe {
            port.set_signals(config.dtr, config.rts)?;
        }
        let raw = handle.0 as usize;
        let stop = port.stop.clone();
        port.reader = Some(std::thread::spawn(move || {
            let read_handle = HANDLE(raw as *mut std::ffi::c_void);
            read_loop(read_handle, stop, out);
        }));
        Ok(port)
    }

    fn set_signals(&mut self, dtr: bool, rts: bool) -> io::Result<Modem> {
        unsafe {
            EscapeCommFunction(self.handle, if dtr { SETDTR } else { CLRDTR })
                .map_err(|error| io::Error::from_raw_os_error(error.code().0 as i32))?;
            EscapeCommFunction(self.handle, if rts { SETRTS } else { CLRRTS })
                .map_err(|error| io::Error::from_raw_os_error(error.code().0 as i32))?;
        }
        self.dtr = dtr;
        self.rts = rts;
        let (dsr, cts, dcd) = modem_bits(self.handle).unwrap_or((false, false, false));
        Ok(Modem { dtr, rts, dsr, cts, dcd })
    }

    fn signals(&mut self) -> Modem {
        if self.pipe {
            return Modem { dtr: self.dtr, rts: self.rts, dsr: false, cts: false, dcd: false };
        }
        let dtr = self.dtr;
        let rts = self.rts;
        self.set_signals(dtr, rts).unwrap_or(Modem { dtr, rts, dsr: false, cts: false, dcd: false })
    }

    fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        unsafe { let _ = CancelIoEx(self.handle, None); }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        unsafe { let _ = CloseHandle(self.handle); }
    }
}

fn read_loop(handle: HANDLE, stop: Arc<AtomicBool>, out: Out) {
    let mut overlapped = match OverlappedReader::new() {
        Ok(reader) => reader,
        Err(error) => {
            let _ = send(&out, &Reply::Closed { error: Some(error.to_string()) });
            return;
        }
    };
    let mut buffer = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        match overlapped.read(handle, &mut buffer) {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(count) => {
                let _ = send(&out, &Reply::Data { data: buffer[..count].to_vec() });
            }
            Err(error) => {
                if !stop.load(Ordering::SeqCst) {
                    // 995 = ERROR_OPERATION_ABORTED：设备拔出时系统会取消挂起的读操作。
                    let message = if error.raw_os_error() == Some(995) {
                        "设备已移除".to_string()
                    } else {
                        error.to_string()
                    };
                    let _ = send(&out, &Reply::Closed { error: Some(message) });
                }
                break;
            }
        }
    }
}

fn configure(handle: HANDLE, config: &SerialConfig) -> io::Result<()> {
    let parity = match config.parity.as_str() {
        "odd" => "o",
        "even" => "e",
        "mark" => "m",
        "space" => "s",
        _ => "n",
    };
    let stop = if (config.stop_bits - 2.0).abs() < 0.1 {
        "2"
    } else if (config.stop_bits - 1.5).abs() < 0.1 {
        "1.5"
    } else {
        "1"
    };
    let spec = format!("{},{},{},{}", config.baud_rate, parity, config.data_bits, stop);
    let wide: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(std::ffi::OsStr::new(&spec))
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut dcb: DCB = std::mem::zeroed();
        dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
        BuildCommDCBW(PCWSTR(wide.as_ptr()), &mut dcb)
            .map_err(|error| io::Error::from_raw_os_error(error.code().0 as i32))?;
        SetCommState(handle, &dcb).map_err(|error| io::Error::from_raw_os_error(error.code().0 as i32))?;
        let timeouts = COMMTIMEOUTS {
            ReadIntervalTimeout: u32::MAX,
            ReadTotalTimeoutMultiplier: u32::MAX,
            ReadTotalTimeoutConstant: 20,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 2000,
        };
        SetCommTimeouts(handle, &timeouts).map_err(|error| io::Error::from_raw_os_error(error.code().0 as i32))?;
    }
    Ok(())
}

fn modem_bits(handle: HANDLE) -> io::Result<(bool, bool, bool)> {
    let mut status = MODEM_STATUS_FLAGS(0);
    unsafe {
        GetCommModemStatus(handle, &mut status)
            .map_err(|error| io::Error::from_raw_os_error(error.code().0 as i32))?;
    }
    Ok((status.contains(MS_DSR_ON), status.contains(MS_CTS_ON), status.contains(MS_RLSD_ON)))
}
