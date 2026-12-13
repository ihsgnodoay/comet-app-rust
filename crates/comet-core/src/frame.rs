//! F200 定长帧。9 字节：`AA 55 | type | seq | payload(4) | crc`。
//! crc 是 type、seq 和 4 字节载荷的和，取低 8 位。

use std::collections::BTreeMap;

const HEAD_A: u8 = 0xaa;
const HEAD_B: u8 = 0x55;
const FRAME_LEN: usize = 9;

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub raw: String,
    pub type_id: u8,
    pub type_name: String,
    pub seq: u8,
    pub payload: [u8; 4],
    pub crc_ok: bool,
    pub length: usize,
    pub ts: String,
    pub fields: BTreeMap<String, String>,
}

pub fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

pub fn build_frame(type_id: u8, seq: u8, payload: &[u8]) -> Vec<u8> {
    let mut body = [0u8; 6];
    body[0] = type_id;
    body[1] = seq;
    for (index, byte) in payload.iter().take(4).enumerate() {
        body[2 + index] = *byte;
    }
    let mut frame = vec![HEAD_A, HEAD_B];
    frame.extend_from_slice(&body);
    frame.push(crc8(&body));
    frame
}

fn type_name(type_id: u8) -> &'static str {
    match type_id {
        0x01 => "心跳帧",
        0x02 => "配置帧",
        0x03 => "状态帧",
        0x04 => "事件帧",
        0x05 => "flicker 数据帧",
        0x06 => "VCOM 校准帧",
        0x7f => "错误帧",
        _ => "未知帧",
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 3);
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn now_stamp() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let ms = (millis % 1000) as u32;
    let secs = (millis / 1000) % 86_400;
    let hour = secs / 3600;
    let minute = (secs % 3600) / 60;
    let second = secs % 60;
    format!("{hour:02}:{minute:02}:{second:02}.{ms:03}")
}

fn decode_fields(type_id: u8, seq: u8, payload: [u8; 4]) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    fields.insert("seq".into(), seq.to_string());
    fields.insert("typeHex".into(), format!("0x{type_id:02X}"));
    if type_id == 0x03 || type_id == 0x05 {
        let duty = (payload[0] as f64 / 255.0) * 100.0;
        fields.insert("duty".into(), format!("{duty:.1}%"));
        fields.insert("channel".into(), payload[1].to_string());
        let vcom = (((payload[2] as u16) << 8) | payload[3] as u16) as f64 / 10.0;
        fields.insert("vcom_mV".into(), format!("{vcom}"));
        fields.insert("flicker_Hz".into(), payload[2].to_string());
    } else if type_id == 0x06 {
        let vcom = ((payload[0] as u16) << 8) | payload[1] as u16;
        let offset = ((payload[2] as u16) << 8) | payload[3] as u16;
        fields.insert("vcom_mV".into(), vcom.to_string());
        fields.insert("offset_mV".into(), offset.to_string());
    } else {
        fields.insert("payloadHex".into(), to_hex(&payload));
    }
    fields
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParseEvent {
    Text(Vec<u8>),
    Frame(Frame),
}

pub struct FrameParser {
    buf: Vec<u8>,
    start: usize,
    end: usize,
}

impl Default for FrameParser {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameParser {
    pub fn new() -> Self {
        Self {
            buf: vec![0; 4096],
            start: 0,
            end: 0,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<ParseEvent> {
        self.reserve(chunk.len());
        self.buf[self.end..self.end + chunk.len()].copy_from_slice(chunk);
        self.end += chunk.len();
        let mut events = Vec::new();
        loop {
            let idx = self.find_header();
            if idx < 0 {
                let length = self.end - self.start;
                let keep = if length > 0 && self.buf[self.end - 1] == HEAD_A {
                    1
                } else {
                    0
                };
                self.consume_text(length - keep, &mut events);
                break;
            }
            let idx = idx as usize;
            self.consume_text(idx, &mut events);
            if self.end - self.start < FRAME_LEN {
                break;
            }
            let raw = self.buf[self.start..self.start + FRAME_LEN].to_vec();
            let given = raw[8];
            let crc_ok = crc8(&raw[2..8]) == given;
            let payload = [raw[4], raw[5], raw[6], raw[7]];
            let type_id = raw[2];
            let seq = raw[3];
            events.push(ParseEvent::Frame(Frame {
                raw: to_hex(&raw),
                type_id,
                type_name: type_name(type_id).to_string(),
                seq,
                payload,
                crc_ok,
                length: FRAME_LEN,
                ts: now_stamp(),
                fields: decode_fields(type_id, seq, payload),
            }));
            if crc_ok {
                self.start += FRAME_LEN;
            } else {
                self.consume_text(1, &mut events);
            }
        }
        self.compact();
        events
    }

    pub fn flush_text(&mut self) -> Vec<u8> {
        let mut events = Vec::new();
        self.consume_text(self.end - self.start, &mut events);
        self.compact();
        events
            .into_iter()
            .filter_map(|event| match event {
                ParseEvent::Text(bytes) => Some(bytes),
                ParseEvent::Frame(_) => None,
            })
            .flatten()
            .collect()
    }

    pub fn reset(&mut self) {
        self.start = 0;
        self.end = 0;
    }

    pub fn pending(&self) -> usize {
        self.end - self.start
    }

    fn reserve(&mut self, extra: usize) {
        if self.start > 0 && self.end + extra > self.buf.len() {
            self.compact();
        }
        if self.end + extra <= self.buf.len() {
            return;
        }
        let len = self.end - self.start;
        let mut cap = self.buf.len().max(1);
        while cap < len + extra {
            cap *= 2;
        }
        let mut next = vec![0; cap];
        next[..len].copy_from_slice(&self.buf[self.start..self.end]);
        self.buf = next;
        self.start = 0;
        self.end = len;
    }

    fn compact(&mut self) {
        if self.start == 0 {
            return;
        }
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
            return;
        }
        self.buf.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
    }

    fn consume_text(&mut self, length: usize, events: &mut Vec<ParseEvent>) {
        if length == 0 {
            return;
        }
        let from = self.start;
        self.start += length;
        events.push(ParseEvent::Text(self.buf[from..self.start].to_vec()));
    }

    fn find_header(&self) -> isize {
        let view = &self.buf[self.start..self.end];
        if view.len() < 2 {
            return -1;
        }
        let last = view.len() - 1;
        let mut from = 0;
        while from < last {
            let Some(at) = view[from..].iter().position(|byte| *byte == HEAD_A) else {
                return -1;
            };
            let at = from + at;
            if at >= last {
                return -1;
            }
            if view[at + 1] == HEAD_B {
                return at as isize;
            }
            from = at + 1;
        }
        -1
    }
}
