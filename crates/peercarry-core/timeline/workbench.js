/* ------------------------------------------------------------ workbench */
const remotePeer = $('remote-peer'), remoteRefresh = $('remote-refresh'), remoteFetch = $('remote-fetch'), remoteSend = $('remote-send');
const remoteFavorite = $('remote-favorite'), devicePreferences = window.PeerCarryDevicePreferences;
$('remote-refresh').textContent = zh ? '刷新设备' : 'Refresh';
$('remote-capture-title').textContent = zh ? '设备' : 'Devices';
$('device-cards').setAttribute('aria-label', zh ? '选择目标电脑' : 'Choose a computer');
$('remote-capture-help').textContent = zh ? '获取后加入记录，点击复制才写入本机剪贴板。离线发送会排队等待上线。' : 'Fetching adds to history. Only Copy writes to your clipboard. Offline sends wait in the queue.';
remoteFetch.innerHTML = icon('download') + (zh ? '获取对方剪贴板' : 'Fetch clipboard');
remoteSend.innerHTML = icon('send') + (zh ? '发送当前剪贴板' : 'Send current clipboard');
let remoteBusy = false, remotePeers = [], peerLoadSequence = 0, remotePreferencesDirty = false, peerRefreshPending = false;
function currentPeer() { return remotePeer.value ? remotePeers.find(peer => peer.node_id === remotePeer.value) : undefined; }
function peerLabel(peer) { return peer.host || peer.dns_name || (zh ? '未命名电脑' : 'Unnamed computer'); }
function sentMessage(peer) {
  return peer.online === false
    ? (zh ? `已排队，${peerLabel(peer)} 上线后发送。` : `Queued for ${peerLabel(peer)} when it’s online.`)
    : (zh ? `已加入发送队列 · ${peerLabel(peer)}` : `Queued for ${peerLabel(peer)}.`);
}
function setRemoteStatus(message, error = false, transferred = false) {
  const element = $('remote-capture-status');
  element.textContent = message;
  element.style.color = error ? 'var(--warn)' : 'var(--ok)';
  if (transferred) {
    const link = document.createElement('button');
    link.className = 'inline-link';
    link.textContent = zh ? '查看进度' : 'View progress';
    link.onclick = () => showTab('transfers');
    element.append(link);
  }
}
function updateRemoteControls() {
  const peer = currentPeer();
  remotePeer.disabled = remoteBusy || !remotePeers.length;
  remoteRefresh.disabled = remoteBusy;
  remoteSend.disabled = remoteBusy || !peer;
  remoteFetch.disabled = remoteBusy || !peer || peer.online === false;
  const favorite = !!peer && devicePreferences.read().favorites.includes(peer.node_id);
  remoteFavorite.disabled = remoteBusy || !peer;
  remoteFavorite.textContent = favorite ? (zh ? '★ 已收藏' : '★ Favorited') : (zh ? '☆ 收藏设备' : '☆ Favorite');
  remoteFavorite.title = favorite ? (zh ? '取消收藏此设备' : 'Remove this favorite') : (zh ? '收藏此设备' : 'Favorite this device');
  remoteFavorite.setAttribute('aria-label', remoteFavorite.title);
  remoteFavorite.setAttribute('aria-pressed', String(favorite));
  for (const card of $('device-cards').querySelectorAll('button')) {
    const selected = card.dataset.nodeId === peer?.node_id;
    card.disabled = remoteBusy;
    card.classList.toggle('selected', selected);
    card.setAttribute('aria-pressed', String(selected));
    card.querySelector('.device-check').hidden = !selected;
  }
}
function renderDeviceCards(focusId = '') {
  const cards = $('device-cards');
  cards.replaceChildren();
  if (!remotePeers.length) {
    const empty = document.createElement('p');
    empty.className = 'empty';
    empty.textContent = zh ? '还没发现其他电脑。请在另一台电脑上打开 PeerCarry，再刷新。' : 'No other computers yet. Open PeerCarry on another computer, then refresh.';
    cards.append(empty);
    return;
  }
  const saved = devicePreferences.read(), order = [...saved.favorites, ...saved.recent];
  const orderedPeers = [...remotePeers].sort((a, b) => {
    const ai = order.indexOf(a.node_id), bi = order.indexOf(b.node_id);
    return (ai < 0 ? 999 : ai) - (bi < 0 ? 999 : bi) || peerLabel(a).localeCompare(peerLabel(b));
  });
  let focusCard = null;
  for (const peer of orderedPeers) {
    const card = document.createElement('button');
    card.className = 'device-card';
    card.dataset.nodeId = peer.node_id;
    card.innerHTML = icon('laptop');
    const name = document.createElement('span'); name.className = 'device-name'; name.textContent = peerLabel(peer) + (saved.favorites.includes(peer.node_id) ? ' ★' : ''); name.title = peerLabel(peer);
    const presence = document.createElement('span'); presence.className = 'device-status' + (peer.online === false ? '' : ' online');
    presence.textContent = peer.online === false ? (zh ? '离线 · 可排队' : 'Offline · can queue') : (zh ? '在线' : 'Online');
    const check = document.createElement('span'); check.className = 'device-check'; check.textContent = '✓'; check.setAttribute('aria-hidden', 'true');
    card.append(name, presence, check);
    card.onclick = () => {
      if (remoteBusy) return;
      remotePeer.value = peer.node_id;
      devicePreferences.select(peer.node_id);
      $('remote-target-notice').textContent = '';
      setRemoteStatus('');
      renderDeviceCards(peer.node_id);
    };
    cards.append(card);
    if (peer.node_id === focusId) focusCard = card;
  }
  updateRemoteControls();
  if (typeof render === 'function') render();
  focusCard?.focus();
}
function restoreTarget() {
  const resolved = devicePreferences.resolve(remotePeers.map(peer => peer.node_id));
  remotePeer.value = resolved.selected;
  renderDeviceCards();
  $('remote-target-notice').textContent = resolved.missing
    ? (zh ? '之前选择的电脑未发现，请重新选择。' : 'The previously selected computer is unavailable. Choose another.')
    : (!resolved.selected && remotePeers.length ? (zh ? '请选择目标电脑。' : 'Choose a target computer.') : '');
}
function finishRemoteBusy() {
  remoteBusy = false;
  if (remotePreferencesDirty) { remotePreferencesDirty = false; restoreTarget(); }
  updateRemoteControls();
  if (peerRefreshPending) { peerRefreshPending = false; void loadPeers(); }
  window.PeerCarryLocale?.retry?.();
}
async function loadPeers() {
  if (remoteBusy) { peerRefreshPending = true; return; }
  const ticket = ++peerLoadSequence;
  remoteBusy = true; updateRemoteControls();
  try {
    const response = await fetch('/v1/peers');
    if (!response.ok) throw new Error(response.status);
    const data = await response.json();
    if (ticket !== peerLoadSequence) return;
    remotePeers = (Array.isArray(data) ? data : []).filter(p => p && devicePreferences.isValidId(p.node_id));
    remotePeer.replaceChildren();
    const placeholder = document.createElement('option'); placeholder.value = ''; remotePeer.append(placeholder);
    for (const peer of remotePeers) {
      const option = document.createElement('option'); option.value = peer.node_id; option.textContent = peerLabel(peer); remotePeer.append(option);
    }
    restoreTarget();
  } catch (error) {
    remotePeers = []; remotePeer.value = ''; renderDeviceCards();
    $('remote-target-notice').textContent = '';
    setRemoteStatus(zh ? '暂时无法读取设备，请确认服务已启动后重试。' : 'Could not load computers. Check that the service is running and try again.', true);
  } finally { finishRemoteBusy(); }
}
async function sendEntry(entry) {
  if (remoteBusy) return;
  const peer = currentPeer();
  if (!peer) {
    const missing = devicePreferences.resolve(remotePeers.map(item => item.node_id)).missing;
    setRemoteStatus(missing
      ? (zh ? '之前选择的电脑未发现，请重新选择。' : 'The previously selected computer is unavailable. Choose another.')
      : (zh ? '请选择目标电脑。' : 'Choose a target computer.'), true);
    $('remote-capture').scrollIntoView({ block: 'center', behavior: 'smooth' });
    $('device-cards').querySelector('button')?.focus();
    return;
  }
  devicePreferences.markUsed(peer.node_id);
  remoteBusy = true; updateRemoteControls();
  setRemoteStatus(zh ? '正在发送…' : 'Sending…');
  try {
    const body = { operation: 'send', node_id: peer.node_id, expires_in_secs: 86400 };
    if (entry?.id) body.entry_id = entry.id;
    const response = await fetch('/v1/transfers', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    if (!response.ok) throw new Error(await response.text());
    await response.json();
    const message = sentMessage(peer);
    setRemoteStatus(message, false, true); show(message, 'ok');
    refresh();
  } catch (_) {
    setRemoteStatus(zh ? '发送失败，请重试。' : 'Could not send. Try again.', true);
  } finally { finishRemoteBusy(); }
}
remotePeer.onchange = () => { if (!remoteBusy) { devicePreferences.select(remotePeer.value); setRemoteStatus(''); restoreTarget(); } };
remoteFavorite.onclick = () => { const peer = currentPeer(); if (!peer || remoteBusy) return; devicePreferences.toggleFavorite(peer.node_id); renderDeviceCards(); };
remoteRefresh.onclick = () => loadPeers();
remoteSend.onclick = () => sendEntry(null);
remoteFetch.onclick = async () => {
  const peer = currentPeer();
  if (remoteBusy || !peer || peer.online === false) return;
  devicePreferences.markUsed(peer.node_id);
  remoteBusy = true; updateRemoteControls();
  setRemoteStatus(zh ? '正在获取…' : 'Fetching…');
  try {
    const response = await fetch('/v1/actions/fetch-clipboard', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ node_id: peer.node_id }) });
    if (!response.ok) throw new Error(response.status === 403
      ? (zh ? '请先在对方电脑的设置中允许获取剪贴板。' : 'Allow clipboard access in the other computer’s settings first.')
      : (zh ? '获取失败，请重试。' : 'Could not fetch. Try again.'));
    await response.json();
    q.value = ''; const refreshed = await refresh();
    setRemoteStatus(refreshed === false
      ? (zh ? '已获取到本机历史，但列表刷新失败，请重试搜索。' : 'Added to local history, but the list could not refresh. Search again.')
      : (zh ? '已加入本机历史，剪贴板未更改；需要时点击复制。' : 'Added to local history; clipboard unchanged. Click Copy when needed.'), refreshed === false);
  } catch (error) { setRemoteStatus(error.message, true); }
  finally { finishRemoteBusy(); }
};
window.addEventListener?.('storage', event => {
  if (event.key && event.key !== devicePreferences.key) return;
  if (remoteBusy) { remotePreferencesDirty = true; return; }
  restoreTarget();
});
/* ------------------------------------------------------------ native files */

const nativeFiles = !!(window.ipc && window.ipc.postMessage);
$('file-title').textContent = zh ? '拖入文件，或选择文件' : 'Drop files here, or choose a file';
$('file-help').textContent = nativeFiles
  ? (zh ? '加入共享列表，其他电脑随时取用。' : 'Add to shared content for your other computers.')
  : (zh ? '从托盘打开应用窗口，即可拖入文件。' : 'Open the app from the tray to add files.');
$('pick-files').textContent = zh ? '选择文件' : 'Select files';
$('pick-folder').textContent = zh ? '选择文件夹' : 'Select folder';
for (const action of ['pick-files', 'pick-folder']) {
  $(action).disabled = !nativeFiles;
  $(action).onclick = () => window.ipc.postMessage(action);
}
window.nativeFileStatus = (message, error) => {
  $('file-status').textContent = message;
  $('file-status').style.color = error ? 'var(--warn)' : 'var(--ok)';
  refresh();
};
// Prevent browser fallback from navigating away when a file is dropped.
document.addEventListener('dragover', e => e.preventDefault());
document.addEventListener('drop', e => {
  e.preventDefault();
  if (!nativeFiles) show(zh ? '请在应用窗口中拖入文件' : 'Drop files in the app window', 'err');
});
q.placeholder = T.placeholder;
q.setAttribute('aria-label', T.placeholder);
window.PeerCarryLocale?.beforeReload?.(async () => {
  const revision = tabNavigationRevision;
  const busy = () => configSaving || configBusy || configRecovery || remoteBusy || copyBusy || mobileBusy || mobileTicket || window.PeerCarryTransfers?.isBusy?.();
  if (busy() || hasSettingsDraft()) return false;
  if (notebookApp && !await notebookApp.whenIdle()) return false;
  if (revision !== tabNavigationRevision || busy() || hasSettingsDraft()) return false;
  try { sessionStorage.setItem('peercarry.language.return-tab', activeTab || 'notes'); } catch (_) {}
  return true;
});
let languageReturnTab = '';
try { languageReturnTab = sessionStorage.getItem('peercarry.language.return-tab') || ''; sessionStorage.removeItem('peercarry.language.return-tab'); } catch (_) {}
if (languageReturnTab === 'settings') openSettings();
else showTab(['notes', 'todo', 'device-clipboard', 'transfers', 'ai', 'mobile'].includes(languageReturnTab) ? languageReturnTab : 'notes');
