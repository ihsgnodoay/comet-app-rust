/* ============================================================
 * Comet 串口工作台 · renderer
 * 视觉完全沿用已定稿原型，这里只负责把每个 UI 功能接到主进程 API。
 * 全局只有一个 window.comet（preload 白名单），拿不到 Node / fs / serialport。
 * ============================================================ */
(function () {
  'use strict';

  const comet = window.comet;
  if (!comet) {
    document.body.insertAdjacentHTML('afterbegin', '<div style="padding:20px;color:#F25E61;font:14px monospace">preload 未加载，主进程 API 不可用</div>');
    return;
  }

  const $ = s => document.querySelector(s);
  const $$ = s => Array.from(document.querySelectorAll(s));
  const icon = id => '<svg class="i"><use href="#' + id + '"/></svg>';
  const pad = (n, w = 2) => String(n).padStart(w, '0');
  const stamp = () => { const d = new Date(); return pad(d.getHours()) + ':' + pad(d.getMinutes()) + ':' + pad(d.getSeconds()) + '.' + pad(d.getMilliseconds(), 3); };
  const fmt = n => n.toLocaleString('en-US').replace(/,/g, ' ');
  const noop = () => {};

  /* ---------------- 状态 ---------------- */
  let settings = null;
  // 当前会话 id；null = 没有任何会话（空状态）。启动时恒为 null，会话只能由用户创建。
  let sessionId = null;
  let selDeviceId = null;      // 设备栏里被点选的会话（用于高亮）
  let armRemove = null;        // 已连接会话的「再点一次确认删除」
  let connected = false;
  const connections = new Map();
  let connectionBusy = false;
  let sessionDraft = true;
  let ports = [];
  let devices = [];
  let quickCmds = [];
  let filters = { rx: true, tx: true, sys: true, warn: true, err: true };
  let opts = { hex: false, crlf: true, echo: false };
  let autoScroll = true, showTs = true;
  let rxBytes = 0, txBytes = 0;
  let lastStats = null;
  let hexView = false;
  let tabSeq = 1;
  let hueSeq = 0;
  let paneSeq = 1;
  let lastMulti = false;
  let sessionOrder = [];             // 顶部会话标签顺序
  let previousSessionId = null;
  const sessionMeta = new Map();    // sessionId -> { name, hue, deviceId, port }
  const paneViews = new Map();      // paneId -> { root, log, hex, ... }
  let layout = makePane(null);
  let focusedPaneId = layout.id;

  function persist(patch) {
    comet.setSettings(patch).then(s => { settings = s; }).catch(noop);
  }

  function toast(msg) {
    $('#toastText').textContent = msg;
    $('#toast').classList.add('on');
    clearTimeout(toast.t);
    toast.t = setTimeout(() => $('#toast').classList.remove('on'), 1800);
  }

  /* ---------------- 日志区 ---------------- */
  const LINE_LABEL = { rx: 'RX', tx: 'TX', sys: 'SYS', warn: 'WARN', err: 'ERR' };
  const MAX_DOM_LINES = 1500;
  const PAINT_LINES = 400;
  const lineQueues = new Map();
  let paintQueued = false;

  async function exportSessionLog(targetSessionId) {
    if (!targetSessionId) { toast('先打开一个会话'); return; }
    try {
      const lines = await comet.getSessionLog(targetSessionId);
      if (!lines.length) { toast('暂无日志可导出'); return; }
      const text = lines.map(line => `${line.ts} ${LINE_LABEL[line.dir] || 'SYS'} ${line.text}`).join('\n');
      const name = 'comet-' + new Date().toISOString().slice(0, 10) + '.log';
      const result = await comet.exportLog(text, name);
      toast(result.ok ? '已导出 ' + result.path : (result.canceled ? '已取消导出' : '导出失败：' + result.error));
    } catch (error) {
      toast('导出失败：' + (error?.message || String(error)));
    }
  }

  function lineHidden(dir, set = filters) {
    const key = (dir === 'warn' || dir === 'err') ? 'sys' : dir;
    return !set[key];
  }

  function buildLine(dir, text, ts, set = filters) {
    const line = document.createElement('div');
    line.className = lineHidden(dir, set) ? 'ln hide' : 'ln';
    line.dataset.dir = dir;
    const tsEl = document.createElement('span');
    tsEl.className = 'ts';
    tsEl.textContent = ts || stamp();
    const dirEl = document.createElement('span');
    dirEl.className = 'dir ' + dir;
    dirEl.textContent = LINE_LABEL[dir] || 'SYS';
    const msg = document.createElement('span');
    msg.className = 'msg';
    msg.textContent = text;
    line.append(tsEl, dirEl, msg);
    return line;
  }

  function paintFragment(pane, items) {
    if (!items.length) return;
    const frag = document.createDocumentFragment();
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      frag.appendChild(buildLine(item.dir, item.text, item.ts, pane.filters));
    }
    const cursor = pane.log.querySelector('.cursor-line');
    if (cursor) pane.log.insertBefore(frag, cursor);
    else pane.log.appendChild(frag);
    const nodes = pane.log.querySelectorAll('.ln');
    const extra = nodes.length - MAX_DOM_LINES;
    for (let i = 0; i < extra; i++) nodes[i].remove();
    if (pane.autoScroll) pane.log.scrollTop = pane.log.scrollHeight;
  }

  function enqueueLine(paneId, dir, text, ts, id) {
    let q = lineQueues.get(paneId);
    if (!q) {
      q = [];
      lineQueues.set(paneId, q);
    }
    q.push({ dir, text, ts, id });
    if (paintQueued) return;
    paintQueued = true;
    requestAnimationFrame(flushLog);
  }

  function flushLog() {
    paintQueued = false;
    let more = false;
    lineQueues.forEach((q, paneId) => {
      if (!q.length) return;
      const pane = paneViews.get(paneId);
      if (!pane) {
        q.length = 0;
        return;
      }
      if (autoScroll && q.length > PAINT_LINES) q.splice(0, q.length - PAINT_LINES);
      const batch = q.splice(0, PAINT_LINES);
      paintFragment(pane, batch);
      if (q.length) more = true;
    });
    if (more) {
      paintQueued = true;
      requestAnimationFrame(flushLog);
    }
  }

  function panesShowing(targetSessionId) {
    if (!targetSessionId) return [];
    return paneList()
      .filter(pane => pane.sessionId === targetSessionId)
      .map(pane => paneViews.get(pane.id))
      .filter(Boolean);
  }

  function addLine(targetSessionId, dir, text, ts, id) {
    for (const pane of paneList()) {
      if (pane.sessionId === targetSessionId && paneViews.has(pane.id)) {
        enqueueLine(pane.id, dir, text, ts, id);
      }
    }
  }

  function applyFilters() {
    for (const view of paneViews.values()) {
      view.log.querySelectorAll('.ln').forEach(line => {
        const dir = line.dataset.dir;
        const key = (dir === 'warn' || dir === 'err') ? 'sys' : dir;
        line.classList.toggle('hide', !view.filters[key]);
      });
    }
  }

  function syncTimestamps() {
    $('#tsChip').classList.toggle('on', showTs);
    $$('.session-pane .log').forEach(log => log.classList.toggle('timestamps-hidden', !showTs));
  }

  function renderSessionLog(lines, targetSessionId) {
    const views = panesShowing(targetSessionId);
    if (!views.length) return;
    const view = lines.length > MAX_DOM_LINES ? lines.slice(lines.length - MAX_DOM_LINES) : lines;
    const seen = new Set(view.map(line => line.id));
    for (const pane of paneList()) {
      const pending = lineQueues.get(pane.id);
      if (pending && pane.sessionId === targetSessionId) {
        lineQueues.set(pane.id, pending.filter(item => !seen.has(item.id)));
      }
    }
    views.forEach(pane => {
      pane.log.querySelectorAll('.ln').forEach(line => line.remove());
      paintFragment(pane, view);
    });
  }

  /* ---------------- 统计 / 面板数据 ---------------- */
  function seriesPoints(arr, h) {
    if (!arr || !arr.length) return '';
    const w = 220, max = Math.max(1, ...arr);
    return arr.map((v, i) => (i * w / Math.max(1, arr.length - 1)).toFixed(0) + ',' + (h - (v / max) * (h - 8)).toFixed(0)).join(' ');
  }

  function renderStats(s) {
    lastStats = s;
    rxBytes = s.rxBytes; txBytes = s.txBytes;
    $('#mRx').innerHTML = fmt(rxBytes) + '<small>B</small>';
    $('#mTx').innerHTML = fmt(txBytes) + '<small>B</small>';
    $('#sbRx').textContent = fmt(rxBytes);
    $('#sbTx').textContent = fmt(txBytes);
    const metricVals = $$('.metrics .v');
    if (metricVals[2]) metricVals[2].innerHTML = (s.rxRate / 1024).toFixed(1) + '<small>KB/s</small>';
    const secs = Math.floor(s.uptimeMs / 1000);
    $('#mTime').textContent = pad(Math.floor(secs / 60)) + ':' + pad(secs % 60);
    const spark = $$('.spark polyline');
    if (spark[0]) spark[0].setAttribute('points', seriesPoints(s.throughput.rx, 56));
    if (spark[1]) spark[1].setAttribute('points', seriesPoints(s.throughput.tx, 56));
    const portSec = $$('.insp-sec')[1];
    if (portSec) {
      const kvs = portSec.querySelectorAll('.kv .v');
      if (kvs[5]) { kvs[5].textContent = String(s.frameErrors); kvs[5].style.color = s.frameErrors ? 'var(--err)' : 'var(--ok)'; }
      if (kvs[4]) kvs[4].textContent = '4096 B';
    }
    const sRight = $$('.s-right span');
    if (sRight[1]) sRight[1].textContent = 'RX ' + s.rxRate + ' B/s';
  }

  function setLed(el, on) {
    if (!el) return;
    el.classList.toggle('on', !!on);
    el.innerHTML = '<i></i>' + (on ? 'ON' : 'OFF');
  }

  function renderModem(m) {
    setLed($('#ledDTR'), m.dtr);
    setLed($('#ledRTS'), m.rts);
    const leds = $$('.sig .led');
    setLed(leds[2], m.dsr);
    setLed(leds[3], m.cts);
    $$('.tg').forEach(t => t.classList.toggle('on', t.dataset.tg === 'DTR' ? m.dtr : m.rts));
  }

  function renderFrame(f) {
    const card = $('.frame-card');
    if (!card) return;
    $('.fc-name').textContent = 'F200 · ' + f.typeName;
    const ok = $('.fc-ok');
    ok.textContent = f.crcOk ? 'CRC OK' : 'CRC FAIL';
    ok.style.color = f.crcOk ? 'var(--ok)' : 'var(--err)';
    $('.fc-hex').textContent = f.raw;
    $('.fc-foot').textContent = 'seq=' + f.seq + ' · len=' + f.length + ' · ' + f.ts;
  }

  const hexCache = new Map();
  function renderHex(rows, targetSessionId = sessionId) {
    if (!targetSessionId) return;
    hexCache.set(targetSessionId, rows || []);
    if (!hexView) return;
    paintHex(targetSessionId);
  }

  function paintHex(targetSessionId) {
    const rows = hexCache.get(targetSessionId) || [];
    panesShowing(targetSessionId).forEach(pane => paintHexView(pane, rows));
  }

  function paintHexView(pane, rows) {
    if (!pane?.hex) return;
    const head = pane.hex.querySelector('.hex-head');
    const frag = document.createDocumentFragment();
    if (head) frag.appendChild(head.cloneNode(true));
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i];
      const div = document.createElement('div');
      div.className = 'hexrow';
      const off = document.createElement('span');
      off.className = 'off';
      off.textContent = r.offset;
      const bytes = document.createElement('span');
      bytes.className = 'bytes';
      bytes.textContent = r.bytes;
      const ascii = document.createElement('span');
      ascii.className = 'ascii';
      ascii.textContent = r.ascii;
      div.append(off, bytes, ascii);
      frag.appendChild(div);
    }
    pane.hex.replaceChildren(frag);
  }

  function makePane(sessionId = null) {
    return { type: 'pane', id: 'p' + paneSeq++, sessionId };
  }

  function paneList(node = layout, out = []) {
    if (!node) return out;
    if (node.type === 'pane') out.push(node);
    else node.children.forEach(child => paneList(child, out));
    return out;
  }

  function paneById(id, node = layout) {
    if (!node) return null;
    if (node.type === 'pane') return node.id === id ? node : null;
    for (const child of node.children) {
      const found = paneById(id, child);
      if (found) return found;
    }
    return null;
  }

  function paneOfSession(targetSessionId) {
    return paneList().find(pane => pane.sessionId === targetSessionId) || null;
  }

  function focusedPane() {
    return paneById(focusedPaneId) || paneList()[0] || null;
  }

  function mapPane(node, id, replace) {
    if (!node) return node;
    if (node.type === 'pane') return node.id === id ? replace(node) : node;
    return { ...node, children: node.children.map(child => mapPane(child, id, replace)) };
  }

  function removePaneNode(node, id) {
    if (!node) return null;
    if (node.type === 'pane') return node.id === id ? null : node;
    const children = node.children.map(child => removePaneNode(child, id)).filter(Boolean);
    if (!children.length) return null;
    if (children.length === 1) return children[0];
    return { ...node, children };
  }

  function ensurePaneView(pane) {
    let view = paneViews.get(pane.id);
    if (view) return view;
    const root = document.createElement('div');
    root.className = 'session-pane';
    root.dataset.pane = pane.id;
    const head = document.createElement('div');
    head.className = 'pane-head';
    head.innerHTML = '<span class="pane-dot"></span><span class="pane-name"></span><span class="pane-port"></span>' +
      '<button class="pane-close" title="关闭分栏（会话保留）" aria-label="关闭分栏">' + icon('i-x') + '</button>';
    const tools = document.createElement('div');
    tools.className = 'pane-tools';
    tools.hidden = true;
    tools.innerHTML =
      '<div class="seg mini" data-role="view"><button data-view="text" class="on">文本</button><button data-view="hex">HEX</button></div>' +
      '<span class="pane-filters"><button class="pane-filter" data-filter="rx" title="显示 / 隐藏 RX">RX</button>' +
      '<button class="pane-filter" data-filter="tx" title="显示 / 隐藏 TX">TX</button>' +
      '<button class="pane-filter" data-filter="sys" title="显示 / 隐藏 SYS">SYS</button></span>' +
      '<button class="pane-tool" data-act="ts" title="显示 / 隐藏时间戳">' + icon('i-clock') + '<span>时间戳</span></button>' +
      '<button class="pane-tool" data-act="scroll" title="自动滚动">' + icon('i-download') + '<span>自动滚动</span></button>' +
      '<span class="bar-right">' +
      '<button class="icon-btn" data-act="sim" title="发送 F200 测试帧">' + icon('i-play') + '</button>' +
      '<button class="icon-btn" data-act="copy" title="复制日志">' + icon('i-copy') + '</button>' +
      '<button class="icon-btn" data-act="export" title="导出日志">' + icon('i-download') + '</button>' +
      '<button class="icon-btn" data-act="clear" title="清空">' + icon('i-trash') + '</button>' +
      '<button class="icon-btn" data-act="settings" title="连接设置">' + icon('i-settings') + '</button>' +
      '</span>';
    const log = document.createElement('div');
    log.className = 'log';
    log.innerHTML = '<div class="cursor-line"><span class="caret"></span><span class="cursor-hint">等待数据…</span></div>';
    const hex = document.createElement('div');
    hex.className = 'hexpane';
    hex.innerHTML = '<div class="hex-head"><span>OFFSET</span><span>HEX</span><span>ASCII</span></div>';
    const sendbar = document.createElement('div');
    sendbar.className = 'pane-sendbar';
    sendbar.hidden = true;
    const sendInputWrap = document.createElement('div');
    sendInputWrap.className = 'send-input';
    sendInputWrap.innerHTML = icon('i-terminal') +
      '<textarea class="pane-send-input" rows="1" placeholder="输入指令或数据，Enter 发送，Ctrl+Enter 换行…" autocomplete="off" spellcheck="false"></textarea>' +
      '<span class="kbd">Enter</span>';
    const sendActions = document.createElement('div');
    sendActions.className = 'send-actions';
    const sendMeta = document.createElement('div');
    sendMeta.className = 'send-meta';
    const makeOpt = (key, label) => {
      const button = document.createElement('button');
      button.className = 'opt';
      button.dataset.opt = key;
      button.innerHTML = '<span class="tick">' + icon('i-check') + '</span>' + label;
      return button;
    };
    const optBtns = [
      makeOpt('hex', 'HEX 发送'),
      makeOpt('crlf', '追加 CRLF'),
      makeOpt('timer', '定时 1000ms'),
      makeOpt('echo', '本地回显')
    ];
    sendMeta.append(...optBtns);
    const sep = document.createElement('div');
    sep.className = 'sep';
    const qLabel = document.createElement('span');
    qLabel.className = 'q-label';
    qLabel.textContent = '快捷';
    const quickHost = document.createElement('span');
    quickHost.className = 'pane-qcmds';
    sendMeta.append(sep, qLabel, quickHost);
    const sendBtn = document.createElement('button');
    sendBtn.className = 'send-btn';
    sendBtn.innerHTML = icon('i-send') + '发送';
    sendActions.append(sendMeta, sendBtn);
    sendbar.append(sendInputWrap, sendActions);
    head.insertBefore(tools, head.querySelector('.pane-port'));
    root.append(head, log, hex, sendbar);
    const base = paneViews.get(focusedPaneId);
    view = {
      root,
      log,
      hex,
      head,
      tools,
      sendbar,
      sendInput: sendInputWrap.querySelector('.pane-send-input'),
      sendBtn,
      sendOpts: { ...(base?.sendOpts || opts) },
      optBtns,
      quickHost,
      timer: null,
      timerSending: false,
      sessionId: pane.sessionId,
      filters: { ...(base?.filters || filters) },
      hexOn: base?.hexOn ?? hexView,
      showTs: base?.showTs ?? showTs,
      autoScroll: base?.autoScroll ?? autoScroll,
      filterBtns: Array.from(tools.querySelectorAll('.pane-filter')),
      viewBtns: Array.from(tools.querySelectorAll('[data-role="view"] button')),
      tsBtn: tools.querySelector('[data-act="ts"]'),
      scrollBtn: tools.querySelector('[data-act="scroll"]'),
      dot: head.querySelector('.pane-dot'),
      name: head.querySelector('.pane-name'),
      port: head.querySelector('.pane-port'),
      close: head.querySelector('.pane-close')
    };
    paneViews.set(pane.id, view);
    syncSendOptions(view);
    fillPaneQuick(view);
    view.sendInput.addEventListener('keydown', e => handleSendKey(e, view.sendInput, () => void sendFromPane(view)));
    view.sendInput.addEventListener('input', () => growSendBox(view.sendInput));
    view.sendBtn.addEventListener('click', () => void sendFromPane(view));
    view.optBtns.forEach(button => {
      button.addEventListener('click', () => {
        const key = button.dataset.opt;
        if (key === 'timer') return togglePaneTimer(view, view.sendInput);
        view.sendOpts[key] = !view.sendOpts[key];
        button.classList.toggle('on', view.sendOpts[key]);
      });
    });
    return view;
  }

  function fillPaneQuick(view) {
    view.quickHost.replaceChildren();
    quickCmds.slice(0, 3).forEach(q => {
      const button = document.createElement('button');
      button.className = 'qcmd';
      button.dataset.cmd = q.cmd;
      button.textContent = q.cmd;
      button.addEventListener('click', () => {
        view.sendInput.value = q.cmd;
        growSendBox(view.sendInput);
        view.sendInput.focus();
      });
      view.quickHost.appendChild(button);
    });
  }

  function syncSendOptions(view) {
    const sync = button => {
      const key = button.dataset.opt;
      button.classList.toggle('on', key === 'timer' ? view.timer !== null : !!view.sendOpts[key]);
    };
    view.optBtns.forEach(sync);
    if (!lastMulti) $$('.sendbar .opt').forEach(sync);
  }

  function resetPaneTimer(view) {
    if (view.timer === null) return;
    clearInterval(view.timer);
    view.timer = null;
    syncSendOptions(view);
  }

  function buildSendPayload(targetSessionId, value, { hex, crlf, echo }) {
    const text = value.trim();
    if (hex && !comet.isValidHex(text)) {
      toast('HEX 格式错误，请输入完整的十六进制字节，例如 AA 55 或 0xAA,0x55');
      return;
    }
    if (!text) { toast('先写点东西再发送吧'); return; }
    if (!targetSessionId) { toast('先打开一个会话'); return; }
    if (!isSessionConnected(targetSessionId)) { toast('此会话未连接串口'); return; }
    return Object.freeze({ sessionId: targetSessionId, text, hex, crlf, echo });
  }

  function togglePaneTimer(view, input) {
    if (!view || sessionDraft) { toast('先打开一个会话'); return; }
    if (view.timer !== null) {
      resetPaneTimer(view);
      if (!lastMulti) toast('定时发送：关');
      return;
    }
    const payload = buildSendPayload(view.sessionId, input.value, view.sendOpts);
    if (!payload) return;
    const timer = setInterval(async () => {
      if (view.timer !== timer || view.timerSending) return;
      if (view.sessionId !== payload.sessionId || !isSessionConnected(payload.sessionId)) {
        resetPaneTimer(view);
        return;
      }
      view.timerSending = true;
      try {
        const res = await comet.send(payload);
        if (!res.ok) throw new Error(res.error);
      } catch (err) {
        if (view.timer !== timer) return;
        resetPaneTimer(view);
        toast('发送失败：' + err.message);
      } finally {
        view.timerSending = false;
      }
    }, settings?.timerIntervalMs || 1000);
    view.timer = timer;
    syncSendOptions(view);
    if (!lastMulti) toast('定时发送：开');
  }

  async function sendFromPane(view) {
    const payload = buildSendPayload(view.sessionId, view.sendInput.value, view.sendOpts);
    if (!payload) return;
    const res = await comet.send(payload);
    if (!res.ok) { toast('发送失败：' + res.error); return; }
    view.sendInput.value = '';
    growSendBox(view.sendInput);
  }

  function updatePaneHead(pane) {
    const view = paneViews.get(pane.id);
    if (!view) return;
    const meta = pane.sessionId ? sessionMeta.get(pane.sessionId) : null;
    const status = pane.sessionId ? connections.get(pane.sessionId) : null;
    if (view.sessionId !== pane.sessionId || !status?.connected) resetPaneTimer(view);
    view.sessionId = pane.sessionId;
    view.dot.classList.toggle('ok', !!status?.connected);
    view.name.textContent = meta?.name || (pane.sessionId ? '会话' : '无会话');
    view.port.textContent = status?.config?.path || meta?.port || '';
    view.close.hidden = paneList().length <= 1;
    const single = paneList().length <= 1;
    view.head.hidden = single;
    view.tools.hidden = single;
    view.sendbar.hidden = single;
    view.filterBtns.forEach(btn => btn.classList.toggle('on', !!view.filters[btn.dataset.filter]));
    view.viewBtns.forEach(btn => btn.classList.toggle('on', (btn.dataset.view === 'hex') === view.hexOn));
    view.tsBtn.classList.toggle('on', view.showTs);
    view.scrollBtn.classList.toggle('on', view.autoScroll);
    view.root.classList.toggle('focused', pane.id === focusedPaneId);
    view.log.classList.toggle('off', view.hexOn);
    view.hex.classList.toggle('on', view.hexOn);
    view.log.classList.toggle('timestamps-hidden', !view.showTs);
  }

  function renderLayout() {
    if (!layout) layout = makePane(null);
    if (!paneById(focusedPaneId)) focusedPaneId = paneList()[0]?.id || null;
    const workspace = $('#splitWorkspace');
    workspace.replaceChildren();
    const panes = paneList();
    const multi = panes.length > 1;
    workspace.classList.toggle('split-multi', multi);
    document.body.classList.toggle('split-mode', multi);
    if (panes.length !== paneViews.size) paneViews.forEach(resetPaneTimer);
    lastMulti = multi;
    const append = (node, host) => {
      if (node.type === 'split') {
        const el = document.createElement('div');
        el.className = 'split-group ' + node.direction;
        node.children.forEach(child => append(child, el));
        host.appendChild(el);
      } else {
        host.appendChild(ensurePaneView(node).root);
        updatePaneHead(node);
      }
    };
    append(layout, workspace);
    if (!multi) {
      const focus = focusedPane();
      const view = focus ? paneViews.get(focus.id) : null;
      if (view) {
        filters = { ...filters, ...view.filters };
        hexView = view.hexOn;
        showTs = view.showTs;
        autoScroll = view.autoScroll;
        opts = { ...opts, ...view.sendOpts };
        $$('.chip[data-filter]').forEach(chip => chip.classList.toggle('on', !!filters[chip.dataset.filter]));
        $$('#viewSeg button').forEach(btn => btn.classList.toggle('on', (btn.dataset.view === 'hex') === hexView));
        syncSendOptions(view);
        $('#tsChip').classList.toggle('on', showTs);
        $('#scrollChip').classList.toggle('on', autoScroll);
      }
    }
    const alive = new Set(panes.map(pane => pane.id));
    for (const [id, view] of paneViews) {
      if (!alive.has(id)) {
        resetPaneTimer(view);
        view.root.remove();
        paneViews.delete(id);
        lineQueues.delete(id);
      }
    }
    renderTabs();
    syncEmpty();
  }

  function refreshPaneMeta() {
    paneList().forEach(updatePaneHead);
  }

  function fillEmptyPanes() {
    for (const pane of paneList()) {
      if (pane.sessionId) continue;
      const candidate = sessionOrder.find(id => !paneOfSession(id));
      if (!candidate) break;
      pane.sessionId = candidate;
      lineQueues.delete(pane.id);
    }
  }

  /** 顶部原始会话标签栏：样式和交互与改造前一致 */
  function renderTabs() {
    const host = $('#tabs');
    if (!host) return;
    host.querySelectorAll('.tab').forEach(tab => tab.remove());
    for (const id of sessionOrder) {
      const meta = sessionMeta.get(id) || {};
      const tab = document.createElement('button');
      tab.className = 'tab' + (id === sessionId ? ' active' : '');
      tab.dataset.session = id;
      tab.dataset.full = meta.name || '会话';
      if (meta.deviceId) tab.dataset.deviceId = meta.deviceId;
      if (meta.port) tab.dataset.port = meta.port;
      tab.style.setProperty('--h', meta.hue ?? 215);
      tab.title = '单击切换 · 右键分栏显示';
      tab.innerHTML = '<span class="tab-ico">' + icon('i-terminal') + '<span class="dot"></span></span><span class="tab-name"></span><span class="x">' + icon('i-x') + '</span>';
      tab.querySelector('.tab-name').textContent = meta.name || '会话';
      tab.querySelector('.dot').classList.toggle('ok', isSessionConnected(id));
      host.insertBefore(tab, $('#tabAdd'));
    }
  }

  function updateSessionTab(id) {
    const tab = tabFor(id);
    if (!tab) return;
    const meta = sessionMeta.get(id);
    if (meta) {
      tab.querySelector('.tab-name').textContent = meta.name;
      tab.dataset.full = meta.name;
    }
    tab.classList.toggle('active', id === sessionId);
    tab.querySelector('.dot').classList.toggle('ok', isSessionConnected(id));
  }

  function splitSession(target, direction) {
    const id = typeof target === 'string' ? target : target?.dataset.session;
    if (!id) return;
    const focused = focusedPane();
    const source = paneOfSession(id) || focused;
    if (!source) {
      layout = makePane(id);
      focusedPaneId = layout.id;
      renderLayout();
      void activateSession(id);
      return;
    }
    const created = makePane(id);
    if (!source.sessionId) {
      source.sessionId = id;
      focusedPaneId = source.id;
      renderLayout();
      updateSessionTab(id);
      void activateSession(id);
      return;
    }
    let fallback = null;
    if (source.sessionId === id) {
      fallback = (previousSessionId && previousSessionId !== id && !paneOfSession(previousSessionId))
        ? previousSessionId
        : sessionOrder.find(sid => sid !== id && !paneOfSession(sid)) || null;
      if (fallback) source.sessionId = fallback;
    }
    const horizontal = direction === 'left' || direction === 'right';
    const before = direction === 'left' || direction === 'up';
    layout = mapPane(layout, source.id, pane => ({
      type: 'split',
      direction: horizontal ? 'horizontal' : 'vertical',
      children: before ? [created, pane] : [pane, created]
    }));
    focusedPaneId = created.id;
    renderLayout();
    updateSessionTab(id);
    void activateSession(id);
    if (fallback) {
      comet.getSessionLog(fallback)
        .then(lines => renderSessionLog(lines, fallback))
        .catch(noop);
    }
    toast('已分栏显示「' + (sessionMeta.get(id)?.name || id) + '」');
  }

  function closePane(paneId) {
    if (paneList().length <= 1) return;
    const closing = paneById(paneId);
    layout = removePaneNode(layout, paneId);
    if (!layout) layout = makePane(closing?.sessionId ?? null);
    if (focusedPaneId === paneId) focusedPaneId = paneList()[0]?.id || null;
    renderLayout();
    if (closing?.sessionId && closing.sessionId === sessionId) {
      const next = paneList().find(pane => pane.sessionId)?.sessionId || null;
      sessionId = next;
      if (next) void activateSession(next);
      else renderTabs();
    }
  }

  function removeSessionEverywhere(id) {
    const index = sessionOrder.indexOf(id);
    if (index >= 0) sessionOrder.splice(index, 1);
    sessionMeta.delete(id);
    if (previousSessionId === id) previousSessionId = null;
    lineQueues.delete(id);
    hexCache.delete(id);
    for (const pane of paneList()) {
      if (pane.sessionId !== id) continue;
      pane.sessionId = null;
    }
  }

  function renderPorts() {
    const sel = $('#fPort');
    const cur = sel.value;
    sel.innerHTML = '';
    const addOpt = (value, text) => {
      const o = document.createElement('option');
      o.value = value;
      o.textContent = text;
      sel.appendChild(o);
    };
    ports.forEach(p => addOpt(p.path, p.path));
    // 已保存但此刻没接在电脑上的设备端口也列出来，方便改参数或另存
    const savedPorts = new Set(devices.map(d => d.port));
    for (const path of savedPorts) {
      if (path && !ports.some(p => p.path === path)) addOpt(path, path + '（未接入）');
    }
    const all = Array.from(sel.options).map(o => o.value);
    if (cur && all.includes(cur)) sel.value = cur;
    else if (all.length) sel.value = all.includes(settings?.serial?.path) ? settings.serial.path : all[0];
    // 一个端口都没有：下拉框不能只是空白，明确告诉用户发生了什么、该做什么
    if (!ports.length) {
      const ph = document.createElement('option');
      ph.value = '';
      ph.textContent = '未发现串口设备';
      ph.disabled = true;
      sel.appendChild(ph);
      if (!all.includes(cur)) sel.value = '';
    }
    const hint = $('#emptyPorts');
    if (hint) {
      hint.textContent = ports.length ? '' : '电脑上现在没有任何串口设备在线。请插上开发板或 USB 转串口（确认是能传数据的线），装好对应驱动，在设备管理器的「端口 (COM 和 LPT)」里看到 COM 口后，点左下角「刷新端口」。';
      hint.classList.toggle('on', !ports.length);
    }
    updatePortInfo();
  }

  function updatePortInfo() {
    const p = ports.find(x => x.path === $('#fPort').value);
    const portSec = $$('.insp-sec')[1];
    if (!portSec) return;
    const kvs = portSec.querySelectorAll('.kv .v');
    if (kvs[2]) kvs[2].textContent = p && p.vendorId ? (p.vendorId + ' / ' + (p.productId || '—')) : '— / —';
    if (kvs[3]) kvs[3].textContent = p && p.manufacturer ? p.manufacturer : 'USB-SERIAL';
  }

  /* ---------------- 设备 / 快捷指令 ---------------- */
  function tabs() { return $$('#tabs .tab'); }
  function tabFor(id) { return tabs().find(tab => tab.dataset.session === id) || null; }

  /** 设备栏高亮：以点选的会话为准，否则跟随当前活动会话绑定的设备 */
  function refreshDeviceActive() {
    const meta = sessionId ? sessionMeta.get(sessionId) : null;
    const id = selDeviceId || meta?.deviceId || null;
    const port = !id && meta?.port;
    $$('#devList .dev').forEach(b => {
      b.classList.toggle('active', !!id && b.dataset.id === id || !id && !!port && b.dataset.port === port);
    });
  }

  /** 设备栏显示已保存的串口配置和当前连接状态。 */
  function renderDevices() {
    const list = $('#devList');
    list.innerHTML = '';
    if (!devices.length) {
      const empty = document.createElement('div');
      empty.className = 'dev-empty';
      empty.textContent = '暂无保存的会话。在主窗口选好串口参数并连接成功后，会话会自动保存到这里。';
      list.appendChild(empty);
    }
    devices.forEach(d => {
      const b = document.createElement('button');
      b.className = 'dev';
      b.dataset.id = d.id;
      b.dataset.name = d.name;
      b.dataset.port = d.port;
      b.dataset.baud = String(d.baudRate);
      b.dataset.chip = d.chip;
      b.dataset.tag = d.tag;
      b.innerHTML = '<span class="dev-dot"></span>' +
        '<span class="dev-main"><span class="dev-name"></span><span class="dev-sub"></span></span>' +
        '<span class="dev-tag"></span>' +
        '<span class="dev-x" role="button" title="删除此会话">' + icon('i-x') + '</span>';
      const framing = (d.dataBits ?? 8) + (d.parity || 'None')[0].toUpperCase() + (d.stopBits ?? 1);
      b.querySelector('.dev-name').textContent = d.name;
      b.querySelector('.dev-sub').textContent = d.port + ' · ' + d.baudRate + ' ' + framing;
      b.querySelector('.dev-tag').textContent = d.tag;
      b.addEventListener('click', e => {
        if (e.detail <= 1) openDevice(d);
      });
      b.addEventListener('dblclick', () => openDevice(d, true));
      const x = b.querySelector('.dev-x');
      x.addEventListener('click', e => { e.stopPropagation(); removeDevice(d); });
      x.addEventListener('dblclick', e => e.stopPropagation());
      list.appendChild(b);
    });
    const count = $('.side-head .count');
    if (count) count.textContent = String(devices.length);
    const labels = $$('.sec-label');
    if (labels[0] && labels[0].lastElementChild) labels[0].lastElementChild.textContent = devices.length + ' 个会话';
    refreshDeviceActive();
    syncConnectionIndicators();
  }

  function renderQuick() {
    const ql = $('#quickList');
    ql.innerHTML = '';
    quickCmds.forEach(q => {
      const b = document.createElement('button');
      b.className = 'quick';
      b.dataset.cmd = q.cmd;
      b.innerHTML = icon('i-bolt') + '<span></span>';
      b.querySelector('span').textContent = q.cmd;
      b.addEventListener('click', () => fillCmd(q.cmd));
      ql.appendChild(b);
    });
    const meta = $('.main > .sendbar')?.querySelector('.send-meta');
    meta.querySelectorAll('.qcmd').forEach(n => n.remove());
    quickCmds.slice(0, 3).forEach(q => {
      const b = document.createElement('button');
      b.className = 'qcmd';
      b.dataset.cmd = q.cmd;
      b.textContent = q.cmd;
      b.addEventListener('click', () => fillCmd(q.cmd));
      meta.appendChild(b);
    });
    for (const view of paneViews.values()) fillPaneQuick(view);
  }

  function fillCmd(cmd, focus) {
    $('#sendInput').value = cmd;
    growSendBox($('#sendInput'));
    if (focus !== false) $('#sendInput').focus();
  }

  /** <option> 不一定带 value 属性，按 option.value 比对后再选中 */
  function setSelect(sel, value) {
    const v = String(value);
    if (!sel) return false;
    for (const o of sel.options) {
      if (o.value === v) { sel.value = v; return true; }
    }
    return false;
  }

  /** 把一条已保存会话的串口参数填进连接设置表单 */
  function fillConfig(d) {
    const sels = $$('.settings-body .sel select');
    if ($('#fName')) $('#fName').value = d.name || '';
    setSelect($('#fPort'), d.port);
    setSelect($('#fBaud'), d.baudRate);
    setSelect($('#fReceiveEncoding'), d.receiveEncoding ?? 'auto');
    setSelect(sels[2], d.dataBits ?? 8);
    setSelect(sels[3], d.stopBits ?? 1);
    setSelect(sels[4], d.parity || 'None');
    setSelect(sels[5], d.flowControl === 'rtscts' ? 'RTS/CTS' : d.flowControl === 'xonxoff' ? 'XON/XOFF' : 'None');
    $('.tg[data-tg="DTR"]').classList.toggle('on', d.dtr ?? true);
    $('.tg[data-tg="RTS"]').classList.toggle('on', d.rts ?? false);
    $('#setPortTag').textContent = d.port;
    $('#iChip').textContent = d.chip;
    $('#iPort').textContent = d.port;
    const framing = (d.dataBits ?? 8) + (d.parity || 'None')[0].toUpperCase() + (d.stopBits ?? 1);
    if (!connected) $('#sbPort').textContent = d.port + ' · ' + d.baudRate + ' ' + framing;
    updatePortInfo();
  }

  /** 表单里填写的设备名；没填就返回空串 */
  function typedName() {
    const el = $('#fName');
    return el ? el.value.trim() : '';
  }

  async function upsertDevice(cfg, name, deviceId) {
    const d = devices.find(x => x.id === deviceId);
    if (deviceId && !d) throw new Error('要更新的设备会话已不存在，请刷新后重试');
    const record = {
      id: d?.id || 'dev-' + crypto.randomUUID(),
      name: name || d?.name || cfg.path,
      port: cfg.path,
      baudRate: cfg.baudRate,
      dataBits: cfg.dataBits,
      stopBits: cfg.stopBits,
      flowControl: cfg.flowControl,
      receiveEncoding: cfg.receiveEncoding,
      dtr: cfg.dtr,
      rts: cfg.rts,
      chip: ports.find(p => p.path === cfg.path)?.manufacturer || cfg.path,
      tag: d?.tag || '串口',
      parity: cfg.parity.charAt(0).toUpperCase() + cfg.parity.slice(1),
      online: false
    };
    devices = await comet.saveDevices(d ? devices.map(item => item.id === d.id ? record : item) : [...devices, record]);
    return record;
  }

  function openDevice(d, showConfig = false) {
    if (connectionBusy) return;
    const owner = tabs().find(t => {
      const meta = sessionMeta.get(t.dataset.session);
      return meta?.deviceId === d.id && isSessionConnected(t.dataset.session);
    });
    if (!owner) {
      if (!sessionDraft || selDeviceId !== d.id) enterEmpty(d);
      return;
    }
    setNav(false, true);
    showView(showConfig ? 'settings' : 'devices');
    if (sessionId !== owner.dataset.session) {
      return activateSession(owner.dataset.session).catch(err => toast('打开会话失败：' + err.message));
    }
  }

  /** 删除设备栏里的会话：同时关闭它的标签；已连接的要再点一次确认 */
  async function removeDevice(d) {
    const tab = tabs().find(t => sessionMeta.get(t.dataset.session)?.deviceId === d.id);
    if (tab && isSessionConnected(tab.dataset.session) && armRemove !== d.id) {
      armRemove = d.id;
      $$('#devList .dev-x').forEach(x => x.classList.toggle('arm', x.parentElement.dataset.id === d.id));
      toast('「' + d.name + '」正在连接 · 再点一次 × 确认删除并断开');
      setTimeout(() => {
        if (armRemove === d.id) armRemove = null;
        $$('#devList .dev-x').forEach(x => x.classList.remove('arm'));
      }, 2500);
      return;
    }
    armRemove = null;
    if (tab && !await closeTab(tab, true)) return;
    devices = await comet.saveDevices(devices.filter(x => x.id !== d.id));
    selDeviceId = null;
    renderDevices();
    toast('已删除会话「' + d.name + '」');
  }

  /** 连接成功后：把当前标签绑定到设备栏里的会话（没有就新建一条），标签名跟随设备名 */
  async function bindDeviceToTab(tab, cfg, name = typedName()) {
    const id = tab.dataset.session;
    const meta = sessionMeta.get(id) || { name: name || cfg.path, hue: HUES[hueSeq++ % HUES.length] };
    const d = await upsertDevice(cfg, name || meta.name, meta.deviceId);
    meta.deviceId = d.id;
    meta.port = d.port;
    if (meta.name !== d.name) {
      meta.name = d.name;
      updateSessionTab(id);
    }
    sessionMeta.set(id, meta);
    if (id === sessionId) selDeviceId = d.id;
    renderDevices();
    if (id === sessionId) fillConfig(d);
  }

  /** 设备栏的 +：新建设备。只把表单清出来让你填，不建标签、不连接 */
  function newDevice() {
    selDeviceId = null;
    document.body.classList.remove('nav-hidden');
    if ($('#fName')) $('#fName').value = '';
    if (tabs().length) showView('settings');
    refreshDeviceActive();
    setTimeout(() => ($('#fName') || $('#fPort')).focus(), 30);
    if (!$('#fPort').value) toast('未发现串口设备 · 接入 USB 转串口后点「刷新端口」');
    else toast('填好名称和串口参数，点「连接」或「保存到设备栏」');
  }

  /** 「保存到设备栏」：不连接，只把当前表单参数存成一条会话 */
  async function saveDeviceOnly() {
    const cfg = readConfig();
    if (!cfg.path) { toast('没有可保存的端口 · 请先接入串口设备'); return; }
    const d = await upsertDevice(cfg, typedName(), selDeviceId);
    selDeviceId = d.id;
    renderDevices();
    $('#fName').value = d.name;
    toast('已保存「' + d.name + '」的配置');
  }

  /* ---------------- 连接 ---------------- */
  function readConfig() {
    const sels = $$('.settings-body .sel select');
    return {
      path: $('#fPort').value,
      baudRate: parseInt($('#fBaud').value, 10) || 115200,
      receiveEncoding: $('#fReceiveEncoding').value,
      dataBits: parseInt(sels[2]?.value || '8', 10),
      stopBits: parseFloat(sels[3]?.value || '1'),
      parity: (sels[4]?.value || 'None').toLowerCase(),
      flowControl: (sels[5]?.value || 'None').toLowerCase() === 'rts/cts' ? 'rtscts'
        : (sels[5]?.value || 'None').toLowerCase() === 'xon/xoff' ? 'xonxoff' : 'none',
      dtr: $('.tg[data-tg="DTR"]')?.classList.contains('on') ?? true,
      rts: $('.tg[data-tg="RTS"]')?.classList.contains('on') ?? false
    };
  }

  function applyStatus(s) {
    if (s.sessionId) {
      if (s.connected) connections.set(s.sessionId, s);
      else connections.delete(s.sessionId);
    }
    connected = connections.size > 0;
    document.body.classList.toggle('port-connected', connected);
    syncConnectionIndicators();
    refreshPaneMeta();
    syncConnectionControls();
    const activeStatus = connections.get(sessionId);
    const statusToShow = activeStatus || connections.values().next().value;
    $('#sbState').textContent = connected ? `● 已连接 (${connections.size})` : '○ 未连接';
    $('#sbState').style.color = connected ? 'var(--ok)' : 'var(--t3)';
    $('#sbState').title = connected
      ? Array.from(connections.values(), status => status.config?.path).filter(Boolean).join(', ')
      : '串口未连接';
    if (statusToShow?.config) {
      $('#sbPort').textContent = statusToShow.config.path + ' · ' + statusToShow.config.baudRate + ' 8N1';
    }
    // 空状态看不到日志里的 cursorHint，连接失败原因直接显示在居中卡片里
    const err = $('#emptyErr');
    if (err) {
      err.textContent = (sessionDraft && s.error) ? '连接失败：' + s.error : '';
      err.classList.toggle('on', !!err.textContent);
    }
    const sRight = $$('.s-right span');
    if (sRight[0]) sRight[0].innerHTML = '<svg class="i" style="width:11px;height:11px"><use href="#i-info"/></svg> 真实串口 · serialport';
  }

  function syncConnectionIndicators() {
    tabs().forEach(tab => {
      const dot = tab.querySelector('.dot');
      if (dot) dot.classList.toggle('ok', isSessionConnected(tab.dataset.session));
    });
    $$('#devList .dev').forEach(device => {
      const owner = tabs().find(tab =>
        sessionMeta.get(tab.dataset.session)?.deviceId === device.dataset.id &&
        isSessionConnected(tab.dataset.session));
      device.querySelector('.dev-dot').classList.toggle('ok', !!owner);
    });
    refreshPaneMeta();
  }

  function isSessionConnected(id) {
    return !!id && !!connections.get(id)?.connected;
  }

  function ownsConnection() {
    return isSessionConnected(sessionId);
  }

  function syncConnectionControls() {
    const formConnected = ownsConnection();
    $('#stateBadge').classList.toggle('off', !formConnected);
    $('#stateText').textContent = sessionDraft ? 'SELECT PORT' : formConnected ? 'CONNECTED' : 'DISCONNECTED';
    for (const pane of paneViews.values()) {
      const hint = pane.log.querySelector('.cursor-hint, #cursorHint');
      if (hint) hint.textContent = isSessionConnected(pane.sessionId) ? '等待数据…' : '此会话未连接 · 打开连接设置以连接串口';
    }
    const btn = $('#connectBtn');
    btn.classList.toggle('connected', formConnected);
    btn.innerHTML = formConnected ? icon('i-unlink') + '<span>断开连接</span>' : icon('i-link') + '<span>连接端口</span>';
    $$('.sel').forEach(x => x.classList.toggle('disabled', formConnected));
  }

  function toggleConnect() {
    return runConnectionAction(changeConnection);
  }

  async function runConnectionAction(action) {
    if (connectionBusy) return;
    connectionBusy = true;
    const buttons = [$('#connectBtn'), $('#saveDevBtn')];
    buttons.forEach(btn => { btn.disabled = true; });
    try {
      await action();
    } catch (err) {
      toast('串口操作失败：' + err.message);
    } finally {
      connectionBusy = false;
      buttons.forEach(btn => { btn.disabled = false; });
    }
  }

  /** 连接：没有会话时先建一个（并切回日志视图），连上后把它绑定到设备栏 */
  async function changeConnection() {
    if (ownsConnection()) {
      panesShowing(sessionId).forEach(resetPaneTimer);
      const s = await comet.disconnect(sessionId);
      applyStatus(s);
      if (s.error) toast('断开失败：' + s.error);
      return;
    }
    const cfg = readConfig();
    const name = typedName();
    if (!cfg.path) { toast('未发现串口设备 · 先接入开发板或 USB 转串口，再点「刷新端口」'); return; }
    let tab = tabFor(sessionId);
    const fromDraft = sessionDraft;
    const known = devices.find(d => d.id === selDeviceId);
    if (known) {
      const knownTab = tabs().find(t => sessionMeta.get(t.dataset.session)?.deviceId === known.id);
      if (knownTab) tab = knownTab;
    }
    let fresh = false;
    if (!tab) {
      fresh = true;
      tab = await addTab(name || known?.name || cfg.path, known, true);
    } else if (tab.dataset.session !== sessionId) await activateSession(tab.dataset.session);
    const s = await comet.connect(cfg, tab.dataset.session);
    // 空状态下连接失败：把刚建的标签撤掉，用户留在居中的连接设置上直接看到原因
    const error = s.error || (!s.connected || s.sessionId !== tab.dataset.session ? '此会话未连接串口' : '');
    if (error && fresh) await closeTab(tab, true);
    if (error && fromDraft) enterEmpty(known);
    applyStatus({ ...s, error });
    if (error) toast('连接失败：' + error);
    else {
      await bindDeviceToTab(tab, cfg, name);
      toast('已连接 ' + cfg.path + ' ' + cfg.baudRate + ' · 会话已保存到设备栏');
    }
  }

  /* ---------------- 发送 ---------------- */
  const SEND_BOX_MAX_H = 120;

  function growSendBox(el) {
    el.style.height = 'auto';
    const h = el.scrollHeight;
    if (!h) { el.style.height = ''; return; }
    el.style.height = Math.min(h, SEND_BOX_MAX_H) + 'px';
  }

  function handleSendKey(e, el, submit) {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key !== 'Enter') return;
    if (e.ctrlKey || e.metaKey) {
      e.preventDefault();
      el.setRangeText('\n', el.selectionStart, el.selectionEnd, 'end');
      growSendBox(el);
      return;
    }
    if (e.shiftKey || e.altKey) return;
    e.preventDefault();
    submit();
  }

  async function send() {
    const input = $('#sendInput');
    const payload = buildSendPayload(sessionId, input.value, opts);
    if (!payload) return;
    const res = await comet.send(payload);
    if (!res.ok) { toast('发送失败：' + res.error); return; }
    input.value = '';
    growSendBox(input);
  }

  /* ---------------- 主题 / 字体 ---------------- */
  const THEMES = [
    { id: 'comet-dark', name: 'Comet Dark', sub: '深色 · 冷蓝', tone: 'dark', v: { '--bg-0': '#0B0E1A', '--bg-1': '#101322', '--bg-2': '#161B2E', '--bg-3': '#1C2238', '--line': 'rgba(150,170,220,.09)', '--line-2': 'rgba(150,170,220,.17)', '--t1': '#C9D1E3', '--t2': '#8A93A8', '--t3': '#5C657C', '--acc': '#3B8CFF', '--acc-2': '#6AA5FF', '--acc-soft': 'rgba(59,140,255,.13)', '--ok': '#21B568', '--warn': '#FFD166', '--err': '#F25E61', '--rx': '#6FD3E8', '--tx': '#AC9CFF', '--sys': '#7C879F' } },
    { id: 'midnight', name: 'Midnight', sub: '深色 · 靛蓝', tone: 'dark', v: { '--bg-0': '#060812', '--bg-1': '#0A0D1C', '--bg-2': '#111529', '--bg-3': '#181D35', '--line': 'rgba(140,160,255,.10)', '--line-2': 'rgba(140,160,255,.20)', '--t1': '#CBD2EC', '--t2': '#8B92B5', '--t3': '#5B6288', '--acc': '#6E8BFF', '--acc-2': '#93A8FF', '--acc-soft': 'rgba(110,139,255,.15)', '--ok': '#2FC98A', '--warn': '#FFCF6B', '--err': '#FF6B7A', '--rx': '#7DE0F0', '--tx': '#B9A6FF', '--sys': '#7C84A8' } },
    { id: 'graphite', name: 'Graphite', sub: '深色 · 石墨灰', tone: 'dark', v: { '--bg-0': '#0D0E11', '--bg-1': '#121316', '--bg-2': '#191B20', '--bg-3': '#21242B', '--line': 'rgba(180,185,195,.10)', '--line-2': 'rgba(180,185,195,.19)', '--t1': '#D2D4D9', '--t2': '#8E9299', '--t3': '#62666D', '--acc': '#4CC9C0', '--acc-2': '#6FE0D7', '--acc-soft': 'rgba(76,201,192,.14)', '--ok': '#3FC98A', '--warn': '#E8C15A', '--err': '#E8685E', '--rx': '#6FD8D0', '--tx': '#A9B4C4', '--sys': '#7A7F87' } },
    { id: 'forest', name: 'Forest', sub: '深色 · 松绿', tone: 'dark', v: { '--bg-0': '#080D0A', '--bg-1': '#0C120E', '--bg-2': '#121A15', '--bg-3': '#18231C', '--line': 'rgba(140,200,160,.10)', '--line-2': 'rgba(140,200,160,.19)', '--t1': '#C6D6CB', '--t2': '#86A090', '--t3': '#5A7264', '--acc': '#35C27A', '--acc-2': '#5ADB9B', '--acc-soft': 'rgba(53,194,122,.14)', '--ok': '#35C27A', '--warn': '#E5C263', '--err': '#E06A5E', '--rx': '#7FD9AE', '--tx': '#B7C98E', '--sys': '#6F8378' } },
    { id: 'amber', name: 'Amber', sub: '深色 · 暖褐', tone: 'dark', v: { '--bg-0': '#0F0C08', '--bg-1': '#14100A', '--bg-2': '#1B1610', '--bg-3': '#241D15', '--line': 'rgba(220,190,150,.10)', '--line-2': 'rgba(220,190,150,.19)', '--t1': '#DDD2C2', '--t2': '#A2978A', '--t3': '#736A5E', '--acc': '#F0A24B', '--acc-2': '#FFBD75', '--acc-soft': 'rgba(240,162,75,.14)', '--ok': '#4FC08A', '--warn': '#F0C24B', '--err': '#E8694F', '--rx': '#F0B27A', '--tx': '#C9A6E8', '--sys': '#8A8072' } },
    { id: 'homebrew', name: 'Homebrew', sub: '深色 · 终端绿', tone: 'dark', v: {
      '--bg-0': '#040605', '--bg-1': '#0A0E0B', '--bg-2': '#101714', '--bg-3': '#18211C',
      '--line': 'rgba(130, 190, 150, .12)', '--line-2': 'rgba(150, 220, 170, .24)',
      '--t1': '#E4F2E8', '--t2': '#8EAA98', '--t3': '#5C7364',
      '--acc': '#3DDC84', '--acc-2': '#6EE7A4', '--acc-soft': 'rgba(61, 220, 132, .16)',
      '--ok': '#3DDC84', '--warn': '#E6C36A', '--err': '#F07178', '--rx': '#7DFFC3', '--tx': '#79D0E0', '--sys': '#7AA2FF',
      '--log': '#00B400'
    } },
    { id: 'comet-light', name: 'Comet Light', sub: '浅色 · 冷蓝', tone: 'light', v: { '--bg-0': '#F2F5FB', '--bg-1': '#FFFFFF', '--bg-2': '#F6F8FD', '--bg-3': '#EAEFF8', '--line': 'rgba(30,55,100,.10)', '--line-2': 'rgba(30,55,100,.19)', '--t1': '#1B2437', '--t2': '#5A6580', '--t3': '#8791A6', '--acc': '#2F7CF6', '--acc-2': '#1F65DE', '--acc-soft': 'rgba(47,124,246,.10)', '--ok': '#1A9E5C', '--warn': '#B8860B', '--err': '#D9453F', '--rx': '#0A7286', '--tx': '#6F5BD0', '--sys': '#78839A' } },
    { id: 'paper', name: 'Paper', sub: '浅色 · 米白', tone: 'light', v: { '--bg-0': '#F7F4EC', '--bg-1': '#FFFDF8', '--bg-2': '#F3EEE3', '--bg-3': '#E9E2D3', '--line': 'rgba(90,70,40,.12)', '--line-2': 'rgba(90,70,40,.22)', '--t1': '#2B2418', '--t2': '#6B5F4C', '--t3': '#A09580', '--acc': '#B4622A', '--acc-2': '#8F4A1D', '--acc-soft': 'rgba(180,98,42,.11)', '--ok': '#3E8E5A', '--warn': '#A9761B', '--err': '#C24B3E', '--rx': '#236970', '--tx': '#74519B', '--sys': '#8A7E6B' } },
    { id: 'neon', name: 'Neon', sub: '深色 · 霓虹', tone: 'dark', v: { '--bg-0': '#05060A', '--bg-1': '#090B12', '--bg-2': '#0F121C', '--bg-3': '#161A28', '--line': 'rgba(255,120,180,.10)', '--line-2': 'rgba(255,120,180,.20)', '--t1': '#D8DDF0', '--t2': '#8B93B0', '--t3': '#5B6280', '--acc': '#FF4D8D', '--acc-2': '#FF7AAB', '--acc-soft': 'rgba(255,77,141,.14)', '--ok': '#2EE6A8', '--warn': '#FFD166', '--err': '#FF5470', '--rx': '#56E8FF', '--tx': '#C08BFF', '--sys': '#7A82A0' } },
    { id: 'orchid', name: 'Orchid', sub: '深色 · 紫罗兰', tone: 'dark', v: { '--bg-0': '#100D14', '--bg-1': '#18141F', '--bg-2': '#241E2B', '--bg-3': '#312B3B', '--line': 'rgba(203,193,216,.10)', '--line-2': 'rgba(203,193,216,.20)', '--t1': '#E5DDED', '--t2': '#9C94A6', '--t3': '#746D7D', '--acc': '#8151B8', '--acc-2': '#9768CC', '--acc-soft': 'rgba(129,81,184,.15)', '--ok': '#53AD83', '--warn': '#EBAC2F', '--err': '#D64D56', '--rx': '#5ACAD6', '--tx': '#E09655', '--sys': '#908A99' } },
    { id: 'tide', name: 'Tide', sub: '深色 · 深海青', tone: 'dark', v: { '--bg-0': '#0B0F12', '--bg-1': '#12191C', '--bg-2': '#1C2429', '--bg-3': '#283338', '--line': 'rgba(196,214,218,.10)', '--line-2': 'rgba(196,214,218,.20)', '--t1': '#DAEAED', '--t2': '#92A2A6', '--t3': '#6B797D', '--acc': '#337F87', '--acc-2': '#53A4AD', '--acc-soft': 'rgba(51,127,135,.16)', '--ok': '#4F9E81', '--warn': '#EBA42A', '--err': '#D65A51', '--rx': '#64D1B0', '--tx': '#DBA660', '--sys': '#8E999E', '--log': '#008000' } },
    { id: 'sakura', name: 'Sakura', sub: '浅色 · 樱粉', tone: 'light', v: { '--bg-0': '#FCF2F5', '--bg-1': '#FFFAFB', '--bg-2': '#F7E6EA', '--bg-3': '#EDD5DB', '--line': 'rgba(90,50,65,.10)', '--line-2': 'rgba(90,50,65,.20)', '--t1': '#292123', '--t2': '#5C4F54', '--t3': '#807177', '--acc': '#A3415A', '--acc-2': '#852D43', '--acc-soft': 'rgba(163,65,90,.10)', '--ok': '#276149', '--warn': '#8A570B', '--err': '#731D24', '--rx': '#1D5661', '--tx': '#573F73', '--sys': '#756C70' } },
    { id: 'phosphor', name: 'Phosphor', sub: '深色 · 黑底绿字', tone: 'dark', v: { '--bg-0': '#050706', '--bg-1': '#0B0F0C', '--bg-2': '#131A16', '--bg-3': '#1B2520', '--line': 'rgba(160,190,170,.10)', '--line-2': 'rgba(160,190,170,.20)', '--t1': '#D5DDD7', '--t2': '#8B998F', '--t3': '#5F6D63', '--acc': '#0E7A3E', '--acc-2': '#15914B', '--acc-soft': 'rgba(14,122,62,.16)', '--ok': '#3DDC84', '--warn': '#E6B85C', '--err': '#E06A5E', '--rx': '#5ACAD6', '--tx': '#D9A441', '--sys': '#7E8B81', '--log': '#00B400' } },
    { id: 'xaiai', name: 'XAIAI', sub: '深色 · 冷灰钢蓝', tone: 'dark', v: { '--bg-0': '#0F1114', '--bg-1': '#15181C', '--bg-2': '#1B1F24', '--bg-3': '#242930', '--line': 'rgba(214,220,228,.08)', '--line-2': 'rgba(214,220,228,.15)', '--t1': '#E6E8EC', '--t2': '#A6ADB8', '--t3': '#868D99', '--acc': '#8AAAE6', '--acc-2': '#A3BDEA', '--acc-soft': 'rgba(138,170,230,.14)', '--ok': '#5EBE8C', '--warn': '#D4B36A', '--err': '#E08078', '--rx': '#B7BEC8', '--tx': '#9AA3AE', '--sys': '#868D99', '--log': '#00B400' } },
    { id: 'nightfall', name: 'Nightfall', sub: '深色 · 夜航', tone: 'dark', v: { '--bg-0': '#101214', '--bg-1': '#171A1D', '--bg-2': '#202428', '--bg-3': '#2C3136', '--line': 'rgba(220,232,240,.10)', '--line-2': 'rgba(220,232,240,.20)', '--t1': '#E5EBED', '--t2': '#B6C2C9', '--t3': '#96A3AD', '--acc': '#60DFC0', '--acc-2': '#8CEBD3', '--acc-soft': 'rgba(96,223,192,.12)', '--ok': '#93DF96', '--warn': '#FFD073', '--err': '#FF858D', '--rx': '#84CBFF', '--tx': '#FFB88A', '--sys': '#A7B4C2' } }
  ];
  const FONTS = [
    { id: 'jetbrains', name: 'JetBrains Mono', stack: "'JetBrains Mono','Cascadia Code',Consolas,monospace" },
    { id: 'cascadia', name: 'Cascadia Code', stack: "'Cascadia Code',Consolas,monospace" },
    { id: 'consolas', name: 'Consolas', stack: "Consolas,'Courier New',monospace" },
    { id: 'sourcecode', name: 'Source Code Pro', stack: "'Source Code Pro',Consolas,monospace" },
    { id: 'fira', name: 'Fira Code', stack: "'Fira Code',Consolas,monospace" }
  ];

  const themeVars = new Set();
  function applyTheme(id, save) {
    const t = THEMES.find(x => x.id === id) || THEMES[0];
    const root = document.documentElement;
    root.classList.add('theme-applying');
    themeVars.forEach(k => { if (!(k in t.v)) root.style.removeProperty(k); });
    Object.keys(t.v).forEach(k => { root.style.setProperty(k, t.v[k]); themeVars.add(k); });
    document.body.dataset.theme = t.id;
    document.body.dataset.tone = t.tone;
    $$('.theme-item').forEach(el => el.classList.toggle('active', el.dataset.themeId === t.id));
    $('#themeBtn').innerHTML = icon(t.tone === 'light' ? 'i-moon' : 'i-sun');
    void root.offsetWidth;
    root.classList.remove('theme-applying');
    if (save) persist({ theme: t.id });
  }

  function thumbSVG(t) {
    const v = t.v;
    return '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 144 104" width="144" height="104">' +
      '<rect width="144" height="104" rx="10" fill="' + v['--bg-0'] + '"/>' +
      '<path d="M0 10a10 10 0 0110-10h124a10 10 0 0110 10v8H0z" fill="' + v['--bg-1'] + '"/>' +
      '<circle cx="10" cy="9" r="2" fill="' + v['--acc'] + '"/><circle cx="17" cy="9" r="2" fill="' + v['--t3'] + '" opacity=".7"/><circle cx="24" cy="9" r="2" fill="' + v['--t3'] + '" opacity=".7"/>' +
      '<rect x="0" y="18" width="26" height="78" fill="' + v['--bg-1'] + '"/>' +
      '<rect x="6" y="26" width="14" height="3" rx="1.5" fill="' + v['--acc'] + '" opacity=".85"/><rect x="6" y="34" width="10" height="3" rx="1.5" fill="' + v['--t3'] + '" opacity=".5"/><rect x="6" y="42" width="12" height="3" rx="1.5" fill="' + v['--t3'] + '" opacity=".5"/>' +
      '<rect x="34" y="26" width="60" height="4" rx="2" fill="' + v['--t2'] + '" opacity=".75"/><rect x="34" y="36" width="44" height="4" rx="2" fill="' + (v['--log'] || v['--rx']) + '" opacity=".9"/><rect x="34" y="46" width="72" height="4" rx="2" fill="' + v['--t3'] + '" opacity=".55"/><rect x="34" y="56" width="52" height="4" rx="2" fill="' + (v['--log'] || v['--tx']) + '" opacity=".85"/><rect x="34" y="66" width="66" height="4" rx="2" fill="' + v['--t3'] + '" opacity=".55"/><rect x="34" y="76" width="38" height="4" rx="2" fill="' + v['--ok'] + '" opacity=".85"/>' +
      '<rect x="0" y="96" width="144" height="8" fill="' + v['--bg-1'] + '"/></svg>';
  }

  function renderThemes() {
    const list = $('#themeList');
    $('#themeCount').textContent = THEMES.length;
    list.innerHTML = '';
    THEMES.forEach(t => {
      const b = document.createElement('button');
      b.className = 'theme-item';
      b.dataset.themeId = t.id;
      b.title = t.name;
      b.innerHTML = '<img class="theme-thumb" src="data:image/svg+xml,' + encodeURIComponent(thumbSVG(t)) + '" alt="' + t.name + ' 主题预览" width="72" height="52">' +
        '<span class="theme-meta"><span class="theme-name">' + t.name + '</span><span class="theme-sub">' + t.sub + '</span></span>' +
        '<span class="theme-check">' + icon('i-check') + '</span>';
      b.addEventListener('click', () => { applyTheme(t.id, true); toast('主题：' + t.name); });
      list.appendChild(b);
    });
  }

  let curFont = 'jetbrains', curSize = 12;
  function applyFont(id, size, save) {
    const f = FONTS.find(x => x.id === id) || FONTS[0];
    curFont = f.id;
    curSize = Math.min(20, Math.max(10, parseInt(size, 10) || 12));
    document.documentElement.style.setProperty('--log-font', f.stack);
    document.documentElement.style.setProperty('--log-size', curSize + 'px');
    $('#fontSel').value = f.id;
    $('#sizeVal').textContent = curSize;
    if (save) persist({ font: curFont, fontSize: curSize });
  }

  function setFontFold(collapsed, save) {
    $('#fontSec').classList.toggle('collapsed', collapsed);
    $('#fontFold').setAttribute('aria-expanded', String(!collapsed));
    if (save) persist({ fontCollapsed: collapsed });
  }

  /* ---------------- 面板开合 ---------------- */
  function setNav(hidden, silent) {
    document.body.classList.toggle('nav-hidden', hidden);
    document.body.classList.toggle('nav-visible', !hidden && !silent);
    $('#navToggle').title = hidden ? '打开左侧栏' : '隐藏左侧栏';
    if (!silent) { toast(hidden ? '左侧栏已隐藏' : '左侧栏已打开'); persist({ navHidden: hidden }); }
  }
  function setInsp(hidden, silent) {
    $('.app').classList.toggle('insp-hidden', hidden);
    $('#inspBtn').classList.toggle('on', !hidden);
    $('#inspBtn').title = hidden ? '打开右侧边栏' : '隐藏右侧边栏';
    if (!silent) { toast(hidden ? '右侧边栏已隐藏' : '右侧边栏已打开'); persist({ inspHidden: hidden }); }
  }
  function setSend(hidden, silent) {
    $('.app').classList.toggle('send-hidden', hidden);
    $('#panelBtn').classList.toggle('on', !hidden);
    if (!silent) { toast(hidden ? '发送面板已收起' : '发送面板已展开'); persist({ sendHidden: hidden }); }
  }
  function showView(mode) {
    $('#sidebar').classList.toggle('settings-mode', mode === 'settings');
    $$('.rail-btn[data-panel]').forEach(b => b.classList.remove('active'));
    $('#railSettings').classList.remove('active');
    if (mode === 'settings') $('#railSettings').classList.add('active');
    else { const c = $('.rail-btn[data-panel="' + mode + '"]'); if (c) c.classList.add('active'); }
  }

  /** 串口配置表单全局只有一份节点：无会话时搬到主窗口正中，有会话时回到左侧「连接设置」 */
  function syncEmpty() {
    const empty = sessionDraft || !tabs().length;
    document.body.classList.toggle('no-session', empty);
    const body = $('.settings-body');
    const host = empty ? $('#emptySlot') : $('.view-settings');
    if (body && host && body.parentElement !== host) host.appendChild(body);
  }

  /** 显示新建会话表单；已打开的其他会话保留，可随时切回。 */
  function enterEmpty(device) {
    sessionDraft = true;
    paneViews.forEach(resetPaneTimer);
    setNav(true, true);
    sessionId = null;
    syncConnectionControls();
    selDeviceId = device?.id ?? null;
    $('.empty-title').textContent = device ? '串口会话配置' : '新建串口会话';
    $('#emptyErr').textContent = '';
    $('#emptyErr').classList.remove('on');
    $$('#tabs .tab').forEach(tab => tab.classList.remove('active'));
    hideTabTip();
    $('#mRx').innerHTML = '0<small>B</small>';
    $('#mTx').innerHTML = '0<small>B</small>';
    $('#sbRx').textContent = '0';
    $('#sbTx').textContent = '0';
    $('#mTime').textContent = '00:00';
    const metricVals = $$('.metrics .v');
    if (metricVals[2]) metricVals[2].innerHTML = '0.0<small>KB/s</small>';
    syncEmpty();
    if (device) fillConfig(device);
    refreshDeviceActive();
    showView('devices');
    setTimeout(() => $('#fPort').focus(), 30);
  }

  function startNewSession() {
    if (connectionBusy) return;
    enterEmpty();
  }

  /** 打开串口配置：空状态下表单就在主窗口中央，此时保持设备栏可见并把焦点送过去 */
  function openSettings() {
    if (sessionDraft) {
      $('#emptyState').scrollIntoView({ block: 'center' });
      $('#fPort').focus();
      toast('连接设置就在主窗口中央 · 选好参数点「连接」');
      return;
    }
    setNav(false, true);
    showView('settings');
    toast('连接设置：选端口 / 波特率，再点「连接」或「断开」');
  }

  /* ---------------- 会话标签 ---------------- */
  const tabTip = document.createElement('div');
  tabTip.className = 'tab-tip';
  document.body.appendChild(tabTip);
  const HUES = [215, 170, 262, 28, 335, 95];

  function showTabTip(el) {
    const meta = sessionMeta.get(el.dataset.session) || {};
    tabTip.textContent = meta.name || el.querySelector('.tab-name')?.textContent || '';
    if (meta.port) { const s = document.createElement('span'); s.className = 'tip-port'; s.textContent = meta.port; tabTip.appendChild(s); }
    const r = el.getBoundingClientRect();
    tabTip.style.left = (r.left + r.width / 2) + 'px';
    tabTip.style.top = (r.bottom + 8) + 'px';
    tabTip.classList.add('on');
  }
  function hideTabTip() { tabTip.classList.remove('on'); }

  async function activateSession(id) {
    if (!id) return;
    sessionDraft = false;
    if (sessionId && sessionId !== id) previousSessionId = sessionId;
    sessionId = id;
    let pane = paneOfSession(id);
    if (!pane) pane = focusedPane();
    if (!pane) {
      pane = makePane(id);
      layout = pane;
    } else {
      if (pane.sessionId !== id) lineQueues.delete(pane.id);
      pane.sessionId = id;
    }
    focusedPaneId = pane.id;
    hideTabTip();
    renderLayout();
    refreshPaneMeta();
    syncConnectionIndicators();
    syncConnectionControls();
    const meta = sessionMeta.get(id);
    selDeviceId = meta?.deviceId || null;
    const device = devices.find(d => d.id === selDeviceId);
    if (device) fillConfig(device);
    syncEmpty();
    await comet.setActiveSession(id);
    if (sessionId !== id) return;
    const lines = await comet.getSessionLog(id);
    if (sessionId !== id) return;
    renderSessionLog(lines, id);
    refreshDeviceActive();
  }

  function renameTab(tab, name) {
    const id = typeof tab === 'string' ? tab : tab?.dataset.session;
    if (!id) return;
    const meta = sessionMeta.get(id);
    if (meta) meta.name = name;
    updateSessionTab(id);
    refreshPaneMeta();
  }

  /**
   * 新建会话标签。device 可选：传入已保存的会话时直接绑定它的名字 / 端口。
   * 返回新建的标签元素。
   */
  async function addTab(name, device, silent) {
    sessionDraft = false;
    const label = name || ('新会话 ' + tabSeq);
    const sid = await comet.newSession(label);
    tabSeq++;
    sessionMeta.set(sid, {
      name: label,
      hue: HUES[hueSeq++ % HUES.length],
      deviceId: device?.id,
      port: device?.port
    });
    sessionOrder.push(sid);
    renderTabs();
    await activateSession(sid);
    if (!silent) toast('已新建会话「' + label + '」· 在连接设置里选好参数再连接');
    return tabFor(sid);
  }

  /**
   * 关闭会话标签。最后一个也可以关：关掉后回到空状态，主窗口显示串口配置。
   * 只断开当前会话的串口，其他会话的串口连接不受影响。
   */
  async function closeTab(target, silent) {
    const id = typeof target === 'string' ? target : target?.dataset.session;
    if (!id) return false;
    panesShowing(id).forEach(resetPaneTimer);
    try {
      await comet.closeSession(id);
    } catch (err) {
      toast('关闭会话失败：' + err.message);
      return false;
    }
    removeSessionEverywhere(id);
    fillEmptyPanes();
    renderLayout();
    const rest = tabs();
    if (!rest.length) {
      sessionId = null;
      enterEmpty();
      if (!silent) toast('会话已全部关闭 · 主窗口显示连接设置');
      return true;
    }
    const next = paneOfSession(sessionId)
      ? sessionId
      : paneList().find(pane => pane.sessionId)?.sessionId || rest[0].dataset.session;
    if (next && next !== sessionId) await activateSession(next);
    else {
      renderTabs();
      refreshPaneMeta();
      for (const pane of paneList()) {
        if (!pane.sessionId) continue;
        comet.getSessionLog(pane.sessionId)
          .then(lines => renderSessionLog(lines, pane.sessionId))
          .catch(noop);
      }
    }
    return true;
  }

  /* ---------------- 命令面板 ---------------- */
  const palItems = () => [
    ...devices.map(d => ({ group: '会话', icon: 'i-chip', name: d.name, sub: d.port, act: () => openDevice(d) })),
    ...quickCmds.map(q => ({ group: '指令', icon: 'i-bolt', name: q.cmd, sub: q.label, act: () => fillCmd(q.cmd) })),
    { group: '操作', icon: 'i-link', name: '连接 / 断开端口', sub: 'Ctrl D', act: () => toggleConnect() },
    { group: '操作', icon: 'i-refresh', name: '刷新端口', sub: '', act: () => $('#refreshBtn').click() },
    { group: '操作', icon: 'i-trash', name: '清空日志', sub: 'Ctrl L', act: () => $('#clearBtn').click() },
    { group: '操作', icon: 'i-download', name: '导出日志', sub: '.log', act: () => $('#exportBtn').click() },
    { group: '视图', icon: 'i-sun', name: '切换主题', sub: '深 / 浅', act: () => $('#themeBtn').click() },
    { group: '视图', icon: 'i-terminal', name: '切换到 HEX 视图', sub: '', act: () => $$('#viewSeg button')[1].click() }
  ];
  let palFiltered = [], palSel = 0;

  function renderPalette(q) {
    palFiltered = palItems().filter(i => (i.name + i.group + i.sub).toLowerCase().includes(q.toLowerCase()));
    palSel = 0;
    const list = $('#palList');
    list.innerHTML = '';
    if (!palFiltered.length) { list.innerHTML = '<div class="pal-group">没有匹配项</div>'; return; }
    let last = '';
    palFiltered.forEach((it, idx) => {
      if (it.group !== last) { last = it.group; const g = document.createElement('div'); g.className = 'pal-group'; g.textContent = it.group; list.appendChild(g); }
      const b = document.createElement('button');
      b.className = 'pal-item' + (idx === 0 ? ' sel' : '');
      b.innerHTML = icon(it.icon) + '<span></span><span class="sub"></span>';
      b.querySelector('span').textContent = it.name;
      b.querySelector('.sub').textContent = it.sub;
      b.addEventListener('click', () => { it.act(); closePalette(); });
      list.appendChild(b);
    });
  }
  function openPalette() { $('#overlay').classList.add('on'); $('#palInput').value = ''; renderPalette(''); setTimeout(() => $('#palInput').focus(), 20); }
  function closePalette() { $('#overlay').classList.remove('on'); }

  /* ---------------- UI 绑定 ---------------- */
  function bindUI() {
    // 左侧栏
    $('#navToggle').addEventListener('click', () => setNav(!document.body.classList.contains('nav-hidden')));
    $$('.rail-btn[data-panel]').forEach(b => b.addEventListener('click', () => { showView(b.dataset.panel); toast(b.dataset.panelName + ' 面板'); }));
    $('#railSettings').addEventListener('click', openSettings);
    $('#devSearch').addEventListener('input', e => {
      const q = e.target.value.trim().toLowerCase();
      $$('#devList .dev').forEach(d => { d.style.display = (d.dataset.name + d.dataset.port + d.dataset.tag).toLowerCase().includes(q) ? '' : 'none'; });
    });
    $('#addDev').title = '新建设备';
    $('#addDev').addEventListener('click', newDevice);
    $('#addBtn').addEventListener('click', startNewSession);
    const secLabel = $$('.sec-label')[0];
    if (secLabel && secLabel.firstElementChild) secLabel.firstElementChild.textContent = '已保存会话';
    $('#refreshBtn').addEventListener('click', async () => {
      ports = await comet.listPorts();
      renderPorts();
      toast('端口已刷新 · 发现 ' + ports.length + ' 个');
    });
    const saveDev = $('#saveDevBtn');
    if (saveDev) saveDev.addEventListener('click', () => {
      runConnectionAction(saveDeviceOnly);
    });

    // 右侧栏 / 发送面板
    $('#inspBtn').addEventListener('click', () => setInsp(!$('.app').classList.contains('insp-hidden')));
    $('#panelBtn').addEventListener('click', () => setSend(!$('.app').classList.contains('send-hidden')));
    $$('#inspTabs button').forEach(b => b.addEventListener('click', () => {
      $$('#inspTabs button').forEach(x => x.classList.remove('on'));
      b.classList.add('on');
      $('#inspector').classList.toggle('themes-mode', b.dataset.view === 'themes');
    }));

    // 连接：顶部常驻按钮 / 状态栏 / 连接设置面板，三处等价入口
    $('#connectBtn').addEventListener('click', toggleConnect);
    const os = $('#openSettings');
    if (os) os.addEventListener('click', openSettings);
    $$('.tg').forEach(t => t.addEventListener('click', async () => {
      const on = !t.classList.contains('on');
      t.classList.toggle('on', on);
      try {
        if (ownsConnection()) renderModem(await comet.setSignals({ [t.dataset.tg]: on }, sessionId));
      } catch (err) {
        t.classList.toggle('on', !on);
        toast('设置信号失败：' + err.message);
      }
    }));

    // 顶部会话标签：保留原有交互，右键菜单额外提供分栏
    $('#tabs').addEventListener('click', async e => {
      if (connectionBusy) return;
      const x = e.target.closest('.x');
      if (x) {
        await closeTab(x.closest('.tab'));
        return;
      }
      const tab = e.target.closest('.tab');
      if (tab && tab.dataset.session !== sessionId) await activateSession(tab.dataset.session);
    });
    $('#tabs').addEventListener('contextmenu', e => {
      const tab = e.target.closest('.tab');
      if (!tab) return;
      e.preventDefault();
      const menu = $('#tabContextMenu');
      menu.hidden = false;
      const x = Math.min(e.clientX, window.innerWidth - menu.offsetWidth - 8);
      const y = Math.min(e.clientY, window.innerHeight - menu.offsetHeight - 8);
      menu.style.left = Math.max(8, x) + 'px';
      menu.style.top = Math.max(8, y) + 'px';
      menu.dataset.session = tab.dataset.session;
    });
    $('#tabContextMenu').addEventListener('click', e => {
      const action = e.target.closest('[data-split-direction]');
      const target = $('#tabContextMenu').dataset.session;
      $('#tabContextMenu').hidden = true;
      if (action && target) splitSession(target, action.dataset.splitDirection);
    });
    document.addEventListener('pointerdown', e => {
      if (!e.target.closest('#tabContextMenu')) $('#tabContextMenu').hidden = true;
    });
    $('#tabs').addEventListener('mouseover', e => {
      const tab = e.target.closest('.tab');
      if (tab && !e.target.closest('.x')) showTabTip(tab);
    });
    $('#tabs').addEventListener('mouseout', e => {
      const tab = e.target.closest('.tab');
      if (tab && !tab.contains(e.relatedTarget)) hideTabTip();
    });
    $('#tabAdd').addEventListener('click', startNewSession);

    // 分栏区域：点击聚焦分栏，标题栏 × 合并关闭分栏（不断开会话）
    const splitWorkspace = $('#splitWorkspace');
    splitWorkspace.addEventListener('click', async e => {
      if (connectionBusy) return;
      const paneEl = e.target.closest('.session-pane');
      if (!paneEl) return;
      const pane = paneById(paneEl.dataset.pane);
      if (!pane) return;
      if (e.target.closest('.pane-close')) {
        e.stopPropagation();
        closePane(pane.id);
        return;
      }
      if (e.target.closest('.pane-tools')) {
        e.stopPropagation();
        focusedPaneId = pane.id;
        refreshPaneMeta();
        const view = paneViews.get(pane.id);
        if (!view) return;
        const viewBtn = e.target.closest('[data-role="view"] button');
        if (viewBtn) {
          view.hexOn = viewBtn.dataset.view === 'hex';
          updatePaneHead(pane);
          if (view.hexOn && view.sessionId) paintHex(view.sessionId);
          return;
        }
        const filterBtn = e.target.closest('.pane-filter');
        if (filterBtn) {
          const key = filterBtn.dataset.filter;
          view.filters[key] = !view.filters[key];
          updatePaneHead(pane);
          applyFilters();
          return;
        }
        const act = e.target.closest('[data-act]')?.dataset.act;
        if (act === 'ts') {
          view.showTs = !view.showTs;
          updatePaneHead(pane);
          return;
        }
        if (act === 'scroll') {
          view.autoScroll = !view.autoScroll;
          updatePaneHead(pane);
          return;
        }
        if (act === 'settings') {
          openSettings();
          return;
        }
        if (!view.sessionId) {
          toast('此分栏没有会话');
          return;
        }
        if (act === 'sim') {
          if (!isSessionConnected(view.sessionId)) { toast('此会话未连接串口'); return; }
          const r = await comet.send({ sessionId: view.sessionId, text: 'AA 55 03 10 2C 01 7F 3C FA', hex: true, crlf: false, echo: false });
          toast(r.ok ? '已发送 F200 测试帧 · ' + r.bytes + ' B' : '发送失败：' + r.error);
          return;
        }
        if (act === 'copy') {
          const text = Array.from(view.log.querySelectorAll('.ln')).map(line => line.innerText.replace(/\s+/g, ' ')).join('\n');
          await comet.copyText(text);
          toast('日志已复制');
          return;
        }
        if (act === 'export') {
          return exportSessionLog(view.sessionId);
        }
        if (act === 'clear') {
          await comet.clearSession(view.sessionId);
          view.log.querySelectorAll('.ln').forEach(line => line.remove());
          renderHex([], view.sessionId);
          toast('日志已清空');
          return;
        }
        return;
      }
      focusedPaneId = pane.id;
      if (pane.sessionId && pane.sessionId !== sessionId) await activateSession(pane.sessionId);
      else refreshPaneMeta();
    });

    // 视图 / 过滤 / 选项
    $$('#viewSeg button').forEach(b => b.addEventListener('click', () => {
      $$('#viewSeg button').forEach(x => x.classList.remove('on'));
      b.classList.add('on');
      hexView = b.dataset.view === 'hex';
      for (const view of paneViews.values()) view.hexOn = hexView;
      refreshPaneMeta();
      if (hexView) for (const view of paneViews.values()) if (view.sessionId) paintHex(view.sessionId);
      toast(hexView ? 'HEX 视图' : '文本视图');
    }));
    $$('.chip[data-filter]').forEach(c => c.addEventListener('click', () => {
      c.classList.toggle('on');
      const key = c.dataset.filter;
      filters[key] = c.classList.contains('on');
      for (const view of paneViews.values()) view.filters[key] = filters[key];
      applyFilters();
      persist({ filters: { ...filters } });
    }));
    $('#tsChip').addEventListener('click', () => {
      showTs = !showTs;
      for (const view of paneViews.values()) view.showTs = showTs;
      refreshPaneMeta();
      persist({ showTs });
    });
    $('#scrollChip').addEventListener('click', e => {
      autoScroll = !autoScroll;
      for (const view of paneViews.values()) view.autoScroll = autoScroll;
      refreshPaneMeta();
      e.currentTarget.classList.toggle('on', autoScroll);
      persist({ autoScroll });
      toast(autoScroll ? '自动滚动：开' : '自动滚动：关');
    });
    $$('.sendbar .opt').forEach(o => o.addEventListener('click', () => {
      const key = o.dataset.opt;
      if (key === 'timer') return togglePaneTimer(paneViews.get(focusedPaneId), $('#sendInput'));
      o.classList.toggle('on');
      opts[key] = o.classList.contains('on');
      for (const view of paneViews.values()) {
        view.sendOpts[key] = opts[key];
        syncSendOptions(view);
      }
      persist({ sendOpts: { ...opts } });
    }));

    // 发送 / 日志工具
    $('#sendBtn').addEventListener('click', send);
    $('#sendInput').addEventListener('keydown', e => handleSendKey(e, $('#sendInput'), send));
    $('#sendInput').addEventListener('input', () => growSendBox($('#sendInput')));
    $('#simBtn').addEventListener('click', async () => {
      if (!ownsConnection()) { toast('此会话未连接串口'); return; }
      // 合法的 F200 状态帧：AA 55 | 03 | 10 | 2C 01 7F 3C | CRC(FA)
      const r = await comet.send({ sessionId, text: 'AA 55 03 10 2C 01 7F 3C FA', hex: true, crlf: false, echo: false });
      toast(r.ok ? '已发送 F200 测试帧 · ' + r.bytes + ' B' : '发送失败：' + r.error);
    });
    $('#clearBtn').addEventListener('click', async () => {
      if (!sessionId) return;
      await comet.clearSession(sessionId);
      panesShowing(sessionId).forEach(pane => pane.log.querySelectorAll('.ln').forEach(line => line.remove()));
      renderHex([], sessionId);
      applyFilters();
      toast('日志已清空');
    });
    $('#copyBtn').addEventListener('click', async () => {
      const pane = paneViews.get(focusedPane()?.id);
      const text = pane ? Array.from(pane.log.querySelectorAll('.ln')).map(line => line.innerText.replace(/\s+/g, ' ')).join('\n') : '';
      await comet.copyText(text);
      toast('日志已复制');
    });
    $('#exportBtn').addEventListener('click', () => exportSessionLog(focusedPane()?.sessionId));

    // 主题 / 字体
    $('#fontSel').addEventListener('change', e => applyFont(e.target.value, curSize, true));
    $('#sizeMinus').addEventListener('click', () => applyFont(curFont, curSize - 1, true));
    $('#sizePlus').addEventListener('click', () => applyFont(curFont, curSize + 1, true));
    $('#fontFold').addEventListener('click', () => setFontFold(!$('#fontSec').classList.contains('collapsed'), true));
    $('#themeBtn').addEventListener('click', () => {
      const isLight = document.body.dataset.tone === 'light';
      applyTheme(isLight ? 'comet-dark' : 'comet-light', true);
      toast(isLight ? '已切换到深色' : '已切换到浅色');
    });

    // 命令面板
    $('#palBtn').addEventListener('click', openPalette);
    $('#overlay').addEventListener('click', e => { if (e.target === $('#overlay')) closePalette(); });
    $('#palInput').addEventListener('input', e => renderPalette(e.target.value));
    $('#palInput').addEventListener('keydown', e => {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        if (!palFiltered.length) return;
        palSel = (palSel + (e.key === 'ArrowDown' ? 1 : -1) + palFiltered.length) % palFiltered.length;
        $$('#palList .pal-item').forEach((b, i) => b.classList.toggle('sel', i === palSel));
        $$('#palList .pal-item')[palSel]?.scrollIntoView({ block: 'nearest' });
      } else if (e.key === 'Enter') { e.preventDefault(); if (palFiltered[palSel]) { palFiltered[palSel].act(); closePalette(); } }
      else if (e.key === 'Escape') closePalette();
    });

    // 快捷键
    document.addEventListener('keydown', e => {
      const k = e.key.toLowerCase();
      if ((e.ctrlKey || e.metaKey) && (k === 'k' || k === 'j')) { e.preventDefault(); openPalette(); }
      if ((e.ctrlKey || e.metaKey) && k === 'd') { e.preventDefault(); toggleConnect(); }
      if ((e.ctrlKey || e.metaKey) && k === 'l') { e.preventDefault(); $('#clearBtn').click(); }
      if (e.key === 'Escape') closePalette();
    });

    // 窗口控制
    const winBtns = $$('.win-ctl button');
    if (winBtns[0]) winBtns[0].addEventListener('click', () => comet.win.minimize());
    if (winBtns[1]) winBtns[1].addEventListener('click', () => comet.win.maximize());
    if (winBtns[2]) winBtns[2].addEventListener('click', () => comet.win.close());

    // 时钟
    setInterval(() => { const d = new Date(); $('#clock').textContent = pad(d.getHours()) + ':' + pad(d.getMinutes()) + ':' + pad(d.getSeconds()); }, 1000);
  }

  /* ---------------- 事件订阅 ---------------- */
  function subscribe() {
    comet.on('serial:line', payload => {
      const list = Array.isArray(payload) ? payload : [payload];
      for (let i = 0; i < list.length; i++) {
        const line = list[i];
        addLine(line.sessionId, line.dir, line.text, line.ts, line.id);
      }
    });
    comet.on('serial:stats', s => {
      if (s.sessionId !== sessionId) return;
      renderStats(s);
      lastStats = { ...lastStats, ...s };
    });
    comet.on('serial:frame', renderFrame);
    comet.on('serial:modem', m => { if (m.sessionId === sessionId) renderModem(m); });
    comet.on('serial:data', d => {
      if (panesShowing(d.sessionId).length) renderHex(d.rows, d.sessionId);
    });
    comet.on('serial:status', s => applyStatus(s));
    comet.on('serial:ports', list => { ports = list; renderPorts(); });
    comet.on('serial:error', msg => toast('串口错误：' + msg));
  }

  /* ---------------- 启动 ---------------- */
  async function boot() {
    settings = await comet.getSettings();
    filters = { ...filters, ...(settings.filters || {}) };
    for (const key of Object.keys(opts)) opts[key] = settings.sendOpts?.[key] ?? opts[key];
    autoScroll = settings.autoScroll;
    showTs = settings.showTs;
    devices = settings.devices || [];
    quickCmds = settings.quickCommands || [];

    // 从配置还原 UI 状态
    applyTheme(settings.theme, false);
    applyFont(settings.font, settings.fontSize, false);
    setFontFold(settings.fontCollapsed, false);
    setNav(settings.navHidden, true);
    setInsp(settings.inspHidden, true);
    setSend(settings.sendHidden, true);
    syncTimestamps();
    $('#scrollChip').classList.toggle('on', autoScroll);
    $$('.chip[data-filter]').forEach(c => c.classList.toggle('on', !!filters[c.dataset.filter]));
    $$('.sendbar .opt').forEach(o => o.classList.toggle('on', !!opts[o.dataset.opt]));
    const baudSel = $$('.settings-body .sel select')[1];
    if (baudSel) baudSel.value = String(settings.serial.baudRate);
    setSelect($('#fReceiveEncoding'), settings.serial.receiveEncoding ?? 'auto');

    // 清掉原型里的静态演示数据，界面从真实后端的干净状态开始
    renderLayout();
    $('#mRx').innerHTML = '0<small>B</small>';
    $('#mTx').innerHTML = '0<small>B</small>';
    $('#sbRx').textContent = '0';
    $('#sbTx').textContent = '0';
    $('#mTime').textContent = '00:00';
    const metricVals = $$('.metrics .v');
    if (metricVals[2]) metricVals[2].innerHTML = '0.0<small>KB/s</small>';
    if ($('.fc-hex')) $('.fc-hex').textContent = '等待数据帧…';
    if ($('.fc-name')) $('.fc-name').textContent = 'F200 · 等待帧';
    if ($('.fc-foot')) $('.fc-foot').textContent = '—';
    if ($('.fc-ok')) { $('.fc-ok').textContent = '—'; $('.fc-ok').style.color = 'var(--t3)'; }

    renderThemes();
    renderDevices();
    renderQuick();
    bindUI();
    subscribe();

    ports = await comet.listPorts();
    // 不再用枚举到的端口自动生成「设备」：设备栏 = 用户真实连过的会话，由 bindDeviceToTab 写入
    renderPorts();
    if (settings.serial && ports.some(p => p.path === settings.serial.path)) {
      const sels = $$('.settings-body .sel select');
      setSelect($('#fBaud'), settings.serial.baudRate);
      const sp = settings.serial.parity;
      setSelect(sels[4], sp === 'even' ? 'Even' : sp === 'odd' ? 'Odd' : 'None');
      const saved = devices.find(d => d.port === settings.serial.path);
      if (saved) { $('#iChip').textContent = saved.chip; $('#sbPort').textContent = saved.port + ' · ' + saved.baudRate + ' 8N1'; }
    }

    // 启动 = 零会话：不造默认标签、不自动连接。主窗口只显示连接设置，已保存的会话留在左侧设备栏。
    sessionId = null;
    enterEmpty();

    applyStatus(await comet.getStatus());
    window.__cometBootDone = true;
  }

  // 无窗口冒烟测试专用：仅 URL 带 smoke=1 时暴露，正式启动不挂调试接口
  if (new URLSearchParams(location.search).get('smoke') === '1') {
    window.__cometTest = {
      addTab,
      splitSession,
      closePane,
      closeTab,
      panes: () => paneList().map(pane => ({ id: pane.id, sessionId: pane.sessionId })),
      sessions: () => [...sessionOrder]
    };
  }

  boot().catch(err => {
    window.__cometBootError = err.message;
    toast('初始化失败：' + err.message);
    console.error('[comet] boot error', err);
  });
})();
