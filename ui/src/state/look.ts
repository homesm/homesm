// How the app looks (docs/development/ui.md, "Looks"): a theme, an accent
// colour and light or dark, as the home screen's layers say it
// (`Screen.look`, home/screen.ts). The page carries `data-mode` (light or
// dark, tokens.css) and, for a theme but HomeSM's own or an accent, the
// tokens it changes, which another chunk makes (look-colours.ts). The browser
// keeps the look last shown with its tokens (`homesm.look`), so that the
// first paint has them.
import { computed, effect, signal } from '@preact/signals';
import type { ScreenLook } from '../api/types';

export type Look = ScreenLook;
export type Theme = NonNullable<Look['theme']>;
export type Mode = NonNullable<Look['mode']>;
/** A look's tokens in light and in dark. */
type Tokens = Record<'light' | 'dark', Record<string, string>>;

/** The themes there are; their colours are look-colours.ts's. */
const NAMES = 'homesm ocean violet rose sunset graphite night'.split(' ');
const KEY = 'homesm.look';

/** What the browser keeps: the look, and the tokens it was last drawn with. */
function kept(): { look: Look; tokens?: Tokens } {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null') as { look?: Look; tokens?: Tokens } | null;
    if (v?.look) return { look: known(v.look), tokens: v.tokens };
  } catch {
    /* storage may be off, or hold something else */
  }
  return { look: {} };
}

/** A look without what this program does not know. */
export function known(l: Look): Look {
  return {
    ...(l.theme && NAMES.includes(l.theme) ? { theme: l.theme } : {}),
    ...(typeof l.accent === 'string' && /^#[0-9a-f]{6}$/.test(l.accent) ? { accent: l.accent } : {}),
    ...(l.mode === 'light' || l.mode === 'dark' || l.mode === 'auto' ? { mode: l.mode } : {}),
  };
}

const first = kept();
/** The look shown now. */
export const look = signal<Look>(first.look);

const query = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: dark)') : undefined;
const deviceDark = signal(!!query?.matches);
query?.addEventListener?.('change', (e) => (deviceDark.value = e.matches));

export const isDark = (l: Look, device = deviceDark.value) => l.theme === 'night' || l.mode === 'dark' || (l.mode !== 'light' && device);
/** Whether the page is dark now: as the look says, else as the device is set. */
export const dark = computed(() => isDark(look.value));

/** Whether a look changes colours: any but HomeSM's own with its own accent. */
const coloured = (l: Look) => !!l.accent || (!!l.theme && l.theme !== 'homesm');
const nameOf = (l: Look) => `${l.theme ?? ''}/${l.accent ?? ''}`;

let set: string[] = [];
/** The tokens at hand, and the look they are of. */
let made: { of: string; tokens?: Tokens } = { of: nameOf(first.look), tokens: first.tokens };
/** Goes up whenever the page has other colours. */
export const drawn = signal(0);

function apply(tokens: Record<string, string>) {
  const { style } = document.documentElement;
  for (const k of set) if (!(k in tokens)) style.removeProperty(k);
  for (const [k, v] of Object.entries(tokens)) style.setProperty(k, v);
  set = Object.keys(tokens);
  drawn.value = drawn.peek() + 1;
}

/** Draws a look on the page: at once with the tokens at hand, and once they are made with its own. */
export function draw(l: Look, isDarkNow: boolean) {
  const root = document.documentElement;
  if (!root?.style?.setProperty) return;
  const mode = isDarkNow ? 'dark' : 'light';
  root.dataset.mode = mode;
  if (!coloured(l)) return apply({});
  const of = nameOf(l);
  if (made.of === of && made.tokens) apply(made.tokens[mode]);
  if (made.of === of && made.tokens !== first.tokens && made.tokens) return;
  // Kept ones are made anew too: a version of HomeSM may make them otherwise.
  void import('./look-colours').then(({ tokensOf }) => {
    made = { of, tokens: { light: tokensOf(l, false), dark: tokensOf(l, true) } };
    if (nameOf(look.peek()) !== of) return;
    apply(made.tokens![dark.peek() ? 'dark' : 'light']);
    keep();
  }, () => undefined);
}

/** Calls `f` whenever the page has taken other colours, until the answer is called: for what draws with the tokens itself. */
export function onLook(f: () => void): () => void {
  let begun = false;
  return effect(() => {
    void drawn.value;
    if (begun) queueMicrotask(f);
    begun = true;
  });
}

/** Whether the look shown is this browser's own reader's, and not one of a screen edited for someone else. */
let own = true;
function keep() {
  if (!own) return;
  const l = look.peek();
  try {
    if (Object.keys(l).length) localStorage.setItem(KEY, JSON.stringify({ look: l, ...(coloured(l) && made.of === nameOf(l) ? { tokens: made.tokens } : {}) }));
    else localStorage.removeItem(KEY);
  } catch {
    /* storage may be off */
  }
}

/** Shows a look from now on; `mine`: also at this browser's next first paint. */
export function showLook(l: Look, mine = true) {
  const next = known(l);
  own = mine;
  if (JSON.stringify(next) !== JSON.stringify(look.peek())) look.value = next;
  keep();
}
