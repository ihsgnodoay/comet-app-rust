/**
 * serialport 在 Windows 上的读一旦发出就不会自己结束。
 * 这时关闭端口会把 USB 串口驱动卡死，别的软件也打不开这个 COM 口。
 * 这里每次读都带超时；超时后先取消，并等到系统确认这次读已经结束，再允许关闭句柄。
 */
const MAXDWORD = 0xffffffff;
const ERROR_IO_PENDING = 997;
const ERROR_OPERATION_ABORTED = 995;
const WAIT_OBJECT_0 = 0;
const READ_WAIT_MS = 40;
const READ_BUFFER_SIZE = 4096;

/** Windows OVERLAPPED 读的最终判定。取消和完成可能同时发生，成功的读必须交付字节。 */
export interface ReadKernel {
  reset(): void;
  /** 立即完成返回字节数；io pending 返回 'pending'。 */
  readFile(): number | 'pending';
  wait(): boolean;
  cancel(): void;
  /** 取消或完成后的读结果；操作被中止时返回 null。 */
  result(): number | null;
}

export function resolveRead(kernel: ReadKernel): number {
  kernel.reset();
  const immediate = kernel.readFile();
  if (immediate !== 'pending') return immediate;
  if (!kernel.wait()) kernel.cancel();
  return kernel.result() ?? 0;
}

type KoffiLib = {
  load(name: string): { func(definition: string): (...args: unknown[]) => unknown };
  struct(name: string, fields: Record<string, string>): unknown;
  alloc(type: string, length: number): unknown;
  encode(pointer: unknown, type: string, value: unknown): void;
  free(pointer: unknown): void;
  decode(value: Buffer, type: string): unknown;
};

let api: {
  setTimeouts(handle: unknown): boolean;
  read(handle: unknown, buffer: Buffer): number;
} | undefined;

function loadApi(): NonNullable<typeof api> {
  if (api) return api;
  const koffi = require('koffi') as KoffiLib;
  koffi.struct('COMMTIMEOUTS', {
    ReadIntervalTimeout: 'uint32',
    ReadTotalTimeoutMultiplier: 'uint32',
    ReadTotalTimeoutConstant: 'uint32',
    WriteTotalTimeoutMultiplier: 'uint32',
    WriteTotalTimeoutConstant: 'uint32'
  });
  koffi.struct('OVERLAPPED', {
    Internal: 'uintptr',
    InternalHigh: 'uintptr',
    Offset: 'uint32',
    OffsetHigh: 'uint32',
    hEvent: 'void *'
  });
  const kernel = koffi.load('kernel32.dll');
  const SetCommTimeouts = kernel.func('bool __stdcall SetCommTimeouts(void *hFile, COMMTIMEOUTS *lp)');
  const ReadFile = kernel.func('bool __stdcall ReadFile(void *hFile, uint8 *buf, uint32 len, _Out_ uint32 *n, OVERLAPPED *ov)');
  const copyMemory = kernel.func('void __stdcall RtlMoveMemory(_Out_ uint8 *dest, const uint8 *src, uintptr len)');
  const GetOverlappedResult = kernel.func('bool __stdcall GetOverlappedResult(void *hFile, OVERLAPPED *ov, _Out_ uint32 *n, bool wait)');
  const CancelIoEx = kernel.func('bool __stdcall CancelIoEx(void *hFile, OVERLAPPED *ov)');
  const CreateEventW = kernel.func('void * __stdcall CreateEventW(void *attr, bool manual, bool initial, void *name)');
  const ResetEvent = kernel.func('bool __stdcall ResetEvent(void *h)');
  const WaitForSingleObject = kernel.func('uint32 __stdcall WaitForSingleObject(void *h, uint32 ms)');
  const CloseHandle = kernel.func('bool __stdcall CloseHandle(void *h)');
  const GetLastError = kernel.func('uint32 __stdcall GetLastError()');
  const event = CreateEventW(null, true, false, null);
  if (!event) throw new Error(`CreateEventW 失败 (${GetLastError()})`);
  // ReadFile writes into both pointers after this call returns, so they must stay stable and out of JS memory.
  const overlapped = koffi.alloc('OVERLAPPED', 1);
  const nativeBuffer = koffi.alloc('uint8', READ_BUFFER_SIZE);
  api = {
    setTimeouts(handle: unknown): boolean {
      return !!SetCommTimeouts(handle, {
        ReadIntervalTimeout: MAXDWORD,
        ReadTotalTimeoutMultiplier: MAXDWORD,
        ReadTotalTimeoutConstant: 20,
        WriteTotalTimeoutMultiplier: 0,
        WriteTotalTimeoutConstant: 2000
      });
    },
    read(handle: unknown, buffer: Buffer): number {
      const count = resolveRead({
        reset: () => {
          if (!ResetEvent(event)) throw new Error(`ResetEvent 失败 (${GetLastError()})`);
          koffi.encode(overlapped, 'OVERLAPPED', { Internal: 0, InternalHigh: 0, Offset: 0, OffsetHigh: 0, hEvent: event });
        },
        readFile: () => {
          const got = [0];
          if (ReadFile(handle, nativeBuffer, Math.min(buffer.length, READ_BUFFER_SIZE), got, overlapped)) return got[0];
          const error = Number(GetLastError());
          if (error === ERROR_IO_PENDING) return 'pending';
          throw new Error(`ReadFile 失败 (${error})`);
        },
        wait: () => Number(WaitForSingleObject(event, READ_WAIT_MS)) === WAIT_OBJECT_0,
        cancel: () => { CancelIoEx(handle, overlapped); },
        result: () => {
          const done = [0];
          if (GetOverlappedResult(handle, overlapped, done, true)) return done[0];
          const error = Number(GetLastError());
          if (error === ERROR_OPERATION_ABORTED) return null;
          throw new Error(`GetOverlappedResult 失败 (${error})`);
        }
      });
      if (count > 0) copyMemory(buffer, nativeBuffer, count);
      return count;
    }
  };
  process.on('exit', () => {
    CloseHandle(event);
    koffi.free(nativeBuffer);
    koffi.free(overlapped);
  });
  return api;
}

/** serialport 把 HANDLE 收成 32 位整数。 */
export function handleFromFd(fd: number): unknown {
  const koffi = require('koffi') as KoffiLib;
  const bytes = Buffer.alloc(8);
  bytes.writeBigUInt64LE(BigInt(fd >>> 0));
  return koffi.decode(bytes, 'void *');
}

export function armReadTimeouts(fd: number): boolean {
  try {
    return loadApi().setTimeouts(handleFromFd(fd));
  } catch {
    return false;
  }
}

export function readAvailable(fd: number, buffer: Buffer): number {
  return loadApi().read(handleFromFd(fd), buffer);
}

