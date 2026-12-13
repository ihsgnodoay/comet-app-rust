import { TextDecoder } from 'node:util';
import type { ReceiveEncoding } from '../shared/types';

const MAX_PENDING = 64 * 1024;
const BOM = {
  'utf-8': Buffer.from([0xef, 0xbb, 0xbf]),
  'utf-16le': Buffer.from([0xff, 0xfe]),
  'utf-16be': Buffer.from([0xfe, 0xff])
} as const;
type Encoding = Exclude<ReceiveEncoding, 'auto'>;

function escapeByte(byte: number): string {
  return '\\x' + byte.toString(16).toUpperCase().padStart(2, '0');
}

function printable(text: string): string {
  return text.replace(/[\x00-\x08\x0A-\x1F\x7F-\x9F]/g, char => escapeByte(char.charCodeAt(0)));
}

function tryDecode(decoder: TextDecoder, bytes: Buffer): string | undefined {
  try {
    return decoder.decode(bytes);
  } catch (err) {
    if (!(err instanceof TypeError) || !('code' in err) || err.code !== 'ERR_ENCODING_INVALID_ENCODED_DATA') throw err;
    return undefined;
  }
}

function utf16Pattern(bytes: Buffer): 'utf-16le' | 'utf-16be' | undefined {
  let even = 0;
  let odd = 0;
  const count = Math.min(bytes.length & ~1, 256);
  for (let i = 0; i < count; i += 2) {
    if (bytes[i] === 0 && bytes[i + 1] !== 0) even++;
    if (bytes[i + 1] === 0 && bytes[i] !== 0) odd++;
  }
  if (odd >= 2 && even === 0) return 'utf-16le';
  if (even >= 2 && odd === 0) return 'utf-16be';
  return undefined;
}

export class SerialText {
  private pending = Buffer.alloc(256);
  private length = 0;
  private checked = 0;
  private atStart = true;
  private encoding?: Encoding;
  private readonly decoders = new Map<Encoding, TextDecoder>();

  constructor(private readonly preference: ReceiveEncoding = 'auto') {
    if (preference !== 'auto') {
      this.encoding = preference;
      this.decoders.set(preference, new TextDecoder(preference, { fatal: true, ignoreBOM: true }));
    }
  }

  push(bytes: Buffer): { text: string; bytes: number }[] {
    const lines: { text: string; bytes: number }[] = [];
    for (const byte of bytes) {
      if (this.length === this.pending.length) {
        const expanded = Buffer.alloc(this.length * 2);
        this.pending.copy(expanded);
        this.pending = expanded;
      }
      this.pending[this.length++] = byte;
      if (byte === 0 || byte === 10 || byte === 13 || this.length === MAX_PENDING) {
        this.readLines(lines, this.length === MAX_PENDING);
      }
    }
    return lines;
  }

  flush(): { text: string; bytes: number }[] {
    const lines: { text: string; bytes: number }[] = [];
    this.readLines(lines, true);
    return lines;
  }

  discard(): void {
    this.length = 0;
    this.checked = 0;
  }

  private readLines(lines: { text: string; bytes: number }[], flush: boolean): void {
    let data = this.pending.subarray(0, this.length);
    if (this.atStart) {
      if (!flush && data.length < 3 && Object.values(BOM).some(marker => marker.subarray(0, data.length).equals(data))) return;
      this.atStart = false;
      for (const encoding of Object.keys(BOM) as (keyof typeof BOM)[]) {
        const marker = BOM[encoding];
        if (data.subarray(0, marker.length).equals(marker) &&
            (this.preference === 'auto' || this.preference === encoding)) {
          this.encoding = encoding;
          data = data.subarray(marker.length);
          break;
        }
      }
    }
    if (!this.encoding) {
      this.encoding = utf16Pattern(data);
      if (this.encoding) this.checked = 0;
    }

    const wide = this.encoding === 'utf-16le' || this.encoding === 'utf-16be';
    const step = wide ? 2 : 1;
    let start = 0;
    let i = this.checked;
    for (; i + step <= data.length; i += step) {
      const code = !wide ? data[i] : this.encoding === 'utf-16le' ? data.readUInt16LE(i) : data.readUInt16BE(i);
      if (code === 13) {
        const next = i + step <= data.length - step
          ? (!wide ? data[i + step] : this.encoding === 'utf-16le' ? data.readUInt16LE(i + step) : data.readUInt16BE(i + step))
          : undefined;
        if (next === undefined && !flush) break;
        if (next === 10) {
          this.appendLine(data.subarray(start, i), lines);
          start = i + step * 2;
          i += step;
        } else if (next === undefined) {
          this.appendLine(data.subarray(start, i), lines);
          start = i + step;
        } else {
          start = i + step;
        }
        continue;
      }
      if (code !== 10) continue;
      this.appendLine(data.subarray(start, i), lines);
      start = i + step;
    }
    if (flush) {
      this.appendLine(data.subarray(start), lines);
      this.length = 0;
      this.checked = 0;
      return;
    }
    this.length = data.length - start;
    this.checked = i - start;
    data.copy(this.pending, 0, start);
  }

  private appendLine(data: Buffer, lines: { text: string; bytes: number }[]): void {
    if (!data.length) return;
    const text = this.decode(data);
    if (text.length) lines.push({ text, bytes: data.length });
  }

  private decode(data: Buffer): string {
    const candidates: Encoding[] = this.encoding ? [this.encoding] : ['utf-8', 'gb18030'];
    for (const encoding of candidates) {
      let decoder = this.decoders.get(encoding);
      if (!decoder) {
        decoder = new TextDecoder(encoding, { fatal: true, ignoreBOM: true });
        this.decoders.set(encoding, decoder);
      }
      const text = tryDecode(decoder, data);
      if (text !== undefined) return printable(text);
    }

    // 整行解码失败通常只是混进了一个坏字节（线路噪声 / 丢字节）。
    // 逐个字符恢复，并选“坏字节最少”的编码，避免整行都退化成 \xNN。
    let best: { text: string; prefix: number; escaped: number } | undefined;
    for (const encoding of candidates) {
      const recovered = this.recover(data, encoding);
      if (!best ||
          recovered.prefix > best.prefix ||
          (recovered.prefix === best.prefix && recovered.escaped < best.escaped)) {
        best = recovered;
      }
    }
    return best?.text ?? '';
  }

  private recover(data: Buffer, encoding: Encoding): { text: string; prefix: number; escaped: number } {
    const decoder = this.decoders.get(encoding) ?? new TextDecoder(encoding, { fatal: true, ignoreBOM: true });
    this.decoders.set(encoding, decoder);
    const unit = encoding === 'utf-16le' || encoding === 'utf-16be' ? 2 : 1;
    let result = '';
    let prefix = data.length;
    let escaped = 0;
    for (let offset = 0; offset < data.length;) {
      let size = unit;
      let text: string | undefined;
      for (; size <= 4 && offset + size <= data.length; size += unit) {
        text = tryDecode(decoder, data.subarray(offset, offset + size));
        if (text !== undefined) break;
      }
      if (text === undefined) {
        if (prefix === data.length) prefix = offset;
        for (const byte of data.subarray(offset, offset + unit)) {
          result += escapeByte(byte);
          escaped++;
        }
        offset += unit;
      } else {
        result += printable(text);
        offset += size;
      }
    }
    return { text: result, prefix, escaped };
  }
}
