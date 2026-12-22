'use strict';
const zh = window.PeerCarryLocale.isChinese;
const T = zh ? {
  tabNotes: '笔记', tabTodo: '待办', tabDeviceClipboard: '设备剪贴板',
  tabTimeline: '工作台', tabSettings: '设置',
  placeholder: '搜索内容、文件名、设备名…', count: n => `${n} 条`,
  empty: '还没有内容。发送或获取一次，就会出现在这里。', pulled: ok => ok ? '已取回到剪贴板' : '取回失败',
  pinned: '已收藏', unpinned: '已取消收藏',
  today: '今天', yesterday: '昨天',
  hint: '<kbd>↑</kbd><kbd>↓</kbd> 选择 · <kbd>Enter</kbd> 复制 · <kbd>Ctrl</kbd>+<kbd>P</kbd> 收藏 · <kbd>Esc</kbd> 清空搜索',
  // settings
  settings: '设置', restartNote: '重启生效', liveNote: '立即生效', apps: '可远程启动的软件',
  appAdd: '+ 添加软件', appName: '名称', appPath: '可执行文件路径', appArgs: '参数(逗号分隔)',
  save: '保存', saveRestart: '保存并重启服务',
  saved: '已保存到 config.toml', restarting: '服务重启中…', restarted: '服务已重启，配置已生效',
  del: '删除', appNamePh: '例如 chrome', appArgsPh: '可选',
  cfgFetchFail: '读取配置失败: ',
} : {
  tabNotes: 'Notes', tabTodo: 'To-dos', tabDeviceClipboard: 'Device clipboard',
  tabTimeline: 'Workspace', tabSettings: 'Settings',
  placeholder: 'Search text, file names, devices…', count: n => `${n} entries`,
  empty: 'No content yet. Send or fetch something to get started.', pulled: ok => ok ? 'pulled to clipboard' : 'pull failed',
  pinned: 'pinned', unpinned: 'unpinned',
  today: 'Today', yesterday: 'Yesterday',
  hint: '<kbd>↑</kbd><kbd>↓</kbd> select · <kbd>Enter</kbd> copy · <kbd>Ctrl</kbd>+<kbd>P</kbd> pin · <kbd>Esc</kbd> clear search',
  settings: 'Settings', restartNote: 'restart to apply', liveNote: 'applies now', apps: 'Apps launchable by peers',
  appAdd: '+ Add app', appName: 'Name', appPath: 'Executable path', appArgs: 'Args (comma separated)',
  save: 'Save', saveRestart: 'Save & restart service',
  saved: 'saved to config.toml', restarting: 'restarting the service…', restarted: 'service restarted, config is live',
  del: 'del', appNamePh: 'e.g. chrome', appArgsPh: 'optional',
  cfgFetchFail: 'failed to load config: ',
};
const icon = name => `<svg class="ui-icon" aria-hidden="true"><use href="#i-${name}"/></svg>`;
const $ = id => document.getElementById(id);
const q = $('q'), list = $('timeline'), count = $('count'), toast = $('toast');
const notebookApp = window.PeerCarryNotebook?.mount($('notebook-view'), {
  isChinese: zh, locale: window.PeerCarryLocale.locale,
  onOpenSettings: () => openSettings({ focusAuth: true }),
});
$('nav-primary').setAttribute('aria-label', zh ? '主要功能' : 'Main');
$('nav-more').setAttribute('aria-label', zh ? '其他功能' : 'More');
$('nav-toggle').textContent = zh ? '更多' : 'More';
$('nav-toggle').setAttribute('aria-label', zh ? '其他功能' : 'More features');
let moreNavigationOpen = false;
function setMoreNavigation(open) {
  moreNavigationOpen = open;
  $('nav-toggle').setAttribute('aria-expanded', String(open));
  $('nav-more').classList.toggle('nav-open', open);
}
$('nav-toggle').onclick = () => setMoreNavigation(!moreNavigationOpen);
document.addEventListener('click', event => {
  if (moreNavigationOpen && !$('nav-more').contains(event.target) && !$('nav-toggle').contains(event.target)) setMoreNavigation(false);
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && moreNavigationOpen) {
    setMoreNavigation(false);
    $('nav-toggle').focus();
  }
});
$('remote-peer').setAttribute('aria-label', zh ? '目标电脑' : 'Target computer');
$('mobile-qr').alt = zh ? 'PeerCarry 手机配对二维码' : 'PeerCarry pairing QR code';
$('mobile-relay').setAttribute('aria-label', zh ? '中继地址' : 'Relay address');

/* ------------------------------------------------------------ tabs */
let activeTab = null, tabNavigationRevision = 0, settingsReturnTab = null;
const isNotebookTab = which => ['notes', 'todo'].includes(which);
function showTab(which) {
  if (which === 'timeline') which = 'device-clipboard';
  const revision = ++tabNavigationRevision;
  if (activeTab === 'settings' && which !== 'settings') {
    if (configSaving) {
      status(zh ? '设置正在保存，请等待请求完成后再离开。' : 'Settings are being saved. Wait for the request to finish before leaving.', '');
      $('cfg-status').scrollIntoView?.({ block: 'nearest' });
      return Promise.resolve(false);
    }
    if (hasSettingsDraft()) {
      settingsPendingTab = which;
      $('cfg-leave').hidden = false;
      $('cfg-leave').scrollIntoView?.({ block: 'nearest' });
      $('cfg-stay').focus?.();
      return Promise.resolve(false);
    }
    clearSettingsLeavePrompt();
    stopRestartRecovery();
    clearSettingsForm();
    ++configLoadSequence;
    configReady = false;
    configBusy = false;
  }
  if (notebookApp && isNotebookTab(activeTab) && !isNotebookTab(which)) {
    return (async () => {
      let canLeave = false;
      try { canLeave = await notebookApp.whenIdle(); } catch (_) {}
      if (!canLeave || revision !== tabNavigationRevision) return false;
      activeTab = which;
      renderTab(which);
      return true;
    })();
  }
  activeTab = which;
  renderTab(which);
  return Promise.resolve(true);
}
function renderTab(which) {
  setMoreNavigation(false);
  $('app-content').scrollTop = 0;
  window.scrollTo({ top: 0, behavior: 'instant' });
  const notebookSection = ({ notes: 'notes', todo: 'todo' })[which];
  const notebook = Boolean(notebookSection);
  const tl = which === 'timeline' || which === 'device-clipboard';
  const ai = which === 'ai';
  const headings = {
    notes: [zh ? '笔记' : 'Notes', zh ? '随手记录，跨电脑接着处理。' : 'Capture a thought and continue on another computer.'],
    todo: [zh ? '待办' : 'To-dos', zh ? '清晰记录下一步要做的事。' : 'Keep your next steps in one simple list.'],
    'device-clipboard': [zh ? '设备剪贴板' : 'Device clipboard', zh ? '选择设备，手动发送或获取。' : 'Choose a device. Send or fetch when you need it.'],
    timeline: [zh ? '在电脑之间，顺手传递' : 'A little closer. Across computers.', zh ? '选一台电脑，发送你需要的内容。' : 'Choose a computer. Send what you need.'],
    transfers: [zh ? '传输记录' : 'Your transfers', zh ? '发送与下载，都在这里。' : 'Sends and downloads, in one place.'],
    ai: [zh ? 'AI 提醒' : 'AI alerts', zh ? '让任务进展，跟着你走。' : 'Keep up with your tasks wherever you work.'],
    mobile: [zh ? '连接手机' : 'Connect your phone', zh ? '扫码连接，继续传递。' : 'Scan to connect and keep things moving.'],
    settings: [zh ? '设置' : 'Settings', zh ? '按照你的习惯，让电脑协同工作。' : 'Make your computers work your way.'],
  };
  const heading = headings[which] || headings.timeline;
  document.title = 'PeerCarry · ' + heading[0];
  $('page-title').textContent = heading[0]; $('page-subtitle').textContent = heading[1];
  $('history-header').hidden = !tl;
  document.querySelectorAll('.tab').forEach(button => { button.removeAttribute('aria-current'); button.classList.remove('active'); });
  $('tab-' + which)?.setAttribute('aria-current', 'page');
  $('tab-' + which)?.classList.add('active');
  $('notebook-view').hidden = !notebook;
  $('notebook-view').setAttribute('aria-label', heading[0]);
  $('notebook-view').setAttribute('aria-hidden', notebook ? 'false' : 'true');
  notebookApp?.setVisible?.(notebook && notebookSection !== 'clipboard');
  if (notebookSection) notebookApp?.setSection(notebookSection);
  $('transfers').hidden = which !== 'transfers';
  window.PeerCarryTransfers?.setVisible(which === 'transfers');
  $('timeline').hidden = !tl;
  $('file-share').hidden = !tl;
  $('remote-capture').hidden = !tl;
  $('ai-tasks').hidden = !ai;
  $('settings').hidden = which !== 'settings';
  $('mobile-connect').hidden = which !== 'mobile';
  q.style.display = tl ? '' : 'none';
  count.style.display = tl ? '' : 'none';
  $('hint').innerHTML = tl ? T.hint : '';
  if (tl) { loadPeers(); refresh(); }
  if (ai) { loadAiOverview(); scanAiTools(); }
  if (which === 'mobile') loadMobileStatus();
}
async function openSettings({ focusAuth = false } = {}) {
  const previous = activeTab;
  if (!await showTab('settings')) return false;
  if (activeTab !== 'settings') return false;
  if (focusAuth && isNotebookTab(previous)) settingsReturnTab = previous;
  else if (previous !== 'settings') settingsReturnTab = null;
  $('cfg-return').hidden = !settingsReturnTab;
  $('cfg-sync-help').hidden = !focusAuth;
  $('cfg-return').textContent = settingsReturnTab === 'todo'
    ? (zh ? '返回待办' : 'Return to to-dos')
    : settingsReturnTab === 'device-clipboard'
      ? (zh ? '返回设备剪贴板' : 'Return to device clipboard')
      : (zh ? '返回笔记' : 'Return to notes');
  const loaded = previous === 'settings' ? configReady : await loadConfig();
  if (loaded && focusAuth && activeTab === 'settings') {
    const field = $('cfgform').querySelector('[data-secret-op="network.auth_token"]');
    field?.scrollIntoView?.({ block: 'center' });
    field?.focus?.();
  }
  return true;
}
$('cfg-return').onclick = () => settingsReturnTab && showTab(settingsReturnTab);
$('cfg-sync-help').textContent = zh
  ? '笔记同步需要在两台电脑分别配置相同且至少 32 字节的访问令牌，重启后在两端分别选择对方。'
  : 'For notebook sync, configure the same access token of at least 32 bytes on both computers, restart, and select each other on both sides.';
const navLabel = (id, text, symbol) => { $(id).innerHTML = icon(symbol) + '<span>' + text + '</span>'; };
navLabel('tab-timeline', T.tabTimeline, 'home');
navLabel('tab-notes', T.tabNotes, 'text');
navLabel('tab-todo', T.tabTodo, 'checklist');
navLabel('tab-device-clipboard', T.tabDeviceClipboard, 'laptop');
navLabel('tab-settings', T.tabSettings, 'settings');
$('tab-notes').onclick = () => showTab('notes');
$('tab-todo').onclick = () => showTab('todo');
$('tab-device-clipboard').onclick = () => showTab('device-clipboard');
$('tab-timeline').onclick = () => showTab('timeline');
$('tab-settings').onclick = () => openSettings();
navLabel('tab-ai', zh ? 'AI 提醒' : 'AI alerts', 'bell');
$('ai-title').textContent = zh ? 'AI 任务提醒' : 'AI task alerts';
$('ai-refresh').textContent = zh ? '刷新' : 'Refresh';
$('ai-receiver-text').textContent = zh ? '在本机接收 AI 提醒' : 'Receive AI alerts on this device';
$('ai-take-receiver').textContent = zh ? '将提醒切换到这台电脑' : 'Move alerts to this computer';
navLabel('tab-transfers', zh ? '传输记录' : 'Transfers', 'history');
$('tab-transfers').onclick = () => showTab('transfers');
$('open-quick').innerHTML = icon('zap') + (zh ? '快捷面板' : 'Quick panel');
$('sidebar-note').textContent = zh ? '在不同的电脑上，延续手边的事。' : 'Your work. Across computers.';
$('history-title').textContent = zh ? '最近内容' : 'Recent content';
$('open-quick').onclick = () => {
  if (window.ipc?.postMessage) window.ipc.postMessage(JSON.stringify({ type: 'quick-panel' }));
  else window.open('/quick', 'peercarry-quick', 'width=640,height=620');
};
$('ai-tools-title').textContent = zh ? 'AI 工具接入' : 'AI tool connections';

function show(msg, cls) {
  toast.textContent = msg;
  toast.className = 'show ' + (cls || '');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (toast.className = ''), 2200);
}

/* ------------------------------------------------------------ timeline */
let entries = [], sel = 0, seq = 0, toastTimer, copyBusy = false, historyScope = 'all';
$('history-filters').setAttribute('aria-label', zh ? '内容来源' : 'Content source');
$('history-all').textContent = zh ? '全部' : 'All';
$('history-device').textContent = zh ? '所选设备' : 'Selected device';
$('history-all').onclick = () => { historyScope = 'all'; sel = 0; render(); };
$('history-device').onclick = () => { if (currentPeer()) { historyScope = 'device'; sel = 0; render(); } };
function visibleIndexes() {
  const target = $('remote-peer').value;
  return entries.map((entry, index) => index).filter(index => historyScope !== 'device' || (target && entries[index].origin?.node_id === target));
}

function human(n) {
  if (n < 1024) return n + 'B';
  for (const unit of ['K', 'M', 'G']) { n /= 1024; if (n < 1024) return n.toFixed(n < 10 ? 1 : 0) + unit; }
  return n.toFixed(0) + 'T';
}
function hhmm(iso) {
  const d = new Date(iso);
  return String(d.getHours()).padStart(2, '0') + ':' + String(d.getMinutes()).padStart(2, '0');
}
function dayLabel(iso) {
  const d = new Date(iso), now = new Date();
  const day = s => new Date(s.getFullYear(), s.getMonth(), s.getDate()).getTime();
  const diff = Math.round((day(now) - day(d)) / 86400000);
  if (diff === 0) return T.today;
  if (diff === 1) return T.yesterday;
  return d.toLocaleDateString(window.PeerCarryLocale.locale, { year: 'numeric', month: 'short', day: 'numeric', weekday: 'short' });
}

async function refresh() {
  const ticket = ++seq, query = q.value.trim();
  const url = '/v1/timeline?limit=200&max=1000' + (query ? '&q=' + encodeURIComponent(query) : '');
  try {
    const resp = await fetch(url);
    if (resp.status === 401) { show(zh ? '无法访问记录，请从本机托盘打开。' : 'Cannot access history. Open the app from your local tray.', 'err'); return false; }
    if (!resp.ok) throw new Error(resp.status);
    const data = await resp.json();
    if (ticket !== seq) return null;         // a newer query already rendered
    entries = data;
    sel = 0;
    render();
    return true;
  } catch (e) { show((zh ? '读取最近内容失败：' : 'Could not load recent content: ') + e, 'err'); return false; }
}

function render() {
  const target = $('remote-peer').value;
  $('history-device').disabled = !target;
  $('history-device').textContent = currentPeer() ? peerLabel(currentPeer()) : (zh ? '所选设备' : 'Selected device');
  $('history-all').setAttribute('aria-pressed', String(historyScope === 'all'));
  $('history-device').setAttribute('aria-pressed', String(historyScope === 'device'));
  const indexes = visibleIndexes();
  if (!indexes.includes(sel)) sel = indexes[0] ?? 0;
  count.textContent = T.count(indexes.length);
  if (!indexes.length) { list.innerHTML = `<div class="empty">${historyScope === 'device' ? (zh ? '该设备还没有记录。点击获取后，内容会出现在这里。' : 'No history from this device. Fetch its clipboard to add an entry.') : T.empty}</div>`; return; }
  let html = '', lastDay = '';
  for (const index of indexes) {
    const e = entries[index];
    const day = dayLabel(e.created_at);
    if (day !== lastDay) { html += `<div class="day">${day}</div>`; lastDay = day; }
    const kind = ['text', 'image', 'files'].includes(e.kind) ? e.kind : 'text';
    html += `<div class="item${index === sel ? ' sel' : ''}" data-i="${index}">`
      + `<span class="entry-icon ${kind}">${icon(kind)}</span>`
      + `<div class="entry-copy"><span class="preview">${escapeHtml(e.preview)}</span><span class="entry-meta"><span class="host">${escapeHtml(e.origin?.host || '')}</span><span>${hhmm(e.created_at)}</span><span>${human(e.size)}</span></span></div>`
      + `<div class="entry-actions"><button class="item-action" data-copy="${index}">${zh ? '复制' : 'Copy'}</button>`
      + `<button class="item-action send-action" data-send="${index}">${zh ? '发送' : 'Send'}</button>`
      + (e.kind === 'files' ? `<button class="item-action" data-download="${index}">${zh ? '下载' : 'Download'}</button>` : '')
      + `<button class="pin${e.pinned ? ' on' : ''}" data-pin="${index}" aria-label="${zh ? (e.pinned ? '取消收藏' : '收藏') : (e.pinned ? 'Unpin' : 'Pin')}" aria-pressed="${!!e.pinned}">${e.pinned ? '★' : '☆'}</button></div></div>`;
  }
  list.innerHTML = html;
}

function escapeHtml(s) {
  return String(s ?? '').replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
}

async function apply(i) {
  const e = entries[i];
  if (!e || copyBusy) return;
  copyBusy = true;
  try {
    const resp = await fetch('/v1/actions/apply', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ id: e.id }),
    });
    if (!resp.ok) throw new Error('copy failed');
    const result = await resp.json();
    if (!result.ok) throw new Error('copy failed');
    show(zh ? '已复制到剪贴板' : 'Copied to clipboard', 'ok');
  } catch (_) { show(zh ? '复制失败，请重试。' : 'Could not copy. Try again.', 'err'); }
  finally { copyBusy = false; window.PeerCarryLocale?.retry?.(); }
}

async function togglePin(i) {
  const e = entries[i];
  if (!e) return;
  try {
    const resp = await fetch('/v1/actions/pin', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ id: e.id, pinned: !e.pinned }),
    });
    if (!resp.ok) throw new Error(resp.status);
    show(e.pinned ? T.unpinned : T.pinned, 'ok');
    refresh();
  } catch (err) { show((zh ? '更新收藏失败：' : 'Could not update favorite: ') + err, 'err'); }
}

list.addEventListener('click', ev => {
  const sendBtn = ev.target.closest('[data-send]');
  if (sendBtn) { sendEntry(entries[+sendBtn.dataset.send]); return; }
  const copyBtn = ev.target.closest('[data-copy]');
  if (copyBtn) { if (copyBusy) return; copyBtn.disabled = true; apply(+copyBtn.dataset.copy).finally(() => { copyBtn.disabled = false; }); return; }
  const downloadBtn = ev.target.closest('[data-download]');
  if (downloadBtn) { window.PeerCarryTransfers?.download(entries[+downloadBtn.dataset.download]); return; }
  const pinBtn = ev.target.closest('[data-pin]');
  if (pinBtn) { togglePin(+pinBtn.dataset.pin); return; }
  const row = ev.target.closest('.item');
  if (row) { sel = +row.dataset.i; render(); }
});

function moveSelection(delta) {
  const indexes = visibleIndexes();
  if (!indexes.length) return;
  sel = indexes[Math.min(indexes.length - 1, Math.max(0, indexes.indexOf(sel) + delta))];
  render();
  list.querySelector('.sel')?.scrollIntoView({ block: 'nearest' });
}

document.addEventListener('keydown', ev => {
  if (!$('timeline').hidden && !ev.target.closest('button, input, select, textarea, [contenteditable="true"]') && !ev.isComposing) {
    if (ev.key === 'ArrowDown') { ev.preventDefault(); moveSelection(1); }
    else if (ev.key === 'ArrowUp') { ev.preventDefault(); moveSelection(-1); }
    else if (ev.key === 'Enter' && !ev.ctrlKey && !ev.metaKey) { ev.preventDefault(); apply(sel); }
    else if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'p') { ev.preventDefault(); togglePin(sel); }
    else if (ev.key === 'Escape') { q.value = ''; refresh(); q.focus(); }
  }
});

let debounce;
q.addEventListener('input', () => { clearTimeout(debounce); debounce = setTimeout(refresh, 220); });
q.addEventListener('keydown', ev => {
  if (ev.isComposing) return;
  if (ev.key === 'Enter') { ev.preventDefault(); clearTimeout(debounce); refresh(); }
  if (ev.key === 'Escape') { q.value = ''; clearTimeout(debounce); refresh(); }
});

