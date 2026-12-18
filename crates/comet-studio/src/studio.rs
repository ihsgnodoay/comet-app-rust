use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use comet_core::{
    normalize_hex, Axis, DeviceRecord, Filters, Frame, FrameParser, Layout, LogDir,
    LogLine, ParseEvent, PortTable, ReceiveEncoding, SerialConfig, SessionStore,
    Settings, SettingsStore, SplitDirection, VISIBLE_LINE_CAP,
};
use comet_serial::{serial_ports, Modem, Reply, SerialHost};
use gpui::{
    deferred, div, list, prelude::*, px, rgb, rgba, ClipboardItem,
    Context, Entity, FocusHandle, ListAlignment, ListState, MouseButton, ScrollHandle, SharedString, Window,
    WindowControlArea,
};
use gpui_ce_elements::editable_text::{text_area, text_input, EditableTextState, StringStorage, TextChanged};

use crate::theme::{self, Palette};

const BAUDS: &[u32] = &[9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];
const TITLE_CONTROL_SIZE: f32 = 32.;
const PANEL_GAP: f32 = 6.;
// 左右边卡片栏到窗口左右边框的距离。
const FRAME_PAD_X: f32 = 1.;
// 左右卡片栏与串口打印框离标题栏的顶部距离。
const FRAME_PAD_TOP: f32 = 3.;
// 卡片栏到窗口底边框的距离。
const FRAME_PAD_BOTTOM: f32 = 1.;
const SIDE_PANEL_WIDTH: f32 = 268.;
// 左侧卡片栏拖动调宽的上下限：最窄 268px（与默认宽度一致），最宽 420px。
const SIDE_MIN_WIDTH: f32 = 268.;
const SIDE_MAX_WIDTH: f32 = 420.;
// 优先压缩状态点和关闭按钮两侧的留白，再截断会话名。
const TAB_ICON_SHRINK: f32 = 100.;
const TAB_COLORS: &[u32] = &[
    0x3B8CFF, 0x21B568, 0xF25E61, 0xFFD166, 0xAC9CFF, 0x6FD3E8, 0xFF7AAB, 0xF0A24B,
    0x5ADB9B, 0xC08BFF, 0xFF8A5B, 0x7DFFC3, 0xF07178, 0x84CBFF, 0xE6C36A, 0xB9A6FF,
];
const ENCODINGS: &[(ReceiveEncoding, &str)] = &[
    (ReceiveEncoding::Auto, "自动"),
    (ReceiveEncoding::Utf8, "UTF-8"),
    (ReceiveEncoding::Gb18030, "GB18030 / GBK / GB2312"),
    (ReceiveEncoding::Utf16Le, "UTF-16 LE"),
    (ReceiveEncoding::Utf16Be, "UTF-16 BE"),
    (ReceiveEncoding::Big5, "Big5"),
    (ReceiveEncoding::ShiftJis, "Shift_JIS"),
    (ReceiveEncoding::Windows1252, "Windows-1252"),
];

enum UiMsg {
    Connected {
        session: String,
        path: String,
        config: SerialConfig,
        created: bool,
        host: SerialHost,
        result: Result<Modem, String>,
    },
    Export {
        text: String,
        path: Option<PathBuf>,
    },
}

struct Link {
    host: SerialHost,
    parser: FrameParser,
    path: String,
}

struct PaneUi {
    hex: bool,
    show_ts: bool,
    auto_scroll: bool,
    filters: Filters,
}

struct TabTooltip {
    name: SharedString,
    theme: &'static Palette,
}

impl Render for TabTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(420.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(rgb(self.theme.bg3))
            .text_color(rgb(self.theme.t1))
            .text_size(px(12.))
            .child(self.name.clone())
    }
}

pub struct Studio {
    store: SettingsStore,
    settings: Settings,
    sessions: SessionStore,
    ports: PortTable,
    links: HashMap<String, Link>,
    /// 会话 → 设备记录 id，用于侧边栏设备与标签的双向绑定。
    bindings: HashMap<String, String>,
    /// 侧边栏当前选中的设备。
    sel_device: Option<String>,
    /// 侧边栏是否显示「连接设置」面板（双击设备打开）。
    side_settings: bool,
    /// 左侧卡片栏拖动调宽中：记录按下时的指针 x 与起始宽度。
    side_drag: Option<(f32, f32)>,
    /// 删除已连接设备时的二次确认（设备 id + 首次点击时间）。
    arm_remove: Option<(String, Instant)>,
    order: Vec<String>,
    tab_scroll: ScrollHandle,
    tab_colors: HashMap<String, u32>,
    tab_color_nonce: u32,
    layout: Layout,
    next_pane: u64,
    focused: u64,
    panes: HashMap<u64, PaneUi>,
    sends: HashMap<u64, Entity<EditableTextState>>,
    draft: bool,
    nav_hidden: bool,
    insp_hidden: bool,
    send_hidden: bool,
    themes_open: bool,
    font_open: bool,
    menu: Option<(gpui::Pixels, gpui::Pixels, String)>,
    picker: Option<Picker>,
    port_names: Vec<String>,
    form: SerialConfig,
    device_name: Entity<EditableTextState>,
    search: Entity<EditableTextState>,
    toast: String,
    // 上一次轮询看到的提示内容与出现时间，用于提示 2 秒后自动关闭。
    toast_seen: String,
    toast_at: Instant,
    // 日志文本选区（鼠标拖选日志行，Ctrl+C 复制）。
    log_sel: Option<LogSelection>,
    // 每个窗格日志区的焦点句柄：点击日志行时聚焦，用于接收 Ctrl+C。
    log_focus: HashMap<u64, FocusHandle>,
    // 每行日志正文的排版结果与正文左上角窗口坐标（按 LogLine.id 索引），用于把鼠标坐标换算成字符偏移。
    log_text_layouts: Rc<RefCell<HashMap<u64, LogRowLayout>>>,
    busy: bool,
    frame: Option<Frame>,
    modem: Modem,
    logs: HashMap<u64, ListState>,
    log_sig: HashMap<u64, (usize, String)>,
    last_timer: Instant,
    last_tick: Instant,
    subs: Vec<gpui::Subscription>,
    inbox: std::sync::mpsc::Receiver<UiMsg>,
    inbox_tx: std::sync::mpsc::Sender<UiMsg>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Picker {
    Port,
    Baud,
    Data,
    Stop,
    Parity,
    Flow,
    Encoding,
    Font,
}

/// 日志文本中的位置：某一行日志（按 LogLine.id 标识）正文里的 UTF-8 字节偏移。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TextPoint {
    line_id: u64,
    byte: usize,
}

/// 日志区的文本选区：记录窗格、会话以及起止位置（字符级，可跨行、可只选一行的一部分）。
#[derive(Clone, Debug)]
struct LogSelection {
    pane: u64,
    session: String,
    anchor: TextPoint,
    head: TextPoint,
}

impl LogSelection {
    /// 返回按 (行, 偏移) 排好序的起止点。
    fn ordered(&self) -> (TextPoint, TextPoint) {
        let a = self.anchor;
        let b = self.head;
        if a.line_id < b.line_id || (a.line_id == b.line_id && a.byte <= b.byte) {
            (a, b)
        } else {
            (b, a)
        }
    }
}

/// 把字节偏移夹到文本范围内并对齐到字符边界。
fn clamp_byte(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// 某一行正文自己排版的文本布局：独立于界面元素缓存，任何时刻都能安全地做坐标命中测试。
struct LogRowLayout {
    shaped: gpui::ShapedText,
    /// 正文左上角在窗口坐标中的位置。
    origin: gpui::Point<gpui::Pixels>,
    line_height: gpui::Pixels,
}

fn cache_log_layout<T>(layouts: &mut HashMap<u64, T>, line_id: u64, layout: T) {
    if !layouts.contains_key(&line_id) && layouts.len() >= VISIBLE_LINE_CAP {
        layouts.clear();
    }
    layouts.insert(line_id, layout);
}

impl Studio {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let path = settings_path();
        let store = SettingsStore::load(&path);
        let settings = store.get();
        let load_warning = store.load_warning().unwrap_or_default().to_owned();
        let device_name = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let search = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let send = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let mut sends = HashMap::new();
        sends.insert(1, send.clone());
        let subs = vec![
            cx.subscribe(&device_name, |studio, _, _: &TextChanged, cx| {
                studio.log_sel = None;
                cx.notify();
            }),
            cx.subscribe(&search, |studio, _, _: &TextChanged, cx| {
                studio.log_sel = None;
                cx.notify();
            }),
            cx.subscribe(&send, |studio, _, _: &TextChanged, cx| {
                studio.log_sel = None;
                cx.notify();
            }),
        ];
        let mut panes = HashMap::new();
        panes.insert(1, PaneUi {
            hex: false,
            show_ts: settings.show_ts,
            auto_scroll: settings.auto_scroll,
            filters: settings.filters.clone(),
        });
        let (inbox_tx, inbox) = std::sync::mpsc::channel();
        let port_names = serial_ports();
        // 没有检测到端口时端口选择框保持为空，不再沿用配置里写死的 COM3。
        let mut form = settings.serial.clone();
        if !port_names.iter().any(|port| port == &form.path) {
            form.path.clear();
        }
        let studio = Self {
            form,
            nav_hidden: false,
            insp_hidden: settings.insp_hidden,
            send_hidden: settings.send_hidden,
            font_open: !settings.font_collapsed,
            store,
            settings,
            sessions: SessionStore::new(),
            ports: PortTable::default(),
            links: HashMap::new(),
            bindings: HashMap::new(),
            sel_device: None,
            side_settings: false,
            side_drag: None,
            arm_remove: None,
            order: Vec::new(),
            tab_scroll: ScrollHandle::new(),
            tab_colors: HashMap::new(),
            tab_color_nonce: tab_color_nonce(),
            layout: Layout::pane(1, None),
            next_pane: 2,
            focused: 1,
            panes,
            sends,
            draft: true,
            themes_open: false,
            menu: None,
            picker: None,
            port_names,
            device_name,
            search,
            toast: load_warning,
            toast_seen: String::new(),
            toast_at: Instant::now(),
            log_sel: None,
            log_focus: HashMap::new(),
            log_text_layouts: Rc::new(RefCell::new(HashMap::new())),
            busy: false,
            frame: None,
            modem: Modem { dtr: true, rts: false, dsr: false, cts: false, dcd: false },
            logs: HashMap::new(),
            log_sig: HashMap::new(),
            last_timer: Instant::now(),
            last_tick: Instant::now(),
            subs,
            inbox,
            inbox_tx,
        };
        cx.spawn(async move |studio, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                if studio.update(cx, |studio, cx| {
                    let dirty = studio.poll();
                    let interval = Duration::from_millis(studio.settings.timer_interval_ms.max(200));
                    let send = studio.settings.send_opts.timer && studio.last_timer.elapsed() >= interval;
                    if send {
                        studio.last_timer = Instant::now();
                        studio.send_focused(cx);
                    }
                    if dirty || send {
                        cx.notify();
                    }
                }).is_err() {
                    break;
                }
            }
        }).detach();
        studio
    }

    fn poll(&mut self) -> bool {
        let mut dirty = false;
        // 提示信息：内容变化时重新计时，2 秒后自动关闭。
        if self.toast != self.toast_seen {
            self.toast_seen = self.toast.clone();
            self.toast_at = Instant::now();
        } else if !self.toast.is_empty() && self.toast_at.elapsed() >= Duration::from_secs(2) {
            self.toast.clear();
            self.toast_seen.clear();
            dirty = true;
        }
        while let Ok(message) = self.inbox.try_recv() {
            dirty = true;
            match message {
                UiMsg::Connected { session, path, config, created, host, result } => {
                    self.busy = false;
                    match result {
                        Ok(modem) => {
                            self.modem = modem;
                            self.links.insert(session.clone(), Link { host, parser: FrameParser::new(), path: path.clone() });
                            let device_id = self.bind_device(&session, &config);
                            if self.focused_session().as_deref() == Some(session.as_str()) {
                                self.sel_device = Some(device_id);
                            }
                            self.sync_device_online();
                            self.save();
                            self.toast = format!("已连接 {path}");
                        }
                        Err(error) => {
                            self.ports.disconnect(&session);
                            if created {
                                // 新建的标签连接失败：回滚标签，回到配置表单并显示失败原因。
                                self.close_session(&session);
                                self.draft = true;
                            }
                            self.sync_device_online();
                            self.toast = error;
                        }
                    }
                }
                UiMsg::Export { text, path } => {
                    if let Some(path) = path {
                        match std::fs::write(&path, text) {
                            Ok(()) => self.toast = format!("已导出 {}", path.display()),
                            Err(error) => self.toast = error.to_string(),
                        }
                    }
                }
            }
        }
        let ids: Vec<String> = self.links.keys().cloned().collect();
        for id in ids {
            let Some(link) = self.links.get_mut(&id) else { continue };
            let link_path = link.path.clone();
            let mut data = Vec::new();
            let mut closed = None;
            while let Some(event) = link.host.try_event() {
                match event {
                    Reply::Data { data: chunk } => data.extend(chunk),
                    Reply::Closed { error } => closed = Some(error.unwrap_or_else(|| "串口已关闭".into())),
                    Reply::SettingSignals | Reply::Result { .. } => {}
                }
            }
            if !data.is_empty() {
                dirty = true;
                self.sessions.record_rx_bytes(&id, &data);
                let events = link.parser.push(&data);
                self.apply_parse(&id, events);
            }
            if let Some(error) = closed {
                dirty = true;
                self.auto_disconnect(&id, format!("{link_path} 已断开 · {error}"));
            }
        }
        if self.last_tick.elapsed() >= Duration::from_secs(1) {
            self.last_tick = Instant::now();
            self.sessions.tick();
            dirty = true;
            // 兜底检测：设备被拔出后，即使串口进程还没来得及上报，也自动断开连接。
            if !self.links.is_empty() {
                let live = serial_ports();
                let gone: Vec<String> = self.links
                    .iter()
                    .filter(|(_, link)| is_com_port(&link.path) && !live.contains(&link.path))
                    .map(|(id, _)| id.clone())
                    .collect();
                if !gone.is_empty() {
                    dirty = true;
                    for id in gone {
                        let path = self.links.get(&id).map(|link| link.path.clone()).unwrap_or_default();
                        self.auto_disconnect(&id, format!("{path} 已断开 · 设备已移除"));
                    }
                }
                self.port_names = live;
            }
        }
        dirty
    }

    /// 端口被动断开（设备拔出、串口进程退出或读错误）：移除连接并同步所有连接态。
    fn auto_disconnect(&mut self, session: &str, message: String) {
        let Some(link) = self.links.remove(session) else { return };
        let _ = link.host.close();
        link.host.shutdown();
        self.ports.disconnect(session);
        if self.form.path == link.path {
            self.form.path.clear();
        }
        self.port_names.retain(|port| port != &link.path);
        if self.sessions.name(session).is_some() {
            self.sessions.add_line(session, LogDir::Sys, message.clone(), 0);
        }
        self.sync_device_online();
        self.save();
        self.toast = message;
    }

    fn apply_parse(&mut self, session: &str, events: Vec<ParseEvent>) {
        for event in events {
            match event {
                ParseEvent::Text(chunk) => {
                    self.sessions.push_receive_text(session, &chunk);
                }
                ParseEvent::Frame(frame) => {
                    self.sessions.note_frame(session, frame.crc_ok);
                    self.frame = Some(frame);
                }
            }
        }
    }

    fn save(&mut self) {
        self.store.set(self.settings.clone());
    }

    fn focused_session(&self) -> Option<String> {
        self.layout.session_of(self.focused).flatten()
    }

    /// 重新扫描当前真实的串口；当前选中的端口若已不存在则清空，避免显示不存在的端口。
    fn refresh_ports(&mut self) {
        self.port_names = serial_ports();
        if !self.port_names.iter().any(|port| port == &self.form.path) {
            self.form.path.clear();
        }
    }

    /// 下拉列表可选的端口：真实存在的串口，加上仍被会话占用的端口。
    fn port_options(&self) -> Vec<String> {
        let mut ports = self.port_names.clone();
        for link in self.links.values() {
            if !link.path.is_empty() && !ports.contains(&link.path) {
                ports.push(link.path.clone());
            }
        }
        ports
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.port_names = serial_ports();
        let config = self.form.clone();
        if config.path.is_empty() {
            self.toast = "没有可用的串口端口 · 请插上设备后点左下角「刷新端口」".into();
            cx.notify();
            return;
        }
        if !self.port_options().contains(&config.path) {
            // 端口已不存在：清空选择并直接返回，不创建会话，避免主窗口闪一下连接态。
            self.form.path.clear();
            self.toast = format!("{} 当前不可用 · 没有检测到该串口设备", config.path);
            cx.notify();
            return;
        }
        // 端口已被其他会话占用：不再新建标签/重复连接，直接切到占用它的会话。
        if let Some(owner) = self.ports.owner(&config.path).map(str::to_owned) {
            if self.links.contains_key(&owner) {
                self.focus_session(&owner, cx);
                self.draft = false;
                self.toast = format!("{} 已被其他会话占用，已切换到该会话", config.path);
                cx.notify();
                return;
            }
            // 占位但已不在连接的残留记录，先释放。
            self.ports.disconnect(&owner);
        }
        let typed = self.device_name.read(cx).as_str().trim().to_string();
        // 复用会话优先级：选中设备绑定的会话 > 当前聚焦且未连接的会话 > 新建会话。
        // 已连接的会话（端口占用）在前面已直接切走，这里不能把别的会话重连到新端口上。
        let reuse = self.sel_device
            .clone()
            .and_then(|id| self.bound_session(&id))
            .filter(|session| self.order.contains(session) && !self.links.contains_key(session))
            .or_else(|| {
                if self.draft {
                    None
                } else {
                    self.focused_session().filter(|session| !self.links.contains_key(session))
                }
            });
        let name = if typed.is_empty() {
            self.sel_device
                .as_ref()
                .and_then(|id| self.settings.devices.iter().find(|device| &device.id == id))
                .map(|device| device.name.clone())
                .or_else(|| reuse.as_ref().and_then(|session| self.sessions.name(session)).map(str::to_string))
                .unwrap_or_else(|| config.path.clone())
        } else {
            typed
        };
        let mut created = false;
        let session = if let Some(current) = reuse {
            current
        } else {
            let id = self.sessions.create(name.clone());
            self.order.push(id.clone());
            self.tab_scroll.scroll_to_item(self.order.len() - 1);
            self.assign_tab_color(&id);
            self.layout = self.layout.set_session(self.focused, Some(id.clone()));
            self.nav_hidden = self.settings.nav_hidden;
            created = true;
            id
        };
        if let Err(error) = self.ports.connect(&session, &config.path) {
            if created {
                self.close_session(&session);
            }
            self.toast = error;
            cx.notify();
            return;
        }
        self.draft = false;
        self.sessions.rename(&session, name);
        self.sessions.reset_receive_text(&session, config.receive_encoding);
        self.settings.serial = config.clone();
        self.save();
        self.busy = true;
        let tx = self.inbox_tx.clone();
        let opened = config.clone();
        let session_for_thread = session.clone();
        std::thread::spawn(move || {
            let host = SerialHost::spawn(worker_path(), Duration::from_secs(8), Duration::from_secs(4));
            let result = host.open(opened.clone());
            let _ = tx.send(UiMsg::Connected {
                session: session_for_thread,
                path: opened.path.clone(),
                config: opened,
                created,
                host,
                result,
            });
        });
    }

    fn disconnect_session(&mut self, session: &str) {
        if let Some(link) = self.links.remove(session) {
            let _ = link.host.close();
            link.host.shutdown();
        }
        self.ports.disconnect(session);
        self.sync_device_online();
        self.save();
        self.toast = "已断开".into();
    }

    fn disconnect_focused(&mut self) {
        let Some(session) = self.focused_session() else { return };
        self.disconnect_session(&session);
    }

    fn is_device_online(&self, device_id: &str) -> bool {
        self.bindings.iter().any(|(session, device)| device == device_id && self.links.contains_key(session))
    }

    /// 设备绑定的会话：优先取正在连接的，其次取仍开着标签的。
    fn bound_session(&self, device_id: &str) -> Option<String> {
        let mut fallback = None;
        for (session, device) in &self.bindings {
            if device != device_id {
                continue;
            }
            if self.links.contains_key(session) {
                return Some(session.clone());
            }
            if self.order.contains(session) && fallback.is_none() {
                fallback = Some(session.clone());
            }
        }
        fallback
    }

    fn sync_device_online(&mut self) {
        let online: Vec<String> = self.bindings
            .iter()
            .filter(|(session, _)| self.links.contains_key(session.as_str()))
            .map(|(_, device)| device.clone())
            .collect();
        let mut changed = false;
        for device in &mut self.settings.devices {
            let on = online.contains(&device.id);
            if device.online != on {
                device.online = on;
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    fn new_device_id(&self) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        format!("dev-{:x}", nanos)
    }

    /// 把一份串口配置写入设备栏：优先更新指定设备或同端口设备，没有才新建。
    fn upsert_device(&mut self, config: &SerialConfig, name: &str, prefer_id: Option<&str>) -> String {
        let name = name.trim();
        let name = if name.is_empty() { config.path.clone() } else { name.to_string() };
        let parity = parity_label(&config.parity).to_string();
        let mut index = None;
        if let Some(id) = prefer_id {
            if let Some(pos) = self.settings.devices.iter().position(|device| device.id == id) {
                let record = &self.settings.devices[pos];
                // 端口一致，或这条设备当前没连着（允许改端口），就更新它。
                if record.port == config.path || !self.is_device_online(&record.id) {
                    index = Some(pos);
                }
            }
        }
        if index.is_none() {
            index = self.settings.devices.iter().position(|device| device.port == config.path);
        }
        match index {
            Some(pos) => {
                let record = &mut self.settings.devices[pos];
                record.name = name;
                record.port = config.path.clone();
                record.baud_rate = config.baud_rate;
                record.data_bits = Some(config.data_bits);
                record.stop_bits = Some(config.stop_bits);
                record.flow_control = Some(config.flow_control.clone());
                record.receive_encoding = Some(config.receive_encoding);
                record.dtr = Some(config.dtr);
                record.rts = Some(config.rts);
                record.parity = parity;
                if record.tag.is_empty() {
                    record.tag = "串口".into();
                }
                if record.chip.is_empty() {
                    record.chip = "USB-SERIAL".into();
                }
                record.id.clone()
            }
            None => {
                let id = self.new_device_id();
                self.settings.devices.push(DeviceRecord {
                    id: id.clone(),
                    name,
                    port: config.path.clone(),
                    baud_rate: config.baud_rate,
                    data_bits: Some(config.data_bits),
                    stop_bits: Some(config.stop_bits),
                    flow_control: Some(config.flow_control.clone()),
                    receive_encoding: Some(config.receive_encoding),
                    dtr: Some(config.dtr),
                    rts: Some(config.rts),
                    chip: "USB-SERIAL".into(),
                    tag: "串口".into(),
                    parity,
                    online: false,
                });
                id
            }
        }
    }

    /// 连接成功后把会话绑定到设备栏（没有就新建一条），并同步在线状态。
    fn bind_device(&mut self, session: &str, config: &SerialConfig) -> String {
        let name = self.sessions.name(session).map(str::to_string).unwrap_or_else(|| config.path.clone());
        let prefer = self.sel_device.clone();
        let id = self.upsert_device(config, &name, prefer.as_deref());
        self.bindings.insert(session.to_string(), id.clone());
        id
    }

    /// 「+ 保存到设备栏」：只保存当前表单参数，不连接。
    fn save_device_only(&mut self, cx: &mut Context<Self>) {
        let config = self.form.clone();
        if config.path.is_empty() {
            self.toast = "没有可保存的端口 · 请先选择端口".into();
            cx.notify();
            return;
        }
        let typed = self.device_name.read(cx).as_str().trim().to_string();
        let fallback = self.sel_device
            .as_ref()
            .and_then(|id| self.settings.devices.iter().find(|device| &device.id == id))
            .map(|device| device.name.clone())
            .unwrap_or_else(|| config.path.clone());
        let name = if typed.is_empty() { fallback } else { typed };
        let prefer = self.sel_device.clone();
        let id = self.upsert_device(&config, &name, prefer.as_deref());
        self.sel_device = Some(id);
        self.sync_device_online();
        self.save();
        let name = self.sel_device
            .as_ref()
            .and_then(|id| self.settings.devices.iter().find(|device| &device.id == id))
            .map(|device| device.name.clone())
            .unwrap_or_else(|| name.clone());
        self.toast = format!("已保存「{name}」的配置");
        cx.notify();
    }

    fn fill_form_from_device(&mut self, device: &DeviceRecord, cx: &mut Context<Self>) {
        self.port_names = serial_ports();
        // 设备记录里的端口可能已经拔掉，不存在时端口框留空。
        self.form.path = if self.port_options().contains(&device.port) {
            device.port.clone()
        } else {
            String::new()
        };
        self.form.baud_rate = device.baud_rate;
        self.form.data_bits = device.data_bits.unwrap_or(8);
        self.form.stop_bits = device.stop_bits.unwrap_or(1.0);
        self.form.parity = normalize_parity(&device.parity);
        self.form.flow_control = device.flow_control.clone().unwrap_or_else(|| "none".into());
        self.form.receive_encoding = device.receive_encoding.unwrap_or(ReceiveEncoding::Auto);
        self.form.dtr = device.dtr.unwrap_or(true);
        self.form.rts = device.rts.unwrap_or(false);
        let name = device.name.clone();
        self.device_name.update(cx, |state, cx| state.emplace(&name, cx));
    }

    /// 切到某个会话：把它放到当前窗格里并聚焦（串口信息界面）。
    fn focus_session(&mut self, session: &str, cx: &mut Context<Self>) {
        if let Some(pane) = self.layout.pane_of_session(session) {
            self.focused = pane;
        } else if self.order.iter().any(|id| id == session) {
            let pane = self.focused;
            self.layout = self.layout.set_session(pane, Some(session.to_string()));
        } else {
            return;
        }
        self.draft = false;
        self.log_sel = None;
        self.sel_device = self.bindings.get(session).cloned();
        if let Some(device) = self.sel_device
            .clone()
            .and_then(|id| self.settings.devices.iter().find(|device| device.id == id))
            .cloned()
        {
            self.fill_form_from_device(&device, cx);
        }
    }

    /// 侧边栏设备条目：单击切到串口信息界面（未连接则进入配置表单），双击在侧边栏打开连接设置。
    fn open_device(&mut self, device_id: &str, show_config: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(device) = self.settings.devices.iter().find(|device| device.id == device_id).cloned() else {
            return;
        };
        self.sel_device = Some(device.id.clone());
        self.fill_form_from_device(&device, cx);
        self.picker = None;
        if show_config {
            self.side_settings = true;
            self.nav_hidden = false;
            if let Some(session) = self.bound_session(&device.id).filter(|session| self.links.contains_key(session)) {
                self.focus_session(&session, cx);
                self.sel_device = Some(device.id.clone());
            } else if self.order.is_empty() {
                self.draft = true;
            }
            return;
        }
        self.side_settings = false;
        if let Some(session) = self.bound_session(&device.id).filter(|session| self.links.contains_key(session)) {
            self.focus_session(&session, cx);
            self.sel_device = Some(device.id.clone());
        } else {
            self.draft = true;
        }
    }

    /// 左侧卡片栏当前宽度（限制在上下限之间）。
    fn side_width(&self) -> f32 {
        self.settings.side_width.clamp(SIDE_MIN_WIDTH, SIDE_MAX_WIDTH)
    }

    fn finish_side_drag(&mut self) {
        if self.side_drag.take().is_some() {
            self.settings.side_width = self.side_width();
            self.save();
        }
    }

    /// 侧边栏与主区域之间的拖动条：左右拖动调整左侧卡片栏宽度。
    fn side_resizer(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let active = self.side_drag.is_some();
        let acc = theme.acc;
        div()
            .id("side-resizer")
            .w(px(PANEL_GAP))
            .h_full()
            .flex_none()
            .flex()
            .justify_center()
            .cursor_col_resize()
            .hover(move |style| style.bg(rgba((acc << 8) | 0x22)))
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .rounded(px(1.))
                    .bg(if active { rgb(theme.acc) } else { rgba(0x00000000) }),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(|studio, event: &gpui::MouseDownEvent, _, cx| {
                studio.side_drag = Some((event.position.x.as_f32(), studio.side_width()));
                studio.picker = None;
                studio.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn start_new_session(&mut self, cx: &mut Context<Self>) {
        self.draft = true;
        self.sel_device = None;
        self.picker = None;
        // 直接进入主区域的新建串口会话表单（侧边栏保持设备列表），不再经过“连接设置在左侧边栏”的过渡页。
        self.side_settings = false;
        self.device_name.update(cx, |state, cx| state.emplace("", cx));
    }

    fn remove_device(&mut self, device_id: &str, _cx: &mut Context<Self>) {
        let name = self.settings.devices
            .iter()
            .find(|device| device.id == device_id)
            .map(|device| device.name.clone())
            .unwrap_or_default();
        if self.is_device_online(device_id) {
            let armed = matches!(
                &self.arm_remove,
                Some((id, at)) if id == device_id && at.elapsed() < Duration::from_secs(3)
            );
            if !armed {
                self.arm_remove = Some((device_id.to_string(), Instant::now()));
                self.toast = format!("「{name}」正在连接 · 再点一次 × 确认删除并断开");
                return;
            }
        }
        self.arm_remove = None;
        let sessions: Vec<String> = self.bindings
            .iter()
            .filter(|(_, device)| device.as_str() == device_id)
            .map(|(session, _)| session.clone())
            .collect();
        for session in sessions {
            self.bindings.remove(&session);
            self.close_session(&session);
        }
        self.settings.devices.retain(|device| device.id != device_id);
        if self.sel_device.as_deref() == Some(device_id) {
            self.sel_device = None;
            self.side_settings = false;
        }
        self.save();
        self.toast = format!("已删除会话「{name}」");
    }

    fn send_focused(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.focused_session() else {
            self.toast = "还没有会话".into();
            return;
        };
        let Some(send) = self.sends.get(&self.focused) else { return };
        let text = send.read(cx).as_str().to_string();
        let opts = self.settings.send_opts.clone();
        let bytes = if opts.hex {
            let Some(bytes) = normalize_hex(&text) else {
                self.toast = "HEX 格式不正确".into();
                return;
            };
            bytes
        } else {
            let mut bytes = text.into_bytes();
            if opts.crlf {
                bytes.extend_from_slice(b"\r\n");
            }
            bytes
        };
        if bytes.is_empty() {
            return;
        }
        if opts.echo {
            let shown = String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']).to_string();
            self.sessions.add_line(&session, LogDir::Tx, shown, bytes.len());
        }
        self.sessions.push_tx(&session, bytes.len() as u64);
        let write = self.links.get(&session).map(|link| link.host.write(&bytes));
        if let Some(Err(error)) = write {
            self.toast = error;
        } else if write.is_none() {
            self.toast = "未连接，已记入发送日志".into();
        }
    }

    fn split(&mut self, session: String, direction: SplitDirection, cx: &mut Context<Self>) {
        let new_id = self.next_pane;
        self.next_pane += 1;
        let source = self.layout.pane_of_session(&session).unwrap_or(self.focused);
        self.layout = self.layout.split(source, direction, new_id, &session);
        let base = self.panes.get(&self.focused).cloned_filters();
        self.panes.insert(new_id, base);
        let send = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        self.subs.push(cx.subscribe(&send, |_, _, _: &TextChanged, cx| cx.notify()));
        self.sends.insert(new_id, send);
        self.focused = new_id;
        self.menu = None;
        self.draft = false;
    }

    fn close_pane(&mut self, pane: u64) {
        if self.layout.panes().len() <= 1 {
            return;
        }
        self.layout = self.layout.close_pane(pane).unwrap_or_else(|| Layout::pane(1, None));
        self.panes.remove(&pane);
        self.sends.remove(&pane);
        if self.focused == pane {
            self.focused = self.layout.panes().first().map(|(id, _)| *id).unwrap_or(1);
        }
    }

    fn assign_tab_color(&mut self, id: &str) {
        if self.tab_colors.contains_key(id) {
            return;
        }
        let color = self.pick_tab_color();
        self.tab_colors.insert(id.to_string(), color);
    }

    fn pick_tab_color(&mut self) -> u32 {
        let used: Vec<u32> = self.tab_colors.values().copied().collect();
        let count = TAB_COLORS.len();
        let start = (self.tab_color_nonce as usize) % count;
        self.tab_color_nonce = self.tab_color_nonce.wrapping_mul(1664525).wrapping_add(1013904223);
        if self.tab_color_nonce == 0 {
            self.tab_color_nonce = 1;
        }
        for step in 0..count {
            let color = TAB_COLORS[(start + step) % count];
            if !used.contains(&color) {
                return color;
            }
        }
        let offset = self.tab_color_nonce % 360;
        for step in 0..360u32 {
            let color = hue_color(offset.wrapping_add(step.wrapping_mul(24)) % 360);
            if !used.contains(&color) {
                return color;
            }
        }
        TAB_COLORS[start]
    }

    fn close_session(&mut self, session: &str) {
        if let Some(link) = self.links.remove(session) {
            link.host.shutdown();
        }
        self.ports.disconnect(session);
        self.bindings.remove(session);
        self.sessions.remove(session);
        self.order.retain(|id| id != session);
        self.tab_colors.remove(session);
        let panes: Vec<u64> = self.layout.panes().into_iter().filter(|(_, id)| id.as_deref() == Some(session)).map(|(pane, _)| pane).collect();
        for pane in panes {
            self.layout = self.layout.set_session(pane, None);
        }
        // 当前窗格空出来后，挂到剩下的第一个会话上，避免主区域空白。
        if self.layout.session_of(self.focused).flatten().is_none() {
            if let Some(next) = self.order.first().cloned() {
                self.layout = self.layout.set_session(self.focused, Some(next));
            }
        }
        self.sync_device_online();
        self.save();
        if self.order.is_empty() {
            self.draft = true;
        }
    }
}

trait FiltersCopy {
    fn cloned_filters(&self) -> PaneUi;
}

impl FiltersCopy for Option<&PaneUi> {
    fn cloned_filters(&self) -> PaneUi {
        match self {
            Some(pane) => PaneUi {
                hex: pane.hex,
                show_ts: pane.show_ts,
                auto_scroll: pane.auto_scroll,
                filters: pane.filters.clone(),
            },
            None => PaneUi {
                hex: false,
                show_ts: true,
                auto_scroll: true,
                filters: Filters { rx: true, tx: true, sys: true },
            },
        }
    }
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::theme(&self.settings.theme);
        let multi = self.layout.panes().len() > 1;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme.bg0))
            .text_color(rgb(theme.t1))
            .font_family("Microsoft YaHei")
            .text_size(px(13.))
            .line_height(px(20.))
            .id(1001).on_mouse_down(MouseButton::Left, cx.listener(|studio, _, _, cx| {
                studio.menu = None;
                studio.picker = None;
                studio.log_sel = None;
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|studio, event: &gpui::MouseMoveEvent, _, cx| {
                let Some((start_x, start_w)) = studio.side_drag else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    studio.finish_side_drag();
                    cx.notify();
                    return;
                }
                let width = (start_w + (event.position.x.as_f32() - start_x))
                    .clamp(SIDE_MIN_WIDTH, SIDE_MAX_WIDTH);
                if (width - studio.settings.side_width).abs() > 0.25 {
                    studio.settings.side_width = width;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|studio, _, _, cx| {
                if studio.side_drag.is_some() {
                    studio.finish_side_drag();
                    cx.notify();
                }
            }))
            .child(self.titlebar(theme, window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .px(px(FRAME_PAD_X))
                    .pt(px(FRAME_PAD_TOP))
                    .pb(px(FRAME_PAD_BOTTOM))
                    .min_h(px(0.))
                    .when(!self.nav_hidden, |row| {
                        row.child(self.sidebar(theme, cx))
                            .child(self.side_resizer(theme, cx))
                    })
                    .child(self.main_column(theme, multi, window, cx))
                    .when(!self.insp_hidden, |row| {
                        row.child(self.inspector(theme, cx).ml(px(PANEL_GAP)))
                    }),
            )
            .children(self.menu.as_ref().map(|(x, y, session)| self.context_menu(theme, *x, *y, session.clone(), cx)))
    }
}

impl Studio {
    fn titlebar(&self, theme: &'static Palette, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut bar = div()
            .h(px(42.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(FRAME_PAD_X + 8.))
            .pr(px(FRAME_PAD_X))
            .bg(rgb(theme.bg1))
            .id("titlebar");
        let linked = studio_connected(self);
        let wave = if linked { theme.ok } else { theme.err };
        bar = bar.child(
            title_button("nav-toggle")
                .bg(rgba((wave << 8) | 0x33))
                .hover(|style| style.bg(rgba((wave << 8) | 0x55)))
                .child(pulse_icon(rgb(wave)))
                .on_click(cx.listener(|studio, _, _, cx| {
                    studio.nav_hidden = !studio.nav_hidden;
                    studio.settings.nav_hidden = studio.nav_hidden;
                    studio.save();
                    cx.notify();
                })),
        );
        let drag = div()
            .id("title-drag")
            .flex()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .gap(px(8.))
            .h_full()
            .when(!self.order.is_empty(), |drag| drag.child(self.session_tabs(theme, cx)))
            .child(
                div()
                    .id("tab-add")
                    .size(px(TITLE_CONTROL_SIZE))
                    .flex_none()
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgba(theme.line))
                    .hover(|style| style.bg(rgb(theme.bg3)))
                    .child(plus_icon(rgb(theme.t1)))
                    .on_mouse_down(MouseButton::Left, cx.listener(|studio, _, _, cx| {
                        studio.start_new_session(cx);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .when(!self.draft, |drag| drag.child(self.filter_tags(theme, cx)))
            // 只有标签右侧的空白区域注册为窗口拖动区。若把 Drag 挂到包住标签的容器上，
            // 命中路径里会带上 Drag hitbox，Windows 会把标签点击当成标题栏拖动直接吞掉。
            .child(
                div()
                    .id("title-drag-space")
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            );
        bar = bar.child(drag);
        // 右侧面板开关与窗口控制按钮：无边框，间距收紧为 4px。
        let mut controls = div().flex().items_center().gap(px(4.));
        controls = controls.child(self.tool_button("insp-toggle", theme, ToolIcon::PanelRight, !self.insp_hidden, cx.listener(|studio, _, _, cx| {
            studio.insp_hidden = !studio.insp_hidden;
            studio.settings.insp_hidden = studio.insp_hidden;
            studio.save();
            cx.notify();
        })));
        controls = controls.child(self.tool_button("send-toggle", theme, ToolIcon::PanelBottom, !self.send_hidden, cx.listener(|studio, _, _, cx| {
            studio.send_hidden = !studio.send_hidden;
            studio.settings.send_hidden = studio.send_hidden;
            studio.save();
            cx.notify();
        })));
        let maximize = if window.is_maximized() { WindowGlyph::Restore } else { WindowGlyph::Maximize };
        controls = controls.child(self.win_button("win-min", theme, WindowGlyph::Minimize, WindowControlArea::Min, cx.listener(|_, _, window, _| window.minimize_window())));
        controls = controls.child(self.win_button("win-max", theme, maximize, WindowControlArea::Max, cx.listener(|_, _, window, _| window.zoom_window())));
        controls = controls.child(self.win_button("win-close", theme, WindowGlyph::Close, WindowControlArea::Close, cx.listener(|_, _, window, _| window.remove_window())));
        bar = bar.child(controls);
        bar
    }

    fn session_tabs(&self, theme: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("session-tabs")
            .flex()
            .flex_initial()
            .min_w(px(0.))
            .gap(px(4.))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .children(self.order.iter().map(|id| self.session_tab(id, theme, cx)))
    }

    fn session_tab(&self, id: &str, theme: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let name = SharedString::from(self.sessions.name(id).unwrap_or("会话").to_string());
        let port_name = name.strip_prefix("COM").is_some_and(|n| n.parse::<u32>().is_ok());
        let tooltip_name = name.clone();
        let session = id.to_owned();
        let session_menu = id.to_owned();
        let session_close = id.to_owned();
        let connected = self.links.contains_key(id);
        let fill = self.tab_colors.get(id).copied().unwrap_or(0x3B8CFF);
        div()
            .id(SharedString::from(format!("tab-{id}")))
            .flex()
            .min_w(px(54.))
            .max_w(px(200.))
            .items_center()
            .h(px(TITLE_CONTROL_SIZE))
            .rounded(px(7.))
            .bg(rgba((fill << 8) | 0x33))
            .cursor_pointer()
            .tooltip(move |_, cx| cx.new(|_| TabTooltip { name: tooltip_name.clone(), theme }).into())
            .child(
                div()
                    .w(px(20.))
                    .min_w(px(12.))
                    .flex_shrink(TAB_ICON_SHRINK)
                    .flex()
                    .justify_center()
                    .child(div().size(px(6.)).rounded_full().bg(rgb(if connected { theme.ok } else { theme.t3 }))),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .when(port_name, |label| label.text_ellipsis_start())
                    .text_size(px(12.))
                    .line_height(px(12.))
                    .child(name),
            )
            .child(
                div()
                    .id(SharedString::from(format!("tab-x-{id}")))
                    .w(px(22.))
                    .min_w(px(14.))
                    .flex_shrink(TAB_ICON_SHRINK)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .line_height(px(12.))
                    .child("×")
                    .on_mouse_down(MouseButton::Left, cx.listener(move |studio, _, _, cx| {
                        studio.close_session(&session_close);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(move |studio, _, _, cx| {
                studio.focus_session(&session, cx);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |studio, event: &gpui::MouseDownEvent, _, cx| {
                studio.menu = Some((event.position.x, event.position.y, session_menu.clone()));
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn win_button(&self, id: &'static str, theme: &Palette, glyph: WindowGlyph, area: WindowControlArea, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        title_button(id)
            .window_control_area(area)
            .text_color(rgb(theme.t1))
            .hover(|style| {
                if area == WindowControlArea::Close {
                    style.bg(rgb(0xc42b1c)).text_color(rgb(0xffffff))
                } else {
                    style.bg(rgb(theme.bg3))
                }
            })
            .child(window_glyph(glyph))
            .on_click(handler)
    }

    fn tool_button(&self, id: &'static str, theme: &Palette, icon: ToolIcon, on: bool, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        let color = if on { theme.t1 } else { theme.t2 };
        title_button(id)
            .bg(rgb(if on { theme.bg3 } else { theme.bg1 }))
            .hover(|style| style.bg(rgb(theme.bg3)))
            .child(tool_icon(icon, color))
            .on_click(handler)
    }

    fn sidebar(&mut self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let query = self.search.read(cx).as_str().to_lowercase();
        let count = self.settings.devices.len();
        let mut side = side_panel(theme, self.side_width());
        // 窄栏只保留一个插头按钮（原顶部脉冲方块与下方插头重复，按截图要求合并为插头按钮）。
        side = side.child(
            div()
                .w(px(46.))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .pt(px(4.))
                .pb(px(8.))
                .border_r_1()
                .border_color(rgba(theme.line))
                .child(
                    div()
                        .id("rail-devices")
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(if self.side_settings { rgb(theme.bg3) } else { rgba((theme.ok << 8) | 0x2e) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme.bg3)))
                        .child(plug_icon(rgb(if self.side_settings { theme.t2 } else { theme.ok })))
                        .on_click(cx.listener(|studio, _, _, cx| {
                            studio.side_settings = false;
                            studio.picker = None;
                            cx.notify();
                        })),
                ),
        );
        if self.side_settings {
            return side.child(self.sidebar_settings(theme, cx));
        }
        let mut body = div().flex_1().flex().flex_col().min_w(px(0.));
        body = body.child(
            div().px(px(12.)).pt(px(4.)).flex().items_center().gap(px(8.))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("设备"))
                .child(div().px(px(6.)).rounded(px(8.)).bg(rgb(theme.bg3)).text_size(px(11.)).line_height(px(16.)).text_color(rgb(theme.t2)).child(count.to_string()))
                .child(div().flex_1())
                .child(
                    div()
                        .id("side-add")
                        .size(px(TITLE_CONTROL_SIZE))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .border_1()
                        .border_color(rgba(theme.line))
                        .hover(|style| style.bg(rgb(theme.bg3)))
                        .child(plus_icon(rgb(theme.t1)))
                        .on_click(cx.listener(|studio, _, _, cx| {
                            studio.start_new_session(cx);
                            cx.notify();
                        })),
                ),
        );
        body = body.child(
            div().px(px(12.)).pt(px(10.)).child(
                div()
                    .relative()
                    .w_full()
                    .h(px(34.))
                    .child(
                        text_input("search")
                            .state(self.search.downgrade())
                            .placeholder("筛选设备或端口")
                            .placeholder_color(rgb(theme.t3))
                            .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                            .w_full()
                            .h(px(34.))
                            .pl(px(30.))
                            .pr(px(10.))
                            .rounded(px(8.))
                            .bg(rgb(theme.bg0))
                            .border_1()
                            .border_color(rgba(theme.line))
                            .font_family("Microsoft YaHei")
                            .text_size(px(13.))
                            .line_height(px(16.))
                            .py(px(7.))
                            .whitespace(gpui::WhiteSpace::Nowrap)
                            .overflow_hidden(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(10.))
                            .top(px(0.))
                            .h(px(34.))
                            .flex()
                            .items_center()
                            .child(system_icon("\u{e721}", 12.).text_color(rgb(theme.t3))),
                    ),
            ),
        );
        body = body.child(
            div().px(px(12.)).pt(px(12.)).flex().justify_between()
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("已保存会话"))
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(format!("{count} 个会话"))),
        );
        let mut list = div()
            .id("saved-sessions")
            .flex_1()
            .min_h(px(0.))
            .mb(px(8.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(8.))
            .py(px(6.))
            .gap(px(4.));
        let mut shown = 0;
        for device in self.settings.devices.clone() {
            if !query.is_empty() && !device.name.to_lowercase().contains(&query) && !device.port.to_lowercase().contains(&query) {
                continue;
            }
            shown += 1;
            let online = self.is_device_online(&device.id);
            let selected = self.sel_device.as_deref() == Some(device.id.as_str());
            let armed = matches!(&self.arm_remove, Some((id, at)) if id == &device.id && at.elapsed() < Duration::from_secs(3));
            let click_id = device.id.clone();
            let remove_id = device.id.clone();
            let sub = format!("{} · {} {}", device.port, device.baud_rate, framing_label(&device));
            let tag = device.tag.clone();
            list = list.child(
                div()
                    .id(SharedString::from(device.id.clone()))
                    .flex_none()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(rgb(theme.bg3)))
                    .hover(|style| style.bg(rgb(theme.bg2)))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(if online { theme.ok } else { theme.t3 })))
                    .child(
                        div().flex_1().min_w(px(0.)).flex().flex_col()
                            .child(div().truncate().child(device.name.clone()))
                            .child(div().truncate().text_size(px(11.)).line_height(px(17.)).text_color(rgb(theme.t3)).child(sub)),
                    )
                    .when(!tag.is_empty(), |row| row.child(div().flex_none().text_size(px(10.)).text_color(rgb(theme.t3)).child(tag)))
                    .on_click(cx.listener(move |studio, event: &gpui::ClickEvent, _, cx| {
                        if event.click_count() >= 2 {
                            studio.open_device(&click_id, true, cx);
                        } else {
                            studio.open_device(&click_id, false, cx);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id(SharedString::from(format!("drop-{remove_id}")))
                            .px(px(4.))
                            .text_size(px(if armed { 11. } else { 13. }))
                            .text_color(rgb(if armed { theme.err } else { theme.t3 }))
                            .child(if armed { "确认" } else { "×" })
                            .on_mouse_down(MouseButton::Left, cx.listener(move |studio, _, _, cx| {
                                studio.remove_device(&remove_id, cx);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            );
        }
        if shown == 0 {
            let empty = if self.settings.devices.is_empty() {
                "暂无保存的会话。在主窗口选好串口参数并连接成功后，会话会自动保存到这里。"
            } else {
                "没有匹配的设备"
            };
            list = list.child(
                div()
                    .mx(px(4.))
                    .mt(px(4.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgba(theme.line2))
                    .border_dashed()
                    .text_size(px(12.))
                    .line_height(px(20.))
                    .text_color(rgb(theme.t3))
                    .child(empty),
            );
        }
        body = body.child(list);
        body = body.child(div().mx(px(12.)).h(px(1.)).bg(rgba(theme.line)));
        body = body.child(
            div().px(px(12.)).pt(px(8.)).flex().justify_between()
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("快捷指令"))
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("点击填入")),
        );
        let mut commands = div().px(px(8.)).py(px(4.)).flex().flex_col();
        for command in self.settings.quick_commands.clone() {
            let cmd = command.cmd.clone();
            commands = commands.child(
                div()
                    .id(SharedString::from(format!("quick-{}", command.id)))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme.bg2)))
                    .child(system_icon("\u{e945}", 12.).text_color(rgb(theme.t3)))
                    .child(div().min_w(px(0.)).truncate().text_size(px(12.)).child(command.cmd.clone()))
                    .on_click(cx.listener(move |studio, _, _, cx| {
                        studio.fill_send(&cmd, cx);
                        cx.notify();
                    })),
            );
        }
        body = body.child(commands);
        body = body.child(
            div().h(px(1.)).bg(rgba(theme.line)),
        );
        body = body.child(
            div().h(px(44.)).px(px(8.)).flex().items_center().gap(px(4.))
                .child(
                    div()
                        .id("refresh-ports")
                        .flex_1()
                        .h(px(32.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(rgb(theme.t2))
                        .hover(|style| style.bg(rgb(theme.bg3)).text_color(rgb(theme.t1)))
                        .child(system_icon("\u{e72c}", 12.))
                        .child("刷新端口")
                        .on_click(cx.listener(|studio, _, _, cx| {
                            studio.refresh_ports();
                            studio.toast = format!("找到 {} 个端口", studio.port_names.len());
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("new-session")
                        .flex_1()
                        .h(px(32.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(rgb(theme.t1))
                        .hover(|style| style.bg(rgb(theme.bg3)))
                        .child("+")
                        .child("新建会话")
                        .on_click(cx.listener(|studio, _, _, cx| {
                            studio.start_new_session(cx);
                            cx.notify();
                        })),
                ),
        );
        side.child(body)
    }

    fn is_side_connected(&self) -> bool {
        match &self.sel_device {
            Some(id) => self.is_device_online(id),
            None => studio_connected(self),
        }
    }

    fn side_target_session(&self) -> Option<String> {
        match &self.sel_device {
            Some(id) => self.bound_session(id).filter(|session| self.links.contains_key(session)),
            None => self.focused_session().filter(|session| self.links.contains_key(session)),
        }
    }

    /// 侧边栏「连接设置」面板：双击设备条目打开。
    fn sidebar_settings(&mut self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let port_tag = if self.form.path.is_empty() {
            "未选择端口".to_string()
        } else {
            self.form.path.clone()
        };
        let connected = self.is_side_connected();
        let mut body = div().flex_1().flex().flex_col().min_w(px(0.));
        body = body.child(
            // 标题与下方表单左对齐（同为 12px 左边距）；返回设备由左侧插头按钮完成。
            div().pl(px(12.)).pr(px(12.)).pt(px(8.)).pb(px(6.)).flex().items_center().gap(px(6.))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("连接设置"))
                .child(div().flex_1())
                .child(
                    div()
                        .px(px(6.))
                        .rounded(px(8.))
                        .bg(rgb(theme.bg3))
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(rgb(theme.t2))
                        .child(port_tag),
                ),
        );
        let mut form = div()
            .id("side-settings-form")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .px(px(12.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(9.));
        form = form.child(self.labeled(
            theme,
            "名称",
            text_input("device-name")
                .state(self.device_name.downgrade())
                .placeholder("给这个设备起个名字，留空则用端口名")
                .placeholder_color(rgb(theme.t3))
                .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                .w_full()
                .h(px(34.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .bg(rgb(theme.bg0))
                .border_1()
                .border_color(rgba(theme.line))
                .font_family("Microsoft YaHei")
                .text_size(px(13.))
                .line_height(px(16.))
                .whitespace(gpui::WhiteSpace::Nowrap)
                .overflow_hidden(),
        ));
        form = form.child(self.choice(theme, "端口", &self.form.path, Picker::Port, cx));
        form = form.child(self.choice(theme, "波特率", &self.form.baud_rate.to_string(), Picker::Baud, cx));
        form = form.child(
            div().flex().gap(px(8.))
                .child(div().flex_1().child(self.choice(theme, "数据位", &self.form.data_bits.to_string(), Picker::Data, cx)))
                .child(div().flex_1().child(self.choice(theme, "停止位", &stop_label(self.form.stop_bits), Picker::Stop, cx))),
        );
        form = form.child(
            div().flex().gap(px(8.))
                .child(div().flex_1().child(self.choice(theme, "校验位", parity_label(&self.form.parity), Picker::Parity, cx)))
                .child(div().flex_1().child(self.choice(theme, "流控", flow_label(&self.form.flow_control), Picker::Flow, cx))),
        );
        form = form.child(self.choice(theme, "接收编码", encoding_label(self.form.receive_encoding), Picker::Encoding, cx));
        form = form.child(self.labeled(theme, "信号线", self.signal_row(theme, cx)));
        let connect_label = if self.busy { "正在连接…" } else if connected { "断开连接" } else { "连接端口" };
        form = form.child(
            div()
                .id("side-connect")
                .h(px(36.))
                .rounded(px(8.))
                .bg(rgb(if self.busy { theme.bg3 } else { theme.acc }))
                .text_color(rgb(if self.busy { theme.t2 } else { accent_text(theme) }))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(connect_label)
                .on_click(cx.listener(|studio, _, _, cx| {
                    if studio.busy {
                        return;
                    }
                    if studio.is_side_connected() {
                        if let Some(session) = studio.side_target_session() {
                            studio.disconnect_session(&session);
                        }
                    } else {
                        studio.connect(cx);
                    }
                    cx.notify();
                })),
        );
        form = form.child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("修改参数后需重新连接生效"));
        form = form.child(
            div()
                .id("side-save-device")
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(rgb(theme.t2))
                .child("+ 保存到设备栏")
                .on_click(cx.listener(|studio, _, _, cx| {
                    studio.save_device_only(cx);
                })),
        );
        body.child(form)
    }

    fn fill_send(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(send) = self.sends.get(&self.focused).cloned() else {
            self.toast = "还没有发送框".into();
            return;
        };
        let text = text.to_string();
        send.update(cx, |state, cx| state.emplace(&text, cx));
        self.toast = "已填入发送框".into();
    }

    fn theme_cards(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let mut list = div().flex().flex_col().gap(px(6.));
        for item in theme::THEMES {
            let id = item.id;
            let on = self.settings.theme == id;
            list = list.child(
                div()
                    .id(SharedString::from(format!("theme-{id}")))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(rgb(if on { theme.bg3 } else { theme.bg2 }))
                    .border_1()
                    .border_color(rgba(if on { theme.acc } else { theme.line }))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div().flex().gap(px(2.))
                            .child(div().size(px(14.)).rounded(px(3.)).bg(rgb(item.bg0)))
                            .child(div().size(px(14.)).rounded(px(3.)).bg(rgb(item.acc)))
                            .child(div().size(px(14.)).rounded(px(3.)).bg(rgb(item.rx))),
                    )
                    .child(
                        div().flex().flex_col()
                            .child(item.name)
                            .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(item.sub)),
                    )
                    .on_click(cx.listener(move |studio, _, _, cx| {
                        studio.settings.theme = id.into();
                        studio.save();
                        cx.notify();
                    })),
            );
        }
        list
    }

    fn main_column(&mut self, theme: &Palette, multi: bool, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let mut column = div().flex_1().flex().flex_col().min_w(px(0.)).min_h(px(0.)).gap(px(PANEL_GAP));
        if self.draft {
            if self.side_settings {
                column = column.child(self.settings_away(theme, cx));
            } else {
                column = column.child(self.empty_state(theme, cx));
            }
        } else if multi {
            column = column.child(self.render_node(&self.layout.clone(), theme, window, cx).flex_1());
        } else {
            // 单窗格：菜单标签已移到标题栏与会话标签并排，打印框只保留日志，操作按钮放在卡片右下角。
            let card = div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .bg(rgb(theme.bg1))
                .border_1()
                .border_color(rgba(theme.line))
                .rounded(px(10.))
                .overflow_hidden()
                .child(self.log_or_hex(theme, self.focused, cx).flex_1())
                .child(self.card_actions(theme, cx));
            column = column.child(card);
            if !self.send_hidden {
                column = column.child(self.sendbar(theme, self.focused, cx));
            }
        }
        // 主区域外层容器：状态提示悬浮在主区域右下角（不覆盖右侧检查器）。
        let mut wrap = div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .relative()
            .flex()
            .flex_col()
            .child(column);
        if !self.toast.is_empty() {
            wrap = wrap.child(deferred(
                self.toast_bar(theme, cx)
                    .absolute()
                    .bottom(px(12.))
                    .right(px(12.)),
            ));
        }
        wrap
    }

    fn settings_away(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .max_w(px(380.))
                    .p(px(20.))
                    .rounded(px(12.))
                    .bg(rgb(theme.bg1))
                    .border_1()
                    .border_color(rgba(theme.line))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::SEMIBOLD).child("连接设置在左侧边栏"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(20.))
                            .text_color(rgb(theme.t3))
                            .child("选好端口和串口参数后点击「连接端口」，连接成功后该会话会保存到「设备」栏。"),
                    )
                    .child(
                        div()
                            .id("away-new")
                            .h(px(32.))
                            .mt(px(4.))
                            .rounded(px(8.))
                            .bg(rgb(theme.bg3))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(rgb(theme.t1))
                            .child("新建串口会话")
                            .on_click(cx.listener(|studio, _, _, cx| {
                                studio.side_settings = false;
                                studio.sel_device = None;
                                studio.draft = true;
                                studio.picker = None;
                                studio.device_name.update(cx, |state, cx| state.emplace("", cx));
                                cx.notify();
                            })),
                    ),
            )
    }

    fn empty_state(&mut self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("session-setup")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .my_auto()
                    .w_full()
                    .max_w(px(420.))
                    .flex_none()
                    .p(px(20.))
                    .rounded(px(12.))
                    .bg(rgb(theme.bg1))
                    .border_1()
                    .border_color(rgba(theme.line))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).child(if self.sel_device.is_some() { "串口会话配置" } else { "新建串口会话" }))
                    .child(div().text_size(px(12.)).text_color(rgb(theme.t2)).child("确认串口参数后，点击「连接端口」。"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(20.))
                            .text_color(rgb(theme.t3))
                            .child(if self.port_names.is_empty() {
                                "电脑上现在没有任何串口设备在线。请插上开发板或 USB 转串口，然后点左下角「刷新端口」。".to_string()
                            } else {
                                format!("已检测到 {} 个串口设备，选择端口后点击「连接端口」。", self.port_names.len())
                            }),
                    )
                    .child(
                        div()
                            .id("select-port")
                            .h(px(32.))
                            .rounded(px(8.))
                            .bg(rgb(theme.bg3))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(rgb(theme.t2))
                            .child("SELECT PORT")
                            .on_click(cx.listener(|studio, _, _, cx| {
                                studio.refresh_ports();
                                studio.picker = Some(Picker::Port);
                                cx.notify();
                            })),
                    )
                    .child(self.labeled(
                        theme,
                        "名称",
                        text_input("device-name")
                            .state(self.device_name.downgrade())
                            .placeholder("给这个设备起个名字，留空则用端口名")
                            .placeholder_color(rgb(theme.t3))
                            .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                            .w_full()
                            .h(px(36.))
                            .px(px(10.))
                            .py(px(9.))
                            .rounded(px(6.))
                            .bg(rgb(theme.bg0))
                            .border_1()
                            .border_color(rgba(theme.line))
                            .font_family("Microsoft YaHei")
                            .text_size(px(13.))
                            .line_height(px(16.))
                            .whitespace(gpui::WhiteSpace::Nowrap)
                            .overflow_hidden(),
                    ))
                    .child(self.choice(theme, "端口", &self.form.path, Picker::Port, cx))
                    .child(self.choice(theme, "波特率", &self.form.baud_rate.to_string(), Picker::Baud, cx))
                    .child(
                        div().flex().gap(px(8.))
                            .child(div().flex_1().child(self.choice(theme, "数据位", &self.form.data_bits.to_string(), Picker::Data, cx)))
                            .child(div().flex_1().child(self.choice(theme, "停止位", &stop_label(self.form.stop_bits), Picker::Stop, cx))),
                    )
                    .child(
                        div().flex().gap(px(8.))
                            .child(div().flex_1().child(self.choice(theme, "校验位", parity_label(&self.form.parity), Picker::Parity, cx)))
                            .child(div().flex_1().child(self.choice(theme, "流控", flow_label(&self.form.flow_control), Picker::Flow, cx))),
                    )
                    .child(self.choice(theme, "接收编码", encoding_label(self.form.receive_encoding), Picker::Encoding, cx))
                    .child(self.signal_row(theme, cx))
                    .child(
                        div()
                            .id("connect")
                            .h(px(40.))
                            .rounded(px(8.))
                            .bg(rgb(theme.acc))
                            .text_color(rgb(accent_text(theme)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(if self.busy { "正在连接…" } else { "连接端口" })
                            .on_click(cx.listener(|studio, _, _, cx| {
                                if !studio.busy {
                                    studio.connect(cx);
                                }
                            })),
                    )
                    .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("修改参数后需要重新连接才生效"))
                    .child(
                        div()
                            .id("save-device")
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(rgb(theme.t2))
                            .child("+ 保存到设备栏")
                            .on_click(cx.listener(|studio, _, _, cx| {
                                studio.save_device_only(cx);
                            })),
                    ),
            )
    }

    fn choice(&self, theme: &Palette, label: &'static str, value: &str, picker: Picker, cx: &mut Context<Self>) -> gpui::Div {
        let open = self.picker == Some(picker);
        let mut field = div().flex().flex_col().gap(px(4.));
        field = field.child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(label));
        let mut anchor = div().relative().w_full().child(
            div()
                .h(px(32.))
                .px(px(10.))
                .rounded(px(6.))
                .bg(rgb(theme.bg2))
                .border_1()
                .border_color(rgba(theme.line2))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .child(div().min_w(px(0.)).truncate().child(value.to_string()))
                .child(chevron_down(rgb(theme.t2)))
                .id(label)
                .on_click(cx.listener(move |studio, _, _, cx| {
                    if picker == Picker::Port {
                        studio.refresh_ports();
                    }
                    studio.picker = if studio.picker == Some(picker) { None } else { Some(picker) };
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
        if open {
            anchor = anchor.child(deferred(
                self.picker_list(theme, picker, cx)
                    .absolute()
                    .top(px(34.))
                    .left(px(0.))
                    .right(px(0.))
                    .shadow(vec![gpui::BoxShadow::new(px(0.), px(8.), rgba(0x00000080)).blur_radius(px(24.))]),
            ));
        }
        field.child(anchor)
    }

    fn picker_list(&self, theme: &Palette, picker: Picker, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut list = div()
            .flex()
            .flex_col()
            .bg(rgb(theme.bg2))
            .rounded(px(6.))
            .border_1()
            .border_color(rgba(theme.line2))
            .max_h(px(160.))
            .id(SharedString::from(format!("picker-{}", picker_key(picker))))
            .overflow_y_scroll();
        match picker {
            Picker::Port => {
                let ports = self.port_options();
                if ports.is_empty() {
                    list = list.child(
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .text_color(rgb(theme.t3))
                            .child("没有检测到串口设备"),
                    );
                }
                for port in ports {
                    let value = port.clone();
                    let label = if self.ports.owner(&port).is_some() {
                        format!("{port} · 已连接")
                    } else {
                        port
                    };
                    list = list.child(self.option(theme, picker, label, cx.listener(move |studio, _, _, cx| {
                        studio.form.path = value.clone();
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Baud => {
                for baud in BAUDS {
                    let value = *baud;
                    list = list.child(self.option(theme, picker, baud.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.baud_rate = value;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Encoding => {
                for (encoding, label) in ENCODINGS {
                    let value = *encoding;
                    list = list.child(self.option(theme, picker, (*label).to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.receive_encoding = value;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Data => {
                for bits in [8u8, 7, 6, 5] {
                    list = list.child(self.option(theme, picker, bits.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.data_bits = bits;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Stop => {
                for (label, value) in [("1", 1.0f32), ("1.5", 1.5), ("2", 2.0)] {
                    list = list.child(self.option(theme, picker, label.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.stop_bits = value;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Parity => {
                for (label, value) in [("None", "none"), ("Odd", "odd"), ("Even", "even"), ("Mark", "mark"), ("Space", "space")] {
                    let value = value.to_string();
                    list = list.child(self.option(theme, picker, label.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.parity = value.clone();
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Flow => {
                for (label, value) in [("None", "none"), ("RTS/CTS", "rtscts"), ("XON/XOFF", "xonxoff")] {
                    let value = value.to_string();
                    list = list.child(self.option(theme, picker, label.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.flow_control = value.clone();
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Font => {
                for (id, name) in theme::FONTS {
                    let key = (*id).to_string();
                    list = list.child(
                        div()
                            .id(SharedString::from(format!("font-opt-{id}")))
                            .px(px(8.))
                            .py(px(6.))
                            .cursor_pointer()
                            .font_family(*name)
                            .hover(|style| style.bg(rgb(theme.bg3)))
                            .child(*name)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |studio, _, _, cx| {
                                studio.settings.font = key.clone();
                                studio.save();
                                studio.picker = None;
                                cx.notify();
                            })),
                    );
                }
            }
        }
        list
    }

    fn option(&self, theme: &Palette, picker: Picker, label: String, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .px(px(8.))
            .py(px(6.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme.bg3)).text_color(rgb(theme.t1)))
            .child(label.clone())
            .id(SharedString::from(format!("opt-{}-{label}", picker_key(picker))))
            // 阻止冒泡到根节点：根节点的 mouse_down 会关闭 picker，导致选项点不中。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(handler)
    }

    fn signal_row(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .gap(px(8.))
            .child(self.toggle(theme, "DTR", self.form.dtr, cx.listener(|studio, _, _, cx| {
                studio.form.dtr = !studio.form.dtr;
                studio.push_signals(cx);
            })))
            .child(self.toggle(theme, "RTS", self.form.rts, cx.listener(|studio, _, _, cx| {
                studio.form.rts = !studio.form.rts;
                studio.push_signals(cx);
            })))
    }

    fn push_signals(&mut self, _cx: &mut Context<Self>) {
        let dtr = self.form.dtr;
        let rts = self.form.rts;
        let Some(session) = self.focused_session() else { return };
        let result = self.links.get(&session).map(|link| link.host.signals(dtr, rts));
        if let Some(result) = result {
            match result {
                Ok(modem) => self.modem = modem,
                Err(error) => self.toast = error,
            }
        }
    }

    fn toggle(&self, theme: &Palette, label: &'static str, on: bool, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .px(px(10.))
            .h(px(26.))
            .rounded(px(6.))
            .bg(rgb(if on { theme.acc } else { theme.bg3 }))
            .text_color(rgb(if on { accent_text(theme) } else { theme.t2 }))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(label)
            .id(label)
            .on_click(handler)
    }

    fn labeled(&self, theme: &Palette, label: &'static str, field: impl IntoElement) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(label))
            .child(field)
    }

    /// 顶部菜单栏标签：与标题栏里的会话标签并排显示，只作用于当前聚焦窗格。
    fn filter_tags(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let pane = self.focused;
        let ui = self.panes.get(&pane).cloned_filters();
        let mut filters = div().flex().flex_none().items_center().gap(px(6.));
        for (key, label, on) in [("rx", "RX", ui.filters.rx), ("tx", "TX", ui.filters.tx), ("sys", "SYS", ui.filters.sys)] {
            filters = filters.child(self.seg(SharedString::from(format!("{key}-{pane}")), theme, label, on, cx.listener(move |studio, _, _, cx| {
                if let Some(pane) = studio.panes.get_mut(&pane) {
                    match key {
                        "rx" => pane.filters.rx = !pane.filters.rx,
                        "tx" => pane.filters.tx = !pane.filters.tx,
                        _ => pane.filters.sys = !pane.filters.sys,
                    }
                }
                cx.notify();
            })));
        }
        filters = filters.child(self.seg(SharedString::from(format!("ts-{pane}")), theme, "时间戳", ui.show_ts, cx.listener(move |studio, _, _, cx| {
            if let Some(pane) = studio.panes.get_mut(&pane) { pane.show_ts = !pane.show_ts; }
            cx.notify();
        })));
        filters = filters.child(self.seg(SharedString::from(format!("scroll-{pane}")), theme, "自动滚动", ui.auto_scroll, cx.listener(move |studio, _, _, cx| {
            if let Some(pane) = studio.panes.get_mut(&pane) { pane.auto_scroll = !pane.auto_scroll; }
            cx.notify();
        })));
        filters
    }

    fn action_buttons(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let pane = self.focused;
        // 与标题栏右侧按钮组一致：按钮 32px、间距 4px。
        let mut actions = div().flex().flex_none().items_center().gap(px(4.));
        actions = actions.child(self.action_button(SharedString::from(format!("copy-{pane}")), theme, ActionIcon::Copy, "复制日志", cx.listener(|studio, _, _, cx| { studio.copy_log(cx); })));
        actions = actions.child(self.action_button(SharedString::from(format!("export-{pane}")), theme, ActionIcon::Export, "导出日志", cx.listener(|studio, _, _, cx| { studio.export_log(cx); })));
        actions = actions.child(self.action_button(SharedString::from(format!("clear-{pane}")), theme, ActionIcon::Clear, "清空日志", cx.listener(|studio, _, _, cx| {
            if let Some(session) = studio.focused_session() { studio.sessions.clear(&session); }
            cx.notify();
        })));
        let connected = studio_connected(self);
        actions = actions.child(self.action_button(SharedString::from(format!("link-{pane}")), theme, if connected { ActionIcon::Power } else { ActionIcon::Sliders }, if connected { "断开连接" } else { "连接设置" }, cx.listener(|studio, _, _, cx| {
            if studio.focused_session().is_some_and(|id| studio.links.contains_key(&id)) {
                studio.disconnect_focused();
            } else if let Some(session) = studio.focused_session() {
                if let Some(device_id) = studio.bindings.get(&session).cloned() {
                    studio.open_device(&device_id, true, cx);
                } else {
                    studio.sel_device = None;
                    studio.draft = true;
                    studio.side_settings = false;
                    studio.nav_hidden = false;
                }
            }
            cx.notify();
        })));
        actions
    }

    /// 打印框右下角的操作按钮行：标签已移到标题栏，卡片内只保留操作图标。
    fn card_actions(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            // 与标题栏右侧按钮右对齐：卡片右边只保留 1px 描边，不再额外留白。
            .pl(px(8.))
            .pr(px(0.))
            // 放在卡片底部：按钮 32px + 上 4px / 下 8px 边距。
            .pt(px(4.))
            .pb(px(8.))
            .child(self.action_buttons(theme, cx))
    }

    fn seg(&self, id: impl Into<gpui::ElementId>, theme: &Palette, label: &'static str, on: bool, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px(px(8.))
            // 实心宽色块比 32px 的描边方形图标按钮显大，高度收 2px 做视觉补偿，并在工具栏里垂直居中。
            .h(px(30.))
            .rounded(px(6.))
            .text_size(px(12.))
            .flex()
            .items_center()
            .cursor_pointer()
            .bg(rgb(if on { theme.acc } else { theme.bg3 }))
            .text_color(rgb(if on { accent_text(theme) } else { theme.t2 }))
            .child(label)
            .on_click(handler)
    }

    /// 工具栏操作按钮：现代图标按钮（圆角方形底 + 图标 + 悬停提示）。
    fn action_button(
        &self,
        id: impl Into<gpui::ElementId>,
        theme: &Palette,
        icon: ActionIcon,
        tip: &'static str,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let tooltip_theme = theme::theme(&self.settings.theme);
        let tip_name = SharedString::from(tip);
        div()
            .id(id)
            // 与标题栏按钮同尺寸（TITLE_CONTROL_SIZE = 32px）。
            .size(px(TITLE_CONTROL_SIZE))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(rgb(theme.bg2))
            .border_1()
            .border_color(rgba(theme.line))
            .text_color(rgb(theme.t2))
            .hover(|style| style.bg(rgb(theme.bg3)).border_color(rgba(theme.line2)).text_color(rgb(theme.t1)))
            .tooltip(move |_, cx| cx.new(|_| TabTooltip { name: tip_name.clone(), theme: tooltip_theme }).into())
            .child(action_icon(icon))
            .on_click(handler)
    }

    fn log_or_hex(&mut self, theme: &Palette, pane: u64, cx: &mut Context<Self>) -> gpui::Div {
        let ui = self.panes.get(&pane).cloned_filters();
        let session = self.layout.session_of(pane).flatten();
        // 日志区不再单独画卡片：由外层（单窗格主卡片 / 多窗格 pane 卡片）统一提供背景、描边和圆角，
        // 日志数据紧贴工具栏底部，间距为 0。
        let card = div().flex_1().min_h(px(0.)).flex().flex_col();
        if ui.hex {
            return card.child(self.hex_view(theme, session.as_deref()).flex_1());
        }
        let lines = session.as_deref().map(|id| self.sessions.visible_lines(id)).unwrap_or_default();
        let shown: Vec<LogLine> = lines.into_iter().filter(|line| filter_on(&ui.filters, line.dir)).collect();
        let count = shown.len();
        let last_sig = shown
            .last()
            .map(|line| format!("{}\u{1}{}", line.ts, line.text))
            .unwrap_or_default();
        let state = self.logs
            .entry(pane)
            // 顶部对齐：日志从主框顶部开始向下排列，行数不足时不会贴在底部。
            .or_insert_with(|| ListState::new(0, ListAlignment::Top, px(240.)))
            .clone();
        let previous = self.log_sig.get(&pane).cloned();
        match &previous {
            Some((prev_count, prev_last)) if *prev_count == count => {
                // 行数不变但最后一行内容变了（例如 \r 覆写）：重新量最后一行的高度。
                if prev_last != &last_sig && count > 0 {
                    state.remeasure_items(count - 1..count);
                }
            }
            Some((prev_count, _)) if count > *prev_count && count - *prev_count <= 256 => {
                state.splice(*prev_count..*prev_count, count - *prev_count);
            }
            _ => state.reset(count),
        }
        let content_changed = match &previous {
            Some((prev_count, prev_last)) => *prev_count != count || prev_last != &last_sig,
            None => count > 0,
        };
        self.log_sig.insert(pane, (count, last_sig));
        if ui.auto_scroll && count > 0 && content_changed {
            state.scroll_to_end();
        }
        let show_ts = ui.show_ts;
        let font = theme::font_family(&self.settings.font);
        let size = self.settings.font_size as f32;
        // 行高 = 字号 × 1.5；自动换行后的每一行沿用同一行高，保证多行文本间距一致。
        let row_height = size * 1.5;
        let rx_color = theme.rx;
        let tx_color = theme.tx;
        let warn_color = theme.warn;
        let err_color = theme.err;
        let sys_color = theme.sys;
        let time_color = theme.t3;
        let log_color = theme.log;
        let sel_bg = gpui::rgb_to_hsla(rgba((theme.acc << 8) | 0x44));
        // 当前窗格、当前会话的选区起止点（字符级，可只选中一行的一部分）。
        let sel_points = self.log_sel.as_ref().and_then(|sel| {
            if sel.pane != pane || Some(sel.session.as_str()) != session.as_deref() {
                return None;
            }
            Some(sel.ordered())
        });
        let layouts_map = self.log_text_layouts.clone();
        let entity = cx.entity();
        let pane_session = session.clone();
        let log_focus = self.log_focus.entry(pane).or_insert_with(|| cx.focus_handle()).clone();
        let focus_track = log_focus.clone();
        let key_handler = cx.listener(|studio, event: &gpui::KeyDownEvent, _, cx| {
            let keys = &event.keystroke;
            if keys.key.eq_ignore_ascii_case("c")
                && keys.modifiers.control
                && !keys.modifiers.alt
                && !keys.modifiers.shift
            {
                if studio.copy_log_selection(cx) {
                    cx.stop_propagation();
                }
            }
        });
        card.font_family(font)
            .text_size(px(size))
            .child(
                div()
                    .id(("log-area", pane as usize))
                    .track_focus(&focus_track)
                    .flex_1()
                    .min_h(px(0.))
                    .on_key_down(key_handler)
                    .child(
                        list(state, move |index, window, _| {
                    let widest_label = LogDir::Warn.label();
                    let run = window.text_style().to_run(widest_label.len());
                    let dir_width = window.text_system()
                        .shape_line(widest_label.into(), px(size), &[run])
                        .width.ceil();
                    let line = &shown[index];
                    let line_id = line.id;
                    let color = match line.dir {
                        LogDir::Rx => rx_color,
                        LogDir::Tx => tx_color,
                        LogDir::Warn => warn_color,
                        LogDir::Err => err_color,
                        LogDir::Sys => sys_color,
                    };
                    // 去掉行首尾空白保证正文从同一列开始；超长行按可用宽度自动换行。
                    let message = line.text.trim().to_string();
                    let msg_len = message.len();
                    // [ERROR] / [ERR] 开头的打印行：
                    // - RX/TX 等打印行整行（时间戳、方向标签、正文）都用错误红色；
                    // - SYS 行只把开头的 [ERROR]/[ERR] 字头标红，其余保持 SYS 颜色。
                    let err_prefix = if message.starts_with("[ERROR]") {
                        Some("[ERROR]".len())
                    } else if message.starts_with("[ERR]") {
                        Some("[ERR]".len())
                    } else {
                        None
                    };
                    let row_err = err_prefix.is_some() && line.dir != LogDir::Sys;
                    let row_color = if row_err { err_color } else { color };
                    let ts_color = if row_err { err_color } else { time_color };
                    let body_color = if row_err { err_color } else { log_color };
                    // 该行被选中的字节范围（只高亮选中的字符）。
                    let row_sel = sel_points.and_then(|(lo, hi)| {
                        if line_id < lo.line_id || line_id > hi.line_id {
                            return None;
                        }
                        let start = if line_id == lo.line_id { lo.byte } else { 0 };
                        let end = if line_id == hi.line_id { hi.byte } else { msg_len };
                        let start = clamp_byte(&message, start);
                        let end = clamp_byte(&message, end);
                        (start < end).then_some(start..end)
                    });
                    let mut highlights: Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> = Vec::new();
                    if line.dir == LogDir::Sys {
                        if let Some(len) = err_prefix {
                            let end = clamp_byte(&message, len);
                            highlights.push((
                                0..end,
                                gpui::HighlightStyle {
                                    color: Some(gpui::rgb_to_hsla(rgb(err_color))),
                                    ..Default::default()
                                },
                            ));
                        }
                    }
                    if let Some(range) = row_sel {
                        highlights.push((
                            range,
                            gpui::HighlightStyle {
                                background_color: Some(sel_bg),
                                ..Default::default()
                            },
                        ));
                    }
                    let mut text_el = gpui::StyledText::new(message.clone());
                    if !highlights.is_empty() {
                        text_el = text_el.with_highlights(highlights);
                    }
                    // 记录正文排版布局，鼠标按下/拖动时用来把坐标换算成字符偏移。
                    // 这里自己用 text_system 排版一份并记住正文区域，不复用 StyledText 内部的排版缓存：
                    // 后者会随界面帧复用/失效，拖选时可能处于“未测量”状态。
                    let layouts_paint = layouts_map.clone();
                    let paint_msg = message.clone();
                    let ent_down = entity.clone();
                    let ent_move = entity.clone();
                    let sess_down = pane_session.clone();
                    let sess_move = pane_session.clone();
                    let focus_down = log_focus.clone();
                    let mut row = div()
                        .w_full()
                        .min_h(px(row_height))
                        .line_height(px(row_height))
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .px(px(12.))
                        .cursor_text()
                        .when(show_ts, |row| row.child(div().flex_none().text_color(rgb(ts_color)).child(line.ts.clone())))
                        .child(div().flex_none().w(dir_width).text_color(rgb(row_color)).child(line.dir.label()))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .relative()
                                .whitespace(gpui::WhiteSpace::Normal)
                                .text_color(rgb(body_color))
                                .child(text_el)
                                .child(
                                    gpui::canvas(
                                        move |bounds, window, _cx| {
                                            let style = window.text_style();
                                            let run = style.to_run(paint_msg.len());
                                            if let Ok(shaped) = window.text_system().shape_text(
                                                paint_msg.clone(),
                                                px(size),
                                                &[run],
                                                Some(bounds.size.width),
                                                None,
                                            ) {
                                                let mut layouts = layouts_paint.borrow_mut();
                                                cache_log_layout(
                                                    &mut layouts,
                                                    line_id,
                                                    LogRowLayout {
                                                        shaped,
                                                        origin: bounds.origin,
                                                        line_height: px(row_height),
                                                    },
                                                );
                                            }
                                        },
                                        |_bounds, _state, _window, _cx| {},
                                    )
                                    .absolute()
                                    .top(px(0.))
                                    .left(px(0.))
                                    .size_full(),
                                ),
                        );
                    // 鼠标按下：把光标放到点击的字符位置（单击不选中整行），并把键盘焦点交给日志区。
                    row = row.on_mouse_down(MouseButton::Left, move |event: &gpui::MouseDownEvent, window, cx: &mut gpui::App| {
                        window.focus(&focus_down, cx);
                        let pos = event.position;
                        let sess = sess_down.clone();
                        ent_down.update(cx, |studio, cx| {
                            if let Some(point) = studio.hit_log_point(line_id, pos) {
                                studio.begin_log_selection(pane, sess, point);
                                studio.menu = None;
                                studio.picker = None;
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    });
                    // 按住左键拖动：按鼠标所在字符位置扩展选区（可跨行、可只选一行的一部分）。
                    row = row.on_mouse_move(move |event: &gpui::MouseMoveEvent, _window, cx: &mut gpui::App| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            return;
                        }
                        let pos = event.position;
                        let sess = sess_move.clone();
                        ent_move.update(cx, |studio, cx| {
                            if let Some(point) = studio.hit_log_point(line_id, pos) {
                                if studio.extend_log_selection(pane, sess.as_deref(), point) {
                                    cx.notify();
                                }
                            }
                        });
                    });
                    row.into_any_element()
                        })
                        .size_full(),
                    ),
            )
    }

    /// 把鼠标位置换算成某一行正文里的字符位置。
    fn hit_log_point(&self, line_id: u64, pos: gpui::Point<gpui::Pixels>) -> Option<TextPoint> {
        let layouts = self.log_text_layouts.borrow();
        let row = layouts.get(&line_id)?;
        let local = pos - row.origin;
        let byte = match row.shaped.closest_byte_index_for_pixel_point(local, row.line_height) {
            Ok(index) | Err(index) => index,
        };
        Some(TextPoint {
            line_id,
            byte: clamp_byte(&row.shaped.text, byte),
        })
    }

    /// 日志被按下：把选区起点放到点击的字符位置（单击只放置光标，不选中整行）。
    fn begin_log_selection(&mut self, pane: u64, session: Option<String>, point: TextPoint) {
        let Some(session) = session else {
            self.log_sel = None;
            return;
        };
        self.log_sel = Some(LogSelection { pane, session, anchor: point, head: point });
    }

    /// 拖选经过某个字符位置：把选区终点移到该位置，返回是否有变化。
    fn extend_log_selection(&mut self, pane: u64, session: Option<&str>, point: TextPoint) -> bool {
        let Some(session) = session else { return false };
        let Some(sel) = self.log_sel.as_mut() else { return false };
        if sel.pane != pane || sel.session != session || sel.head == point {
            return false;
        }
        sel.head = point;
        true
    }

    /// 把当前日志选区复制到剪贴板（只复制选中的字符）；没有可复制内容时返回 false。
    fn copy_log_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.log_sel.clone() else { return false };
        let Some(session) = self.layout.session_of(sel.pane).flatten() else {
            self.log_sel = None;
            return false;
        };
        if session != sel.session {
            self.log_sel = None;
            return false;
        }
        let ui = self.panes.get(&sel.pane).cloned_filters();
        let lines = self.sessions.visible_lines(&session);
        let shown: Vec<LogLine> = lines.into_iter().filter(|line| filter_on(&ui.filters, line.dir)).collect();
        let (lo, hi) = sel.ordered();
        let picked: Vec<&LogLine> = shown
            .iter()
            .filter(|line| line.id >= lo.line_id && line.id <= hi.line_id)
            .collect();
        if picked.is_empty() {
            return false;
        }
        let parts: Vec<&str> = picked
            .iter()
            .map(|line| {
                let message = line.text.trim();
                let start = if line.id == lo.line_id { clamp_byte(message, lo.byte) } else { 0 };
                let end = if line.id == hi.line_id { clamp_byte(message, hi.byte) } else { message.len() };
                if start < end {
                    &message[start..end]
                } else {
                    ""
                }
            })
            .collect();
        let text = parts.join("\n");
        if text.is_empty() {
            return false;
        }
        let rows = parts.len();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast = if rows > 1 { format!("已复制 {rows} 行") } else { "已复制".to_string() };
        cx.notify();
        true
    }

    fn hex_view(&self, theme: &Palette, session: Option<&str>) -> gpui::Stateful<gpui::Div> {
        let rows = session.map(|id| self.sessions.hex_rows(id, 64)).unwrap_or_default();
        let mut view = div().flex_1().flex().flex_col().id(1020).overflow_y_scroll().font_family(theme::font_family(&self.settings.font)).text_size(px(12.)).px(px(12.)).pt(px(0.)).pb(px(8.));
        view = view.child(div().flex().text_color(rgb(theme.t3)).child(div().w(px(64.)).child("OFFSET")).child(div().flex_1().child("HEX")).child(div().w(px(140.)).child("ASCII")));
        for row in rows {
            view = view.child(
                div()
                    .flex()
                    .py(px(1.))
                    .child(div().w(px(64.)).text_color(rgb(theme.t3)).child(row.offset))
                    .child(div().flex_1().text_color(rgb(theme.t1)).child(row.bytes))
                    .child(div().w(px(140.)).text_color(rgb(theme.t2)).child(row.ascii)),
            );
        }
        view
    }

    fn sendbar(&self, theme: &Palette, pane: u64, cx: &mut Context<Self>) -> gpui::Div {
        let send = self.sends.get(&pane).cloned();
        let mut bar = div().bg(rgb(theme.bg2)).border_1().border_color(rgba(theme.line)).rounded(px(10.)).p(px(12.)).flex().flex_col().gap(px(8.));
        let mut quick = div().flex().flex_wrap().gap(px(6.)).items_center();
        quick = quick.child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("快捷"));
        for command in &self.settings.quick_commands {
            let cmd = command.cmd.clone();
            let chip_id = SharedString::from(format!("sendq-{}-{pane}", command.id));
            quick = quick.child(
                div()
                    .id(chip_id)
                    .px(px(8.))
                    .h(px(22.))
                    .rounded(px(11.))
                    .bg(rgb(theme.bg3))
                    .text_size(px(11.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(command.label.clone())
                    .on_click(cx.listener(move |studio, _, _, cx| {
                        studio.focused = pane;
                        studio.fill_send(&cmd, cx);
                        cx.notify();
                    })),
            );
        }
        bar = bar.child(quick);
        if let Some(send) = send {
            // 输入框默认 56px（2 行）；内容超过 2 行时按行数自动增高，最多 160px（7 行），再多则在框内滚动。
            let line_count = send.read(cx).as_str().split('\n').count().max(1);
            let input_height = (56. + (line_count.saturating_sub(2)) as f32 * 20.).min(160.);
            // 多行输入：Enter 换行，Ctrl+Enter 发送。
            let send_keys = cx.listener(move |studio, event: &gpui::KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if keys.key.eq_ignore_ascii_case("enter")
                    && keys.modifiers.control
                    && !keys.modifiers.alt
                    && !keys.modifiers.shift
                {
                    studio.focused = pane;
                    studio.send_focused(cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            });
            bar = bar.child(
                div().w_full().on_key_down(send_keys).child(
                    text_area(("send", pane as usize))
                        .state(send.downgrade())
                        .placeholder("输入要发送的内容，支持中文（Enter 换行，Ctrl+Enter 发送）")
                        .placeholder_color(rgb(theme.t3))
                        .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                        .w_full()
                        .h(px(input_height))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(rgb(theme.bg0))
                        .border_1()
                        .border_color(rgba(theme.line2))
                        .font_family("Microsoft YaHei")
                        .line_height(px(20.))
                        .whitespace(gpui::WhiteSpace::Normal)
                        .overflow_y_scroll(),
                ),
            );
        }
        let opts = self.settings.send_opts.clone();
        bar = bar.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .child(self.seg(SharedString::from(format!("opt-hex-{pane}")), theme, "HEX", opts.hex, cx.listener(|studio, _, _, cx| { studio.settings.send_opts.hex = !studio.settings.send_opts.hex; studio.save(); cx.notify(); })))
                .child(self.seg(SharedString::from(format!("opt-crlf-{pane}")), theme, "CRLF", opts.crlf, cx.listener(|studio, _, _, cx| { studio.settings.send_opts.crlf = !studio.settings.send_opts.crlf; studio.save(); cx.notify(); })))
                .child(self.seg(SharedString::from(format!("opt-timer-{pane}")), theme, "定时", opts.timer, cx.listener(|studio, _, _, cx| { studio.settings.send_opts.timer = !studio.settings.send_opts.timer; studio.save(); cx.notify(); })))
                .child(self.seg(SharedString::from(format!("opt-echo-{pane}")), theme, "回显", opts.echo, cx.listener(|studio, _, _, cx| { studio.settings.send_opts.echo = !studio.settings.send_opts.echo; studio.save(); cx.notify(); })))
                .child(div().flex_1())
                .child(
                    div()
                        .id(("send-btn", pane as usize))
                        .px(px(14.))
                        .h(px(28.))
                        .rounded(px(6.))
                        .bg(rgb(theme.acc))
                        .text_color(rgb(accent_text(theme)))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child("发送")
                        .on_click(cx.listener(move |studio, _, _, cx| {
                            studio.focused = pane;
                            studio.send_focused(cx);
                            cx.notify();
                        })),
                ),
        );
        bar
    }

    fn render_node(&mut self, node: &Layout, theme: &Palette, window: &mut Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        match node {
            Layout::Pane { id, session_id } => self.pane_card(*id, session_id.clone(), theme, cx),
            Layout::Split { axis, children } => {
                let mut group = div().id("split-group").flex().flex_1().gap(px(PANEL_GAP));
                if *axis == Axis::Vertical {
                    group = group.flex_col();
                }
                let children = children.clone();
                for child in children {
                    group = group.child(self.render_node(&child, theme, window, cx).flex_1().min_h(px(0.)));
                }
                group
            }
        }
    }

    fn pane_card(&mut self, id: u64, session: Option<String>, theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let focused = self.focused == id;
        let name = session.as_deref().and_then(|id| self.sessions.name(id)).unwrap_or("未绑定").to_string();
        let port = session.as_ref().and_then(|id| self.links.get(id).map(|link| link.path.clone())).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .bg(rgb(theme.bg1))
            .border_1()
            .border_color(rgba(if focused { theme.acc } else { theme.line }))
            .rounded(px(10.))
            .overflow_hidden()
            .id(SharedString::from(format!("pane-{id}")))
            .on_mouse_down(MouseButton::Left, cx.listener(move |studio, _, _, cx| {
                studio.focused = id;
                cx.notify();
            }))
            .child(
                div()
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(if port.is_empty() { theme.t3 } else { theme.ok })))
                    .child(name)
                    .child(div().text_color(rgb(theme.t3)).text_size(px(11.)).child(port))
                    .child(div().flex_1())
                    .child(
                        div()
                            .cursor_pointer()
                            .px(px(6.))
                            .child("×")
                            .id(SharedString::from(format!("pane-x-{id}")))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |studio, _, _, cx| {
                                studio.close_pane(id);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            )
            .child(self.log_or_hex(theme, id, cx).flex_1())
            .child(self.card_actions(theme, cx))
            .child(self.sendbar(theme, id, cx))
    }

    fn inspector(&mut self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let content = div()
            .id(if self.themes_open { "inspector-themes" } else { "inspector-overview" })
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(12.))
            .pb(px(12.));
        let content = if self.themes_open {
            content.gap(px(8.)).child(self.font_block(theme, cx)).child(self.theme_cards(theme, cx))
        } else {
            content.child(self.inspector_overview(theme))
        };
        side_panel(theme, SIDE_PANEL_WIDTH)
            .id("inspector")
            .flex_col()
            .child(self.inspector_tabs(theme, cx))
            .child(content)
    }

    fn inspector_overview(&self, theme: &Palette) -> gpui::Div {
        let session = self.focused_session();
        let stats = session.as_deref().map(|id| self.sessions.stats(id));
        let rx = stats.as_ref().map(|stats| stats.rx_bytes).unwrap_or(0);
        let tx = stats.as_ref().map(|stats| stats.tx_bytes).unwrap_or(0);
        let rate = stats.as_ref().map(|stats| stats.rx_rate + stats.tx_rate).unwrap_or(0);
        let uptime = stats.as_ref().map(|stats| stats.uptime_ms).unwrap_or(0);
        let errors = stats.as_ref().map(|stats| stats.frame_errors).unwrap_or(0);
        let rx_series = stats.as_ref().map(|stats| stats.rx_series.clone()).unwrap_or_default();
        let tx_series = stats.as_ref().map(|stats| stats.tx_series.clone()).unwrap_or_default();
        let device = session.as_deref().and_then(|id| self.sessions.name(id)).unwrap_or("—").to_string();
        let port = session.as_ref().and_then(|id| self.links.get(id).map(|link| link.path.clone())).unwrap_or_else(|| "—".into());
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(stat_card(theme, "接收字节", &format_bytes(rx)))
                    .child(stat_card(theme, "发送字节", &format_bytes(tx))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(stat_card(theme, "实时速率", &format_rate(rate)))
                    .child(stat_card(theme, "运行时长", &format_uptime(uptime))),
            )
            .child(section_label("吞吐量"))
            .child(throughput_chart(theme, &rx_series, &tx_series))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(11.))
                    .text_color(rgb(theme.t3))
                    .child(legend_dot(theme.rx, "RX"))
                    .child(legend_dot(theme.tx, "TX"))
                    .child(div().flex_1())
                    .child("最近 60s"),
            )
            .child(section_label("端口信息"))
            .child(info_row(theme, "设备", &device))
            .child(info_row(theme, "端口", &port))
            .child(info_row(theme, "VID / PID", "— / —"))
            .child(info_row(theme, "驱动", "—"))
            .child(info_row(theme, "缓冲区", "—"))
            .child(info_row(theme, "帧错误", &errors.to_string()))
            .child(section_label("控制信号"))
            .child(signal_dot(theme, "DTR", self.modem.dtr))
            .child(signal_dot(theme, "RTS", self.modem.rts))
            .child(signal_dot(theme, "DSR", self.modem.dsr))
            .child(signal_dot(theme, "CTS", self.modem.cts))
            .child(section_label("最近一帧"))
            .child(self.latest_frame(theme))
    }

    fn inspector_tabs(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex_none()
            .mx(px(12.))
            .mt(px(4.))
            .mb(px(10.))
            .p(px(3.))
            .rounded(px(8.))
            .bg(rgb(theme.bg0))
            .flex()
            .gap(px(2.))
            .child(self.inspector_tab("tab-overview", theme, "概览", !self.themes_open, cx.listener(|studio, _, _, cx| {
                studio.themes_open = false;
                cx.notify();
            })))
            .child(self.inspector_tab("tab-themes", theme, "主题", self.themes_open, cx.listener(|studio, _, _, cx| {
                studio.themes_open = true;
                cx.notify();
            })))
    }

    fn inspector_tab(&self, id: &'static str, theme: &Palette, label: &'static str, on: bool, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex_1()
            .h(px(26.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .cursor_pointer()
            .bg(rgb(if on { theme.bg3 } else { theme.bg0 }))
            .text_color(rgb(if on { theme.acc } else { theme.t2 }))
            .child(label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(handler)
    }

    fn latest_frame(&self, theme: &Palette) -> gpui::Div {
        let (title, body) = if let Some(frame) = &self.frame {
            (format!("F200 · {}", frame.type_name), frame.raw.clone())
        } else {
            ("F200 · 等待帧".into(), "等待数据帧...".into())
        };
        div()
            .p(px(10.))
            .rounded(px(8.))
            .bg(rgb(theme.bg2))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex().items_center().justify_between().text_size(px(12.)).child(title).child(div().text_color(rgb(theme.t3)).child("—")))
            .child(div().text_size(px(11.)).line_height(px(18.)).text_color(rgb(theme.t3)).child(body))
    }

    fn font_block(&mut self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let mut block = div().flex().flex_col().gap(px(8.));
        block = block.child(
            div()
                .id("font-toggle")
                .h(px(28.))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .pr(px(10.))
                .text_size(px(12.))
                .text_color(rgb(theme.t1))
                .child("字体")
                .child(if self.font_open { chevron_down(rgb(theme.t2)) } else { chevron_right(rgb(theme.t2)) })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|studio, _, _, cx| {
                    studio.font_open = !studio.font_open;
                    studio.settings.font_collapsed = !studio.font_open;
                    studio.picker = None;
                    studio.save();
                    cx.notify();
                })),
        );
        if self.font_open {
            block = block.child(self.font_menu(theme, cx));
            block = block.child(self.font_size_row(theme, cx));
        }
        block
    }

    fn font_menu(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let open = self.picker == Some(Picker::Font);
        let name = theme::font_family(&self.settings.font).to_string();
        let mut anchor = div().relative().w_full().child(
            div()
                .id("font-menu")
                .h(px(36.))
                .px(px(10.))
                .rounded(px(6.))
                .bg(rgb(theme.bg0))
                .border_1()
                .border_color(rgba(theme.line))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .text_size(px(13.))
                .child(name)
                .child(chevron_down(rgb(theme.t2)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|studio, _, _, cx| {
                    studio.picker = if studio.picker == Some(Picker::Font) { None } else { Some(Picker::Font) };
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
        if open {
            anchor = anchor.child(deferred(
                self.picker_list(theme, Picker::Font, cx)
                    .absolute()
                    .top(px(38.))
                    .left(px(0.))
                    .right(px(0.))
                    .shadow(vec![gpui::BoxShadow::new(px(0.), px(8.), rgba(0x00000080)).blur_radius(px(24.))]),
            ));
        }
        anchor
    }

    fn font_size_row(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .h(px(36.))
            .px(px(10.))
            .rounded(px(6.))
            .bg(rgb(theme.bg0))
            .border_1()
            .border_color(rgba(theme.line))
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_size(px(12.)).text_color(rgb(theme.t1)).child("字号"))
            .child(
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(self.font_step("font-smaller", theme, "−", cx.listener(|studio, _, _, cx| {
                        studio.settings.font_size = studio.settings.font_size.saturating_sub(1).max(10);
                        studio.save();
                        cx.notify();
                    })))
                    .child(
                        div()
                            .min_w(px(36.))
                            .h(px(26.))
                            .px(px(8.))
                            .rounded(px(5.))
                            .bg(rgb(theme.bg2))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.t1))
                            .child(self.settings.font_size.to_string()),
                    )
                    .child(self.font_step("font-larger", theme, "+", cx.listener(|studio, _, _, cx| {
                        studio.settings.font_size = (studio.settings.font_size + 1).min(20);
                        studio.save();
                        cx.notify();
                    }))),
            )
    }

    fn font_step(&self, id: &'static str, theme: &Palette, label: &'static str, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .w(px(28.))
            .h(px(28.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(14.))
            .text_color(rgb(theme.t2))
            .hover(|style| style.bg(rgb(theme.bg3)).text_color(rgb(theme.t1)))
            .child(label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(handler)
    }

    fn context_menu(&self, theme: &Palette, x: gpui::Pixels, y: gpui::Pixels, session: String, cx: &mut Context<Self>) -> gpui::Div {
        let mut menu = div()
            .absolute()
            .left(x)
            .top(y)
            .min_w(px(172.))
            .p(px(5.))
            .bg(rgb(theme.bg2))
            .border_1()
            .border_color(rgba(theme.line2))
            .rounded(px(7.))
            .shadow(vec![gpui::BoxShadow::new(px(0.), px(10.), rgba(0x00000066)).blur_radius(px(30.))]);
        for (label, direction) in [("向上分栏", SplitDirection::Up), ("向下分栏", SplitDirection::Down), ("向左分栏", SplitDirection::Left), ("向右分栏", SplitDirection::Right)] {
            let session = session.clone();
            menu = menu.child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme.bg3)))
                    .child(label)
                    .id(SharedString::from(label))
                    .on_click(cx.listener(move |studio, _, _, cx| {
                        studio.split(session.clone(), direction, cx);
                        cx.notify();
                    })),
            );
        }
        menu
    }

    fn toast_bar(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .max_w(px(460.))
            .pl(px(10.))
            .pr(px(4.))
            .py(px(6.))
            .rounded(px(8.))
            .bg(rgb(theme.bg1))
            .border_1()
            .border_color(rgba(theme.line2))
            .shadow(vec![gpui::BoxShadow::new(px(0.), px(6.), rgba(0x00000066)).blur_radius(px(20.))])
            .text_size(px(12.))
            .text_color(rgb(theme.t2))
            .child(system_icon("\u{e946}", 12.).text_color(rgb(theme.acc)))
            .child(div().min_w(px(0.)).child(self.toast.clone()))
            .child(
                div()
                    .id("dismiss-toast")
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme.bg3)))
                    .child(system_icon("\u{e8bb}", 9.))
                    .on_click(cx.listener(|studio, _, _, cx| {
                        studio.toast.clear();
                        cx.notify();
                    })),
            )
    }

    fn copy_log(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.focused_session() else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(self.sessions.log_text(&session)));
        self.toast = "已复制日志".into();
        cx.notify();
    }

    fn export_log(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.focused_session() else { return };
        let text = self.sessions.log_text(&session);
        let tx = self.inbox_tx.clone();
        // 原生保存对话框不能在 GPUI 事件回调里同步弹出，否则会重入事件循环触发 RefCell 借用冲突崩溃。
        // 放到后台线程弹出，选好路径后通过 inbox 回到主循环写文件。
        std::thread::spawn(move || {
            let path = rfd::FileDialog::new().set_file_name("comet-log.txt").save_file();
            let _ = tx.send(UiMsg::Export { text, path });
        });
        cx.notify();
    }
}

fn studio_connected(studio: &Studio) -> bool {
    // 草稿（新建/配置表单）状态下不把当前会话的连接状态算到表单上。
    !studio.draft && studio.focused_session().is_some_and(|id| studio.links.contains_key(&id))
}

/// 是否是系统枚举得到的串口名（如 COM3），用于设备拔出检测。
fn is_com_port(path: &str) -> bool {
    path.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("COM"))
        && path.get(3..).is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn filter_on(filters: &Filters, dir: LogDir) -> bool {
    match dir.filter_key() {
        "rx" => filters.rx,
        "tx" => filters.tx,
        _ => filters.sys,
    }
}

fn stop_label(value: f32) -> String {
    if (value - 1.5).abs() < 0.1 {
        "1.5".into()
    } else if (value - 2.0).abs() < 0.1 {
        "2".into()
    } else {
        "1".into()
    }
}

fn parity_label(value: &str) -> &'static str {
    match value.to_ascii_lowercase().as_str() {
        "odd" => "Odd",
        "even" => "Even",
        "mark" => "Mark",
        "space" => "Space",
        _ => "None",
    }
}

fn normalize_parity(value: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "odd" => "odd".into(),
        "even" => "even".into(),
        "mark" => "mark".into(),
        "space" => "space".into(),
        _ => "none".into(),
    }
}

/// 设备条目副标题里的帧格式，例如 8N1 / 8E1 / 7N2。
fn framing_label(device: &DeviceRecord) -> String {
    let bits = device.data_bits.unwrap_or(8);
    let parity = parity_label(&device.parity).chars().next().unwrap_or('N');
    let stop = stop_label(device.stop_bits.unwrap_or(1.0));
    format!("{bits}{parity}{stop}")
}

fn flow_label(value: &str) -> &'static str {
    match value {
        "rtscts" => "RTS/CTS",
        "xonxoff" => "XON/XOFF",
        _ => "None",
    }
}

fn encoding_label(encoding: ReceiveEncoding) -> &'static str {
    ENCODINGS.iter().find(|(kind, _)| *kind == encoding).map(|(_, label)| *label).unwrap_or("自动")
}

fn stat_card(theme: &Palette, label: &'static str, value: &str) -> gpui::Div {
    div()
        .flex_1()
        .p(px(10.))
        .rounded(px(8.))
        .bg(rgb(theme.bg2))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(div().text_size(px(11.)).line_height(px(16.)).text_color(rgb(theme.t3)).child(label))
        .child(div().text_size(px(16.)).line_height(px(22.)).font_weight(gpui::FontWeight::SEMIBOLD).child(value.to_string()))
}

fn section_label(label: &'static str) -> gpui::Div {
    div().pt(px(4.)).text_size(px(12.)).line_height(px(18.)).child(label)
}

fn info_row(theme: &Palette, label: &'static str, value: &str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .text_size(px(12.))
        .line_height(px(18.))
        .child(div().flex_none().text_color(rgb(theme.t3)).child(label))
        .child(div().min_w(px(0.)).truncate().child(value.to_string()))
}

fn signal_dot(theme: &Palette, label: &'static str, on: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(12.))
        .line_height(px(18.))
        .child(label)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().size(px(6.)).rounded_full().bg(rgb(if on { theme.ok } else { theme.t3 })))
                .child(div().text_color(rgb(if on { theme.ok } else { theme.t3 })).child(if on { "ON" } else { "OFF" })),
        )
}

fn legend_dot(color: u32, label: &'static str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(div().size(px(6.)).rounded_full().bg(rgb(color)))
        .child(label)
}

fn throughput_chart(theme: &Palette, rx: &[u64], tx: &[u64]) -> gpui::Div {
    let count = rx.len().max(tx.len()).max(1);
    let max = rx.iter().chain(tx.iter()).copied().max().unwrap_or(0).max(1) as f32;
    let rx_data = rx.to_vec();
    let tx_data = tx.to_vec();
    let rx_color = rgb(theme.rx);
    let tx_color = rgb(theme.tx);
    let grid_color = rgba(theme.line);
    let canvas = gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x0 = bounds.origin.x.as_f32();
            let y0 = bounds.origin.y.as_f32();
            let width = bounds.size.width.as_f32();
            let height = bounds.size.height.as_f32();
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            // 三条水平网格线（0 / 50% / 100%）。
            for step in 0..=2 {
                let y = y0 + height * step as f32 / 2.0;
                let mut path = gpui::PathBuilder::stroke(px(1.));
                path.move_to(gpui::point(px(x0), px(y)));
                path.line_to(gpui::point(px(x0 + width), px(y)));
                if let Ok(path) = path.build() {
                    window.paint_path(path, grid_color);
                }
            }
            let span = (count - 1).max(1) as f32;
            for (data, color) in [(&rx_data, rx_color), (&tx_data, tx_color)] {
                if data.is_empty() {
                    continue;
                }
                let point_at = |index: usize, value: u64| {
                    let ratio = (value as f32 / max).clamp(0.0, 1.0);
                    let x = if count <= 1 { x0 + width } else { x0 + width * (index as f32 / span) };
                    let y = y0 + height - height * ratio;
                    gpui::point(px(x), px(y))
                };
                let mut path = gpui::PathBuilder::stroke(px(1.6));
                for (index, value) in data.iter().enumerate() {
                    let at = point_at(index, *value);
                    if index == 0 {
                        path.move_to(at);
                    } else {
                        path.line_to(at);
                    }
                }
                if data.len() == 1 {
                    // 只有一个采样点时画一小段横线，避免零长度路径不可见。
                    let at = point_at(0, data[0]);
                    path.move_to(gpui::point(at.x - px(2.), at.y));
                    path.line_to(gpui::point(at.x + px(2.), at.y));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    );
    div()
        .relative()
        .h(px(72.))
        .w_full()
        .child(canvas.size_full())
        .child(
            div()
                .absolute()
                .top(px(0.))
                .right(px(2.))
                .text_size(px(9.))
                .line_height(px(12.))
                .text_color(rgb(theme.t3))
                .child(format_rate(max as u64)),
        )
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_rate(bytes_per_sec: u64) -> String {
    format!("{:.1} KB/s", bytes_per_sec as f64 / 1024.0)
}

fn format_uptime(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{:02}:{:02}:{:02}", seconds / 3600, (seconds % 3600) / 60, seconds % 60)
}

enum ToolIcon {
    PanelRight,
    PanelBottom,
}

#[derive(Clone, Copy)]
enum WindowGlyph {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// 工具栏操作图标：复制 / 导出 / 清空 / 连接设置 / 断开连接。
#[derive(Clone, Copy)]
enum ActionIcon {
    Copy,
    Export,
    Clear,
    Sliders,
    Power,
}

fn action_icon(icon: ActionIcon) -> gpui::Canvas<()> {
    // 颜色留空，跟随父元素 text_color（悬停时会一起变亮）。
    stroke_icon(None, 16., 1.5, move |path, x, y| {
        let at = |dx: f32, dy: f32| gpui::point(x + px(dx), y + px(dy));
        let circle = |path: &mut gpui::PathBuilder, cx: f32, cy: f32, r: f32| {
            let k = r * 0.5523;
            path.move_to(at(cx + r, cy));
            path.cubic_bezier_to(at(cx, cy + r), at(cx + r, cy + k), at(cx + k, cy + r));
            path.cubic_bezier_to(at(cx - r, cy), at(cx - k, cy + r), at(cx - r, cy + k));
            path.cubic_bezier_to(at(cx, cy - r), at(cx - r, cy - k), at(cx - k, cy - r));
            path.cubic_bezier_to(at(cx + r, cy), at(cx + k, cy - r), at(cx + r, cy - k));
            path.close();
        };
        match icon {
            ActionIcon::Copy => {
                // 后面的纸张（只画外露的两条边）
                path.move_to(at(5.75, 2.75));
                path.line_to(at(13.25, 2.75));
                path.line_to(at(13.25, 10.75));
                // 前面的纸张
                path.move_to(at(10.5, 5.25));
                path.line_to(at(10.5, 13.25));
                path.line_to(at(2.75, 13.25));
                path.line_to(at(2.75, 5.25));
                path.close();
            }
            ActionIcon::Export => {
                // 向下箭头
                path.move_to(at(8., 2.75));
                path.line_to(at(8., 10.25));
                path.move_to(at(4.75, 7.25));
                path.line_to(at(8., 10.5));
                path.line_to(at(11.25, 7.25));
                // 底部托盘
                path.move_to(at(3., 10.75));
                path.line_to(at(3., 13.25));
                path.line_to(at(13., 13.25));
                path.line_to(at(13., 10.75));
            }
            ActionIcon::Clear => {
                // 桶盖
                path.move_to(at(2.75, 4.75));
                path.line_to(at(13.25, 4.75));
                // 提手
                path.move_to(at(5.75, 4.75));
                path.line_to(at(5.75, 2.75));
                path.line_to(at(10.25, 2.75));
                path.line_to(at(10.25, 4.75));
                // 桶身
                path.move_to(at(4.25, 4.75));
                path.line_to(at(5., 13.25));
                path.line_to(at(11., 13.25));
                path.line_to(at(11.75, 4.75));
                // 桶内竖线
                path.move_to(at(6.75, 7.25));
                path.line_to(at(7., 11.25));
                path.move_to(at(9.25, 7.25));
                path.line_to(at(9., 11.25));
            }
            ActionIcon::Sliders => {
                // 三条滑轨 + 三个旋钮
                for (line_y, knob_x) in [(4.25f32, 10.75f32), (8., 5.5), (11.75, 8.5)] {
                    path.move_to(at(2.5, line_y));
                    path.line_to(at(13.5, line_y));
                    circle(path, knob_x, line_y, 1.6);
                }
            }
            ActionIcon::Power => {
                // 电源符号：顶部竖线 + 下方开口圆弧
                path.move_to(at(8., 2.5));
                path.line_to(at(8., 7.75));
                path.move_to(at(4.64, 3.39));
                path.cubic_bezier_to(at(8., 11.5), at(4.64, 6.01), at(5.38, 11.5));
                path.cubic_bezier_to(at(11.36, 3.39), at(10.62, 11.5), at(11.36, 6.01));
            }
        }
    })
}

fn accent_text(theme: &Palette) -> u32 {
    let color = rgb(theme.acc).color.into_linear();
    let luminance = 0.2126 * color.red + 0.7152 * color.green + 0.0722 * color.blue;
    // 选择与按钮底色对比度更高的文字颜色。
    if (luminance + 0.05) / 0.05 > 1.05 / (luminance + 0.05) { 0x000000 } else { 0xffffff }
}

fn system_icon(glyph: &'static str, size: f32) -> gpui::Div {
    div()
        .flex_none()
        .font_family("Segoe MDL2 Assets")
        .text_size(px(size))
        .line_height(px(size))
        .child(glyph)
}

fn side_panel(theme: &Palette, width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .flex_none()
        .flex()
        .bg(rgb(theme.bg1))
        .border_1()
        .border_color(rgba(theme.line))
        .rounded(px(10.))
}

fn title_button(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(TITLE_CONTROL_SIZE))
        .flex_none()
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn tool_icon(icon: ToolIcon, color: u32) -> gpui::Div {
    let mark = rgb(color);
    match icon {
        ToolIcon::PanelRight => panel_icon(mark, false, false),
        ToolIcon::PanelBottom => panel_icon(mark, false, true),
    }
}

fn panel_icon(mark: gpui::Rgba, left: bool, bottom: bool) -> gpui::Div {
    let mut icon = div().size(px(14.)).rounded(px(3.)).border_1().border_color(mark).relative();
    let bar = if bottom {
        div().absolute().left(px(2.)).right(px(2.)).bottom(px(2.)).h(px(3.)).rounded(px(1.)).bg(mark)
    } else if left {
        div().absolute().left(px(2.)).top(px(2.)).bottom(px(2.)).w(px(3.)).rounded(px(1.)).bg(mark)
    } else {
        div().absolute().right(px(2.)).top(px(2.)).bottom(px(2.)).w(px(3.)).rounded(px(1.)).bg(mark)
    };
    icon = icon.child(bar);
    icon
}

fn picker_key(picker: Picker) -> &'static str {
    match picker {
        Picker::Port => "port",
        Picker::Baud => "baud",
        Picker::Data => "data",
        Picker::Stop => "stop",
        Picker::Parity => "parity",
        Picker::Flow => "flow",
        Picker::Encoding => "encoding",
        Picker::Font => "font",
    }
}

fn stroke_icon(
    mark: Option<gpui::Rgba>,
    size: f32,
    width: f32,
    draw: impl FnOnce(&mut gpui::PathBuilder, gpui::Pixels, gpui::Pixels) + 'static,
) -> gpui::Canvas<()> {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut path = gpui::PathBuilder::stroke(px(width));
            draw(&mut path, bounds.origin.x, bounds.origin.y);
            if let Ok(path) = path.build() {
                if let Some(mark) = mark {
                    window.paint_path(path, mark);
                } else {
                    let mark = window.text_style().color;
                    window.paint_path(path, mark);
                }
            }
        },
    )
    .size(px(size))
}

fn chevron_right(mark: gpui::Rgba) -> gpui::Canvas<()> {
    stroke_icon(Some(mark), 12., 1.6, |path, x, y| {
        let at = |dx, dy| gpui::point(x + px(dx), y + px(dy));
        path.move_to(at(4., 2.25));
        path.line_to(at(7.75, 6.));
        path.line_to(at(4., 9.75));
    })
}

fn chevron_down(mark: gpui::Rgba) -> gpui::Canvas<()> {
    stroke_icon(Some(mark), 12., 1.6, |path, x, y| {
        let at = |dx, dy| gpui::point(x + px(dx), y + px(dy));
        path.move_to(at(2.25, 4.));
        path.line_to(at(6., 7.75));
        path.line_to(at(9.75, 4.));
    })
}

fn window_glyph(glyph: WindowGlyph) -> gpui::Canvas<()> {
    stroke_icon(None, 16., 1.5, move |path, x, y| {
        let at = |dx, dy| gpui::point(x + px(dx), y + px(dy));
        match glyph {
            WindowGlyph::Minimize => {
                path.move_to(at(3., 8.));
                path.line_to(at(13., 8.));
            }
            WindowGlyph::Maximize => {
                path.move_to(at(3.25, 3.25));
                path.line_to(at(12.75, 3.25));
                path.line_to(at(12.75, 12.75));
                path.line_to(at(3.25, 12.75));
                path.close();
            }
            WindowGlyph::Restore => {
                path.move_to(at(5.5, 3.));
                path.line_to(at(13., 3.));
                path.line_to(at(13., 10.5));
                path.line_to(at(11.25, 10.5));
                path.move_to(at(3., 5.25));
                path.line_to(at(10.75, 5.25));
                path.line_to(at(10.75, 13.));
                path.line_to(at(3., 13.));
                path.close();
            }
            WindowGlyph::Close => {
                path.move_to(at(3.25, 3.25));
                path.line_to(at(12.75, 12.75));
                path.move_to(at(12.75, 3.25));
                path.line_to(at(3.25, 12.75));
            }
        }
    })
}

fn pulse_icon(mark: gpui::Rgba) -> gpui::Div {
    div()
        .w(px(14.))
        .h(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .child(div().w(px(2.)).h(px(5.)).rounded_full().bg(mark))
        .child(div().w(px(2.)).h(px(11.)).rounded_full().bg(mark))
        .child(div().w(px(2.)).h(px(7.)).rounded_full().bg(mark))
        .child(div().w(px(2.)).h(px(9.)).rounded_full().bg(mark))
}

fn plug_icon(mark: gpui::Rgba) -> gpui::Div {
    div()
        .size(px(14.))
        .relative()
        .child(div().absolute().left(px(3.)).top(px(4.)).w(px(8.)).h(px(6.)).rounded(px(2.)).border_1().border_color(mark))
        .child(div().absolute().left(px(5.)).top(px(1.)).w(px(1.)).h(px(4.)).bg(mark))
        .child(div().absolute().left(px(8.)).top(px(1.)).w(px(1.)).h(px(4.)).bg(mark))
        .child(div().absolute().left(px(6.)).top(px(9.)).w(px(2.)).h(px(4.)).rounded(px(1.)).bg(mark))
}

fn plus_icon(mark: gpui::Rgba) -> gpui::Div {
    div()
        .size(px(12.))
        .relative()
        .child(div().absolute().left(px(5.)).top(px(1.)).w(px(2.)).h(px(10.)).rounded_full().bg(mark))
        .child(div().absolute().left(px(1.)).top(px(5.)).w(px(10.)).h(px(2.)).rounded_full().bg(mark))
}

fn tab_color_nonce() -> u32 {
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u32)
        .unwrap_or(1);
    let mixed = tick.wrapping_mul(1664525).wrapping_add(1013904223);
    if mixed == 0 { 1 } else { mixed }
}

fn hue_color(hue: u32) -> u32 {
    let h = (hue % 360) as f32;
    let c = 0.95 * 0.75;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = 0.95 - c;
    let (r, g, b) = match hue % 360 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let channel = |value: f32| ((value + m) * 255.0).round() as u32;
    (channel(r) << 16) | (channel(g) << 8) | channel(b)
}

fn settings_path() -> PathBuf {
    let base = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    base.join("comet-serial-studio").join("settings.json")
}

#[cfg(test)]
mod tests {
    use super::{cache_log_layout, VISIBLE_LINE_CAP};
    use std::collections::HashMap;

    #[test]
    fn log_layout_cache_stays_bounded() {
        let mut layouts = HashMap::new();
        let mut unbounded_layouts = HashMap::new();
        let total_lines = VISIBLE_LINE_CAP * 10;
        for line_id in 0..total_lines {
            unbounded_layouts.insert(line_id as u64, line_id);
            cache_log_layout(&mut layouts, line_id as u64, line_id);
            assert!(layouts.len() <= VISIBLE_LINE_CAP);
        }
        let newest_id = (total_lines - 1) as u64;
        assert_eq!(unbounded_layouts.len(), total_lines);
        assert_eq!(layouts.len(), VISIBLE_LINE_CAP);
        assert_eq!(layouts.get(&newest_id), Some(&(total_lines - 1)));
    }
}

fn worker_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join("comet-serial-worker.exe")))
        .unwrap_or_else(|| PathBuf::from("comet-serial-worker.exe"))
}
