use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use comet_core::{
    normalize_hex, Axis, DeviceRecord, Filters, Frame, FrameParser, Layout, LogDir,
    LogLine, ParseEvent, PortTable, ReceiveEncoding, SerialConfig, SessionStore,
    Settings, SettingsStore, SplitDirection,
};
use comet_serial::{serial_ports, Modem, Reply, SerialHost, TcpConfig, TcpEvent, TcpHost, TcpRole};
use gpui::{
    deferred, div, list, prelude::*, px, rgb, rgba, svg, ClipboardItem,
    Context, Entity, FocusHandle, ListAlignment, ListState, MouseButton, ScrollHandle, SharedString, Window,
    WindowControlArea,
};
use gpui_ce_elements::editable_text::{text_area, text_input, EditableTextState, StringStorage, TextChanged};

use crate::theme::{self, Palette};

const BAUDS: &[u32] = &[9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];
const TITLE_CONTROL_SIZE: f32 = 32.;
const SEND_BUTTON_HEIGHT: f32 = 30.;
const LOG_TOOLBAR_BOTTOM_PADDING: f32 = 8.;
const PANEL_GAP: f32 = 4.;
const SPLIT_MIN_PANE_PX: f32 = 120.;
// 左右卡片栏与主日志框、主日志框与发送栏之间的距离。
const SIDE_GAP: f32 = 3.;
// 左右边卡片栏到窗口左右边框的距离。
const FRAME_PAD_X: f32 = 1.;
// 左右卡片栏与串口打印框离标题栏的顶部距离。
const FRAME_PAD_TOP: f32 = 4.;
// 卡片栏到窗口底边框的距离。
const FRAME_PAD_BOTTOM: f32 = 1.;
// 快捷指令表格列宽、表头高度与单元格内边距。
const QUICK_NAME_COL: f32 = 76.;
const QUICK_SEND_COL: f32 = 42.;
const QUICK_CELL_PAD_X: f32 = 8.;
const QUICK_TABLE_HEADER_H: f32 = 28.;
// 循环测试：默认总次数、最大次数、单条指令等待响应超时与右侧次数/停止控件宽度。
const LOOP_DEFAULT_TOTAL: u32 = 10;
const LOOP_MAX_TOTAL: u32 = 9999;
const LOOP_RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
const LOOP_COUNT_CONTROL_W: f32 = 52.;
// 快捷指令左键长按拖动：按住阈值与激活前允许的位移（超过则让位于输入框文字拖选）。
const QUICK_DRAG_HOLD: Duration = Duration::from_millis(220);
const QUICK_DRAG_CANCEL_DIST: f32 = 6.;
// 左侧卡片栏拖动调宽的上下限：最窄 268px（与默认宽度一致），最宽 420px。
const SIDE_MIN_WIDTH: f32 = 268.;
const SIDE_MAX_WIDTH: f32 = 420.;
// 右侧卡片栏（快捷指令 / 检查器）拖动调宽上下限，放宽上限便于展示长表格指令。
const RIGHT_MIN_WIDTH: f32 = 268.;
const RIGHT_MAX_WIDTH: f32 = 560.;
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
    TcpReady {
        session: String,
        path: String,
        created: bool,
        host: Option<TcpHost>,
        result: Result<(), String>,
        role: TcpRole,
        peer_host: String,
        peer_port: u16,
        name: String,
    },
    Export {
        text: String,
        path: Option<PathBuf>,
    },
}

enum LinkHost {
    Serial(SerialHost),
    Tcp(TcpHost),
}

impl LinkHost {
    fn write(&self, data: &[u8]) -> Result<(), String> {
        match self {
            Self::Serial(host) => host.write(data),
            Self::Tcp(host) => host.write(data),
        }
    }

    fn close(&self) {
        match self {
            Self::Serial(host) => {
                let _ = host.close();
            }
            Self::Tcp(host) => host.shutdown(),
        }
    }

    fn shutdown(&self) {
        match self {
            Self::Serial(host) => host.shutdown(),
            Self::Tcp(host) => host.shutdown(),
        }
    }

    fn signals(&self, dtr: bool, rts: bool) -> Result<Modem, String> {
        match self {
            Self::Serial(host) => host.signals(dtr, rts),
            Self::Tcp(_) => Ok(Modem { dtr, rts, dsr: false, cts: false, dcd: false }),
        }
    }
}

struct Link {
    host: LinkHost,
    parser: FrameParser,
    path: String,
}

struct PaneUi {
    hex: bool,
    show_ts: bool,
    auto_scroll: bool,
    filters: Filters,
}

struct LogList {
    state: ListState,
    focus: FocusHandle,
    session: Option<String>,
    ids: Rc<[u64]>,
}

impl LogList {
    fn sync(&mut self, session: Option<&str>, lines: &[LogLine], ui: &PaneUi) {
        let ids = lines.iter().filter(|line| filter_on(&ui.filters, line.dir)).map(|line| line.id);
        let same_session = self.session.as_deref() == session;
        if same_session && self.ids.iter().copied().eq(ids.clone()) {
            return;
        }

        let ids: Rc<[u64]> = ids.collect();
        let removed = ids.first().map_or(self.ids.len(), |first| self.ids.partition_point(|id| id < first));
        let retained = &self.ids[removed..];
        if same_session && !retained.is_empty() && ids.starts_with(retained) {
            if removed > 0 {
                self.state.splice(0..removed, 0);
            }
            if ids.len() > retained.len() {
                self.state.splice(retained.len()..retained.len(), ids.len() - retained.len());
            }
        } else {
            self.state.reset(ids.len());
        }
        if ui.auto_scroll && !ids.is_empty() {
            self.state.scroll_to_end();
        }
        self.session = session.map(str::to_owned);
        self.ids = ids;
    }
}

struct PaneSend {
    input: Entity<EditableTextState>,
    _subscription: gpui::Subscription,
}

#[derive(Clone)]
struct SplitDrag {
    path: Vec<usize>,
    axis: Axis,
    left_index: usize,
    start_pos: f32,
    available_span: f32,
    start_left_weight: f32,
    start_pair_total: f32,
}

#[derive(Clone)]
struct QuickDrag {
    row_id: String,
    start_pos: (f32, f32),
    pressed_at: Instant,
    active: bool,
    target_id: Option<String>,
}

struct QuickRow {
    id: String,
    label: Entity<EditableTextState>,
    input: Entity<EditableTextState>,
    _label_sub: gpui::Subscription,
    _input_sub: gpui::Subscription,
}

#[derive(Debug, PartialEq, Eq)]
enum LoopStep {
    Send { round: u32, cmd: String },
    Complete { total: u32 },
}

struct LoopTest {
    session: String,
    commands: Vec<String>,
    total: u32,
    round: u32,
    index: usize,
    sent_at: Instant,
    awaiting_rx: bool,
}

impl LoopTest {
    fn new(session: String, commands: Vec<String>, total: u32, now: Instant) -> Self {
        Self {
            session,
            commands,
            total,
            round: 1,
            index: 0,
            sent_at: now,
            awaiting_rx: true,
        }
    }

    fn current_cmd(&self) -> &str {
        self.commands.get(self.index).map(String::as_str).unwrap_or("")
    }

    fn advance(&mut self) -> LoopStep {
        if self.index + 1 < self.commands.len() {
            self.index += 1;
            LoopStep::Send { round: self.round, cmd: self.commands[self.index].clone() }
        } else if self.round < self.total {
            self.round += 1;
            self.index = 0;
            LoopStep::Send { round: self.round, cmd: self.commands[0].clone() }
        } else {
            LoopStep::Complete { total: self.total }
        }
    }

    fn is_timed_out(&self, now: Instant, timeout: Duration) -> bool {
        self.awaiting_rx && now.saturating_duration_since(self.sent_at) >= timeout
    }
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
    /// 侧边栏当前显示 TCP 连接，而不是串口设备列表。
    side_tcp: bool,
    /// 左侧卡片栏拖动调宽中：记录按下时的指针 x 与起始宽度。
    side_drag: Option<(f32, f32)>,
    /// 右侧卡片栏拖动调宽中：记录按下时的指针 x 与起始宽度。
    right_drag: Option<(f32, f32)>,
    /// 分栏容器各子窗格的权重（按树路径存储，拖动分隔条时同步增减相邻窗格）。
    split_ratios: HashMap<Vec<usize>, Vec<f32>>,
    split_drag: Option<SplitDrag>,
    split_bounds: Rc<RefCell<HashMap<Vec<usize>, (f32, f32)>>>,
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
    sends: HashMap<u64, PaneSend>,
    draft: bool,
    nav_hidden: bool,
    insp_hidden: bool,
    send_hidden: bool,
    quick_open: bool,
    quick_add_anchor: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    quick_rows: Vec<QuickRow>,
    quick_selected: HashSet<String>,
    quick_anchor: Option<String>,
    quick_drag: Option<QuickDrag>,
    quick_row_bounds: Rc<RefCell<Vec<(String, f32, f32)>>>,
    quick_reflowing: bool,
    loop_total_input: Entity<EditableTextState>,
    loop_test: Option<LoopTest>,
    loop_done: u32,
    themes_open: bool,
    font_open: bool,
    menu: Option<(gpui::Pixels, gpui::Pixels, String)>,
    picker: Option<Picker>,
    port_names: Vec<String>,
    form: SerialConfig,
    device_name: Entity<EditableTextState>,
    search: Entity<EditableTextState>,
    tcp_role: TcpRole,
    tcp_host: Entity<EditableTextState>,
    tcp_port: Entity<EditableTextState>,
    tcp_hosts: Vec<String>,
    toast: String,
    // 上一次轮询看到的提示内容与出现时间，用于提示 2 秒后自动关闭。
    toast_seen: String,
    toast_at: Instant,
    // 日志文本选区（鼠标拖选日志行，Ctrl+C 复制）。
    log_sel: Option<LogSelection>,
    busy: bool,
    frame: Option<Frame>,
    modem: Modem,
    logs: HashMap<u64, LogList>,
    last_timer: Instant,
    last_tick: Instant,
    _subs: Vec<gpui::Subscription>,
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
    TcpHost,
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

    fn range_in(&self, line_id: u64, message: &str) -> Option<std::ops::Range<usize>> {
        let (lo, hi) = self.ordered();
        if !(lo.line_id..=hi.line_id).contains(&line_id) {
            return None;
        }
        let start = if line_id == lo.line_id { clamp_byte(message, lo.byte) } else { 0 };
        let end = if line_id == hi.line_id { clamp_byte(message, hi.byte) } else { message.len() };
        Some(start..end)
    }

    fn selected_text(&self, lines: &[LogLine], filters: &Filters) -> Option<(String, usize)> {
        let mut text = String::new();
        let mut rows = 0;
        for line in lines {
            if !filter_on(filters, line.dir) {
                continue;
            }
            let message = line.text.trim();
            let Some(range) = self.range_in(line.id, message) else { continue };
            if rows > 0 {
                text.push('\n');
            }
            text.push_str(&message[range]);
            rows += 1;
        }
        (!text.is_empty()).then_some((text, rows))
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

impl LogRowLayout {
    fn hit(&self, line_id: u64, pos: gpui::Point<gpui::Pixels>) -> TextPoint {
        let byte = match self.shaped.closest_byte_index_for_pixel_point(pos - self.origin, self.line_height) {
            Ok(index) | Err(index) => index,
        };
        TextPoint { line_id, byte: clamp_byte(&self.shaped.text, byte) }
    }
}

impl Studio {
    fn pane_send(cx: &mut Context<Self>) -> PaneSend {
        let input = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let subscription = cx.subscribe(&input, |studio, _, _: &TextChanged, cx| {
            studio.log_sel = None;
            cx.notify();
        });
        PaneSend { input, _subscription: subscription }
    }

    fn quick_row(cx: &mut Context<Self>, id: String, label_text: &str, cmd: &str, font_size: f32) -> QuickRow {
        let label = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let clean_label = quick_logical(label_text);
        if !clean_label.is_empty() {
            label.update(cx, |state, cx| state.emplace(&clean_label, cx));
        }
        let input = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let logical = quick_logical(cmd);
        if !logical.is_empty() {
            input.update(cx, |state, cx| state.emplace(&logical, cx));
        }
        let _ = font_size;
        let label_sel_id = id.clone();
        let label_sub = cx.subscribe(&label, move |studio, _, _: &TextChanged, cx| {
            if studio.quick_reflowing {
                return;
            }
            studio.select_quick_row(&label_sel_id, false);
            studio.sync_quick_commands(cx);
            cx.notify();
        });
        let input_sel_id = id.clone();
        let input_sub = cx.subscribe(&input, move |studio, _, _: &TextChanged, cx| {
            if studio.quick_reflowing {
                return;
            }
            studio.select_quick_row(&input_sel_id, false);
            studio.sync_quick_commands(cx);
            cx.notify();
        });
        QuickRow { id, label, input, _label_sub: label_sub, _input_sub: input_sub }
    }

    fn quick_rows_from(cx: &mut Context<Self>, commands: &[comet_core::QuickCommand], font_size: f32) -> Vec<QuickRow> {
        // 只还原填过名称或指令的行；完全空的行不保留，需要新增时点「添加一行」。
        let rows: Vec<_> = commands
            .iter()
            .filter(|command| quick_cmd_filled(&command.cmd) || quick_cmd_filled(&command.label))
            .map(|command| Self::quick_row(cx, command.id.clone(), &command.label, &command.cmd, font_size))
            .collect();
        if rows.is_empty() {
            return vec![Self::quick_row(cx, "q1".into(), "", "", font_size)];
        }
        rows
    }

    fn next_quick_id(&self) -> String {
        let mut n = self.quick_rows.len() + 1;
        loop {
            let id = format!("q{n}");
            if !self.quick_rows.iter().any(|row| row.id == id) {
                return id;
            }
            n += 1;
        }
    }

    fn sync_quick_commands(&mut self, cx: &gpui::App) {
        // 只保存填写了名称或指令的行：完全空的行不写入配置，下次打开应用时不会再出现。
        self.settings.quick_commands = self.quick_rows.iter().filter_map(|row| {
            let label = quick_logical(row.label.read(cx).as_str());
            let cmd = quick_logical(row.input.read(cx).as_str());
            if !quick_cmd_filled(&cmd) && !quick_cmd_filled(&label) {
                return None;
            }
            Some(comet_core::QuickCommand { id: row.id.clone(), label, cmd })
        }).collect();
        self.save();
    }

    fn select_quick_row(&mut self, id: &str, shift: bool) -> bool {
        let ids: Vec<&str> = self.quick_rows.iter().map(|row| row.id.as_str()).collect();
        let next = if shift {
            quick_selection_range(&ids, self.quick_anchor.as_deref(), id)
        } else {
            let mut single = HashSet::new();
            single.insert(id.to_owned());
            single
        };
        let next_anchor = if shift && self.quick_anchor.as_deref().is_some_and(|anchor| ids.contains(&anchor)) {
            self.quick_anchor.clone()
        } else {
            Some(id.to_owned())
        };
        let changed = self.quick_selected != next || self.quick_anchor != next_anchor;
        self.quick_selected = next;
        self.quick_anchor = next_anchor;
        changed
    }

    fn add_quick_row(&mut self, cx: &mut Context<Self>) {
        let id = self.next_quick_id();
        self.quick_rows.push(Self::quick_row(cx, id.clone(), "", "", self.settings.font_size as f32));
        self.select_quick_row(&id, false);
        self.sync_quick_commands(cx);
    }

    fn remove_selected_quick_rows(&mut self, cx: &mut Context<Self>) -> bool {
        let active: HashSet<String> = self
            .quick_rows
            .iter()
            .filter(|row| self.quick_selected.contains(&row.id))
            .map(|row| row.id.clone())
            .collect();
        if active.is_empty() {
            return false;
        }
        let ids: Vec<&str> = self.quick_rows.iter().map(|row| row.id.as_str()).collect();
        let next_id = next_quick_selection_after_delete(&ids, &active);
        self.quick_rows.retain(|row| !active.contains(&row.id));
        self.quick_selected.clear();
        if let Some(id) = next_id {
            self.quick_selected.insert(id.clone());
            self.quick_anchor = Some(id);
        } else {
            self.quick_anchor = None;
        }
        self.sync_quick_commands(cx);
        true
    }

    fn reflow_quick_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let font = theme::font_family(&self.settings.font);
        let font_size = self.settings.font_size as f32;
        let text_width = self.quick_data_text_width();
        let inputs: Vec<_> = self.quick_rows.iter().map(|row| row.input.clone()).collect();
        for input in inputs {
            let wrapped = wrap_quick_command(window, &quick_logical(input.read(cx).as_str()), font, font_size, text_width);
            if input.read(cx).as_str() == wrapped {
                continue;
            }
            self.quick_reflowing = true;
            input.update(cx, |state, cx| {
                state.emplace(&wrapped, cx);
                state.move_to(wrapped.len(), cx);
            });
            self.quick_reflowing = false;
        }
    }

    fn clear_quick_selection(&mut self) -> bool {
        if self.quick_selected.is_empty() && self.quick_anchor.is_none() {
            return false;
        }
        self.quick_selected.clear();
        self.quick_anchor = None;
        true
    }

    fn start_loop_test(&mut self, cx: &mut Context<Self>) {
        if self.loop_test.is_some() {
            return;
        }
        let Some(session) = self.focused_session() else {
            self.toast = "请先连接设备后再开始循环测试".into();
            return;
        };
        if !self.links.contains_key(&session) {
            self.toast = "当前会话未连接，无法开始循环测试".into();
            return;
        }
        let commands: Vec<String> = self
            .quick_rows
            .iter()
            .filter(|row| self.quick_selected.contains(&row.id))
            .map(|row| quick_logical(row.input.read(cx).as_str()))
            .filter(|cmd| quick_cmd_filled(cmd))
            .collect();
        if commands.is_empty() {
            self.toast = "请先选中要循环测试的指令".into();
            return;
        }
        let Some(total) = parse_loop_total(self.loop_total_input.read(cx).as_str()) else {
            self.toast = format!("循环次数需为 1–{LOOP_MAX_TOTAL} 的整数");
            return;
        };
        let first = commands[0].clone();
        if let Err(error) = self.send_text_to(&session, &first, true) {
            self.toast = format!("循环测试启动失败 · {error}");
            return;
        }
        self.loop_done = 0;
        self.loop_test = Some(LoopTest::new(session.clone(), commands, total, Instant::now()));
        self.sessions.add_line(&session, LogDir::Sys, format!("开始循环测试 (1/{total})"), 0);
        self.toast = format!("循环测试已开始 (1/{total})");
    }

    fn stop_loop_test(&mut self, reason: Option<String>) {
        let Some(state) = self.loop_test.take() else {
            return;
        };
        self.loop_done = state.round.saturating_sub(1);
        let msg = match reason {
            Some(detail) => format!("循环测试已停止 · {detail}"),
            None => format!("循环测试已停止 ({}/{})", self.loop_done, state.total),
        };
        if self.sessions.name(&state.session).is_some() {
            self.sessions.add_line(&state.session, LogDir::Sys, msg.clone(), 0);
        }
        self.toast = msg;
    }

    fn handle_loop_rx(&mut self, session: &str) -> bool {
        let matches = self
            .loop_test
            .as_ref()
            .is_some_and(|state| state.session == session && state.awaiting_rx);
        if !matches {
            return false;
        }
        let (target_session, step, prev_round, total) = {
            let Some(state) = self.loop_test.as_mut() else { return false };
            state.awaiting_rx = false;
            let prev_round = state.round;
            let total = state.total;
            let target_session = state.session.clone();
            let step = state.advance();
            (target_session, step, prev_round, total)
        };
        match step {
            LoopStep::Send { round, cmd } => {
                if let Err(error) = self.send_text_to(&target_session, &cmd, true) {
                    self.stop_loop_test(Some(error));
                } else if let Some(state) = self.loop_test.as_mut() {
                    state.sent_at = Instant::now();
                    state.awaiting_rx = true;
                    if round != prev_round {
                        self.loop_done = prev_round;
                    }
                }
                let _ = total;
            }
            LoopStep::Complete { total } => {
                self.loop_test = None;
                self.loop_done = total;
                let msg = format!("循环测试已完成 ({total}/{total})");
                if self.sessions.name(&target_session).is_some() {
                    self.sessions.add_line(&target_session, LogDir::Sys, msg.clone(), 0);
                }
                self.toast = msg;
            }
        }
        true
    }

    fn check_loop_timeout(&mut self) -> bool {
        let timed_out = self
            .loop_test
            .as_ref()
            .filter(|state| state.is_timed_out(Instant::now(), LOOP_RESPONSE_TIMEOUT))
            .map(|state| (state.round, state.total, state.current_cmd().to_owned()));
        let Some((round, total, cmd)) = timed_out else {
            return false;
        };
        self.stop_loop_test(Some(format!(
            "第 {round}/{total} 轮等待响应超时（>{}s）：{cmd}",
            LOOP_RESPONSE_TIMEOUT.as_secs()
        )));
        true
    }

    fn finish_quick_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.quick_drag.take() else {
            return;
        };
        if !drag.active {
            return;
        }
        let Some(target_id) = drag.target_id else {
            return;
        };
        let ids: Vec<&str> = self.quick_rows.iter().map(|row| row.id.as_str()).collect();
        let Some((from, to)) = move_quick_index(&ids, &drag.row_id, &target_id) else {
            return;
        };
        let row = self.quick_rows.remove(from);
        self.quick_rows.insert(to, row);
        self.select_quick_row(&drag.row_id, false);
        self.sync_quick_commands(cx);
    }

    fn quick_panel(&self, theme: &Palette, window: &mut Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let panel_width = self.right_width();
        let data_col_width = self.quick_data_col_width();
        let data_text_width = self.quick_data_text_width();
        self.quick_row_bounds.borrow_mut().clear();
        let drag_state = self.quick_drag.as_ref().filter(|drag| drag.active).cloned();
        let drag_index = drag_state
            .as_ref()
            .and_then(|drag| self.quick_rows.iter().position(|row| row.id == drag.row_id));
        let header = div()
            .w_full()
            .h(px(QUICK_TABLE_HEADER_H))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(theme.bg2))
            .rounded_t(px(9.))
            .border_b_1()
            .border_color(rgba(theme.line))
            .text_size(px(11.5))
            .text_color(rgb(theme.t2))
            .font_family("Microsoft YaHei")
            .child(
                div()
                    .w(px(QUICK_NAME_COL))
                    .h_full()
                    .flex_none()
                    .px(px(QUICK_CELL_PAD_X))
                    .flex()
                    .items_center()
                    .border_r_1()
                    .border_color(rgba(theme.line))
                    .child("名称"),
            )
            .child(
                div()
                    .w(px(data_col_width))
                    .h_full()
                    .flex_1()
                    .min_w(px(0.))
                    .px(px(QUICK_CELL_PAD_X))
                    .flex()
                    .items_center()
                    .border_r_1()
                    .border_color(rgba(theme.line))
                    .child("数据"),
            )
            .child(
                div()
                    .w(px(QUICK_SEND_COL))
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("发送"),
            );

        let mut rows_body = div()
            .id("quick-command-list")
            .w_full()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col();

        let font = theme::font_family(&self.settings.font);
        let font_size = self.settings.font_size as f32;
        let line_height = (font_size * 1.5).max(20.);
        let row_count = self.quick_rows.len();
        if row_count == 0 {
            rows_body = rows_body.child(
                div()
                    .w_full()
                    .h(px(48.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_b_1()
                    .border_color(rgba(theme.line))
                    .text_size(px(12.))
                    .text_color(rgb(theme.t3))
                    .font_family("Microsoft YaHei")
                    .child("暂无指令，点击「添加一行」新增"),
            );
        }
        for (index, row) in self.quick_rows.iter().enumerate() {
            let selected = self.quick_selected.contains(&row.id);
            let wrapped = wrap_quick_command(window, &quick_logical(row.input.read(cx).as_str()), font, font_size, data_text_width);
            let lines = wrapped.split('\n').count().max(1) as f32;
            let row_height = (16. + lines * line_height).max(36.);
            let has_label = quick_cmd_filled(row.label.read(cx).as_str());
            let has_cmd = quick_cmd_filled(row.input.read(cx).as_str());
            let input = row.input.clone();
            let send_btn = div()
                .id(SharedString::from(format!("quick-send-{}", row.id)))
                .w(px(QUICK_SEND_COL))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(rgb(if has_cmd { theme.acc } else { theme.t3 }))
                .hover(|style| style.bg(rgb(theme.bg3)).text_color(rgb(theme.t1)))
                .child(bolt_icon(
                    rgb(if has_cmd { theme.acc } else { theme.t3 }),
                    rgb(theme.t1),
                ))
                .on_mouse_down(MouseButton::Left, cx.listener(|studio, _, _, cx| {
                    studio.quick_drag = None;
                    cx.stop_propagation();
                }))
                .on_click(cx.listener(move |studio, _, _, cx| {
                    let cmd = quick_logical(input.read(cx).as_str());
                    if quick_cmd_filled(&cmd) {
                        studio.send_text(&cmd);
                    } else {
                        studio.toast = "快捷指令为空".into();
                    }
                    cx.notify();
                }));

            let row_sel_id = row.id.clone();
            let row_drag_id = row.id.clone();
            let row_bound_id = row.id.clone();
            let row_bounds = self.quick_row_bounds.clone();
            let name_sel_id = row.id.clone();
            let data_sel_id = row.id.clone();
            let is_dragging_self = drag_state.as_ref().is_some_and(|drag| drag.row_id == row.id);
            let drop_marker = drag_state.as_ref().zip(drag_index).and_then(|(drag, from_idx)| {
                if drag.target_id.as_deref() == Some(row.id.as_str()) && drag.row_id != row.id {
                    Some(from_idx > index)
                } else {
                    None
                }
            });
            let mut row_el = div()
                .id(SharedString::from(format!("quick-row-{}", row.id)))
                .relative()
                .w_full()
                .h(px(row_height))
                .flex_none()
                .flex()
                .items_stretch()
                .border_b_1()
                .border_color(rgba(theme.line))
                .when(is_dragging_self, |r| {
                    r.cursor_grabbing()
                        .bg(rgba((theme.acc << 8) | 0x28))
                        .opacity(0.75)
                })
                .when(!is_dragging_self && selected, |r| {
                    r.bg(rgba((theme.acc << 8) | 0x1A))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(rgb(theme.acc)),
                        )
                })
                .when(!is_dragging_self && !selected, |r| {
                    r.bg(rgb(theme.bg0)).hover(|style| style.bg(rgb(theme.bg1)))
                })
                .when_some(drop_marker, |r, on_top| {
                    r.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(rgb(theme.acc))
                            .when(on_top, |bar| bar.top_0())
                            .when(!on_top, |bar| bar.bottom_0()),
                    )
                })
                .capture_any_mouse_down(cx.listener(move |studio, event: &gpui::MouseDownEvent, _, _| {
                    if event.button != MouseButton::Left
                        || event.modifiers.shift
                        || studio.quick_rows.len() <= 1
                    {
                        return;
                    }
                    // 不阻断冒泡，普通短按仍正常选中与编辑；长按超过阈值后由 poll 激活拖动。
                    studio.quick_drag = Some(QuickDrag {
                        row_id: row_drag_id.clone(),
                        start_pos: (event.position.x.as_f32(), event.position.y.as_f32()),
                        pressed_at: Instant::now(),
                        active: false,
                        target_id: Some(row_drag_id.clone()),
                    });
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(move |studio, event: &gpui::MouseDownEvent, _, cx| {
                    if studio.select_quick_row(&row_sel_id, event.modifiers.shift) {
                        cx.notify();
                    }
                }))
                .on_prepaint(move |layout, _, _| {
                    row_bounds.borrow_mut().push((
                        row_bound_id.clone(),
                        layout.bounds.top().as_f32(),
                        layout.bounds.bottom().as_f32(),
                    ));
                });

            row_el = row_el
                .child(
                    div()
                        .relative()
                        .w(px(QUICK_NAME_COL))
                        .h_full()
                        .flex_none()
                        .flex()
                        .items_center()
                        .border_r_1()
                        .border_color(rgba(theme.line))
                        .capture_any_mouse_down(cx.listener(move |studio, event: &gpui::MouseDownEvent, _, cx| {
                            if event.button != MouseButton::Left {
                                return;
                            }
                            let range_select = event.modifiers.shift
                                && studio.quick_anchor.as_deref().is_some_and(|anchor| anchor != name_sel_id.as_str());
                            if range_select {
                                // Shift+点击其他行用于范围多选，阻止目标输入框抢占焦点做字词选区。
                                cx.stop_propagation();
                            }
                            if studio.select_quick_row(&name_sel_id, event.modifiers.shift) {
                                cx.notify();
                            }
                        }))
                        .when(!has_label, |cell| {
                            cell.child(
                                div()
                                    .absolute()
                                    .left(px(QUICK_CELL_PAD_X + 1.))
                                    .whitespace(gpui::WhiteSpace::Nowrap)
                                    .font_family("Microsoft YaHei")
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(rgb(theme.t3))
                                    .child("名称"),
                            )
                        })
                        .child(
                            text_input(SharedString::from(format!("quick-label-{}", row.id)))
                                .state(row.label.downgrade())
                                .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                                .w_full()
                                .h(px(32.))
                                .px(px(QUICK_CELL_PAD_X))
                                .py(px(7.))
                                .font_family("Microsoft YaHei")
                                .text_size(px(12.))
                                .line_height(px(18.))
                                .whitespace(gpui::WhiteSpace::Nowrap)
                                .overflow_hidden(),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .border_r_1()
                        .border_color(rgba(theme.line))
                        .capture_any_mouse_down(cx.listener(move |studio, event: &gpui::MouseDownEvent, _, cx| {
                            if event.button != MouseButton::Left {
                                return;
                            }
                            let range_select = event.modifiers.shift
                                && studio.quick_anchor.as_deref().is_some_and(|anchor| anchor != data_sel_id.as_str());
                            if range_select {
                                cx.stop_propagation();
                            }
                            if studio.select_quick_row(&data_sel_id, event.modifiers.shift) {
                                cx.notify();
                            }
                        }))
                        .when(!has_cmd, |cell| {
                            cell.child(
                                div()
                                    .absolute()
                                    .left(px(QUICK_CELL_PAD_X + 1.))
                                    .top(px(8.))
                                    .whitespace(gpui::WhiteSpace::Nowrap)
                                    .text_size(px(font_size))
                                    .line_height(px(line_height))
                                    .text_color(rgb(theme.t3))
                                    .child("输入指令"),
                            )
                        })
                        .child(
                            text_area(SharedString::from(format!("quick-cmd-{}", row.id)))
                                .state(row.input.downgrade())
                                .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                                .w(px(data_text_width))
                                .h_full()
                                .px(px(QUICK_CELL_PAD_X))
                                .font_family(font)
                                .text_size(px(font_size))
                                .line_height(px(line_height))
                                .py(px(8.))
                                .whitespace(gpui::WhiteSpace::Normal),
                        ),
                )
                .child(send_btn);

            rows_body = rows_body.child(row_el);
        }

        let table = div()
            .id("quick-table")
            .w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .rounded_t(px(9.))
            .bg(rgb(theme.bg0))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(rows_body);

        let list = div()
            .id("quick-panel-space")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, cx.listener(|studio, _, _, cx| {
                if studio.clear_quick_selection() {
                    cx.notify();
                }
            }))
            .child(table);

        let running_loop = self.loop_test.as_ref().map(|state| (state.round, state.total));
        let parsed_total = parse_loop_total(self.loop_total_input.read(cx).as_str());
        let connected = self.focused_session().is_some_and(|session| self.links.contains_key(&session));
        let has_command = self.quick_rows.iter().any(|row| {
            self.quick_selected.contains(&row.id) && quick_cmd_filled(row.input.read(cx).as_str())
        });
        let can_start_loop = running_loop.is_none() && connected && has_command && parsed_total.is_some();
        let (loop_current, loop_total_shown) = match running_loop {
            Some((round, total)) => (round, total),
            None => {
                let total = parsed_total.unwrap_or(0);
                (self.loop_done.min(total), total)
            }
        };
        let loop_label = format!("循环测试 {loop_current}/{loop_total_shown}");
        let (loop_bg, loop_border, loop_divider, loop_text) = if running_loop.is_some() {
            (rgba((theme.acc << 8) | 0x22), rgba((theme.acc << 8) | 0x88), rgba((theme.acc << 8) | 0x55), rgb(theme.acc))
        } else if can_start_loop {
            (rgba((theme.acc << 8) | 0x16), rgba((theme.acc << 8) | 0x55), rgba((theme.acc << 8) | 0x44), rgb(theme.acc))
        } else if parsed_total.is_none() {
            (rgba((theme.err << 8) | 0x10), rgba((theme.err << 8) | 0x88), rgba((theme.err << 8) | 0x44), rgb(theme.t3))
        } else {
            (rgb(theme.bg2).into(), rgba(theme.line), rgba(theme.line), rgb(theme.t3))
        };
        let loop_btn = div()
            .id("quick-loop-test")
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .font_family("Microsoft YaHei")
            .text_size(px(12.))
            .line_height(px(20.))
            .whitespace(gpui::WhiteSpace::Nowrap)
            .text_color(loop_text)
            .border_r_1()
            .border_color(loop_divider)
            .when(can_start_loop, |btn| {
                btn.cursor_pointer()
                    .hover(|style| style.bg(rgba((theme.acc << 8) | 0x26)))
            })
            .child(loop_icon(loop_text, loop_text, 13.))
            .child(loop_label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |studio, _, _, cx| {
                if !can_start_loop {
                    return;
                }
                studio.start_loop_test(cx);
                cx.notify();
            }));

        let loop_side = if running_loop.is_some() {
            div()
                .id("quick-loop-stop")
                .w(px(LOOP_COUNT_CONTROL_W))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(rgb(theme.err))
                .font_family("Microsoft YaHei")
                .text_size(px(12.))
                .line_height(px(20.))
                .whitespace(gpui::WhiteSpace::Nowrap)
                .hover(|style| style.bg(rgba((theme.err << 8) | 0x24)))
                .child("停止")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|studio, _, _, cx| {
                    studio.stop_loop_test(None);
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div()
                .w(px(LOOP_COUNT_CONTROL_W))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    text_input("quick-loop-total")
                        .state(self.loop_total_input.downgrade())
                        .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                        .w_full()
                        .h(px(24.))
                        .pl(px(10.))
                        .pr(px(6.))
                        .py(px(4.))
                        .text_color(if parsed_total.is_some() { rgb(theme.t1) } else { rgb(theme.err) })
                        .font_family(font)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .whitespace(gpui::WhiteSpace::Nowrap)
                        .overflow_hidden(),
                )
                .into_any_element()
        };

        let selected_count = self
            .quick_rows
            .iter()
            .filter(|row| self.quick_selected.contains(&row.id))
            .count();
        let has_selection = selected_count > 0;
        let delete_label = if selected_count > 1 {
            format!("删除选中 ({selected_count})")
        } else {
            "删除选中".to_owned()
        };
        let delete_btn = div()
            .id("quick-delete-selected")
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(px(6.))
            .font_family("Microsoft YaHei")
            .text_size(px(12.))
            .line_height(px(20.))
            .whitespace(gpui::WhiteSpace::Nowrap)
            .border_1()
            .when(has_selection, |btn| {
                btn.cursor_pointer()
                    .bg(rgba((theme.err << 8) | 0x1A))
                    .border_color(rgba((theme.err << 8) | 0x66))
                    .text_color(rgb(theme.err))
                    .hover(|style| {
                        style
                            .bg(rgba((theme.err << 8) | 0x29))
                            .border_color(rgba((theme.err << 8) | 0x99))
                    })
                    .child(bin_icon(rgb(theme.err), rgb(theme.err), 13.))
            })
            .when(!has_selection, |btn| {
                btn.bg(rgb(theme.bg2))
                    .border_color(rgba(theme.line))
                    .text_color(rgb(theme.t3))
                    .child(bin_icon(rgb(theme.t3), rgb(theme.t3), 13.))
            })
            .child(delete_label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|studio, _, _, cx| {
                if !studio.remove_selected_quick_rows(cx) {
                    studio.toast = "请先选中要删除的指令".into();
                }
                cx.notify();
            }));

        let add_row = div()
            .id("quick-add-row")
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .font_family("Microsoft YaHei")
            .text_size(px(12.))
            .line_height(px(20.))
            .whitespace(gpui::WhiteSpace::Nowrap)
            .bg(rgb(theme.bg3))
            .text_color(rgb(theme.t1))
            .hover(|style| style.bg(rgb(theme.bg2)))
            .child(plus_icon(rgb(theme.t1)))
            .child("添加一行")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|studio, _, _, cx| {
                studio.add_quick_row(cx);
                cx.notify();
            }));
        let quick_add_anchor = self.quick_add_anchor.clone();
        let content_bottom = Rc::new(Cell::new(px(0.)));
        let panel_content_bottom = content_bottom.clone();
        let content = gpui::container_query(move |_, _, _| {
            // 按钮高度固定保持与快捷栏图标按钮一致（32px），不随底部发送按钮缩小；
            // 底边距仍对齐基准按钮底边。
            let button_height = px(TITLE_CONTROL_SIZE);
            let bottom_padding = quick_add_anchor.get().map_or(
                px(LOG_TOOLBAR_BOTTOM_PADDING),
                |anchor| (content_bottom.get() - anchor.bottom()).max(px(0.)),
            );
            let loop_row = div()
                .w_full()
                .h(button_height)
                .flex_none()
                .flex()
                .items_stretch()
                .rounded(px(6.))
                .overflow_hidden()
                .bg(loop_bg)
                .border_1()
                .border_color(loop_border)
                .child(loop_btn)
                .child(loop_side);
            let action_row = div()
                .w_full()
                .h(button_height)
                .flex_none()
                .flex()
                .items_stretch()
                .gap(px(8.))
                .child(delete_btn)
                .child(add_row);
            div().size_full().flex().flex_col()
                .child(list)
                .child(
                    div()
                        .flex_none()
                        .px(px(12.))
                        .mt(px(12.))
                        .mb(bottom_padding)
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(loop_row)
                        .child(action_row),
                )
        }).flex_1().min_h(px(0.));
        side_panel(theme, panel_width)
            .id("quick-panel")
            .flex_col()
            .on_key_down(cx.listener(|studio, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key.eq_ignore_ascii_case("escape")
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt
                    && studio.clear_quick_selection()
                {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div().id("quick-panel-content").flex().flex_col().flex_1().min_h(px(0.))
                    .on_prepaint(move |layout, _, _| {
                        panel_content_bottom.set(layout.bounds.bottom());
                    })
                    .child(content),
            )
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let path = settings_path();
        let store = SettingsStore::load(&path);
        // 启动时清掉配置里遗留的空快捷指令（旧版本会把空输入框一并保存）。
        let mut settings = store.get();
        settings.quick_commands.retain(|command| quick_cmd_filled(&command.cmd) || quick_cmd_filled(&command.label));
        let load_warning = store.load_warning().unwrap_or_default().to_owned();
        let device_name = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let search = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let tcp_host = cx.new(|cx| {
            let mut state = EditableTextState::new(StringStorage::default(), cx);
            state.emplace("127.0.0.1", cx);
            state
        });
        let tcp_port = cx.new(|cx| {
            let mut state = EditableTextState::new(StringStorage::default(), cx);
            state.emplace("9000", cx);
            state
        });
        let loop_total_input = cx.new(|cx| {
            let mut state = EditableTextState::new(StringStorage::default(), cx);
            state.emplace(&LOOP_DEFAULT_TOTAL.to_string(), cx);
            state
        });
        let sends = HashMap::from([(1, Self::pane_send(cx))]);
        let quick_rows = Self::quick_rows_from(cx, &settings.quick_commands, settings.font_size as f32);
        let subs = vec![
            cx.subscribe(&device_name, |studio, _, _: &TextChanged, cx| {
                studio.log_sel = None;
                cx.notify();
            }),
            cx.subscribe(&search, |studio, _, _: &TextChanged, cx| {
                studio.log_sel = None;
                cx.notify();
            }),
            cx.subscribe(&loop_total_input, |studio, _, _: &TextChanged, cx| {
                if studio.loop_test.is_none() {
                    studio.loop_done = 0;
                }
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
            quick_open: false,
            quick_add_anchor: Rc::default(),
            quick_rows,
            quick_selected: HashSet::new(),
            quick_anchor: None,
            quick_drag: None,
            quick_row_bounds: Rc::default(),
            quick_reflowing: false,
            loop_total_input,
            loop_test: None,
            loop_done: 0,
            font_open: !settings.font_collapsed,
            store,
            settings,
            sessions: SessionStore::new(),
            ports: PortTable::default(),
            links: HashMap::new(),
            bindings: HashMap::new(),
            sel_device: None,
            side_settings: false,
            side_tcp: false,
            side_drag: None,
            right_drag: None,
            split_ratios: HashMap::new(),
            split_drag: None,
            split_bounds: Rc::default(),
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
            tcp_role: TcpRole::Client,
            tcp_host,
            tcp_port,
            tcp_hosts: detected_tcp_hosts(TcpRole::Client),
            toast: load_warning,
            toast_seen: String::new(),
            toast_at: Instant::now(),
            log_sel: None,
            busy: false,
            frame: None,
            modem: Modem { dtr: true, rts: false, dsr: false, cts: false, dcd: false },
            logs: HashMap::new(),
            last_timer: Instant::now(),
            last_tick: Instant::now(),
            _subs: subs,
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
                            self.links.insert(session.clone(), Link { host: LinkHost::Serial(host), parser: FrameParser::new(), path: path.clone() });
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
                UiMsg::TcpReady { session, path, created, host, result, role, peer_host, peer_port, name } => {
                    self.busy = false;
                    match (result, host) {
                        (Ok(()), Some(host)) => {
                            self.links.insert(session.clone(), Link { host: LinkHost::Tcp(host), parser: FrameParser::new(), path: path.clone() });
                            let device_id = self.bind_tcp_device(&session, role, &peer_host, peer_port, &name);
                            if self.focused_session().as_deref() == Some(session.as_str()) {
                                self.sel_device = Some(device_id);
                                self.side_tcp = true;
                                self.side_settings = false;
                            }
                            self.sessions.add_line(&session, LogDir::Sys, path.clone(), 0);
                            self.sync_device_online();
                            self.save();
                            self.toast = path;
                        }
                        (Ok(()), None) => {
                            self.ports.disconnect(&session);
                            self.toast = "TCP 连接没有建立".into();
                        }
                        (Err(error), _) => {
                            self.ports.disconnect(&session);
                            if created {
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
            let mut notes = Vec::new();
            let mut closed = None;
            match &link.host {
                LinkHost::Serial(host) => {
                    while let Some(event) = host.try_event() {
                        match event {
                            Reply::Data { data: chunk } => data.extend(chunk),
                            Reply::Closed { error } => closed = Some(error.unwrap_or_else(|| "串口已关闭".into())),
                            Reply::SettingSignals | Reply::Result { .. } => {}
                        }
                    }
                }
                LinkHost::Tcp(host) => {
                    while let Some(event) = host.try_event() {
                        match event {
                            TcpEvent::Data(chunk) => data.extend(chunk),
                            TcpEvent::Note(note) => notes.push(note),
                            TcpEvent::Closed(error) => closed = Some(error),
                        }
                    }
                }
            }
            if !notes.is_empty() {
                dirty = true;
                for note in notes {
                    self.sessions.add_line(&id, LogDir::Sys, note, 0);
                }
            }
            if !data.is_empty() {
                dirty = true;
                self.sessions.record_rx_bytes(&id, &data);
                let events = link.parser.push(&data);
                self.apply_parse(&id, events);
                if self.handle_loop_rx(&id) {
                    dirty = true;
                }
            }
            if let Some(error) = closed {
                dirty = true;
                self.auto_disconnect(&id, format!("{link_path} 已断开 · {error}"));
            }
        }
        if self.check_loop_timeout() {
            dirty = true;
        }
        if let Some(drag) = self.quick_drag.as_mut() {
            if !drag.active && drag.pressed_at.elapsed() >= QUICK_DRAG_HOLD {
                drag.active = true;
                dirty = true;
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
        link.host.close();
        link.host.shutdown();
        self.ports.disconnect(session);
        if self.form.path == link.path {
            self.form.path.clear();
        }
        self.port_names.retain(|port| port != &link.path);
        if self.sessions.name(session).is_some() {
            self.sessions.add_line(session, LogDir::Sys, message.clone(), 0);
        }
        if self.loop_test.as_ref().is_some_and(|state| state.session == session) {
            self.stop_loop_test(Some("连接已断开".into()));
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

    fn refresh_tcp_hosts(&mut self, cx: &mut Context<Self>) {
        self.tcp_hosts = detected_tcp_hosts(self.tcp_role);
        let current = self.tcp_host.read(cx).as_str().trim().to_string();
        if !current.is_empty() && !self.tcp_hosts.iter().any(|host| host == &current) {
            self.tcp_hosts.push(current);
        }
    }

    fn tcp_host_choice(&self, theme: &Palette, label: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        let value = self.tcp_host.read(cx).as_str().trim().to_string();
        let shown = if value.is_empty() {
            if self.tcp_role == TcpRole::Client { "127.0.0.1".to_string() } else { "0.0.0.0".to_string() }
        } else {
            value
        };
        let open = self.picker == Some(Picker::TcpHost);
        let mut field = div().flex().flex_col().gap(px(4.));
        field = field.child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(label));
        let mut anchor = div().relative().w_full().child(
            div()
                .id("tcp-host-picker")
                .h(px(36.))
                .px(px(10.))
                .rounded(px(6.))
                .bg(rgb(theme.bg2))
                .border_1()
                .border_color(rgba(theme.line2))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .child(div().min_w(px(0.)).truncate().line_height(px(20.)).child(shown))
                .child(system_icon("\u{E70D}", 10.).text_color(rgb(theme.t2)))
                .on_click(cx.listener(|studio, _, _, cx| {
                    studio.refresh_tcp_hosts(cx);
                    studio.picker = if studio.picker == Some(Picker::TcpHost) { None } else { Some(Picker::TcpHost) };
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
        if open {
            anchor = anchor.child(deferred(
                self.picker_list(theme, Picker::TcpHost, cx)
                    .absolute()
                    .top(px(38.))
                    .left(px(0.))
                    .right(px(0.))
                    .shadow(vec![gpui::BoxShadow::new(px(0.), px(8.), rgba(0x00000080)).blur_radius(px(24.))]),
            ));
        }
        field.child(anchor)
    }

    /// 下拉列表可选的端口：真实存在的串口，加上仍被会话占用的端口。
    fn port_options(&self) -> Vec<String> {
        let mut ports = self.port_names.clone();
        for link in self.links.values() {
            if is_com_port(&link.path) && !ports.contains(&link.path) {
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

    fn connect_tcp(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let host = self.tcp_host.read(cx).as_str().trim().to_string();
        let port_text = self.tcp_port.read(cx).as_str().trim().to_string();
        let Ok(port) = port_text.parse::<u16>() else {
            self.toast = "端口必须是 1 到 65535 的数字".into();
            cx.notify();
            return;
        };
        if port == 0 || host.is_empty() {
            self.toast = if self.tcp_role == TcpRole::Client {
                "请填写主机和端口".into()
            } else {
                "请填写监听地址和端口".into()
            };
            cx.notify();
            return;
        }
        let role = self.tcp_role;
        let key = tcp_key(role, &host, port);
        if let Some(owner) = self.ports.owner(&key).map(str::to_owned) {
            if self.links.contains_key(&owner) {
                self.focus_session(&owner, cx);
                self.draft = false;
                self.toast = format!("{key} 已在连接中，已切换到该会话");
                cx.notify();
                return;
            }
            self.ports.disconnect(&owner);
        }
        let label = tcp_label(role, &host, port);
        let name = self.sel_device
            .as_ref()
            .and_then(|id| self.settings.devices.iter().find(|device| &device.id == id && device.is_tcp()))
            .map(|device| device.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| label.clone());
        let reuse = self.sel_device
            .clone()
            .and_then(|id| self.bound_session(&id))
            .filter(|session| self.order.contains(session) && !self.links.contains_key(session));
        let mut created = false;
        let session = if let Some(current) = reuse {
            current
        } else {
            let id = self.sessions.create(name.clone());
            self.order.push(id.clone());
            self.tab_scroll.scroll_to_item(self.order.len() - 1);
            self.assign_tab_color(&id);
            self.layout = self.layout.set_session(self.focused, Some(id.clone()));
            created = true;
            id
        };
        if let Err(error) = self.ports.connect(&session, &key) {
            if created {
                self.close_session(&session);
            }
            self.toast = error;
            cx.notify();
            return;
        }
        self.draft = false;
        self.sessions.rename(&session, name.clone());
        self.sessions.reset_receive_text(&session, self.form.receive_encoding);
        self.busy = true;
        let tx = self.inbox_tx.clone();
        let session_for_thread = session.clone();
        std::thread::spawn(move || {
            let (host_io, result) = match TcpHost::start(TcpConfig { role, host: host.clone(), port }) {
                Ok(tcp) => (Some(tcp), Ok(())),
                Err(error) => (None, Err(error)),
            };
            let _ = tx.send(UiMsg::TcpReady {
                session: session_for_thread,
                path: label,
                created,
                host: host_io,
                result,
                role,
                peer_host: host,
                peer_port: port,
                name,
            });
        });
    }

    fn bind_tcp_device(&mut self, session: &str, role: TcpRole, host: &str, port: u16, name: &str) -> String {
        let transport = match role {
            TcpRole::Client => "tcp-client",
            TcpRole::Server => "tcp-server",
        };
        let tag = match role {
            TcpRole::Client => "TCP Client",
            TcpRole::Server => "TCP Server",
        };
        let display = format!("{host}:{port}");
        let prefer = self.sel_device.clone();
        let mut index = prefer.as_ref().and_then(|id| {
            self.settings.devices.iter().position(|device| &device.id == id && device.is_tcp())
        });
        if index.is_none() {
            index = self.settings.devices.iter().position(|device| {
                device.transport == transport && device.tcp_host == host && device.tcp_port == port
            });
        }
        let id = if let Some(pos) = index {
            let record = &mut self.settings.devices[pos];
            record.name = name.to_string();
            record.port = display;
            record.transport = transport.into();
            record.tcp_host = host.to_string();
            record.tcp_port = port;
            record.tag = tag.into();
            record.chip = "TCP".into();
            record.id.clone()
        } else {
            let id = self.new_device_id();
            self.settings.devices.push(DeviceRecord {
                id: id.clone(),
                name: name.to_string(),
                port: display,
                baud_rate: 0,
                data_bits: None,
                stop_bits: None,
                flow_control: None,
                receive_encoding: Some(self.form.receive_encoding),
                dtr: None,
                rts: None,
                chip: "TCP".into(),
                tag: tag.into(),
                parity: String::new(),
                online: false,
                transport: transport.into(),
                tcp_host: host.to_string(),
                tcp_port: port,
            });
            id
        };
        self.bindings.insert(session.to_string(), id.clone());
        id
    }

    fn fill_tcp_form(&mut self, device: &DeviceRecord, cx: &mut Context<Self>) {
        self.tcp_role = if device.transport == "tcp-server" { TcpRole::Server } else { TcpRole::Client };
        let host = device.tcp_host.clone();
        let port = device.tcp_port.to_string();
        self.tcp_host.update(cx, |state, cx| state.emplace(&host, cx));
        self.tcp_port.update(cx, |state, cx| state.emplace(&port, cx));
        self.refresh_tcp_hosts(cx);
    }

    fn tcp_target_connected(&self) -> bool {
        self.sel_device.as_ref().is_some_and(|id| {
            self.settings.devices.iter().any(|device| &device.id == id && device.is_tcp())
                && self.is_device_online(id)
        })
    }

    fn disconnect_session(&mut self, session: &str) {
        if let Some(link) = self.links.remove(session) {
            link.host.close();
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
            if let Some(pos) = self.settings.devices.iter().position(|device| device.id == id && !device.is_tcp()) {
                let record = &self.settings.devices[pos];
                // 端口一致，或这条设备当前没连着（允许改端口），就更新它。
                if record.port == config.path || !self.is_device_online(&record.id) {
                    index = Some(pos);
                }
            }
        }
        if index.is_none() {
            index = self.settings.devices.iter().position(|device| !device.is_tcp() && device.port == config.path);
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
                    transport: String::new(),
                    tcp_host: String::new(),
                    tcp_port: 0,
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
            if device.is_tcp() {
                self.side_tcp = true;
                self.side_settings = false;
                self.fill_tcp_form(&device, cx);
            } else {
                self.side_tcp = false;
                self.fill_form_from_device(&device, cx);
            }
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
        if device.is_tcp() {
            self.side_tcp = true;
            self.side_settings = false;
            self.fill_tcp_form(&device, cx);
        } else {
            self.side_tcp = false;
            self.fill_form_from_device(&device, cx);
        }
        self.picker = None;
        if show_config && !device.is_tcp() {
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

    /// 右侧卡片栏当前宽度（快捷指令 / 检查器，限制在上下限之间）。
    fn right_width(&self) -> f32 {
        self.settings.right_width.clamp(RIGHT_MIN_WIDTH, RIGHT_MAX_WIDTH)
    }

    /// 快捷指令表格宽度：面板宽减去左右边框（表头与右侧卡片齐平）。
    fn quick_table_width(&self) -> f32 {
        (self.right_width() - 2.).max(180.)
    }

    /// 快捷指令表格中「数据」列宽度（含右侧分隔线）。
    fn quick_data_col_width(&self) -> f32 {
        (self.quick_table_width() - QUICK_NAME_COL - QUICK_SEND_COL).max(60.)
    }

    /// 快捷指令表格中「数据」文本区宽度（扣除分隔线）。
    fn quick_data_text_width(&self) -> f32 {
        (self.quick_data_col_width() - 1.).max(40.)
    }

    fn finish_side_drag(&mut self) {
        if self.side_drag.take().is_some() {
            self.settings.side_width = self.side_width();
            self.save();
        }
    }

    fn finish_right_drag(&mut self) {
        if self.right_drag.take().is_some() {
            self.settings.right_width = self.right_width();
            self.save();
        }
    }

    /// 主区域与右侧边栏之间的拖动条：左右拖动调整右侧卡片栏宽度。
    fn right_resizer(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let active = self.right_drag.is_some();
        let acc = theme.acc;
        div()
            .id("right-resizer")
            .w(px(SIDE_GAP))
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
                studio.right_drag = Some((event.position.x.as_f32(), studio.right_width()));
                studio.picker = None;
                studio.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
    }

    /// 侧边栏与主区域之间的拖动条：左右拖动调整左侧卡片栏宽度。
    fn side_resizer(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let active = self.side_drag.is_some();
        let acc = theme.acc;
        div()
            .id("side-resizer")
            .w(px(SIDE_GAP))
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
        self.side_tcp = false;
        self.device_name.update(cx, |state, cx| state.emplace("", cx));
    }

    fn start_new_tcp(&mut self, _cx: &mut Context<Self>) {
        self.side_tcp = true;
        self.side_settings = false;
        self.draft = true;
        self.sel_device = None;
        self.picker = None;
        self.nav_hidden = false;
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
        let Some(send) = self.sends.get(&self.focused) else { return };
        let text = send.input.read(cx).as_str().to_string();
        self.send_text(&text);
    }

    /// 把一段文本按当前发送选项（HEX / 换行 / 回显）发到聚焦窗格的会话。
    fn send_text(&mut self, text: &str) {
        let Some(session) = self.focused_session() else {
            self.toast = "还没有会话".into();
            return;
        };
        if let Err(error) = self.send_text_to(&session, text, false) {
            self.toast = error;
        }
    }

    fn send_text_to(&mut self, session: &str, text: &str, require_link: bool) -> Result<(), String> {
        let opts = self.settings.send_opts.clone();
        let bytes = if opts.hex {
            let Some(bytes) = normalize_hex(text) else {
                return Err("HEX 格式不正确".into());
            };
            bytes
        } else {
            let mut bytes = text.as_bytes().to_vec();
            if opts.crlf {
                bytes.extend_from_slice(b"\r\n");
            }
            bytes
        };
        if bytes.is_empty() {
            return if require_link { Err("指令为空".into()) } else { Ok(()) };
        }
        if require_link && !self.links.contains_key(session) {
            return Err("连接已断开".into());
        }
        if opts.echo {
            let shown = String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']).to_string();
            self.sessions.add_line(session, LogDir::Tx, shown, bytes.len());
        }
        self.sessions.push_tx(session, bytes.len() as u64);
        let write = self.links.get(session).map(|link| link.host.write(&bytes));
        if let Some(Err(error)) = write {
            return Err(error);
        }
        if write.is_none() {
            self.toast = "未连接，已记入发送日志".into();
        }
        Ok(())
    }

    fn prune_split_ratios(&mut self) {
        let mut live = HashSet::new();
        let mut path = Vec::new();
        collect_split_paths(&self.layout, &mut path, &mut live);
        self.split_ratios.retain(|key, _| live.contains(key));
        if self.split_drag.as_ref().is_some_and(|drag| !live.contains(&drag.path)) {
            self.split_drag = None;
        }
    }

    fn split(&mut self, session: String, direction: SplitDirection, cx: &mut Context<Self>) {
        let new_id = self.next_pane;
        self.next_pane += 1;
        // 优先以当前聚焦且正显示该会话的窗格为分栏源；否则找显示该会话的第一个窗格。
        let focused_same = self.layout.session_of(self.focused).flatten().as_deref() == Some(session.as_str());
        let source = if focused_same {
            self.focused
        } else {
            self.layout.pane_of_session(&session).unwrap_or(self.focused)
        };
        self.layout = self.layout.split(source, direction, new_id, &session);
        self.prune_split_ratios();
        let base = self.panes.get(&source).cloned_filters();
        self.panes.insert(new_id, base);
        self.sends.insert(new_id, Self::pane_send(cx));
        self.focused = new_id;
        self.menu = None;
        self.log_sel = None;
        self.draft = false;
    }

    fn close_pane(&mut self, pane: u64) {
        if self.layout.panes().len() <= 1 {
            return;
        }
        self.layout = self.layout.close_pane(pane).unwrap_or_else(|| Layout::pane(1, None));
        self.prune_split_ratios();
        self.panes.remove(&pane);
        self.sends.remove(&pane);
        self.logs.remove(&pane);
        if self.log_sel.as_ref().is_some_and(|sel| sel.pane == pane) {
            self.log_sel = None;
        }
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
        if self.log_sel.as_ref().is_some_and(|sel| sel.session == session) {
            self.log_sel = None;
        }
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
        self.quick_add_anchor.set(None);
        self.split_bounds.borrow_mut().clear();
        if self.quick_open {
            self.reflow_quick_rows(window, cx);
        }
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
                let pressed = event.pressed_button == Some(MouseButton::Left);
                if let Some((start_x, start_w)) = studio.side_drag {
                    if !pressed {
                        studio.finish_side_drag();
                        cx.notify();
                    } else {
                        let width = (start_w + (event.position.x.as_f32() - start_x))
                            .clamp(SIDE_MIN_WIDTH, SIDE_MAX_WIDTH);
                        if (width - studio.settings.side_width).abs() > 0.25 {
                            studio.settings.side_width = width;
                            cx.notify();
                        }
                    }
                }
                if let Some((start_x, start_w)) = studio.right_drag {
                    if !pressed {
                        studio.finish_right_drag();
                        cx.notify();
                    } else {
                        // 拖动条在右侧边栏左边：指针向左移，面板变宽。
                        let width = (start_w - (event.position.x.as_f32() - start_x))
                            .clamp(RIGHT_MIN_WIDTH, RIGHT_MAX_WIDTH);
                        if (width - studio.settings.right_width).abs() > 0.25 {
                            studio.settings.right_width = width;
                            cx.notify();
                        }
                    }
                }
                if let Some(drag) = studio.split_drag.clone() {
                    if !pressed {
                        studio.split_drag = None;
                        cx.notify();
                    } else {
                        let pos = match drag.axis {
                            Axis::Horizontal => event.position.x.as_f32(),
                            Axis::Vertical => event.position.y.as_f32(),
                        };
                        let delta_px = pos - drag.start_pos;
                        let count = drag.left_index + 2;
                        let entry = studio
                            .split_ratios
                            .entry(drag.path.clone())
                            .or_insert_with(|| normalized_split_weights(None, count));
                        if apply_split_drag(
                            entry,
                            drag.left_index,
                            drag.start_left_weight,
                            drag.start_pair_total,
                            delta_px,
                            drag.available_span,
                            SPLIT_MIN_PANE_PX,
                        ) {
                            cx.notify();
                        }
                    }
                }
                if let Some(drag) = studio.quick_drag.clone() {
                    if !pressed {
                        studio.finish_quick_drag(cx);
                        cx.notify();
                    } else if !drag.active {
                        let dx = event.position.x.as_f32() - drag.start_pos.0;
                        let dy = event.position.y.as_f32() - drag.start_pos.1;
                        if dx.hypot(dy) > QUICK_DRAG_CANCEL_DIST {
                            // 阈值前移动鼠标视为在输入框内拖选文字，取消长按排序。
                            studio.quick_drag = None;
                        } else if drag.pressed_at.elapsed() >= QUICK_DRAG_HOLD {
                            if let Some(state) = studio.quick_drag.as_mut() {
                                state.active = true;
                            }
                            cx.notify();
                        }
                    } else {
                        let next_target = quick_drop_target(
                            &studio.quick_row_bounds.borrow(),
                            event.position.y.as_f32(),
                        )
                        .or_else(|| Some(drag.row_id.clone()));
                        if next_target != drag.target_id {
                            if let Some(state) = studio.quick_drag.as_mut() {
                                state.target_id = next_target;
                            }
                            cx.notify();
                        }
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|studio, _, _, cx| {
                let mut changed = false;
                if studio.side_drag.is_some() {
                    studio.finish_side_drag();
                    changed = true;
                }
                if studio.right_drag.is_some() {
                    studio.finish_right_drag();
                    changed = true;
                }
                if studio.split_drag.take().is_some() {
                    changed = true;
                }
                if studio.quick_drag.is_some() {
                    studio.finish_quick_drag(cx);
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }))
            .child(self.titlebar(theme, window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_stretch()
                    .px(px(FRAME_PAD_X))
                    .pt(px(FRAME_PAD_TOP))
                    .pb(px(FRAME_PAD_BOTTOM))
                    .min_h(px(0.))
                    .when(!self.nav_hidden, |row| {
                        row.child(self.sidebar(theme, cx))
                            .child(self.side_resizer(theme, cx))
                    })
                    .child(self.main_column(theme, multi, window, cx))
                    .when(self.quick_open, |row| {
                        row.child(self.right_resizer(theme, cx))
                            .child(self.quick_panel(theme, window, cx))
                    })
                    .when(!self.quick_open && !self.insp_hidden, |row| {
                        row.child(self.right_resizer(theme, cx))
                            .child(self.inspector(theme, cx))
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
            // 筛选/显示按钮在前，会话标签在其后显示。
            .when(!self.draft, |drag| drag.child(self.filter_tags(theme, cx)))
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
        controls = controls.child(self.tool_button("insp-toggle", theme, ToolIcon::PanelRight, !self.insp_hidden && !self.quick_open, cx.listener(|studio, _, _, cx| {
            if studio.quick_open {
                studio.quick_open = false;
                studio.insp_hidden = false;
            } else {
                studio.insp_hidden = !studio.insp_hidden;
            }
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
        let full_name = self.sessions.name(id).unwrap_or("会话").to_string();
        let display_name = SharedString::from(session_tab_label(&full_name).to_owned());
        let port_name = display_name.strip_prefix("COM").is_some_and(|n| n.parse::<u32>().is_ok());
        let tooltip_name = SharedString::from(full_name);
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
                    .child(display_name),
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
            .child(system_icon(window_glyph(glyph), 10.))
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
        let count = self.settings.devices.iter().filter(|device| !device.is_tcp()).count();
        let devices_on = !self.side_tcp && !self.side_settings;
        // 高度完全交给父级 flex 拉伸（side_panel 自带 h_full），内部列表 flex_1 滚动、底部按钮贴底。
        let mut side = side_panel(theme, self.side_width());
        // 窄栏：插头打开串口设备，下面的 TCP 按钮单独打开 TCP 连接。
        side = side.child(
            div()
                .w(px(46.))
                .h_full()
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
                        .bg(if devices_on { rgba((theme.ok << 8) | 0x2e) } else { rgb(theme.bg3) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme.bg3)))
                        .child(plug_icon(rgb(if devices_on { theme.ok } else { theme.t2 })))
                        .on_click(cx.listener(|studio, _, _, cx| {
                            studio.side_tcp = false;
                            studio.side_settings = false;
                            studio.picker = None;
                            if studio.draft {
                                studio.sel_device = None;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("rail-tcp")
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(if self.side_tcp { rgba((theme.ok << 8) | 0x2e) } else { rgb(theme.bg3) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme.bg3)))
                        .child(tcp_icon(rgb(if self.side_tcp { theme.ok } else { theme.t2 })))
                        .on_click(cx.listener(|studio, _, _, cx| {
                            studio.side_tcp = true;
                            studio.side_settings = false;
                            studio.picker = None;
                            studio.nav_hidden = false;
                            studio.refresh_tcp_hosts(cx);
                            let viewing_tcp = studio.focused_session().is_some_and(|session| {
                                studio.bindings.get(&session).is_some_and(|id| {
                                    studio.settings.devices.iter().any(|device| &device.id == id && device.is_tcp())
                                })
                            });
                            if !viewing_tcp && (studio.draft || studio.focused_session().is_none()) {
                                studio.draft = true;
                                if studio.sel_device.as_ref().is_some_and(|id| {
                                    !studio.settings.devices.iter().any(|device| &device.id == id && device.is_tcp())
                                }) {
                                    studio.sel_device = None;
                                }
                            }
                            cx.notify();
                        })),
                ),
        );
        if self.side_tcp {
            return side.child(self.sidebar_tcp(theme, cx));
        }
        if self.side_settings {
            return side.child(self.sidebar_settings(theme, cx));
        }
        let mut body = div().flex_1().h_full().min_h(px(0.)).flex().flex_col().min_w(px(0.)).overflow_hidden();
        body = body.child(
            div().flex_none().px(px(12.)).pt(px(4.)).flex().items_center().gap(px(8.))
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
            div().flex_none().px(px(12.)).pt(px(10.)).child(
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
            div().flex_none().px(px(12.)).pt(px(12.)).flex().justify_between()
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("已保存会话"))
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(format!("{count} 个会话"))),
        );
        let mut list = div()
            .id("saved-sessions")
            .flex_1()
            .min_h(px(0.))
            .mb(px(4.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(8.))
            .py(px(6.))
            .gap(px(4.));
        let mut shown = 0;
        for device in self.settings.devices.clone() {
            if device.is_tcp() {
                continue;
            }
            if !query.is_empty()
                && !device.name.to_lowercase().contains(&query)
                && !device.port.to_lowercase().contains(&query)
            {
                continue;
            }
            shown += 1;
            let online = self.is_device_online(&device.id);
            let selected = self.sel_device.as_deref() == Some(device.id.as_str());
            let armed = matches!(&self.arm_remove, Some((id, at)) if id == &device.id && at.elapsed() < Duration::from_secs(3));
            let click_id = device.id.clone();
            let remove_id = device.id.clone();
            let sub = device_subtitle(&device);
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
            let empty = if count == 0 {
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
        let mut footer = div()
            .flex_none()
            .bg(rgb(theme.bg1))
            .flex()
            .flex_col();
        // 快捷指令已只在右侧卡片栏展示，左侧底部只保留「刷新端口 / 新建会话」。
        footer = footer.child(div().mx(px(12.)).h(px(1.)).bg(rgba(theme.line)));
        footer = footer.child(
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
        body = body.child(footer);
        side.child(body)
    }

    fn sidebar_tcp(&mut self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let query = self.search.read(cx).as_str().to_lowercase();
        let count = self.settings.devices.iter().filter(|device| device.is_tcp()).count();
        let mut body = div().flex_1().h_full().min_h(px(0.)).flex().flex_col().min_w(px(0.)).overflow_hidden();
        body = body.child(
            div().flex_none().px(px(12.)).pt(px(4.)).flex().items_center().gap(px(8.))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("TCP"))
                .child(div().px(px(6.)).rounded(px(8.)).bg(rgb(theme.bg3)).text_size(px(11.)).line_height(px(16.)).text_color(rgb(theme.t2)).child(count.to_string()))
                .child(div().flex_1())
                .child(
                    div()
                        .id("tcp-add")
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
                            studio.start_new_tcp(cx);
                            cx.notify();
                        })),
                ),
        );
        body = body.child(
            div().flex_none().px(px(12.)).pt(px(10.)).child(
                div()
                    .relative()
                    .w_full()
                    .h(px(34.))
                    .child(
                        text_input("search")
                            .state(self.search.downgrade())
                            .placeholder("筛选 TCP 连接")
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
            div().flex_none().px(px(12.)).pt(px(12.)).flex().justify_between()
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("已保存连接"))
                .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(format!("{count} 个连接"))),
        );
        let mut list = div()
            .id("saved-tcp")
            .flex_1()
            .min_h(px(0.))
            .mb(px(4.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(8.))
            .py(px(6.))
            .gap(px(4.));
        let mut shown = 0;
        for device in self.settings.devices.clone() {
            if !device.is_tcp() {
                continue;
            }
            if !query.is_empty()
                && !device.name.to_lowercase().contains(&query)
                && !device.port.to_lowercase().contains(&query)
                && !device.tcp_host.to_lowercase().contains(&query)
                && !device.tag.to_lowercase().contains(&query)
            {
                continue;
            }
            shown += 1;
            let online = self.is_device_online(&device.id);
            let selected = self.sel_device.as_deref() == Some(device.id.as_str());
            let armed = matches!(&self.arm_remove, Some((id, at)) if id == &device.id && at.elapsed() < Duration::from_secs(3));
            let click_id = device.id.clone();
            let remove_id = device.id.clone();
            let sub = device_subtitle(&device);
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
                    .on_click(cx.listener(move |studio, _, _, cx| {
                        studio.open_device(&click_id, false, cx);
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
            let empty = if count == 0 {
                "暂无 TCP 连接。连接成功后会保存到这里。"
            } else {
                "没有匹配的 TCP 连接"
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
        let mut footer = div()
            .flex_none()
            .bg(rgb(theme.bg1))
            .flex()
            .flex_col();
        // 主区域已经在显示 TCP 表单时，侧边栏只保留连接列表，避免同一组输入框挂两次。
        if !self.draft {
            footer = footer.child(self.tcp_panel(theme, cx));
        }
        footer = footer.child(div().h(px(1.)).bg(rgba(theme.line)));
        footer = footer.child(
            div().h(px(44.)).px(px(8.)).flex().items_center()
                .child(
                    div()
                        .id("new-tcp")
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
                        .child("新建 TCP")
                        .on_click(cx.listener(|studio, _, _, cx| {
                            studio.start_new_tcp(cx);
                            cx.notify();
                        })),
                ),
        );
        body = body.child(footer);
        body
    }

    fn tcp_panel(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let connected = self.tcp_target_connected();
        let host_label = if self.tcp_role == TcpRole::Client { "主机" } else { "监听地址" };
        let action = if self.busy {
            "正在连接…"
        } else if connected {
            "断开 TCP"
        } else if self.tcp_role == TcpRole::Client {
            "连接"
        } else {
            "开始监听"
        };
        div()
            .flex_none()
            .px(px(12.))
            .pt(px(6.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child("TCP 连接"))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(self.tcp_role_button(theme, "TCP Client", TcpRole::Client, cx))
                    .child(self.tcp_role_button(theme, "TCP Server", TcpRole::Server, cx)),
            )
            .child(self.tcp_host_choice(theme, host_label, cx))
            .child(self.tcp_setup_field(theme, "端口", "tcp-port", self.tcp_port.clone(), "9000"))
            .child(
                div()
                    .id("tcp-connect")
                    .h(px(32.))
                    .rounded(px(8.))
                    .bg(rgb(if self.busy { theme.bg3 } else { theme.acc }))
                    .text_color(rgb(if self.busy { theme.t2 } else { accent_text(theme) }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(action)
                    .on_click(cx.listener(|studio, _, _, cx| {
                        if studio.busy {
                            return;
                        }
                        if studio.tcp_target_connected() {
                            if let Some(session) = studio.sel_device.clone().and_then(|id| studio.bound_session(&id)) {
                                studio.disconnect_session(&session);
                            }
                        } else {
                            studio.connect_tcp(cx);
                        }
                        cx.notify();
                    })),
            )
    }

    fn tcp_role_button(&self, theme: &Palette, label: &'static str, role: TcpRole, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let on = self.tcp_role == role;
        div()
            .id(label)
            .flex_1()
            .h(px(28.))
            .rounded(px(6.))
            .bg(rgb(if on { theme.acc } else { theme.bg3 }))
            .text_color(rgb(if on { accent_text(theme) } else { theme.t2 }))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(12.))
            .child(label)
            .on_click(cx.listener(move |studio, _, _, cx| {
                studio.tcp_role = role;
                let current = studio.tcp_host.read(cx).as_str().trim().to_string();
                if role == TcpRole::Server && (current.is_empty() || current == "127.0.0.1") {
                    studio.tcp_host.update(cx, |state, cx| state.emplace("0.0.0.0", cx));
                } else if role == TcpRole::Client && (current.is_empty() || current == "0.0.0.0") {
                    studio.tcp_host.update(cx, |state, cx| state.emplace("127.0.0.1", cx));
                }
                studio.refresh_tcp_hosts(cx);
                studio.picker = None;
                cx.notify();
            }))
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
        let mut body = div().flex_1().min_h(px(0.)).flex().flex_col().min_w(px(0.));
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
        let mut column = div().flex_1().flex().flex_col().min_w(px(0.)).min_h(px(0.)).gap(px(SIDE_GAP));
        if self.draft {
            if self.side_settings {
                column = column.child(self.settings_away(theme, cx));
            } else if self.side_tcp {
                column = column.child(self.tcp_setup(theme, cx));
            } else {
                column = column.child(self.empty_state(theme, cx));
            }
        } else if multi {
            column = column.child(self.render_node(&self.layout.clone(), &[], theme, window, cx).flex_1());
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
                .child(self.card_actions(self.focused, theme, cx));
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
                                studio.side_tcp = false;
                                studio.sel_device = None;
                                studio.draft = true;
                                studio.picker = None;
                                studio.device_name.update(cx, |state, cx| state.emplace("", cx));
                                cx.notify();
                            })),
                    ),
            )
    }

    fn tcp_setup(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let connected = self.tcp_target_connected();
        let host_label = if self.tcp_role == TcpRole::Client { "主机" } else { "监听地址" };
        let action = if self.busy {
            "正在连接…"
        } else if connected {
            "断开 TCP"
        } else if self.tcp_role == TcpRole::Client {
            "连接"
        } else {
            "开始监听"
        };
        let hint = if self.tcp_role == TcpRole::Client {
            "填写对方主机和端口后点击「连接」。连接成功后，这条 TCP 连接会保存到左侧 TCP 栏。"
        } else {
            "填写监听地址和端口后点击「开始监听」。客户端连入后即可收发，断开后会继续等待下一个连接。"
        };
        div()
            .id("tcp-setup")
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
                    .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).child(if self.sel_device.is_some() { "TCP 连接" } else { "新建 TCP 连接" }))
                    .child(div().text_size(px(12.)).line_height(px(20.)).text_color(rgb(theme.t3)).child(hint))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.tcp_role_button(theme, "TCP Client", TcpRole::Client, cx))
                            .child(self.tcp_role_button(theme, "TCP Server", TcpRole::Server, cx)),
                    )
                    .child(self.tcp_host_choice(theme, host_label, cx))
                    .child(self.tcp_setup_field(theme, "端口", "tcp-setup-port", self.tcp_port.clone(), "9000"))
                    .child(
                        div()
                            .id("tcp-setup-connect")
                            .h(px(40.))
                            .rounded(px(8.))
                            .bg(rgb(if self.busy { theme.bg3 } else { theme.acc }))
                            .text_color(rgb(if self.busy { theme.t2 } else { accent_text(theme) }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(action)
                            .on_click(cx.listener(|studio, _, _, cx| {
                                if studio.busy {
                                    return;
                                }
                                if studio.tcp_target_connected() {
                                    if let Some(session) = studio.sel_device.clone().and_then(|id| studio.bound_session(&id)) {
                                        studio.disconnect_session(&session);
                                    }
                                } else {
                                    studio.connect_tcp(cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
    }

    fn tcp_setup_field(
        &self,
        theme: &Palette,
        label: &'static str,
        id: &'static str,
        state: Entity<EditableTextState>,
        placeholder: &'static str,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(px(11.)).text_color(rgb(theme.t3)).child(label))
            .child(
                text_input(id)
                    .state(state.downgrade())
                    .placeholder(placeholder)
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
                    .caret_h(px(13.))
                    .whitespace(gpui::WhiteSpace::Nowrap)
                    .overflow_hidden(),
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
                .child(system_icon("\u{E70D}", 10.).text_color(rgb(theme.t2)))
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
            Picker::TcpHost => {
                if self.tcp_hosts.is_empty() {
                    list = list.child(
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .text_color(rgb(theme.t3))
                            .child("没有检测到本机地址"),
                    );
                }
                for host in self.tcp_hosts.clone() {
                    let value = host.clone();
                    list = list.child(self.option(theme, picker, host, cx.listener(move |studio, _, _, cx| {
                        studio.tcp_host.update(cx, |state, cx| state.emplace(&value, cx));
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
        let result = self.links.get(&session).and_then(|link| match &link.host {
            LinkHost::Serial(_) => Some(link.host.signals(dtr, rts)),
            LinkHost::Tcp(_) => None,
        });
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

    fn action_buttons(&self, pane: u64, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        // 与标题栏右侧按钮组一致：按钮 32px、间距 4px。
        let mut actions = div().flex().flex_none().items_center().gap(px(4.));
        actions = actions.child(self.action_button(("log-quick-toggle", pane as usize), theme, ActionIcon::Quick, "快捷指令", cx.listener(move |studio, _, _, cx| {
            studio.focused = pane;
            studio.toggle_quick_panel(cx);
        })).when(self.quick_open, |button| button.bg(rgb(theme.bg3)).border_color(rgba(theme.line2))));
        actions = actions.child(self.action_button(SharedString::from(format!("copy-{pane}")), theme, ActionIcon::Copy, "复制日志", cx.listener(move |studio, _, _, cx| {
            studio.focused = pane;
            studio.copy_log(cx);
        })));
        actions = actions.child(self.action_button(SharedString::from(format!("export-{pane}")), theme, ActionIcon::Export, "导出日志", cx.listener(move |studio, _, _, cx| {
            studio.focused = pane;
            studio.export_log(cx);
        })));
        actions = actions.child(self.action_button(SharedString::from(format!("clear-{pane}")), theme, ActionIcon::Clear, "清空日志", cx.listener(move |studio, _, _, cx| {
            studio.focused = pane;
            if let Some(session) = studio.layout.session_of(pane).flatten() { studio.sessions.clear(&session); }
            cx.notify();
        })));
        let connected = self.layout.session_of(pane).flatten().is_some_and(|id| self.links.contains_key(&id));
        actions = actions.child(self.action_button(SharedString::from(format!("link-{pane}")), theme, if connected { ActionIcon::Power } else { ActionIcon::Sliders }, if connected { "断开连接" } else { "连接设置" }, cx.listener(move |studio, _, _, cx| {
            studio.focused = pane;
            if studio.focused_session().is_some_and(|id| studio.links.contains_key(&id)) {
                studio.disconnect_focused();
            } else if let Some(session) = studio.focused_session() {
                if let Some(device_id) = studio.bindings.get(&session).cloned() {
                    studio.open_device(&device_id, true, cx);
                } else {
                    studio.sel_device = None;
                    studio.draft = true;
                    studio.side_settings = false;
                    studio.side_tcp = false;
                    studio.nav_hidden = false;
                }
            }
            cx.notify();
        })));
        actions
    }

    /// 打印框右下角的操作按钮行：标签已移到标题栏，卡片内只保留操作图标。
    fn card_actions(&self, pane: u64, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let quick_add_anchor = self.quick_add_anchor.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            // 与标题栏右侧按钮右对齐：卡片右边只保留 1px 描边，不再额外留白。
            .pl(px(8.))
            .pr(px(0.))
            .pt(px(4.))
            .pb(px(LOG_TOOLBAR_BOTTOM_PADDING))
            .child(self.action_buttons(pane, theme, cx))
            .when(self.quick_open && self.send_hidden, |toolbar| {
                toolbar.on_children_prepainted(move |children, _, _| {
                    set_quick_add_anchor(&quick_add_anchor, children[0]);
                })
            })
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
            .child(action_icon(icon, theme, self.quick_open))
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
        let log = self.logs.entry(pane).or_insert_with(|| LogList {
            state: ListState::new(0, ListAlignment::Top, px(240.)),
            focus: cx.focus_handle(),
            session: None,
            ids: Rc::default(),
        });
        log.sync(session.as_deref(), lines, &ui);
        let state = log.state.clone();
        let shown = log.ids.clone();
        let log_focus = log.focus.clone();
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
        let selection = self.log_sel.as_ref()
            .filter(|sel| sel.pane == pane && Some(sel.session.as_str()) == session.as_deref())
            .cloned();
        let session = session.map(SharedString::from);
        let entity = cx.entity();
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
                        list(state, move |index, window, cx| {
                    let line_id = shown[index];
                    let Some(session) = session.as_ref() else { return div().into_any_element() };
                    let lines = entity.read(cx).sessions.visible_lines(session);
                    let Ok(row_index) = lines.binary_search_by_key(&line_id, |line| line.id) else {
                        return div().into_any_element();
                    };
                    let line = &lines[row_index];
                    let widest_label = LogDir::Warn.label();
                    let run = window.text_style().to_run(widest_label.len());
                    let dir_width = window.text_system()
                        .shape_line(widest_label.into(), px(size), &[run])
                        .width.ceil();
                    let color = match line.dir {
                        LogDir::Rx => rx_color,
                        LogDir::Tx => tx_color,
                        LogDir::Warn => warn_color,
                        LogDir::Err => err_color,
                        LogDir::Sys => sys_color,
                    };
                    // 去掉行首尾空白保证正文从同一列开始；超长行按可用宽度自动换行。
                    let message = SharedString::from(line.text.trim().to_owned());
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
                    let row_sel = selection.as_ref()
                        .and_then(|sel| sel.range_in(line_id, &message))
                        .filter(|range| !range.is_empty());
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
                    let layout = Rc::new(OnceCell::<LogRowLayout>::new());
                    let layout_down = layout.clone();
                    let layout_move = layout.clone();
                    let ent_down = entity.clone();
                    let ent_move = entity.clone();
                    let sess_down = session.clone();
                    let sess_move = session.clone();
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
                                            let run = style.to_run(message.len());
                                            if let Ok(shaped) = window.text_system().shape_text(
                                                message,
                                                px(size),
                                                &[run],
                                                Some(bounds.size.width),
                                                None,
                                            ) {
                                                let _ = layout.set(LogRowLayout {
                                                    shaped,
                                                    origin: bounds.origin,
                                                    line_height: px(row_height),
                                                });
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
                        let Some(layout) = layout_down.get() else { return };
                        let point = layout.hit(line_id, event.position);
                        window.focus(&focus_down, cx);
                        ent_down.update(cx, |studio, cx| {
                            studio.focused = pane;
                            studio.log_sel = Some(LogSelection { pane, session: sess_down.to_string(), anchor: point, head: point });
                            studio.menu = None;
                            studio.picker = None;
                            cx.stop_propagation();
                            cx.notify();
                        });
                    });
                    // 按住左键拖动：按鼠标所在字符位置扩展选区（可跨行、可只选一行的一部分）。
                    row = row.on_mouse_move(move |event: &gpui::MouseMoveEvent, _window, cx: &mut gpui::App| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            return;
                        }
                        let Some(layout) = layout_move.get() else { return };
                        let point = layout.hit(line_id, event.position);
                        ent_move.update(cx, |studio, cx| {
                            if studio.extend_log_selection(pane, &sess_move, point) {
                                cx.notify();
                            }
                        });
                    });
                    row.into_any_element()
                        })
                        .size_full(),
                    ),
            )
    }

    /// 拖选经过某个字符位置：把选区终点移到该位置，返回是否有变化。
    fn extend_log_selection(&mut self, pane: u64, session: &str, point: TextPoint) -> bool {
        let Some(sel) = self.log_sel.as_mut() else { return false };
        if sel.pane != pane || sel.session != session || sel.head == point {
            return false;
        }
        sel.head = point;
        true
    }

    /// 把当前日志选区复制到剪贴板（只复制选中的字符）；没有可复制内容时返回 false。
    fn copy_log_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.log_sel.as_ref() else { return false };
        if self.layout.session_of(sel.pane).flatten().as_deref() != Some(sel.session.as_str()) {
            self.log_sel = None;
            return false;
        }
        let Some(ui) = self.panes.get(&sel.pane) else { return false };
        let lines = self.sessions.visible_lines(&sel.session);
        let Some((text, rows)) = sel.selected_text(lines, &ui.filters) else { return false };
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
        let send = self.sends.get(&pane).map(|send| send.input.clone());
        let mut bar = div().bg(rgb(theme.bg2)).border_1().border_color(rgba(theme.line)).rounded(px(10.)).px(px(8.)).pt(px(6.)).pb(px(8.)).flex().flex_col().gap(px(6.));
        if let Some(send) = send {
            // 输入框默认 56px（2 行）；内容超过 2 行时按行数自动增高，最多 160px（7 行），再多则在框内滚动。
            let text_empty = send.read(cx).as_str().is_empty();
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
            // 占位符画在输入区下层且禁止换行，避免拖动分栏时内建占位符被缓存成单字竖排。
            bar = bar.child(
                div()
                    .relative()
                    .w_full()
                    .min_w(px(0.))
                    .h(px(input_height))
                    .rounded(px(8.))
                    .bg(rgb(theme.bg0))
                    .border_1()
                    .border_color(rgba(theme.line2))
                    .overflow_hidden()
                    .on_key_down(send_keys)
                    .when(text_empty, |field| {
                        field.child(
                            div()
                                .absolute()
                                .left(px(10.))
                                .right(px(10.))
                                .top(px(8.))
                                .font_family("Microsoft YaHei")
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .whitespace(gpui::WhiteSpace::Nowrap)
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(rgb(theme.t3))
                                .child("输入要发送的内容，支持中文（Enter 换行，Ctrl+Enter 发送）"),
                        )
                    })
                    .child(
                        text_area(("send", pane as usize))
                            .state(send.downgrade())
                            .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                            .w_full()
                            .h_full()
                            .px(px(10.))
                            .py(px(8.))
                            .font_family("Microsoft YaHei")
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .whitespace(gpui::WhiteSpace::Normal)
                            .overflow_y_scroll(),
                    ),
            );
        }
        let opts = self.settings.send_opts.clone();
        let quick_add_anchor = self.quick_add_anchor.clone();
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
                .child(self.seg(SharedString::from(format!("opt-quick-{pane}")), theme, "快捷", self.quick_open, cx.listener(|studio, _, _, cx| {
                    studio.toggle_quick_panel(cx);
                })))
                .child(div().flex_1())
                .child(
                    bottom_action_button(("send-btn", pane as usize), "发送")
                        .px(px(14.))
                        .h(px(SEND_BUTTON_HEIGHT))
                        .bg(rgb(theme.acc))
                        .text_color(rgb(accent_text(theme)))
                        .when(self.quick_open, |button| button.on_prepaint(move |layout, _, _| {
                            set_quick_add_anchor(&quick_add_anchor, layout.bounds);
                        }))
                        .on_click(cx.listener(move |studio, _, _, cx| {
                            studio.focused = pane;
                            studio.send_focused(cx);
                            cx.notify();
                        })),
                ),
        );
        bar
    }

    fn toggle_quick_panel(&mut self, cx: &mut Context<Self>) {
        self.quick_open = !self.quick_open;
        cx.notify();
    }

    fn render_node(&mut self, node: &Layout, path: &[usize], theme: &Palette, window: &mut Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        match node {
            Layout::Pane { id, session_id } => self.pane_card(*id, session_id.clone(), theme, cx),
            Layout::Split { axis, children } => {
                let axis = *axis;
                let children = children.clone();
                let count = children.len();
                let path_vec = path.to_vec();
                let bounds_store = self.split_bounds.clone();
                let key: Vec<u64> = node.panes().into_iter().map(|(id, _)| id).collect();
                let weights = normalized_split_weights(
                    self.split_ratios.get(&path_vec).map(Vec::as_slice),
                    count,
                );
                let mut group = div()
                    .id(SharedString::from(format!("split-{key:?}")))
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .on_prepaint(move |layout, _, _| {
                        bounds_store.borrow_mut().insert(
                            path_vec.clone(),
                            (layout.bounds.size.width.as_f32(), layout.bounds.size.height.as_f32()),
                        );
                    });
                if axis == Axis::Vertical {
                    group = group.flex_col();
                }
                let acc = theme.acc;
                for (index, child) in children.into_iter().enumerate() {
                    let mut child_path = path.to_vec();
                    child_path.push(index);
                    group = group.child(
                        self.render_node(&child, &child_path, theme, window, cx)
                            .flex_grow(weights[index])
                            .flex_basis(px(0.))
                            .min_w(px(0.))
                            .min_h(px(0.)),
                    );
                    if index + 1 < count {
                        let active = self.split_drag.as_ref().is_some_and(|drag| {
                            drag.path.as_slice() == path && drag.left_index == index
                        });
                        let drag_path = path.to_vec();
                        let resizer_bounds = self.split_bounds.clone();
                        let bar = div()
                            .rounded(px(1.))
                            .bg(if active { rgb(theme.acc) } else { rgba(0x00000000) });
                        let resizer = div()
                            .id(SharedString::from(format!("split-resizer-{key:?}-{index}")))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |style| style.bg(rgba((acc << 8) | 0x22)));
                        let resizer = match axis {
                            Axis::Horizontal => resizer
                                .w(px(PANEL_GAP))
                                .h_full()
                                .cursor_col_resize()
                                .child(bar.w(px(2.)).h_full()),
                            Axis::Vertical => resizer
                                .h(px(PANEL_GAP))
                                .w_full()
                                .cursor_row_resize()
                                .child(bar.h(px(2.)).w_full()),
                        };
                        let resizer = resizer.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |studio, event: &gpui::MouseDownEvent, _, cx| {
                                let Some(&(w, h)) = resizer_bounds.borrow().get(&drag_path) else {
                                    return;
                                };
                                let total_span = match axis {
                                    Axis::Horizontal => w,
                                    Axis::Vertical => h,
                                };
                                let available_span = (total_span - PANEL_GAP * (count - 1) as f32).max(1.);
                                let current = normalized_split_weights(
                                    studio.split_ratios.get(&drag_path).map(Vec::as_slice),
                                    count,
                                );
                                let start_left_weight = current[index];
                                let start_pair_total = current[index] + current[index + 1];
                                studio.split_ratios.insert(drag_path.clone(), current);
                                let start_pos = match axis {
                                    Axis::Horizontal => event.position.x.as_f32(),
                                    Axis::Vertical => event.position.y.as_f32(),
                                };
                                studio.split_drag = Some(SplitDrag {
                                    path: drag_path.clone(),
                                    axis,
                                    left_index: index,
                                    start_pos,
                                    available_span,
                                    start_left_weight,
                                    start_pair_total,
                                });
                                studio.picker = None;
                                studio.menu = None;
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        );
                        group = group.child(resizer);
                    }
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
            .child(self.card_actions(id, theme, cx))
            .when(!self.send_hidden, |card| card.child(self.sendbar(theme, id, cx)))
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
        side_panel(theme, self.right_width())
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
        let (rx_series, tx_series) = stats.map(|stats| (stats.rx_series, stats.tx_series)).unwrap_or_default();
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
            .child(throughput_chart(theme, rx_series, tx_series))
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
                .child(system_icon(if self.font_open { "\u{E70D}" } else { "\u{E76C}" }, 10.).text_color(rgb(theme.t2)))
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
                .child(system_icon("\u{E70D}", 10.).text_color(rgb(theme.t2)))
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
            .shadow(vec![gpui::BoxShadow::new(px(0.), px(10.), rgba(0x00000066)).blur_radius(px(30.))])
            // 菜单自身吞掉左键按下：根节点的 on_mouse_down 会清空菜单，
            // 若冒泡上去菜单在 mouse up 之前就消失，on_click 永远不触发。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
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
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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

fn device_subtitle(device: &DeviceRecord) -> String {
    if device.transport == "tcp-server" {
        format!("TCP Server · {}:{}", device.tcp_host, device.tcp_port)
    } else if device.transport == "tcp-client" {
        format!("TCP Client · {}:{}", device.tcp_host, device.tcp_port)
    } else {
        format!("{} · {} {}", device.port, device.baud_rate, framing_label(device))
    }
}

fn tcp_key(role: TcpRole, host: &str, port: u16) -> String {
    match role {
        TcpRole::Client => format!("tcp-client:{host}:{port}"),
        TcpRole::Server => format!("tcp-server:{host}:{port}"),
    }
}

fn tcp_label(role: TcpRole, host: &str, port: u16) -> String {
    match role {
        TcpRole::Client => format!("TCP Client {host}:{port}"),
        TcpRole::Server => format!("TCP Server {host}:{port}"),
    }
}

fn session_tab_label(full_name: &str) -> &str {
    full_name
        .strip_prefix("TCP Client ")
        .or_else(|| full_name.strip_prefix("TCP Server "))
        .unwrap_or(full_name)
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

fn throughput_chart(theme: &Palette, rx: Vec<u64>, tx: Vec<u64>) -> gpui::Div {
    let count = rx.len().max(tx.len());
    let max = rx.iter().chain(&tx).copied().max().unwrap_or(0);
    let colors = [rgb(theme.rx), rgb(theme.tx)];
    let bars = gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let width = bounds.size.width.as_f32();
            let height = bounds.size.height.as_f32();
            if max == 0 || width <= 0. || height <= 0. {
                return;
            }
            let step = width / (2 * count) as f32;
            let bar_width = step - (step * 0.5).min(1.);
            for (channel, series) in [rx, tx].into_iter().enumerate() {
                for (index, value) in series.into_iter().enumerate() {
                    if value == 0 {
                        continue;
                    }
                    let x = (2 * index + channel) as f32 * step;
                    let h = (height * (value as f32 / max as f32)).max(1.).min(height);
                    let origin = bounds.origin + gpui::point(px(x), px(height - h));
                    let rect = gpui::Bounds::new(origin, gpui::size(px(bar_width), px(h)));
                    window.paint_quad(gpui::PaintQuad::new(rect).background(colors[channel]));
                }
            }
        },
    ).size_full();
    div()
        .relative()
        .h(px(72.))
        .w_full()
        .child(bars)
        .child(
            div()
                .absolute()
                .top(px(0.))
                .right(px(2.))
                .text_size(px(9.))
                .line_height(px(12.))
                .text_color(rgb(theme.t3))
                .child(format_rate(max)),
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

/// 工具栏操作图标。
#[derive(Clone, Copy)]
enum ActionIcon {
    Quick,
    Copy,
    Export,
    Clear,
    Sliders,
    Power,
}

fn action_icon(icon: ActionIcon, theme: &Palette, quick_open: bool) -> gpui::AnyElement {
    let glyph = match icon {
        ActionIcon::Quick => {
            let color = if quick_open { theme.acc } else { theme.t2 };
            return bolt_icon(rgb(color), rgb(theme.t1)).into_any_element();
        }
        ActionIcon::Copy => "\u{E8C8}",
        ActionIcon::Export => "\u{E896}",
        ActionIcon::Clear => "\u{E74D}",
        ActionIcon::Sliders => "\u{E713}",
        ActionIcon::Power => "\u{E7E8}",
    };
    system_icon(glyph, 14.).into_any_element()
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

fn bottom_action_button(id: impl Into<gpui::ElementId>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .font_family("Microsoft YaHei")
        .text_size(px(12.))
        .line_height(px(20.))
        .whitespace(gpui::WhiteSpace::Nowrap)
        .child(label)
}

fn set_quick_add_anchor(anchor: &Cell<Option<gpui::Bounds<gpui::Pixels>>>, bounds: gpui::Bounds<gpui::Pixels>) {
    // 分栏时优先选择最靠下的按钮，同高时选择最靠右的按钮。
    if anchor.get().is_none_or(|current| {
        (bounds.bottom(), bounds.right()) > (current.bottom(), current.right())
    }) {
        anchor.set(Some(bounds));
    }
}

fn side_panel(theme: &Palette, width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .h_full()
        .relative()
        .min_h(px(0.))
        .flex_none()
        .flex()
        .bg(rgb(theme.bg1))
        .border_1()
        .border_color(rgba(theme.line))
        .rounded(px(10.))
        .overflow_hidden()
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

fn detected_tcp_hosts(role: TcpRole) -> Vec<String> {
    let mut hosts = Vec::new();
    if role == TcpRole::Server {
        hosts.push("0.0.0.0".into());
    }
    hosts.push("127.0.0.1".into());
    for ip in local_ipv4_addresses() {
        if !hosts.iter().any(|host| host == &ip) {
            hosts.push(ip);
        }
    }
    hosts
}

fn local_ipv4_addresses() -> Vec<String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16_384u32;
    let mut buffer = vec![0u8; size as usize];
    let mut result = unsafe {
        GetAdaptersAddresses(
            AF_INET.0 as u32,
            flags,
            None,
            Some(buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
            &mut size,
        )
    };
    if result == 111 {
        buffer.resize(size as usize, 0);
        result = unsafe {
            GetAdaptersAddresses(
                AF_INET.0 as u32,
                flags,
                None,
                Some(buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut size,
            )
        };
    }
    if result != 0 {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut adapter = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !adapter.is_null() {
        let mut unicast = unsafe { (*adapter).FirstUnicastAddress };
        while !unicast.is_null() {
            let sockaddr = unsafe { (*unicast).Address.lpSockaddr };
            if !sockaddr.is_null() && unsafe { (*sockaddr).sa_family } == AF_INET {
                let sin = unsafe { &*sockaddr.cast::<SOCKADDR_IN>() };
                let octets = unsafe { sin.sin_addr.S_un.S_un_b };
                let ip = format!("{}.{}.{}.{}", octets.s_b1, octets.s_b2, octets.s_b3, octets.s_b4);
                if ip != "127.0.0.1" && ip != "0.0.0.0" && !found.iter().any(|item| item == &ip) {
                    found.push(ip);
                }
            }
            unicast = unsafe { (*unicast).Next };
        }
        adapter = unsafe { (*adapter).Next };
    }
    found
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
        Picker::TcpHost => "tcp-host",
    }
}

fn window_glyph(glyph: WindowGlyph) -> &'static str {
    match glyph {
        WindowGlyph::Minimize => "\u{E921}",
        WindowGlyph::Maximize => "\u{E922}",
        WindowGlyph::Restore => "\u{E923}",
        WindowGlyph::Close => "\u{E8BB}",
    }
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

// Solid rounded TCP Client/Server network glyph (20x20 grid matches 16px @ 1.25x DPI).
const TCP_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20" fill="none">
  <path d="M9 6h2v3h3.2A1.8 1.8 0 0 1 16 10.8V14h-2v-3H6v3H4v-3.2A1.8 1.8 0 0 1 5.8 9H9V6Z" fill="#000"/>
  <rect x="6" y="2" width="8" height="5" rx="1.6" fill="#000"/>
  <rect x="2" y="13" width="6" height="5" rx="1.6" fill="#000"/>
  <rect x="12" y="13" width="6" height="5" rx="1.6" fill="#000"/>
</svg>"##;

fn tcp_icon(mark: gpui::Rgba) -> gpui::Svg {
    svg().data(TCP_ICON_SVG).size(px(16.)).text_color(mark)
}

// Solid rounded plug glyph matching TCP_ICON_SVG (20x20 grid matches 16px @ 1.25x DPI).
const PLUG_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20" fill="none">
  <rect x="6" y="2" width="2" height="5" rx="1" fill="#000"/>
  <rect x="12" y="2" width="2" height="5" rx="1" fill="#000"/>
  <rect x="3" y="6" width="14" height="2" rx="1" fill="#000"/>
  <path d="M5 7h10v3a4 4 0 0 1-4 4H9a4 4 0 0 1-4-4V7Z" fill="#000"/>
  <rect x="9" y="13" width="2" height="5" rx="1" fill="#000"/>
</svg>"##;

fn plug_icon(mark: gpui::Rgba) -> gpui::Svg {
    svg().data(PLUG_ICON_SVG).size(px(16.)).text_color(mark)
}

// Solid round vertical lightning bolt used as the quick-command send button icon.
const BOLT_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="none" viewBox="0 0 24 24"><path fill="#000" d="M12.12 1.284c.95-1.02 2.685-.263 2.584 1.128l-.016.14L13.67 9h6.302c1.251 0 1.952 1.443 1.178 2.427l-9.177 11.68c-.955 1.216-2.902.367-2.661-1.16L10.33 15.5H4.028c-1.251 0-1.952-1.443-1.178-2.427l9.177-11.68z"/></svg>"##;

fn bolt_icon(mark: gpui::Rgba, hover: gpui::Rgba) -> gpui::Svg {
    svg()
        .data(BOLT_ICON_SVG)
        .size(px(16.))
        .text_color(mark)
        .hover(move |style| style.text_color(hover))
}

// Solid round bin icon (round/solid/bin.svg) used as the quick-command delete button icon.
const BIN_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="none" viewBox="0 0 24 24"><path fill="#000" d="M19 9a1 1 0 0 1 1 1v9a4 4 0 0 1-4 4H8a4 4 0 0 1-4-4v-9a1 1 0 0 1 1-1h3v9a1 1 0 1 0 2 0V9h4v9a1 1 0 1 0 2 0V9zm-6-8a3 3 0 0 1 3 3v1h5a1 1 0 1 1 0 2H3a1 1 0 0 1 0-2h5V4a3 3 0 0 1 3-3zm-2 2a1 1 0 0 0-1 1v1h4V4a1 1 0 0 0-1-1z"/></svg>"##;

fn bin_icon(mark: gpui::Rgba, hover: gpui::Rgba, size: f32) -> gpui::Svg {
    svg()
        .data(BIN_ICON_SVG)
        .size(px(size))
        .text_color(mark)
        .hover(move |style| style.text_color(hover))
}

// Solid round clockwise loop arrows (round/solid/arrows-rotate-cw-horizontal.svg).
const LOOP_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="none" viewBox="0 0 24 24"><path fill="#000" d="M21.553 11.938a1 1 0 0 1 .896 1.093l-.053.438a10.5 10.5 0 0 1-15.674 7.607 11 11 0 0 1-1.126-.759l-2.389 2.39A1 1 0 0 1 1.5 22v-6.5l.005-.102A1 1 0 0 1 2.5 14.5H9a1 1 0 0 1 .707 1.707L7.024 18.89q.339.245.703.459a8.5 8.5 0 0 0 12.732-6.513l.015-.102c.1-.496.564-.846 1.079-.796m-.76-10.645A1 1 0 0 1 22.5 2v6.5a1 1 0 0 1-1 1H15a1 1 0 0 1-.707-1.707l2.682-2.683a8.5 8.5 0 0 0-13.442 6.152 1 1 0 0 1-1.993-.173 10.5 10.5 0 0 1 15.634-8.226c.43.244.84.52 1.23.819z"/></svg>"##;

fn loop_icon(mark: gpui::Rgba, hover: gpui::Rgba, size: f32) -> gpui::Svg {
    svg()
        .data(LOOP_ICON_SVG)
        .size(px(size))
        .text_color(mark)
        .hover(move |style| style.text_color(hover))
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

fn quick_logical(text: &str) -> String {
    text.chars().filter(|ch| *ch != '\n' && *ch != '\r').collect()
}

/// 快捷指令是否真正填了内容：只有换行或空白符的空框不算。
fn quick_cmd_filled(cmd: &str) -> bool {
    !quick_logical(cmd).trim().is_empty()
}

fn quick_selection_range(ids: &[&str], anchor: Option<&str>, target: &str) -> HashSet<String> {
    let mut selected = HashSet::new();
    let Some(target_idx) = ids.iter().position(|id| *id == target) else {
        return selected;
    };
    let anchor_idx = anchor
        .and_then(|anchor| ids.iter().position(|id| *id == anchor))
        .unwrap_or(target_idx);
    let (lo, hi) = if anchor_idx <= target_idx {
        (anchor_idx, target_idx)
    } else {
        (target_idx, anchor_idx)
    };
    for id in &ids[lo..=hi] {
        selected.insert((*id).to_owned());
    }
    selected
}

fn parse_loop_total(raw: &str) -> Option<u32> {
    let value = raw.trim().parse::<u32>().ok()?;
    if (1..=LOOP_MAX_TOTAL).contains(&value) {
        Some(value)
    } else {
        None
    }
}

fn move_quick_index(ids: &[&str], from_id: &str, to_id: &str) -> Option<(usize, usize)> {
    if from_id == to_id {
        return None;
    }
    let from = ids.iter().position(|id| *id == from_id)?;
    let to = ids.iter().position(|id| *id == to_id)?;
    Some((from, to))
}

fn quick_drop_target(bounds: &[(String, f32, f32)], y: f32) -> Option<String> {
    let first = bounds.first()?;
    if y <= first.1 {
        return Some(first.0.clone());
    }
    let last = bounds.last()?;
    if y >= last.2 {
        return Some(last.0.clone());
    }
    if let Some((id, _, _)) = bounds.iter().find(|(_, top, bottom)| y >= *top && y <= *bottom) {
        return Some(id.clone());
    }
    bounds
        .iter()
        .min_by(|a, b| {
            let da = ((a.1 + a.2) * 0.5 - y).abs();
            let db = ((b.1 + b.2) * 0.5 - y).abs();
            da.total_cmp(&db)
        })
        .map(|(id, _, _)| id.clone())
}

fn next_quick_selection_after_delete(ids: &[&str], deleted: &HashSet<String>) -> Option<String> {
    let first_removed = ids.iter().position(|id| deleted.contains(*id))?;
    let remaining: Vec<&str> = ids.iter().copied().filter(|id| !deleted.contains(*id)).collect();
    if remaining.is_empty() {
        return None;
    }
    let next_idx = first_removed.min(remaining.len() - 1);
    Some(remaining[next_idx].to_owned())
}

fn normalized_split_weights(existing: Option<&[f32]>, len: usize) -> Vec<f32> {
    if len == 0 {
        return Vec::new();
    }
    if let Some(weights) = existing {
        if weights.len() == len {
            let sum: f32 = weights.iter().copied().filter(|w| w.is_finite() && *w > 0.0).sum();
            if sum > 0.0 && weights.iter().all(|w| w.is_finite() && *w > 0.0) {
                return weights.iter().map(|w| *w / sum).collect();
            }
        }
    }
    vec![1.0 / len as f32; len]
}

fn apply_split_drag(
    weights: &mut [f32],
    left_index: usize,
    start_left_weight: f32,
    start_pair_total: f32,
    delta_px: f32,
    available_span: f32,
    min_pane_px: f32,
) -> bool {
    if available_span <= 1.0 || left_index + 1 >= weights.len() || start_pair_total <= 0.0 {
        return false;
    }
    let min_w = (min_pane_px / available_span).clamp(0.05, start_pair_total * 0.45);
    let new_left = (start_left_weight + delta_px / available_span).clamp(min_w, start_pair_total - min_w);
    let new_right = start_pair_total - new_left;
    if (weights[left_index] - new_left).abs() <= 0.0005 && (weights[left_index + 1] - new_right).abs() <= 0.0005 {
        return false;
    }
    weights[left_index] = new_left;
    weights[left_index + 1] = new_right;
    true
}

fn collect_split_paths(node: &Layout, path: &mut Vec<usize>, out: &mut HashSet<Vec<usize>>) {
    if let Layout::Split { children, .. } = node {
        out.insert(path.clone());
        for (index, child) in children.iter().enumerate() {
            path.push(index);
            collect_split_paths(child, path, out);
            path.pop();
        }
    }
}

fn wrap_quick_command(window: &Window, text: &str, font: &str, font_size: f32, text_width: f32) -> String {
    let width_limit = (text_width - QUICK_CELL_PAD_X * 2.).max(20.);
    let mut style = window.text_style();
    style.font_family = font.to_owned().into();
    style.font_size = px(font_size).into();
    let mut out = String::new();
    let mut line = String::new();
    for ch in text.chars() {
        let mut next = line.clone();
        next.push(ch);
        let run = style.to_run(next.len());
        let width = window.text_system().shape_line(next.clone().into(), px(font_size), &[run]).width;
        if !line.is_empty() && width.as_f32() > width_limit {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&line);
            line.clear();
            line.push(ch);
        } else {
            line.push(ch);
        }
    }
    if !line.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    out
}

fn settings_path() -> PathBuf {
    let base = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    base.join("comet-serial-studio").join("settings.json")
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        apply_split_drag, collect_split_paths, move_quick_index, next_quick_selection_after_delete,
        normalized_split_weights, parse_loop_total, quick_cmd_filled, quick_drop_target,
        quick_logical, quick_selection_range, session_tab_label, Filters, Layout, LogDir,
        LogSelection, LoopStep, LoopTest, SessionStore, SplitDirection, TextPoint,
    };

    #[test]
    fn session_tab_label_strips_tcp_role_prefix_only_for_display() {
        assert_eq!(session_tab_label("TCP Client 192.168.1.120:8000"), "192.168.1.120:8000");
        assert_eq!(session_tab_label("TCP Server 0.0.0.0:9000"), "0.0.0.0:9000");
        assert_eq!(session_tab_label("COM4"), "COM4");
        assert_eq!(session_tab_label("调试设备"), "调试设备");
    }

    #[test]
    fn split_drag_resizes_adjacent_panes_symmetrically_and_respects_minimum() {
        let mut weights = normalized_split_weights(None, 2);
        assert_eq!(weights, vec![0.5, 0.5]);

        assert!(apply_split_drag(&mut weights, 0, 0.5, 1.0, 100.0, 1000.0, 120.0));
        assert!((weights[0] - 0.6).abs() < 1e-5);
        assert!((weights[1] - 0.4).abs() < 1e-5);

        // 拖动超出最小宽度限制时应钳制到 min_pane_px / available_span，而非把窗格压成 0。
        assert!(apply_split_drag(&mut weights, 0, 0.5, 1.0, -900.0, 1000.0, 120.0));
        assert!((weights[0] - 0.12).abs() < 1e-5);
        assert!((weights[1] - 0.88).abs() < 1e-5);

        // 树路径收集与裁剪：子分栏被关闭后，其路径应不再存在，而父分栏路径保留。
        let tree = Layout::pane(1, None)
            .split(1, SplitDirection::Right, 2, "s2")
            .split(2, SplitDirection::Down, 3, "s3");
        let mut paths = HashSet::new();
        collect_split_paths(&tree, &mut Vec::new(), &mut paths);
        assert!(paths.contains(&vec![]));
        assert!(paths.contains(&vec![1]));

        let collapsed = tree.close_pane(3).unwrap();
        paths.clear();
        collect_split_paths(&collapsed, &mut Vec::new(), &mut paths);
        assert_eq!(paths, HashSet::from([vec![]]));
    }

    #[test]
    fn quick_drag_helpers_resolve_target_and_move_indices() {
        let bounds = vec![
            ("q1".to_owned(), 40.0, 76.0),
            ("q2".to_owned(), 76.0, 112.0),
            ("q3".to_owned(), 112.0, 148.0),
        ];
        assert_eq!(quick_drop_target(&bounds, 10.0), Some("q1".into()));
        assert_eq!(quick_drop_target(&bounds, 90.0), Some("q2".into()));
        assert_eq!(quick_drop_target(&bounds, 200.0), Some("q3".into()));
        assert_eq!(quick_drop_target(&[], 50.0), None);

        let ids = ["q1", "q2", "q3"];
        assert_eq!(move_quick_index(&ids, "q2", "q2"), None);
        assert_eq!(move_quick_index(&ids, "q3", "q1"), Some((2, 0)));
        assert_eq!(move_quick_index(&ids, "q1", "q3"), Some((0, 2)));
        assert_eq!(move_quick_index(&ids, "missing", "q1"), None);
    }

    #[test]
    fn parse_loop_total_enforces_positive_bounded_integer() {
        assert_eq!(parse_loop_total("1"), Some(1));
        assert_eq!(parse_loop_total(" 10 "), Some(10));
        assert_eq!(parse_loop_total("9999"), Some(9999));
        assert_eq!(parse_loop_total("0"), None);
        assert_eq!(parse_loop_total("-3"), None);
        assert_eq!(parse_loop_total("10000"), None);
        assert_eq!(parse_loop_total("abc"), None);
        assert_eq!(parse_loop_total(""), None);
    }

    #[test]
    fn loop_test_advances_sequentially_and_detects_completion_and_timeout() {
        let start = std::time::Instant::now();
        let mut state = LoopTest::new(
            "s1".into(),
            vec!["cmd1".into(), "cmd2".into()],
            2,
            start,
        );
        assert_eq!(state.current_cmd(), "cmd1");
        assert!(!state.is_timed_out(start + std::time::Duration::from_secs(4), std::time::Duration::from_secs(5)));
        assert!(state.is_timed_out(start + std::time::Duration::from_secs(5), std::time::Duration::from_secs(5)));

        assert_eq!(state.advance(), LoopStep::Send { round: 1, cmd: "cmd2".into() });
        assert_eq!(state.advance(), LoopStep::Send { round: 2, cmd: "cmd1".into() });
        assert_eq!(state.advance(), LoopStep::Send { round: 2, cmd: "cmd2".into() });
        assert_eq!(state.advance(), LoopStep::Complete { total: 2 });
    }

    #[test]
    fn quick_selection_range_covers_forward_and_backward_shift_clicks() {
        let ids = ["q1", "q2", "q3", "q4", "q5"];
        let forward = quick_selection_range(&ids, Some("q2"), "q4");
        assert_eq!(forward, HashSet::from(["q2".into(), "q3".into(), "q4".into()]));

        let backward = quick_selection_range(&ids, Some("q4"), "q1");
        assert_eq!(backward, HashSet::from(["q1".into(), "q2".into(), "q3".into(), "q4".into()]));

        let no_anchor = quick_selection_range(&ids, None, "q3");
        assert_eq!(no_anchor, HashSet::from(["q3".into()]));

        let missing_anchor = quick_selection_range(&ids, Some("gone"), "q5");
        assert_eq!(missing_anchor, HashSet::from(["q5".into()]));
    }

    #[test]
    fn quick_delete_moves_selection_to_next_row_or_new_last_row() {
        let ids = ["q1", "q2", "q3", "q4", "q5"];

        assert_eq!(
            next_quick_selection_after_delete(&ids, &HashSet::from(["q2".into()])),
            Some("q3".into()),
        );
        assert_eq!(
            next_quick_selection_after_delete(&ids, &HashSet::from(["q5".into()])),
            Some("q4".into()),
        );
        assert_eq!(
            next_quick_selection_after_delete(&ids, &HashSet::from(["q2".into(), "q3".into(), "q4".into()])),
            Some("q5".into()),
        );
        assert_eq!(
            next_quick_selection_after_delete(&ids, &HashSet::from(["q3".into(), "q4".into(), "q5".into()])),
            Some("q2".into()),
        );
        let all: HashSet<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        assert_eq!(next_quick_selection_after_delete(&ids, &all), None);
    }

    #[test]
    fn blank_quick_commands_are_dropped() {
        assert!(!quick_cmd_filled(""));
        assert!(!quick_cmd_filled("  \n\r\t "));
        assert!(quick_cmd_filled("pat,1,1"));
        assert!(quick_cmd_filled("AT+RST\n"));
    }

    #[test]
    fn reverse_selection_copies_visible_utf8_and_preserves_blank_lines() {
        let mut sessions = SessionStore::new();
        let session = sessions.create("日志");
        let first = sessions.add_line(&session, LogDir::Rx, "  A中文  ", 0);
        sessions.add_line(&session, LogDir::Tx, "隐藏", 0);
        sessions.add_line(&session, LogDir::Rx, "  ", 0);
        let last = sessions.add_line(&session, LogDir::Sys, "末行", 0);
        let filters = Filters { rx: true, tx: false, sys: true };
        let mut sel = LogSelection {
            pane: 1,
            session,
            anchor: TextPoint { line_id: last.id, byte: 4 },
            head: TextPoint { line_id: first.id, byte: 1 },
        };
        let lines = sessions.visible_lines(&sel.session);
        assert_eq!(sel.selected_text(lines, &filters), Some(("中文\n\n末".into(), 3)));
        sel.head = sel.anchor;
        assert_eq!(sel.selected_text(lines, &filters), None);
        sessions.clear(&sel.session);
        sessions.add_line(&sel.session, LogDir::Rx, "新行", 0);
        assert_eq!(sel.selected_text(sessions.visible_lines(&sel.session), &filters), None);
    }

    #[test]
    fn long_quick_command_keeps_logical_text_after_wrap_marks() {
        assert_eq!(quick_logical("aaaa\naaaa"), "aaaaaaaa");
    }
}

fn worker_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join("comet-serial-worker.exe")))
        .unwrap_or_else(|| PathBuf::from("comet-serial-worker.exe"))
}
