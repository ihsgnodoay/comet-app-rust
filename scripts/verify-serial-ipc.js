const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const { SessionStore } = require('../out/main/SessionStore.js');
const { DEFAULT_SERIAL } = require('../out/shared/types.js');

const handlers = new Map();
const workers = [];
const statuses = [];
const writes = [];
const config = { ...DEFAULT_SERIAL, path: 'COM_TEST' };
let failOpen = true;
let stallWrite = false;

class TestWorker extends EventEmitter {
  postMessage(request) {
    if (request.type === 'write') {
      if (stallWrite) return;
      writes.push(request.data.toString('hex'));
    }
    if (request.type === 'open') {
      if (failOpen) {
        this.receive('STALE\r\n');
        this.emit('message', { type: 'result', error: 'open failed' });
        return;
      }
      this.receive('BO');
      this.receive('OT\r\n');
    }
    this.emit('message', { type: 'result' });
  }

  receive(text) {
    this.emit('message', { type: 'data', data: Buffer.from(text) });
  }

  kill() {
    setImmediate(() => this.emit('exit', 1));
    return true;
  }
}

require.cache[require.resolve('electron')] = {
  exports: {
    ipcMain: { handle: (channel, handler) => handlers.set(channel, handler) },
    utilityProcess: {
      fork() {
        const worker = new TestWorker();
        workers.push(worker);
        return worker;
      }
    }
  }
};

const { registerIpc } = require('../out/main/ipc.js');
const sessions = new SessionStore();
const first = sessions.create('first');
registerIpc({
  sessions, activeSessionId: first, serials: new Map(), frames: new Map(),
  serial: { listPorts: async () => [] }, settings: { set() {} },
  win: {
    isDestroyed: () => false,
    webContents: { send(channel, value) { if (channel === 'serial:status') statuses.push(value); } }
  }
});

function invoke(channel, ...args) {
  return handlers.get(channel)(null, ...args);
}

async function main() {
  assert.equal((await invoke('serial:connect', config, first)).connected, false);
  assert.equal(sessions.stats(first).rxBytes, 0);
  failOpen = false;
  assert.equal((await invoke('serial:connect', config, first)).connected, true);
  workers[0].receive('READY\r\n');
  const received = sessions.lines(first).filter(line => line.dir === 'rx');
  assert.deepEqual(received.map(line => line.text), ['BOOT', 'READY']);
  assert.equal(sessions.stats(first).rxBytes, 13);
  assert.equal(sessions.hexRows(first)[0].bytes, '42 4F 4F 54 0D 0A 52 45 41 44 59 0D 0A');
  console.log('PASS: opening data delivered once, in order, only on success');

  const send = (text, hex = true, crlf = false) => invoke('serial:send', { sessionId: first, text, hex, crlf });
  for (const text of ['AA GG 55', 'AA 1Z Z2', 'A B', '0x', '0x0x55', 'AA--55', 'AA,,55', '']) {
    const invalid = await send(text);
    assert.equal(invalid.ok, false, text);
    assert.equal(invalid.bytes, 0);
    assert.match(invalid.error, /HEX/);
  }
  assert.deepEqual(writes, []);
  assert.equal(sessions.stats(first).txBytes, 0);
  assert.equal((await send('AA55')).ok, true);
  assert.equal((await send('0xaa, 0X55\r\n00 ff', true, true)).ok, true);
  assert.equal((await send('GG', false)).ok, true);
  assert.deepEqual(writes, ['aa55', 'aa5500ff0d0a', '4747']);
  console.log('PASS: malformed HEX never written; valid HEX, CRLF and text preserved');

  const second = sessions.create('second');
  assert.equal((await invoke('serial:connect', config, second)).connected, false);
  workers[0].receive('tail');
  stallWrite = true;
  const result = await invoke('serial:send', { sessionId: first, text: 'stall', hex: false });
  assert.equal(result.ok, false);
  assert.match(result.error, /超时/);
  assert.equal(invoke('serial:status').connected, false);
  const reopened = await invoke('serial:connect', config, second);
  assert.equal(reopened.connected, true, reopened.error);
  const lost = statuses.filter(status => status.sessionId === first && !status.connected);
  assert.equal(lost.length, 1);
  assert.equal(lost[0].error, result.error);
  assert.equal(sessions.lines(first).at(-1).text, 'tail');
  console.log('PASS: timeout notifies once, flushes RX and releases the port to another session');
}

main().then(() => process.exit(0), error => {
  console.error(error);
  process.exit(1);
});