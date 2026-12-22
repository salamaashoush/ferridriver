// Runs in the page's own world, where its timers are. Until the page is frozen every
// wrapper only passes through. Timers a page set before this script ran are out of reach.
((key) => {
  if (Object.prototype.hasOwnProperty.call(window, key)) return;

  const state = { frozen: false, guard: false };
  const held = new Map();
  const { apply } = Reflect;

  const holdable = (name, clearName, repeats) => {
    const native = window[name];
    const nativeClear = window[clearName];
    if (typeof native !== 'function' || typeof nativeClear !== 'function') return;
    const queue = new Map();
    held.set(name, queue);
    window[name] = new Proxy(native, {
      apply(target, self, args) {
        const callback = args[0];
        if (typeof callback !== 'function') return apply(target, self, args);
        let id;
        const run = function (...callArgs) {
          if (!state.frozen) return apply(callback, this, callArgs);
          // A repeating timer simply misses the ticks: it goes on by itself.
          if (!repeats) queue.set(id, () => apply(callback, this, callArgs));
        };
        id = apply(target, self, [run, ...args.slice(1)]);
        return id;
      },
    });
    window[clearName] = new Proxy(nativeClear, {
      apply(target, self, args) {
        queue.delete(args[0]);
        return apply(target, self, args);
      },
    });
  };
  holdable('setTimeout', 'clearTimeout', false);
  holdable('setInterval', 'clearInterval', true);
  holdable('requestAnimationFrame', 'cancelAnimationFrame', false);
  holdable('requestIdleCallback', 'cancelIdleCallback', false);
  // The two clear functions are interchangeable by specification.
  const clearBoth = window.clearInterval;
  window.clearInterval = new Proxy(clearBoth, {
    apply(target, self, args) {
      held.get('setTimeout')?.delete(args[0]);
      return apply(target, self, args);
    },
  });

  const animations = new Set();
  const media = new Set();
  let style = null;

  // Hover menus close and fields validate when the pointer or focus leaves them, which it
  // does on the way to whoever is annotating.
  const guarded = [
    'pointerover', 'pointerout', 'pointerenter', 'pointerleave', 'pointermove',
    'mouseover', 'mouseout', 'mouseenter', 'mouseleave', 'mousemove',
    'focusin', 'focusout', 'focus', 'blur', 'wheel',
  ];
  const stop = event => {
    if (state.guard && event.isTrusted) event.stopImmediatePropagation();
  };

  const freeze = guard => {
    state.guard = guard;
    if (state.frozen) return;
    state.frozen = true;
    if (document.documentElement) {
      style = document.createElement('style');
      style.textContent =
        '*,*::before,*::after{animation-play-state:paused!important;caret-color:transparent!important}';
      document.documentElement.appendChild(style);
    }
    for (const animation of document.getAnimations?.() ?? []) {
      if (animation.playState !== 'running') continue;
      animation.pause();
      animations.add(animation);
    }
    for (const element of document.querySelectorAll('video, audio')) {
      if (element.paused) continue;
      element.pause();
      media.add(element);
    }
  };

  const thaw = () => {
    state.guard = false;
    if (!state.frozen) return;
    state.frozen = false;
    style?.remove();
    style = null;
    for (const animation of animations) {
      try {
        animation.play();
      } catch {
        // Its element went away meanwhile.
      }
    }
    animations.clear();
    for (const element of media) element.play().catch(() => {});
    media.clear();
    const frames = held.get('requestAnimationFrame');
    for (const queue of held.values()) {
      const waiting = [...queue.values()];
      queue.clear();
      for (const run of waiting) {
        // One failing callback must not lose the others, and must still reach the page's
        // error handlers.
        if (queue === frames) window.requestAnimationFrame(run);
        else window.setTimeout(run, 0);
      }
    }
  };

  for (const type of guarded) window.addEventListener(type, stop, true);
  Object.defineProperty(window, key, {
    value: (frozen, guard) => (frozen ? freeze(guard === true) : thaw()),
  });
})
