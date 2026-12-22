(function (root, factory) {
  const mod = factory();
  if (typeof module === 'object' && module.exports) module.exports = mod;
  if (root) (root.__PeerCarryNotebookParts = root.__PeerCarryNotebookParts || {}).markdown = mod;
})(typeof window !== 'undefined' ? window : globalThis, function () {
  'use strict';

  const id = () => (
    typeof crypto !== 'undefined' && crypto.randomUUID
      ? crypto.randomUUID()
      : 'task-' + Date.now().toString(36) + Math.random().toString(36).slice(2)
  );
  const normalize = value => (
    Array.isArray(value) ? value : (value && Array.isArray(value.items) ? value.items : [])
  );
  const limitCodepoints = (value, max) => Array.from(String(value)).slice(0, max).join('');
  const limitUtf8 = (value, maxBytes) => {
    let out = '';
    let bytes = 0;
    for (const codepoint of String(value)) {
      const size = typeof TextEncoder === 'function'
        ? new TextEncoder().encode(codepoint).length
        : unescape(encodeURIComponent(codepoint)).length;
      if (bytes + size > maxBytes) break;
      out += codepoint;
      bytes += size;
    }
    return out;
  };

  function appendInline(doc, el, parent, value) {
    const pattern = /(`[^`]+`|\*\*[^*]+\*\*|__[^_]+__|\*[^*\n]+\*|_[^_\n]+_|\[[^\]]+\]\([^)]+\))/g;
    let position = 0;
    let match;
    while ((match = pattern.exec(value))) {
      if (match.index > position) {
        parent.append(doc.createTextNode(value.slice(position, match.index)));
      }
      const raw = match[0];
      let node;
      if (raw[0] === '`') {
        node = el('code', '', raw.slice(1, -1));
      } else if (raw.startsWith('**') || raw.startsWith('__')) {
        node = el('strong', '', raw.slice(2, -2));
      } else if (raw[0] === '*' || raw[0] === '_') {
        node = el('em', '', raw.slice(1, -1));
      } else {
        const link = /^\[([^\]]+)\]\(([^)]+)\)$/.exec(raw);
        let href = '';
        try {
          const url = new URL(link[2]);
          if (url.protocol === 'http:' || url.protocol === 'https:') href = url.href;
        } catch (_) {}
        if (href) {
          node = el('a', '', link[1]);
          node.href = href;
          node.target = '_blank';
          node.rel = 'noopener noreferrer';
        } else {
          node = doc.createTextNode(raw);
        }
      }
      parent.append(node);
      position = pattern.lastIndex;
    }
    if (position < value.length) parent.append(doc.createTextNode(value.slice(position)));
  }

  function renderMarkdown(doc, el, container, source) {
    container.replaceChildren();
    const lines = String(source || '').split(/\r?\n/);
    let index = 0;
    while (index < lines.length) {
      const line = lines[index];
      if (!line.trim()) {
        index++;
        continue;
      }
      const fence = line.match(/^\s*```/);
      if (fence) {
        const code = [];
        index++;
        while (index < lines.length && !/^\s*```/.test(lines[index])) code.push(lines[index++]);
        index++;
        container.append(el('pre', '', code.join('\n')));
        continue;
      }
      const heading = line.match(/^(#{1,6})\s+(.*)$/);
      if (heading) {
        const node = el('h' + heading[1].length);
        appendInline(doc, el, node, heading[2]);
        container.append(node);
        index++;
        continue;
      }
      if (/^\s*>/.test(line)) {
        const quote = el('blockquote');
        appendInline(doc, el, quote, line.replace(/^\s*>\s?/, ''));
        container.append(quote);
        index++;
        continue;
      }
      if (/^\s*([-*+] |\d+\. )/.test(line)) {
        const ordered = /^\s*\d+\./.test(line);
        const list = el(ordered ? 'ol' : 'ul');
        while (index < lines.length && /^\s*([-*+] |\d+\. )/.test(lines[index])) {
          const item = el('li');
          appendInline(doc, el, item, lines[index++].replace(/^\s*([-*+] |\d+\. )/, ''));
          list.append(item);
        }
        container.append(list);
        continue;
      }
      const paragraph = el('p');
      appendInline(doc, el, paragraph, line);
      container.append(paragraph);
      index++;
    }
  }

  function exportText(item) {
    const title = item.title || '';
    const content = item.kind === 'todo'
      ? (item.tasks || []).map(task => '- [' + (task.done ? 'x' : ' ') + '] ' + task.text).join('\n')
      : (item.markdown || '');
    return (title ? '# ' + title + '\n\n' : '') + content;
  }

  function exportMarkdown(el, item) {
    if (!item) return;
    const blob = new Blob([exportText(item)], { type: 'text/markdown;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const anchor = el('a');
    anchor.href = url;
    anchor.download = (item.title || 'note').replace(/[\\/:*?"<>|]/g, '_') + '.md';
    anchor.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  }

  return { id, normalize, limitCodepoints, limitUtf8, renderMarkdown, exportText, exportMarkdown };
});
