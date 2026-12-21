use serde::{Deserialize, Serialize};

pub const SETTINGS_VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReceiveEncoding {
    Auto,
    #[serde(rename = "utf-8")]
    Utf8,
    Gb18030,
    #[serde(rename = "utf-16le")]
    Utf16Le,
    #[serde(rename = "utf-16be")]
    Utf16Be,
    Big5,
    #[serde(rename = "shift_jis")]
    ShiftJis,
    #[serde(rename = "windows-1252")]
    Windows1252,
}

impl Default for ReceiveEncoding {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SerialConfig {
    pub path: String,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub stop_bits: f32,
    pub parity: String,
    pub flow_control: String,
    #[serde(default)]
    pub receive_encoding: ReceiveEncoding,
    pub dtr: bool,
    pub rts: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecord {
    pub id: String,
    pub name: String,
    pub port: String,
    pub baud_rate: u32,
    #[serde(default)]
    pub data_bits: Option<u8>,
    #[serde(default)]
    pub stop_bits: Option<f32>,
    #[serde(default)]
    pub flow_control: Option<String>,
    #[serde(default)]
    pub receive_encoding: Option<ReceiveEncoding>,
    #[serde(default)]
    pub dtr: Option<bool>,
    #[serde(default)]
    pub rts: Option<bool>,
    pub chip: String,
    pub tag: String,
    pub parity: String,
    pub online: bool,
    /// 空或 `serial` 表示串口；`tcp-client` / `tcp-server` 表示 TCP。
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub tcp_host: String,
    #[serde(default)]
    pub tcp_port: u16,
}

impl DeviceRecord {
    pub fn is_tcp(&self) -> bool {
        self.transport == "tcp-client" || self.transport == "tcp-server"
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuickCommand {
    pub id: String,
    pub label: String,
    pub cmd: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SendOpts {
    pub hex: bool,
    pub crlf: bool,
    pub timer: bool,
    pub echo: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Filters {
    pub rx: bool,
    pub tx: bool,
    pub sys: bool,
}

pub fn default_side_width() -> f32 {
    268.0
}

pub fn default_right_width() -> f32 {
    268.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub theme: String,
    /// 左侧卡片栏宽度（可拖动调整，带上下限）。
    #[serde(default = "default_side_width")]
    pub side_width: f32,
    /// 右侧卡片栏（快捷指令 / 检查器）宽度（可拖动调整，带上下限）。
    #[serde(default = "default_right_width")]
    pub right_width: f32,
    pub font: String,
    pub font_size: u32,
    pub font_collapsed: bool,
    pub nav_hidden: bool,
    pub insp_hidden: bool,
    pub send_hidden: bool,
    pub show_ts: bool,
    pub auto_scroll: bool,
    pub filters: Filters,
    pub send_opts: SendOpts,
    pub timer_interval_ms: u64,
    pub serial: SerialConfig,
    pub devices: Vec<DeviceRecord>,
    pub quick_commands: Vec<QuickCommand>,
    pub mock_enabled: bool,
    pub auto_connect: bool,
    pub config_version: u32,
}

pub fn default_quick() -> Vec<QuickCommand> {
    vec![
        QuickCommand { id: "q1".into(), label: "查询版本".into(), cmd: "AT+VER?".into() },
        QuickCommand { id: "q2".into(), label: "flicker 检测".into(), cmd: "AT+FLCK?".into() },
        QuickCommand { id: "q3".into(), label: "VCOM 校准".into(), cmd: "AT+VCAL=SET,0x1A4".into() },
        QuickCommand { id: "q4".into(), label: "内存 dump".into(), cmd: "AT+DUMP=0x20000000,64".into() },
        QuickCommand { id: "q5".into(), label: "复位".into(), cmd: "AT+RST".into() },
    ]
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "comet-dark".into(),
            side_width: default_side_width(),
            right_width: default_right_width(),
            font: "jetbrains".into(),
            font_size: 12,
            font_collapsed: false,
            nav_hidden: false,
            insp_hidden: false,
            send_hidden: false,
            show_ts: true,
            auto_scroll: true,
            filters: Filters { rx: true, tx: true, sys: true },
            send_opts: SendOpts { hex: false, crlf: true, timer: false, echo: false },
            timer_interval_ms: 1000,
            serial: SerialConfig {
                path: "COM3".into(),
                baud_rate: 115200,
                data_bits: 8,
                stop_bits: 1.0,
                parity: "none".into(),
                flow_control: "none".into(),
                receive_encoding: ReceiveEncoding::Auto,
                dtr: true,
                rts: false,
            },
            devices: Vec::new(),
            quick_commands: default_quick(),
            mock_enabled: false,
            auto_connect: false,
            config_version: SETTINGS_VERSION,
        }
    }
}

pub static DEFAULT_SETTINGS: std::sync::LazyLock<Settings> = std::sync::LazyLock::new(Settings::default);

pub struct SettingsStore {
    path: std::path::PathBuf,
    data: Settings,
    load_warning: Option<String>,
}

impl SettingsStore {
    pub fn load(path: impl Into<std::path::PathBuf>) -> Self {
        let path = path.into();
        let mut data = Settings::default();
        let mut dirty = false;
        let mut load_warning = None;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(value) => {
                    let version = value
                        .get("configVersion")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u32;
                    match serde_json::from_value::<Settings>(value) {
                        Ok(loaded) => {
                            data = loaded;
                            dirty = version < SETTINGS_VERSION;
                            if dirty {
                                data.mock_enabled = false;
                                data.devices.clear();
                            }
                        }
                        Err(error) => {
                            load_warning =
                                Some(format!("设置文件无效，原文件已保留并使用默认设置：{error}"));
                        }
                    }
                }
                Err(error) => {
                    load_warning =
                        Some(format!("设置文件无效，原文件已保留并使用默认设置：{error}"));
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => dirty = true,
            Err(error) => {
                load_warning = Some(format!("设置文件读取失败，使用默认设置：{error}"));
            }
        }
        data.mock_enabled = false;
        data.config_version = SETTINGS_VERSION;
        let mut store = Self {
            path,
            data,
            load_warning,
        };
        if dirty {
            if let Err(error) = store.write() {
                store.load_warning = Some(format!("设置文件保存失败：{error}"));
            }
        }
        store
    }

    pub fn get(&self) -> Settings {
        self.data.clone()
    }

    pub fn set(&mut self, patch: Settings) -> Settings {
        self.data = patch;
        self.data.mock_enabled = false;
        self.data.config_version = SETTINGS_VERSION;
        let _ = self.write();
        self.get()
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn load_warning(&self) -> Option<&str> {
        self.load_warning.as_deref()
    }

    pub fn write(&self) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(&self.data).expect("settings serialize");
        atomic_write(&self.path, text.as_bytes())
    }
}

/// 先写临时文件。临时文件没改名之前，原来的 JSON 保持不变。
pub fn atomic_write(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    replace_file(&tmp, path)
}

fn replace_file(tmp: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    if !dest.exists() {
        return std::fs::rename(tmp, dest);
    }
    let bak = dest.with_extension("json.bak");
    let _ = std::fs::remove_file(&bak);
    std::fs::rename(dest, &bak)?;
    if let Err(error) = std::fs::rename(tmp, dest) {
        let _ = std::fs::rename(&bak, dest);
        return Err(error);
    }
    let _ = std::fs::remove_file(&bak);
    Ok(())
}

pub fn normalize_hex(text: &str) -> Option<Vec<u8>> {
    let mut digits = String::new();
    for group in text.split(',') {
        for token in group.split_whitespace() {
            let bare = token.trim_start_matches("0x").trim_start_matches("0X");
            if bare.len() % 2 != 0 || bare.is_empty() || !bare.chars().all(|ch| ch.is_ascii_hexdigit()) {
                return None;
            }
            digits.push_str(bare);
        }
    }
    if digits.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(digits.len() / 2);
    let bytes = digits.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let pair = std::str::from_utf8(&bytes[index..index + 2]).ok()?;
        out.push(u8::from_str_radix(pair, 16).ok()?);
        index += 2;
    }
    Some(out)
}
