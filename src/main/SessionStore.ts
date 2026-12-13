/**
 * 会话缓冲与统计（主进程内存态）
 *
 * 每个顶部标签对应一个 session：独立日志、字节计数、速率、HEX 缓冲、帧统计。
 * 串口字节流在这里被拆成「文本行」与「HEX 转储」，帧解析由 FrameParser 负责。
 */
import type { LogDirection, LogLine, ReceiveEncoding, SessionStats } from '../shared/types';
import { SerialText } from './SerialText';

const MAX_LINES = 5000;
const MAX_HEX_BYTES = 64 * 1024;
const THROUGHPUT_POINTS = 60;
const HEX_BYTE = Array.from({ length: 256 }, (_, b) => b.toString(16).toUpperCase().padStart(2, '0'));

interface HexBuffer {
  data: Buffer;
  next: number;
  length: number;
}

interface Sample {
  t: number;
  n: number;
}

interface Session {
  id: string;
  name: string;
  lines: LogLine[];
  rxBytes: number;
  txBytes: number;
  openedAt: number;
  frameCount: number;
  frameErrors: number;
  hex?: HexBuffer;
  text?: SerialText;
  rxRecent: Sample[];
  txRecent: Sample[];
  rxSeries: number[];
  txSeries: number[];
}

function stamp(): string {
  const d = new Date();
  const p = (n: number, w = 2) => String(n).padStart(w, '0');
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
}

export interface HexRow {
  offset: string;
  bytes: string;
  ascii: string;
}

export class SessionStore {
  private sessions = new Map<string, Session>();
  private nextId = 1;

  constructor() {
    // 内部兜底会话：UI 启动时是零会话，但串口日志 / 统计始终需要一个写入目标。
    // 它不对应任何标签，用户可见的会话一律由 renderer 调 create() 创建。
    this.create('内部');
  }

  create(name: string): string {
    const id = 's' + this.nextId++;
    this.sessions.set(id, {
      id,
      name,
      lines: [],
      rxBytes: 0,
      txBytes: 0,
      openedAt: Date.now(),
      frameCount: 0,
      frameErrors: 0,
      rxRecent: [],
      txRecent: [],
      rxSeries: new Array(THROUGHPUT_POINTS).fill(0),
      txSeries: new Array(THROUGHPUT_POINTS).fill(0)
    });
    return id;
  }

  remove(id: string): void {
    this.sessions.delete(id);
  }

  list(): { id: string; name: string }[] {
    return Array.from(this.sessions.values()).map(s => ({ id: s.id, name: s.name }));
  }

  private get(id: string): Session {
    let s = this.sessions.get(id);
    if (!s) {
      const newId = this.create('会话');
      s = this.sessions.get(newId)!;
    }
    return s;
  }

  addLine(sessionId: string, dir: LogDirection, text: string, bytes = 0): LogLine {
    const s = this.get(sessionId);
    const line: LogLine = { id: Date.now() * 1000 + (s.lines.length % 1000), ts: stamp(), dir, text, sessionId, bytes };
    s.lines.push(line);
    // 满了之后按块丢掉最旧的行，避免每来一行都把整段数组往前搬。
    if (s.lines.length >= MAX_LINES + 128) s.lines.splice(0, s.lines.length - MAX_LINES);
    return line;
  }

  resetReceiveText(sessionId: string, encoding?: ReceiveEncoding): void {
    this.get(sessionId).text = new SerialText(encoding);
  }

  /** 记录原始 RX 字节；生产接收路径由帧解析器提供待解码的文本片段。 */
  pushRx(sessionId: string, chunk: Buffer, decodeText = true): LogLine[] {
    const s = this.get(sessionId);
    s.rxBytes += chunk.length;
    s.rxRecent.push({ t: Date.now(), n: chunk.length });
    if (chunk.length > 0) {
      const hex = s.hex ??= { data: Buffer.allocUnsafe(MAX_HEX_BYTES), next: 0, length: 0 };
      const length = Math.min(chunk.length, MAX_HEX_BYTES);
      const start = chunk.length - length;
      const first = Math.min(length, MAX_HEX_BYTES - hex.next);
      chunk.copy(hex.data, hex.next, start, start + first);
      if (first < length) chunk.copy(hex.data, 0, start + first);
      hex.next = (hex.next + length) % MAX_HEX_BYTES;
      hex.length = Math.min(hex.length + length, MAX_HEX_BYTES);
    }
    return decodeText ? this.pushReceiveText(sessionId, chunk) : [];
  }

  pushReceiveText(sessionId: string, chunk: Buffer): LogLine[] {
    const s = this.get(sessionId);
    s.text ??= new SerialText();
    return s.text.push(chunk).map(line => this.addLine(sessionId, 'rx', line.text, line.bytes));
  }

  flushReceiveText(sessionId: string): LogLine[] {
    return this.get(sessionId).text?.flush().map(line => this.addLine(sessionId, 'rx', line.text, line.bytes)) ?? [];
  }

  pushTx(sessionId: string, byteCount: number): void {
    const s = this.get(sessionId);
    s.txBytes += byteCount;
    s.txRecent.push({ t: Date.now(), n: byteCount });
  }

  noteFrame(sessionId: string, crcOk: boolean): void {
    const s = this.get(sessionId);
    s.frameCount++;
    if (!crcOk) s.frameErrors++;
  }

  /** 每秒调用一次：把当前速率压进吞吐序列并清理过期采样 */
  tick(): void {
    const now = Date.now();
    for (const s of this.sessions.values()) {
      s.rxRecent = s.rxRecent.filter(x => now - x.t < 1500);
      s.txRecent = s.txRecent.filter(x => now - x.t < 1500);
      s.rxSeries.push(this.rateOf(s.rxRecent));
      s.txSeries.push(this.rateOf(s.txRecent));
      if (s.rxSeries.length > THROUGHPUT_POINTS) s.rxSeries.shift();
      if (s.txSeries.length > THROUGHPUT_POINTS) s.txSeries.shift();
    }
  }

  private rateOf(samples: Sample[]): number {
    const now = Date.now();
    let n = 0;
    for (const x of samples) if (now - x.t < 1000) n += x.n;
    return n;
  }

  stats(sessionId: string): SessionStats {
    const s = this.get(sessionId);
    return {
      sessionId,
      rxBytes: s.rxBytes,
      txBytes: s.txBytes,
      rxRate: this.rateOf(s.rxRecent),
      txRate: this.rateOf(s.txRecent),
      uptimeMs: Date.now() - s.openedAt,
      frameCount: s.frameCount,
      frameErrors: s.frameErrors,
      lineCount: s.lines.length,
      throughput: { rx: [...s.rxSeries], tx: [...s.txSeries] }
    };
  }

  lines(sessionId: string): LogLine[] {
    return [...this.get(sessionId).lines];
  }

  logText(sessionId: string): string {
    return this.get(sessionId)
      .lines.map(l => `[${l.ts}] [${l.dir.toUpperCase().padEnd(4)}] ${l.text}`)
      .join('\n');
  }

  hexRows(sessionId: string, maxRows = 64): HexRow[] {
    const hex = this.get(sessionId).hex;
    if (!hex) return [];
    const oldest = (hex.next - hex.length + MAX_HEX_BYTES) % MAX_HEX_BYTES;
    const start = Math.max(0, hex.length - maxRows * 16);
    const rows: HexRow[] = [];
    for (let off = start; off < hex.length; off += 16) {
      const end = Math.min(off + 16, hex.length);
      let bytes = '';
      let ascii = '';
      for (let i = off; i < end; i++) {
        const b = hex.data[(oldest + i) % MAX_HEX_BYTES];
        if (i > off) bytes += ' ';
        bytes += HEX_BYTE[b];
        ascii += b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : '.';
      }
      rows.push({
        offset: off.toString(16).toUpperCase().padStart(4, '0'),
        bytes,
        ascii
      });
    }
    return rows;
  }

  clear(sessionId: string): void {
    const s = this.get(sessionId);
    s.lines = [];
    s.hex = undefined;
    s.text?.discard();
    s.rxBytes = 0;
    s.txBytes = 0;
    s.frameCount = 0;
    s.frameErrors = 0;
    s.rxRecent = [];
    s.txRecent = [];
    s.openedAt = Date.now();
  }
}
