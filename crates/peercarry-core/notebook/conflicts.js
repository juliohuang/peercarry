(function (root, factory) {
  const mod = factory();
  if (typeof module === 'object' && module.exports) module.exports = mod;
  if (root) (root.__PeerCarryNotebookParts = root.__PeerCarryNotebookParts || {}).conflicts = mod;
})(typeof window !== 'undefined' ? window : globalThis, function () {
  'use strict';

  function createConflictController(ctx) {
    const { root, locale, state, el, button, text, request, status } = ctx;

    function renderConflict() {
      const editor = root.querySelector('.notebook-editor');
      let box = editor.querySelector('.notebook-conflict');
      if (box) return;

      box = el('div', 'notebook-conflict');
      box.append(
        button(text('Reload server version', '重新载入服务器版本'), async () => {
          try {
            state.item = await request('/v1/notebook/' + encodeURIComponent(state.item.id));
            state.conflict = false;
            state.conflictKind = '';
            state.dirty = false;
            ctx.renderEditor();
          } catch (error) {
            await ctx.showError(error, state.item?.id);
          }
        }),
        button(text('Save as copy', '另存副本'), async () => {
          const previous = state.item;
          try {
            const copy = await request('/v1/notebook', 'POST', ctx.snapshot());
            copy.title = (previous.title || '') + text(' (copy)', '（副本）');
            state.item = copy;
            state.conflict = false;
            state.conflictKind = '';
            state.syncConflictTarget = null;
            state.dirty = true;
            state.version++;
            ctx.renderEditor();
            await ctx.flush();
            await ctx.loadList();
          } catch (error) {
            ctx.showError(error);
          }
        }),
      );
      editor.append(box);
    }

    function renderSyncConflict() {
      const editor = root.querySelector('.notebook-editor');
      const box = el('div', 'notebook-conflict notebook-sync-conflict');
      box.append(el('p', '', text(
        state.dirty
          ? 'This note has concurrent versions. Your draft is kept until you choose what to do.'
          : 'This note has concurrent versions that need an explicit choice.',
        state.dirty
          ? '这篇笔记存在并发版本。完成选择前，当前草稿会保留。'
          : '这篇笔记存在并发版本，需要明确选择要保留的版本。',
      )));
      box.append(button(text('View conflict versions', '查看冲突版本'), () => viewConflicts(state.syncConflictTarget?.id || state.item?.id)));
      if (state.dirty) box.append(button(text('Save draft as copy', '将草稿另存为新笔记'), saveDraftAsCopyForSyncConflict));
      editor.append(box);
    }

    function renderConflictVersions() {
      const details = state.conflictVersions;
      if (!details || details.id !== state.item?.id) return;
      const panel = el('section', 'notebook-conflict-versions');
      panel.append(el('h3', '', text('Choose a version to keep', '选择要保留的版本')));
      panel.append(el('p', '', text(
        'Only an explicit choice resolves these versions. Device names are shown when known.',
        '需要明确选择一个版本才能完成处理；可识别的电脑将显示其名称。',
      )));
      if (details.loading) {
        panel.append(el('p', '', text('Loading versions…', '正在读取版本…')));
      } else if (details.error) {
        panel.append(el('p', 'notebook-conflict-error', details.error));
      } else if (!details.versions.length) {
        panel.append(el('p', '', text('No concurrent versions remain.', '当前没有待处理的并发版本。')));
      } else {
        for (const version of details.versions) {
          const card = el('article', 'notebook-conflict-version');
          const name = version.title || text('Untitled', '未命名');
          card.append(el('strong', '', name));
          card.append(el('small', '', ctx.peerName(version.device_id)));
          if (version.updated_at) {
            const date = new Date(version.updated_at);
            if (Number.isFinite(date.getTime())) card.append(el('small', '', date.toLocaleString(locale)));
          }
          const preview = el('details', 'notebook-conflict-preview');
          preview.append(el('summary', '', text('Preview content', '预览内容')));
          if (version.kind === 'todo') {
            const tasks = el('ul');
            for (const task of Array.isArray(version.tasks) ? version.tasks : []) {
              tasks.append(el('li', '', `${task?.done ? '✓ ' : ''}${String(task?.text || '')}`));
            }
            preview.append(tasks);
          } else {
            preview.append(el('pre', '', String(version.markdown || '')));
          }
          const keep = button(text('Keep this version', '保留此版本'), () => resolveConflictVersion(version.version_id), 'primary');
          keep.disabled = state.dirty || state.saving || !version.version_id;
          card.append(preview, keep);
          panel.append(card);
        }
      }
      root.querySelector('.notebook-editor').append(panel);
    }

    async function viewConflicts(itemId) {
      const targetId = itemId || state.item?.id;
      if (!targetId) return;
      if (state.dirty) {
        state.conflict = true;
        state.conflictKind = 'sync';
        state.syncConflictTarget = { id: targetId, revision: state.item?.revision };
        status(text(
          'Save your draft as a copy before resolving versions.',
          '请先将草稿另存为新笔记，再处理冲突版本。',
        ), 'conflict');
        ctx.renderEditor();
        return;
      }
      state.conflictVersions = { id: targetId, loading: true, versions: [], error: '' };
      state.syncConflictTarget = { id: targetId, revision: state.item?.revision };
      ctx.renderEditor();
      try {
        const fresh = await request('/v1/notebook/' + encodeURIComponent(targetId));
        const response = await request('/v1/notebook/' + encodeURIComponent(targetId) + '/conflicts');
        if (state.item?.id === targetId) state.item = fresh;
        state.syncConflictTarget = { id: targetId, revision: fresh.revision };
        state.conflictVersions = {
          id: targetId,
          loading: false,
          versions: Array.isArray(response.versions) ? response.versions : [],
          error: '',
        };
        ctx.renderEditor();
      } catch (error) {
        state.conflictVersions = {
          id: targetId,
          loading: false,
          versions: [],
          error: error.status === 404
            ? text('Conflict versions are unavailable in this service version.', '当前服务版本暂不支持读取冲突版本。')
            : ctx.syncErrorText(error),
        };
        ctx.renderEditor();
      }
    }

    async function saveDraftAsCopyForSyncConflict() {
      if (!state.item || !state.dirty || state.saving) return false;
      const targetId = state.syncConflictTarget?.id || state.item.id;
      const draft = ctx.snapshot();
      draft.title = (draft.title || '') + text(' (copy)', '（副本）');
      let savedCopy;
      try {
        savedCopy = await request('/v1/notebook', 'POST', draft);
      } catch (error) {
        status(text(
          'Could not save the draft as a copy; the original draft is still kept. ',
          '另存副本失败，原草稿仍已保留。',
        ) + error.message, 'error');
        return false;
      }
      state.item = savedCopy;
      state.dirty = false;
      state.conflict = false;
      state.conflictKind = '';
      state.version = state.savedVersion = 0;
      state.syncConflictTarget = null;
      state.conflictVersions = null;
      await ctx.loadList({ preserveEditor: true });
      ctx.renderEditor();
      let original;
      try {
        original = await request('/v1/notebook/' + encodeURIComponent(targetId));
      } catch (error) {
        status(text(
          'Draft saved as a separate note, but the original could not be reloaded yet.',
          '草稿已另存为新笔记，但暂时无法重新读取原笔记。',
        ), 'error');
        return true;
      }
      try {
        state.item = original;
        state.dirty = false;
        state.version = state.savedVersion = 0;
        state.syncConflictTarget = { id: targetId, revision: original.revision };
        state.conflictVersions = null;
        await ctx.loadList({ preserveEditor: true });
        ctx.renderEditor();
        status(text(
          'Draft saved as a separate note. Choose a version to resolve the original.',
          '草稿已另存为新笔记。现在请选择原笔记要保留的版本。',
        ));
        await viewConflicts(targetId);
        return true;
      } catch (error) {
        status(text('Draft saved as a copy, but conflict versions could not be loaded. ', '草稿已另存，但暂时无法读取冲突版本。') + error.message, 'error');
        return false;
      }
    }

    async function resolveConflictVersion(versionId) {
      const target = state.syncConflictTarget;
      if (!target || !versionId) return false;
      if (state.dirty) {
        status(text('Save the draft as a copy before resolving.', '请先将草稿另存为新笔记，再处理冲突。'), 'conflict');
        return false;
      }
      try {
        const resolved = await request('/v1/notebook/' + encodeURIComponent(target.id) + '/resolve', 'POST', {
          expected_revision: state.item?.id === target.id ? state.item.revision : target.revision,
          version_id: versionId,
        });
        state.item = resolved;
        state.dirty = false;
        state.conflict = false;
        state.conflictKind = '';
        state.syncConflictTarget = null;
        state.conflictVersions = null;
        await ctx.loadList({ preserveEditor: true });
        ctx.renderEditor();
        status(text('Versions resolved. The chosen content is now the local note.', '冲突已处理，所选内容已成为本机笔记。'));
        return true;
      } catch (error) {
        if (error.status === 409) {
          status(text(
            'The conflict changed. Review the latest versions and choose again.',
            '冲突版本已变化，请刷新后重新选择。',
          ), 'conflict');
          await viewConflicts(target.id);
          return false;
        }
        status(text('Could not resolve versions. ', '处理冲突失败。') + error.message, 'error');
        return false;
      }
    }

    return {
      renderConflict,
      renderSyncConflict,
      renderConflictVersions,
      viewConflicts,
      saveDraftAsCopyForSyncConflict,
      resolveConflictVersion,
    };
  }

  return { createConflictController };
});
