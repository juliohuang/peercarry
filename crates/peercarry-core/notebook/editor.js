(function (root, factory) {
  const mod = factory();
  if (typeof module === 'object' && module.exports) module.exports = mod;
  if (root) (root.__PeerCarryNotebookParts = root.__PeerCarryNotebookParts || {}).editor = mod;
})(typeof window !== 'undefined' ? window : globalThis, function () {
  'use strict';

  function createEditorController(ctx) {
    const {
      root, doc, locale, state, el, button, text, request, status, remember, showEditor,
      id, normalize, limitCodepoints, limitUtf8, renderMarkdown, exportMarkdown,
    } = ctx;

    const titleOf = item => item.title || text('Untitled', '未命名');
    const headerAction = (label, fn) => button(label, fn);

    function itemDate(value) {
      const date = new Date(value);
      if (!Number.isFinite(date.getTime())) return '';
      return date.toLocaleString(locale, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
    }

    function updateSelection() {
      for (const row of root.querySelectorAll('.notebook-item')) {
        const selected = row.dataset.id === state.item?.id;
        row.classList.toggle('active', selected);
        row.setAttribute('aria-current', String(selected));
      }
    }

    function renderPreview() {
      const preview = root.querySelector('.notebook-preview');
      if (preview && state.item) renderMarkdown(doc, el, preview, state.item.markdown || '');
    }

    function renderList(options) {
      options = options || {};
      const panel = root.querySelector('.notebook-panel');
      const head = panel.querySelector('.notebook-list-header');
      const list = panel.querySelector('.notebook-list-items');
      list.replaceChildren();
      const trashLabel = state.trash ? text('Notes', '笔记') : text('Recently Deleted', '最近删除');
      let search = head.querySelector('.notebook-search');
      if (!search) {
        const heading = el('div', 'notebook-list-heading');
        heading.append(el('h2', 'notebook-list-title'), el('span', 'notebook-list-count'));
        search = el('input', 'notebook-search');
        search.type = 'search';
        search.value = state.search;
        search.addEventListener('input', () => {
          state.search = search.value;
          ++state.listSequence;
          ++state.selectionSequence;
          clearTimeout(state.searchTimer);
          state.searchTimer = setTimeout(() => ctx.loadList({ preserveEditor: true }), 250);
        });
        const trashButton = headerAction(trashLabel, async () => {
          if (!(await ctx.flush())) return;
          ++state.selectionSequence;
          state.trash = !state.trash;
          await ctx.loadList({ preserveEditor: true });
        });
        trashButton.className = 'notebook-trash-toggle';
        const create = headerAction(text('New', '新建'), ctx.createItem);
        create.className = 'notebook-new primary';
        create.setAttribute('aria-label', text('New', '新建'));
        create.title = text('New', '新建');
        head.append(heading, create, search);
        panel.querySelector('.notebook-list-footer').append(trashButton);
      }
      const todo = state.section === 'todo';
      head.querySelector('.notebook-list-title').textContent = state.trash
        ? text('Recently Deleted', '最近删除') : todo ? text('My lists', '我的清单') : text('All notes', '全部笔记');
      head.querySelector('.notebook-list-count').textContent = String(state.items.length);
      search.placeholder = todo ? text('Search lists…', '搜索清单…') : text('Search notes…', '搜索笔记…');
      search.setAttribute('aria-label', search.placeholder);
      panel.querySelector('.notebook-trash-toggle').textContent = trashLabel;
      let wasPinned = false;
      for (const item of state.items) {
        if (item.pinned && !wasPinned && !state.trash) list.append(el('div', 'notebook-group-label', text('Pinned', '置顶')));
        wasPinned = item.pinned;
        const row = el('article', 'notebook-item');
        row.dataset.id = item.id;
        const open = button(titleOf(item), async () => {
          if (!(await ctx.flush())) return;
          await ctx.selectItem(item.id);
        });
        open.className = 'notebook-item-open';
        open.title = titleOf(item);
        row.append(open);
        if (item.pinned) row.append(el('span', 'notebook-pinned-marker', '◆'));
        const completed = Number.isFinite(item.completed_count) ? item.completed_count : (item.tasks || []).filter(task => task.done).length;
        const total = Number.isFinite(item.task_count) ? item.task_count : (item.tasks || []).length;
        row.append(el('p', '', todo ? text(`${completed} / ${total} completed`, `${completed} / ${total} 已完成`) : item.preview || ''));
        row.append(el('small', 'notebook-item-date', item.trashed ? text('In Recently Deleted', '已回收') : itemDate(item.updated_at)));
        if (Number(item.conflict_count) > 0) {
          row.append(el('small', 'notebook-conflict-badge', text(
            `${item.conflict_count} versions`,
            `${item.conflict_count} 个版本`,
          )));
        }
        if (item.trashed) {
          row.append(button(text('Restore', '恢复'), () => restoreItem(item)));
        } else {
          const actions = el('details', 'notebook-item-more');
          const summary = el('summary', '', '•••');
          summary.setAttribute('aria-label', text('Actions for ', '操作：') + titleOf(item));
          const menu = el('div', 'notebook-menu');
          actions.append(summary, menu);
          const pinLabel = item.pinned ? text('Unpin', '取消置顶') : text('Pin', '置顶');
          menu.append(button(pinLabel, async () => {
            if (!(await ctx.selectItem(item.id))) return;
            state.item.pinned = !state.item.pinned;
            ctx.changed();
            await ctx.flush();
            await ctx.loadList();
          }));
          menu.append(button(text('Delete', '回收'), async () => {
            if (!(await ctx.flush())) return;
            try {
              const fresh = await request('/v1/notebook/' + encodeURIComponent(item.id));
              await request('/v1/notebook/' + encodeURIComponent(item.id), 'DELETE', {
                expected_revision: fresh.revision,
              });
              if (state.item?.id === item.id) { state.item = null; remember(state.section, ''); showEditor(false); }
              await ctx.loadList();
              renderEditor();
              status(text('Moved to Recently Deleted', '已移入回收站'));
            } catch (error) {
              await ctx.showError(error, item.id);
            }
          }));
          row.append(actions);
        }
        list.append(row);
      }
      if (!state.items.length) list.append(el('p', 'notebook-list-empty', state.search
        ? text('No matches. Try another search.', '没有匹配内容，试试其他关键词。')
        : state.trash ? text('Recently Deleted is empty.', '最近删除为空。')
          : todo ? text('Create a list to get started.', '新建清单，记录接下来要做的事。') : text('Create your first note.', '新建笔记，记下此刻的想法。')));
      updateSelection();
      if (state.item) {
        const summary = state.items.find(item => item.id === state.item.id);
        if (summary) {
          if (Number.isFinite(summary.conflict_count)) state.item.conflict_count = summary.conflict_count;
          if (summary.version_id) state.item.version_id = summary.version_id;
        }
      }
      if (!options.preserveEditor && !state.item) renderEditor();
      ctx.renderSyncPanel();
    }

    function renderEditor() {
      const editor = root.querySelector('.notebook-editor'); editor.replaceChildren();
      updateSelection();
      if (!state.item || state.section === 'clipboard') {
        const empty = el('div', 'notebook-editor-empty');
        empty.append(el('span', 'notebook-empty-mark', state.section === 'todo' ? '✓' : '✎'),
          el('h2', '', state.section === 'todo' ? text('One step at a time', '把重要的事，一件件完成') : text('Room for your ideas', '让记录更简单')),
          el('p', '', text('Select an item or create something new.', '从左侧选择内容，或开始一条新记录。')),
          button(text('Start writing', '开始记录'), ctx.createItem, 'primary'));
        editor.append(empty);
        return;
      }

      const header = el('header', 'notebook-editor-header');
      header.append(button(text('Back to list', '返回列表'), async () => {
        if (await ctx.flush()) {
          showEditor(false);
          ctx.loadList({ preserveEditor: true });
        }
      }, 'notebook-back'));
      const title = el('input', 'notebook-title-input');
      title.value = state.item.title || '';
      title.placeholder = text('Title', '标题');
      title.setAttribute('aria-label', text('Title', '标题'));
      title.addEventListener('input', () => {
        title.value = limitCodepoints(title.value, 200);
        state.item.title = title.value;
        ctx.changed();
      });
      const heading = el('div', 'notebook-editor-heading');
      heading.append(title, el('small', 'notebook-editor-date', itemDate(state.item.updated_at)));
      header.append(heading);
      if (state.item.kind === 'markdown') {
        const modes = el('div', 'notebook-modes');
        modes.setAttribute('role', 'group');
        modes.setAttribute('aria-label', text('Note view', '笔记视图'));
        const changeMode = previewMode => {
          const input = root.querySelector('.notebook-markdown-input');
          const preview = root.querySelector('.notebook-preview');
          state.preview = previewMode;
          input.hidden = previewMode;
          preview.hidden = !previewMode;
          edit.setAttribute('aria-pressed', String(!previewMode));
          view.setAttribute('aria-pressed', String(previewMode));
          if (previewMode) renderPreview();
          else input.focus?.();
        };
        const edit = button(text('Edit', '编辑'), () => changeMode(false));
        const view = button(text('Preview', '预览'), () => changeMode(true));
        edit.setAttribute('aria-pressed', String(!state.preview));
        view.setAttribute('aria-pressed', String(state.preview));
        modes.append(edit, view);
        header.append(modes);
      }
      const more = el('details', 'notebook-more');
      const moreLabel = el('summary', '', '•••');
      moreLabel.setAttribute('aria-label', text('More actions', '更多操作'));
      const menu = el('div', 'notebook-menu');
      menu.append(button(text('Save', '保存'), ctx.flush, 'notebook-save'),
        button(text('Export .md', '导出 .md'), () => exportMarkdown(el, state.item)),
        button(text('Send to device', '发送到设备'), share));
      more.append(moreLabel, menu);
      header.append(more);
      editor.append(header);
      if (state.item.kind === 'markdown') {
        const input = el('textarea', 'notebook-markdown-input');
        input.value = state.item.markdown || '';
        input.setAttribute('aria-label', text('Markdown content', 'Markdown 正文'));
        input.placeholder = text('Write in Markdown…', '使用 Markdown 记录想法…');
        input.hidden = state.preview;
        input.addEventListener('input', () => {
          state.item.markdown = input.value;
          ctx.changed();
        });
        const preview = el('div', 'notebook-preview');
        preview.hidden = !state.preview;
        editor.append(input, preview);
        renderPreview();
      } else {
        const body = el('div', 'notebook-todo-body');
        const progressLabel = el('p', 'notebook-task-progress-label');
        const progress = el('progress', 'notebook-task-progress');
        progress.setAttribute('aria-label', text('Completed tasks', '已完成任务'));
        body.append(progressLabel, progress);
        const composer = el('div', 'notebook-task-composer');
        const draft = el('input', 'notebook-task-composer-input');
        draft.value = state.taskDraft;
        draft.placeholder = text('Add a task, press Enter to continue', '添加待办，按 Enter 继续');
        draft.setAttribute('aria-label', text('New task', '新待办'));
        draft.addEventListener('input', () => {
          draft.value = limitUtf8(draft.value, 4096);
          state.taskDraft = draft.value;
          state.version++;
          status(text('Press Enter to add; leaving this list also saves it.', '按 Enter 添加，离开清单时也会保存。'));
        });
        const commit = () => {
          const value = draft.value.trim();
          state.taskDraft = '';
          addTask(value, Boolean(value));
        };
        draft.addEventListener('keydown', event => {
          if (event.key !== 'Enter' || event.repeat || event.isComposing || event.keyCode === 229 || state.composing || !draft.value.trim()) return;
          event.preventDefault();
          commit();
        });
        composer.append(button(text('Add task', '添加任务'), commit, 'notebook-add-task'), draft);
        body.append(composer);
        const pendingTitle = el('h3', 'notebook-task-group-title', text('To do', '待完成'));
        const tasks = el('div', 'notebook-tasks');
        const completed = el('details', 'notebook-completed');
        completed.open = true;
        const completedLabel = el('summary', 'notebook-completed-label');
        const doneTasks = el('div', 'notebook-done-tasks');
        completed.append(completedLabel, doneTasks);
        body.append(pendingTitle, tasks, completed);
        const updateProgress = () => {
          const all = state.item.tasks || [], done = all.filter(task => task.done).length;
          progressLabel.textContent = text(`${done} / ${all.length} completed`, `${done} / ${all.length} 已完成`);
          progress.max = Math.max(1, all.length);
          progress.value = done;
          completedLabel.textContent = text(`Completed ${done}`, `已完成 ${done}`);
          completed.hidden = done === 0;
          pendingTitle.hidden = all.every(task => task.done);
        };
        (state.item.tasks || []).forEach((task, index) => {
          const row = el('div', 'notebook-task-row');
          row.classList.toggle('done', !!task.done);
          const checkbox = el('input');
          checkbox.type = 'checkbox';
          checkbox.checked = !!task.done;
          checkbox.setAttribute('aria-label', text('Mark task complete: ', '标记任务完成：') + task.text);
          checkbox.addEventListener('change', () => {
            task.done = checkbox.checked;
            row.classList.toggle('done', task.done);
            (task.done ? doneTasks : tasks).append(row);
            updateProgress();
            ctx.changed();
          });
          const field = el('input', 'notebook-task-input');
          field.value = task.text;
          field.dataset.taskId = task.id;
          field.setAttribute('aria-label', text('Task text', '待办内容'));
          field.addEventListener('input', () => {
            field.value = limitUtf8(field.value, 4096);
            task.text = field.value;
            checkbox.setAttribute('aria-label', text('Mark task complete: ', '标记任务完成：') + task.text);
            ctx.changed();
          });
          field.addEventListener('keydown', event => {
            if (event.key !== 'Enter' || event.repeat || event.isComposing || event.keyCode === 229 || state.composing || !task.text.trim()) return;
            event.preventDefault();
            addTask();
          });
          row.append(
            checkbox,
            field,
            button(text('Remove', '删除'), () => {
              state.item.tasks.splice(index, 1);
              ctx.changed();
              renderEditor();
            }),
          );
          (task.done ? doneTasks : tasks).append(row);
        });
        updateProgress();
        editor.append(body);
      }
      const saveStatus = el('div', 'notebook-status');
      saveStatus.setAttribute('role', 'status');
      saveStatus.setAttribute('aria-live', 'polite');
      const retry = button(text('Retry save', '重试保存'), ctx.flush, 'notebook-retry');
      retry.hidden = true;
      editor.append(saveStatus, retry);
      if (!state.dirty && !state.conflict) status(text('Saved', '已保存'));
      if (state.conflictKind === 'revision') ctx.renderConflict();
      else if (state.conflictKind === 'sync') ctx.renderSyncConflict();
      else if (Number(state.item.conflict_count) > 0) {
        const note = el('div', 'notebook-sync-conflict');
        note.append(
          el('p', '', text(
            `${state.item.conflict_count} concurrent versions need a choice before they can be reconciled.`,
            `${state.item.conflict_count} 个并发版本需要明确选择后才能合并。`,
          )),
          button(text('Review versions', '查看版本'), () => ctx.viewConflicts(state.item.id)),
        );
        editor.append(note);
      }
      ctx.renderConflictVersions();
    }

    function addTask(value, focusComposer) {
      if (state.composing || !state.item || state.item.kind !== 'todo') return;
      const taskId = id();
      state.item.tasks.push({ id: taskId, text: typeof value === 'string' ? limitUtf8(value, 4096) : '', done: false });
      ctx.changed();
      renderEditor();
      if (focusComposer) root.querySelector('.notebook-task-composer-input')?.focus?.();
      else Array.from(root.querySelectorAll('.notebook-task-input')).find(field => field.dataset.taskId === taskId)?.focus?.();
    }

    async function share() {
      if (!state.item || state.busy) return;
      try {
        state.peers = normalize(await request('/v1/peers'))
          .filter(peer => peer && typeof peer.node_id === 'string');
      } catch (error) {
        ctx.showError(error);
        return;
      }

      const select = el('select', 'notebook-peer-filter');
      select.setAttribute('aria-label', text('Choose exact device', '选择设备'));
      const placeholder = el('option');
      placeholder.value = '';
      placeholder.textContent = text('Choose a device', '选择设备');
      select.append(placeholder);
      for (const peer of state.peers) {
        const option = el('option');
        option.value = peer.node_id;
        option.textContent = peer.name || peer.host || peer.node_id;
        select.append(option);
      }

      const send = button(text('Confirm send', '确认发送'), async () => {
        const target = select.value;
        if (!target) {
          status(text('Choose a device first.', '请先选择设备。'), 'error');
          return;
        }
        if (state.busy) return;
        state.busy = true;
        send.disabled = true;
        let published = false;
        try {
          if (!(await ctx.flush())) return;
          const publication = await request(
            '/v1/notebook/' + encodeURIComponent(state.item.id) + '/publish',
            'POST',
            { expected_revision: state.item.revision },
          );
          if (!publication.entry_id) throw new Error('Missing entry_id');
          published = true;
          await request('/v1/transfers', 'POST', {
            operation: 'send',
            node_id: target,
            entry_id: publication.entry_id,
            expires_in_secs: 86400,
          });
          status(text('Queued for sending', '已加入发送队列'));
        } catch (error) {
          const message = published
            ? text(
              'Export entered local history; send failed and was not delivered. ',
              '内容已导出到本机历史；发送失败，未确认送达。',
            )
            : text('Share failed before export; not delivered. ', '导出前分享失败，未确认送达。');
          status(message + error.message, 'error');
        } finally {
          state.busy = false;
          send.disabled = false;
          dialog.remove();
        }
      });
      const dialog = el('div', 'notebook-share-dialog');
      dialog.append(
        select,
        send,
        button(text('Cancel', '取消'), () => dialog.remove()),
      );
      root.append(dialog);
    }

    async function restoreItem(item) {
      const sequence = ++state.selectionSequence;
      if (!(await ctx.flush()) || sequence !== state.selectionSequence) return false;
      const previousId = state.item?.id;
      const version = state.version;
      const section = state.section;
      try {
        const updated = await request(
          '/v1/notebook/' + encodeURIComponent(item.id) + '/restore',
          'POST',
          { expected_revision: item.revision },
        );
        if (sequence !== state.selectionSequence || section !== state.section ||
            previousId !== state.item?.id || version !== state.version || state.dirty || state.composing) {
          await ctx.loadList({ preserveEditor: true });
          status(text('Note restored. Your current draft is kept.', '笔记已恢复，当前编辑草稿已保留。'));
          return false;
        }
        state.item = updated;
        remember(section, updated.id);
        showEditor(true);
        state.trash = false;
        state.conflict = false;
        state.conflictKind = '';
        state.syncConflictTarget = null;
        state.conflictVersions = null;
        state.dirty = false;
        state.version = state.savedVersion = 0;
        renderEditor();
        await ctx.loadList({ preserveEditor: true });
        return true;
      } catch (error) {
        if (sequence === state.selectionSequence) await ctx.showError(error, item.id);
        return false;
      }
    }

    return { renderList, renderEditor, addTask, renderPreview, share, restoreItem };
  }

  return { createEditorController };
});
