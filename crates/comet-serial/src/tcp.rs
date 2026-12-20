//! TCP Client 和 TCP Server。读写放在独立线程里，界面只收字节事件。

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TcpRole {
    Client,
    Server,
}

#[derive(Clone, Debug)]
pub struct TcpConfig {
    pub role: TcpRole,
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub enum TcpEvent {
    Data(Vec<u8>),
    Note(String),
    Closed(String),
}

enum TcpCmd {
    Write(Vec<u8>, Sender<Result<(), String>>),
    Stop,
}

pub struct TcpHost {
    commands: Sender<TcpCmd>,
    events: Receiver<TcpEvent>,
    stop: Arc<AtomicBool>,
    stream: Arc<Mutex<Option<TcpStream>>>,
    local: String,
}

impl TcpHost {
    pub fn start(config: TcpConfig) -> Result<Self, String> {
        if config.port == 0 {
            return Err("端口必须在 1 到 65535 之间".into());
        }
        let host = config.host.trim();
        if host.is_empty() {
            return Err(if config.role == TcpRole::Client {
                "请填写要连接的主机".into()
            } else {
                "请填写监听地址".into()
            });
        }
        match config.role {
            TcpRole::Client => start_client(host, config.port),
            TcpRole::Server => start_server(host, config.port),
        }
    }

    pub fn local_addr(&self) -> &str {
        &self.local
    }

    pub fn write(&self, data: &[u8]) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.commands
            .send(TcpCmd::Write(data.to_vec(), tx))
            .map_err(|_| "TCP 连接已关闭".to_string())?;
        rx.recv().map_err(|_| "TCP 连接已关闭".to_string())?
    }

    pub fn try_event(&self) -> Option<TcpEvent> {
        self.events.try_recv().ok()
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(guard) = self.stream.lock() {
            if let Some(stream) = guard.as_ref() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        let _ = self.commands.send(TcpCmd::Stop);
    }
}

impl Drop for TcpHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn start_client(host: &str, port: u16) -> Result<TcpHost, String> {
    let target = socket_target(host, port);
    let addr = target
        .to_socket_addrs()
        .map_err(|error| format!("无法解析 {target} · {error}"))?
        .next()
        .ok_or_else(|| format!("无法解析 {target}"))?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|error| format!("连接 {target} 失败 · {error}"))?;
    prepare_stream(&stream)?;
    let local = stream
        .peer_addr()
        .map(|addr| addr.to_string())
        .unwrap_or(target);
    let stream_slot = Arc::new(Mutex::new(Some(
        stream.try_clone().map_err(|error| error.to_string())?,
    )));
    let (commands_tx, commands_rx, events_tx, events_rx, stop) = channels();
    let stop_flag = stop.clone();
    let slot = stream_slot.clone();
    thread::spawn(move || client_loop(stream, commands_rx, events_tx, stop_flag, slot));
    Ok(TcpHost {
        commands: commands_tx,
        events: events_rx,
        stop,
        stream: stream_slot,
        local,
    })
}

fn start_server(host: &str, port: u16) -> Result<TcpHost, String> {
    let target = socket_target(host, port);
    let listener = TcpListener::bind(&target).map_err(|error| format!("监听 {target} 失败 · {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("监听 {target} 失败 · {error}"))?;
    let local = listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or(target);
    let stream_slot = Arc::new(Mutex::new(None));
    let (commands_tx, commands_rx, events_tx, events_rx, stop) = channels();
    let stop_flag = stop.clone();
    let slot = stream_slot.clone();
    let note = local.clone();
    thread::spawn(move || server_loop(listener, note, commands_rx, events_tx, stop_flag, slot));
    Ok(TcpHost {
        commands: commands_tx,
        events: events_rx,
        stop,
        stream: stream_slot,
        local,
    })
}

fn channels() -> (
    Sender<TcpCmd>,
    Receiver<TcpCmd>,
    Sender<TcpEvent>,
    Receiver<TcpEvent>,
    Arc<AtomicBool>,
) {
    let (commands_tx, commands_rx) = mpsc::channel();
    let (events_tx, events_rx) = mpsc::channel();
    (
        commands_tx,
        commands_rx,
        events_tx,
        events_rx,
        Arc::new(AtomicBool::new(false)),
    )
}

fn client_loop(
    mut stream: TcpStream,
    commands: Receiver<TcpCmd>,
    events: Sender<TcpEvent>,
    stop: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<TcpStream>>>,
) {
    let peer = stream
        .peer_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_default();
    let _ = events.send(TcpEvent::Note(format!("已连接 {peer}")));
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        if !drain_writes(&commands, Some(&mut stream), &events) {
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) => {
                let _ = events.send(TcpEvent::Closed("对端已断开".into()));
                break;
            }
            Ok(count) => {
                let _ = events.send(TcpEvent::Data(buf[..count].to_vec()));
            }
            Err(error) if is_timeout(&error) => {}
            Err(error) => {
                let _ = events.send(TcpEvent::Closed(error.to_string()));
                break;
            }
        }
    }
    if let Ok(mut guard) = slot.lock() {
        *guard = None;
    }
}

fn server_loop(
    listener: TcpListener,
    local: String,
    commands: Receiver<TcpCmd>,
    events: Sender<TcpEvent>,
    stop: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<TcpStream>>>,
) {
    let _ = events.send(TcpEvent::Note(format!("正在监听 {local}，等待客户端连接")));
    let mut client: Option<TcpStream> = None;
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        if !drain_writes(&commands, client.as_mut(), &events) {
            break;
        }
        if client.is_none() {
            match listener.accept() {
                Ok((stream, addr)) => {
                    if prepare_stream(&stream).is_err() {
                        continue;
                    }
                    if let Ok(clone) = stream.try_clone() {
                        if let Ok(mut guard) = slot.lock() {
                            *guard = Some(clone);
                        }
                    }
                    let _ = events.send(TcpEvent::Note(format!("客户端已连接 {addr}")));
                    client = Some(stream);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => {
                    let _ = events.send(TcpEvent::Closed(error.to_string()));
                    break;
                }
            }
            continue;
        }
        let Some(stream) = client.as_mut() else {
            continue;
        };
        match stream.read(&mut buf) {
            Ok(0) => {
                let _ = events.send(TcpEvent::Note("客户端已断开，继续等待连接".into()));
                client = None;
                clear_slot(&slot);
            }
            Ok(count) => {
                let _ = events.send(TcpEvent::Data(buf[..count].to_vec()));
            }
            Err(error) if is_timeout(&error) => {}
            Err(error) => {
                let _ = events.send(TcpEvent::Note(format!("客户端连接中断 · {error}")));
                client = None;
                clear_slot(&slot);
            }
        }
    }
    if let Ok(mut guard) = slot.lock() {
        if let Some(stream) = guard.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// 处理排队的写入。返回 false 表示收到停止命令。
fn drain_writes(
    commands: &Receiver<TcpCmd>,
    mut stream: Option<&mut TcpStream>,
    events: &Sender<TcpEvent>,
) -> bool {
    loop {
        match commands.try_recv() {
            Ok(TcpCmd::Write(data, reply)) => {
                let result = match stream.as_mut() {
                    Some(stream) => stream.write_all(&data).map_err(|error| error.to_string()),
                    None => Err("还没有客户端连接".into()),
                };
                let failed = result.as_ref().err().cloned();
                let _ = reply.send(result);
                if let Some(error) = failed {
                    let _ = events.send(TcpEvent::Note(format!("发送失败 · {error}")));
                }
            }
            Ok(TcpCmd::Stop) => return false,
            Err(mpsc::TryRecvError::Empty) => return true,
            Err(mpsc::TryRecvError::Disconnected) => return false,
        }
    }
}

fn clear_slot(slot: &Arc<Mutex<Option<TcpStream>>>) {
    if let Ok(mut guard) = slot.lock() {
        *guard = None;
    }
}

fn prepare_stream(stream: &TcpStream) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_millis(50)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .map_err(|error| error.to_string())?;
    stream.set_nodelay(true).map_err(|error| error.to_string())?;
    Ok(())
}

fn is_timeout(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
    )
}

fn socket_target(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}
