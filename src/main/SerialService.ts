import { EventEmitter } from 'node:events';
import { join } from 'node:path';
import type { UtilityProcess } from 'electron';
import type { ConnectionStatus, ModemSignals, PortInfo, SerialConfig } from '../shared/types';
import type { SerialRequest, SerialReply } from './serial-worker';

const INITIAL_SIGNALS: ModemSignals = { dtr: false, rts: false, dsr: false, cts: false, dcd: false };
/** 打开会卡在驱动里，过短就杀掉进程会把 COM 口一起卡死。 */
const OPEN_TIMEOUT_MS = 8000;
const REQUEST_TIMEOUT_MS = 4000;

export class SerialService extends EventEmitter {
  private worker: UtilityProcess | null = null;
  private workerExit: Promise<void> = Promise.resolve();
  private stopping = false;
  private shuttingDown = false;
  private cfg: SerialConfig | null = null;
  private openedAt = 0;
  private signals = { ...INITIAL_SIGNALS };
  private lastError = '';
  private operations: Promise<void> = Promise.resolve();

  constructor(private readonly startWorker = (): UtilityProcess =>
    (require('electron') as typeof import('electron')).utilityProcess.fork(join(__dirname, 'serial-worker.js'), [], {
      serviceName: 'Comet Serial'
    })) {
    super();
  }

  private serialize<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.operations.then(operation);
    this.operations = result.then(() => undefined, () => undefined);
    return result;
  }

  private spawn(): UtilityProcess {
    const worker = this.startWorker();
    this.worker = worker;
    this.stopping = false;
    this.workerExit = new Promise<void>(resolve => {
      worker.once('exit', code => {
        const unexpected = !this.stopping && this.worker === worker;
        if (this.worker === worker) {
          this.worker = null;
          this.stopping = false;
          this.cfg = null;
          this.openedAt = 0;
        }
        resolve();
        if (unexpected) {
          this.lastError = `串口进程已退出（${code}）`;
          this.emit('status', this.status());
        }
      });
    });
    worker.on('message', (message: SerialReply) => {
      if (this.stopping) return;
      if (message.type === 'data' && this.isOpen) this.emit('data', Buffer.from(message.data));
      if (message.type === 'closed') {
        this.lastError = message.error || '';
        void this.stopWorker();
        if (message.error) this.emit('error', message.error);
        this.emit('status', this.status());
      }
    });
    return worker;
  }

  private stopWorker(): Promise<void> {
    const worker = this.worker;
    if (worker && !this.stopping) {
      this.stopping = true;
      this.cfg = null;
      this.openedAt = 0;
      const pid = worker.pid;
      // utilityProcess.kill() 只是让事件循环自己退出。卡在驱动里的打开不会响应，端口也一直被占着。
      let killed = false;
      if (pid) {
        try {
          process.kill(pid, 'SIGKILL');
          killed = true;
        } catch { /* 进程已经没了 */ }
      }
      if (!killed && !worker.kill()) this.emit('error', '无法终止串口进程，正在等待进程退出');
    }
    return this.workerExit;
  }

  async shutdown(): Promise<void> {
    this.shuttingDown = true;
    await this.serialize(async () => {
      if (this.worker && !this.stopping) {
        try {
          await this.request(this.worker, { type: 'close' }, '关闭串口', 2000);
        } catch { /* 退出时关不上就结束进程 */ }
      }
      this.cfg = null;
      this.openedAt = 0;
      void this.stopWorker();
      await this.waitForWorkerExit().catch(() => undefined);
    });
  }

  /** 正常断开后进程留着复用。只有上一轮被杀掉时才等它退出，再起新的。 */
  private async readyWorker(): Promise<UtilityProcess> {
    if (this.worker && !this.stopping) return this.worker;
    await this.waitForWorkerExit().catch(() => undefined);
    if (this.worker && !this.stopping) return this.worker;
    if (this.stopping) await this.waitForWorkerExit();
    return this.spawn();
  }

  private request(worker: UtilityProcess, request: SerialRequest, label: string, timeoutMs = REQUEST_TIMEOUT_MS): Promise<Partial<ModemSignals> | undefined> {
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer);
        worker.off('message', onMessage);
        worker.off('exit', onExit);
      };
      const onMessage = (message: SerialReply) => {
        if (message.type === 'setting-signals' && request.type === 'open') {
          label = `设置 ${request.config.path} 的 DTR/RTS`;
        }
        if (message.type !== 'result') return;
        cleanup();
        if (message.error) reject(new Error(message.error));
        else resolve(message.signals);
      };
      const onExit = (code: number) => {
        cleanup();
        reject(new Error(`串口进程在${label}时退出（${code}）`));
      };
      const timer = setTimeout(() => {
        cleanup();
        const error = new Error(`${label} 超时（${Math.round(timeoutMs / 1000)}s），驱动没有返回`);
        const lostConnection = this.isOpen && (request.type === 'write' || request.type === 'signals');
        // 卡在 USB 驱动里的调用杀不掉，强杀会把 COM 口一起卡死。只结束还在用户态等待的进程。
        void this.stopWorker();
        if (lostConnection) {
          this.lastError = error.message;
          this.emit('status', this.status());
        }
        reject(error);
      }, timeoutMs);
      worker.on('message', onMessage);
      worker.once('exit', onExit);
      try {
        worker.postMessage(request);
      } catch (err) {
        cleanup();
        reject(err);
      }
    });
  }

  private async waitForWorkerExit(): Promise<void> {
    let timer: NodeJS.Timeout | undefined;
    try {
      await Promise.race([this.workerExit, new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error(
          '串口进程未能退出，Windows 驱动可能仍在处理请求。请重新插拔 USB 串口设备后重试'
        )), 3000);
      })]);
    } finally {
      clearTimeout(timer);
    }
  }

  async listPorts(): Promise<PortInfo[]> {
    try {
      const { SerialPort } = require('serialport') as typeof import('serialport');
      const list = await SerialPort.list();
      return list.map(p => ({
        path: p.path,
        manufacturer: p.manufacturer,
        serialNumber: p.serialNumber,
        vendorId: p.vendorId,
        productId: p.productId,
        pnpId: p.pnpId,
        locationId: p.locationId,
        friendlyName: (p as { friendlyName?: string }).friendlyName || p.manufacturer || p.path
      }));
    } catch (err) {
      this.emit('error', (err as Error).message);
      return [];
    }
  }

  connect(cfg: SerialConfig): Promise<ConnectionStatus> {
    return this.serialize(() => this.openPort(cfg));
  }

  private async openPort(cfg: SerialConfig): Promise<ConnectionStatus> {
    try {
      const current = this.cfg;
      if (current && current.path === cfg.path && current.baudRate === cfg.baudRate &&
          current.dataBits === cfg.dataBits && current.stopBits === cfg.stopBits &&
          current.parity === cfg.parity && current.flowControl === cfg.flowControl &&
          current.dtr === cfg.dtr && current.rts === cfg.rts) return this.status();
      await this.closeCurrent();
      if (this.shuttingDown) throw new Error('应用正在退出');
      const worker = await this.readyWorker();
      const openingData: Buffer[] = [];
      const bufferData = (message: SerialReply) => {
        if (message.type === 'data' && !this.stopping) openingData.push(Buffer.from(message.data));
      };
      worker.on('message', bufferData);
      try {
        await this.request(worker, { type: 'open', config: cfg }, `打开 ${cfg.path}`, OPEN_TIMEOUT_MS);
      } finally {
        worker.off('message', bufferData);
      }
      if (this.worker !== worker || this.stopping) throw new Error('串口进程已退出');
      this.cfg = cfg;
      this.openedAt = Date.now();
      this.lastError = '';
      this.signals = { ...INITIAL_SIGNALS, dtr: cfg.dtr, rts: cfg.rts };
      this.emit('modem', this.signals);
      const status = this.status();
      this.emit('status', status);
      for (const data of openingData) {
        if (!this.isOpen || this.stopping) break;
        this.emit('data', data);
      }
      return status;
    } catch (err) {
      this.lastError = (err as Error).message;
      throw err;
    }
  }

  /** 断开会关闭句柄，其他软件才能打开这个 COM 口。关闭前先停掉读操作。 */
  private async closeCurrent(): Promise<void> {
    if (!this.worker || !this.cfg || this.stopping) return;
    await this.request(this.worker, { type: 'close' }, `关闭 ${this.cfg.path}`);
    this.cfg = null;
    this.openedAt = 0;
  }

  disconnect(): Promise<ConnectionStatus> {
    return this.serialize(async () => {
      try {
        await this.closeCurrent();
        this.lastError = '';
      } catch (err) {
        this.lastError = (err as Error).message;
        this.emit('error', this.lastError);
      }
      const status = this.status();
      this.emit('status', status);
      return status;
    });
  }

  write(data: Buffer): Promise<number> {
    return this.serialize(async () => {
      if (!this.worker || !this.isOpen) throw new Error('端口未打开');
      await this.request(this.worker, { type: 'write', data }, '写入串口');
      return data.length;
    });
  }

  setSignals(next: { dtr?: boolean; rts?: boolean }): Promise<ModemSignals> {
    return this.serialize(async () => {
      const dtr = next.dtr ?? this.signals.dtr;
      const rts = next.rts ?? this.signals.rts;
      const inputs = this.worker && this.isOpen
        ? await this.request(this.worker, { type: 'signals', dtr, rts }, '设置 DTR/RTS')
        : undefined;
      this.signals = { ...this.signals, ...inputs, dtr, rts };
      this.emit('modem', this.signals);
      return { ...this.signals };
    });
  }

  status(): ConnectionStatus {
    return {
      connected: this.isOpen,
      config: this.cfg,
      mock: false,
      openedAt: this.openedAt || undefined,
      path: this.cfg?.path,
      error: this.isOpen ? undefined : this.lastError || undefined
    };
  }

  get isOpen(): boolean {
    return this.cfg !== null;
  }
}
