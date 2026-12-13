/**
 * FrameParser chunk-split and CRC check.
 * Run after `npm run build`:
 *   node scripts/verify-frame-parser.js
 *
 * Covers src/main/FrameParser.ts push, flushText, and the CRC byte of each
 * emitted frame. The oracle does not call crc8 from that module.
 */
const assert = require('node:assert/strict');
const { buildFrame, FrameParser } = require('../out/main/FrameParser.js');

const seedArg = process.argv.find(arg => arg.startsWith('--seed='));
let seed = seedArg ? Number(seedArg.slice(7)) : 20261206;
if (!Number.isInteger(seed)) {
  console.error('seed must be an integer');
  process.exit(1);
}

function random() {
  seed = (seed * 1664525 + 1013904223) >>> 0;
  return seed / 4294967296;
}

function randomByte() {
  return Math.floor(random() * 256);
}

function independentCrcOk(raw) {
  const bytes = raw.split(' ').map(part => Number.parseInt(part, 16));
  assert.equal(bytes.length, 9);
  let sum = 0;
  for (let i = 2; i < 8; i++) sum = (sum + bytes[i]) & 0xff;
  return { sum, crcByte: bytes[8], crcOk: sum === bytes[8] };
}

function drive(chunks) {
  const frames = [];
  const text = [];
  const parser = new FrameParser(
    frame => frames.push(frame),
    chunk => text.push(Buffer.from(chunk))
  );
  for (const chunk of chunks) parser.push(chunk);
  parser.flushText();
  return {
    frames: frames.map(frame => ({
      type: frame.type,
      seq: frame.seq,
      payload: frame.payload.join(','),
      crcOk: frame.crcOk,
      raw: frame.raw
    })),
    text: Buffer.concat(text).toString('hex'),
    pending: parser.pending
  };
}

function splits(buffer) {
  const ways = [[buffer]];
  if (buffer.length <= 1) return ways;
  for (let cut = 1; cut < buffer.length; cut++) {
    ways.push([buffer.subarray(0, cut), buffer.subarray(cut)]);
  }
  return ways;
}

function makeCase() {
  const parts = [];
  const count = 1 + Math.floor(random() * 4);
  for (let i = 0; i < count; i++) {
    if (random() < 0.45) {
      const length = 1 + Math.floor(random() * 12);
      const bytes = Array.from({ length }, randomByte);
      parts.push(Buffer.from(bytes));
    } else {
      const frame = buildFrame(
        Math.floor(random() * 8),
        Math.floor(random() * 256),
        [randomByte(), randomByte(), randomByte(), randomByte()]
      );
      if (random() < 0.25) frame[8] ^= 0xff;
      parts.push(frame);
    }
  }
  return Buffer.concat(parts);
}

function checkCase(buffer, label) {
  const whole = drive([buffer]);
  assert.equal(whole.pending, 0, label + ' left bytes pending after flush');
  for (const frame of whole.frames) {
    const crc = independentCrcOk(frame.raw);
    assert.equal(
      frame.crcOk,
      crc.crcOk,
      label + ' crcOk does not match bytes ' + frame.raw + ' (sum=' + crc.sum + ' byte=' + crc.crcByte + ')'
    );
  }
  for (const chunks of splits(buffer)) {
    const split = drive(chunks);
    assert.deepEqual(split.frames, whole.frames, label + ' frames changed across a chunk boundary');
    assert.equal(split.text, whole.text, label + ' text bytes changed across a chunk boundary');
    assert.equal(split.pending, 0, label + ' split left bytes pending');
  }
}

const trials = 80;
for (let i = 0; i < trials; i++) {
  const buffer = makeCase();
  assert.ok(buffer.length <= 80);
  checkCase(buffer, 'trial ' + i + ' (' + buffer.length + ' bytes)');
}

const known = Buffer.concat([
  Buffer.from('+FLCK: 0, 120Hz\r\n', 'utf8'),
  buildFrame(0x03, 16, [0x2c, 0x01, 0x7f, 0x3c]),
  Buffer.from('OK\r\n', 'utf8')
]);
checkCase(known, 'known text-frame-text');

const nextFrame = Buffer.from('aa550302010203040f', 'hex');
const lastFrame = Buffer.from('aa5503030102030410', 'hex');
for (const invalid of ['aa55030101020304', 'aa5503', 'aa5503010102030400']) {
  const stream = Buffer.concat([Buffer.from(invalid, 'hex'), nextFrame, lastFrame]);
  for (const chunks of splits(stream)) {
    const { frames, text } = drive(chunks);
    assert.deepEqual(frames.filter(frame => frame.crcOk).map(frame => frame.seq), [2, 3], invalid);
    assert.equal(frames.filter(frame => !frame.crcOk).length, 1);
    assert.equal(text, invalid);
  }
}
const embedded = Buffer.from('aa550301aa55010206', 'hex');
for (const chunks of splits(Buffer.concat([embedded, nextFrame]))) {
  const { frames, text } = drive(chunks);
  assert.deepEqual(frames.map(frame => [frame.seq, frame.crcOk]), [[1, true], [2, true]]);
  assert.equal(text, '');
}
console.log('PASS: resync after lost byte or false header, preserve valid payloads and text');
console.log('pass trials=' + trials + ' known=1 buffer-bound=80 split=every-byte');
