use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use comet_core::{
    build_frame, normalize_hex, Axis, DeviceRecord, Filters, Frame, FrameParser, Layout, LogDir,
    LogLine, ParseEvent, PortTable, ReceiveEncoding, SerialConfig, SessionStore,
    Settings, SettingsStore, SplitDirection,
};
use comet_serial::{serial_ports, Modem, Reply, SerialHost};
use gpui::{
    deferred, div, prelude::*, px, rgb, rgba, ClipboardItem,
    Context, Entity, MouseButton, ScrollHandle, ScrollStrategy, SharedString, UniformListScrollHandle, Window,
    WindowControlArea, uniform_list,
};
use gpui_ce_elements::editable_text::{text_input, EditableTextState, StringStorage, TextChanged};

use crate::theme::{self, Palette};

const BAUDS: &[u32] = &[9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];
const TITLE_CONTROL_SIZE: f32 = 32.;
const PANEL_GAP: f32 = 6.;
const SIDE_PANEL_WIDTH: f32 = 256.;
// 优先压缩状态点和关闭按钮两侧的留白，再截断会话名。
const TAB_ICON_SHRINK: f32 = 100.;
const TAB_COLORS: &[u32] = &[
    0x3B8CFF, 0x21B568, 0xF25E61, 0xFFD166, 0xAC9CFF, 0x6FD3E8, 0xFF7AAB, 0xF0A24B,
    0x5ADB9B, 0xC08BFF, 0xFF8A5B, 0x7DFFC3, 0xF07178, 0x84CBFF, 0xE6C36A, 0xB9A6FF,
];
const ENCODINGS: &[(ReceiveEncoding, &str)] = &[
    (ReceiveEncoding::Auto, "自动"),
    (ReceiveEncoding::Utf8, "UTF-8"),
    (ReceiveEncoding::Gb18030, "GB18030"),
    (ReceiveEncoding::Utf16Le, "UTF-16LE"),
    (ReceiveEncoding::Utf16Be, "UTF-16BE"),
    (ReceiveEncoding::Big5, "Big5"),
    (ReceiveEncoding::ShiftJis, "Shift_JIS"),
    (ReceiveEncoding::Windows1252, "Windows-1252"),
];

enum UiMsg {
    Connected {
        session: String,
        path: String,
        host: SerialHost,
        result: Result<Modem, String>,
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
    busy: bool,
    frame: Option<Frame>,
    modem: Modem,
    scroll: UniformListScrollHandle,
    last_timer: Instant,
    last_tick: Instant,
    scrolled_lines: usize,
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

impl Studio {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let path = settings_path();
        let store = SettingsStore::load(&path);
        let settings = store.get();
        let device_name = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let search = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let send = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let mut sends = HashMap::new();
        sends.insert(1, send.clone());
        let subs = vec![
            cx.subscribe(&device_name, |_, _, _: &TextChanged, cx| cx.notify()),
            cx.subscribe(&search, |_, _, _: &TextChanged, cx| cx.notify()),
            cx.subscribe(&send, |_, _, _: &TextChanged, cx| cx.notify()),
        ];
        let mut panes = HashMap::new();
        panes.insert(1, PaneUi {
            hex: false,
            show_ts: settings.show_ts,
            auto_scroll: settings.auto_scroll,
            filters: settings.filters.clone(),
        });
        let (inbox_tx, inbox) = std::sync::mpsc::channel();
        let studio = Self {
            form: settings.serial.clone(),
            nav_hidden: false,
            insp_hidden: settings.insp_hidden,
            send_hidden: settings.send_hidden,
            font_open: !settings.font_collapsed,
            store,
            settings,
            sessions: SessionStore::new(),
            ports: PortTable::default(),
            links: HashMap::new(),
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
            port_names: serial_ports(),
            device_name,
            search,
            toast: String::new(),
            busy: false,
            frame: None,
            modem: Modem { dtr: true, rts: false, dsr: false, cts: false, dcd: false },
            scroll: UniformListScrollHandle::new(),
            last_timer: Instant::now(),
            last_tick: Instant::now(),
            scrolled_lines: 0,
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
        while let Ok(message) = self.inbox.try_recv() {
            dirty = true;
            let UiMsg::Connected { session, path, host, result } = message;
                self.busy = false;
                match result {
                    Ok(modem) => {
                        self.modem = modem;
                        self.links.insert(session, Link { host, parser: FrameParser::new(), path: path.clone() });
                        self.toast = format!("已连接 {path}");
                    }
                    Err(error) => {
                        self.ports.disconnect(&session);
                        self.toast = error;
                    }
                }
        }
        let ids: Vec<String> = self.links.keys().cloned().collect();
        for id in ids {
            let Some(link) = self.links.get_mut(&id) else { continue };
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
                self.toast = error;
                self.ports.disconnect(&id);
                self.links.remove(&id);
            }
        }
        if self.last_tick.elapsed() >= Duration::from_secs(1) {
            self.last_tick = Instant::now();
            self.sessions.tick();
            dirty = true;
        }
        dirty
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

    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let mut config = self.form.clone();
        if config.path.is_empty() {
            config.path = self.port_names.first().cloned().unwrap_or_else(|| "COM3".into());
        }
        let name = self.device_name.read(cx).as_str().trim().to_string();
        let name = if name.is_empty() { config.path.clone() } else { name };
        let session = if let Some(current) = self.focused_session().filter(|_| !self.draft) {
            current
        } else {
            let id = self.sessions.create(name.clone());
            self.order.push(id.clone());
            self.tab_scroll.scroll_to_item(self.order.len() - 1);
            self.assign_tab_color(&id);
            self.layout = self.layout.set_session(self.focused, Some(id.clone()));
            self.draft = false;
            self.nav_hidden = self.settings.nav_hidden;
            id
        };
        self.sessions.rename(&session, name);
        if let Err(error) = self.ports.connect(&session, &config.path) {
            self.toast = error;
            return;
        }
        self.sessions.reset_receive_text(&session, config.receive_encoding);
        self.settings.serial = config.clone();
        self.save();
        self.remember_device(cx);
        self.busy = true;
        let tx = self.inbox_tx.clone();
        let opened = config.clone();
        let session_for_thread = session.clone();
        std::thread::spawn(move || {
            let host = SerialHost::spawn(worker_path(), Duration::from_secs(8), Duration::from_secs(4));
            let result = host.open(opened);
            let _ = tx.send(UiMsg::Connected {
                session: session_for_thread,
                path: config.path,
                host,
                result,
            });
        });
        let _ = cx;
    }

    fn disconnect_focused(&mut self) {
        let Some(session) = self.focused_session() else { return };
        if let Some(link) = self.links.remove(&session) {
            let _ = link.host.close();
            link.host.shutdown();
        }
        self.ports.disconnect(&session);
        self.toast = "已断开".into();
    }

    fn remember_device(&mut self, cx: &mut Context<Self>) {
        let name = self.device_name.read(cx).as_str().trim().to_string();
        let port = self.form.path.clone();
        let name = if name.is_empty() { port.clone() } else { name };
        let id = format!("d-{}-{}", port, self.settings.devices.len());
        self.settings.devices.push(DeviceRecord {
            id,
            name,
            port,
            baud_rate: self.form.baud_rate,
            data_bits: Some(self.form.data_bits),
            stop_bits: Some(self.form.stop_bits),
            flow_control: Some(self.form.flow_control.clone()),
            receive_encoding: Some(self.form.receive_encoding),
            dtr: Some(self.form.dtr),
            rts: Some(self.form.rts),
            chip: "USB-SERIAL".into(),
            tag: String::new(),
            parity: self.form.parity.clone(),
            online: false,
        });
        self.save();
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

    fn test_frame(&mut self, _cx: &mut Context<Self>) {
        let bytes = build_frame(0x03, 1, &[0x2c, 0x01, 0x7f, 0x3c]);
        let Some(session) = self.focused_session() else {
            self.toast = "还没有会话".into();
            return;
        };
        self.sessions.record_rx_bytes(&session, &bytes);
        let events = self.links.get_mut(&session).map(|link| link.parser.push(&bytes));
        if let Some(events) = events {
            self.apply_parse(&session, events);
            if let Some(Err(error)) = self.links.get(&session).map(|link| link.host.write(&bytes)) {
                self.toast = error;
            }
        } else {
            let mut parser = FrameParser::new();
            let events = parser.push(&bytes);
            self.apply_parse(&session, events);
        }
        self.toast = "已发送 F200 测试帧".into();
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
        self.sessions.remove(session);
        self.order.retain(|id| id != session);
        self.tab_colors.remove(session);
        let panes: Vec<u64> = self.layout.panes().into_iter().filter(|(_, id)| id.as_deref() == Some(session)).map(|(pane, _)| pane).collect();
        for pane in panes {
            self.layout = self.layout.set_session(pane, None);
        }
        if self.order.is_empty() {
            self.draft = true;
            self.nav_hidden = true;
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
                cx.notify();
            }))
            .child(self.titlebar(theme, window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .gap(px(PANEL_GAP))
                    .p(px(PANEL_GAP))
                    .min_h(px(0.))
                    .when(!self.nav_hidden, |row| row.child(self.sidebar(theme, cx)))
                    .child(self.main_column(theme, multi, window, cx))
                    .when(!self.insp_hidden, |row| row.child(self.inspector(theme, cx))),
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
            .pl(px(PANEL_GAP + 8.))
            .pr(px(PANEL_GAP))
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
            .window_control_area(WindowControlArea::Drag)
            .when(!self.order.is_empty(), |drag| drag.child(self.session_tabs(theme, cx)));
        let drag = drag.child(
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
                    studio.draft = true;
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
        bar = bar.child(drag);
        bar = bar.child(self.tool_button("insp-toggle", theme, ToolIcon::PanelRight, !self.insp_hidden, true, cx.listener(|studio, _, _, cx| {
            studio.insp_hidden = !studio.insp_hidden;
            studio.settings.insp_hidden = studio.insp_hidden;
            studio.save();
            cx.notify();
        })));
        bar = bar.child(self.tool_button("send-toggle", theme, ToolIcon::PanelBottom, !self.send_hidden, true, cx.listener(|studio, _, _, cx| {
            studio.send_hidden = !studio.send_hidden;
            studio.settings.send_hidden = studio.send_hidden;
            studio.save();
            cx.notify();
        })));
        let maximize = if window.is_maximized() { WindowGlyph::Restore } else { WindowGlyph::Maximize };
        bar = bar.child(self.win_button("win-min", theme, WindowGlyph::Minimize, WindowControlArea::Min, cx.listener(|_, _, window, _| window.minimize_window())));
        bar = bar.child(self.win_button("win-max", theme, maximize, WindowControlArea::Max, cx.listener(|_, _, window, _| window.zoom_window())));
        bar = bar.child(self.win_button("win-close", theme, WindowGlyph::Close, WindowControlArea::Close, cx.listener(|_, _, window, _| window.remove_window())));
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
                if let Some(pane) = studio.layout.pane_of_session(&session) {
                    studio.focused = pane;
                    studio.draft = false;
                }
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
            .bg(rgb(theme.bg3))
            .text_color(rgb(theme.t1))
            .hover(|style| {
                if area == WindowControlArea::Close {
                    style.bg(rgb(0xc42b1c)).text_color(rgb(0xffffff))
                } else {
                    style.bg(rgba(theme.line2))
                }
            })
            .child(window_glyph(glyph))
            .on_click(handler)
    }

    fn tool_button(&self, id: &'static str, theme: &Palette, icon: ToolIcon, on: bool, glow_when_closed: bool, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        let closed = glow_when_closed && !on;
        let color = if on { theme.t1 } else { theme.t2 };
        let mut button = title_button(id)
            .bg(rgb(if on { theme.bg3 } else { theme.bg1 }))
            .hover(|style| style.bg(rgb(theme.bg3)))
            .child(tool_icon(icon, color))
            .on_click(handler);
        if closed {
            button = button.border_1().border_color(rgb(0x4C8DFF));
        }
        button
    }

    fn sidebar(&mut self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let query = self.search.read(cx).as_str().to_lowercase();
        let count = self.settings.devices.len();
        let linked = studio_connected(self);
        let wave = if linked { theme.ok } else { theme.err };
        let mut side = side_panel(theme);
        side = side.child(
            div()
                .w(px(46.))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .py(px(8.))
                .border_r_1()
                .border_color(rgba(theme.line))
                .child(
                    div()
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(rgba((wave << 8) | 0x33))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(pulse_icon(rgb(wave))),
                )
                .child(
                    div()
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(rgba((theme.ok << 8) | 0x2e))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(plug_icon(rgb(theme.ok))),
                ),
        );
        let mut body = div().flex_1().flex().flex_col().min_w(px(0.));
        body = body.child(
            div().px(px(12.)).pt(px(8.)).flex().items_center().gap(px(8.))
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
                            studio.draft = true;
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
            let port = device.port.clone();
            let baud = device.baud_rate;
            let remove_id = device.id.clone();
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
                    .hover(|style| style.bg(rgb(theme.bg2)))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(theme.ok)))
                    .child(
                        div().flex_1().min_w(px(0.)).flex().flex_col()
                            .child(div().truncate().child(device.name.clone()))
                            .child(div().truncate().text_size(px(11.)).line_height(px(17.)).text_color(rgb(theme.t3)).child(format!("{port} · {baud} 8N1"))),
                    )
                    .on_click(cx.listener(move |studio, _, _, cx| {
                        studio.form.path = port.clone();
                        studio.form.baud_rate = baud;
                        studio.draft = true;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id(SharedString::from(format!("drop-{remove_id}")))
                            .px(px(4.))
                            .text_color(rgb(theme.t3))
                            .child("×")
                            .on_mouse_down(MouseButton::Left, cx.listener(move |studio, _, _, cx| {
                                studio.settings.devices.retain(|device| device.id != remove_id);
                                studio.save();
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
                            studio.port_names = serial_ports();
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
                            studio.draft = true;
                            cx.notify();
                        })),
                ),
        );
        side.child(body)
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
        let mut column = div().flex_1().flex().flex_col().min_w(px(0.)).gap(px(PANEL_GAP));
        if !self.draft && !multi {
            column = column.child(self.toolbar(theme, false, cx));
        }
        if !self.toast.is_empty() {
            column = column.child(self.toast_bar(theme, cx));
        }
        if self.draft {
            column = column.child(self.empty_state(theme, cx));
        } else if multi {
            column = column.child(self.render_node(&self.layout.clone(), theme, window, cx).flex_1());
        } else {
            column = column.child(self.log_or_hex(theme, self.focused, cx).flex_1());
            if !self.send_hidden {
                column = column.child(self.sendbar(theme, self.focused, cx));
            }
        }
        column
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
                    .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).child("新建串口会话"))
                    .child(div().text_size(px(12.)).text_color(rgb(theme.t2)).child("确认串口参数后，点击「连接端口」。"))
                    .child(div().text_size(px(12.)).line_height(px(20.)).text_color(rgb(theme.t3)).child("电脑上现在没有任何串口设备在线。请插上开发板或 USB 转串口，然后点左下角「刷新端口」。"))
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
                                studio.picker = Some(Picker::Port);
                                studio.port_names = serial_ports();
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
                                studio.remember_device(cx);
                                studio.toast = "已保存配置，没有打开端口".into();
                                cx.notify();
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
                .child(value.to_string())
                .child(chevron_down(rgb(theme.t2)))
                .id(label)
                .on_click(cx.listener(move |studio, _, _, cx| {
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
                let ports = if self.port_names.is_empty() { vec!["COM3".into()] } else { self.port_names.clone() };
                for port in ports {
                    let value = port.clone();
                    list = list.child(self.option(theme, port, cx.listener(move |studio, _, _, cx| {
                        studio.form.path = value.clone();
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Baud => {
                for baud in BAUDS {
                    let value = *baud;
                    list = list.child(self.option(theme, baud.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.baud_rate = value;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Encoding => {
                for (encoding, label) in ENCODINGS {
                    let value = *encoding;
                    list = list.child(self.option(theme, (*label).to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.receive_encoding = value;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Data => {
                for bits in [8u8, 7, 6, 5] {
                    list = list.child(self.option(theme, bits.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.data_bits = bits;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Stop => {
                for (label, value) in [("1", 1.0f32), ("1.5", 1.5), ("2", 2.0)] {
                    list = list.child(self.option(theme, label.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.stop_bits = value;
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Parity => {
                for (label, value) in [("None", "none"), ("Odd", "odd"), ("Even", "even"), ("Mark", "mark"), ("Space", "space")] {
                    let value = value.to_string();
                    list = list.child(self.option(theme, label.to_string(), cx.listener(move |studio, _, _, cx| {
                        studio.form.parity = value.clone();
                        studio.picker = None;
                        cx.notify();
                    })));
                }
            }
            Picker::Flow => {
                for (label, value) in [("None", "none"), ("RTS/CTS", "rtscts"), ("XON/XOFF", "xonxoff")] {
                    let value = value.to_string();
                    list = list.child(self.option(theme, label.to_string(), cx.listener(move |studio, _, _, cx| {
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

    fn option(&self, theme: &Palette, label: String, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .px(px(8.))
            .py(px(6.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme.bg2)))
            .child(label.clone())
            .id(SharedString::from(label))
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

    fn toolbar(&mut self, theme: &Palette, in_card: bool, cx: &mut Context<Self>) -> gpui::Div {
        let pane = self.focused;
        let ui = self.panes.get(&pane).cloned_filters();
        let mut filters = div().flex().flex_wrap().items_center().gap(px(6.));
        if !in_card {
            filters = filters.child(self.seg(SharedString::from(format!("text-{pane}")), theme, "文本", !ui.hex, cx.listener(move |studio, _, _, cx| {
                if let Some(pane) = studio.panes.get_mut(&pane) { pane.hex = false; }
                cx.notify();
            })));
            filters = filters.child(self.seg(SharedString::from(format!("hex-{pane}")), theme, "HEX", ui.hex, cx.listener(move |studio, _, _, cx| {
                if let Some(pane) = studio.panes.get_mut(&pane) { pane.hex = true; }
                cx.notify();
            })));
        }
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
        let mut actions = div().flex().flex_wrap().items_center().gap(px(4.));
        actions = actions.child(self.icon_button(SharedString::from(format!("test-{pane}")), theme, "测试帧", cx.listener(|studio, _, _, cx| { studio.test_frame(cx); cx.notify(); })));
        actions = actions.child(self.icon_button(SharedString::from(format!("copy-{pane}")), theme, "复制", cx.listener(|studio, _, _, cx| { studio.copy_log(cx); })));
        actions = actions.child(self.icon_button(SharedString::from(format!("export-{pane}")), theme, "导出", cx.listener(|studio, _, _, cx| { studio.export_log(cx); })));
        actions = actions.child(self.icon_button(SharedString::from(format!("clear-{pane}")), theme, "清空", cx.listener(|studio, _, _, cx| {
            if let Some(session) = studio.focused_session() { studio.sessions.clear(&session); }
            cx.notify();
        })));
        actions = actions.child(self.icon_button(SharedString::from(format!("link-{pane}")), theme, if studio_connected(self) { "断开" } else { "设置" }, cx.listener(|studio, _, _, cx| {
            if studio.focused_session().is_some_and(|id| studio.links.contains_key(&id)) {
                studio.disconnect_focused();
            } else {
                studio.draft = true;
            }
            cx.notify();
        })));
        div()
            .flex()
            .flex_wrap()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .px(px(8.))
            .py(px(10.))
            .bg(rgb(theme.bg1))
            .when(!in_card, |bar| bar.border_1().border_color(rgba(theme.line)).rounded(px(10.)))
            .child(filters)
            .child(actions)
    }

    fn seg(&self, id: impl Into<gpui::ElementId>, theme: &Palette, label: &'static str, on: bool, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px(px(8.))
            .h(px(28.))
            .rounded(px(6.))
            .text_size(px(11.))
            .flex()
            .items_center()
            .cursor_pointer()
            .bg(rgb(if on { theme.acc } else { theme.bg3 }))
            .text_color(rgb(if on { accent_text(theme) } else { theme.t2 }))
            .child(label)
            .on_click(handler)
    }

    fn icon_button(&self, id: impl Into<gpui::ElementId>, theme: &Palette, label: &'static str, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px(px(8.))
            .h(px(28.))
            .rounded(px(6.))
            .text_size(px(11.))
            .text_color(rgb(theme.t2))
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme.bg3)).text_color(rgb(theme.t1)))
            .child(label)
            .on_click(handler)
    }

    fn log_or_hex(&mut self, theme: &Palette, pane: u64, _cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let ui = self.panes.get(&pane).cloned_filters();
        let session = self.layout.session_of(pane).flatten();
        if ui.hex {
            return self.hex_view(theme, session.as_deref());
        }
        let lines = session.as_deref().map(|id| self.sessions.visible_lines(id)).unwrap_or_default();
        let shown: Vec<LogLine> = lines.into_iter().filter(|line| filter_on(&ui.filters, line.dir)).collect();
        if ui.auto_scroll && !shown.is_empty() && shown.len() != self.scrolled_lines {
            self.scrolled_lines = shown.len();
            self.scroll.scroll_to_item(shown.len() - 1, ScrollStrategy::Bottom);
        }
        let show_ts = ui.show_ts;
        let font = theme::font_family(&self.settings.font);
        let size = self.settings.font_size as f32;
        let count = shown.len();
        let rx_color = theme.rx;
        let tx_color = theme.tx;
        let warn_color = theme.warn;
        let err_color = theme.err;
        let sys_color = theme.sys;
        let time_color = theme.t3;
        let log_color = theme.log;
        div()
            .id("log-pane")
            .flex_1()
            .min_h(px(0.))
            .bg(rgb(theme.bg0))
            .font_family(font)
            .text_size(px(size))
            .child(
                uniform_list("log", count, move |range, window, _| {
                    let widest_label = LogDir::Warn.label();
                    let run = window.text_style().to_run(widest_label.len());
                    let dir_width = window.text_system()
                        .shape_line(widest_label.into(), px(size), &[run])
                        .width.ceil();
                    range.map(|index| {
                        let line = &shown[index];
                        let color = match line.dir {
                            LogDir::Rx => rx_color,
                            LogDir::Tx => tx_color,
                            LogDir::Warn => warn_color,
                            LogDir::Err => err_color,
                            LogDir::Sys => sys_color,
                        };
                        div()
                            .h(px(size * 1.45))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(12.))
                            .when(show_ts, |row| row.child(div().flex_none().text_color(rgb(time_color)).child(line.ts.clone())))
                            .child(div().flex_none().w(dir_width).text_color(rgb(color)).child(line.dir.label()))
                            .child(div().flex_1().text_color(rgb(log_color)).child(line.text.clone()))
                    }).collect()
                })
                .size_full()
                .track_scroll(&self.scroll),
            )
    }

    fn hex_view(&self, theme: &Palette, session: Option<&str>) -> gpui::Stateful<gpui::Div> {
        let rows = session.map(|id| self.sessions.hex_rows(id, 64)).unwrap_or_default();
        let mut view = div().flex_1().flex().flex_col().id(1020).overflow_y_scroll().font_family(theme::font_family(&self.settings.font)).text_size(px(12.)).p(px(8.));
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
            bar = bar.child(
                text_input(("send", pane as usize))
                    .state(send.downgrade())
                    .placeholder("输入要发送的内容，支持中文")
                    .placeholder_color(rgb(theme.t3))
                    .caret_color(gpui::rgb_to_hsla(rgb(theme.t1)))
                    .w_full()
                    .h(px(56.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(rgb(theme.bg0))
                    .border_1()
                    .border_color(rgba(theme.line2))
                    .font_family("Microsoft YaHei")
                    .line_height(px(20.))
                    .whitespace(gpui::WhiteSpace::Nowrap)
                    .overflow_hidden(),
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
            .child(self.toolbar(theme, true, cx))
            .child(self.log_or_hex(theme, id, cx).flex_1())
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
        side_panel(theme)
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
            .mt(px(8.))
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
            .ml_auto()
            .max_w_full()
            .pl(px(10.))
            .pr(px(4.))
            .py(px(4.))
            .rounded(px(8.))
            .bg(rgb(theme.bg1))
            .border_1()
            .border_color(rgba(theme.line))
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
        if let Some(path) = rfd::FileDialog::new().set_file_name("comet-log.txt").save_file() {
            match std::fs::write(&path, text) {
                Ok(()) => self.toast = format!("已导出 {}", path.display()),
                Err(error) => self.toast = error.to_string(),
            }
        }
        cx.notify();
    }
}

fn studio_connected(studio: &Studio) -> bool {
    studio.focused_session().is_some_and(|id| studio.links.contains_key(&id))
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
    match value {
        "odd" => "Odd",
        "even" => "Even",
        "mark" => "Mark",
        "space" => "Space",
        _ => "None",
    }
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
    let max = rx.iter().chain(tx.iter()).copied().max().unwrap_or(1).max(1) as f32;
    let mut plot = div().h(px(72.)).flex().items_end();
    for index in 0..count {
        let rx_h = rx.get(index).copied().unwrap_or(0) as f32 / max * 64.0;
        let tx_h = tx.get(index).copied().unwrap_or(0) as f32 / max * 64.0;
        plot = plot.child(
            div()
                .flex_1()
                .h_full()
                .relative()
                .child(div().absolute().bottom(px(tx_h)).left(px(0.)).right(px(0.)).h(px(1.)).bg(rgb(theme.tx)))
                .child(div().absolute().bottom(px(rx_h.max(1.0))).left(px(0.)).right(px(0.)).h(px(2.)).rounded_full().bg(rgb(theme.rx))),
        );
    }
    plot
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

fn side_panel(theme: &Palette) -> gpui::Div {
    div()
        .w(px(SIDE_PANEL_WIDTH))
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

fn worker_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join("comet-serial-worker.exe")))
        .unwrap_or_else(|| PathBuf::from("comet-serial-worker.exe"))
}
