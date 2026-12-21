//! 串口工作台的纯逻辑。界面和串口进程都依赖这里，不反向依赖。

mod frame;
mod layout;
mod ports;
mod session;
mod settings;
mod text;
mod time;

pub use frame::{build_frame, crc8, Frame, FrameParser, ParseEvent};
pub use layout::{Axis, Layout, SplitDirection};
pub use ports::PortTable;
pub use session::{HexRow, LogDir, LogLine, SessionStats, SessionStore, VISIBLE_LINE_CAP};
pub use settings::{
    normalize_hex, DeviceRecord, Filters, QuickCommand, ReceiveEncoding, SendOpts, SerialConfig,
    Settings, SettingsStore, DEFAULT_SETTINGS, SETTINGS_VERSION,
};
pub use text::SerialText;
pub use time::local_stamp;

#[cfg(test)]
mod smoke;
