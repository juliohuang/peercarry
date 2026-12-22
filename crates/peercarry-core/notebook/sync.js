(function (root, factory) {
  const mod = factory();
  if (typeof module === 'object' && module.exports) module.exports = mod;
  if (root) (root.__PeerCarryNotebookParts = root.__PeerCarryNotebookParts || {}).sync = mod;
})(typeof window !== 'undefined' ? window : globalThis, function () {
  'use strict';

  function createSyncController(ctx) {
    const { root, doc, locale, openSettings, state, el, button, text, request, normalize } = ctx;

    function syncStateLabel(value) {
      const labels = {
        disabled: text('Off', '未开启'),
        offline: text('Offline · will retry', '离线 · 将自动重试'),
        checking: text('Checking…', '检查中…'),
        checked: text('Checked', '已检查'),
        pending: text('Waiting for the other computer to enable sync', '等待另一台电脑开启同步'),
        unsupported: text('Not supported on this computer', '此电脑版本暂不支持同步'),
        denied: text('Device authorization is needed', '需要双向设备授权'),
        error: text('Check failed · will retry', '检查失败 · 将稍后重试'),
        quota_exceeded: text('Sync storage limit reached · local copy kept', '同步空间已满 · 本机副本保留'),
      };
      return labels[value] || text('Status unavailable', '状态暂不可用');
    }

    function syncErrorText(error) {
      const code = String(error?.data?.error || error?.message || '').toLowerCase();
      if (error?.status === 404) return text(
        'Automatic sync is unavailable in this service version.',
        '当前服务版本暂不支持自动同步。',
      );
      if (error?.status === 401 || error?.status === 403 || /needs?_authentication|authentication_required|auth_required/.test(code)) {
        return text(
          'Configure device authentication in Settings before enabling sync.',
          '请先在“设置”中配置设备认证，再开启自动同步。',
        );
      }
      if (/denied|not_authorized|unselected_peer/.test(code)) return text(
        'Both computers must enable sync and select each other.',
        '两台电脑都需要开启同步并相互选择。',
      );
      if (/quota/.test(code)) return syncStateLabel('quota_exceeded');
      return text('Could not check automatic sync. Local notes are still available.', '无法检查自动同步状态，本机笔记仍可使用。');
    }

    function statusPeers() {
      return Array.isArray(state.sync.status?.peers) ? state.sync.status.peers : [];
    }

    function displayPeerName(peer) {
      for (const value of [peer?.name, peer?.host]) {
        if (typeof value === 'string' && value.trim()) return value;
      }
      return text('Another computer', '另一台电脑');
    }

    function peerName(nodeId) {
      const candidates = [
        ...state.sync.discovered,
        ...statusPeers(),
      ];
      const peer = candidates.find(candidate => candidate?.node_id === nodeId);
      return displayPeerName(peer);
    }

    function formatSyncTime(value) {
      if (!value) return '';
      const date = new Date(value);
      if (!Number.isFinite(date.getTime())) return '';
      return text('Last local read/merge: ', '上次本地读取/合并：') + date.toLocaleString(locale);
    }

    function syncSummary() {
      const sync = state.sync;
      if (sync.unsupported) return syncErrorText({ status: 404 });
      if (sync.message) return sync.message;
      if (sync.status?.needs_authentication) return syncErrorText({ status: 401 });
      if (!sync.loaded) return text('Checking availability…', '正在检查可用状态…');
      if (!sync.enabled) return text('Automatic sync is off', '自动同步未开启');
      if (!sync.peerIds.length) return text('Choose computers to sync with', '请选择要同步的电脑');
      const peerStates = statusPeers()
        .filter(peer => sync.peerIds.includes(peer?.node_id))
        .map(peer => peer.state);
      const priority = ['quota_exceeded', 'denied', 'offline', 'unsupported', 'error', 'checking', 'pending'];
      const stateName = priority.find(name => peerStates.includes(name));
      if (stateName) return syncStateLabel(stateName);
      if (sync.status?.ready === false) return syncStateLabel('pending');
      return text(
        `Automatic sync is on · ${sync.peerIds.length} selected`,
        `自动同步已开启 · 已选 ${sync.peerIds.length} 台电脑`,
      );
    }

    function renderSyncPanel() {
      const card = root.querySelector('.notebook-sync-card');
      if (!card) return;
      card.hidden = state.section === 'clipboard';
      if (card.hidden) return;
      const active = doc.activeElement;
      if (active && card.contains(active)) return;
      const previousDetails = card.querySelector('.notebook-sync-options');
      const detailsOpen = previousDetails ? !!previousDetails.open : state.sync.detailsOpen;
      card.replaceChildren();
      const sync = state.sync;
      const summary = el('div', 'notebook-sync-summary');
      const title = el('strong', '', text('Automatic sync', '自动同步'));
      const summaryText = el('small', 'notebook-sync-state', syncSummary());
      summary.append(title, summaryText);
      const check = button(text('Check now', '立即检查'), manualSync, 'notebook-sync-check');
      check.disabled = sync.available !== true || !sync.enabled || sync.running || sync.loading;
      check.setAttribute('aria-label', text('Check sync now', '立即检查同步状态'));
      summary.append(check);
      card.append(summary);

      if (sync.status?.conflicted_items > 0) {
        card.append(el('p', 'notebook-sync-conflict-count', text(
          `${sync.status.conflicted_items} notes have versions to review.`,
          `${sync.status.conflicted_items} 篇笔记有待处理的版本冲突。`,
        )));
      }

      const optionsPanel = el('details', 'notebook-sync-options');
      optionsPanel.open = detailsOpen;
      state.sync.detailsOpen = detailsOpen;
      optionsPanel.addEventListener('toggle', () => {
        state.sync.detailsOpen = !!optionsPanel.open;
        root.querySelector('.notebook-list')?.classList.toggle('notebook-sync-open', state.sync.detailsOpen);
      });
      const optionsSummary = el('summary', '', text('Devices and setup', '设备与设置'));
      optionsPanel.append(optionsSummary);
      const setup = el('p', 'notebook-sync-help', text(
        'Select the same computers on each side. Both computers must opt in. Turning sync off keeps local notes and stops future sync requests.',
        '在每台电脑上相互选择并开启同步。关闭后本机笔记仍会保留，也会停止后续同步请求。',
      ));
      optionsPanel.append(setup);
      if (sync.status?.needs_authentication || (sync.message && /authentication|認證|认证/i.test(sync.message))) {
        const auth = el('p', 'notebook-sync-auth', text(
          'Device authentication is required. Configure it in Settings; this panel never asks for or displays the token.',
          '需要先配置设备认证。请前往“设置”完成配置；此处不会索取或显示认证令牌。',
        ));
        optionsPanel.append(auth);
        if (openSettings) optionsPanel.append(button(text('Open Settings', '打开设置'), openSettings, 'notebook-sync-settings-link'));
      }

      const enableLabel = el('label', 'notebook-sync-enable');
      const enabled = el('input', 'notebook-sync-enable-control');
      enabled.type = 'checkbox';
      enabled.checked = sync.enabled;
      enabled.disabled = sync.available !== true || sync.loading || sync.saving || (sync.discoveryFailed && !sync.enabled);
      enabled.setAttribute('aria-label', text('Enable automatic sync on this computer', '在此电脑开启自动同步'));
      enabled.addEventListener('change', () => saveSyncSettings(enabled.checked, sync.peerIds));
      enableLabel.append(enabled, el('span', '', text('Enable on this computer', '在此电脑开启')));
      optionsPanel.append(enableLabel);

      const peers = el('div', 'notebook-sync-peers');
      const known = new Set();
      const discoverable = sync.discovered.filter(peer => {
        if (!peer || typeof peer.node_id !== 'string' || known.has(peer.node_id)) return false;
        known.add(peer.node_id);
        return true;
      }).slice(0, 16);
      if (!discoverable.length) {
        peers.append(el('p', 'notebook-sync-empty', sync.discoveryFailed
          ? text('Could not list discovered computers. Try again later.', '暂时无法读取已发现的电脑，请稍后重试。')
          : text('No discovered computers yet.', '尚未发现其他电脑。')));
      } else {
        for (const peer of discoverable) {
          const row = el('label', 'notebook-sync-peer');
          const choice = el('input', 'notebook-sync-peer-choice');
          choice.type = 'checkbox';
          choice.value = peer.node_id;
          choice.checked = sync.peerIds.includes(peer.node_id);
          choice.disabled = sync.available !== true || sync.discoveryFailed || sync.loading || sync.saving;
          choice.addEventListener('change', () => {
            const selected = new Set(sync.peerIds);
            if (choice.checked) selected.add(peer.node_id);
            else selected.delete(peer.node_id);
            const ids = Array.from(selected).slice(0, 16);
            return saveSyncSettings(sync.enabled && ids.length > 0, ids);
          });
          const info = el('span', 'notebook-sync-peer-info');
          info.append(el('span', 'notebook-sync-peer-name', displayPeerName(peer)));
          const peerStatus = statusPeers().find(candidate => candidate?.node_id === peer.node_id);
          if (peerStatus) {
            const detail = [syncStateLabel(peerStatus.state), formatSyncTime(peerStatus.last_success_at)].filter(Boolean).join(' · ');
            info.append(el('small', '', detail));
          }
          row.append(choice, info);
          peers.append(row);
        }
      }
      if (sync.discovered.length > 16) {
        peers.append(el('small', 'notebook-sync-limit', text('Choose up to 16 computers.', '最多可选择 16 台电脑。')));
      }
      optionsPanel.append(peers);
      card.append(optionsPanel);
      root.querySelector('.notebook-list')?.classList.toggle('notebook-sync-open', detailsOpen);
    }

    async function refreshSync(options) {
      options = options || {};
      const sync = state.sync;
      if (state.section === 'clipboard' || sync.loading || (sync.unsupported && !options.manual)) return false;
      sync.loading = true;
      sync.message = '';
      renderSyncPanel();
      try {
        const settings = await request('/v1/notebook/sync/settings');
        const statusInfo = await request('/v1/notebook/sync/status');
        let discovered = [];
        let discoveryFailed = false;
        try {
          discovered = normalize(await request('/v1/peers'))
            .filter(peer => peer && typeof peer.node_id === 'string');
        } catch (_) {
          discoveryFailed = true;
        }
        sync.available = true;
        sync.unsupported = false;
        sync.loaded = true;
        sync.enabled = !!settings.enabled;
        sync.peerIds = Array.isArray(settings.peer_ids)
          ? Array.from(new Set(settings.peer_ids.filter(value => typeof value === 'string'))).slice(0, 16)
          : [];
        sync.status = statusInfo && typeof statusInfo === 'object' ? statusInfo : {};
        sync.discovered = discovered;
        sync.discoveryFailed = discoveryFailed;
        if (options.refreshList && canRefreshRemoteList()) await ctx.loadList({ preserveEditor: true });
        return true;
      } catch (error) {
        sync.loaded = true;
        if (error?.status === 404) {
          sync.available = false;
          sync.unsupported = true;
          sync.status = null;
          sync.message = syncErrorText(error);
        } else {
          sync.message = syncErrorText(error);
          if (error?.status === 401 || error?.status === 403) {
            sync.status = { ...(sync.status || {}), needs_authentication: true };
          }
        }
        return false;
      } finally {
        sync.loading = false;
        renderSyncPanel();
        updateSyncRefreshTimer();
      }
    }

    async function saveSyncSettings(enabled, peerIds) {
      const sync = state.sync;
      if (sync.available !== true || sync.saving) return false;
      const selected = Array.from(new Set(peerIds.filter(value => typeof value === 'string'))).slice(0, 16);
      if (enabled && !selected.length) {
        sync.message = text('Choose at least one computer first.', '请先至少选择一台电脑。');
        renderSyncPanel();
        return false;
      }
      if (enabled && sync.discoveryFailed) {
        sync.message = text('Cannot verify discovered computers right now. Try again later.', '暂时无法确认已发现的电脑，请稍后重试。');
        renderSyncPanel();
        return false;
      }
      const previous = { enabled: sync.enabled, peerIds: sync.peerIds.slice() };
      sync.enabled = !!enabled;
      sync.peerIds = selected;
      sync.message = '';
      sync.saving = true;
      renderSyncPanel();
      try {
        const updated = await request('/v1/notebook/sync/settings', 'POST', {
          enabled: sync.enabled,
          peer_ids: selected,
        });
        sync.enabled = !!updated.enabled;
        sync.peerIds = Array.isArray(updated.peer_ids)
          ? Array.from(new Set(updated.peer_ids.filter(value => typeof value === 'string'))).slice(0, 16)
          : selected;
        await refreshSync();
        return true;
      } catch (error) {
        sync.enabled = previous.enabled;
        sync.peerIds = previous.peerIds;
        sync.message = syncErrorText(error);
        if (error?.status === 404) {
          sync.available = false;
          sync.unsupported = true;
        }
        if (error?.status === 401 || error?.status === 403 || /needs?_authentication|authentication_required|auth_required/i.test(String(error?.data?.error || ''))) {
          sync.status = { ...(sync.status || {}), needs_authentication: true };
        }
        return false;
      } finally {
        sync.saving = false;
        renderSyncPanel();
      }
    }

    async function manualSync() {
      const sync = state.sync;
      if (sync.available !== true || !sync.enabled || sync.running) return false;
      sync.running = true;
      sync.message = '';
      renderSyncPanel();
      try {
        await request('/v1/notebook/sync/run', 'POST', {});
        await refreshSync({ refreshList: true });
        return true;
      } catch (error) {
        sync.message = syncErrorText(error);
        if (error?.status === 404) {
          sync.available = false;
          sync.unsupported = true;
        }
        return false;
      } finally {
        sync.running = false;
        renderSyncPanel();
        updateSyncRefreshTimer();
      }
    }

    function canRefreshRemoteList() {
      if (state.taskDraft.trim()) return false;
      if (state.dirty || state.saving || state.composing || state.conflict || state.section === 'clipboard') return false;
      const editor = root.querySelector('.notebook-editor');
      const active = doc.activeElement;
      return !(editor && active && active !== editor && editor.contains(active));
    }

    function updateSyncRefreshTimer() {
      const view = doc.defaultView;
      if (!view) return;
      const shouldRun = state.visible && state.section !== 'clipboard' && !state.sync.unsupported;
      if (shouldRun && state.syncTimer == null && typeof view.setInterval === 'function') {
        state.syncTimer = view.setInterval(() => refreshSync({ refreshList: true }), 15000);
      } else if (!shouldRun && state.syncTimer != null && typeof view.clearInterval === 'function') {
        view.clearInterval(state.syncTimer);
        state.syncTimer = null;
      }
    }

    return {
      syncStateLabel,
      syncErrorText,
      peerName,
      renderSyncPanel,
      refreshSync,
      saveSyncSettings,
      manualSync,
      canRefreshRemoteList,
      updateSyncRefreshTimer,
    };
  }

  return { createSyncController };
});
