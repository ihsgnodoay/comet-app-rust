/**
 * 后端逻辑冒烟测试（纯 Node，不需要 Electron / 串口硬件）
 * 运行： node scripts/smoke-test.js
 * 覆盖：CRC 自洽、单帧、拆包、粘包+文本夹杂、帧错误处理、
 *       SessionStore 统计/日志/HEX、MockSerial 回环全链路。
 */
const assert = require('node:assert/strict');
const { buildFrame, crc8, FrameParser } = require('../out/main/FrameParser.js');
const { SessionStore } = require('../out/main/SessionStore.js');
const { SerialText } = require('../out/main/SerialText.js');
const iconv = require('iconv-lite');
const { MockSerial } = require('../out/main/MockSerial.js');
const { DEFAULT_SERIAL } = require('../out/shared/types.js');

let passed = 0;
function check(name, fn) {
  fn();
  passed++;
  console.log('  PASS  ' + name);
}

console.log('[smoke] F200 帧解析');

check('crc8 自洽 + buildFrame 生成 9 字节合法帧', () => {
  const f = buildFrame(0x03, 16, [0x2c, 0x01, 0x7f, 0x3c]);
  assert.equal(f.length, 9);
  assert.equal(f[0], 0xaa);
  assert.equal(f[1], 0x55);
  assert.equal(f[8], crc8([0x03, 0x10, 0x2c, 0x01, 0x7f, 0x3c]));
});

check('完整单帧解析：CRC OK / seq / 类型名 / 字段', () => {
  const frames = [];
  const p = new FrameParser(f => frames.push(f));
  p.push(buildFrame(0x03, 16, [0x2c, 0x01, 0x7f, 0x3c]));
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crcOk, true);
  assert.equal(frames[0].seq, 16);
  assert.equal(frames[0].type, 0x03);
  assert.equal(frames[0].typeName, '状态帧');
  assert.equal(frames[0].length, 9);
  assert.ok(frames[0].fields.duty);
  assert.ok(frames[0].raw.startsWith('AA 55 03 10'));
});

check('拆包：帧分两次到达仍能拼出', () => {
  const f = buildFrame(0x05, 21, [0x2d, 0x01, 0x80, 0x3d]);
  const frames = [];
  const p = new FrameParser(f => frames.push(f));
  p.push(f.subarray(0, 4));
  assert.equal(frames.length, 0);
  p.push(f.subarray(4));
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crcOk, true);
  assert.equal(frames[0].seq, 21);
});

check('粘包 + 文本夹杂：一次收到 文本/帧/文本 只吐 1 帧', () => {
  const frames = [];
  const p = new FrameParser(f => frames.push(f));
  const chunk = Buffer.concat([
    Buffer.from('+FLCK: 0, 120Hz\r\n', 'utf8'),
    buildFrame(0x03, 17, [0x2e, 0x01, 0x81, 0x3e]),
    Buffer.from('OK\r\n', 'utf8')
  ]);
  p.push(chunk);
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crcOk, true);
  assert.equal(frames[0].seq, 17);
});

check('CRC 错误能被识别', () => {
  const f = buildFrame(0x03, 18, [1, 2, 3, 4]);
  f[8] ^= 0xff;
  const frames = [];
  const p = new FrameParser(x => frames.push(x));
  p.push(f);
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crcOk, false);
});

console.log('[smoke] SessionStore');

check('CRLF 分包保留完整行，单独 CR 只覆盖当前进度行', () => {
  const text = new SerialText('utf-8');
  const lines = [
    ...text.push(Buffer.from('第一行\r', 'utf8')),
    ...text.push(Buffer.from('\n第二行\r\n进度 10%\r进度 20%\r\n', 'utf8')),
    ...text.flush()
  ];
  assert.deepEqual(lines.map(line => line.text), ['第一行', '第二行', '进度 20%']);
});

check('单字节损坏时按 GB18030 恢复，仅坏字节显示为 \\xFF', () => {
  const text = new SerialText();
  const gbk = Buffer.from(
    'b5da34d5c5c2dfbcadcdbcc6acbbf9b5d8d6b73a20307832313566306330',
    'hex'
  );
  const packet = Buffer.concat([gbk.subarray(0, 9), Buffer.from([0xff]), gbk.subarray(9), Buffer.from('\r\n')]);
  const lines = [...text.push(packet), ...text.flush()];
  assert.deepEqual(lines.map(line => line.text), ['第4张逻辑\\xFF图片基地址: 0x215f0c0']);
});

check('GBK 文本与二进制帧交替时，帧被剥离且两侧中文都完整', () => {
  const store = new SessionStore();
  const id = store.list()[0].id;
  const text = new SerialText('gbk');
  const parser = new FrameParser(() => undefined, chunk => {
    for (const line of text.push(chunk)) store.addLine(id, 'rx', line.text);
  });
  const line = iconv.encode('取消VCC5 电流卡控参数更新成功\r\n', 'gbk');
  parser.push(Buffer.concat([line, buildFrame(0x03, 0x10, [0, 0, 0, 0]), line]));
  for (const entry of text.flush()) store.addLine(id, 'rx', entry.text);
  assert.deepEqual(store.lines(id).map(entry => entry.text), [
    '取消VCC5 电流卡控参数更新成功',
    '取消VCC5 电流卡控参数更新成功'
  ]);
});

check('GBK 流中同时存在 ASCII 和中文时，不会猜成 UTF-16', () => {
  const text = new SerialText();
  const lines = [
    ...text.push(iconv.encode('取消VCC5 电量检测\r\n', 'gbk')),
    ...text.push(iconv.encode('电压电流正常\r\n', 'gbk')),
    ...text.flush()
  ];
  assert.deepEqual(lines.map(line => line.text), ['取消VCC5 电量检测', '电压电流正常']);
});

check('RX 文本行拆分 + 字节统计 + HEX 转储', () => {
  const s = new SessionStore();
  const id = s.list()[0].id;
  const lines = s.pushRx(id, Buffer.from('+VER: F200\r\nOK\r\n', 'utf8'));
  assert.equal(lines.length, 2);
  assert.equal(lines[0].dir, 'rx');
  assert.ok(lines[0].text.includes('F200'));
  const st = s.stats(id);
  assert.equal(st.rxBytes, 16);
  assert.equal(st.lineCount, 2);
  assert.ok(s.hexRows(id).length > 0);
});

check('HEX 保留最新 64 KiB，跨回绕时保留字节顺序和偏移', () => {
  const s = new SessionStore();
  const id = s.list()[0].id;
  const capacity = 64 * 1024;
  const data = Buffer.from(Array.from({ length: capacity * 2 + 37 }, (_, i) => i % 251));
  const pushes = [capacity - 7, 12, capacity + 32];
  let end = 0;
  for (const length of pushes) {
    const chunk = Buffer.from(data.subarray(end, end + length));
    s.pushRx(id, chunk, false);
    chunk.fill(0);
    end += length;
    const rows = s.hexRows(id);
    const expected = data.subarray(end - 1024, end);
    assert.equal(rows.length, 64);
    assert.equal(rows[0].offset, (Math.min(end, capacity) - 1024).toString(16).toUpperCase());
    assert.deepEqual(Buffer.from(rows.map(row => row.bytes).join('').replace(/ /g, ''), 'hex'), expected);
    assert.equal(rows.map(row => row.ascii).join(''),
      Array.from(expected, b => b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : '.').join(''));
    assert.equal(s.stats(id).rxBytes, end);
    const history = s.hexRows(id, capacity / 16);
    assert.deepEqual(Buffer.from(history.map(row => row.bytes).join('').replace(/ /g, ''), 'hex'),
      data.subarray(Math.max(0, end - capacity), end));
  }
  s.clear(id);
  assert.deepEqual(s.hexRows(id), []);
  s.pushRx(id, Buffer.from('A'), false);
  assert.deepEqual(s.hexRows(id), [{ offset: '0000', bytes: '41', ascii: 'A' }]);
});

check('RX 编码自动识别与手动选择，逐字节拆包', () => {
  const cases = [
    [undefined, 'e4b8ade69687204f4b0d0a', '中文 OK'],
    [undefined, 'efbbbfe4b8ade696870a', '中文'],
    [undefined, 'd6d0cec4204f4b0d0a', '中文 OK'],
    [undefined, 'd6d09439fc360a', '中😀'],
    [undefined, 'fffe2d4e87650d000a00', '中文'],
    [undefined, 'feff4e2d6587000a', '中文'],
    [undefined, '4f004b0020002d4e87650a00', 'OK 中文'],
    [undefined, '004f004b00204e2d6587000a', 'OK 中文'],
    ['big5', 'a4a4a4e50a', '中文'],
    ['shift_jis', '93fa967b0a', '日本'],
    ['windows-1252', '436166e90a', 'Café'],
    ['utf-8', '414242ff0a', 'ABB\\xFF'],
    ['utf-8', 'e4b8adffe696870a', '中\\xFF文'],
    [undefined, 'e4b8adffe696870a', '中\\xFF文'],
    ['gb18030', 'd6d0ffcec40a', '中\\xFF文'],
    [undefined, '414242ff0a', 'ABB\\xFF']
  ];
  for (const [encoding, hex, expected] of cases) {
    const s = new SessionStore();
    const id = s.list()[0].id;
    s.resetReceiveText(id, encoding);
    const bytes = Buffer.from(hex, 'hex');
    for (const byte of bytes) s.pushRx(id, Buffer.from([byte]));
    assert.deepEqual(s.lines(id).map(line => line.text), [expected], hex);
    assert.equal(s.stats(id).rxBytes, bytes.length);
  }
});

check('RX 二进制帧与中文混传，保留原始 HEX 和末行', () => {
  const s = new SessionStore();
  const id = s.list()[0].id;
  const frames = [];
  const parser = new FrameParser(frame => frames.push(frame), text => s.pushReceiveText(id, text));
  const packet = Buffer.concat([
    Buffer.from('d6d0', 'hex'),
    buildFrame(3, 10, [13, 0, 0xff, 0x7f]),
    Buffer.from('cec4', 'hex')
  ]);
  for (const byte of packet) {
    const chunk = Buffer.from([byte]);
    s.pushRx(id, chunk, false);
    parser.push(chunk);
  }
  assert.equal(s.lines(id).length, 0);
  parser.flushText();
  assert.deepEqual(s.flushReceiveText(id).map(line => line.text), ['中文']);
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crcOk, true);
  assert.equal(s.hexRows(id)[0].bytes.replace(/ /g, '').toLowerCase(), packet.toString('hex'));
});

check('TX 计数 / 帧统计 / 清空归零', () => {
  const s = new SessionStore();
  const id = s.list()[0].id;
  s.pushTx(id, 12);
  s.noteFrame(id, true);
  s.noteFrame(id, false);
  let st = s.stats(id);
  assert.equal(st.txBytes, 12);
  assert.equal(st.frameCount, 2);
  assert.equal(st.frameErrors, 1);
  s.clear(id);
  st = s.stats(id);
  assert.equal(st.txBytes, 0);
  assert.equal(st.rxBytes, 0);
  assert.equal(st.frameCount, 0);
  assert.equal(st.lineCount, 0);
});

check('多会话隔离', () => {
  const s = new SessionStore();
  const a = s.list()[0].id;
  const b = s.create('第二会话');
  s.pushTx(a, 10);
  s.pushTx(b, 99);
  assert.equal(s.stats(a).txBytes, 10);
  assert.equal(s.stats(b).txBytes, 99);
  assert.equal(s.list().length, 2);
});

console.log('[smoke] MockSerial 回环');

(async () => {
  const m = new MockSerial();
  const s = new SessionStore();
  const id = s.list()[0].id;
  const frames = [];
  const p = new FrameParser(f => frames.push(f));
  let rxChunks = 0;
  m.on('data', chunk => {
    rxChunks++;
    s.pushRx(id, chunk);
    p.push(chunk);
  });

  const status = await m.connect({ ...DEFAULT_SERIAL, path: 'COM3' });
  assert.equal(status.connected, true);
  assert.equal(status.mock, true);

  // 指令响应
  const n = await m.write(Buffer.from('AT+VER?\r\n', 'utf8'));
  assert.equal(n, 9);
  await new Promise(r => setTimeout(r, 150));
  assert.ok(s.stats(id).txBytes >= 0);

  // 手动注入 6 拍：每 3 拍一帧，应至少 2 帧
  m.inject(6);
  assert.ok(frames.length >= 2, '期望至少解析出 2 帧, 实际 ' + frames.length);
  assert.ok(frames.every(f => f.crcOk), 'Mock 生成的帧 CRC 必须全部通过');
  assert.ok(rxChunks > 0);
  assert.ok(s.stats(id).rxBytes > 0);

  const lines = s.logText(id).split('\n').filter(Boolean);
  assert.ok(lines.length > 0, 'Mock 应产生文本日志行');

  await m.disconnect();
  assert.equal(m.status().connected, false);

  console.log('  PASS  Mock 连接 / 指令响应 / 注入 / 帧解析 / 日志 / 断开');
  passed++;
  console.log('\n[smoke] 全部通过：' + passed + ' 项');
})().catch(err => {
  console.error('\n[smoke] FAILED:', err);
  process.exit(1);
});
