use crate::{
    build_frame, crc8, normalize_hex, FrameParser, HexRow, Layout, LogDir, ParseEvent, PortTable,
    ReceiveEncoding, SerialText, SessionStore, Settings, SettingsStore, SplitDirection, VISIBLE_LINE_CAP,
};

fn frames_of(events: Vec<ParseEvent>) -> Vec<crate::Frame> {
    events
        .into_iter()
        .filter_map(|event| match event {
            ParseEvent::Frame(frame) => Some(frame),
            ParseEvent::Text(_) => None,
        })
        .collect()
}

#[test]
fn crc_and_single_frame() {
    let frame = build_frame(0x03, 16, &[0x2c, 0x01, 0x7f, 0x3c]);
    assert_eq!(frame.len(), 9);
    assert_eq!(frame[0], 0xaa);
    assert_eq!(frame[1], 0x55);
    assert_eq!(frame[8], crc8(&[0x03, 0x10, 0x2c, 0x01, 0x7f, 0x3c]));

    let mut parser = FrameParser::new();
    let found = frames_of(parser.push(&frame));
    assert_eq!(found.len(), 1);
    assert!(found[0].crc_ok);
    assert_eq!(found[0].seq, 16);
    assert_eq!(found[0].type_id, 0x03);
    assert_eq!(found[0].type_name, "状态帧");
    assert_eq!(found[0].length, 9);
    assert!(found[0].fields.get("duty").is_some());
    assert!(found[0].raw.starts_with("AA 55 03 10"));
}

#[test]
fn split_and_glued_frames() {
    let frame = build_frame(0x05, 21, &[0x2d, 0x01, 0x80, 0x3d]);
    let mut parser = FrameParser::new();
    assert!(frames_of(parser.push(&frame[..4])).is_empty());
    let found = frames_of(parser.push(&frame[4..]));
    assert_eq!(found.len(), 1);
    assert!(found[0].crc_ok);
    assert_eq!(found[0].seq, 21);

    let mut mixed = b"+FLCK: 0, 120Hz\r\n".to_vec();
    mixed.extend(build_frame(0x03, 17, &[0x2e, 0x01, 0x81, 0x3e]));
    mixed.extend(b"OK\r\n");
    let mut parser = FrameParser::new();
    let found = frames_of(parser.push(&mixed));
    assert_eq!(found.len(), 1);
    assert!(found[0].crc_ok);
    assert_eq!(found[0].seq, 17);
}

#[test]
fn bad_crc_is_reported() {
    let mut frame = build_frame(0x03, 18, &[1, 2, 3, 4]);
    frame[8] ^= 0xff;
    let mut parser = FrameParser::new();
    let found = frames_of(parser.push(&frame));
    assert_eq!(found.len(), 1);
    assert!(!found[0].crc_ok);
}

#[test]
fn cr_overwrites_the_open_line() {
    let mut text = SerialText::new(ReceiveEncoding::Utf8);
    let mut lines = text.push("第一行\r".as_bytes());
    lines.extend(text.push("\n第二行\r\n进度 10%\r进度 20%\r\n".as_bytes()));
    lines.extend(text.flush());
    let got: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(got, ["第一行", "第二行", "进度 20%"]);
}

#[test]
fn blank_lines_from_crlf_are_kept() {
    let mut text = SerialText::new(ReceiveEncoding::Utf8);
    let mut lines = text.push(b"A\r\n\r\nB\r\n\r\n");
    lines.extend(text.flush());
    let got: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(got, ["A", "", "B", ""]);
}

#[test]
fn tabs_are_expanded_to_spaces() {
    let mut text = SerialText::new(ReceiveEncoding::Utf8);
    let mut lines = text.push(b"VCC1\tset_vol = 1.650V\t\r\n");
    lines.extend(text.flush());
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "VCC1    set_vol = 1.650V    ");
}

#[test]
fn damaged_gb18030_keeps_the_rest_of_the_line() {
    let mut text = SerialText::new(ReceiveEncoding::Auto);
    let gbk = hex("b5da34d5c5c2dfbcadcdbcc6acbbf9b5d8d6b73a20307832313566306330");
    let mut packet = gbk[..9].to_vec();
    packet.push(0xff);
    packet.extend_from_slice(&gbk[9..]);
    packet.extend_from_slice(b"\r\n");
    let mut lines = text.push(&packet);
    lines.extend(text.flush());
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "第4张逻辑\\xFF图片基地址: 0x215f0c0");
}

#[test]
fn gbk_text_around_a_frame_stays_intact() {
    let store = SessionStore::new();
    let id = store.list()[0].0.clone();
    let mut text = SerialText::new(ReceiveEncoding::Gb18030);
    let mut parser = FrameParser::new();
    let (line, _, _) = encoding_rs::GBK.encode("取消VCC5 电流卡控参数更新成功\r\n");
    let mut packet = line.to_vec();
    packet.extend(build_frame(0x03, 0x10, &[0, 0, 0, 0]));
    packet.extend_from_slice(&line);
    let mut store = store;
    for event in parser.push(&packet) {
        if let ParseEvent::Text(chunk) = event {
            for entry in text.push(&chunk) {
                store.add_line(&id, LogDir::Rx, entry.text, entry.bytes);
            }
        }
    }
    for entry in text.flush() {
        store.add_line(&id, LogDir::Rx, entry.text, entry.bytes);
    }
    let got: Vec<_> = store.lines(&id).into_iter().map(|line| line.text).collect();
    assert_eq!(
        got,
        [
            "取消VCC5 电流卡控参数更新成功".to_string(),
            "取消VCC5 电流卡控参数更新成功".to_string()
        ]
    );
}

#[test]
fn gbk_ascii_mix_is_not_utf16() {
    let mut text = SerialText::new(ReceiveEncoding::Auto);
    let (first, _, _) = encoding_rs::GBK.encode("取消VCC5 电量检测\r\n");
    let (second, _, _) = encoding_rs::GBK.encode("电压电流正常\r\n");
    let mut lines = text.push(&first);
    lines.extend(text.push(&second));
    lines.extend(text.flush());
    let got: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(got, ["取消VCC5 电量检测", "电压电流正常"]);
}

#[test]
fn rx_stats_and_hex_window() {
    let mut store = SessionStore::new();
    let id = store.list()[0].0.clone();
    let lines = store.push_rx(&id, b"+VER: F200\r\nOK\r\n", true);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].dir, LogDir::Rx);
    assert!(lines[0].text.contains("F200"));
    let stats = store.stats(&id);
    assert_eq!(stats.rx_bytes, 16);
    assert_eq!(stats.line_count, 2);
    assert!(!store.hex_rows(&id, 64).is_empty());

    let mut store = SessionStore::new();
    let id = store.list()[0].0.clone();
    let capacity = 64 * 1024;
    let data: Vec<u8> = (0..capacity * 2 + 37).map(|index| (index % 251) as u8).collect();
    let mut end = 0;
    for length in [capacity - 7, 12, capacity + 32] {
        let chunk = data[end..end + length].to_vec();
        store.push_rx(&id, &chunk, false);
        end += length;
        let rows = store.hex_rows(&id, 64);
        let expected = &data[end - 1024..end];
        assert_eq!(rows.len(), 64);
        let shown = (end.min(capacity) - 1024) as u32;
        assert_eq!(rows[0].offset, format!("{shown:04X}"));
        let mut flat = Vec::new();
        let mut ascii = String::new();
        for row in &rows {
            for byte in row.bytes.split(' ') {
                flat.push(u8::from_str_radix(byte, 16).unwrap());
            }
            ascii.push_str(&row.ascii);
        }
        assert_eq!(flat, expected);
        let expect_ascii: String = expected
            .iter()
            .map(|byte| if (0x20..0x7f).contains(byte) { *byte as char } else { '.' })
            .collect();
        assert_eq!(ascii, expect_ascii);
        assert_eq!(store.stats(&id).rx_bytes, end as u64);
        let history = store.hex_rows(&id, capacity / 16);
        let mut all = Vec::new();
        for row in &history {
            for byte in row.bytes.split(' ') {
                if !byte.is_empty() {
                    all.push(u8::from_str_radix(byte, 16).unwrap());
                }
            }
        }
        let from = end.saturating_sub(capacity);
        assert_eq!(all, data[from..end]);
    }
    store.clear(&id);
    assert!(store.hex_rows(&id, 64).is_empty());
    store.push_rx(&id, b"A", false);
    assert_eq!(
        store.hex_rows(&id, 64),
        vec![HexRow {
            offset: "0000".into(),
            bytes: "41".into(),
            ascii: "A".into()
        }]
    );
}

#[test]
fn encodings_match_the_existing_table() {
    let cases: &[(&str, ReceiveEncoding, &str, &str)] = &[
        ("e4b8ade69687204f4b0d0a", ReceiveEncoding::Auto, "中文 OK", "auto utf-8"),
        ("efbbbfe4b8ade696870a", ReceiveEncoding::Auto, "中文", "bom"),
        ("d6d0cec4204f4b0d0a", ReceiveEncoding::Auto, "中文 OK", "gbk"),
        ("d6d09439fc360a", ReceiveEncoding::Auto, "中😀", "emoji"),
        ("fffe2d4e87650d000a00", ReceiveEncoding::Auto, "中文", "utf16le bom"),
        ("feff4e2d6587000a", ReceiveEncoding::Auto, "中文", "utf16be bom"),
        ("4f004b0020002d4e87650a00", ReceiveEncoding::Auto, "OK 中文", "utf16le"),
        ("004f004b00204e2d6587000a", ReceiveEncoding::Auto, "OK 中文", "utf16be"),
        ("a4a4a4e50a", ReceiveEncoding::Big5, "中文", "big5"),
        ("93fa967b0a", ReceiveEncoding::ShiftJis, "日本", "sjis"),
        ("436166e90a", ReceiveEncoding::Windows1252, "Café", "1252"),
        ("414242ff0a", ReceiveEncoding::Utf8, "ABB\\xFF", "bad utf8"),
        ("e4b8adffe696870a", ReceiveEncoding::Utf8, "中\\xFF文", "mid"),
        ("e4b8adffe696870a", ReceiveEncoding::Auto, "中\\xFF文", "mid auto"),
        ("d6d0ffcec40a", ReceiveEncoding::Gb18030, "中\\xFF文", "gbk bad"),
        ("414242ff0a", ReceiveEncoding::Auto, "ABB\\xFF", "bad auto"),
    ];
    for (hex_text, encoding, expected, label) in cases {
        let mut store = SessionStore::new();
        let id = store.list()[0].0.clone();
        store.reset_receive_text(&id, *encoding);
        let bytes = hex(hex_text);
        for byte in &bytes {
            store.push_rx(&id, &[*byte], true);
        }
        let got: Vec<_> = store.lines(&id).into_iter().map(|line| line.text).collect();
        assert_eq!(got, vec![(*expected).to_string()], "{label} {hex_text}");
        assert_eq!(store.stats(&id).rx_bytes, bytes.len() as u64);
    }
}

#[test]
fn frame_bytes_stay_out_of_the_text_log() {
    let mut store = SessionStore::new();
    let id = store.list()[0].0.clone();
    let mut parser = FrameParser::new();
    let mut packet = hex("d6d0");
    packet.extend(build_frame(3, 10, &[13, 0, 0xff, 0x7f]));
    packet.extend(hex("cec4"));
    let mut frames = 0;
    for byte in &packet {
        store.record_rx_bytes(&id, &[*byte]);
        for event in parser.push(&[*byte]) {
            match event {
                ParseEvent::Text(chunk) => {
                    store.push_receive_text(&id, &chunk);
                }
                ParseEvent::Frame(frame) => {
                    assert!(frame.crc_ok);
                    frames += 1;
                }
            }
        }
    }
    assert!(store.lines(&id).is_empty());
    let tail = parser.flush_text();
    store.push_receive_text(&id, &tail);
    let flushed = store.flush_receive_text(&id);
    assert_eq!(flushed.into_iter().map(|line| line.text).collect::<Vec<_>>(), vec!["中文".to_string()]);
    assert_eq!(frames, 1);
    let hex_row = store.hex_rows(&id, 64);
    let flat: String = hex_row
        .iter()
        .map(|row| row.bytes.replace(' ', ""))
        .collect::<String>()
        .to_lowercase();
    assert_eq!(flat, packet.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
}

#[test]
fn visible_tail_and_full_export_survive_log_rotation() {
    let mut store = SessionStore::new();
    let id = store.create("滚动日志");
    assert!(store.visible_lines(&id).is_empty());
    for n in 0..5128 {
        store.add_line(&id, LogDir::Rx, format!("行 {n}"), 0);
    }

    let tail: &[crate::LogLine] = store.visible_lines(&id);
    assert_eq!(tail.len(), VISIBLE_LINE_CAP);
    assert_eq!(tail.first().unwrap().id, 5128 - VISIBLE_LINE_CAP as u64);
    assert_eq!(tail.last().unwrap().text, "行 5127");
    let export = store.log_text(&id);
    assert_eq!(export.lines().count(), 5000);
    assert!(export.lines().next().unwrap().ends_with("] [RX  ] 行 128"));
    assert!(export.ends_with("] [RX  ] 行 5127"));

    store.clear(&id);
    assert!(store.visible_lines(&id).is_empty());
    let next = store.add_line(&id, LogDir::Warn, "新日志", 0);
    assert_eq!(store.visible_lines(&id), std::slice::from_ref(&next));
    assert_eq!(store.log_text(&id), format!("[{}] [WARN] 新日志", next.ts));
    store.remove(&id);
    assert!(store.visible_lines(&id).is_empty());
    assert!(store.log_text(&id).is_empty());
}

#[test]
fn tx_frames_and_sessions_stay_apart() {
    let mut store = SessionStore::new();
    let first = store.list()[0].0.clone();
    let second = store.create("第二会话");
    store.push_tx(&first, 12);
    store.note_frame(&first, true);
    store.note_frame(&first, false);
    store.push_tx(&first, 10);
    store.push_tx(&second, 99);
    assert_eq!(store.stats(&first).tx_bytes, 22);
    store.clear(&first);
    assert_eq!(store.stats(&first).tx_bytes, 0);
    assert_eq!(store.stats(&first).frame_count, 0);
    assert_eq!(store.stats(&second).tx_bytes, 99);
    assert_eq!(store.list().len(), 2);
}

#[test]
fn split_closes_a_pane_without_dropping_the_other() {
    let layout = Layout::pane(1, Some("s1".into()));
    let split = layout.split(1, SplitDirection::Right, 2, "s2");
    let panes = split.panes();
    assert_eq!(panes.len(), 2);
    assert_eq!(panes[0].1.as_deref(), Some("s1"));
    assert_eq!(panes[1].1.as_deref(), Some("s2"));
    let closed = split.close_pane(2).unwrap();
    assert_eq!(closed.panes(), vec![(1, Some("s1".into()))]);
    assert_eq!(closed.close_pane(1).unwrap().panes().len(), 1);
}

#[test]
fn one_port_cannot_belong_to_two_sessions() {
    let mut ports = PortTable::default();
    ports.connect("s1", "COM3").unwrap();
    assert!(ports.connect("s2", "COM3").is_err());
    ports.connect("s1", "COM3").unwrap();
    ports.disconnect("s1");
    ports.connect("s2", "COM3").unwrap();
}

#[test]
fn reconnecting_a_session_releases_its_previous_port() {
    let mut ports = PortTable::default();
    ports.connect("s1", "COM3").unwrap();
    ports.connect("s1", "COM5").unwrap();
    assert!(ports.owner("COM3").is_none());
    assert_eq!(ports.owner("COM5"), Some("s1"));
    ports.connect("s2", "COM3").unwrap();
    assert_eq!(ports.owner("COM3"), Some("s2"));
}

#[test]
fn settings_keep_the_previous_file_until_replace() {
    let dir = std::env::temp_dir().join(format!("comet-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let mut store = SettingsStore::load(&path);
    let mut settings = Settings::default();
    settings.theme = "homebrew".into();
    store.set(settings);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("homebrew"));
    std::fs::write(path.with_extension("json.tmp"), b"{").unwrap();
    let store = SettingsStore::load(&path);
    assert_eq!(store.get().theme, "homebrew");
    assert!(normalize_hex("AA 55, 0x03").is_some());
    assert!(normalize_hex("zz").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_settings_are_preserved_and_reported() {
    let cases: &[(&str, &[u8])] = &[
        ("malformed", b"{ invalid settings"),
        ("invalid-schema", b"{}"),
    ];
    for (case, corrupt) in cases {
        let dir = std::env::temp_dir().join(format!(
            "comet-settings-corrupt-{}-{case}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, corrupt).unwrap();

        let store = SettingsStore::load(&path);
        let saved = std::fs::read(&path).unwrap();
        let warning = store.load_warning().is_some();
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(saved, *corrupt, "{case} settings were overwritten");
        assert!(warning, "{case} settings load failure was not reported");
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}
