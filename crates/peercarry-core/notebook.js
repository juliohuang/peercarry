(function (root, factory) {
  const parts = (typeof require === 'function' && typeof module === 'object' && module.exports)
    ? {
        markdown: require('./notebook/markdown.js'),
        sync: require('./notebook/sync.js'),
        conflicts: require('./notebook/conflicts.js'),
        clipboard: require('./notebook/clipboard.js'),
        editor: require('./notebook/editor.js'),
      }
    : (root && root.__PeerCarryNotebookParts) || {};
  const api = factory(parts);
  if (typeof module === 'object' && module.exports) module.exports = api;
  if (root) root.PeerCarryNotebook = api;
})(typeof window !== 'undefined' ? window : globalThis, function (parts) {
  'use strict';

  const { id, normalize, limitCodepoints, limitUtf8, renderMarkdown, exportMarkdown } = parts.markdown;
  const { createSyncController } = parts.sync;
  const { createConflictController } = parts.conflicts;
  const { createClipboardController } = parts.clipboard;
  const { createEditorController } = parts.editor;

  function mount(root, options) {
    options = options || {};
    if (!root || !root.ownerDocument) throw new Error('notebook root required');
    const doc = root.ownerDocument;
    const zh = !!options.isChinese;
    const locale = options.locale || (zh ? 'zh-CN' : 'en');
    const openSettings = typeof options.onOpenSettings === 'function' ? options.onOpenSettings : null;
    const fetcher = options.fetchImpl || (typeof fetch === 'function' ? fetch.bind(globalThis) : null);
    if (!fetcher) throw new Error('fetch implementation required');
    const text = (en, cn) => zh ? cn : en;
    const state = {
      section: 'notes',
      items: [],
      item: null,
      peers: [],
      entries: [],
      targetId: '',
      trash: false,
      search: '',
      dirty: false,
      version: 0,
      savedVersion: 0,
      selectionSequence: 0,
      listSequence: 0,
      searchTimer: null,
      hasLoaded: false,
      saving: false,
      conflict: false,
      conflictKind: '',
      syncConflictTarget: null,
      conflictVersions: null,
      timer: null,
      busy: false,
      composing: false,
      preview: false,
      taskDraft: '',
      visible: false,
      syncTimer: null,
      sync: {
        loaded: false,
        available: null,
        unsupported: false,
        loading: false,
        saving: false,
        running: false,
        enabled: false,
        peerIds: [],
        discovered: [],
        status: null,
        message: '',
        discoveryFailed: false,
        detailsOpen: false,
      },
    };
    const el = (tag, cls, label) => {
      const node = doc.createElement(tag);
      if (cls) node.className = cls;
      if (label != null) node.textContent = label;
      return node;
    };
    const button = (label, action, cls) => {
      const node = el('button', cls || '', label);
      node.type = 'button';
      node.addEventListener('click', action);
      return node;
    };
    const storageKey = section => 'peercarry.notebook.last.' + section;
    const remember = (section, itemId) => {
      if (section === 'clipboard') return;
      try {
        const storage = doc.defaultView?.localStorage;
        if (itemId) storage?.setItem(storageKey(section), itemId);
        else storage?.removeItem(storageKey(section));
      } catch (_) {}
    };
    const recalled = section => {
      try { return doc.defaultView?.localStorage?.getItem(storageKey(section)) || ''; }
      catch (_) { return ''; }
    };
    const showEditor = value => root.classList.toggle('notebook-show-editor', value);
    const focusTitle = () => root.querySelector('.notebook-title-input')?.focus?.();
    const request = async (path, method, body) => {
      const response = await fetcher(path, {
        method: method || 'GET',
        headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
      let data;
      try {
        data = await response.json();
      } catch (_) {
        let raw = '';
        try {
          raw = await response.clone().text();
        } catch (__) {}
        data = raw ? { raw: raw.slice(0, 200) } : {};
      }
      if (!response.ok) {
        const message = data.message || data.error || data.raw || (
          response.status === 409 ? 'revision_conflict' : 'Request failed (' + response.status + ')'
        );
        const error = new Error(message);
        error.status = response.status;
        error.data = data;
        throw error;
      }
      return data;
    };
    const status = (message, cls) => {
      const node = root.querySelector('.notebook-status');
      if (!node) return;
      node.textContent = message || '';
      node.className = 'notebook-status' + (cls ? ' ' + cls : '');
      const retry = root.querySelector('.notebook-retry');
      if (retry) retry.hidden = cls !== 'error' || !state.dirty || state.conflict;
    };
    const snapshot = () => ({
      kind: state.item.kind,
      title: state.item.title || '',
      markdown: state.item.kind === 'markdown' ? state.item.markdown || '' : '',
      tasks: state.item.kind === 'todo'
        ? (state.item.tasks || []).map(task => ({
          id: task.id,
          text: task.text,
          done: !!task.done,
        }))
        : [],
      pinned: !!state.item.pinned,
    });

    const ctx = {
      root, doc, locale, openSettings, state, el, button, text, request, status,
      remember, showEditor, snapshot,
      id, normalize, limitCodepoints, limitUtf8, renderMarkdown, exportMarkdown,
      loadList, selectItem, createItem, flush, changed, showError,
    };

    const sync = createSyncController(ctx);
    ctx.syncErrorText = sync.syncErrorText;
    ctx.peerName = sync.peerName;
    ctx.renderSyncPanel = sync.renderSyncPanel;

    const conflicts = createConflictController(ctx);
    ctx.renderConflict = conflicts.renderConflict;
    ctx.renderSyncConflict = conflicts.renderSyncConflict;
    ctx.renderConflictVersions = conflicts.renderConflictVersions;
    ctx.viewConflicts = conflicts.viewConflicts;

    const clipboard = createClipboardController(ctx);

    const editor = createEditorController(ctx);
    ctx.renderList = editor.renderList;
    ctx.renderEditor = editor.renderEditor;
    ctx.renderPreview = editor.renderPreview;

    function shell() {
      root.replaceChildren();
      const wrapper = el('div', 'notebook-shell');
      const panel = el('section', 'notebook-panel notebook-list');
      panel.append(el('div', 'notebook-list-header'));
      panel.append(el('div', 'notebook-list-items'));
      panel.append(el('div', 'notebook-list-footer'));
      const syncCard = el('section', 'notebook-sync-card');
      syncCard.addEventListener('focusout', () => {
        const view = doc.defaultView;
        if (view?.setTimeout) view.setTimeout(() => {
          if (!syncCard.contains(doc.activeElement)) sync.renderSyncPanel();
        }, 0);
      });
      panel.append(syncCard);
      const editorSection = el('section', 'notebook-editor');
      wrapper.append(panel, editorSection);
      root.append(wrapper);
    }

    async function loadList(options) {
      options = options || {};
      if (state.section === 'clipboard') return clipboard.loadClipboard();
      const sequence = ++state.listSequence;
      const section = state.section, search = state.search, trash = state.trash;
      const kind = state.section === 'todo' ? 'todo' : 'markdown';
      const qs = new URLSearchParams({ kind, trash: String(state.trash) });
      if (state.search) qs.set('q', state.search);
      try {
        const items = normalize(await request('/v1/notebook?' + qs));
        if (sequence !== state.listSequence || section !== state.section || search !== state.search || trash !== state.trash) return;
        state.items = items;
        state.hasLoaded = true;
        editor.renderList(options);
        return true;
      } catch (error) {
        if (sequence !== state.listSequence || section !== state.section || search !== state.search || trash !== state.trash) return;
        state.items = [];
        editor.renderList(options);
        status(text('Could not load notes: ', '读取笔记失败：') + error.message, 'error');
        return false;
      }
    }

    async function selectItem(itemId) {
      const sequence = ++state.selectionSequence;
      if (!(await flush()) || sequence !== state.selectionSequence) return false;
      const previousId = state.item?.id;
      const version = state.version;
      const section = state.section;
      try {
        const selected = await request('/v1/notebook/' + encodeURIComponent(itemId));
        if (sequence !== state.selectionSequence || section !== state.section ||
            previousId !== state.item?.id || version !== state.version || state.dirty || state.composing) {
          return false;
        }
        state.item = selected;
        if (!selected.trashed) remember(section, selected.id);
        showEditor(true);
        state.conflict = false;
        state.conflictKind = '';
        state.syncConflictTarget = null;
        state.conflictVersions = null;
        state.dirty = false;
        state.version = state.savedVersion = 0;
        editor.renderEditor();
        return true;
      } catch (error) {
        if (sequence === state.selectionSequence) await showError(error, itemId);
        return false;
      }
    }

    async function createItem() {
      const sequence = ++state.selectionSequence;
      if (!(await flush()) || sequence !== state.selectionSequence) return;
      const previousId = state.item?.id;
      const version = state.version;
      const section = state.section;
      try {
        const kind = state.section === 'todo' ? 'todo' : 'markdown';
        const item = await request('/v1/notebook', 'POST', {
          kind,
          title: '',
          markdown: '',
          tasks: [],
          pinned: false,
        });
        if (sequence !== state.selectionSequence || section !== state.section ||
            previousId !== state.item?.id || version !== state.version || state.dirty || state.composing) {
          await loadList({ preserveEditor: true });
          status(text('New note created. Your current draft is kept.', '已新建笔记，当前编辑草稿已保留。'));
          return;
        }
        state.item = item;
        state.preview = false;
        remember(section, item.id);
        showEditor(true);
        state.dirty = false;
        state.conflict = false;
        state.conflictKind = '';
        state.syncConflictTarget = null;
        state.conflictVersions = null;
        state.version = state.savedVersion = 0;
        await loadList();
        editor.renderEditor();
        focusTitle();
      } catch (error) {
        showError(error);
      }
    }

    async function saveLoop() {
      if (state.saving || !state.item || !state.dirty || state.conflict || state.composing) return;
      state.saving = true;
      status(text('Saving…', '保存中…'));
      try {
        while (state.item && state.dirty && !state.conflict && !state.composing) {
          const version = state.version, body = { ...snapshot(), expected_revision: state.item.revision };
          const saved = await request('/v1/notebook/' + encodeURIComponent(state.item.id), 'PUT', body);
          state.item.revision = saved.revision; state.item.updated_at = saved.updated_at;
          state.savedVersion = version;
          if (state.version === version) {
            state.dirty = false;
            status(text('Saved', '已保存'));
            loadList({ preserveEditor: true });
          }
        }
      } catch (error) {
        if (error.status === 409) {
          state.conflict = true;
          if (error.data?.error === 'sync_conflict') {
            state.conflictKind = 'sync';
            state.syncConflictTarget = { id: state.item?.id, revision: state.item?.revision };
            status(text(
              'Another computer has a concurrent version. Your draft is kept.',
              '另一台电脑上有并发版本，当前草稿已保留。',
            ), 'conflict');
            editor.renderEditor();
          } else {
            state.conflictKind = 'revision';
            status(text(
              'Revision conflict: your draft is kept. Reload or save a copy.',
              '本机版本冲突：草稿已保留。可重新载入或另存副本。',
            ), 'conflict');
            conflicts.renderConflict();
          }
        } else {
          status(text('Save failed. Your draft is kept. ', '保存失败，草稿已保留。') + error.message, 'error');
        }
      } finally {
        state.saving = false;
      }
      return !state.dirty && !state.conflict;
    }

    async function flush() {
      clearTimeout(state.timer);
      if (state.composing) return false;
      // Leaving a list also keeps an unfinished composer entry.
      if (state.item?.kind === 'todo' && state.taskDraft.trim() && !state.conflict) {
        state.item.tasks.push({ id: id(), text: limitUtf8(state.taskDraft.trim(), 4096), done: false });
        state.taskDraft = '';
        state.version++;
        state.dirty = true;
        editor.renderEditor();
      }
      if (!state.dirty) return !state.conflict;
      while (state.saving) await new Promise(resolve => setTimeout(resolve, 0));
      if (state.dirty) await saveLoop();
      return !state.dirty && !state.conflict;
    }

    function changed() {
      state.version++;
      state.dirty = true;
      status(text('Waiting to save automatically', '等待自动保存'));
      clearTimeout(state.timer);
      if (!state.composing) state.timer = setTimeout(() => saveLoop(), 350);
      if (state.item?.kind === 'markdown') editor.renderPreview();
    }

    async function showError(error, itemId) {
      if (error?.data?.error === 'sync_conflict' && itemId) {
        const keepDraft = state.dirty && state.item?.id === itemId;
        state.syncConflictTarget = { id: itemId, revision: state.item?.id === itemId ? state.item.revision : undefined };
        state.conflictKind = 'sync';
        state.conflict = keepDraft;
        state.conflictVersions = null;
        if (!keepDraft) {
          try {
            state.item = await request('/v1/notebook/' + encodeURIComponent(itemId));
            state.dirty = false;
            state.version = state.savedVersion = 0;
          } catch (_) {}
        }
        editor.renderEditor();
        status(text(
          keepDraft ? 'Another computer has a concurrent version. Your draft is kept.' : 'This note has concurrent versions to review.',
          keepDraft ? '另一台电脑上有并发版本，当前草稿已保留。' : '这篇笔记存在需要处理的并发版本。',
        ), 'conflict');
        return;
      }
      if (error?.status === 409) {
        status(text('This note changed on the server. Reload it and try again.', '笔记版本已变化，请重新载入后再试。'), 'conflict');
        return;
      }
      status(text('Action failed: ', '操作失败：') + error.message, 'error');
    }

    function setSection(section) {
      if (!['notes', 'todo', 'clipboard'].includes(section)) return Promise.resolve(false);
      return (async () => {
        if (section === state.section) {
          if (!state.hasLoaded && section !== 'clipboard') {
            const loaded = await loadList();
            if (loaded) await restoreLast(section);
            await sync.refreshSync();
            sync.updateSyncRefreshTimer();
          }
          return true;
        }
        if (!(await flush())) return false;
        ++state.selectionSequence;
        ++state.listSequence;
        clearTimeout(state.searchTimer);
        state.section = section;
        state.hasLoaded = false;
        state.item = null;
        state.trash = false;
        state.search = '';
        const search = root.querySelector('.notebook-search');
        if (search) search.value = '';
        showEditor(section === 'clipboard');
        const editorSection = root.querySelector('.notebook-editor');
        editorSection.className = 'notebook-editor';
        sync.renderSyncPanel();
        const loaded = await loadList();
        if (section !== 'clipboard' && loaded) await restoreLast(section);
        if (section !== 'clipboard') await sync.refreshSync();
        sync.updateSyncRefreshTimer();
        return true;
      })();
    }

    function setVisible(visible) {
      state.visible = !!visible;
      if (state.visible && state.section !== 'clipboard' && !state.sync.loaded && !state.sync.loading) {
        sync.refreshSync();
      }
      sync.updateSyncRefreshTimer();
    }

    async function load() {
      const loaded = await loadList();
      if (state.section !== 'clipboard' && loaded) await restoreLast(state.section);
      if (state.section !== 'clipboard') await sync.refreshSync();
      return api;
    }

    async function restoreLast(section) {
      const itemId = recalled(section);
      if (!itemId || state.section !== section || state.item || state.search || state.trash) return;
      if (!state.items.some(item => item.id === itemId && !item.trashed)) {
        remember(section, '');
        return;
      }
      await selectItem(itemId);
    }

    const api = {
      setSection,
      setVisible,
      load,
      whenIdle: async () => {
        if ((state.dirty || state.taskDraft.trim()) && !state.conflict) await flush();
        while (state.saving) await new Promise(resolve => setTimeout(resolve, 0));
        return !state.dirty && !state.conflict;
      },
    };

    doc.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        for (const menu of [...root.querySelectorAll('.notebook-more'), ...root.querySelectorAll('.notebook-item-more')]) {
          if (menu.open) { menu.open = false; menu.querySelector('summary')?.focus?.(); }
        }
      }
      const saveKey = (event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey &&
        event.key?.toLowerCase() === 's';
      const composing = event.isComposing || event.keyCode === 229;
      if (!saveKey || composing || root.hidden || !root.contains(event.target)) return;
      event.preventDefault();
      flush();
    });
    doc.addEventListener('compositionstart', event => {
      if (root.contains(event.target)) {
        state.composing = true;
        clearTimeout(state.timer);
      }
    });
    doc.addEventListener('click', event => {
      for (const menu of [...root.querySelectorAll('.notebook-more'), ...root.querySelectorAll('.notebook-item-more')]) {
        if (!menu.contains(event.target)) menu.open = false;
      }
    });
    doc.addEventListener('compositionend', event => {
      if (root.contains(event.target)) {
        state.composing = false;
        if (state.dirty && !state.conflict) state.timer = setTimeout(() => saveLoop(), 350);
      }
    });

    shell();
    sync.renderSyncPanel();
    return api;
  }

  return { mount };
});
