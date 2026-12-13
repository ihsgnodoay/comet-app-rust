/**
 * F200 协议流式帧解析器
 *
 * 帧格式（9 字节定长）：
 *   AA 55 | type(1) | seq(1) | payload(4) | crc(1)
 *   crc = (type + seq + payload[0..3]) & 0xFF
 *
 * 串口是字节流，可能粘包 / 拆包 / 夹杂 AT 文本，
 * 因此这里做累积缓冲 + 滑动找帧头，而不是按 chunk 边界切帧。
 */
import { Buffer } from 'buffer';
import type { FrameResult } from '../shared/types';

const HEAD_A = 0xaa;
const HEAD_B = 0x55;
const FRAME_LEN = 9;

const TYPE_NAMES: Record<number, string> = {
  0x01: '心跳帧',
  0x02: '配置帧',
  0x03: '状态帧',
  0x04: '事件帧',
  0x05: 'flicker 数据帧',
  0x06: 'VCOM 校准帧',
  0x7f: '错误帧'
};

export function crc8(bytes: readonly number[]): number {
  let sum = 0;
  for (const b of bytes) sum = (sum + (b & 0xff)) & 0xff;
  return sum;
}

/** 构造一帧合法 F200 数据（Mock 与单元测试共用） */
export function buildFrame(type: number, seq: number, payload: number[]): Buffer {
  const p = [type & 0xff, seq & 0xff, ...payload.map(x => x & 0xff)];
  while (p.length < 6) p.push(0);
  return Buffer.from([HEAD_A, HEAD_B, ...p, crc8(p)]);
}

const HEX = '0123456789ABCDEF';
function toHex(bytes: ArrayLike<number>): string {
  let out = '';
  for (let i = 0; i < bytes.length; i++) {
    if (i) out += ' ';
    const b = bytes[i] & 0xff;
    out += HEX[b >> 4] + HEX[b & 0x0f];
  }
  return out;
}

function nowStamp(): string {
  const d = new Date();
  const p = (n: number, w = 2) => String(n).padStart(w, '0');
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
}

function decodeFields(type: number, seq: number, payload: number[]): Record<string, string | number> {
  const base: Record<string, string | number> = { seq, typeHex: '0x' + type.toString(16).toUpperCase().padStart(2, '0') };
  if (type === 0x03 || type === 0x05) {
    base['duty'] = ((payload[0] / 255) * 100).toFixed(1) + '%';
    base['channel'] = payload[1];
    base['vcom_mV'] = ((payload[2] << 8) | payload[3]) / 10;
    base['flicker_Hz'] = payload[2];
  } else if (type === 0x06) {
    base['vcom_mV'] = ((payload[0] << 8) | payload[1]);
    base['offset_mV'] = (payload[2] << 8) | payload[3];
  } else {
    base['payloadHex'] = toHex(payload);
  }
  return base;
}

export class FrameParser {
  private buf = Buffer.allocUnsafe(4096);
  private start = 0;
  private end = 0;
  private readonly emit: (frame: FrameResult) => void;

  constructor(emit: (frame: FrameResult) => void, private readonly emitText?: (chunk: Buffer) => void) {
    this.emit = emit;
  }

  /** 喂入一段字节，返回本次解析出的所有帧。每一帧都会交给 emit，不按绘制节拍丢弃。 */
  push(chunk: Buffer): FrameResult[] {
    this.reserve(chunk.length);
    chunk.copy(this.buf, this.end);
    this.end += chunk.length;
    const found: FrameResult[] = [];
    for (;;) {
      const idx = this.findHeader();
      if (idx < 0) {
        const length = this.end - this.start;
        const keep = length > 0 && this.buf[this.end - 1] === HEAD_A ? 1 : 0;
        this.consumeText(length - keep);
        break;
      }
      this.consumeText(idx);
      if (this.end - this.start < FRAME_LEN) break;

      const raw = this.buf.subarray(this.start, this.start + FRAME_LEN);
      const given = raw[8];
      const crcOk = crc8([raw[2], raw[3], raw[4], raw[5], raw[6], raw[7]]) === given;
      const payload = [raw[4], raw[5], raw[6], raw[7]];
      const type = raw[2];
      const seq = raw[3];
      const frame: FrameResult = {
        raw: toHex(raw),
        type,
        typeName: TYPE_NAMES[type] || '未知帧',
        seq,
        payload,
        crcOk,
        length: FRAME_LEN,
        ts: nowStamp(),
        fields: decodeFields(type, seq, payload)
      };
      found.push(frame);
      this.emit(frame);
      if (crcOk) this.start += FRAME_LEN;
      else this.consumeText(1);
    }
    this.compact();
    return found;
  }

  private reserve(extra: number): void {
    if (this.start > 0 && this.end + extra > this.buf.length) this.compact();
    if (this.end + extra <= this.buf.length) return;
    const len = this.end - this.start;
    let cap = this.buf.length;
    while (cap < len + extra) cap *= 2;
    const next = Buffer.allocUnsafe(cap);
    this.buf.copy(next, 0, this.start, this.end);
    this.buf = next;
    this.start = 0;
    this.end = len;
  }

  private compact(): void {
    if (this.start === 0) return;
    if (this.start === this.end) {
      this.start = 0;
      this.end = 0;
      return;
    }
    this.buf.copy(this.buf, 0, this.start, this.end);
    this.end -= this.start;
    this.start = 0;
  }

  private consumeText(length: number): void {
    if (length <= 0) return;
    const from = this.start;
    this.start += length;
    this.emitText?.(Buffer.from(this.buf.subarray(from, this.start)));
  }

  flushText(): void {
    this.consumeText(this.end - this.start);
    this.compact();
  }

  private findHeader(): number {
    const view = this.buf.subarray(this.start, this.end);
    const last = view.length - 1;
    let from = 0;
    while (from < last) {
      const at = view.indexOf(HEAD_A, from);
      if (at < 0 || at >= last) return -1;
      if (view[at + 1] === HEAD_B) return at;
      from = at + 1;
    }
    return -1;
  }

  reset(): void {
    this.start = 0;
    this.end = 0;
  }

  get pending(): number {
    return this.end - this.start;
  }
}
