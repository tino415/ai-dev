(() => {
  const byId = id => document.getElementById(id);
  const root = byId('terminal');
  const screen = byId('screen');
  const keys = byId('keys');
  const encoder = new TextEncoder();
  const RESIZE_SETTLE_MS = 150;
  const SCROLL_EVERY_MS = 50;
  const WHEEL_AT_REST_MS = 150;
  let android = /Android/i.test(navigator.userAgent) || navigator.userAgentData?.platform === 'Android';
  const DEL = '\x7f';
  const ANDROID_KEYDOWN = 229;
  const SEQUENCES = {
    esc: '\x1b', tab: '\t', up: '\x1b[A', down: '\x1b[B', left: '\x1b[D', right: '\x1b[C',
    'ctrl-c': '\x03', 'ctrl-d': '\x04', pgup: '\x1b[5~',
  };
  let term = null;
  let socket = null;
  let ctrl = false;
  let endTheKeyboardsWord = () => {};
  let dropTheLinesNotSentYet = () => {};
  let askingToRead = null;
  let waitingCopy = null;
  let question = null;
  const writing = new Set();

  function show(state, text) {
    root.dataset.state = state;
    byId('connection').textContent = text;
    byId('dot').classList.toggle('conn', state === 'connecting');
    byId('dot').classList.toggle('off', state === 'stopped' || state === 'disconnected');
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
      fontSize: 13,
      theme: { background: '#111111', foreground: '#d8d8d8' },
    });
    const fit = new FitAddon.FitAddon();
    term.loadAddon(fit);
    term.open(screen);
    fit.fit();
    term.onData(type);
    term.onBinary(data => sendBytes(Uint8Array.from(data, c => c.charCodeAt(0))));
    term.onResize(sendSize);
    endTheKeyboardsWord = typeEachLetterWhileTheKeyboardComposes();
    dropTheLinesNotSentYet = scrollWithTheWheel();
    turnTheWheelWithAFinger();
    let settling = null;
    new ResizeObserver(() => {
      clearTimeout(settling);
      settling = setTimeout(() => fit.fit(), RESIZE_SETTLE_MS);
    }).observe(screen);
  }

  function rowHeight() {
    return term.element.querySelector('.xterm-screen').clientHeight / term.rows;
  }

  function scrollWithTheWheel() {
    let lines = 0;
    let waiting = null;
    let turnedAt = -Infinity;
    let glidingOn = false;

    term.attachCustomWheelEventHandler(event => {
      if (term.modes.mouseTrackingMode !== 'none') return true;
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
      lines -= whole;
      if (socket && socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ scroll: whole }));
      waiting = setTimeout(sendWholeLines, SCROLL_EVERY_MS);
    }

    return function dropThem() {
      lines = 0;
      glidingOn = true;
    };
  }

  function turnTheWheelWithAFinger() {
    let finger = null;

    const follow = ({ identifier, clientY }) => { finger = { identifier, clientY }; };
    const sameFinger = touches => [...touches].find(({ identifier }) => identifier === finger?.identifier);

    const forgetALiftedFinger = ({ touches }) => { if (!sameFinger(touches)) finger = null; };

    term.element.addEventListener('touchstart', ({ changedTouches }) => {
      if (!finger) follow(changedTouches[0]);
    }, { passive: true });
    term.element.addEventListener('touchend', forgetALiftedFinger);
    term.element.addEventListener('touchcancel', forgetALiftedFinger);

    term.element.addEventListener('touchmove', event => {
      event.preventDefault();
      const touch = sameFinger(event.touches);
      if (!touch) return follow(event.changedTouches[0]);
      const rows = Math.trunc((finger.clientY - touch.clientY) / rowHeight());
      finger.clientY -= rows * rowHeight();
      for (let row = 0; row < Math.abs(rows); row++) turnTheWheelOneLine(Math.sign(rows), touch);
    }, { passive: false });
  }

  function turnTheWheelOneLine(deltaY, { clientX, clientY }) {
    term.element.dispatchEvent(new WheelEvent('wheel', {
      deltaMode: WheelEvent.DOM_DELTA_LINE, deltaY, clientX, clientY, bubbles: true, cancelable: true,
    }));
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
      if (isAndroidsKeyboard(event)) android = true;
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
      if (typeof data !== 'string') return term.write(new Uint8Array(data));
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
    noteTyping();
    if (thePassphraseBarHasTheKeyboard() && key !== 'ctrl') return tapIntoThePassphrase(key);
    endTheKeyboardsWord();
    if (key === 'ctrl') setCtrl(!ctrl);
    else type(SEQUENCES[key] ?? key);
    term.focus();
  });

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
  visible?.addEventListener('resize', () => {
    root.style.setProperty('--visible-height', `${visible.height}px`);
  });

  if (root.dataset.state !== 'stopped') {
    openTerminal();
    connect();
  }
})();
