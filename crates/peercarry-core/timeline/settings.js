/* ------------------------------------------------------------ settings */
// Every configurable knob; `restart` fields are read once at startup, only
// the download folder applies to the running service.
const FIELDS = [
  { sec: zh ? '语言' : 'Language' },
  { path: 'ui.language', type: 'language', live: 1, label: zh ? '界面语言' : 'Display language', help: zh ? '保存后切换。跟随系统时，中文系统显示中文，其他或未识别的语言使用 English。' : 'Switches after saving. Follow system uses Chinese for Chinese systems and English for other or unavailable languages.' },
  { sec: zh ? 'AI 跨设备提醒' : 'AI peer notifications' },
  { path: 'ai_token', type: 'password', restart: 1, label: zh ? 'AI 共享令牌' : 'AI shared token' },
  { sec: zh ? '软件更新（保存后生效）' : 'Software updates (applies after saving)' },
  { path: 'updates.auto_check', type: 'bool', label: zh ? '自动检查更新（仅提醒，不自动安装）' : 'Automatically check for updates (notify only)' },
  { path: 'updates.check_interval_hours', type: 'number', min: 1, max: 168, label: zh ? '检查间隔（小时，1–168）' : 'Check interval (hours, 1–168)' },
  { path: 'updates.source', type: 'text', label: zh ? '下载源：domestic / github / custom' : 'Source: domestic / github / custom' },
  { path: 'updates.domestic_url', type: 'text', label: zh ? '国内源版本清单 HTTPS 地址' : 'Domestic manifest HTTPS URL' },
  { path: 'updates.github_url', type: 'text', label: zh ? 'GitHub 版本清单 HTTPS 地址' : 'GitHub manifest HTTPS URL' },
  { path: 'updates.custom_url', type: 'text', label: zh ? '自定义版本清单 HTTPS 地址' : 'Custom manifest HTTPS URL' },
  { path: 'updates.public_key', type: 'text', label: zh ? '可信发布公钥（64 位十六进制）' : 'Trusted release public key (64 hex characters)' },
  { sec: zh ? '节点' : 'Node' },
  { path: 'node.name', type: 'text', restart: 1, label: zh ? '显示名' : 'Display name', ph: zh ? '留空用主机名' : 'empty = hostname' },
  { path: 'node.discoverable', type: 'bool', restart: 1, label: zh ? '可被发现' : 'Discoverable' },
  { path: 'node.allow_remote_apply', type: 'bool', restart: 1, label: zh ? '允许对端改写本机剪贴板' : 'Allow peers to write clipboard' },
  { path: 'node.allow_remote_capture', type: 'bool', restart: 1, label: zh ? '允许对端获取本机剪贴板' : 'Allow peers to fetch clipboard' },
  { path: 'node.allow_remote_launch', type: 'bool', restart: 1, label: zh ? '允许对端启动本机软件' : 'Allow peers to launch apps' },
  { sec: zh ? '网络' : 'Network' },
  { path: 'network.port', type: 'number', restart: 1, label: 'Port' },
  { path: 'network.bind', type: 'text', restart: 1, label: 'Bind', ph: zh ? '留空自动绑定 Tailscale IP' : 'empty = auto (Tailscale IP)' },
  { path: 'network.auth_token', type: 'password', restart: 1, label: zh ? '访问令牌' : 'Auth token' },
  { path: 'network.request_timeout_secs', type: 'number', restart: 1, label: zh ? '请求超时（秒）' : 'Request timeout (s)' },
  { path: 'network.connect_timeout_secs', type: 'number', restart: 1, label: zh ? '连接超时（秒）' : 'Connect timeout (s)' },
  { path: 'network.discovery_concurrency', type: 'number', restart: 1, label: zh ? '发现并发数' : 'Discovery concurrency' },
  { sec: zh ? '限制' : 'Limits' },
  { path: 'limits.inline_image_bytes', type: 'number', restart: 1, label: zh ? '图片内联上限（字节）' : 'Inline image limit (bytes)' },
  { path: 'limits.inline_text_bytes', type: 'number', restart: 1, label: zh ? '文本内联上限（字节）' : 'Inline text limit (bytes)' },
  { path: 'limits.max_transfer_bytes', type: 'number', restart: 1, label: zh ? '单次传输上限（字节）' : 'Max transfer (bytes)' },
  { sec: zh ? '存储' : 'Storage' },
  { path: 'storage.history_limit', type: 'number', restart: 1, label: zh ? '历史上限（每设备）' : 'History limit (per device)' },
  { path: 'storage.thumbnail_px', type: 'number', restart: 1, label: zh ? '缩略图边长（px）' : 'Thumbnail size (px)' },
  { path: 'storage.dedupe', type: 'bool', restart: 1, label: zh ? '捕获时去重' : 'Dedupe on capture' },
  { path: 'storage.download_dir', type: 'text', live: 1, label: zh ? '接收文件夹' : 'Download folder', ph: zh ? '留空 = 下载/peercarry' : 'empty = Downloads/peercarry' },
  { path: 'storage.data_dir', type: 'text', restart: 1, label: zh ? '数据目录' : 'Data directory', ph: zh ? '留空 = 默认位置' : 'empty = default location' },
];

let cfg = null, configOriginal = null, configRevision = '', configSecrets = {};
let configLoadSequence = 0, configReady = false, configBusy = false, appsDirty = false;
let configSaving = false, settingsPendingTab = null;
let configInstance = '', configDesktopUrl = null, configRecovery = null;
const OPTIONAL_SETTINGS = new Set(['node.name', 'network.bind', 'storage.download_dir', 'storage.data_dir']);
$('cfg-reload').textContent = zh ? '重新加载' : 'Reload';
$('cfg-leave-help').textContent = zh ? '有尚未保存的设置。继续编辑，或明确放弃更改后离开。' : 'You have unsaved settings. Continue editing, or discard the changes before leaving.';
$('cfg-stay').textContent = zh ? '继续编辑' : 'Continue editing';
$('cfg-discard').textContent = zh ? '放弃更改并离开' : 'Discard changes and leave';
$('cfg-leave').hidden = true;

function clearSettingsLeavePrompt() {
  settingsPendingTab = null;
  $('cfg-leave').hidden = true;
}
function clearSettingsForm() {
  $('cfgform').innerHTML = '';
  $('apps-rows').innerHTML = '';
  cfg = configOriginal = null;
  configRevision = '';
  configSecrets = {};
  configInstance = '';
  configDesktopUrl = null;
  appsDirty = false;
}
function hasSettingsDraft() {
  if (!cfg || !configOriginal) return false;
  for (const path of ['network.auth_token', 'ai_token']) {
    if (($('cfgform').querySelector(`[data-secret-op="${path}"]`)?.value || 'keep') !== 'keep' ||
        $('cfgform').querySelector(`[data-path="${path}"]`)?.value) return true;
  }
  try {
    const payload = collectConfig();
    return Object.keys(payload.changes).length > 0 || Object.keys(payload.secret_changes).length > 0;
  } catch (_) { return true; }
}
$('cfg-stay').onclick = clearSettingsLeavePrompt;
$('cfg-discard').onclick = async () => {
  if (configSaving || !settingsPendingTab) return Promise.resolve(false);
  const destination = settingsPendingTab;
  clearSettingsForm();
  clearSettingsLeavePrompt();
  const left = await showTab(destination);
  if (left) window.PeerCarryLocale?.retry?.();
  return left;
};

function setConfigBusy(busy) {
  configBusy = busy;
  $('cfg-save').disabled = $('cfg-save-restart').disabled = busy || !configReady;
  $('app-add').disabled = busy || !configReady;
  $('cfg-reload').disabled = busy;
  $('cfgform').inert = $('apps-rows').inert = busy || !configReady;
  if (!busy) window.PeerCarryLocale?.retry?.();
}

function acceptSettingsEnvelope(data) {
  if (!data || data.schema !== 1 || typeof data.revision !== 'string' || !data.revision ||
      !data.values || typeof data.values !== 'object' || !Array.isArray(data.values.apps) ||
      !data.secrets || typeof data.secrets['network.auth_token'] !== 'boolean' ||
      typeof data.secrets.ai_token !== 'boolean') throw new Error('invalid envelope');
  const values = {};
  for (const field of FIELDS) {
    if (!field.path || field.type === 'password') continue;
    const value = data.values[field.path];
    if ((field.type === 'bool' && typeof value !== 'boolean') ||
        (field.type === 'language' && !['system', 'zh', 'en'].includes(value)) ||
        (field.type === 'number' && (!Number.isSafeInteger(value) || value < 0)) ||
        (field.type === 'text' && typeof value !== 'string' && !(OPTIONAL_SETTINGS.has(field.path) && value === null))) {
      throw new Error('invalid field');
    }
    values[field.path] = value;
  }
  const apps = data.values.apps.map(app => {
    if (!app || typeof app.name !== 'string' || typeof app.path !== 'string' ||
        !Array.isArray(app.args) || !app.args.every(arg => typeof arg === 'string')) throw new Error('invalid app');
    return { name: app.name, path: app.path, args: [...app.args] };
  });
  cfg = { values, apps };
  configOriginal = { values: { ...values }, apps: apps.map(app => ({ ...app, args: [...app.args] })) };
  configRevision = data.revision;
  configSecrets = { 'network.auth_token': data.secrets['network.auth_token'], ai_token: data.secrets.ai_token };
  configInstance = typeof data.instance_id === 'string' ? data.instance_id : '';
  configDesktopUrl = localReconnectUrl(data.desktop_url);
  appsDirty = false;
}

function localReconnectUrl(value) {
  if (typeof value !== 'string') return null;
  try {
    const url = new URL(value);
    const host = url.hostname;
    const octets = host.split('.');
    const loopback = host === 'localhost' || host === '[::1]' ||
      (octets.length === 4 && octets[0] === '127' && octets.every(n => /^\d+$/.test(n) && +n <= 255));
    return loopback && url.protocol === 'http:' && !url.username && !url.password &&
      url.pathname === '/' && !url.search && !url.hash ? url : null;
  } catch (_) { return null; }
}
function stopRestartRecovery() {
  if (!configRecovery) return;
  clearTimeout(configRecovery.timer);
  configRecovery.controller?.abort();
  configRecovery = null;
}
window.addEventListener?.('pagehide', stopRestartRecovery);
function showReconnectLink(url) {
  const link = $('cfg-reconnect');
  link.hidden = !url;
  if (!url) { link.removeAttribute('href'); return; }
  link.href = url.href;
  link.rel = 'noopener noreferrer';
  link.textContent = (zh ? '重新打开本机页面：' : 'Open the local page: ') + url.href;
}
function beginRestartRecovery(ticket, lost = false) {
  stopRestartRecovery();
  configReady = false;
  $('cfg-reload').hidden = false;
  showReconnectLink(configDesktopUrl);
  status(lost
    ? (zh ? '已保存，连接中断，重启结果尚未确认。正在检查连接…' : 'Saved; the connection was lost and restart is unconfirmed. Checking the connection…')
    : (zh ? '已请求重启，连接尚未确认。正在检查连接…' : 'Restart requested; reconnection is not yet confirmed. Checking the connection…'), '');
  const pageUrl = localReconnectUrl(window.location?.origin + '/');
  // Loopback aliases can name the same listener. Always probe the current
  // origin, and only while the planned port remains the same.
  if (!configInstance || !configDesktopUrl || !pageUrl || configDesktopUrl.port !== pageUrl.port) {
    status(zh ? '已保存，重启结果尚未确认。请稍后打开本机页面，或从托盘重新进入。' : 'Saved; restart is unconfirmed. Open the local page shortly, or reopen it from the tray.', '');
    return;
  }
  const recovery = { ticket, instance: configInstance, attempts: 0, deadline: Date.now() + 15000 };
  configRecovery = recovery;
  recovery.timer = setTimeout(() => checkRestartRecovery(recovery), 500);
}
async function checkRestartRecovery(recovery) {
  const current = () => configRecovery === recovery && recovery.ticket === configLoadSequence && activeTab === 'settings';
  if (!current()) return;
  const controller = new AbortController();
  recovery.controller = controller;
  const timeout = setTimeout(() => controller.abort(), 1200);
  ++recovery.attempts;
  try {
    const response = await fetch('/v1/desktop/settings', { cache: 'no-store', redirect: 'error', signal: controller.signal });
    if (!current()) return;
    if (response.ok) {
      const data = await response.json();
      if (!current()) return;
      if (typeof data.instance_id === 'string' && data.instance_id && data.instance_id !== recovery.instance &&
          typeof data.restart_recommended === 'boolean') {
        acceptSettingsEnvelope(data);
        stopRestartRecovery();
        configReady = true;
        $('cfg-reload').hidden = true;
        showReconnectLink(null);
        renderSettings();
        setConfigBusy(false);
        status(data.restart_recommended
          ? (zh ? '服务已恢复；仍有设置修改需重启后生效。' : 'Service reconnected. Some settings still require a restart.')
          : (zh ? '服务已重新连接，设置已重新加载。' : 'Service reconnected; settings reloaded.'), 'ok');
        return;
      }
    }
  } catch (_) {
    // A refused connection is expected while the replacement is starting.
  } finally {
    clearTimeout(timeout);
    if (recovery.controller === controller) recovery.controller = null;
  }
  if (!current()) return;
  if (recovery.attempts >= 20 || Date.now() >= recovery.deadline) {
    stopRestartRecovery();
    status(zh ? '重启结果尚未确认。请重新加载，或从本机入口检查服务。' : 'Restart is unconfirmed. Reload, or check the service through the local page.', 'err');
    return;
  }
  recovery.timer = setTimeout(() => checkRestartRecovery(recovery), 500);
}

async function loadConfig() {
  if (configSaving) return false;
  stopRestartRecovery();
  const ticket = ++configLoadSequence;
  clearSettingsLeavePrompt();
  configReady = false;
  setConfigBusy(true);
  $('cfg-reload').hidden = true;
  try {
    const response = await fetch('/v1/desktop/settings', { cache: 'no-store' });
    if (!response.ok) throw new Error('unavailable');
    const data = await response.json();
    if (ticket !== configLoadSequence || activeTab !== 'settings') return false;
    acceptSettingsEnvelope(data);
    showReconnectLink(null);
    configReady = true;
    renderSettings();
    setConfigBusy(false);
    status('', '');
    return true;
  } catch (_) {
    if (ticket === configLoadSequence && activeTab === 'settings') {
      configReady = false;
      setConfigBusy(false);
      $('cfg-reload').hidden = false;
      status(zh ? '无法读取本机设置，请检查服务后重新加载。' : 'Could not load local settings. Check the service and reload.', 'err');
    }
    return false;
  }
}

function renderSettings() {
  const form = $('cfgform');
  let html = '';
  for (const f of FIELDS) {
    if (f.sec) { html += `<h2>${f.sec}</h2>`; continue; }
    const value = f.type === 'password' ? '' : cfg.values[f.path];
    const note = f.live
      ? `<span class="note live">${T.liveNote}</span>`
      : f.restart ? `<span class="note restart">${T.restartNote}</span>` : '';
    let input;
    if (f.type === 'password') {
      const configured = configSecrets[f.path] ? (zh ? '已配置' : 'Configured') : (zh ? '未配置' : 'Not configured');
      input = `<span class="secret-state">${configured}</span>
        <select data-secret-op="${f.path}" aria-label="${escapeHtml(f.label)}">
          <option value="keep">${zh ? '保持' : 'Keep'}</option>
          <option value="replace">${zh ? '替换' : 'Replace'}</option>
          <option value="clear">${zh ? '清除' : 'Clear'}</option>
        </select>
        <input type="password" data-path="${f.path}" aria-label="${escapeHtml(f.label)}" autocomplete="new-password" disabled
          placeholder="${zh ? '输入新令牌' : 'Enter a new token'}">`;
    } else if (f.type === 'language') {
      input = `<select id="cfg-${f.path}" data-path="${f.path}" aria-label="${escapeHtml(f.label)}">`
        + [['system', zh ? '跟随系统' : 'Follow system'], ['zh', '简体中文'], ['en', 'English']]
          .map(([code, label]) => `<option value="${code}" ${value === code ? 'selected' : ''}>${label}</option>`).join('')
        + '</select>';
    } else if (f.type === 'bool') {
      input = `<input id="cfg-${f.path}" type="checkbox" data-path="${f.path}" ${value ? 'checked' : ''}>`;
    } else {
      input = `<input id="cfg-${f.path}" type="${f.type === 'number' ? 'number' : 'text'}" data-path="${f.path}" ${f.min != null ? `min="${f.min}" max="${f.max}" step="1"` : ''}
        value="${escapeHtml(value == null ? '' : String(value))}" placeholder="${escapeHtml(f.ph || '')}">`;
    }
    html += `<div class="row"><label class="main" ${f.type === 'password' ? '' : `for="cfg-${f.path}"`}>${f.label}</label><div class="ctl">${input}</div>${note}</div>`;
    if (f.help) html += `<p class="transfer-note">${f.help}</p>`;
  }
  form.innerHTML = html;
  renderApps();
  $('app-add').textContent = T.appAdd;
  $('cfg-save').textContent = T.save;
  $('cfg-save-restart').textContent = T.saveRestart;
  $('cfg-reload').textContent = zh ? '重新加载' : 'Reload';
  $('apps-title').textContent = T.apps;
}

function renderApps() {
  const rows = (cfg.apps || []).map((app, i) =>
    `<div class="row" data-app="${i}">
       <input class="cname" data-app-field="name" value="${escapeHtml(app.name)}" placeholder="${T.appNamePh}" title="${T.appName}">
       <input class="cpath" data-app-field="path" value="${escapeHtml(app.path)}" placeholder="${T.appPath}" title="${T.appPath}">
       <input class="cargs" data-app-field="args" value="${escapeHtml((app.args || []).join(', '))}" placeholder="${T.appArgs}" title="${T.appArgs}">
       <button class="del" data-app-del="${i}">${T.del}</button>
     </div>`).join('');
  $('apps-rows').innerHTML = rows;
}

$('app-add').onclick = () => {
  if (!configReady || configBusy) return;
  cfg.apps = readApps();
  cfg.apps.push({ name: '', path: '', args: [] });
  appsDirty = true;
  renderApps();
};
$('apps-rows').addEventListener('click', ev => {
  const del = ev.target.closest('[data-app-del]');
  if (del && configReady && !configBusy) {
    cfg.apps = readApps();
    cfg.apps.splice(+del.dataset.appDel, 1);
    appsDirty = true;
    renderApps();
  }
});
$('apps-rows').addEventListener('input', ev => {
  if (ev.target.dataset.appField) appsDirty = true;
});
$('cfgform').addEventListener('change', ev => {
  const path = ev.target.dataset.secretOp;
  if (!path) return;
  const input = $('cfgform').querySelector(`[data-path="${path}"]`);
  if (input) input.disabled = ev.target.value !== 'replace';
});

function readApps() {
  return [...document.querySelectorAll('#apps-rows [data-app]')].map((row, index) => {
    const argsText = row.querySelector('[data-app-field=args]').value;
    const prior = cfg.apps[index]?.args || [];
    return {
      name: row.querySelector('[data-app-field=name]').value.trim(),
      path: row.querySelector('[data-app-field=path]').value.trim(),
      args: argsText === prior.join(', ') ? [...prior] : argsText.split(',').map(s => s.trim()).filter(Boolean),
    };
  });
}

function collectConfig() {
  const changes = {}, secretChanges = {};
  document.querySelectorAll('#cfgform [data-path]').forEach(input => {
    const path = input.dataset.path;
    const field = FIELDS.find(f => f.path === path);
    if (!field || field.type === 'password') return;
    let value;
    if (input.type === 'checkbox') value = input.checked;
    else if (input.type === 'number') {
      value = Number(input.value);
      if (input.value.trim() === '' || !Number.isSafeInteger(value) || value < 0) throw new Error('invalid field');
    } else value = input.value === '' && OPTIONAL_SETTINGS.has(path) ? null : input.value;
    if (field.type === 'language' && !['system', 'zh', 'en'].includes(value)) throw new Error('invalid language');
    if (value !== configOriginal.values[path]) changes[path] = value;
  });
  if (appsDirty) {
    const apps = readApps();
    if (JSON.stringify(apps) !== JSON.stringify(configOriginal.apps)) changes.apps = apps;
  }
  for (const path of ['network.auth_token', 'ai_token']) {
    const op = $('cfgform').querySelector(`[data-secret-op="${path}"]`)?.value || 'keep';
    if (op === 'clear') secretChanges[path] = { op: 'clear' };
    else if (op === 'replace') {
      const value = $('cfgform').querySelector(`[data-path="${path}"]`)?.value || '';
      if (!/^[\x21-\x7e]{32,256}$/.test(value)) throw new Error('invalid token');
      secretChanges[path] = { op: 'replace', value };
    } else if (op !== 'keep') throw new Error('invalid operation');
  }
  return { revision: configRevision, changes, secret_changes: secretChanges };
}

function status(msg, cls) {
  const el = $('cfg-status');
  el.textContent = msg;
  el.className = cls || '';
}

async function saveConfig(andRestart) {
  if (!configReady || !cfg || configBusy) return;
  let payload;
  try {
    payload = collectConfig();
  } catch (_) {
    status(zh ? '请检查数值；替换令牌须为 32 至 256 个可见非空白 ASCII 字符。' : 'Check numeric values. A replacement token must contain 32–256 visible non-whitespace ASCII characters.', 'err');
    return;
  }
  const ticket = configLoadSequence;
  let languageSaved = false;
  stopRestartRecovery();
  showReconnectLink(null);
  clearSettingsLeavePrompt();
  configSaving = true;
  setConfigBusy(true);
  status(zh ? '正在保存…' : 'Saving…', '');
  try {
    const response = await fetch('/v1/desktop/settings', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    if (ticket !== configLoadSequence || activeTab !== 'settings') return;
    if (!response.ok) {
      if ([401, 403, 404, 405, 409].includes(response.status) || response.status >= 500) {
        configReady = false;
        $('cfg-reload').hidden = false;
      }
      status(response.status === 409
        ? (zh ? '配置已更改，当前表单已保留。请明确重新加载后再保存。' : 'Settings changed elsewhere. Your form is kept; reload before saving.')
        : (zh ? '保存失败，当前表单已保留。请检查输入或重新加载。' : 'Could not save. Your form is kept; check the input or reload.'), 'err');
      return;
    }
    const data = await response.json();
    if (ticket !== configLoadSequence || activeTab !== 'settings') return;
    acceptSettingsEnvelope(data);
    languageSaved = Object.prototype.hasOwnProperty.call(payload.changes, 'ui.language');
    renderSettings();
    status(data.restart_recommended
      ? (zh ? '已保存，部分修改需重启后生效。' : 'Saved. Some changes require a restart.')
      : (zh ? '已保存。' : 'Saved.'), 'ok');
    if (!andRestart) return;
    status(zh ? '已保存，正在请求重启…' : 'Saved. Requesting restart…', '');
    try {
      const restart = await fetch('/v1/desktop/settings/restart', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ revision: configRevision }),
      });
      if (ticket !== configLoadSequence || activeTab !== 'settings') return;
      if (!restart.ok) {
        if (restart.status === 409) {
          const error = await restart.json().catch(() => ({}));
          if (ticket !== configLoadSequence || activeTab !== 'settings') return;
          if (error.error === 'restart_pending') { beginRestartRecovery(ticket); return; }
        }
        if (restart.status === 409) { configReady = false; $('cfg-reload').hidden = false; }
        status(zh ? '已保存，但重启请求未成功。请检查服务并重新加载。' : 'Saved, but the restart request failed. Check the service and reload.', 'err');
        return;
      }
      beginRestartRecovery(ticket);
    } catch (_) {
      if (ticket !== configLoadSequence || activeTab !== 'settings') return;
      beginRestartRecovery(ticket, true);
    }
  } catch (_) {
    if (ticket !== configLoadSequence || activeTab !== 'settings') return;
    configReady = false;
    $('cfg-reload').hidden = false;
    status(zh ? '保存结果未确认，表单已保留。请重新加载后核对。' : 'Save could not be confirmed. Your form is kept; reload to check.', 'err');
  } finally {
    configSaving = false;
    if (ticket === configLoadSequence && activeTab === 'settings') setConfigBusy(false);
    if (languageSaved) {
      const switched = await window.PeerCarryLocale?.notifyChange?.();
      if (!switched && !andRestart) status(zh ? '语言偏好已保存，当前草稿或操作结束后切换。' : 'Language preference saved. The display will switch after current drafts or actions are finished.', 'ok');
    }
    else window.PeerCarryLocale?.retry?.();
  }
}

$('cfg-save').onclick = () => saveConfig(false);
$('cfg-save-restart').onclick = () => saveConfig(true);
$('cfg-reload').onclick = () => loadConfig();

