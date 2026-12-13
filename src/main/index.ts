/**
 * Electron 主进程入口
 * 主进程转发串口进程的数据；renderer 只通过 preload 白名单 API 通信。
 * 正式桌面应用只使用真实串口；测试夹具不参与运行时。
 */
import { app, BrowserWindow, Menu } from 'electron';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { SerialService } from './SerialService';
import { SessionStore } from './SessionStore';
import { SettingsStore } from './SettingsStore';
import { registerIpc, pushPorts, type Backend } from './ipc';

// 空闲时渲染进程会把一百多 MB 算进私有内存。这个界面是文本日志，关掉硬件加速后
// 进程树私有内存停在 160MB 以下，日志仍按帧批量画，不靠 GPU 合成。
app.disableHardwareAcceleration();

let win: BrowserWindow | null = null;
let backend: Backend | null = null;
const SMOKE = process.env.COMET_SMOKE === '1';
let smokeErrors = 0;

// 仅冒烟模式：把 renderer 控制台与 boot 状态写到临时文件，便于无窗口排查
const DIAG = SMOKE ? path.join(os.tmpdir(), 'comet-smoke-diag.txt') : '';
function diag(line: string): void {
  if (!DIAG) return;
  try { fs.appendFileSync(DIAG, line + '\n'); } catch { /* ignore */ }
}
if (DIAG) {
  try { fs.writeFileSync(DIAG, ''); } catch { /* ignore */ }
}

// 串口工具多开会抢同一个 COM 口，必须单实例。
// 但冒烟测试需与用户已打开的实例并存，故 SMOKE 模式跳过锁申请。
const singleInstance = SMOKE || app.requestSingleInstanceLock();
if (!singleInstance) app.quit();
app.on('second-instance', () => {
  if (!win) return;
  if (win.isMinimized()) win.restore();
  win.focus();
});

function createWindow(): void {
  win = new BrowserWindow({
    width: 1460,
    height: 900,
    minWidth: 900,
    minHeight: 600,
    show: !SMOKE,
    frame: false,
    backgroundColor: '#0B0E1A',
    title: 'Comet 串口工作台',
    webPreferences: {
      preload: path.join(__dirname, '..', 'preload', 'index.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      spellcheck: false
    }
  });
  win.loadFile(path.join(__dirname, '..', 'renderer', 'index.html'), SMOKE ? { query: { smoke: '1' } } : undefined);
  win.webContents.on('did-finish-load', () => {
    diag('[did-finish-load]');
    if (backend) pushPorts(backend);
  });
  win.webContents.on('console-message', (_e, level, message) => {
    diag('[console L' + level + '] ' + message);
    // Electron 开发期的 CSP 提示不属于运行时错误，打包后不会出现
    if (level >= 2 && !message.includes('Insecure Content-Security-Policy')) {
      smokeErrors++;
      console.error('[renderer console]', message);
    }
  });
  win.webContents.on('render-process-gone', () => {
    diag('[render-process-gone]');
    smokeErrors++;
    console.error('[smoke] 渲染进程异常退出');
  });
  if (process.env.COMET_DEVTOOLS === '1') win.webContents.openDevTools({ mode: 'detach' });

  win.on('closed', () => {
    win = null;
    if (backend) backend.win = null;
  });
}

app.whenReady().then(() => {
  if (!singleInstance) return;
  Menu.setApplicationMenu(null); // 无边框窗口不挂原生菜单
  diag('[app-ready]');

  // 背景色已经是界面底色。窗口先出现，页面在同一轮里接着加载。
  createWindow();

  const settings = new SettingsStore();
  const sessions = new SessionStore();
  const serial = new SerialService();

  backend = {
    serial,
    serials: new Map(),
    sessions,
    settings,
    frames: new Map(),
    win,
    activeSessionId: sessions.list()[0].id
  };

  registerIpc(backend);
  diag('[ipc-registered]');

  if (SMOKE) {
    // 无窗口冒烟测试：等 renderer 跑完 boot 后检查状态并退出
    setTimeout(async () => {
      let bootDone = false;
      let bootError = '';
      let step = '';
      let tabsAtBoot = -1;
      let parsed = {
        noQuickConnect: false,
        selectionState: false,
        navToggleWorks: false,
        topTabs: false,
        paneStructure: false,
        themeCountWorks: false,
        twoTabsOnePane: false,
        splitWorks: false,
        sendBoxMultiline: false,
        menuSplitWorks: false,
        paneCloseWorks: false,
        tabCloseWorks: false
      };
      try {
        const r = await win?.webContents.executeJavaScript(
          `(async () => {
            const result = {
              done: window.__cometBootDone === true,
              err: String(window.__cometBootError || ""),
              tabs: document.querySelectorAll("#tabs .tab").length,
              noQuickConnect: !document.getElementById("quickConn"),
              selectionState: document.getElementById("stateText").textContent === "SELECT PORT",
              navToggleWorks: (() => {
                const nav = document.querySelector(".nav");
                const button = document.getElementById("navToggle");
                button.click();
                const open = getComputedStyle(nav).display !== "none";
                button.click();
                return open && getComputedStyle(nav).display === "none";
              })(),
              settingsBtn: !!document.getElementById("openSettings"),
              topTabs: !!document.querySelector(".titlebar #tabs") && !!document.getElementById("tabAdd"),
              themeCountWorks: document.getElementById("themeCount").textContent ===
                String(document.querySelectorAll(".theme-item").length),
              paneStructure: (() => {
                const panes = document.querySelectorAll("#splitWorkspace .session-pane");
                return panes.length === 1 &&
                  !!panes[0].querySelector(".pane-head") &&
                  !!panes[0].querySelector(".log") &&
                  !!panes[0].querySelector(".hexpane") &&
                  !!panes[0].querySelector(".pane-tools[hidden]") &&
                  !!panes[0].querySelector(".pane-sendbar[hidden]");
              })(),
              twoTabsOnePane: false,
              splitWorks: false,
              menuSplitWorks: false,
              paneCloseWorks: false,
              tabCloseWorks: false
            };
            const test = window.__cometTest;
            if (test) {
              const wait = () => new Promise(resolve => setTimeout(resolve, 80));
              await test.addTab("COM6");
              const second = await test.addTab("COM4");
              result.twoTabsOnePane = document.querySelectorAll("#tabs .tab").length === 2 &&
                document.querySelectorAll("#splitWorkspace .session-pane").length === 1;
              test.splitSession(second.dataset.session, "right");
              await wait();
              const third = await test.addTab("COM8");
              test.splitSession(third.dataset.session, "down");
              await wait();
              const panes = Array.from(document.querySelectorAll("#splitWorkspace .session-pane"));
              result.splitWorks = document.querySelectorAll("#tabs .tab").length === 3 &&
                panes.length === 3 &&
                document.body.classList.contains("split-mode") &&
                getComputedStyle(document.querySelector(".console-bar")).display === "none" &&
                getComputedStyle(document.querySelector(".main > .sendbar")).display === "none" &&
                !!document.querySelector("#splitWorkspace .split-group.horizontal") &&
                !!document.querySelector("#splitWorkspace .split-group.vertical") &&
                panes.every(pane => !!pane.querySelector(".pane-head") &&
                  !!pane.querySelector(".log") &&
                  !!pane.querySelector(".pane-tools:not([hidden])") &&
                  !!pane.querySelector(".pane-sendbar:not([hidden]) .pane-send-input") &&
                  pane.querySelectorAll(".pane-sendbar .opt").length === 4 &&
                  pane.querySelectorAll(".pane-sendbar .qcmd").length === 3 &&
                  pane.querySelectorAll(".pane-filter").length === 3 &&
                  pane.querySelectorAll(".pane-tools .bar-right [data-act]").length === 5);
              result.sendBoxMultiline = (() => {
                const main = document.getElementById("sendInput");
                const paneInput = document.querySelector("#splitWorkspace .pane-send-input");
                if (!(main instanceof HTMLTextAreaElement) || !(paneInput instanceof HTMLTextAreaElement)) return false;
                const press = init => paneInput.dispatchEvent(new KeyboardEvent("keydown", {
                  key: "Enter", bubbles: true, cancelable: true, ...init
                }));
                paneInput.focus();
                paneInput.value = "AT";
                paneInput.setSelectionRange(2, 2);
                press({ ctrlKey: true });
                const newlineOnCtrl = paneInput.value === "AT\\n";
                press({});
                const noNewlineOnEnter = paneInput.value === "AT\\n";
                paneInput.value = "";
                return newlineOnCtrl && noNewlineOnEnter;
              })();
              result.paneCloseWorks = (() => {
                const close = document.querySelector("#splitWorkspace .session-pane .pane-close");
                if (!close) return false;
                close.click();
                return document.querySelectorAll("#splitWorkspace .session-pane").length === 2 &&
                  document.querySelectorAll("#tabs .tab").length === 3;
              })();
              await wait();
              const fourth = await test.addTab("COM10");
              const menuTab = document.querySelector('#tabs .tab[data-session="' + fourth.dataset.session + '"]');
              menuTab.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 40, clientY: 40 }));
              document.querySelector('#tabContextMenu [data-split-direction="right"]').click();
              await wait();
              result.menuSplitWorks = document.querySelectorAll("#splitWorkspace .session-pane").length === 3 &&
                document.querySelectorAll("#tabs .tab").length === 4;
              const closeButton = document.querySelector('#tabs .tab[data-session="' + fourth.dataset.session + '"] .x');
              if (closeButton) closeButton.click();
              await wait();
              result.tabCloseWorks = document.querySelectorAll("#tabs .tab").length === 3 &&
                !document.querySelector('#tabs .tab[data-session="' + fourth.dataset.session + '"]');
            }
            return JSON.stringify(result);
          })()`
        );
        diag('[executeJavaScript] ' + r);
        const result = JSON.parse(r as string) as {
          done: boolean; err: string; tabs: number;
          noQuickConnect: boolean;
          selectionState: boolean;
          navToggleWorks: boolean;
          topTabs: boolean;
          paneStructure: boolean;
          themeCountWorks: boolean;
          twoTabsOnePane: boolean;
          splitWorks: boolean;
          sendBoxMultiline: boolean;
          menuSplitWorks: boolean;
          paneCloseWorks: boolean;
          tabCloseWorks: boolean;
        };
        parsed = result;
        bootDone = result.done === true;
        bootError = result.err;
        tabsAtBoot = result.tabs;
      } catch (err) {
        bootError = (err as Error).message;
        diag('[executeJavaScript-error] ' + bootError);
      }
      if (!bootDone) {
        smokeErrors++;
        console.error('[smoke] renderer boot 未完成: ' + bootError + ' step=' + step);
      }
      // 启动已是零会话、不自动连接，boot 不再等串口
      if (bootDone && tabsAtBoot !== 0) {
        smokeErrors++;
        console.error('[smoke] 启动时应为零会话，实际 tabs=' + tabsAtBoot);
      }
      if (bootDone && (!parsed.noQuickConnect || !parsed.selectionState || !parsed.navToggleWorks)) {
        smokeErrors++;
        console.error('[smoke] 新建会话状态 / 连接按钮 / 侧边栏切换检查失败');
      }
      if (bootDone && (!parsed.topTabs || !parsed.paneStructure || !parsed.themeCountWorks || !parsed.twoTabsOnePane)) {
        smokeErrors++;
        console.error('[smoke] 顶部会话标签 / 分栏结构 / 主题计数检查失败');
      }
      if (bootDone && (!parsed.splitWorks || !parsed.sendBoxMultiline)) {
        smokeErrors++;
        console.error('[smoke] 会话日志分栏交互 / 发送框换行检查失败');
      }
      if (bootDone && (!parsed.menuSplitWorks || !parsed.paneCloseWorks || !parsed.tabCloseWorks)) {
        smokeErrors++;
        console.error('[smoke] 右键分栏 / 关闭分栏 / 关闭标签检查失败');
      }
      diag('[result] bootDone=' + bootDone + ' consoleErrors=' + smokeErrors + ' tabs=' + tabsAtBoot);
      console.log('[smoke] bootDone=' + bootDone + ' consoleErrors=' + smokeErrors);
      app.exit(smokeErrors > 0 || !bootDone ? 1 : 0);
    }, 6000);
  }

  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') app.quit();
});

let readyToQuit = false;
app.on('before-quit', event => {
  if (readyToQuit || !backend) return;
  event.preventDefault();
  void Promise.all([
    backend.serial.shutdown(),
    ...Array.from(backend.serials.values(), service => service.shutdown())
  ]).catch(err => {
    console.error('[serial shutdown]', err);
  }).finally(() => {
    readyToQuit = true;
    app.quit();
  });
});
