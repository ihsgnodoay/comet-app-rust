/**
 * Windows 串口读取的字节完整性回归测试，使用命名管道模拟设备输出。
 * 运行前先执行 `npm run build`。
 *   node scripts/verify-win32-read.js
 */
const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');
const { openSync, closeSync, writeSync } = require('node:fs');
const { Worker } = require('node:worker_threads');

if (process.platform !== 'win32') {
  console.log('SKIP: Windows overlapped I/O required');
  process.exit(0);
}

const koffi = require('koffi');
const { SerialText } = require('../out/main/SerialText.js');
const { readAvailable } = require('../out/main/win32-read.js');

const kernel = koffi.load('kernel32.dll');
const createPipe = kernel.func('void * __stdcall CreateNamedPipeW(str16, uint32, uint32, uint32, uint32, uint32, uint32, void *)');
const closeHandle = kernel.func('bool __stdcall CloseHandle(void *)');
const getLastError = kernel.func('uint32 __stdcall GetLastError()');

const registers = Array.from({ length: 25 }, (_, i) => (0x80c0 + i * 0x100).toString(16).toUpperCase());
const asciiLines = registers.map(register => `Checking register ${register}h ...`);
const chineseLine = '[INFO] 屏幕上电时间: 2026/12/09 16:17:24';
const payload = Buffer.concat([
  ...asciiLines.map(line => Buffer.from(line + '\r\n', 'utf8')),
  Buffer.from(chineseLine + '\r\n', 'utf8'),
  Buffer.from('Checking register 80CDh ...\r\n', 'utf8')
]);

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function readUntil(fd, expected, timeoutMs) {
  const buffer = Buffer.alloc(4096);
  const chunks = [];
  let received = 0;
  const deadline = Date.now() + timeoutMs;
  while (received < expected && Date.now() < deadline) {
    const count = readAvailable(fd, buffer);
    if (count > 0) {
      chunks.push(Buffer.from(buffer.subarray(0, count)));
      received += count;
    } else {
      await delay(1);
    }
  }
  return { bytes: Buffer.concat(chunks), received };
}

async function main() {
  const name = '\\\\.\\pipe\\comet-read-' + randomUUID();
  const handle = createPipe(name, 0x40000001, 0, 1, 65536, 65536, 0, null);
  assert.ok(handle, 'CreateNamedPipeW failed: ' + getLastError());
  const fd = Number(BigInt.asUintN(32, koffi.address(handle)));
  const buffer = Buffer.alloc(4096);
  const barrier = new Int32Array(new SharedArrayBuffer(4));
  let client;
  let writer;

  try {
    client = openSync(name, 'w');
    writer = new Worker(`
      const { workerData, parentPort } = require('node:worker_threads');
      const { writeSync } = require('node:fs');
      const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
      parentPort.postMessage('ready');
      Atomics.wait(workerData.barrier, 0, 0);
      (async () => {
        const { payload } = workerData;
        for (let offset = 0; offset < payload.length; offset += 7) {
          writeSync(workerData.client, payload, offset, Math.min(offset + 7, payload.length));
          await delay(1);
        }
      })();
    `, { eval: true, workerData: { barrier, client, payload } });

    await new Promise((resolve, reject) => {
      writer.once('message', resolve);
      writer.once('error', reject);
    });
    Atomics.store(barrier, 0, 1);
    Atomics.notify(barrier, 0);

    const { bytes, received } = await readUntil(fd, payload.length, 5000);
    await new Promise((resolve, reject) => {
      writer.once('exit', resolve);
      writer.once('error', reject);
    });
    writer = undefined;

    assert.equal(received, payload.length, 'every byte written by the device must arrive');
    assert.deepEqual(bytes, payload, 'received bytes must match the device output byte for byte');

    const lines = new SerialText().push(bytes).map(line => line.text);
    assert.deepEqual(lines, [...asciiLines, chineseLine, 'Checking register 80CDh ...']);
    console.log(`PASS: ${bytes.length} bytes arrived intact and decoded to ${lines.length} unchanged lines`);
    console.log('PASS: "Checking register" lines keep every character, including i and e');

    assert.equal(readAvailable(fd, buffer), 0, 'idle read must finish after cancellation');
    writeSync(client, payload);
    const next = readAvailable(fd, buffer);
    assert.equal(next, payload.length);
    assert.deepEqual(buffer.subarray(0, next), payload, 'the read after a cancelled read must keep its bytes');
    console.log('PASS: a cancelled inline read does not drop the next read');

    closeSync(client);
    client = undefined;
    assert.throws(() => readAvailable(fd, buffer), /ReadFile .*\(109\)/);
    console.log('PASS: a broken pipe is reported instead of returning an empty read');
  } finally {
    if (writer) await writer.terminate();
    if (client !== undefined) closeSync(client);
    closeHandle(handle);
  }
}

main().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
