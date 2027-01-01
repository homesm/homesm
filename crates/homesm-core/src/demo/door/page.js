(() => {
  'use strict';
  const PATH = '/api/v1/demo/door';
  const at = (id) => document.getElementById(id);
  const given = JSON.parse(at('door').textContent);
  const texts = given.texts;

  // The website's own page does the same work for the password (homesm-website): the two belong
  // together, and the core's tests hold a vector for both.
  // Finds `count` numbers, each larger than the last, whose SHA-256 with the challenge starts with
  // `bits` zero bits. The challenge fills one block of SHA-256; a number, in eight hexadecimal
  // digits, stands alone in the second. Runs in a worker, from its own text.
  function solve(challenge, bits, count, found) {
    const K = Int32Array.of(
      0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
      0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
      0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
      0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
      0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
      0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
      0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
      0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2);
    const w = new Int32Array(64);
    const block = (s, out) => {
      for (let i = 16; i < 64; i++) {
        const x = w[i - 15], y = w[i - 2];
        w[i] = w[i - 16] + w[i - 7]
          + ((x >>> 7 | x << 25) ^ (x >>> 18 | x << 14) ^ x >>> 3)
          + ((y >>> 17 | y << 15) ^ (y >>> 19 | y << 13) ^ y >>> 10);
      }
      let a = s[0], b = s[1], c = s[2], d = s[3], e = s[4], f = s[5], g = s[6], h = s[7];
      for (let i = 0; i < 64; i++) {
        const t = h + ((e >>> 6 | e << 26) ^ (e >>> 11 | e << 21) ^ (e >>> 25 | e << 7)) + (g ^ e & (f ^ g)) + K[i] + w[i] | 0;
        const u = ((a >>> 2 | a << 30) ^ (a >>> 13 | a << 19) ^ (a >>> 22 | a << 10)) + (a & b | c & (a | b)) | 0;
        h = g; g = f; f = e; e = d + t | 0; d = c; c = b; b = a; a = t + u | 0;
      }
      out[0] = s[0] + a; out[1] = s[1] + b; out[2] = s[2] + c; out[3] = s[3] + d;
      out[4] = s[4] + e; out[5] = s[5] + f; out[6] = s[6] + g; out[7] = s[7] + h;
    };
    const first = Int32Array.of(0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19);
    const half = new Int32Array(8), out = new Int32Array(8);
    for (let i = 0; i < 64; i++) w[i >> 2] = w[i >> 2] << 8 | challenge.charCodeAt(i);
    block(first, half);
    w.fill(0);
    w[2] = 0x80000000;
    w[15] = 72 * 8;
    const digits = Array.from({ length: 256 }, (_, i) => {
      const s = i.toString(16).padStart(2, '0');
      return s.charCodeAt(0) << 8 | s.charCodeAt(1);
    });
    const numbers = [];
    for (let n = 0; numbers.length < count; n++) {
      w[0] = digits[n >>> 24] << 16 | digits[n >>> 16 & 255];
      w[1] = digits[n >>> 8 & 255] << 16 | digits[n & 255];
      block(half, out);
      if (out[0] >>> 32 - bits === 0) {
        numbers.push(n);
        found(numbers.length);
      }
    }
    return numbers;
  }

  /** The work under way: its challenge, until when it counts, and its numbers once they are found. */
  let work;

  function begin(door) {
    const { challenge, zero_bits: bits, numbers: count, valid_s: valid } = door;
    const shown = (n) => at('ring').setAttribute('stroke-dashoffset', String(100 - 100 * n / count));
    shown(0);
    const here = () => new Promise((done) => setTimeout(() => done(solve(challenge, bits, count, shown)), 50));
    const done = new Promise((resolve) => {
      let worker;
      try {
        const text = `onmessage = (e) => postMessage((${solve})(...e.data, (n) => postMessage(n)));`;
        worker = new Worker(URL.createObjectURL(new Blob([text], { type: 'text/javascript' })));
      } catch {
        return resolve(here());
      }
      worker.onmessage = (e) => {
        if (typeof e.data === 'number') return shown(e.data);
        worker.terminate();
        resolve(e.data);
      };
      worker.onerror = () => resolve(here());
      worker.postMessage([challenge, bits, count]);
    });
    work = { challenge, done, until: performance.now() + (valid - 20) * 1000 };
  }

  const say = (text, kind = '') => {
    at('say').textContent = text;
    at('say').className = kind;
  };
  const ask = () => fetch(PATH, { cache: 'no-store' }).then((r) => (r.ok ? r.json() : Promise.reject(r.status)));

  /** Hands in the work, and with it the password; answers what was wrong, or nothing. */
  async function enter(more) {
    for (let again = 0; again < 4; again++) {
      if (performance.now() > work.until) begin(await ask());
      const numbers = await work.done;
      const body = JSON.stringify({ challenge: work.challenge, numbers, ...more });
      const r = await fetch(PATH, { method: 'POST', headers: { 'content-type': 'application/json' }, body });
      if (r.ok) {
        // The pass is a cookie: the page loads again only when the browser kept it.
        if ((await ask()).open) return void location.reload();
        return { code: 'no_cookie' };
      }
      const { error } = await r.json();
      begin(await ask());
      // An answer that came too late, or after the demo started again: once more, with new work.
      if (error.code !== 'demo_door') return error;
    }
    return { code: '' };
  }

  // The demo is light, whatever the device is set to, until a visitor chooses otherwise: this browser
  // keeps the look where HomeSM's first paint looks for it (ui/src/state/look.ts).
  try {
    const LOOK = 'homesm.look';
    if (!localStorage.getItem(LOOK)) localStorage.setItem(LOOK, '{"look":{"mode":"light"}}');
  } catch { /* the home says it a moment later */ }

  // The language chosen here is the demo's too: this browser keeps it where HomeSM looks for it
  // (ui/src/text/own.ts), and in a cookie, by which the core writes this page in it.
  const STORE = 'homesm.lang';
  const kept = () => {
    try {
      return localStorage.getItem(STORE);
    } catch {
      return null;
    }
  };
  /** Keeps the language and loads the page in it; false when the browser keeps no cookie. */
  function speak(code) {
    try {
      localStorage.setItem(STORE, code);
    } catch { /* the page is in it all the same */ }
    const cookie = `homesm_demo_lang=${code}`;
    document.cookie = `${cookie}; Path=/; Max-Age=31536000; SameSite=Lax`;
    if (!document.cookie.split('; ').includes(cookie)) return false;
    location.reload();
    return true;
  }

  const shown = document.documentElement.lang;
  // The day the program was made, as the page's language writes it, in the reader's own form of it
  // where the browser has one (British English).
  const built = at('built');
  try {
    const own = navigator.languages.find((l) => l.split('-')[0] === shown.split('-')[0]);
    const day = new Intl.DateTimeFormat([shown === 'en' && own || shown, shown], { dateStyle: 'long', timeZone: 'UTC', calendar: 'gregory' });
    built.dateTime = built.textContent;
    built.textContent = day.format(new Date(built.textContent));
  } catch { /* as it stands */ }

  // The city the demo is set in: London, or the one a visitor chooses from the demo's list.
  // HomeSM reads a chosen one from this browser (ui/src/demo/place.ts); what is sent is what was
  // typed, and only to search for it. Answers what to do as the demo opens.
  const PLACE = 'homesm.demo.city';
  function cities() {
    const [city, list, none] = ['city', 'cities', 'none'].map(at);
    const country = (code) => {
      try {
        return new Intl.DisplayNames(shown, { type: 'region' }).of(code);
      } catch {
        return code;
      }
    };
    const look = (what) => fetch(`/api/v1/demo/cities?${new URLSearchParams({ ...what, lang: shown })}`)
      .then((r) => (r.ok ? r.json() : Promise.reject(r.status))).then((a) => a.cities);
    /** The city the field stands for (`home`: the demo's own, not chosen), and those under it with the one the arrows are on. */
    let place, found = [], on = -1, asked = 0, later;
    const take = (c) => {
      place = c;
      city.value = c?.name ?? '';
    };
    const mark = (i) => {
      on = i;
      [...list.children].forEach((o, n) => o.setAttribute('aria-selected', String(n === i)));
      const o = list.children[i];
      if (o) city.setAttribute('aria-activedescendant', o.id);
      else city.removeAttribute('aria-activedescendant');
      o?.scrollIntoView({ block: 'nearest' });
    };
    const show = (all) => {
      found = all;
      list.replaceChildren(...all.map((c, i) => {
        const o = document.createElement('li');
        o.id = `city-${i}`;
        o.setAttribute('role', 'option');
        const name = document.createElement('span');
        name.textContent = c.name;
        const where = document.createElement('small');
        where.textContent = [c.near && texts.city_near.replace('{city}', c.near), country(c.country)].filter(Boolean).join(', ');
        o.append(name, ' ', where);
        o.onmousedown = (e) => {
          e.preventDefault();
          choose(i);
        };
        return o;
      }));
      list.hidden = !all.length;
      city.setAttribute('aria-expanded', String(!!all.length));
      mark(-1);
    };
    const close = () => {
      clearTimeout(later);
      asked++;
      show([]);
      none.textContent = '';
    };
    const choose = (i) => {
      take(found[i]);
      keep();
      close();
    };
    const keep = () => {
      try {
        if (place && !place.home) localStorage.setItem(PLACE, JSON.stringify(place, ['name', 'country', 'latitude', 'longitude']));
      } catch { /* the demo is set in London then */ }
    };
    city.oninput = () => {
      const typed = city.value.trim();
      const mine = ++asked;
      clearTimeout(later);
      if ([...typed].length < 2) return void close();
      later = setTimeout(async () => {
        const all = await look({ q: typed }).catch(() => undefined);
        if (mine !== asked || !all) return;
        show(all);
        none.textContent = all.length ? '' : texts.city_none;
      }, 120);
    };
    city.onkeydown = (e) => {
      if (e.isComposing) return;
      // Typed, and its answer not there yet: the demo does not open on it.
      if (e.key === 'Enter' && !found.length && city.value !== (place?.name ?? '')) e.preventDefault();
      if (!found.length) return;
      const n = found.length;
      if (e.key === 'ArrowDown') mark((on + 1) % n);
      else if (e.key === 'ArrowUp') mark((on < 1 ? n : on) - 1);
      else if (e.key === 'Enter') choose(Math.max(on, 0));
      else if (e.key === 'Escape') close();
      else return;
      e.preventDefault();
    };
    // What was typed and not chosen is nothing: the city stays the one it was.
    city.onblur = () => {
      close();
      take(place);
    };
    city.onfocus = () => city.select();
    // Whose list it is: a note beside the field's name, closed as a menu is.
    const [source, note] = ['source', 'note'].map(at);
    const tell = (open) => {
      if (!open && note.contains(document.activeElement)) source.focus();
      note.hidden = !open;
      source.setAttribute('aria-expanded', String(open));
    };
    source.onclick = () => tell(note.hidden);
    const shut = (e) => {
      if (e.key === 'Escape' || !e.key && ![source, note].some((x) => x.contains(e.target))) tell(false);
    };
    for (const what of ['pointerdown', 'focusin', 'keydown']) addEventListener(what, shut);
    try {
      const kept = JSON.parse(localStorage.getItem(PLACE));
      if (kept?.name) take(kept);
    } catch { /* none is kept */ }
    if (!place) {
      look({}).then(([c]) => {
        if (!c || place) return;
        place = { ...c, home: true };
        if (document.activeElement !== city) take(place);
      }, () => undefined);
    }
    return keep;
  }

  if (given.password) {
    const [form, open, password, language] = ['form', 'open', 'password', 'lang'].map(at);
    const before = kept();
    // Another was chosen in HomeSM's settings: the page follows, once.
    if (before !== shown && [...language.options].some((o) => o.lang === before)
      && !document.cookie.includes(`homesm_demo_lang=${before}`) && speak(before)) return;
    // Another language loads the page again: what was typed above it is there again, once.
    const TYPED = 'homesm.demo.typed';
    try {
      password.value = sessionStorage.getItem(TYPED) ?? '';
      sessionStorage.removeItem(TYPED);
    } catch { /* it is typed again */ }
    language.onchange = () => {
      try {
        sessionStorage.setItem(TYPED, password.value);
      } catch { /* as above */ }
      if (!speak(language.selectedOptions[0].lang)) say(texts.no_cookie, 'bad');
    };
    const keepCity = at('city') ? cities() : () => undefined;
    form.hidden = false;
    if (matchMedia('(pointer: fine)').matches) (password.value ? language : password).focus();
    const wait = (s) => {
      open.disabled = s > 0;
      open.textContent = s > 0 ? `${texts.open} (${s})` : texts.open;
      if (s > 0) setTimeout(wait, 1000, s - 1);
    };
    form.onsubmit = async (e) => {
      e.preventDefault();
      if (open.disabled) return;
      open.disabled = true;
      keepCity();
      say(texts.opening);
      let wrong;
      try {
        wrong = await enter({ password: password.value });
        if (!wrong) return;
      } catch {
        wrong = { code: 'no_answer' };
      }
      wait(wrong.retry_after_s ?? 0);
      say(texts[wrong.code] ?? texts.no_answer, 'bad');
      if (wrong.code === 'wrong_password') password.select();
    };
    begin(given);
  } else {
    const again = at('again');
    let pause = 2;
    const go = async (first) => {
      again.hidden = true;
      // Heard by a screen reader at once, seen only when it takes longer.
      say(texts.working, 'soon');
      const later = [setTimeout(() => (at('say').className = ''), 2000), setTimeout(say, 6000, texts.slow)];
      try {
        begin(first ?? (await ask()));
        const wrong = await enter();
        later.forEach(clearTimeout);
        if (!wrong) return;
        say(texts[wrong.code] ?? texts.no_answer, 'bad');
        again.hidden = false;
      } catch {
        // Nobody answers: the demo starts again, or the connection is gone.
        later.forEach(clearTimeout);
        say(texts.no_answer, 'bad');
        setTimeout(go, pause * 1000);
        pause = Math.min(pause * 2, 30);
      }
    };
    again.onclick = () => go();
    go(given);
  }
})();
