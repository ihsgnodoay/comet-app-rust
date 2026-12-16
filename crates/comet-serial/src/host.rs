use std::io::{self, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use comet_core::SerialConfig;

use crate::protocol::{encode, FrameReader, Modem, Reply, Request};

enum CommandMsg {
    Open(SerialConfig, Sender<Result<Modem, String>>),
    Close(Sender<Result<(), String>>),
    Write(Vec<u8>, Sender<Result<(), String>>),
    Signals(bool, bool, Sender<Result<Modem, String>>),
    Stop,
}

pub struct SerialHost {
    commands: Sender<CommandMsg>,
    events: Receiver<Reply>,
}

impl SerialHost {
    pub fn spawn(worker: PathBuf, open_timeout: Duration, request_timeout: Duration) -> Self {
        let (commands_tx, commands_rx) = mpsc::channel();
        let (events_tx, events_rx) = mpsc::channel();
        std::thread::spawn(move || owner(worker, open_timeout, request_timeout, commands_rx, events_tx));
        Self { commands: commands_tx, events: events_rx }
    }

    pub fn open(&self, config: SerialConfig) -> Result<Modem, String> {
        let (tx, rx) = mpsc::channel();
        self.commands.send(CommandMsg::Open(config, tx)).map_err(|error| error.to_string())?;
        rx.recv().map_err(|error| error.to_string())?
    }

    pub fn close(&self) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.commands.send(CommandMsg::Close(tx)).map_err(|error| error.to_string())?;
        rx.recv().map_err(|error| error.to_string())?
    }

    pub fn write(&self, data: &[u8]) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.commands
            .send(CommandMsg::Write(data.to_vec(), tx))
            .map_err(|error| error.to_string())?;
        rx.recv().map_err(|error| error.to_string())?
    }

    pub fn signals(&self, dtr: bool, rts: bool) -> Result<Modem, String> {
        let (tx, rx) = mpsc::channel();
        self.commands
            .send(CommandMsg::Signals(dtr, rts, tx))
            .map_err(|error| error.to_string())?;
        rx.recv().map_err(|error| error.to_string())?
    }

    pub fn try_event(&self) -> Option<Reply> {
        self.events.try_recv().ok()
    }

    pub fn shutdown(&self) {
        let _ = self.commands.send(CommandMsg::Stop);
    }
}

impl Drop for SerialHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct WorkerProc {
    child: Child,
    stdin: std::process::ChildStdin,
    replies: Receiver<std::io::Result<Reply>>,
}

impl WorkerProc {
    fn spawn(path: &std::path::Path) -> io::Result<Self> {
        // GUI 进程拉起控制台程序时会新开一个 cmd 窗口，必须用 CREATE_NO_WINDOW 隐藏。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| io::Error::other("没有 stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("没有 stdout"))?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut frames = FrameReader::new(stdout);
            loop {
                match frames.next_frame() {
                    Ok(Some(bytes)) => match serde_json::from_slice::<Reply>(&bytes) {
                        Ok(reply) => {
                            if tx.send(Ok(reply)).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(Err(io::Error::other(error)));
                            break;
                        }
                    },
                    Ok(None) => break,
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        break;
                    }
                }
            }
        });
        Ok(Self { child, stdin, replies: rx })
    }

    fn request(&mut self, request: &Request) -> io::Result<()> {
        self.stdin.write_all(&encode(request)?)?;
        self.stdin.flush()
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn owner(
    worker: PathBuf,
    open_timeout: Duration,
    request_timeout: Duration,
    commands: Receiver<CommandMsg>,
    events: Sender<Reply>,
) {
    let mut proc_slot: Option<WorkerProc> = None;
    let mut pending: Option<Pending> = None;
    loop {
        if let Some(proc) = proc_slot.as_mut() {
            loop {
                match proc.replies.try_recv() {
                    Ok(Ok(Reply::Result { error, signals })) => {
                        if let Some(waiting) = pending.take() {
                            finish(&waiting.command, error, signals);
                        }
                    }
                    Ok(Ok(other)) => {
                        let _ = events.send(other);
                    }
                    Ok(Err(error)) => {
                        if let Some(waiting) = pending.take() {
                            fail(&waiting.command, error.to_string());
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if let Some(waiting) = pending.take() {
                            fail(&waiting.command, "串口进程已退出".into());
                        }
                        proc_slot = None;
                        // 串口进程意外退出时通知上层，避免界面继续显示连接状态。
                        let _ = events.send(Reply::Closed { error: Some("串口进程已退出".into()) });
                        break;
                    }
                }
            }
        }
        if let Some(waiting) = pending.as_ref() {
            if waiting.started.elapsed() >= waiting.timeout {
                if let Some(mut child) = proc_slot.take() {
                    child.kill();
                }
                let waiting = pending.take().unwrap();
                fail(&waiting.command, "串口操作超时，已结束串口进程".into());
            }
        }
        if pending.is_some() {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        match commands.try_recv() {
            Ok(CommandMsg::Stop) => {
                if let Some(mut proc) = proc_slot.take() {
                    let _ = proc.request(&Request::Shutdown);
                    proc.kill();
                }
                break;
            }
            Ok(command) => {
                if proc_slot.is_none() {
                    match WorkerProc::spawn(&worker) {
                        Ok(child) => proc_slot = Some(child),
                        Err(error) => {
                            fail(&command, error.to_string());
                            continue;
                        }
                    }
                }
                let timeout = match &command {
                    CommandMsg::Open(_, _) => open_timeout,
                    _ => request_timeout,
                };
                let request = match &command {
                    CommandMsg::Open(config, _) => Request::Open { config: config.clone() },
                    CommandMsg::Close(_) => Request::Close,
                    CommandMsg::Write(data, _) => Request::Write { data: data.clone() },
                    CommandMsg::Signals(dtr, rts, _) => Request::Signals { dtr: *dtr, rts: *rts },
                    CommandMsg::Stop => unreachable!(),
                };
                let child = proc_slot.as_mut().unwrap();
                if let Err(error) = child.request(&request) {
                    fail(&command, error.to_string());
                    child.kill();
                    proc_slot = None;
                    continue;
                }
                pending = Some(Pending { command, started: Instant::now(), timeout });
            }
            Err(mpsc::TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
            Err(mpsc::TryRecvError::Disconnected) => break,
        }
    }
}

struct Pending {
    command: CommandMsg,
    started: Instant,
    timeout: Duration,
}

fn finish(command: &CommandMsg, error: Option<String>, signals: Option<Modem>) {
    match command {
        CommandMsg::Open(_, tx) => {
            let _ = tx.send(match error {
                Some(error) => Err(error),
                None => Ok(signals.unwrap_or(Modem { dtr: false, rts: false, dsr: false, cts: false, dcd: false })),
            });
        }
        CommandMsg::Close(tx) | CommandMsg::Write(_, tx) => {
            let _ = tx.send(match error {
                Some(error) => Err(error),
                None => Ok(()),
            });
        }
        CommandMsg::Signals(_, _, tx) => {
            let _ = tx.send(match error {
                Some(error) => Err(error),
                None => Ok(signals.unwrap_or(Modem { dtr: false, rts: false, dsr: false, cts: false, dcd: false })),
            });
        }
        CommandMsg::Stop => {}
    }
}

fn fail(command: &CommandMsg, error: String) {
    finish(command, Some(error), None);
}

pub fn serial_ports() -> Vec<String> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|port| port.port_name)
        .collect()
}
