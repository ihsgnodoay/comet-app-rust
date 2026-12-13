//! 父进程和串口进程之间的消息。字节放在 JSON 数组里，速率按串口算足够。

use comet_core::SerialConfig;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Request {
    Open { config: SerialConfig },
    Close,
    Write { data: Vec<u8> },
    Signals { dtr: bool, rts: bool },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Modem {
    pub dtr: bool,
    pub rts: bool,
    pub dsr: bool,
    pub cts: bool,
    pub dcd: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Reply {
    Result {
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        signals: Option<Modem>,
    },
    #[serde(rename = "setting-signals")]
    SettingSignals,
    Data { data: Vec<u8> },
    Closed {
        #[serde(default)]
        error: Option<String>,
    },
}

pub fn encode(message: &impl Serialize) -> std::io::Result<Vec<u8>> {
    let body = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

pub struct FrameReader<R> {
    reader: R,
    buf: Vec<u8>,
}

impl<R: std::io::Read> FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self { reader, buf: Vec::new() }
    }

    pub fn next_frame(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if self.buf.len() >= 4 {
                let len = u32::from_le_bytes(self.buf[..4].try_into().unwrap()) as usize;
                if len > 8 * 1024 * 1024 {
                    return Err(std::io::Error::other("消息过长"));
                }
                if self.buf.len() >= 4 + len {
                    let frame = self.buf[4..4 + len].to_vec();
                    self.buf.drain(..4 + len);
                    return Ok(Some(frame));
                }
            }
            let mut chunk = [0u8; 4096];
            let read = self.reader.read(&mut chunk)?;
            if read == 0 {
                return Ok(None);
            }
            self.buf.extend_from_slice(&chunk[..read]);
        }
    }
}
