(() => {
  htmx.config.defaultSettleDelay = 0;
  const waiting = new Map();
  let pointerIn = null;
  let opened = false;
  let stale = false;

  const versionOf = (html) => Number((/data-v="(\d+)"/.exec(html) || [])[1] || 0);
  const later = () => setTimeout(applyWaiting);

  function edited(root) {
    return [...root.querySelectorAll('input, textarea, select')].some((field) => {
      if (field.type === 'checkbox') return field.checked !== field.defaultChecked;
      if (field.tagName === 'SELECT') {
        const initial = [...field.options].find((o) => o.defaultSelected) || field.options[0];
        return field.value !== (initial ? initial.value : '');
      }
      return field.value !== field.defaultValue;
    });
  }

  function busy(root) {
    const focused = document.activeElement;
    return (focused && root.contains(focused) && focused.matches('input, textarea, select'))
      || (pointerIn && root.contains(pointerIn))
      || root.matches('.htmx-request') || !!root.querySelector('.htmx-request')
      || edited(root);
  }

  function keepFor(id, html) {
    const kept = waiting.get(id);
    if (!kept || versionOf(html) >= versionOf(kept)) waiting.set(id, html);
  }

  function applyWaiting() {
    for (const [id, html] of [...waiting]) {
      const target = document.getElementById(id);
      if (!target) { waiting.delete(id); continue; }
      if (busy(target)) continue;
      waiting.delete(id);
      if (versionOf(html) >= Number(target.dataset.v || 0)) htmx.swap(target, html, { swapStyle: 'outerHTML' });
    }
    const guarded = [...document.querySelectorAll('[data-guard]')];
    const flash = document.getElementById('flash');
    const errorShown = flash && !flash.hidden;
    if (stale && !errorShown && guarded.every((el) => !busy(el))) location.reload();
  }

  function showError(text) {
    const flash = document.getElementById('flash');
    flash.querySelector('pre').textContent = text;
    flash.hidden = false;
  }

  function working(button) {
    if (!button || button.tagName !== 'BUTTON' || button.disabled) return;
    button.dataset.label = button.textContent;
    button.textContent = button.dataset.working || 'Working…';
    button.disabled = true;
  }

  function restore(button) {
    if (!button || button.dataset.label === undefined) return;
    button.textContent = button.dataset.label;
    delete button.dataset.label;
    button.disabled = false;
  }

  document.addEventListener('htmx:sseBeforeMessage', (event) => {
    const target = event.target;
    const html = event.detail.data;
    if (target.hasAttribute('data-stale')) {
      event.preventDefault();
      stale = true;
      later();
      return;
    }
    if (!target.hasAttribute('data-guard')) return;
    if (versionOf(html) < Number(target.dataset.v || 0)) {
      event.preventDefault();
    } else if (busy(target)) {
      event.preventDefault();
      keepFor(target.id, html);
    }
  });

  document.addEventListener('htmx:sseOpen', () => {
    if (opened) { stale = true; later(); }
    opened = true;
    document.documentElement.dataset.live = 'open';
  });

  document.addEventListener('htmx:beforeSwap', (event) => {
    const target = event.detail.target;
    if (event.detail.shouldSwap && target?.dataset?.v
      && versionOf(event.detail.serverResponse) < Number(target.dataset.v)) {
      event.detail.shouldSwap = false;
    }
  });

  document.addEventListener('htmx:beforeRequest', (event) => working(event.detail.elt));
  document.addEventListener('htmx:afterRequest', (event) => { restore(event.detail.elt); later(); });
  document.addEventListener('htmx:responseError', (event) => showError(event.detail.xhr.responseText || event.detail.xhr.statusText));
  document.addEventListener('htmx:sendError', () => showError('the server did not answer'));
  document.addEventListener('submit', (event) => {
    if (!event.defaultPrevented && event.target.method === 'post') working(event.submitter);
  });

  document.addEventListener('pointerdown', (event) => { pointerIn = event.target; }, true);
  for (const name of ['pointerup', 'pointercancel']) {
    document.addEventListener(name, () => { pointerIn = null; later(); }, true);
  }
  document.addEventListener('focusout', later);
  document.addEventListener('input', later);
  const foldKey = (block, part) => `ai-dev.fold.${block.id.replace(/^b-/, '')}.${part}`;

  function remember(block, part, fold) {
    try { localStorage.setItem(foldKey(block, part), fold); } catch {}
  }

  function stored(block, part) {
    try { return localStorage.getItem(foldKey(block, part)); } catch { return null; }
  }

  function applyStoredFolds(root) {
    const blocks = [root, ...root.querySelectorAll('.block')].filter((el) => el.matches('.block[id^="b-"]'));
    for (const block of blocks) {
      for (const part of block.querySelectorAll('details.part')) {
        const fold = stored(block, part.dataset.fold);
        if (fold) part.open = fold === 'open';
      }
    }
  }

  document.addEventListener('htmx:load', (event) => applyStoredFolds(event.detail.elt));

  const lastRunPlaces = new Map();
  const sitsAtBottom = (box) => box.scrollHeight - box.scrollTop - box.clientHeight < 2;

  function placeLastRun(box) {
    const place = lastRunPlaces.get(box.closest('article')?.id);
    box.scrollTop = !place || place.atBottom ? box.scrollHeight : place.top;
  }

  document.addEventListener('htmx:load', (event) => {
    const root = event.detail.elt;
    if (root.matches?.('pre.last-run')) placeLastRun(root);
    root.querySelectorAll?.('pre.last-run').forEach(placeLastRun);
  });
  document.addEventListener('htmx:beforeSwap', (event) => {
    const card = event.detail.target?.closest?.('article');
    const box = card?.querySelector('pre.last-run');
    if (box) lastRunPlaces.set(card.id, { atBottom: sitsAtBottom(box), top: box.scrollTop });
  });
  document.addEventListener('htmx:afterSwap', () => {
    for (const card of lastRunPlaces.keys()) {
      const box = document.getElementById(card)?.querySelector('pre.last-run');
      if (box) placeLastRun(box);
    }
  });
  document.addEventListener('htmx:afterSettle', () => lastRunPlaces.clear());

  document.addEventListener('click', (event) => {
    const summary = event.target.closest('details.part > summary');
    if (summary) {
      const part = summary.parentElement;
      remember(part.closest('.block'), part.dataset.fold, part.open ? 'folded' : 'open');
    }
  });

  document.addEventListener('click', (event) => {
    const edit = event.target.closest('.block a.edit');
    if (!edit) return;
    event.preventDefault();
    const block = edit.closest('.block');
    block.querySelector('pre.script').hidden = true;
    const field = block.querySelector('textarea[name=code]');
    field.hidden = false;
    field.focus();
    edit.replaceWith('· editing');
  });

  document.addEventListener('click', (event) => {
    if (!event.target.matches('#flash button')) return;
    event.target.closest('#flash').hidden = true;
    later();
  });

  const onMac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
  const finderLink = () => document.querySelector('header nav a.finder');
  let finder = null;

  if (onMac && finderLink()) finderLink().querySelector('kbd').textContent = '⌘ K';

  function isFinderKey(event) {
    const modifier = onMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
    return modifier && !event.altKey && !event.shiftKey
      && (event.key.toLowerCase() === 'k' || event.code === 'KeyK');
  }

  document.addEventListener('keydown', (event) => {
    if (finder && event.key === 'Escape') {
      event.preventDefault();
      closeFinder();
    } else if (isFinderKey(event) && finderLink()) {
      event.preventDefault();
      openFinder();
    }
  });

  document.addEventListener('click', (event) => {
    if (!event.target.closest('header nav a.finder')) return;
    event.preventDefault();
    openFinder();
  });

  async function openFinder() {
    if (finder) { finder.input.focus(); return; }
    const over = document.createElement('div');
    over.className = 'over';
    over.id = 'finder';
    over.innerHTML = '<div class="palette" role="dialog" aria-label="Find a block or a button">'
      + '<input placeholder="block or button name" autocomplete="off" autocapitalize="none" spellcheck="false">'
      + '<div class="rows"></div>'
      + '<div class="hint"><kbd>↑</kbd> <kbd>↓</kbd> move · <kbd>Enter</kbd> opens · <kbd>Esc</kbd> closes</div></div>';
    document.body.append(over);
    finder = { over, input: over.querySelector('input'), list: over.querySelector('.rows'), rows: null, shown: [], selected: 0 };
    over.addEventListener('click', (event) => {
      if (event.target === over) closeFinder();
      else if (event.target.closest('a.r')) closeFinder();
    });
    finder.input.addEventListener('input', () => { finder.selected = 0; showRows(); });
    finder.input.addEventListener('keydown', moveOrOpen);
    finder.input.focus();
    const opened = finder;
    const rows = await finderRows();
    if (finder !== opened) return;
    if (rows) {
      finder.rows = rows;
      showRows();
    } else {
      finder.list.replaceChildren(notice('The names did not load; reload the page to sign in again.'));
    }
  }

  async function finderRows() {
    try {
      const response = await fetch('/find', { headers: { accept: 'application/json' } });
      return response.ok && !response.redirected ? await response.json() : null;
    } catch {
      return null;
    }
  }

  function closeFinder() {
    finder.over.remove();
    finder = null;
  }

  function showRows() {
    if (!finder.rows) return;
    const typed = finder.input.value.trim();
    finder.shown = finder.rows
      .map((row, order) => ({ row, order, match: matchOf(row.name, typed) }))
      .filter((candidate) => candidate.match)
      .sort((a, b) => a.match.rank - b.match.rank || a.order - b.order);
    finder.list.replaceChildren(...finder.shown.map(({ row, match }) => rowLink(row, match.marks)));
    if (!finder.shown.length) finder.list.append(nothingFound(typed));
    select();
  }

  function matchOf(name, typed) {
    const lower = name.toLowerCase();
    const wanted = typed.toLowerCase();
    const at = lower.indexOf(wanted);
    const span = (start) => [...wanted].map((_, offset) => start + offset);
    if (at === 0) return { rank: 0, marks: span(0) };
    if (at > 0) return { rank: 1, marks: span(at) };
    const marks = [];
    for (const letter of wanted) {
      const found = lower.indexOf(letter, marks.length ? marks[marks.length - 1] + 1 : 0);
      if (found < 0) return null;
      marks.push(found);
    }
    return { rank: 2, marks };
  }

  function rowLink(row, marks) {
    const link = document.createElement('a');
    link.className = 'r';
    link.href = row.href;
    const session = Object.assign(document.createElement('span'), { className: 'to', textContent: `→ ${row.session}` });
    const kind = Object.assign(document.createElement('span'), { className: 'kindof', textContent: row.kind });
    link.append(markedName(row.name, marks), session, kind);
    return link;
  }

  function markedName(name, marks) {
    const bold = document.createElement('b');
    let start = 0;
    while (start < name.length) {
      const marked = marks.includes(start);
      let end = start;
      while (end < name.length && marks.includes(end) === marked) end += 1;
      const text = name.slice(start, end);
      bold.append(marked ? Object.assign(document.createElement('mark'), { textContent: text }) : text);
      start = end;
    }
    return bold;
  }

  function nothingFound(typed) {
    return notice(typed ? `No block or button is named like "${typed}".` : 'No named blocks or buttons yet.');
  }

  function notice(text) {
    return Object.assign(document.createElement('div'), { className: 'none', textContent: text });
  }

  function select() {
    [...finder.list.querySelectorAll('a.r')].forEach((link, index) => {
      link.classList.toggle('sel', index === finder.selected);
      if (index === finder.selected) link.scrollIntoView({ block: 'nearest' });
    });
  }

  function moveOrOpen(event) {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      finder.selected = Math.min(Math.max(finder.selected + step, 0), Math.max(finder.shown.length - 1, 0));
      select();
    } else if (event.key === 'Enter') {
      event.preventDefault();
      const chosen = finder.shown[finder.selected];
      if (!chosen) return;
      closeFinder();
      location.assign(chosen.row.href);
    }
  }
})();
