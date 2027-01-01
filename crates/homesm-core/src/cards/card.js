// What HomeSM puts in front of a card's own page (docs/contracts/cards.md):
// the object `homesm`, by which the card hears what to draw and says what a
// person did on it. The page that holds the card answers it
// (ui/src/home/cards/marketplace.tsx); how the two talk is theirs alone and
// changes with HomeSM, while what a card calls here does not.
(() => {
  'use strict';
  // The one way out that the page's policy leaves open is a call from browser
  // to browser (WebRTC), which most browsers do not hold to it. It is taken
  // away here, before anything of the card runs. A page made anew would have
  // it again, and there are two ways to one: a frame that holds its page in
  // itself (srcdoc) and an address that is a script (javascript:). Both go
  // through the browser's Trusted Types, whose one policy is this: anything
  // else a card writes into its page passes. document.write is refused, since
  // a word can be written in two halves, and entities, which spell one
  // without its letters. The same word in the file itself is refused when the
  // card is read (cards.rs).
  for (const k of Object.getOwnPropertyNames(window)) if (/^(webkit|moz)?RTC|^XSLTProcessor$/.test(k)) delete window[k];
  window.trustedTypes?.createPolicy('default', {
    createHTML: (html, _, sink) => (/srcdoc|^Document write/i.test(sink) || /srcdoc|<!ENTITY/i.test(html) ? null : html),
    createScript: (script, _, sink) => (/^(HTML|SVG)ScriptElement |^Element on/.test(sink) ? script : null),
  });

  let port;
  let state;
  let draw;
  let due = false;
  let count = 0;
  const waiting = new Map();
  const early = [];
  const say = (m) => (port ? port.postMessage(m) : early.push(m));
  const failed = (e) => say({ say: 'failed', text: String((e && e.message) || e).slice(0, 300) });

  // Drawn once a frame at most, however much changed.
  const redraw = () => {
    if (due || !draw || !state) return;
    due = true;
    requestAnimationFrame(() => {
      due = false;
      try {
        draw(state);
      } catch (e) {
        failed(e);
        throw e;
      }
    });
  };

  const heard = (m) => {
    if (m.say === 'state') {
      state = m.state;
      const root = document.documentElement;
      for (const [k, v] of Object.entries(state.colours)) root.style.setProperty(k, v);
      root.style.colorScheme = state.dark ? 'dark' : 'light';
      root.lang = state.language;
      root.dir = state.direction;
      redraw();
    } else if (m.say === 'done') {
      const w = waiting.get(m.id);
      waiting.delete(m.id);
      if (w) m.error ? w[1](new Error(m.error)) : w[0]();
    }
  };

  addEventListener('message', (e) => {
    if (port || e.source !== parent || !e.data || e.data.homesm !== 1 || !e.ports[0]) return;
    port = e.ports[0];
    port.onmessage = (x) => heard(x.data);
    for (const m of early.splice(0)) port.postMessage(m);
  });
  addEventListener('error', (e) => failed(e.message));
  addEventListener('unhandledrejection', (e) => failed(e.reason));

  const id = (d) => (typeof d === 'object' && d ? d.id : d);
  Object.defineProperty(window, 'homesm', {
    value: Object.freeze({
      interface: 1,
      /** Calls `f` with everything there is to draw: now, and whenever some of it changes. */
      show(f) {
        draw = f;
        redraw();
      },
      /** Sends a command to a device the card was given; resolves when it was done, rejects with why it was not. */
      command: (device, capability, command, args = {}) =>
        new Promise((done, no) => {
          waiting.set(++count, [done, no]);
          say({ say: 'command', id: count, device: id(device), capability, command, args });
        }),
      /** Opens the page of a device the card was given. */
      open: (device) => say({ say: 'open', device: id(device) }),
      /** How high the card needs to be at the whole width, in pixels. */
      height: (px) => say({ say: 'height', px: Number(px) }),
    }),
  });
  parent.postMessage({ homesm: 1, say: 'here' }, '*');
})();
