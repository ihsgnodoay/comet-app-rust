//! 每个可见会话一份日志、字节计数和 HEX 环形缓冲。
//! 构造时会放一个名为「内部」的兜底会话，它不出现在标签上。

use std::fmt::Write;

use crate::settings::ReceiveEncoding;
use crate::text::SerialText;

const MAX_LINES: usize = 5000;
const MAX_HEX_BYTES: usize = 64 * 1024;
const THROUGHPUT_POINTS: usize = 60;
pub const VISIBLE_LINE_CAP: usize = 1500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogDir {
    Rx,
    Tx,
    Sys,
    Warn,
    Err,
}

impl LogDir {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rx => "RX",
            Self::Tx => "TX",
            Self::Sys => "SYS",
            Self::Warn => "WARN",
            Self::Err => "ERR",
        }
    }

    pub fn filter_key(self) -> &'static str {
        match self {
            Self::Warn | Self::Err | Self::Sys => "sys",
            Self::Rx => "rx",
            Self::Tx => "tx",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub id: u64,
    pub ts: String,
    pub dir: LogDir,
    pub text: String,
    pub session_id: String,
    pub bytes: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionStats {
    pub session_id: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_rate: u64,
    pub tx_rate: u64,
    pub uptime_ms: u64,
    pub frame_count: u64,
    pub frame_errors: u64,
    pub line_count: usize,
    pub rx_series: Vec<u64>,
    pub tx_series: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HexRow {
    pub offset: String,
    pub bytes: String,
    pub ascii: String,
}

struct HexBuffer {
    data: Vec<u8>,
    next: usize,
    length: usize,
}

struct Sample {
    t: u64,
    n: u64,
}

struct Session {
    id: String,
    name: String,
    lines: Vec<LogLine>,
    rx_bytes: u64,
    tx_bytes: u64,
    opened_at: u64,
    frame_count: u64,
    frame_errors: u64,
    hex: Option<HexBuffer>,
    text: Option<SerialText>,
    rx_recent: Vec<Sample>,
    tx_recent: Vec<Sample>,
    rx_series: Vec<u64>,
    tx_series: Vec<u64>,
    next_line: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn stamp() -> String {
    let millis = now_ms();
    let ms = millis % 1000;
    let secs = (millis / 1000) % 86_400;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60,
        ms
    )
}

pub struct SessionStore {
    sessions: Vec<Session>,
    next_id: u64,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionStore {
    pub fn new() -> Self {
        let mut store = Self {
            sessions: Vec::new(),
            next_id: 1,
        };
        store.create("内部");
        store
    }

    pub fn create(&mut self, name: impl Into<String>) -> String {
        let id = format!("s{}", self.next_id);
        self.next_id += 1;
        self.sessions.push(Session {
            id: id.clone(),
            name: name.into(),
            lines: Vec::new(),
            rx_bytes: 0,
            tx_bytes: 0,
            opened_at: now_ms(),
            frame_count: 0,
            frame_errors: 0,
            hex: None,
            text: None,
            rx_recent: Vec::new(),
            tx_recent: Vec::new(),
            rx_series: vec![0; THROUGHPUT_POINTS],
            tx_series: vec![0; THROUGHPUT_POINTS],
            next_line: 0,
        });
        id
    }

    pub fn remove(&mut self, id: &str) {
        self.sessions.retain(|session| session.id != id);
    }

    pub fn list(&self) -> Vec<(String, String)> {
        self.sessions
            .iter()
            .map(|session| (session.id.clone(), session.name.clone()))
            .collect()
    }

    pub fn rename(&mut self, id: &str, name: impl Into<String>) {
        if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
            session.name = name.into();
        }
    }

    pub fn name(&self, id: &str) -> Option<&str> {
        self.sessions.iter().find(|session| session.id == id).map(|session| session.name.as_str())
    }

    fn get_mut(&mut self, id: &str) -> &mut Session {
        if self.sessions.iter().any(|session| session.id == id) {
            return self.sessions.iter_mut().find(|session| session.id == id).expect("session");
        }
        self.create("会话");
        self.sessions.last_mut().expect("session")
    }

    fn get(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|session| session.id == id)
    }

    pub fn add_line(&mut self, session_id: &str, dir: LogDir, text: impl Into<String>, bytes: usize) -> LogLine {
        let session = self.get_mut(session_id);
        let line = LogLine {
            id: session.next_line,
            ts: stamp(),
            dir,
            text: text.into(),
            session_id: session.id.clone(),
            bytes,
        };
        session.next_line += 1;
        session.lines.push(line.clone());
        if session.lines.len() >= MAX_LINES + 128 {
            let drop = session.lines.len() - MAX_LINES;
            session.lines.drain(..drop);
        }
        line
    }

    pub fn reset_receive_text(&mut self, session_id: &str, encoding: ReceiveEncoding) {
        self.get_mut(session_id).text = Some(SerialText::new(encoding));
    }

    pub fn push_rx(&mut self, session_id: &str, chunk: &[u8], decode_text: bool) -> Vec<LogLine> {
        self.record_rx_bytes(session_id, chunk);
        if decode_text {
            self.push_receive_text(session_id, chunk)
        } else {
            Vec::new()
        }
    }

    pub fn record_rx_bytes(&mut self, session_id: &str, chunk: &[u8]) {
        let now = now_ms();
        let session = self.get_mut(session_id);
        session.rx_bytes += chunk.len() as u64;
        session.rx_recent.push(Sample { t: now, n: chunk.len() as u64 });
        if chunk.is_empty() {
            return;
        }
        let hex = session.hex.get_or_insert_with(|| HexBuffer {
            data: vec![0; MAX_HEX_BYTES],
            next: 0,
            length: 0,
        });
        let length = chunk.len().min(MAX_HEX_BYTES);
        let start = chunk.len() - length;
        let first = length.min(MAX_HEX_BYTES - hex.next);
        hex.data[hex.next..hex.next + first].copy_from_slice(&chunk[start..start + first]);
        if first < length {
            hex.data[..length - first].copy_from_slice(&chunk[start + first..]);
        }
        hex.next = (hex.next + length) % MAX_HEX_BYTES;
        hex.length = (hex.length + length).min(MAX_HEX_BYTES);
    }

    pub fn push_receive_text(&mut self, session_id: &str, chunk: &[u8]) -> Vec<LogLine> {
        if self.get(session_id).and_then(|session| session.text.as_ref()).is_none() {
            self.get_mut(session_id).text = Some(SerialText::new(ReceiveEncoding::Auto));
        }
        let produced = self
            .get_mut(session_id)
            .text
            .as_mut()
            .map(|text| text.push(chunk))
            .unwrap_or_default();
        produced
            .into_iter()
            .map(|line| self.add_line(session_id, LogDir::Rx, line.text, line.bytes))
            .collect()
    }

    pub fn flush_receive_text(&mut self, session_id: &str) -> Vec<LogLine> {
        let produced = self
            .get_mut(session_id)
            .text
            .as_mut()
            .map(|text| text.flush())
            .unwrap_or_default();
        produced
            .into_iter()
            .map(|line| self.add_line(session_id, LogDir::Rx, line.text, line.bytes))
            .collect()
    }

    pub fn push_tx(&mut self, session_id: &str, byte_count: u64) {
        let now = now_ms();
        let session = self.get_mut(session_id);
        session.tx_bytes += byte_count;
        session.tx_recent.push(Sample { t: now, n: byte_count });
    }

    pub fn note_frame(&mut self, session_id: &str, crc_ok: bool) {
        let session = self.get_mut(session_id);
        session.frame_count += 1;
        if !crc_ok {
            session.frame_errors += 1;
        }
    }

    pub fn tick(&mut self) {
        let now = now_ms();
        for session in &mut self.sessions {
            session.rx_recent.retain(|sample| now.saturating_sub(sample.t) < 1500);
            session.tx_recent.retain(|sample| now.saturating_sub(sample.t) < 1500);
            let rx = rate_of(&session.rx_recent, now);
            let tx = rate_of(&session.tx_recent, now);
            session.rx_series.push(rx);
            session.tx_series.push(tx);
            if session.rx_series.len() > THROUGHPUT_POINTS {
                session.rx_series.remove(0);
            }
            if session.tx_series.len() > THROUGHPUT_POINTS {
                session.tx_series.remove(0);
            }
        }
    }

    pub fn stats(&self, session_id: &str) -> SessionStats {
        let now = now_ms();
        let Some(session) = self.get(session_id) else {
            return SessionStats {
                session_id: session_id.to_string(),
                rx_bytes: 0,
                tx_bytes: 0,
                rx_rate: 0,
                tx_rate: 0,
                uptime_ms: 0,
                frame_count: 0,
                frame_errors: 0,
                line_count: 0,
                rx_series: vec![0; THROUGHPUT_POINTS],
                tx_series: vec![0; THROUGHPUT_POINTS],
            };
        };
        SessionStats {
            session_id: session.id.clone(),
            rx_bytes: session.rx_bytes,
            tx_bytes: session.tx_bytes,
            rx_rate: rate_of(&session.rx_recent, now),
            tx_rate: rate_of(&session.tx_recent, now),
            uptime_ms: now.saturating_sub(session.opened_at),
            frame_count: session.frame_count,
            frame_errors: session.frame_errors,
            line_count: session.lines.len(),
            rx_series: session.rx_series.clone(),
            tx_series: session.tx_series.clone(),
        }
    }

    pub fn lines(&self, session_id: &str) -> Vec<LogLine> {
        self.get(session_id).map(|session| session.lines.clone()).unwrap_or_default()
    }

    pub fn visible_lines(&self, session_id: &str) -> &[LogLine] {
        let Some(session) = self.get(session_id) else { return &[] };
        let lines = &session.lines;
        &lines[lines.len().saturating_sub(VISIBLE_LINE_CAP)..]
    }

    pub fn log_text(&self, session_id: &str) -> String {
        let mut text = String::new();
        let Some(session) = self.get(session_id) else { return text };
        for line in &session.lines {
            if !text.is_empty() {
                text.push('\n');
            }
            write!(text, "[{}] [{:<4}] {}", line.ts, line.dir.label(), line.text).unwrap();
        }
        text
    }

    pub fn hex_rows(&self, session_id: &str, max_rows: usize) -> Vec<HexRow> {
        let Some(hex) = self.get(session_id).and_then(|session| session.hex.as_ref()) else {
            return Vec::new();
        };
        if hex.length == 0 {
            return Vec::new();
        }
        let start = hex.length.saturating_sub(max_rows * 16);
        let mut rows = Vec::new();
        let mut offset = start;
        while offset < hex.length {
            let end = (offset + 16).min(hex.length);
            let mut bytes = String::new();
            let mut ascii = String::new();
            for index in offset..end {
                let byte = hex_at(hex, index);
                if index > offset {
                    bytes.push(' ');
                }
                bytes.push_str(&format!("{byte:02X}"));
                ascii.push(if (0x20..0x7f).contains(&byte) { byte as char } else { '.' });
            }
            rows.push(HexRow {
                offset: format!("{offset:04X}"),
                bytes,
                ascii,
            });
            offset = end;
        }
        rows
    }

    pub fn clear(&mut self, session_id: &str) {
        let session = self.get_mut(session_id);
        session.lines.clear();
        session.hex = None;
        if let Some(text) = session.text.as_mut() {
            text.discard();
        }
        session.rx_bytes = 0;
        session.tx_bytes = 0;
        session.frame_count = 0;
        session.frame_errors = 0;
        session.rx_recent.clear();
        session.tx_recent.clear();
        session.opened_at = now_ms();
    }
}

fn rate_of(samples: &[Sample], now: u64) -> u64 {
    samples
        .iter()
        .filter(|sample| now.saturating_sub(sample.t) < 1000)
        .map(|sample| sample.n)
        .sum()
}

fn hex_at(hex: &HexBuffer, index: usize) -> u8 {
    let oldest = (hex.next + MAX_HEX_BYTES - hex.length) % MAX_HEX_BYTES;
    hex.data[(oldest + index) % MAX_HEX_BYTES]
}
