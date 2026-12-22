(function (root, factory) {
  const mod = factory();
  if (typeof module === 'object' && module.exports) module.exports = mod;
  if (root) (root.__PeerCarryNotebookParts = root.__PeerCarryNotebookParts || {}).clipboard = mod;
})(typeof window !== 'undefined' ? window : globalThis, function () {
  'use strict';

  function createClipboardController(ctx) {
    const { root, state, el, button, text, request, status, normalize } = ctx;

    async function loadClipboard() {
      const editor = root.querySelector('.notebook-editor');
      editor.className = 'notebook-editor notebook-clipboard';
      try {
        const [peers, entries] = await Promise.all([request('/v1/peers'), request('/v1/timeline?limit=200&max=1000')]);
        state.peers = normalize(peers).filter(p => p && typeof p.node_id === 'string');
        state.entries = normalize(entries).filter(entry => (
          entry && entry.origin && typeof entry.origin.node_id === 'string' &&
          (!state.targetId || entry.origin.node_id === state.targetId)
        ));
        renderClipboard();
        const header = root.querySelector('.notebook-editor-header');
        const selectedPeer = state.peers.find(peer => peer.node_id === state.targetId);
        const fetchButton = button(
          text('Fetch selected device clipboard', '获取所选电脑剪贴板'),
          async () => {
            if (!selectedPeer) {
              status(text('Choose a device first.', '请先选择设备。'), 'error');
              return;
            }
            fetchButton.disabled = true;
            try {
              await request('/v1/actions/fetch-clipboard', 'POST', { node_id: selectedPeer.node_id });
              await loadClipboard();
              status(text(
                'History refreshed. Click Copy to apply an entry.',
                '历史已刷新。需要使用时请单独点击“复制”。',
              ));
            } catch (error) {
              const message = error.status === 403
                ? text('Clipboard access is not allowed by that device.', '对方设备未允许获取剪贴板。')
                : text('Could not fetch clipboard: ', '获取剪贴板失败：') + error.message;
              status(message, 'error');
            } finally {
              fetchButton.disabled = false;
            }
          },
        );
        fetchButton.disabled = !selectedPeer;
        header.append(fetchButton);
        status('');
      } catch (error) {
        state.peers = [];
        state.entries = [];
        renderClipboard();
        status(text('Could not load device history: ', '读取设备历史失败：') + error.message, 'error');
      }
    }

    function renderClipboard() {
      const editor = root.querySelector('.notebook-editor');
      editor.replaceChildren();
      const header = el('header', 'notebook-editor-header');
      header.append(el('h2', '', text('Device clipboard history', '设备剪贴板历史')));

      const filter = el('select', 'notebook-peer-filter');
      const allDevices = el('option');
      allDevices.value = '';
      allDevices.textContent = text('All devices', '全部设备');
      filter.append(allDevices);
      for (const peer of state.peers) {
        const option = el('option');
        option.value = peer.node_id;
        option.textContent = peer.name || peer.host || peer.node_id;
        filter.append(option);
      }
      filter.value = state.targetId;
      filter.addEventListener('change', () => {
        state.targetId = filter.value;
        loadClipboard();
      });
      header.append(filter, button(text('Refresh', '刷新'), loadClipboard));
      editor.append(header);

      const list = el('div', 'notebook-clipboard-list');
      for (const entry of state.entries) {
        const row = el('article', 'notebook-clipboard-item');
        row.append(
          el('p', '', entry.preview || ''),
          el('small', '', entry.origin.host || entry.origin.node_id),
        );
        const actions = el('div', 'notebook-clipboard-actions');
        if (entry.kind !== 'files') {
          actions.append(button(text('Copy', '复制'), async () => {
            try {
              await request('/v1/actions/apply', 'POST', { id: entry.id });
              status(text('Copied', '已复制'));
            } catch (error) {
              ctx.showError(error);
            }
          }));
        }
        if (entry.kind === 'files') {
          actions.append(button(text('Download', '下载'), () => {
            if (globalThis.PeerCarryTransfers?.download) {
              globalThis.PeerCarryTransfers.download(entry);
            } else {
              status(text('Download is unavailable', '下载不可用'), 'error');
            }
          }));
        }
        for (const peer of state.peers) {
          const label = text('Send to ', '发送到 ') + (peer.name || peer.host || peer.node_id);
          const send = button(label, () => sendEntry(peer.node_id, entry.id));
          send.dataset.nodeId = peer.node_id;
          actions.append(send);
        }
        row.append(actions);
        list.append(row);
      }
      editor.append(list, el('div', 'notebook-status'));
    }

    async function sendEntry(nodeId, entryId) {
      if (state.busy) return;
      state.busy = true;
      try {
        await request('/v1/transfers', 'POST', {
          operation: 'send',
          node_id: nodeId,
          entry_id: entryId,
          expires_in_secs: 86400,
        });
        status(text('Queued for sending', '已加入发送队列'));
      } catch (error) {
        status(text('Send failed; it was not delivered. ', '发送失败，未确认送达。') + error.message, 'error');
      } finally {
        state.busy = false;
      }
    }

    return { loadClipboard, renderClipboard, sendEntry };
  }

  return { createClipboardController };
});
