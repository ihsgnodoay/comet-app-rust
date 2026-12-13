/**
 * IPC 中枢：把 renderer 的白名单调用映射到真实串口 / 会话 / 配置。
 * 这里是「UI 每个功能」的后端实现，所有事件都从主进程单向推送给渲染层。
 * 正式构建不含任何虚拟串口通道；测试夹具仅存在于源码层。
 */
import { clipboard, dialog, ipcMain, BrowserWindow } from 'electron';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { FrameParser } from './FrameParser';
import { SerialService } from './SerialService';
import { SessionStore } from './SessionStore';
import { SettingsStore } from './SettingsStore';
import { normalizeHex } from '../shared/hex.js';
import type {
  ConnectionStatus,
  LogLine,
  PortInfo,
  FrameResult,
  SendPayload,
  SerialConfig
} from '../shared/types';

export interface Backend {
  /** 端口枚举服务；实际连接按会话创建独立服务进程。 */
  serial: SerialService;
  serials: Map<string, SerialService>;
  sessions: SessionStore;
  settings: SettingsStore;
  frames: Map<string, FrameParser>;
  win: BrowserWindow | null;
  activeSessionId: string;
}

function emit<T>(b: Backend, channel: string, payload: T): void {
  if (b.win && !b.win.isDestroyed()) b.win.webContents.send(channel, payload);
}

let lineQueue: LogLine[] = [];
let flushTimer: NodeJS.Timeout | null = null;
let pendingFrame: FrameResult | null = null;
let pendingFrameSession = '';
let flushBackend: Backend | null = null;

/** 同一绘制节拍里的日志和最新帧合并成一次 IPC，字节和帧计数仍在入队前记完。 */
function scheduleFlush(): void {
  if (flushTimer || !flushBackend) return;
  const b = flushBackend;
  flushTimer = setTimeout(() => {
    flushTimer = null;
    const lines = lineQueue;
    lineQueue = [];
    if (lines.length === 1) emit(b, 'serial:line', lines[0]);
    else if (lines.length > 1) emit(b, 'serial:line', lines);
    if (pendingFrame && pendingFrameSession === b.activeSessionId) emit(b, 'serial:frame', pendingFrame);
    pendingFrame = null;
  }, 16);
}

function emitLine(b: Backend, line: LogLine): void {
  flushBackend = b;
  lineQueue.push(line);
  scheduleFlush();
}

function emitLatestFrame(b: Backend, sessionId: string, frame: FrameResult): void {
  if (sessionId !== b.activeSessionId) return;
  flushBackend = b;
  pendingFrame = frame;
  pendingFrameSession = sessionId;
  scheduleFlush();
}

function sessionStatus(b: Backend, sessionId: string, error?: string): ConnectionStatus {
  const status = b.serials.get(sessionId)?.status() ?? {
    connected: false,
    config: null,
    mock: false
  };
  return { ...status, sessionId, error: error ?? status.error };
}

function portKey(path: string): string {
  return process.platform === 'win32' ? path.toUpperCase() : path;
}

function encodePayload(text: string, hex: boolean, crlf: boolean): Buffer {
  if (hex) {
    const normalized = normalizeHex(text);
    if (normalized === null) throw new Error('HEX 格式错误，请输入完整的十六进制字节，例如 AA 55 或 0xAA,0x55');
    const body = Buffer.from(normalized, 'hex');
    return crlf ? Buffer.concat([body, Buffer.from([0x0d, 0x0a])]) : body;
  }
  return Buffer.from(text + (crlf ? '\r\n' : ''), 'utf8');
}

/** 把一段 RX 字节流分发到：文本日志 / HEX / 帧解析 / 统计 */
function handleData(b: Backend, sessionId: string, chunk: Buffer): void {
  b.sessions.pushRx(sessionId, chunk, false);
  b.frames.get(sessionId)?.push(chunk);
  // 节流推送 HEX，避免高频串口把 IPC 打满
  scheduleHex(b, sessionId);
}

const hexTimers = new Map<string, NodeJS.Timeout>();
function scheduleHex(b: Backend, sessionId: string): void {
  if (hexTimers.has(sessionId)) return;
  const timer = setTimeout(() => {
    hexTimers.delete(sessionId);
    emit(b, 'serial:data', {
      sessionId,
      rows: b.sessions.hexRows(sessionId, 64)
    });
  }, 120);
  hexTimers.set(sessionId, timer);
}

async function allPorts(b: Backend): Promise<PortInfo[]> {
  try {
    // 正式应用只列系统真实枚举到的端口
    return await b.serial.listPorts();
  } catch {
    // 原生模块未就绪时返回空列表，不阻断 UI
    return [];
  }
}

export function pushPorts(b: Backend): void {
  allPorts(b).then(list => emit(b, 'serial:ports', list)).catch(() => undefined);
}

export function registerIpc(b: Backend): void {
  const changingConnections = new Set<string>();
  const reservedPorts = new Map<string, string>();
  const portsBySession = new Map<string, string>();
  const busy = (sessionId: string) => sessionStatus(b, sessionId, '串口操作正在进行，请稍后重试');

  function bindService(sessionId: string, service: SerialService): void {
    service.on('data', (chunk: Buffer) => handleData(b, sessionId, chunk));
    service.on('status', () => {
      if (!service.isOpen) {
        const portKey = portsBySession.get(sessionId);
        if (portKey && reservedPorts.get(portKey) === sessionId) reservedPorts.delete(portKey);
        portsBySession.delete(sessionId);
        b.frames.get(sessionId)?.flushText();
        for (const line of b.sessions.flushReceiveText(sessionId)) emitLine(b, line);
      }
      emit(b, 'serial:status', sessionStatus(b, sessionId));
    });
    service.on('modem', signals => emit(b, 'serial:modem', { ...signals, sessionId }));
    service.on('error', (msg: string) => {
      emit(b, 'serial:error', msg);
      emitLine(b, b.sessions.addLine(sessionId, 'err', '串口错误：' + msg));
    });
    b.frames.set(sessionId, new FrameParser(frame => {
      b.sessions.noteFrame(sessionId, frame.crcOk);
      emitLatestFrame(b, sessionId, frame);
      const summary = `F200 ${frame.typeName} · CRC ${frame.crcOk ? 'OK' : 'FAIL'} · seq=${frame.seq} · len=${frame.length} · ${frame.raw}`;
      emitLine(b, b.sessions.addLine(sessionId, frame.crcOk ? 'sys' : 'warn', summary));
    }, chunk => {
      for (const line of b.sessions.pushReceiveText(sessionId, chunk)) emitLine(b, line);
    }));
  }

  function serviceFor(sessionId: string): SerialService {
    let service = b.serials.get(sessionId);
    if (!service) {
      service = new SerialService();
      b.serials.set(sessionId, service);
      bindService(sessionId, service);
    }
    return service;
  }

  /* ---------- 串口 ---------- */

  ipcMain.handle('serial:list', (): Promise<PortInfo[]> => allPorts(b));

  ipcMain.handle('serial:connect', async (_e, config: SerialConfig, sessionId: string): Promise<ConnectionStatus> => {
    if (changingConnections.has(sessionId)) return busy(sessionId);
    if (!b.sessions.list().some(session => session.id === sessionId)) {
      return sessionStatus(b, sessionId, '串口会话不存在');
    }
    const key = portKey(config.path);
    const portOwner = reservedPorts.get(key);
    if (portOwner && portOwner !== sessionId) {
      const ownerStatus = sessionStatus(b, portOwner);
      return sessionStatus(b, sessionId, `${ownerStatus.config?.path ?? config.path} 已由其他会话连接，请先断开`);
    }
    const service = serviceFor(sessionId);
    if (service.isOpen) {
      const currentPath = service.status().path;
      return currentPath && portKey(currentPath) === key
        ? sessionStatus(b, sessionId)
        : sessionStatus(b, sessionId, '此会话已连接其他串口，请先断开');
    }
    changingConnections.add(sessionId);
    reservedPorts.set(key, sessionId);
    portsBySession.set(sessionId, key);
    try {
      b.sessions.resetReceiveText(sessionId, config.receiveEncoding);
      await service.connect(config);
      if (!service.isOpen) throw new Error(service.status().error || '端口未连接');
      b.settings.set({ serial: config });
      const line = b.sessions.addLine(
        sessionId,
        'sys',
        `已连接 ${config.path} · ${config.baudRate} ${config.dataBits}${config.parity[0].toUpperCase()}${config.stopBits} · DTR=${config.dtr ? 'ON' : 'OFF'} RTS=${config.rts ? 'ON' : 'OFF'}`
      );
      emitLine(b, line);
      pushPorts(b);
      emit(b, 'serial:status', sessionStatus(b, sessionId));
      return sessionStatus(b, sessionId);
    } catch (err) {
      const msg = (err as Error).message;
      const message = /access denied|ebusy/i.test(msg)
        ? msg + '（端口可能仍被其他程序占用，请关闭其他串口工具后重试）'
        : msg;
      emit(b, 'serial:error', message);
      emitLine(b, b.sessions.addLine(sessionId, 'err', '连接失败：' + message));
      return sessionStatus(b, sessionId, message);
    } finally {
      changingConnections.delete(sessionId);
      if (!service.isOpen) {
        if (reservedPorts.get(key) === sessionId) reservedPorts.delete(key);
        portsBySession.delete(sessionId);
      }
    }
  });

  async function disconnectSession(sessionId: string): Promise<ConnectionStatus> {
    const service = b.serials.get(sessionId);
    if (changingConnections.has(sessionId)) return busy(sessionId);
    if (!service?.isOpen) {
      return sessionStatus(b, sessionId, '此会话未连接串口');
    }
    changingConnections.add(sessionId);
    try {
      const currentPath = service.status().path;
      const key = currentPath ? portKey(currentPath) : undefined;
      const disconnected = await service.disconnect();
      if (!service.isOpen) {
        if (key && reservedPorts.get(key) === sessionId) reservedPorts.delete(key);
        portsBySession.delete(sessionId);
      }
      if (disconnected.error) {
        emitLine(b, b.sessions.addLine(sessionId, 'err', '断开失败：' + disconnected.error));
      } else {
        emitLine(b, b.sessions.addLine(sessionId, 'sys', '已断开端口'));
      }
      const s = sessionStatus(b, sessionId, disconnected.error);
      emit(b, 'serial:status', s);
      return s;
    } finally {
      changingConnections.delete(sessionId);
    }
  }
  ipcMain.handle('serial:disconnect', (_e, sessionId: string) => disconnectSession(sessionId));

  ipcMain.handle('serial:status', (): ConnectionStatus => sessionStatus(b, b.activeSessionId));

  ipcMain.handle('serial:send', async (_e, payload: SendPayload) => {
    const service = b.serials.get(payload.sessionId);
    if (changingConnections.has(payload.sessionId) || !service?.isOpen) {
      return { ok: false, bytes: 0, error: '此会话未连接串口或串口操作正在进行' };
    }
    try {
      const buf = encodePayload(payload.text, payload.hex, payload.crlf);
      await service.write(buf);
      b.sessions.pushTx(payload.sessionId || b.activeSessionId, buf.length);
      const display = payload.hex
        ? buf.toString('hex').toUpperCase().replace(/(..)(?=.)/g, '$1 ')
        : payload.text + (payload.crlf ? '\\r\\n' : '');
      emitLine(b, b.sessions.addLine(payload.sessionId || b.activeSessionId, 'tx', display, buf.length));
      if (payload.echo) {
        emitLine(b, b.sessions.addLine(payload.sessionId || b.activeSessionId, 'rx', '[ECHO] ' + payload.text, 0));
      }
      return { ok: true, bytes: buf.length };
    } catch (err) {
      const msg = (err as Error).message;
      emit(b, 'serial:error', msg);
      return { ok: false, bytes: 0, error: msg };
    }
  });

  ipcMain.handle('serial:signals', (_e, next: { dtr?: boolean; rts?: boolean }, sessionId: string) => {
    const service = b.serials.get(sessionId);
    if (changingConnections.has(sessionId) || !service?.isOpen) {
      throw new Error('此会话未连接串口或串口操作正在进行');
    }
    return service.setSignals(next);
  });

  /* ---------- 配置 ---------- */

  ipcMain.handle('settings:get', () => b.settings.get());
  ipcMain.handle('settings:set', (_e, patch) => b.settings.set(patch));
  ipcMain.handle('devices:list', () => b.settings.get().devices);
  ipcMain.handle('devices:save', (_e, devices) => {
    b.settings.set({ devices });
    return b.settings.get().devices;
  });

  /* ---------- 会话 ---------- */

  ipcMain.handle('session:new', (_e, name: string) => b.sessions.create(name));
  ipcMain.handle('session:close', async (_e, id: string) => {
    if (changingConnections.has(id)) throw new Error('串口操作正在进行，请稍后重试');
    if (b.serials.get(id)?.isOpen) {
      const status = await disconnectSession(id);
      if (status.error) throw new Error(status.error);
    }
    const service = b.serials.get(id);
    if (service) {
      await service.shutdown();
      b.serials.delete(id);
    }
    const key = portsBySession.get(id);
    if (key && reservedPorts.get(key) === id) reservedPorts.delete(key);
    portsBySession.delete(id);
    const timer = hexTimers.get(id);
    if (timer) clearTimeout(timer);
    hexTimers.delete(id);
    b.frames.delete(id);
    b.sessions.remove(id);
    if (b.activeSessionId === id) b.activeSessionId = b.sessions.list()[0]?.id ?? b.sessions.create('会话');
  });
  ipcMain.handle('session:active', () => b.activeSessionId);
  ipcMain.handle('session:activate', (_e, id: string) => {
    b.activeSessionId = id;
    emit(b, 'serial:stats', b.sessions.stats(id));
    emit(b, 'serial:data', { sessionId: id, rows: b.sessions.hexRows(id, 64) });
    emit(b, 'serial:status', sessionStatus(b, id));
  });
  ipcMain.handle('session:log', (_e, id: string) => b.sessions.lines(id));
  ipcMain.handle('session:clear', (_e, id: string) => {
    b.sessions.clear(id);
    b.frames.get(id)?.reset();
  });

  /* ---------- 文件 / 剪贴板 / 窗口 ---------- */

  ipcMain.handle('log:export', async (_e, arg: { text: string; suggestedName: string }) => {
    if (!b.win) return { ok: false, error: '窗口未就绪' };
    const result = await dialog.showSaveDialog(b.win, {
      title: '导出日志',
      defaultPath: path.join(os.homedir(), 'Downloads', arg.suggestedName || 'comet.log'),
      filters: [
        { name: '日志文件', extensions: ['log', 'txt'] },
        { name: '所有文件', extensions: ['*'] }
      ]
    });
    if (result.canceled || !result.filePath) return { ok: false, canceled: true };
    try {
      fs.writeFileSync(result.filePath, arg.text, 'utf8');
      return { ok: true, path: result.filePath };
    } catch (err) {
      return { ok: false, error: (err as Error).message };
    }
  });

  ipcMain.handle('clipboard:write', (_e, text: string) => {
    clipboard.writeText(text);
    return true;
  });

  ipcMain.handle('win:minimize', () => b.win?.minimize());
  ipcMain.handle('win:maximize', () => {
    if (!b.win) return;
    if (b.win.isMaximized()) b.win.unmaximize();
    else b.win.maximize();
  });
  ipcMain.handle('win:close', () => b.win?.close());

  /* ---------- 事件绑定 ---------- */

  // 每秒推送统计（字节数、速率、吞吐、运行时长、帧计数）
  setInterval(() => {
    b.sessions.tick();
    emit(b, 'serial:stats', b.sessions.stats(b.activeSessionId));
  }, 1000);
}
