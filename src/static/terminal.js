(() => {
  const byId = id => document.getElementById(id);
  const root = byId('terminal');
  const screen = byId('screen');
  const keys = byId('keys');
  const encoder = new TextEncoder();
  const RESIZE_SETTLE_MS = 150;
  const SCROLL_EVERY_MS = 50;
  const WHEEL_AT_REST_MS = 150;
  const A_DRAG_STARTS_AFTER_PX = 10;
  const HOLD_MS = 500;
  const MOST_HELD_BYTES = 1 << 20;
  const HANDLE_PX = 44;
  const GAP_UNDER_COPY_PX = 6;
  let android = /Android/i.test(navigator.userAgent) || navigator.userAgentData?.platform === 'Android';
  const DEL = '\x7f';
  const ANDROID_KEYDOWN = 229;
  const SEQUENCES = {
    esc: '\x1b', tab: '\t', up: '\x1b[A', down: '\x1b[B', left: '\x1b[D', right: '\x1b[C',
    'ctrl-c': '\x03', 'ctrl-d': '\x04', pgup: '\x1b[5~',
  };
  const TEXT_SIZE = { smallest: 8, usual: 13, largest: 24 };
  const KEY_ROW_SETTINGS = ['auto', 'on', 'off'];
  let term = null;
  let fitTheTerminal = () => {};
  let socket = null;
  let ctrl = false;
  let endTheKeyboardsWord = () => {};
  let dropTheLinesNotSentYet = () => {};
  let askingToRead = null;
  let waitingCopy = null;
  let question = null;
  let theBrowserRefusedFullScreen = false;
  const writing = new Set();
  let held = [];
  let heldBytes = 0;
  let drawing = false;
  let aNewSizeWaits = false;

  function show(state, text) {
    root.dataset.state = state;
    byId('connection').textContent = text;
    byId('dot').classList.toggle('conn', state === 'connecting');
    byId('dot').classList.toggle('off', state === 'stopped' || state === 'disconnected');
    if (state === 'stopped' || state === 'disconnected') leaveFullScreen();
  }

  function keepOnThisDevice(setting, value) {
    try { localStorage.setItem(`ai-dev.terminal.${setting}`, value); } catch {}
  }

  function keptOnThisDevice(setting) {
    try { return localStorage.getItem(`ai-dev.terminal.${setting}`); } catch { return null; }
  }

  function showTheViewBar(shown) {
    if (shown) term.clearSelection();
    byId('view-bar').hidden = !shown;
    for (const button of [byId('view'), byId('dots')]) button.setAttribute('aria-expanded', shown);
  }

  function keptTextSize() {
    const kept = Number(keptOnThisDevice('text-size') ?? NaN);
    return Number.isFinite(kept) ? withinTheTextSizes(kept) : TEXT_SIZE.usual;
  }

  function withinTheTextSizes(size) {
    return Math.min(Math.max(size, TEXT_SIZE.smallest), TEXT_SIZE.largest);
  }

  function changeTheTextSize(by) {
    const size = withinTheTextSizes(term.options.fontSize + by);
    term.options.fontSize = size;
    keepOnThisDevice('text-size', size);
    showTheTextSize();
    fitTheTerminal();
  }

  function showTheTextSize() {
    const size = term.options.fontSize;
    byId('text-size').textContent = size;
    byId('smaller-text').classList.toggle('off', size === TEXT_SIZE.smallest);
    byId('larger-text').classList.toggle('off', size === TEXT_SIZE.largest);
  }

  function setTheKeyRow(setting) {
    root.dataset.keys = setting;
    byId('keys-setting').textContent = `Keys ${setting}`;
    releaseCtrlOnceTheKeyRowIsGone();
  }

  function releaseCtrlOnceTheKeyRowIsGone() {
    if (keys.offsetHeight === 0) setCtrl(false);
  }

  function takeTheNextKeyRowSetting() {
    const next = (KEY_ROW_SETTINGS.indexOf(root.dataset.keys) + 1) % KEY_ROW_SETTINGS.length;
    setTheKeyRow(KEY_ROW_SETTINGS[next]);
    keepOnThisDevice('keys', KEY_ROW_SETTINGS[next]);
  }

  function pageIsFull() {
    return root.classList.contains('full');
  }

  function fullScreenIsWhole() {
    const theBrowserCannot = !document.fullscreenEnabled || theBrowserRefusedFullScreen;
    return pageIsFull() && (document.fullscreenElement !== null || theBrowserCannot);
  }

  function showWhetherFullScreenIsWhole() {
    byId('full-screen').classList.toggle('primary', fullScreenIsWhole());
  }

  async function enterFullScreen() {
    root.classList.add('full');
    try {
      await document.documentElement.requestFullscreen({ navigationUI: 'hide' });
      theBrowserRefusedFullScreen = false;
    } catch {
      theBrowserRefusedFullScreen = true;
    }
    showWhetherFullScreenIsWhole();
    if (!pageIsFull()) return leaveFullScreen();
    navigator.keyboard?.lock?.(['Escape']).catch(() => {});
  }

  function leaveFullScreen() {
    root.classList.remove('full');
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    showWhetherFullScreenIsWhole();
  }

  function setCtrl(on) {
    ctrl = on;
    keys.querySelector('[data-key="ctrl"]').classList.toggle('on', on);
  }

  function withStickyCtrl(data) {
    if (!ctrl) return data;
    setCtrl(false);
    if (data.length !== 1) return data;
    const code = data.toUpperCase().charCodeAt(0);
    return code >= 64 && code <= 95 ? String.fromCharCode(code - 64) : data;
  }

  function sendBytes(bytes) {
    if (socket && socket.readyState === WebSocket.OPEN) socket.send(bytes);
  }

  function type(data) {
    sendBytes(encoder.encode(withStickyCtrl(data)));
  }

  function noteTyping() {
    dropTheLinesNotSentYet();
    if (socket && socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ typed: true }));
  }

  function sendSize() {
    dropTheLinesNotSentYet();
    if (socket && socket.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify({ resize: { cols: term.cols, rows: term.rows } }));
    }
  }

  function showRunningBlock(id, line) {
    byId('banner').hidden = !id;
    byId('running-line').textContent = id ? line : '';
    if (!id) showThePopupOnceTheBlockEnded();
  }

  let popupShown = false;
  let keyboardIsKeptOff = false;

  async function showThePopupOnceTheBlockEnded() {
    if (!root.dataset.block || popupShown || aPassphraseIsAsked()) return;
    const query = new URLSearchParams({ block: root.dataset.block, back: root.dataset.back });
    const response = await fetch(`${sessionPath()}/terminal/ended?${query}`).catch(() => null);
    if (response?.status !== 200 || popupShown || aPassphraseIsAsked()) return;
    popupShown = true;
    const popup = byId('ended');
    popup.innerHTML = await response.text();
    popup.hidden = false;
    if (!keyboardIsKeptOff) popup.querySelector('button')?.focus();
  }

  function sessionPath() {
    return `/sessions/${encodeURIComponent(root.dataset.session)}`;
  }

  function sessionStopped() {
    show('stopped', 'session stopped');
    screen.classList.add('ended');
    keys.hidden = true;
    byId('view').hidden = true;
    showTheViewBar(false);
    showRunningBlock(null);
    byId('stopped').hidden = false;
    term.options.disableStdin = true;
    term.blur();
  }

  async function sessionIsStopped() {
    const page = await fetch(location.href).then(response => response.text()).catch(() => '');
    return page.includes('data-state="stopped"');
  }

  function disconnected() {
    show('disconnected', 'disconnected');
    byId('disconnected').hidden = false;
  }

  function openTerminal() {
    term = new Terminal({
      cursorBlink: true,
      fontFamily: 'ui-monospace, monospace',
      fontSize: keptTextSize(),
      theme: { background: '#111111', foreground: '#d8d8d8' },
    });
    const fit = new FitAddon.FitAddon();
    term.loadAddon(fit);
    term.open(screen);
    fitTheTerminal = () => {
      fit.fit();
      root.style.setProperty('--row-height', `${rowHeight()}px`);
    };
    showTheTextSize();
    fitTheTerminal();
    screen.addEventListener('click', ({ target }) => {
      if (target === screen || term.element.contains(target)) showTheViewBar(false);
    });
    term.onData(type);
    term.onBinary(data => sendBytes(Uint8Array.from(data, c => c.charCodeAt(0))));
    term.onResize(sendSize);
    endTheKeyboardsWord = typeEachLetterWhileTheKeyboardComposes();
    dropTheLinesNotSentYet = scrollWithTheWheel();
    letTheUserSelect();
    let settling = null;
    new ResizeObserver(() => {
      clearTimeout(settling);
      settling = setTimeout(fitOnceNothingIsSelected, RESIZE_SETTLE_MS);
    }).observe(screen);
  }

  function rowsOnScreen() {
    return term.element.querySelector('.xterm-screen');
  }

  function rowHeight() {
    return rowsOnScreen().clientHeight / term.rows;
  }

  function columnWidth() {
    return rowsOnScreen().clientWidth / term.cols;
  }

  function scrollWithTheWheel() {
    let lines = 0;
    let waiting = null;
    let turnedAt = -Infinity;
    let glidingOn = false;

    term.attachCustomWheelEventHandler(event => {
      if (term.modes.mouseTrackingMode !== 'none') {
        if (event.deltaY && !event.ctrlKey) term.clearSelection();
        return true;
      }
      if (event.ctrlKey) return false;
      event.preventDefault();
      if (event.timeStamp - turnedAt > WHEEL_AT_REST_MS) glidingOn = false;
      turnedAt = event.timeStamp;
      if (glidingOn) return false;
      lines += linesTurnedBy(event);
      if (!waiting) sendWholeLines();
      return false;
    });

    function linesTurnedBy({ deltaMode, deltaY }) {
      if (deltaMode === WheelEvent.DOM_DELTA_LINE) return deltaY;
      if (deltaMode === WheelEvent.DOM_DELTA_PAGE) return deltaY * term.rows;
      return deltaY / rowHeight();
    }

    function sendWholeLines() {
      waiting = null;
      const whole = Math.trunc(lines);
      if (!whole) return;
      term.clearSelection();
      lines -= whole;
      if (socket && socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ scroll: whole }));
      waiting = setTimeout(sendWholeLines, SCROLL_EVERY_MS);
    }

    return function dropThem() {
      lines = 0;
      glidingOn = true;
    };
  }

  function letTheUserSelect() {
    term.onSelectionChange(followTheSelection);
    term.onWriteParsed(() => { if (term.hasSelection() || !byId('selection').hidden) followTheSelection(); });
    document.addEventListener('mouseup', () => {
      if (android) emptyTheKeyboardOfWhatXtermSelected();
      clearABlankSelection();
      followTheSelection();
    });
    document.addEventListener('copy', copyAsTheBrowserAsks);
    scrollWithTwoFingersAndSelectWithOne();
    moveAnEndWithItsHandle(byId('selection-start'), { whichStays: 'last' });
    moveAnEndWithItsHandle(byId('selection-end'), { whichStays: 'first' });
  }

  function emptyTheKeyboardOfWhatXtermSelected() {
    const keyboard = term.textarea;
    if (keyboard.selectionStart !== keyboard.selectionEnd) keyboard.value = '';
  }

  function clearABlankSelection() {
    if (term.hasSelection() && !term.getSelection().trim()) term.clearSelection();
  }

  function copyAsTheBrowserAsks(event) {
    const meansTheTerminal = event.target === document.body || term.element.contains(event.target);
    if (!meansTheTerminal || !term.hasSelection()) return;
    event.clipboardData.setData('text/plain', term.getSelection());
    event.preventDefault();
    term.clearSelection();
  }

  function followTheSelection() {
    const selected = term.hasSelection();
    byId('selection').hidden = !selected;
    if (!selected) return showWhatWaited();
    showTheViewBar(false);
    byId('copy-selection').textContent = 'Copy';
    placeCopyAndTheHandles();
  }

  function showWhatWaited() {
    drawWhatWaited();
    if (aNewSizeWaits) fitOnceNothingIsSelected();
  }

  function draw(bytes) {
    held.push(bytes);
    heldBytes += bytes.length;
    if (heldBytes > MOST_HELD_BYTES) term.clearSelection();
    drawWhatWaited();
  }

  function drawWhatWaited() {
    if (drawing || held.length === 0 || term.hasSelection()) return;
    drawing = true;
    const bytes = joined(held, heldBytes);
    held = [];
    heldBytes = 0;
    term.write(bytes, () => {
      drawing = false;
      drawWhatWaited();
    });
  }

  function joined(chunks, length) {
    const whole = new Uint8Array(length);
    let at = 0;
    for (const chunk of chunks) {
      whole.set(chunk, at);
      at += chunk.length;
    }
    return whole;
  }

  function fitOnceNothingIsSelected() {
    aNewSizeWaits = term.hasSelection();
    if (aNewSizeWaits) placeCopyAndTheHandles();
    else fitTheTerminal();
  }

  function placeCopyAndTheHandles() {
    const { start, end } = term.getSelectionPosition();
    const box = screen.getBoundingClientRect();
    const rows = rowsOnScreen().getBoundingClientRect();
    const leftOf = column => rows.left - box.left + column * columnWidth();
    const topOf = row => rows.top - box.top + row * rowHeight();
    const put = (element, left, top) => {
      element.style.left = `${between(0, left, box.width - element.offsetWidth)}px`;
      element.style.top = `${between(0, top, box.height - element.offsetHeight)}px`;
    };

    const dots = byId('dots').getBoundingClientRect();
    const overTheDots = (left, top, width, height) =>
      left < dots.right - box.left && left + width > dots.left - box.left
      && top < dots.bottom - box.top && top + height > dots.top - box.top;
    const clearOfTheDots = (left, top) =>
      overTheDots(left, top, HANDLE_PX, HANDLE_PX) ? dots.bottom - box.top : top;

    const farthest = box.width - HANDLE_PX;
    const lowest = box.height - HANDLE_PX;
    let startLeft = between(0, leftOf(start.x) - HANDLE_PX, farthest);
    let endLeft = between(0, leftOf(end.x), farthest);
    const startTop = clearOfTheDots(startLeft, between(0, topOf(start.y + 1), lowest));
    const endTop = clearOfTheDots(endLeft, between(0, topOf(end.y + 1), lowest));
    if (startTop === endTop && Math.abs(endLeft - startLeft) < HANDLE_PX) {
      endLeft = between(0, startLeft + HANDLE_PX, farthest);
      startLeft = endLeft - HANDLE_PX;
    }
    put(byId('selection-start'), startLeft, startTop);
    put(byId('selection-end'), endLeft, endTop);

    const copy = byId('copy-selection');
    const above = Math.min(topOf(start.y), startTop, endTop) - copy.offsetHeight - GAP_UNDER_COPY_PX;
    const below = Math.max(topOf(end.y + 1), startTop, endTop) + HANDLE_PX;
    const atTheStart = between(0, leftOf(start.x), box.width - copy.offsetWidth);
    const besideTheDots = dots.left - box.left - copy.offsetWidth;
    const hidesTheDots = overTheDots(atTheStart, above, copy.offsetWidth, copy.offsetHeight);
    if (above >= 0) put(copy, hidesTheDots ? besideTheDots : atTheStart, above);
    else if (below + copy.offsetHeight <= box.height) put(copy, atTheStart, below);
    else put(copy, (box.width - copy.offsetWidth) / 2, (box.height - copy.offsetHeight) / 2);
  }

  function between(least, value, most) {
    return Math.max(least, Math.min(value, most));
  }

  function copyTheSelection() {
    if (!term.hasSelection()) return;
    navigator.clipboard.writeText(term.getSelection()).then(
      () => term.clearSelection(),
      error => {
        byId('copy-selection').textContent = refusal(error);
        if (term.hasSelection()) placeCopyAndTheHandles();
      },
    );
  }

  function scrollWithTwoFingersAndSelectWithOne() {
    let finger = null;
    let kept = null;
    let dragging = false;
    let endsASelection = false;
    let middle = null;
    let holding = null;

    const onASelectionTool = ({ target }) => byId('selection').contains(target);
    const onTheTerminal = touches => [...touches].filter(touch =>
      touch.target === screen || term.element.contains(touch.target) || onASelectionTool(touch));
    const middleOf = fingers => fingers.reduce((sum, { clientY }) => sum + clientY, 0) / fingers.length;

    screen.addEventListener('touchstart', ({ touches, changedTouches }) => {
      const fingers = onTheTerminal(touches);
      if (fingers.length > 1) return startToScroll(fingers);
      const [put] = onTheTerminal(changedTouches);
      if (!put || onASelectionTool(put)) return;
      forgetTheFinger();
      finger = { identifier: put.identifier, clientX: put.clientX, clientY: put.clientY };
      endsASelection = term.hasSelection();
      holding = setTimeout(selectTheWordUnderTheFinger, HOLD_MS);
    }, { passive: true });

    screen.addEventListener('touchmove', event => {
      const fingers = onTheTerminal(event.touches);
      if (fingers.length === 0) return;
      event.preventDefault();
      if (middle !== null) return scrollTo(middleOf(fingers), fingers[0]);
      if (finger) selectUpTo(fingers[0]);
    }, { passive: false });

    screen.addEventListener('touchend', lift);
    screen.addEventListener('touchcancel', lift);

    screen.addEventListener('contextmenu', event => {
      if (!finger && !onASelectionTool(event)) return;
      event.preventDefault();
      event.stopPropagation();
    }, true);

    function startToScroll(fingers) {
      term.clearSelection();
      forgetTheFinger();
      middle = middleOf(fingers);
    }

    function scrollTo(now, touch) {
      const rows = Math.trunc((middle - now) / rowHeight());
      middle -= rows * rowHeight();
      for (let row = 0; row < Math.abs(rows); row++) turnTheWheelOneLine(Math.sign(rows), touch);
    }

    function selectTheWordUnderTheFinger() {
      kept = wordAt(cellAt(finger));
      if (!kept) return;
      screen.classList.add('selecting');
      selectCells(kept);
    }

    function selectUpTo(touch) {
      if (kept && !term.hasSelection()) return forgetTheFinger();
      const moved = Math.hypot(touch.clientX - finger.clientX, touch.clientY - finger.clientY);
      dragging ||= moved >= A_DRAG_STARTS_AFTER_PX;
      if (!dragging) return;
      clearTimeout(holding);
      kept ??= { first: cellAt(finger), last: cellAt(finger) };
      screen.classList.add('selecting');
      const cell = cellAt(touch);
      selectCells({ first: Math.min(kept.first, cell), last: Math.max(kept.last, cell) });
    }

    function lift(event) {
      const fingers = onTheTerminal(event.touches);
      middle = fingers.length > 1 ? middleOf(fingers) : null;
      if (!finger || [...event.touches].some(({ identifier }) => identifier === finger.identifier)) return;
      if (kept || endsASelection) event.preventDefault();
      if (!kept && endsASelection) term.clearSelection();
      clearABlankSelection();
      forgetTheFinger();
      followTheSelection();
    }

    function forgetTheFinger() {
      clearTimeout(holding);
      finger = kept = null;
      dragging = false;
      screen.classList.remove('selecting');
    }
  }

  function turnTheWheelOneLine(deltaY, { clientX, clientY }) {
    term.element.dispatchEvent(new WheelEvent('wheel', {
      deltaMode: WheelEvent.DOM_DELTA_LINE, deltaY, clientX, clientY, bubbles: true, cancelable: true,
    }));
  }

  function moveAnEndWithItsHandle(handle, { whichStays }) {
    let stays = null;
    let along = null;
    let down = null;

    handle.addEventListener('pointerdown', event => {
      event.preventDefault();
      handle.setPointerCapture(event.pointerId);
      const { first, last } = selectedCells();
      const moves = whichStays === 'last' ? first : last;
      stays = whichStays === 'last' ? last : first;
      const rows = rowsOnScreen().getBoundingClientRect();
      const middleOfTheCell = {
        x: rows.left + (moves % term.cols + .5) * columnWidth(),
        y: rows.top + (Math.floor(moves / term.cols) + .5) * rowHeight(),
      };
      along = pullTowards(middleOfTheCell.x, event.clientX, { from: rows.left, to: rows.right });
      down = pullTowards(middleOfTheCell.y, event.clientY, { from: rows.top, to: rows.bottom });
      screen.classList.add('selecting');
    });
    handle.addEventListener('pointermove', ({ clientX, clientY }) => {
      if (stays === null || !term.hasSelection()) return;
      const cell = cellAt({ clientX: along(clientX), clientY: down(clientY) });
      selectCells({ first: Math.min(stays, cell), last: Math.max(stays, cell) });
    });
    handle.addEventListener('lostpointercapture', () => {
      stays = null;
      screen.classList.remove('selecting');
      followTheSelection();
    });
  }

  function pullTowards(pulled, grabbedAt, { from, to }) {
    const apart = pulled - grabbedAt;
    const nearFrom = between(1, grabbedAt - from, 2 * HANDLE_PX);
    const nearTo = between(1, to - grabbedAt, 2 * HANDLE_PX);
    return finger => finger + apart * between(0, Math.min((finger - from) / nearFrom, (to - finger) / nearTo), 1);
  }

  function cellAt({ clientX, clientY }) {
    const rows = rowsOnScreen().getBoundingClientRect();
    const row = between(0, Math.floor((clientY - rows.top) / rowHeight()), term.rows - 1);
    const column = between(0, Math.floor((clientX - rows.left) / columnWidth()), term.cols - 1);
    return row * term.cols + column;
  }

  function lineOf(cell) {
    return term.buffer.active.getLine(Math.floor(cell / term.cols));
  }

  function readCell(cell) {
    return lineOf(cell)?.getCell(cell % term.cols);
  }

  function selectedCells() {
    const { start, end } = term.getSelectionPosition();
    return { first: start.y * term.cols + start.x, last: end.y * term.cols + end.x - 1 };
  }

  function selectCells({ first, last }) {
    const from = readCell(first)?.getWidth() === 0 ? first - 1 : first;
    const to = readCell(last)?.getWidth() === 2 ? last + 1 : last;
    term.select(from % term.cols, Math.floor(from / term.cols), to - from + 1);
  }

  function wordAt(cell) {
    if (!isInAWord(cell)) return null;
    let first = cell;
    let last = cell;
    while (goesOnFromTheCellBefore(first) && isInAWord(first - 1)) first--;
    while (goesOnFromTheCellBefore(last + 1) && isInAWord(last + 1)) last++;
    return { first, last };
  }

  function isInAWord(cell) {
    if (cell < 0 || cell >= term.rows * term.cols) return false;
    const read = readCell(cell);
    if (!read) return false;
    const isTheRightHalfOfAWideLetter = read.getWidth() === 0;
    return isTheRightHalfOfAWideLetter || !` ${term.options.wordSeparator}`.includes(read.getChars() || ' ');
  }

  function goesOnFromTheCellBefore(cell) {
    return cell % term.cols !== 0 || Boolean(lineOf(cell)?.isWrapped);
  }

  function typeEachLetterWhileTheKeyboardComposes() {
    const keyboard = term.textarea;
    let sent = keyboard.value;
    let composing = false;
    let lastKeyCode = null;
    const beforeXterm = (name, handle) => screen.addEventListener(name, event => {
      if (android && event.target === keyboard) handle(event);
    }, true);

    screen.addEventListener('keydown', event => {
      if (android || !isAndroidsKeyboard(event)) return;
      android = true;
      emptyTheKeyboardOfWhatXtermSelected();
    }, true);
    beforeXterm('keydown', event => {
      lastKeyCode = event.keyCode;
      if (event.keyCode !== ANDROID_KEYDOWN) return;
      event.stopPropagation();
      sent = keyboard.value;
    });
    beforeXterm('compositionstart', event => {
      event.stopPropagation();
      composing = true;
      sent = keyboard.value;
    });
    beforeXterm('compositionupdate', event => event.stopPropagation());
    beforeXterm('input', event => {
      if (!composing && lastKeyCode !== ANDROID_KEYDOWN) return;
      event.stopPropagation();
      sendWhatTheKeyboardChanged();
    });
    beforeXterm('compositionend', event => {
      event.stopPropagation();
      composing = false;
      sendWhatTheKeyboardChanged();
    });

    function sendWhatTheKeyboardChanged() {
      const typed = keystrokesFrom(sent, keyboard.value);
      sent = keyboard.value;
      if (typed) term.input(typed, true);
    }

    return function endTheWord() {
      if (!composing) return;
      keyboard.blur();
      composing = false;
      sent = keyboard.value;
      keyboard.focus();
    };
  }

  function isAndroidsKeyboard(keydown) {
    return keydown.keyCode === ANDROID_KEYDOWN && keydown.key === 'Unidentified';
  }

  function keystrokesFrom(sent, current) {
    const was = [...sent];
    const now = [...current];
    let kept = 0;
    while (kept < was.length && kept < now.length && was[kept] === now[kept]) kept++;
    return DEL.repeat(was.length - kept) + now.slice(kept).join('');
  }

  function answerClipboard(request) {
    if ('write' in request) {
      writeToTheClipboard(request.id, request.write);
    } else if (request.read) {
      askToRead(request.id);
    } else if (request.cancel) {
      writing.delete(request.id);
      if (askingToRead === request.id) stopAskingToRead();
      if (waitingCopy?.id === request.id) stopAskingToCopy();
    }
  }

  function writeToTheClipboard(id, text) {
    writing.add(id);
    navigator.clipboard.writeText(text).then(
      () => {
        replaceTheWaitingCopy();
        if (writing.delete(id)) replyToClipboard(id, { ok: true });
      },
      error => {
        if (!writing.delete(id)) return;
        if (error?.name === 'NotAllowedError') askToCopy(id, text);
        else replyToClipboard(id, { error: refusal(error) });
      },
    );
  }

  function askToCopy(id, text) {
    replaceTheWaitingCopy();
    waitingCopy = { id, text };
    byId('clipboard-copy').hidden = false;
  }

  function replaceTheWaitingCopy() {
    if (waitingCopy) replyToClipboard(waitingCopy.id, { error: 'replaced' });
    stopAskingToCopy();
  }

  function stopAskingToCopy() {
    waitingCopy = null;
    byId('clipboard-copy').hidden = true;
  }

  function askToRead(id) {
    askingToRead = id;
    byId('clipboard-ask').hidden = false;
  }

  function stopAskingToRead() {
    askingToRead = null;
    byId('clipboard-ask').hidden = true;
  }

  function replyToClipboard(id, answer) {
    if (socket && socket.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify({ clipboard: { id, ...answer } }));
    }
  }

  function answerQuestion(message) {
    if (!message.withdrawn) return showTheQuestion(message);
    if (question?.id === message.id) withdrawTheQuestion();
  }

  function showTheQuestion(asked) {
    question = asked;
    if (asked.asks === 'passphrase') showThePassphraseBar(asked);
    else showTheQuestionBar(asked);
  }

  function showTheQuestionBar(asked) {
    const pick = Array.isArray(asked.choices);
    const labels = asked.labels;
    byId('question').classList.toggle('gpg', Boolean(labels));
    byId('question-text').textContent = asked.text;
    byId('question-no').textContent = labels?.not_ok ?? 'No';
    byId('question-no').hidden = pick || (labels && !labels.not_ok);
    byId('question-dismiss').textContent = labels?.cancel ?? 'Dismiss';
    byId('question-dismiss').hidden = !pick && !labels?.cancel;
    byId('question-yes').textContent = labels?.ok ?? 'Yes';
    byId('question-yes').hidden = pick || asked.passkey;
    byId('question-passkey').hidden = pick || !asked.passkey;
    byId('question-passkey').disabled = false;
    byId('question-picks').hidden = !pick;
    byId('question-picks').replaceChildren(...(asked.choices ?? []).map(choiceButton));
    byId('question').hidden = false;
  }

  function showThePassphraseBar(asked) {
    byId('passphrase-text').textContent = asked.text;
    byId('passphrase-error').textContent = asked.error ?? '';
    byId('passphrase-error').hidden = !asked.error;
    byId('passphrase-field').placeholder = asked.prompt || 'Passphrase';
    byId('passphrase').hidden = false;
    byId('passphrase-field').focus();
  }

  function hideThePassphraseBar() {
    if (!aPassphraseIsAsked()) return;
    const hadTheKeyboard = thePassphraseBarHasTheKeyboard();
    byId('passphrase-field').value = '';
    byId('passphrase').hidden = true;
    if (hadTheKeyboard) term?.focus();
    showThePopupOnceTheBlockEnded();
  }

  function aPassphraseIsAsked() {
    return !byId('passphrase').hidden;
  }

  function thePassphraseBarHasTheKeyboard() {
    return byId('passphrase').contains(document.activeElement);
  }

  function tapIntoThePassphrase(key) {
    const field = byId('passphrase-field');
    if (key === 'esc') return replyToTheQuestion({ answer: 'dismissed' });
    if (key.length === 1) field.setRangeText(key, field.selectionStart, field.selectionEnd, 'end');
    else type(SEQUENCES[key]);
    field.focus();
  }

  function sendThePassphrase() {
    replyToTheQuestion({ passphrase: byId('passphrase-field').value });
  }

  function choiceButton(choice) {
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = choice;
    button.dataset.pick = choice;
    return button;
  }

  function stopAskingTheQuestion() {
    question = null;
    byId('question').hidden = true;
    hideThePassphraseBar();
  }

  function withdrawTheQuestion() {
    if (thePassphraseBarHasTheKeyboard()) keepTheKeyboardOffUntilTheNextTap();
    stopAskingTheQuestion();
  }

  function keepTheKeyboardOffUntilTheNextTap() {
    document.activeElement.blur();
    keyboardIsKeptOff = true;
    document.addEventListener('focusin', () => { keyboardIsKeptOff = false; }, { once: true });
  }

  function replyToTheQuestion(reply) {
    const id = question?.id;
    if (id === undefined) return;
    stopAskingTheQuestion();
    if (socket && socket.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify({ question: { id, ...reply } }));
    }
  }

  function checkThePasskeyToSayYes(button) {
    const id = question?.id;
    if (id === undefined) return;
    button.disabled = true;
    const check = `${sessionPath()}/questions/${id}/passkey`;
    checkPasskey(`${check}/start`, `${check}/finish`).catch(() => {
      if (question?.id === id) replyToTheQuestion({ answer: 'passkey-failed' });
    });
  }

  function refusal(error) {
    return error?.message || String(error);
  }

  function connect() {
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    const path = `${sessionPath()}/terminal/socket`;
    socket = new WebSocket(`${scheme}://${location.host}${path}?cols=${term.cols}&rows=${term.rows}`);
    socket.binaryType = 'arraybuffer';
    let stopped = false;
    let opened = false;
    socket.onopen = () => {
      opened = true;
      show('connected', 'connected');
      sendSize();
      term.focus();
      showThePopupOnceTheBlockEnded();
    };
    socket.onmessage = ({ data }) => {
      if (typeof data !== 'string') return draw(new Uint8Array(data));
      const message = JSON.parse(data);
      if ('running_block' in message) showRunningBlock(message.running_block, message.running_line);
      if (message.ended && message.ended === root.dataset.block) showThePopupOnceTheBlockEnded();
      if (message.clipboard) answerClipboard(message.clipboard);
      if (message.question) answerQuestion(message.question);
      if (message.session === 'stopped') {
        stopped = true;
        sessionStopped();
      }
    };
    socket.onclose = async () => {
      socket = null;
      stopAskingToRead();
      stopAskingToCopy();
      withdrawTheQuestion();
      writing.clear();
      if (stopped || root.dataset.state === 'closed') return;
      if (!opened && await sessionIsStopped()) sessionStopped();
      else disconnected();
    };
  }

  root.addEventListener('keydown', noteTyping, true);
  root.addEventListener('paste', noteTyping, true);
  root.addEventListener('input', noteTyping, true);
  root.addEventListener('compositionend', noteTyping, true);

  byId('interrupt').addEventListener('click', event => {
    term.clearSelection();
    dropTheLinesNotSentYet();
    event.target.disabled = true;
    fetch(`${sessionPath()}/terminal/interrupt`, { method: 'POST' })
      .then(async response => { if (!response.ok) throw new Error(await response.text()); })
      .catch(error => { byId('running-line').textContent = error.message; })
      .finally(() => { event.target.disabled = false; });
  });

  byId('ended').addEventListener('click', async event => {
    const button = event.target.closest('[data-post], [data-back], [data-stay]');
    if (!button) return;
    event.preventDefault();
    if (button.hasAttribute('data-stay')) {
      byId('ended').hidden = true;
      return aPassphraseIsAsked() ? byId('passphrase-field').focus() : term?.focus();
    }
    if (button.dataset.post) {
      button.disabled = true;
      const response = await fetch(button.dataset.post, { method: 'POST', redirect: 'manual' }).catch(error => error);
      if (!(response.type === 'opaqueredirect' || response.ok)) {
        button.disabled = false;
        byId('ended').querySelector('[data-error]').textContent = response instanceof Error ? response.message : await response.text();
        return;
      }
    }
    location.href = button.dataset.back;
  });

  keys.addEventListener('pointerdown', event => event.preventDefault());
  keys.addEventListener('click', event => {
    const key = event.target.closest('button')?.dataset.key;
    if (!key) return;
    term.clearSelection();
    noteTyping();
    if (thePassphraseBarHasTheKeyboard() && key !== 'ctrl') return tapIntoThePassphrase(key);
    endTheKeyboardsWord();
    if (key === 'ctrl') setCtrl(!ctrl);
    else type(SEQUENCES[key] ?? key);
    term.focus();
  });

  for (const part of [byId('view'), byId('view-layer')]) {
    part.addEventListener('pointerdown', event => event.preventDefault());
  }
  for (const button of [byId('view'), byId('dots')]) {
    button.addEventListener('click', () => showTheViewBar(byId('view-bar').hidden));
  }
  byId('smaller-text').addEventListener('click', () => changeTheTextSize(-1));
  byId('larger-text').addEventListener('click', () => changeTheTextSize(1));
  byId('keys-setting').addEventListener('click', takeTheNextKeyRowSetting);
  byId('full-screen').addEventListener('click', () => {
    showTheViewBar(false);
    if (fullScreenIsWhole()) leaveFullScreen();
    else enterFullScreen();
  });
  document.addEventListener('fullscreenchange', showWhetherFullScreenIsWhole);

  byId('copy-selection').addEventListener('pointerdown', event => event.preventDefault());
  byId('copy-selection').addEventListener('click', copyTheSelection);

  for (const bar of document.querySelectorAll('.clipboard-ask')) {
    bar.addEventListener('pointerdown', event => {
      if (event.target !== byId('passphrase-field')) event.preventDefault();
    });
  }

  byId('clipboard-copy-now').addEventListener('click', () => {
    const copy = waitingCopy;
    stopAskingToCopy();
    if (copy === null) return;
    navigator.clipboard.writeText(copy.text).then(
      () => replyToClipboard(copy.id, { ok: true }),
      error => replyToClipboard(copy.id, { error: refusal(error) }),
    );
  });

  byId('clipboard-dismiss').addEventListener('click', () => {
    const copy = waitingCopy;
    stopAskingToCopy();
    if (copy !== null) replyToClipboard(copy.id, { error: 'dismissed' });
  });

  byId('clipboard-allow').addEventListener('click', () => {
    const id = askingToRead;
    stopAskingToRead();
    if (id === null) return;
    navigator.clipboard.readText().then(
      text => replyToClipboard(id, { text }),
      error => replyToClipboard(id, { error: refusal(error) }),
    );
  });

  byId('clipboard-deny').addEventListener('click', () => {
    const id = askingToRead;
    stopAskingToRead();
    if (id !== null) replyToClipboard(id, { error: 'denied' });
  });

  byId('question-no').addEventListener('click', () => replyToTheQuestion({ answer: 'no' }));
  byId('question-yes').addEventListener('click', () => replyToTheQuestion({ answer: 'yes' }));
  byId('question-dismiss').addEventListener('click', () => replyToTheQuestion({ answer: 'dismissed' }));
  byId('question-passkey').addEventListener('click', event => checkThePasskeyToSayYes(event.target));
  byId('question-picks').addEventListener('click', event => {
    const pick = event.target.closest('[data-pick]')?.dataset.pick;
    if (pick !== undefined) replyToTheQuestion({ pick });
  });

  byId('passphrase-ok').addEventListener('click', sendThePassphrase);
  byId('passphrase-cancel').addEventListener('click', () => replyToTheQuestion({ answer: 'dismissed' }));
  byId('passphrase-field').addEventListener('keydown', event => {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    if (!event.repeat) sendThePassphrase();
  });
  byId('passphrase').addEventListener('keydown', event => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    replyToTheQuestion({ answer: 'dismissed' });
  });

  byId('close').addEventListener('click', () => {
    root.dataset.state = 'closed';
    socket?.close();
    window.close();
    setTimeout(() => { location.href = '/sessions'; }, 200);
  });

  byId('reconnect').addEventListener('click', () => location.reload());

  byId('start').addEventListener('submit', async event => {
    event.preventDefault();
    const form = event.target;
    form.querySelector('button').disabled = true;
    const response = await fetch(form.action, { method: 'POST', redirect: 'manual' }).catch(error => error);
    if (response.type === 'opaqueredirect' || response.ok) return location.reload();
    form.querySelector('button').disabled = false;
    byId('start-error').textContent = response instanceof Error ? response.message : await response.text();
  });

  const visible = window.visualViewport;
  const heights = new Map();

  function noteWhetherTheKeyboardIsOpen() {
    if (navigator.maxTouchPoints === 0) return;
    const tablet = Math.min(window.screen.width, window.screen.height) >= 600;
    const least = tablet ? 240 : 180;
    const width = Math.round(visible.width * visible.scale);
    const height = visible.height * visible.scale;
    const { lowest, tallest } = heights.get(width) ?? { lowest: height, tallest: height };
    heights.set(width, { lowest: Math.min(lowest, height), tallest: Math.max(tallest, height) });
    if (tallest - height >= least) root.toggleAttribute('data-keyboard', true);
    else if (height - lowest >= least) root.toggleAttribute('data-keyboard', false);
    releaseCtrlOnceTheKeyRowIsGone();
  }

  if (visible) {
    noteWhetherTheKeyboardIsOpen();
    visible.addEventListener('resize', () => {
      root.style.setProperty('--visible-height', `${visible.height}px`);
      noteWhetherTheKeyboardIsOpen();
    });
  }

  const keptKeyRow = keptOnThisDevice('keys');
  if (KEY_ROW_SETTINGS.includes(keptKeyRow)) setTheKeyRow(keptKeyRow);

  if (root.dataset.state !== 'stopped') {
    openTerminal();
    connect();
  }
})();
