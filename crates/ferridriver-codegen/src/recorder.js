// Page-side half of the recorder: turns the user's input into actions and
// reports them to the host. Runs in the private world of every document and
// frame of the recorded context, where the page can neither see it nor
// report anything itself, after the selector engine and the
// recorder-support highlight helpers.
//
// The host knows which page and frame a message came from, so a frame
// reports its own selectors and the host puts the frame path in front of
// them. A document that loads mid-recording says hello and is told whether
// it is recording, paused or asserting.
(function() {
  'use strict';
  if (window.__fdRecorder) return;
  var injected = window.__fd && window.__fd._injected;
  if (!injected) return;
  window.__fdRecorder = true;

  var testIdAttributeName = injected.testIdAttributeNameForStrictErrorAndConsoleCodegen
    ? injected.testIdAttributeNameForStrictErrorAndConsoleCodegen()
    : 'data-testid';

  var mode = 'recording';
  var active = true;
  var lastClickTime = 0;
  var lastPointerDownTime = 0;
  var lastKeyTime = 0;
  var highlight = null;
  var textCache = new Map();
  // What a click records: the element under the pointer when it last
  // moved, not the event target, so a click that lands while the page is
  // re-rendering still names what the person was pointing at.
  var hoveredElement = null;
  var hoveredModel = null;
  // Causality-based hover tracking: remembers hover triggers whose hover
  // revealed a submenu, mega-menu or popover so clicking an item inside it
  // records `.hover()` first without spamming hovers on ordinary moves.
  var lastHoverTrigger = null;
  var hoverRevealStack = [];
  var recentHoverTriggers = [];
  // The focused element's selector, taken when it gained focus, so typing
  // into a field whose text changes the selector keeps naming the field.
  var activeModel = null;
  var observer = null;

  function asserting() {
    return mode === 'assertingVisibility' || mode === 'assertingText' || mode === 'assertingValue';
  }

  function recording() {
    return active && mode === 'recording';
  }

  function send(message) {
    if (globalThis.__fdTell) globalThis.__fdTell('recorder:' + JSON.stringify(message));
  }

  function emit(action, field) {
    if (!active) return;
    var message = { kind: 'action', action: action };
    if (field) message.secretField = field;
    send(message);
  }

  // The autocomplete tokens that ask for a secret.
  var secretAutocomplete = ['current-password', 'new-password', 'one-time-code', 'cc-number', 'cc-csc'];

  // What names a secret field's value, for a field that holds a secret:
  // a password input, or one whose autocomplete asks for a secret.
  function secretFieldOf(el) {
    if (!el || (el.nodeName !== 'INPUT' && el.nodeName !== 'TEXTAREA')) return null;
    var password = el.nodeName === 'INPUT' && (el.type || '').toLowerCase() === 'password';
    var tokens = (el.getAttribute('autocomplete') || '').toLowerCase().split(/\s+/);
    var asked = tokens.some(function(token) { return secretAutocomplete.indexOf(token) !== -1; });
    if (!password && !asked) return null;
    var label = '';
    try {
      label = (window.__fd.getAccessibleName && window.__fd.getAccessibleName(el)) || '';
    } catch (e) {
      label = '';
    }
    return { password: password, label: label, name: el.getAttribute('name') || '', id: el.id || '' };
  }

  function generate(el, options) {
    var generated = injected.generateSelector(el, Object.assign({ testIdAttributeName: testIdAttributeName }, options || {}));
    return generated && generated.selector ? generated : null;
  }

  function describeSelector(selector) {
    return { selector: selector, locator: injected.utils.asLocator('javascript', selector) };
  }

  function describe(el, options) {
    try {
      var generated = generate(el, options);
      return generated && describeSelector(generated.selector);
    } catch (e) {
      return null;
    }
  }

  function ensureHighlight() {
    if (!highlight && injected.createHighlight && document.documentElement) {
      highlight = injected.createHighlight();
      highlight.install();
    }
    return highlight;
  }

  function clearHighlight() {
    if (highlight) highlight.clearHighlight();
  }

  function showHighlight(elements, selector) {
    if (quiet) return;
    var hl = ensureHighlight();
    if (!hl) return;
    if (!elements || !elements.length) { hl.clearHighlight(); return; }
    var tooltipText = injected.utils.asLocator('javascript', selector);
    var color = asserting() ? '#8acae480' : '#6fa8dc7f';
    hl.updateHighlight(elements.map(function(element) {
      return { element: element, color: color, tooltipText: tooltipText };
    }));
  }

  function setMode(next) {
    if (next === mode) return;
    mode = next;
    resetHovered();
    clearHoverTracking();
    activeModel = null;
  }

  function consume(e) {
    e.preventDefault();
    e.stopPropagation();
    e.stopImmediatePropagation();
  }

  // What ferridriver shows on top of the page: a highlight or the annotation dock.
  function isOverlayHost(node) {
    return !!node && ((node.nodeName || '').toLowerCase() === 'x-pw-glass' ||
      !!(node.hasAttribute && node.hasAttribute('data-fd-internal')));
  }

  function isOverlayNode(node) {
    if (!node) return false;
    var cur = node.nodeType === 1 ? node : node.parentElement;
    while (cur) {
      if (isOverlayHost(cur)) return true;
      cur = cur.parentElement || (cur.getRootNode && cur.getRootNode().host) || null;
    }
    return false;
  }

  var quiet = !!globalThis.__fdRecorderQuiet;

  // Input that is not the page's, or in a quiet recording not a person's.
  function onOverlay(e) {
    if (quiet && globalThis.__fdAnnotateCtrl && globalThis.__fdAnnotateCtrl.isYielding()) return true;
    return e.composedPath().some(isOverlayHost);
  }

  function deepEventTarget(e) {
    var node = e.composedPath()[0];
    return node && node.nodeType === 3 ? node.parentElement : node;
  }

  function deepActiveElement() {
    var element = document.activeElement;
    while (element && element.shadowRoot && element.shadowRoot.activeElement)
      element = element.shadowRoot.activeElement;
    return element;
  }

  function asCheckbox(node) {
    if (!node || node.nodeName !== 'INPUT') return null;
    return ['checkbox', 'radio'].indexOf(node.type) !== -1 ? node : null;
  }

  function isRangeInput(node) {
    return !!node && node.nodeName === 'INPUT' && (node.type || '').toLowerCase() === 'range';
  }

  // Controls that open a native picker: the pick, not the click, is what
  // the person did.
  var nativePickerInputTypes = ['color', 'date', 'datetime-local', 'file', 'month', 'range', 'time', 'week'];

  function ignoredMouseTarget(node) {
    if (!node) return true;
    if (node.nodeName === 'SELECT' || node.nodeName === 'OPTION') return true;
    return node.nodeName === 'INPUT' && nativePickerInputTypes.indexOf(node.type) !== -1;
  }

  function selectorFor(element, options) {
    var generated = generate(element, options);
    return generated ? generated.selector : null;
  }

  function hoveredSelectorOr(element) {
    if (hoveredModel && hoveredElement && hoveredElement.isConnected &&
        (hoveredElement === element || hoveredElement.contains(element) || element.contains(hoveredElement))) {
      return hoveredModel.selector;
    }
    return selectorFor(element);
  }

  function activeSelectorFor(element) {
    if (activeModel && activeModel.elements[0] === element) return activeModel.selector;
    return selectorFor(element);
  }

  function record(action, selector, field) {
    if (!selector) return;
    var described = describeSelector(selector);
    action.selector = described.selector;
    action.locator = described.locator;
    emit(action, field);
  }

  function hasValue(el) {
    var tag = (el.tagName || '').toUpperCase();
    return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';
  }

  function assertionFor(el) {
    if (mode === 'assertingVisibility') {
      var visible = describe(el);
      return visible && { type: 'assertVisible', selector: visible.selector, locator: visible.locator };
    }
    if (mode === 'assertingValue') {
      if (!hasValue(el)) return null;
      var target = describe(el);
      if (!target) return null;
      var type = (el.type || '').toLowerCase();
      if ((el.tagName || '').toUpperCase() === 'INPUT' && (type === 'checkbox' || type === 'radio'))
        return { type: 'assertChecked', selector: target.selector, locator: target.locator, checked: !!el.checked };
      return { type: 'assertValue', selector: target.selector, locator: target.locator, value: el.value };
    }
    if (mode === 'assertingText') {
      var text = describe(el, { forTextExpect: true });
      if (!text) return null;
      textCache.clear();
      return {
        type: 'assertText',
        selector: text.selector,
        locator: text.locator,
        text: injected.utils.elementText(textCache, el).normalized,
        substring: true,
      };
    }
    return null;
  }

  // ── What the pointer is over ──

  var LANDMARK_TAGS = { HTML: 1, BODY: 1, MAIN: 1, HEADER: 1, NAV: 1, FOOTER: 1, ASIDE: 1 };

  function isLandmark(el) {
    if (!el || el.nodeType !== 1) return true;
    if (LANDMARK_TAGS[(el.tagName || '').toUpperCase()]) return true;
    var role = el.getAttribute('role');
    return role === 'navigation' || role === 'banner' || role === 'main' || role === 'contentinfo';
  }

  function hoverTriggerFor(el) {
    var cur = el;
    for (var depth = 0; cur && cur.nodeType === 1 && depth < 5; depth++) {
      var tag = (cur.tagName || '').toUpperCase();
      if (LANDMARK_TAGS[tag]) break;
      if (tag === 'BUTTON' || tag === 'A' || tag === 'SUMMARY' ||
          cur.hasAttribute('aria-haspopup') || cur.hasAttribute('aria-expanded') ||
          cur.getAttribute('role') === 'button' || cur.getAttribute('role') === 'menuitem' ||
          cur.getAttribute('role') === 'tab') {
        return cur;
      }
      cur = cur.parentElement;
    }
    return el;
  }

  function clearHoverTracking() {
    lastHoverTrigger = null;
    hoverRevealStack = [];
    recentHoverTriggers = [];
  }

  function pruneHoverReveals(target) {
    if (!hoverRevealStack.length) return;
    hoverRevealStack = hoverRevealStack.filter(function(entry) {
      if (!entry.triggerEl || !entry.triggerEl.isConnected) return false;
      if (target && (entry.triggerEl === target || entry.triggerEl.contains(target))) return true;
      entry.containers = entry.containers.filter(function(c) { return c && c.isConnected; });
      return entry.containers.some(function(c) { return target && (c === target || c.contains(target)); });
    });
  }

  function recordHoverContainer(trigger, container, now) {
    if (!trigger || !trigger.selector || !container) return;
    var existing = null;
    for (var i = hoverRevealStack.length - 1; i >= 0; i--) {
      if (hoverRevealStack[i].triggerEl === trigger.el) {
        existing = hoverRevealStack[i];
        break;
      }
    }
    if (existing) {
      if (existing.containers.indexOf(container) === -1 && existing.containers.length < 16) {
        existing.containers.push(container);
      }
      existing.at = now;
      return;
    }
    hoverRevealStack.push({
      triggerEl: trigger.el,
      triggerSelector: trigger.selector,
      containers: [container],
      at: now,
    });
    if (hoverRevealStack.length > 6) hoverRevealStack.shift();
  }

  function findCssHoverTrigger(target) {
    if (!target || !recentHoverTriggers.length) return null;
    var now = Date.now();
    // Walk up from the clicked element to find a floating/submenu container
    // (absolute/fixed popover or nested list) inside a hovered parent.
    var sub = null;
    var cur = target.parentElement;
    for (var depth = 0; cur && cur.nodeType === 1 && !isLandmark(cur) && depth < 6; depth++) {
      var pos = '';
      try { pos = getComputedStyle(cur).position; } catch (e) { pos = ''; }
      var role = cur.getAttribute('role');
      var tag = (cur.tagName || '').toUpperCase();
      if (pos === 'absolute' || pos === 'fixed' || role === 'menu' || role === 'listbox' ||
          role === 'dialog' || (tag === 'UL' && cur.parentElement && cur.parentElement.tagName === 'LI')) {
        sub = cur;
        break;
      }
      cur = cur.parentElement;
    }
    if (!sub) return null;
    var wrapper = sub.parentElement;
    for (var up = 0; wrapper && wrapper.nodeType === 1 && !isLandmark(wrapper) && up < 3; up++) {
      var hovered = false;
      try { hovered = wrapper.matches(':hover'); } catch (e) { hovered = false; }
      if (hovered) {
        for (var i = recentHoverTriggers.length - 1; i >= 0; i--) {
          var prev = recentHoverTriggers[i];
          if (now - prev.at > 4000) continue;
          if (!prev.el || !prev.el.isConnected || !prev.selector) continue;
          if (prev.el === target || prev.el.contains(target) || target.contains(prev.el)) continue;
          if (wrapper.contains(prev.el) && !sub.contains(prev.el)) {
            return prev.selector;
          }
        }
      }
      wrapper = wrapper.parentElement;
    }
    return null;
  }

  function emitHoverChainFor(target) {
    if (!target || !recording()) return;
    var emitted = {};
    var matched = false;
    for (var i = 0; i < hoverRevealStack.length; i++) {
      var entry = hoverRevealStack[i];
      if (!entry.triggerEl || !entry.triggerEl.isConnected || !entry.triggerSelector) continue;
      if (entry.triggerEl === target || entry.triggerEl.contains(target) || target.contains(entry.triggerEl)) continue;
      var inside = entry.containers.some(function(c) { return c && c.isConnected && c.contains(target); });
      if (inside && !emitted[entry.triggerSelector]) {
        emitted[entry.triggerSelector] = true;
        matched = true;
        record({ type: 'hover' }, entry.triggerSelector);
      }
    }
    if (!matched) {
      var cssTrigger = findCssHoverTrigger(target);
      if (cssTrigger) record({ type: 'hover' }, cssTrigger);
    }
    hoverRevealStack = [];
  }

  function installObserver() {
    if (observer || !document.body) return;
    observer = new MutationObserver(function(mutations) {
      var now = Date.now();
      var trackHover = recording() &&
        lastHoverTrigger &&
        lastHoverTrigger.el &&
        lastHoverTrigger.el.isConnected &&
        (now - lastHoverTrigger.at) <= 650 &&
        (now - lastPointerDownTime) > 450 &&
        (now - lastClickTime) > 450 &&
        (now - lastKeyTime) > 450;

      for (var i = 0; i < mutations.length; i++) {
        var m = mutations[i];
        if (hoveredElement && m.removedNodes && m.removedNodes.length) {
          for (var j = 0; j < m.removedNodes.length; j++) {
            if (m.removedNodes[j] === hoveredElement || m.removedNodes[j].contains(hoveredElement)) resetHovered();
          }
        }
        if (!trackHover) continue;
        if (m.type === 'childList' && m.addedNodes && m.addedNodes.length) {
          for (var k = 0; k < m.addedNodes.length; k++) {
            var added = m.addedNodes[k];
            if (!added || added.nodeType !== 1 || isOverlayNode(added) || isLandmark(added)) continue;
            if (lastHoverTrigger.el.contains(added)) continue;
            recordHoverContainer(lastHoverTrigger, added, now);
          }
        } else if (m.type === 'attributes') {
          var el = m.target;
          if (!el || el.nodeType !== 1 || isOverlayNode(el) || isLandmark(el)) continue;
          if (el === lastHoverTrigger.el || lastHoverTrigger.el.contains(el)) continue;
          if (el.contains(lastHoverTrigger.el)) {
            var tag = (el.tagName || '').toUpperCase();
            if (tag !== 'LI' && tag !== 'DETAILS' && el.getAttribute('role') !== 'menuitem') continue;
          }
          recordHoverContainer(lastHoverTrigger, el, now);
        }
      }
    });
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['class', 'style', 'hidden', 'inert', 'open', 'aria-hidden', 'aria-expanded', 'data-state', 'data-open'],
    });
  }

  function resetHovered() {
    hoveredElement = null;
    hoveredModel = null;
    clearHighlight();
  }

  function updateHovered() {
    installObserver();
    if (!hoveredElement || !hoveredElement.isConnected) {
      resetHovered();
      return;
    }
    var generated;
    try {
      generated = generate(hoveredElement, mode === 'assertingText' ? { forTextExpect: true } : undefined);
    } catch (e) {
      generated = null;
    }
    if (hoveredModel && generated && hoveredModel.selector === generated.selector) return;
    hoveredModel = generated ? { selector: generated.selector, elements: generated.elements } : null;
    if (hoveredModel) showHighlight(hoveredModel.elements, hoveredModel.selector);
    else clearHighlight();
  }

  document.addEventListener('mousemove', function(e) {
    if (!e.isTrusted || !active || mode === 'none' || onOverlay(e)) return;
    var target = deepEventTarget(e);
    if (!target || target.nodeType !== 1) return;
    if (hoveredElement === target) return;
    hoveredElement = target;
    updateHovered();
    if (recording()) {
      pruneHoverReveals(target);
      var trigger = hoverTriggerFor(target);
      if (trigger && trigger.nodeType === 1 && !isLandmark(trigger)) {
        var now = Date.now();
        if (!lastHoverTrigger || lastHoverTrigger.el !== trigger) {
          var sel = (hoveredModel && hoveredModel.elements && hoveredModel.elements[0] === trigger)
            ? hoveredModel.selector
            : selectorFor(trigger);
          if (sel) {
            lastHoverTrigger = { el: trigger, selector: sel, at: now };
            recentHoverTriggers = recentHoverTriggers.filter(function(item) {
              return item.el !== trigger && (now - item.at) < 4000;
            });
            recentHoverTriggers.push(lastHoverTrigger);
            if (recentHoverTriggers.length > 4) recentHoverTriggers.shift();
          }
        }
      }
    }
  }, true);

  document.addEventListener('mouseleave', function(e) {
    if (!e.isTrusted || !active || onOverlay(e)) return;
    // Leaving an iframe.
    if (window.top !== window && deepEventTarget(e).nodeType === Node.DOCUMENT_NODE) {
      hoveredElement = null;
      updateHovered();
    }
  }, true);

  document.addEventListener('scroll', function(e) {
    if (!e.isTrusted || !active) return;
    resetHovered();
    hoverRevealStack = [];
  }, true);

  document.addEventListener('focus', function(e) {
    if (!e.isTrusted || !active || mode !== 'recording' || onOverlay(e)) return;
    var element = deepActiveElement();
    // Firefox focuses the body when a backgrounded window is clicked.
    if (element === document.body) return;
    var generated = null;
    try {
      generated = element ? generate(element) : null;
    } catch (err) {
      generated = null;
    }
    activeModel = generated ? { selector: generated.selector, elements: generated.elements } : null;
    hoveredElement = element;
    updateHovered();
  }, true);

  document.addEventListener('mousedown', function(e) {
    if (!e.isTrusted || !active || onOverlay(e)) return;
    if (asserting()) { consume(e); return; }
    lastPointerDownTime = Date.now();
    if (mode !== 'recording' || ignoredMouseTarget(deepEventTarget(e))) return;
    activeModel = hoveredModel;
  }, true);

  // ── Assertion picking: the click that picks never reaches the page ──

  ['pointerdown', 'pointerup', 'mouseup', 'dblclick', 'auxclick', 'contextmenu'].forEach(function(type) {
    document.addEventListener(type, function(e) {
      if (e.isTrusted && active && asserting()) consume(e);
    }, true);
  });

  // ── Click ──

  document.addEventListener('click', function(e) {
    if (!e.isTrusted || !active || mode === 'none' || onOverlay(e)) return;
    if (asserting()) {
      consume(e);
      var picked = document.elementFromPoint(e.clientX, e.clientY) || e.target;
      var assertion = picked && assertionFor(picked);
      if (!assertion) return;
      mode = 'recording';
      clearHighlight();
      emit(assertion, assertion.type === 'assertValue' ? secretFieldOf(picked) : null);
      return;
    }
    // Sliding a range can end in a click on another element.
    if (isRangeInput(hoveredElement)) return;
    var target = deepEventTarget(e);
    if (ignoredMouseTarget(target)) return;
    // A click the keyboard made (Enter on a button, Space on a checkbox)
    // has no click count and is recorded as the key press.
    if (e.detail === 0) return;

    var checkbox = asCheckbox(target);
    if (checkbox && e.detail === 1) {
      emitHoverChainFor(target);
      // `checked` already holds the state the click left.
      record({ type: checkbox.checked ? 'check' : 'uncheck' }, hoveredSelectorOr(target));
      return;
    }
    recordClick(e, buttonFor(e), e.detail, target);
  }, true);

  // A middle click; a right click is the context menu's.
  document.addEventListener('auxclick', function(e) {
    if (!e.isTrusted || !active || mode !== 'recording' || onOverlay(e) || e.button === 2) return;
    var target = deepEventTarget(e);
    if (ignoredMouseTarget(target)) return;
    recordClick(e, buttonFor(e), e.detail || 1, target);
  }, true);

  // A context menu the keyboard opened is not a click.
  document.addEventListener('contextmenu', function(e) {
    if (!e.isTrusted || !active || mode !== 'recording' || onOverlay(e) || e.button !== 2) return;
    var target = deepEventTarget(e);
    if (ignoredMouseTarget(target)) return;
    recordClick(e, 'right', 1, target);
  }, true);

  function buttonFor(e) {
    if (e.which === 2) return 'middle';
    if (e.which === 3) return 'right';
    return 'left';
  }

  function modifiersFor(e) {
    var modifiers = [];
    if (e.altKey) modifiers.push('Alt');
    if (e.ctrlKey) modifiers.push('ControlOrMeta');
    if (e.metaKey) modifiers.push('ControlOrMeta');
    if (e.shiftKey) modifiers.push('Shift');
    return modifiers;
  }

  // The options a click is replayed with: only the ones that differ from a
  // plain left click, a double click's count being its name, and a
  // position only on a canvas, where the point is the target.
  function clickOptions(e, button, clickCount) {
    var options = {};
    if (button !== 'left') options.button = button;
    var modifiers = modifiersFor(e);
    if (modifiers.length) options.modifiers = modifiers;
    if (clickCount > 2) options.clickCount = clickCount;
    if (e.target && e.target.nodeName === 'CANVAS')
      options.position = { x: Math.round(e.offsetX), y: Math.round(e.offsetY) };
    return options;
  }

  function recordClick(e, button, clickCount, target) {
    emitHoverChainFor(target);
    lastClickTime = Date.now();
    var action = { type: clickCount === 2 ? 'dblclick' : 'click' };
    var options = clickOptions(e, button, clickCount);
    if (Object.keys(options).length) action.options = options;
    record(action, hoveredSelectorOr(target));
  }

  // ── Input: every change of value, trusted or not ──
  //
  // A select set from script reports its change as an untrusted `input`,
  // and that is still what the person chose.

  document.addEventListener('input', function(e) {
    if (!recording() || onOverlay(e)) return;
    var target = deepEventTarget(e);
    if (!target || target.nodeType !== 1) return;

    if (target.nodeName === 'INPUT' && target.type.toLowerCase() === 'file') {
      // A hidden file input opened by another element is not what the
      // pointer was over.
      var fileSelector = target === hoveredElement && hoveredModel ? hoveredModel.selector : selectorFor(target);
      var files = Array.prototype.map.call(target.files || [], function(f) { return f.name; });
      record({ type: 'upload', files: files }, fileSelector);
      return;
    }

    if (isRangeInput(target)) {
      record({ type: 'fill', value: target.value }, hoveredSelectorOr(target));
      return;
    }

    if (target.nodeName === 'INPUT' || target.nodeName === 'TEXTAREA' || target.isContentEditable) {
      if (asCheckbox(target)) return;
      // A contenteditable already holds the new text, so its selector must
      // not depend on that text.
      var selector = target.isContentEditable ? selectorFor(target, { noText: true }) : activeSelectorFor(target);
      record({ type: 'fill', value: target.isContentEditable ? target.innerText : target.value }, selector, secretFieldOf(target));
      return;
    }

    if (target.nodeName === 'SELECT') {
      var values = Array.prototype.map.call(target.selectedOptions, function(o) { return o.value; });
      record({ type: 'select', values: values }, activeSelectorFor(target));
    }
  }, true);

  // ── Keyboard: keys that act, not keys that type ──

  function shouldRecordKey(e) {
    var key = e.key;
    // An IME can send a key event with no key (autofill).
    if (typeof key !== 'string') return false;
    var target = deepEventTarget(e);
    // A new line in a multi-line field is part of what the fill records,
    // and so is what Backspace, Delete and AltGraph change.
    if (key === 'Enter' && (target.nodeName === 'TEXTAREA' || target.isContentEditable)) return false;
    if (['Backspace', 'Delete', 'AltGraph'].indexOf(key) !== -1) return false;
    // The QWERTZ at sign on macOS.
    if (key === '@' && e.code === 'KeyL') return false;
    // Pasting changes the value, which the fill records.
    if (navigator.platform.indexOf('Mac') !== -1) {
      if (key === 'v' && e.metaKey) return false;
    } else {
      if (key === 'v' && e.ctrlKey) return false;
      if (key === 'Insert' && e.shiftKey) return false;
    }
    if (['Shift', 'Control', 'Meta', 'Alt', 'Process'].indexOf(key) !== -1) return false;
    var hasModifier = e.ctrlKey || e.altKey || e.metaKey;
    if (key.length === 1 && !hasModifier) return !!asCheckbox(target);
    return true;
  }

  function shortcut(e) {
    var parts = [];
    if (e.altKey) parts.push('Alt');
    if (e.ctrlKey) parts.push('ControlOrMeta');
    if (e.metaKey) parts.push('ControlOrMeta');
    if (e.shiftKey) parts.push('Shift');
    parts.push(e.key);
    return parts.join('+');
  }

  document.addEventListener('keydown', function(e) {
    if (!e.isTrusted || !active || onOverlay(e)) return;
    if (asserting()) {
      consume(e);
      if (e.key === 'Escape') {
        mode = 'recording';
        clearHighlight();
        send({ kind: 'mode', mode: 'recording' });
      }
      return;
    }
    lastKeyTime = Date.now();
    if (mode !== 'recording' || !shouldRecordKey(e)) return;
    var target = deepEventTarget(e);
    if (e.key === ' ') {
      var checkbox = asCheckbox(target);
      // The box toggles after keydown, so it is about to hold the opposite.
      if (checkbox && e.detail === 0) {
        record({ type: checkbox.checked ? 'uncheck' : 'check' }, activeSelectorFor(target));
        return;
      }
    }
    record({ type: 'press', key: shortcut(e) }, activeSelectorFor(target));
  }, true);

  ['keyup', 'keypress'].forEach(function(type) {
    document.addEventListener(type, function(e) {
      if (e.isTrusted && active && asserting()) consume(e);
    }, true);
  });

  // ── Controls the host drives ──

  window.__fdRecorderSetMode = setMode;
  window.__fdRecorderTeardown = function() {
    active = false;
    resetHovered();
    clearHoverTracking();
    activeModel = null;
    if (observer) observer.disconnect();
    observer = null;
    if (highlight) highlight.uninstall();
    highlight = null;
  };

  send({ kind: 'hello' });
})();
