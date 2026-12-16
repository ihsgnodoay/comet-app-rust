//! 接收文本解码。行为对齐现有 `SerialText`：BOM、UTF-16 特征、
//! 严格 UTF-8 再 GB18030，坏字节只转义失败的那几个。

use encoding_rs::Encoding;

use crate::settings::ReceiveEncoding;

const MAX_PENDING: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EncodingKind {
    Utf8,
    Gb18030,
    Utf16Le,
    Utf16Be,
    Big5,
    ShiftJis,
    Windows1252,
}

impl EncodingKind {
    fn rs(self) -> &'static Encoding {
        match self {
            Self::Utf8 => encoding_rs::UTF_8,
            Self::Gb18030 => encoding_rs::GB18030,
            Self::Utf16Le => encoding_rs::UTF_16LE,
            Self::Utf16Be => encoding_rs::UTF_16BE,
            Self::Big5 => encoding_rs::BIG5,
            Self::ShiftJis => encoding_rs::SHIFT_JIS,
            Self::Windows1252 => encoding_rs::WINDOWS_1252,
        }
    }

    fn wide(self) -> bool {
        matches!(self, Self::Utf16Le | Self::Utf16Be)
    }

    fn from_preference(preference: ReceiveEncoding) -> Option<Self> {
        match preference {
            ReceiveEncoding::Auto => None,
            ReceiveEncoding::Utf8 => Some(Self::Utf8),
            ReceiveEncoding::Gb18030 => Some(Self::Gb18030),
            ReceiveEncoding::Utf16Le => Some(Self::Utf16Le),
            ReceiveEncoding::Utf16Be => Some(Self::Utf16Be),
            ReceiveEncoding::Big5 => Some(Self::Big5),
            ReceiveEncoding::ShiftJis => Some(Self::ShiftJis),
            ReceiveEncoding::Windows1252 => Some(Self::Windows1252),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLine {
    pub text: String,
    pub bytes: usize,
}

pub struct SerialText {
    pending: Vec<u8>,
    length: usize,
    checked: usize,
    at_start: bool,
    encoding: Option<EncodingKind>,
    preference: ReceiveEncoding,
}

impl SerialText {
    pub fn new(preference: ReceiveEncoding) -> Self {
        Self {
            pending: vec![0; 256],
            length: 0,
            checked: 0,
            at_start: true,
            encoding: EncodingKind::from_preference(preference),
            preference,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<TextLine> {
        let mut lines = Vec::new();
        for byte in bytes {
            if self.length == self.pending.len() {
                self.pending.resize(self.length * 2, 0);
            }
            self.pending[self.length] = *byte;
            self.length += 1;
            if *byte == 0 || *byte == 10 || *byte == 13 || self.length == MAX_PENDING {
                self.read_lines(&mut lines, self.length == MAX_PENDING);
            }
        }
        lines
    }

    pub fn flush(&mut self) -> Vec<TextLine> {
        let mut lines = Vec::new();
        self.read_lines(&mut lines, true);
        lines
    }

    pub fn discard(&mut self) {
        self.length = 0;
        self.checked = 0;
    }

    fn read_lines(&mut self, lines: &mut Vec<TextLine>, flush: bool) {
        let mut data = self.pending[..self.length].to_vec();
        if self.at_start {
            if !flush && data.len() < 3 && bom_prefix(&data) {
                return;
            }
            self.at_start = false;
            for (encoding, marker) in BOMS {
                if data.starts_with(marker)
                    && (self.preference == ReceiveEncoding::Auto
                        || EncodingKind::from_preference(self.preference) == Some(*encoding))
                {
                    self.encoding = Some(*encoding);
                    data = data[marker.len()..].to_vec();
                    break;
                }
            }
        }
        if self.encoding.is_none() {
            self.encoding = utf16_pattern(&data);
            if self.encoding.is_some() {
                self.checked = 0;
            }
        }

        let wide = self.encoding.is_some_and(EncodingKind::wide);
        let step = if wide { 2 } else { 1 };
        let mut start = 0;
        let mut index = self.checked;
        while index + step <= data.len() {
            let code = code_at(&data, index, self.encoding);
            if code == 13 {
                let next = if index + step <= data.len() - step {
                    Some(code_at(&data, index + step, self.encoding))
                } else {
                    None
                };
                if next.is_none() && !flush {
                    break;
                }
                if next == Some(10) {
                    self.append_line(&data[start..index], lines, true);
                    start = index + step * 2;
                    index += step;
                } else if next.is_none() {
                    self.append_line(&data[start..index], lines, false);
                    start = index + step;
                } else {
                    start = index + step;
                }
                index += step;
                continue;
            }
            if code != 10 {
                index += step;
                continue;
            }
            self.append_line(&data[start..index], lines, true);
            start = index + step;
            index += step;
        }
        if flush {
            self.append_line(&data[start..], lines, false);
            self.length = 0;
            self.checked = 0;
            return;
        }
        self.length = data.len() - start;
        self.checked = index - start;
        if self.pending.len() < self.length {
            self.pending.resize(self.length, 0);
        }
        self.pending[..self.length].copy_from_slice(&data[start..]);
    }

    fn append_line(&self, data: &[u8], lines: &mut Vec<TextLine>, keep_blank: bool) {
        if data.is_empty() {
            // 连续换行（例如单独的 \r\n）代表一个空行，保留成空文本行。
            if keep_blank {
                lines.push(TextLine { text: String::new(), bytes: 0 });
            }
            return;
        }
        let text = self.decode(data);
        if !text.is_empty() {
            lines.push(TextLine {
                text,
                bytes: data.len(),
            });
        } else if keep_blank {
            lines.push(TextLine { text: String::new(), bytes: data.len() });
        }
    }

    fn decode(&self, data: &[u8]) -> String {
        let candidates: Vec<EncodingKind> = if let Some(encoding) = self.encoding {
            vec![encoding]
        } else {
            vec![EncodingKind::Utf8, EncodingKind::Gb18030]
        };
        for encoding in &candidates {
            if let Some(text) = try_decode(*encoding, data) {
                return printable(&text);
            }
        }
        let mut best: Option<(String, usize, usize)> = None;
        for encoding in &candidates {
            let recovered = recover(data, *encoding);
            let replace = match &best {
                None => true,
                Some((_, prefix, escaped)) => {
                    recovered.1 > *prefix || (recovered.1 == *prefix && recovered.2 < *escaped)
                }
            };
            if replace {
                best = Some(recovered);
            }
        }
        best.map(|(text, _, _)| text).unwrap_or_default()
    }
}

const BOMS: &[(EncodingKind, &[u8])] = &[
    (EncodingKind::Utf8, &[0xef, 0xbb, 0xbf]),
    (EncodingKind::Utf16Le, &[0xff, 0xfe]),
    (EncodingKind::Utf16Be, &[0xfe, 0xff]),
];

fn bom_prefix(data: &[u8]) -> bool {
    BOMS.iter().any(|(_, marker)| marker.starts_with(data))
}

fn utf16_pattern(bytes: &[u8]) -> Option<EncodingKind> {
    let mut even = 0;
    let mut odd = 0;
    let count = (bytes.len() & !1).min(256);
    let mut index = 0;
    while index < count {
        if bytes[index] == 0 && bytes[index + 1] != 0 {
            even += 1;
        }
        if bytes[index + 1] == 0 && bytes[index] != 0 {
            odd += 1;
        }
        index += 2;
    }
    if odd >= 2 && even == 0 {
        Some(EncodingKind::Utf16Le)
    } else if even >= 2 && odd == 0 {
        Some(EncodingKind::Utf16Be)
    } else {
        None
    }
}

fn code_at(data: &[u8], index: usize, encoding: Option<EncodingKind>) -> u16 {
    match encoding {
        Some(EncodingKind::Utf16Le) => u16::from_le_bytes([data[index], data[index + 1]]),
        Some(EncodingKind::Utf16Be) => u16::from_be_bytes([data[index], data[index + 1]]),
        _ => data[index] as u16,
    }
}

fn try_decode(encoding: EncodingKind, data: &[u8]) -> Option<String> {
    if data.is_empty() {
        return Some(String::new());
    }
    let (text, _, had_errors) = encoding.rs().decode(data);
    if had_errors {
        None
    } else {
        Some(text.into_owned())
    }
}

fn recover(data: &[u8], encoding: EncodingKind) -> (String, usize, usize) {
    let unit = if encoding.wide() { 2 } else { 1 };
    let mut result = String::new();
    let mut prefix = data.len();
    let mut escaped = 0;
    let mut offset = 0;
    while offset < data.len() {
        let mut size = unit;
        let mut text = None;
        while size <= 4 && offset + size <= data.len() {
            if let Some(decoded) = try_decode(encoding, &data[offset..offset + size]) {
                text = Some(decoded);
                break;
            }
            size += unit;
        }
        if let Some(text) = text {
            result.push_str(&printable(&text));
            offset += size;
        } else {
            if prefix == data.len() {
                prefix = offset;
            }
            let end = (offset + unit).min(data.len());
            for byte in &data[offset..end] {
                result.push_str(&escape_byte(*byte));
                escaped += 1;
            }
            offset += unit;
        }
    }
    (result, prefix, escaped)
}

fn escape_byte(byte: u8) -> String {
    format!("\\x{byte:02X}")
}

fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\t' {
            // GPUI 的文本排版不处理制表符（按零宽渲染，行尾制表符还会触发错误换行，
            // 把整行文字顶到上一行），这里统一展开成 4 个空格。
            out.push_str("    ");
            continue;
        }
        let code = ch as u32;
        let escape = (code <= 0x08) || (0x0a..=0x1f).contains(&code) || (0x7f..=0x9f).contains(&code);
        if escape {
            out.push_str(&escape_byte(code as u8));
        } else {
            out.push(ch);
        }
    }
    out
}
