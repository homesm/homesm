// The colours of a look (state/look.ts), a chunk of its own: loaded only
// where a theme or an accent colour is chosen, or offered. A theme's tokens
// are made from the ones in tokens.css: greys keep their lightness and take
// the theme's tint; the accent takes the theme's hue, or the one a person
// chose, and is made darker or lighter until the text on it, and it as text,
// reach 4.5:1. What means something (good, warning, danger, a lamp that is
// on, the lines of a chart) stays as it is in every theme.
import type { Look, Theme } from './look';

/** Themes in the order they are offered: the accent, and the hue and strength (OKLCH) its greys are tinted with. */
export const THEMES: Record<Theme, { accent: string; hue: number; tint: number }> = {
  homesm: { accent: '#19764a', hue: 160, tint: 0.006 },
  ocean: { accent: '#1769b5', hue: 245, tint: 0.012 },
  violet: { accent: '#7341c4', hue: 295, tint: 0.012 },
  rose: { accent: '#b8326b', hue: 355, tint: 0.01 },
  sunset: { accent: '#b4530d', hue: 55, tint: 0.012 },
  graphite: { accent: '#46525e', hue: 250, tint: 0.004 },
  night: { accent: '#19764a', hue: 160, tint: 0.004 },
};

// ---- colours (OKLCH: a lightness that looks the same in every hue) ----

type Lch = [l: number, c: number, h: number];

const linear = (x: number) => (x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4);
const encoded = (x: number) => (x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055);

function rgbOf(hex: string): [number, number, number] {
  return [1, 3, 5].map((i) => linear(parseInt(hex.slice(i, i + 2), 16) / 255)) as [number, number, number];
}

export function lchOf(hex: string): Lch {
  const [r, g, b] = rgbOf(hex);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const bb = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, Math.hypot(a, bb), (Math.atan2(bb, a) * 180) / Math.PI];
}

/** The colour as `#rrggbb`, less strong where a screen cannot show it. */
export function hexOf([l, c, h]: Lch): string {
  for (let k = c; ; k -= 0.004) {
    const a = Math.max(k, 0) * Math.cos((h * Math.PI) / 180);
    const b = Math.max(k, 0) * Math.sin((h * Math.PI) / 180);
    const L = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
    const M = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
    const S = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
    const rgb = [4.0767416621 * L - 3.3077115913 * M + 0.2309699292 * S, -1.2684380046 * L + 2.6097574011 * M - 0.3413193965 * S, -0.0041960863 * L - 0.7034186147 * M + 1.707614701 * S];
    if (k <= 0 || rgb.every((x) => x >= -0.0005 && x <= 1.0005))
      return `#${rgb
        .map((x) => Math.round(encoded(Math.min(1, Math.max(0, x))) * 255))
        .map((x) => x.toString(16).padStart(2, '0'))
        .join('')}`;
  }
}

const luminance = (hex: string) => {
  const [r, g, b] = rgbOf(hex);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
/** The contrast of two colours, 1 to 21 (WCAG). */
export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((m, n) => n - m) as [number, number];
  return (x + 0.05) / (y + 0.05);
}

/** `over` laid on `under` with this strength. */
export function mixed(over: string, under: string, alpha: number): string {
  const at = (hex: string, i: number) => parseInt(hex.slice(i, i + 2), 16);
  return `#${[1, 3, 5].map((i) => Math.round(at(over, i) * alpha + at(under, i) * (1 - alpha)).toString(16).padStart(2, '0')).join('')}`;
}

/** The colour with its lightness moved until it reads at 4.5:1 on every one of these. */
function readable([l, c, h]: Lch, on: string[], step: number): string {
  let hex = hexOf([l, c, h]);
  for (let k = l; k >= 0 && k <= 1; k += step) {
    hex = hexOf([k, c, h]);
    if (on.every((x) => contrast(hex, x) >= 4.5)) break;
  }
  return hex;
}

const rgba = (hex: string, alpha: number) => `rgb(${[1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)).join(' ')} / ${alpha})`;

/** The greys of tokens.css, light and dark: a theme keeps their lightness. */
const GREYS = {
  light: { '--bg': '#f3f5f4', '--surface-2': '#f7f9f8', '--surface-3': '#edf1ef', '--neutral-soft': '#edf1ef', '--border': '#e0e6e3', '--border-strong': '#c6d0cb', '--text': '#15201a', '--text-2': '#46534c', '--text-3': '#5f6c65' },
  dark: { '--bg': '#0d1210', '--surface': '#141a17', '--surface-2': '#19211d', '--surface-3': '#1f2924', '--border': '#25302a', '--border-strong': '#34413a', '--text': '#e6ede9', '--text-2': '#b3c0b9', '--text-3': '#93a19a' },
} as const;
/** Night's greys: black behind, the cards just above it. */
const NIGHT: Record<string, string> = { '--bg': '#000000', '--surface': '#0b0f0d', '--surface-2': '#121815', '--surface-3': '#19211d', '--border': '#202925' };

/** What a look changes of the tokens, light or dark; nothing for HomeSM's own. */
export function tokensOf(l: Look, dark: boolean): Record<string, string> {
  const theme = THEMES[l.theme ?? 'homesm'];
  const own = l.accent && l.accent !== theme.accent ? l.accent : undefined;
  const out: Record<string, string> = {};
  if (l.theme && l.theme !== 'homesm')
    for (const [k, was] of Object.entries(dark ? GREYS.dark : GREYS.light)) {
      const hex = l.theme === 'night' ? (NIGHT[k] ?? was) : was;
      out[k] = hex === '#000000' ? hex : hexOf([lchOf(hex)[0], theme.tint * (k.startsWith('--text') ? 1.3 : 1), theme.hue]);
    }
  if (own || (theme.accent !== THEMES.homesm.accent && l.theme)) {
    const [, c, h] = lchOf(own ?? theme.accent);
    // A grey chosen as the accent stays one; no accent is so strong that it glares.
    const strong = Math.min(c, 0.19);
    if (dark) {
      const surface = out['--surface'] ?? GREYS.dark['--surface'];
      const accent = readable([0.74, Math.min(strong, 0.15), h], [surface, mixed(hexOf([0.74, strong, h]), surface, 0.14)], 0.01);
      const [al] = lchOf(accent);
      Object.assign(out, {
        '--accent': accent,
        '--accent-hover': hexOf([Math.min(al + 0.05, 0.95), Math.min(strong, 0.14), h]),
        '--accent-soft': rgba(accent, 0.14),
        '--accent-soft-2': rgba(accent, 0.24),
        '--accent-text': readable([Math.max(al, 0.79), Math.min(strong, 0.12), h], [surface, mixed(accent, surface, 0.24)], 0.01),
        '--text-on-accent': readable([0.2, Math.min(strong, 0.04), h], [accent], -0.01),
        '--focus': hexOf([Math.min(al + 0.06, 0.95), Math.min(strong, 0.12), h]),
      });
    } else {
      const accent = readable([0.52, strong, h], ['#ffffff', out['--surface-3'] ?? GREYS.light['--surface-3']], -0.01);
      const [al] = lchOf(accent);
      const soft = hexOf([0.945, Math.min(strong * 0.22, 0.035), h]);
      const soft2 = hexOf([0.9, Math.min(strong * 0.35, 0.055), h]);
      Object.assign(out, {
        '--accent': accent,
        '--accent-hover': hexOf([al - 0.07, strong, h]),
        '--accent-soft': soft,
        '--accent-soft-2': soft2,
        '--accent-text': readable([al - 0.06, strong, h], [soft, soft2], -0.01),
        '--focus': accent,
      });
    }
  }
  return out;
}
