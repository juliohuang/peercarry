/* ------------------------------------------------------------ AI task alerts */
const aiDevices = $('ai-devices'), aiStatus = $('ai-tasks-status'), aiReceiver = $('ai-receiver');
let confirmedAiReceiver = false;
let aiVisible = false, aiTimer = null, aiBusy = false;
const AI_STATES = {
  UserPromptSubmit: zh ? '运行中' : 'running',
  Stop: zh ? '本轮已结束' : 'turn ended',
  PermissionRequest: zh ? '等待审批' : 'approval requested',
  PostToolUse: zh ? '运行中' : 'running',
  PostToolUseFailure: zh ? '工具失败' : 'tool failed',
  Interrupt: zh ? '已中断' : 'interrupted',
  SessionEnd: zh ? '已结束' : 'ended',
};
function aiText(value, fallback) {
  return typeof value === 'string' && value.trim() ? value.trim() : fallback;
}
function aiTime(event) {
  const sequence = Number(event && event.sequence);
  if (Number.isFinite(sequence)) return sequence;
  const parsed = Date.parse(event && event.received_at);
  return Number.isFinite(parsed) ? parsed : 0;
}
function aiLatest(events) {
  const latest = new Map();
  for (const event of Array.isArray(events) ? events : []) {
    if (!event || typeof event !== 'object') continue;
    const key = [event.tool, event.session_id].map(v => aiText(v, '?')).join('\u0000');
    const old = latest.get(key);
    if (!old || aiTime(event) >= aiTime(old)) latest.set(key, event);
  }
  return [...latest.values()].sort((a, b) => aiTime(b) - aiTime(a));
}
function aiAppend(parent, tag, text, className) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  node.textContent = text;
  parent.append(node);
  return node;
}
function renderAi(data) {
  aiDevices.replaceChildren();
  aiReceiver.checked = data && data.receiver_enabled === true;
  confirmedAiReceiver = aiReceiver.checked;
  const selection = data && data.receiver_selection;
  const sync = data && data.receiver_sync;
  const receiverName = selection && selection.enabled ? selection.display_name : '';
  const syncLabels = {
    local_only: zh ? '仅本机；配置 AI 提醒令牌后可跨设备切换' : 'Local only; configure an AI token for cross-device switching',
    pending: zh ? '切换待同步' : 'Switch pending synchronization',
    synced: zh ? '当前可见设备已确认相同接收端' : 'Visible devices confirmed the same receiver',
    partial: zh ? '部分设备尚未确认；离线或旧版电脑可能仍会提醒' : 'Some devices have not confirmed; offline or older devices may still alert',
  };
  const details = Object.entries(sync?.devices || {}).filter(([, value]) => value !== 'synced').map(([name, value]) => {
    const labels = { offline: zh ? '离线/不可达' : 'offline/unreachable', unsupported: zh ? '未支持/未配置' : 'unsupported/unconfigured', pending: zh ? '待同步' : 'pending', unauthorized: zh ? '认证失败' : 'unauthorized', error: zh ? '读取失败' : 'read failed' };
    const peer = remotePeers.find(p => p.node_id === name);
    return (peer ? peerLabel(peer) : (zh ? '其他电脑' : 'Another computer')) + ': ' + (labels[value] || value);
  });
  $('ai-receiver-summary').textContent = [
    receiverName ? (zh ? '接收电脑：' : 'Receiver: ') + receiverName : (zh ? '尚未选择跨设备接收端' : 'No cross-device receiver selected'),
    syncLabels[sync?.status] || (zh ? '同步状态待确认' : 'Synchronization not confirmed'),
  ].join(' · ');
  $('ai-sync-details').hidden = !details.length;
  $('ai-sync-title').textContent = zh ? '查看同步详情' : 'Sync details';
  $('ai-sync-content').textContent = details.join(' · ');
  const devices = Array.isArray(data && data.devices) ? data.devices : [];
  if (!devices.length) { aiAppend(aiDevices, 'div', zh ? '暂无 AI 任务' : 'No AI tasks', 'ai-empty'); return; }
  for (const device of devices) {
    const card = aiAppend(aiDevices, 'section', '', 'ai-device');
    const head = aiAppend(card, 'div', '', 'ai-device-head');
    aiAppend(head, 'span', aiText(device && device.host, zh ? '未知设备' : 'Unknown host'), 'ai-device-host');
    aiAppend(head, 'span', device && device.online === true ? (zh ? '在线' : 'online') : device && device.online === false ? (zh ? '离线' : 'offline') : (zh ? '状态未知' : 'status unknown'), 'ai-device-state');
    if (device && device.error) aiAppend(card, 'div', aiText(device.error, zh ? '读取失败' : 'read failed'), 'ai-device-state');
    if (device && device.discovery_error) aiAppend(card, 'div', aiText(device.discovery_error, zh ? '发现失败' : 'discovery failed'), 'ai-device-state');
    for (const event of aiLatest(device && device.events)) {
      const row = aiAppend(card, 'div', '', 'ai-event');
      aiAppend(row, 'span', aiText(event.tool, '?'), 'ai-event-meta');
      aiAppend(row, 'span', aiText(event.project, zh ? '项目未登记' : 'project unknown'), 'ai-event-meta');
      const hook = aiText(event.hook, aiText(event.event, zh ? '状态未知' : 'unknown'));
      aiAppend(row, 'span', aiText(AI_STATES[hook], hook), 'ai-event-meta');
      const timestamp = aiText(event.received_at, zh ? '时间未知' : 'time unknown');
      aiAppend(row, 'time', timestamp, 'ai-event-time');
    }
  }
}
async function loadAiOverview() {
  if (!aiVisible || aiBusy) return;
  aiBusy = true;
  try {
    const resp = await fetch('/v1/ai/overview');
    if (!resp.ok) throw new Error(resp.status + (resp.status === 401 ? (zh ? '（需要访问令牌）' : ' (token required)') : ''));
    const data = await resp.json();
    renderAi(data);
    aiStatus.textContent = '';
  } catch (error) {
    aiStatus.textContent = (zh ? '读取 AI 任务失败：' : 'Failed to load AI tasks: ') + String(error);
  } finally { aiBusy = false; }
}
function aiToolState(info) {
  if (!info || typeof info !== 'object') return zh ? '状态未知' : 'status unknown';
  const parts = [];
  if (typeof info.available === 'boolean') parts.push(info.available ? (zh ? '可用' : 'available') : (zh ? '不可用' : 'unavailable'));
  if (typeof info.executable === 'string' && info.executable) parts.push(info.executable);
  if (typeof info.config_path === 'string' && info.config_path) parts.push(info.config_path);
  if (typeof info.configured === 'boolean') parts.push(info.configured ? (zh ? '已绑定' : 'bound') : (zh ? '未绑定' : 'not bound'));
  return parts.join(' · ') || (zh ? '状态未知' : 'status unknown');
}
function renderAiTools(data) {
  const tools = data && typeof data === 'object' ? data : {};
  for (const name of ['codex', 'zcode']) {
    const row = $('ai-tool-' + name);
    row.replaceChildren();
    aiAppend(row, 'span', name === 'codex' ? 'Codex' : 'ZCode', 'ai-tool-name');
    aiAppend(row, 'span', aiToolState(tools[name]), 'ai-tool-state');
    const bind = document.createElement('button');
    bind.className = 'secondary';
    bind.textContent = zh ? '绑定' : 'Bind';
    bind.onclick = () => changeAiBinding(name, false);
    row.append(bind);
    const remove = document.createElement('button');
    remove.className = 'secondary';
    remove.textContent = zh ? '解绑' : 'Unbind';
    remove.onclick = () => changeAiBinding(name, true);
    row.append(remove);
  }
}
async function scanAiTools() {
  aiStatus.textContent = zh ? '正在扫描工具…' : 'Scanning tools…';
  try {
    const resp = await fetch('/v1/ai/tools');
    if (!resp.ok) throw new Error(resp.status + (resp.status === 401 ? (zh ? '（需要访问令牌）' : ' (token required)') : ''));
    renderAiTools(await resp.json());
    aiStatus.textContent = zh ? '工具扫描完成' : 'Tool scan complete';
  } catch (error) { aiStatus.textContent = (zh ? '扫描工具失败：' : 'Tool scan failed: ') + String(error); }
}
async function changeAiBinding(tool, remove) {
  const action = remove ? (zh ? '解绑' : 'unbind') : (zh ? '绑定' : 'bind');
  const prompt = zh
    ? `确认${action} ${tool}？这会修改本机 hook 配置。`
    : `Confirm ${action} ${tool}? This changes the local hook configuration.`;
  if (!window.confirm(prompt)) return;
  aiStatus.textContent = zh ? '正在更新工具绑定…' : 'Updating tool binding…';
  try {
    const resp = await fetch('/v1/ai/bind', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ tool, remove }) });
    if (!resp.ok) throw new Error(resp.status + (resp.status === 401 ? (zh ? '（需要访问令牌）' : ' (token required)') : ''));
    const result = await resp.json();
    const message = aiText(result && result.message, zh ? '操作已完成' : 'Operation completed');
    await scanAiTools();
    aiStatus.textContent = message + (zh ? '；请在工具中确认信任并开启新会话验证（当前未验证）。' : '; trust the hook in the tool and start a new session to verify (not verified).');
  } catch (error) { aiStatus.textContent = (zh ? '更新工具绑定失败：' : 'Tool binding failed: ') + String(error); }
}
const aiToolScan = document.createElement('button');
aiToolScan.className = 'secondary';
aiToolScan.textContent = zh ? '扫描工具' : 'Scan tools';
aiToolScan.onclick = scanAiTools;
$('ai-tools').querySelector('h3').append(aiToolScan);
async function setAiReceiver(enabled) {
  aiReceiver.disabled = true;
  $('ai-take-receiver').disabled = true;
  const previous = confirmedAiReceiver;
  try {
    const resp = await fetch('/v1/ai/receiver', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ enabled }) });
    if (!resp.ok) throw new Error(resp.status + (resp.status === 401 ? (zh ? '（需要访问令牌）' : ' (token required)') : ''));
    let data = null;
    try { data = await resp.json(); } catch (_) { /* a successful 204 is also valid */ }
    aiReceiver.checked = data && typeof data.receiver_enabled === 'boolean' ? data.receiver_enabled : enabled;
    aiStatus.textContent = '';
    await loadAiOverview();
  } catch (error) {
    aiReceiver.checked = previous;
    aiStatus.textContent = (zh ? '更新接收设置失败：' : 'Failed to update receiver: ') + String(error);
  } finally { aiReceiver.disabled = false; $('ai-take-receiver').disabled = false; }
}
aiReceiver.onchange = () => setAiReceiver(aiReceiver.checked);
$('ai-take-receiver').onclick = () => setAiReceiver(true);
$('tab-ai').onclick = () => showTab('ai');
$('ai-refresh').onclick = () => loadAiOverview();
function setAiPolling(active) {
  aiVisible = active;
  clearInterval(aiTimer);
  aiTimer = active ? setInterval(loadAiOverview, 5000) : null;
}
const originalShowTab = showTab;
showTab = function(which) {
  return Promise.resolve(originalShowTab(which)).then(moved => {
    if (moved) setAiPolling(which === 'ai');
    return moved;
  });
};

