// The UI's own icons: simple stroked shapes on a 24 px grid, drawn for
// HomeSM, inline so nothing is loaded and no icon font is needed.
import type { JSX } from 'preact';

const c = (x: number, y: number, r: number) => `M${x - r} ${y}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`;
const rect = (x: number, y: number, w: number, h: number, r: number) =>
  `M${x + r} ${y}h${w - 2 * r}a${r} ${r} 0 0 1 ${r} ${r}v${h - 2 * r}a${r} ${r} 0 0 1 ${-r} ${r}h${-(w - 2 * r)}a${r} ${r} 0 0 1 ${-r} ${-r}v${-(h - 2 * r)}a${r} ${r} 0 0 1 ${r} ${-r}z`;
const dot = (x: number, y: number) => `M${x} ${y}h.01`;
/** A cloud whose flat bottom is at `y`, and a smaller one low on the right. */
const cloud = (y: number) => `M6.5 ${y}H17a3.5 3.5 0 0 0 .3-6.98 5.5 5.5 0 0 0-10.6 1.2A3 3 0 0 0 6.5 ${y}z`;
const smallCloud = 'M9 20h8.5a3 3 0 0 0 .2-6 4.5 4.5 0 0 0-8.6.7A2.7 2.7 0 0 0 9 20z';

const paths = {
  home: 'M3 10.5 12 3l9 7.5V20a1 1 0 0 1-1 1h-5v-6h-6v6H4a1 1 0 0 1-1-1z',
  bolt: 'M13 2 4 14h7l-1 8 9-12h-7z',
  chip: rect(6, 6, 12, 12, 2) + 'M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4',
  sliders: 'M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1' + c(15, 6, 2) + c(9, 12, 2) + c(17, 18, 2),
  bell: 'M6 16v-5a6 6 0 0 1 12 0v5l2 2H4zM10 21a2 2 0 0 0 4 0',
  chat: 'M4 5h16v11H9l-5 4z',
  plus: 'M12 5v14M5 12h14',
  x: 'M6 6l12 12M18 6 6 18',
  check: 'M5 12.5l4.5 4.5L19 7',
  right: 'M9 6l6 6-6 6',
  left: 'M15 6l-6 6 6 6',
  down: 'M6 9l6 6 6-6',
  up: 'M6 15l6-6 6 6',
  back: 'M19 12H5M11 6l-6 6 6 6',
  light: 'M9 18h6M10 21h4M12 3a6 6 0 0 0-4 10.5c.8.8 1 1.5 1 2.5h6c0-1 .2-1.7 1-2.5A6 6 0 0 0 12 3z',
  plug: 'M9 3v5M15 3v5M7 8h10v3a5 5 0 0 1-10 0zM12 16v5',
  switch: rect(5, 3, 14, 18, 3) + rect(9, 7, 6, 10, 1.5),
  motion: c(12, 12, 1.5) + 'M8.5 8.5a5 5 0 0 0 0 7M15.5 8.5a5 5 0 0 1 0 7M5.6 5.6a9 9 0 0 0 0 12.8M18.4 5.6a9 9 0 0 1 0 12.8',
  door: 'M6 21V4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v17M4 21h16' + dot(14.5, 12),
  droplet: 'M12 3s6 6.5 6 11a6 6 0 0 1-12 0c0-4.5 6-11 6-11z',
  leak: 'M12 3s5 5.5 5 9.5a5 5 0 0 1-10 0C7 8.5 12 3 12 3zM3 21c1.5 0 1.5-1 3-1s1.5 1 3 1 1.5-1 3-1 1.5 1 3 1 1.5-1 3-1 1.5 1 3 1',
  thermo: 'M10 13.5V5a2 2 0 0 1 4 0v8.5a4 4 0 1 1-4 0zM12 10v6',
  sun: c(12, 12, 4) + 'M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4',
  moon: 'M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z',
  battery: rect(2, 7, 17, 10, 2) + 'M22 11v2M6 10v4',
  button: c(12, 12, 8) + c(12, 12, 3),
  power: 'M12 3v8M7 6a7 7 0 1 0 10 0',
  meter: 'M4 17a8 8 0 1 1 16 0M12 17l4-5M4 21h16',
  signal: 'M5 20v-3M10 20v-7M15 20v-10M20 20V5',
  more: c(5, 12, 1) + c(12, 12, 1) + c(19, 12, 1),
  search: c(11, 11, 7) + 'M20 20l-3.5-3.5',
  trash: 'M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3',
  pencil: 'M4 20h4L19 9l-4-4L4 16zM13.5 6.5l4 4',
  play: 'M7 4l13 8-13 8z',
  stop: rect(6, 6, 12, 12, 2),
  clock: c(12, 12, 9) + 'M12 7v5l3 2',
  warn: 'M12 3 2 20h20zM12 10v4' + dot(12, 17),
  info: c(12, 12, 9) + 'M12 11v5' + dot(12, 8),
  phone: rect(7, 2, 10, 20, 2) + 'M11 18h2',
  user: c(12, 8, 4) + 'M4 21a8 8 0 0 1 16 0',
  users: c(9, 8, 3.5) + 'M2 20a7 7 0 0 1 14 0M16 4.5a3.5 3.5 0 0 1 0 7M18 13.5a6 6 0 0 1 4 5.5',
  key: c(8, 15, 4) + 'M11 12l9-9M16.5 6.5l3 3',
  layers: 'M12 3 2 8l10 5 10-5zM2 13l10 5 10-5',
  room: 'M3 21h18M5 21V5l9-2v18M14 5h5v16' + dot(11, 12),
  sparkles: 'M12 3l1.8 4.7 4.7 1.8-4.7 1.8L12 16l-1.8-4.7-4.7-1.8 4.7-1.8zM19 15l.8 2.2 2.2.8-2.2.8L19 21l-.8-2.2-2.2-.8 2.2-.8z',
  palette:
    'M12 3a9 9 0 1 0 0 18c1 0 1.5-.7 1.5-1.5 0-.5-.2-.8-.5-1.2-.3-.3-.5-.7-.5-1.1 0-.9.7-1.5 1.5-1.5H16a5 5 0 0 0 5-5c0-4.1-4-7.7-9-7.7z' +
    dot(7.5, 11) +
    dot(10, 7) +
    dot(15, 7.5),
  picture: rect(3, 4, 18, 16, 2) + 'M3 17l5-5 4 4 3-3 6 6' + c(15.5, 9, 1.7),
  external: 'M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5',
  eye: 'M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z' + c(12, 12, 3),
  eyeoff:
    'M3 3l18 18M10.6 6.1A9.7 9.7 0 0 1 12 6c5 0 9 6 9 6a17 17 0 0 1-3 3.5M6.6 6.6C4.3 8.2 3 12 3 12s4 6 9 6c1.6 0 3-.4 4.3-1.1M9.9 9.9a3 3 0 0 0 4.2 4.2',
  refresh: 'M20 11a8 8 0 0 0-14.9-3M4 4v4h4M4 13a8 8 0 0 0 14.9 3M20 20v-4h-4',
  copy: rect(8, 8, 12, 12, 2) + 'M16 8V5a1 1 0 0 0-1-1H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h3',
  grid: rect(3, 3, 7, 7, 1.5) + rect(14, 3, 7, 7, 1.5) + rect(3, 14, 7, 7, 1.5) + rect(14, 14, 7, 7, 1.5),
  list: 'M9 6h11M9 12h11M9 18h11' + dot(4, 6) + dot(4, 12) + dot(4, 18),
  checklist: 'M3 6l1.5 1.5L7 5M3 12l1.5 1.5L7 11M3 18l1.5 1.5L7 17M11 6h10M11 12h10M11 18h10',
  cart: 'M3 4h2.5l2.2 10.5a1 1 0 0 0 1 .8h8.6a1 1 0 0 0 1-.8L20 8H6.3' + c(9.5, 19.5, 1.5) + c(17, 19.5, 1.5),
  book: 'M4 5a2 2 0 0 1 2-2h13v16H6a2 2 0 0 0-2 2zM4 19V5M8 7h7',
  archive: 'M3 4h18v4H3zM5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8M10 12h4',
  shield: 'M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z',
  logout: 'M15 4h3a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-3M10 17l5-5-5-5M15 12H3',
  text: 'M4 7V5h16v2M12 5v14M9 19h6',
  cards: rect(3, 4, 18, 6, 2) + rect(3, 14, 18, 6, 2),
  arrowup: 'M12 19V5M6 11l6-6 6 6',
  arrowdown: 'M12 5v14M6 13l6 6 6-6',
  pin: 'M12 21s-7-6.2-7-11a7 7 0 0 1 14 0c0 4.8-7 11-7 11z' + c(12, 10, 2.5),
  // Where people and things are (people/MapPage): a car, work, school, someone dear, the map.
  car: 'M3 16v-3l2-5a2 2 0 0 1 1.9-1.4h10.2A2 2 0 0 1 19 8l2 5v3a1 1 0 0 1-1 1h-1M5 17H4a1 1 0 0 1-1-1M3 13h18M9 17h6' + c(7, 17, 2) + c(17, 17, 2),
  work: rect(3, 7, 18, 13, 2) + 'M8 7V5a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2M3 13h18',
  school: 'M2 9l10-5 10 5-10 5zM6 11v5c0 1.6 2.7 3 6 3s6-1.4 6-3v-5M22 9v6',
  heart: 'M12 20s-8-4.9-8-10.5A4.5 4.5 0 0 1 12 7a4.5 4.5 0 0 1 8 2.5C20 15.1 12 20 12 20z',
  map: 'M9 4 3 6v14l6-2 6 2 6-2V4l-6 2zM9 4v14M15 6v14',
  globe: c(12, 12, 9) + 'M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18',
  wifi: 'M2 8.5a15 15 0 0 1 20 0M5 12a10 10 0 0 1 14 0M8.5 15.5a5 5 0 0 1 7 0' + dot(12, 19),
  broadcast: c(12, 12, 1.5) + 'M8.5 8.5a5 5 0 0 0 0 7M15.5 8.5a5 5 0 0 1 0 7M5.6 5.6a9 9 0 0 0 0 12.8M18.4 5.6a9 9 0 0 1 0 12.8',
  ethernet: 'M4 5h16v11h-4v3H8v-3H4zM8 9v3M10.5 9v3M13.5 9v3M16 9v3',
  // Connection tools (Settings › Connection): a tunnel's mouth, a road into it; a signpost, a name that points the way.
  tunnel: 'M3 20v-8a9 9 0 0 1 18 0v8M2 20h20M8 20v-7a4 4 0 0 1 8 0v7M12 15v1M12 18.5v.5',
  signpost: 'M12 3v18M8 21h8M5 6h12l3 2.5-3 2.5H5z',
  history: 'M3 12a9 9 0 1 0 3-6.7M3 4v5h5M12 7v5l3 2',
  undo: 'M9 14 4 9l5-5M4 9h10.5a5.5 5.5 0 0 1 0 11H11',
  redo: 'M15 14l5-5-5-5M20 9H9.5a5.5 5.5 0 0 0 0 11H13',
  chart: 'M4 4v16h16M7 15l4-4 3 3 5-6',
  why: c(12, 12, 9) + 'M9.5 9a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.6v.6' + dot(12, 17),
  dot: c(12, 12, 4),
  monitor: rect(3, 4, 18, 12, 2) + 'M8 20h8M12 16v4',
  link: 'M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1',
  wand: 'M4 20 15 9M14 4v2M19 9h2M17.5 5.5 19 4M17 13l1.5 1.5M10 5.5 11.5 7',
  filter: 'M3 5h18l-7 8v6l-4 2v-8z',
  pause: 'M8 5v14M16 5v14',
  minus: 'M5 12h14',
  next: 'M6 5l9 7-9 7zM18 5v14',
  prev: 'M18 5l-9 7 9 7zM6 5v14',
  lock: rect(5, 11, 14, 10, 2) + 'M8 11V7a4 4 0 0 1 8 0v4',
  unlock: rect(5, 11, 14, 10, 2) + 'M8 11V7a4 4 0 0 1 7.5-2',
  blind: 'M4 4h16M5 4v12h14V4M5 8h14M5 12h14M12 16v4',
  fan: c(12, 12, 2) + 'M12 10c0-4 1-7 4-7s2 4-2 7M14 12c4 0 7 1 7 4s-4 2-7-2M12 14c0 4-1 7-4 7s-2-4 2-7M10 12c-4 0-7-1-7-4s4-2 7 2',
  speaker: rect(6, 3, 12, 18, 2) + c(12, 14, 3) + dot(12, 7),
  vacuum: c(12, 12, 9) + c(12, 12, 3) + 'M12 3v3',
  siren: 'M7 18v-6a5 5 0 0 1 10 0v6M5 21h14M12 3v2M4.2 6.2l1.4 1.4M19.8 6.2l-1.4 1.4',
  valve: 'M3 12h4M17 12h4M7 8v8l5-4zM17 8v8l-5-4zM12 12V5M9 5h6',
  smoke: 'M4 16a4 4 0 0 1 3-6 5 5 0 0 1 9.5-1A4 4 0 0 1 20 16zM8 20h8',
  wind: 'M3 8h11a3 3 0 1 0-3-3M3 12h15a3 3 0 1 1-3 3M3 16h7',
  hash: 'M9 4 7 20M17 4l-2 16M4 9h16M3 15h16',
  star: 'M12 3l2.8 5.7 6.2.9-4.5 4.4 1 6.2L12 17.3l-5.5 2.9 1-6.2L3 9.6l6.2-.9z',
  volume: 'M4 9h4l5-4v14l-5-4H4zM17 8a5 5 0 0 1 0 8',
  mute: 'M4 9h4l5-4v14l-5-4H4zM17 9l4 6M21 9l-4 6',
  move: 'M12 3v18M3 12h18M12 3l-3 3M12 3l3 3M12 21l-3-3M12 21l3-3M3 12l3-3M3 12l3 3M21 12l-3-3M21 12l-3 3',
  grip: c(9, 6, 1) + c(15, 6, 1) + c(9, 12, 1) + c(15, 12, 1) + c(9, 18, 1) + c(15, 18, 1),
  plan: 'M4 4h16v16H4zM12 4v5M12 13v7M12 13h8M4 12h4',
  hatch: 'M4 4h16v16H4zM4 12l8-8M4 20L20 4M12 20l8-8',
  sofa: 'M5 11V8a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v3M3 11a2 2 0 0 1 4 0v2h10v-2a2 2 0 0 1 4 0v6H3zM5 17v2M19 17v2',
  page: rect(5, 3, 14, 18, 2) + 'M9 8h6M9 12h6M9 16h3',
  calendar: rect(3, 5, 18, 16, 2) + 'M3 10h18M8 3v4M16 3v4' + dot(8, 14) + dot(12, 14) + dot(16, 14),
  price: 'M20.6 13.4l-7.2 7.2a2 2 0 0 1-2.8 0L3 13V3h10l7.6 7.6a2 2 0 0 1 0 2.8z' + dot(7.5, 7.5),
  // The weather.
  cloud: cloud(18),
  cloudsun: c(8, 8, 3) + 'M8 2.5v1M2.5 8h1M4.1 4.1l.7.7M11.9 4.1l-.7.7' + smallCloud,
  cloudmoon: 'M10.5 7.5A4.4 4.4 0 1 1 4.7 1.7a3.6 3.6 0 0 0 5.8 5.8z' + smallCloud,
  fog: 'M4 8h16M3 12h18M5 16h14M8 20h8',
  rain: cloud(14) + 'M8 17l-1 3M12 17l-1 3M16 17l-1 3',
  sleet: cloud(14) + 'M8 17l-1 3M16 17l-1 3' + dot(12, 18) + dot(11.5, 21),
  snow: cloud(14) + dot(8, 17.5) + dot(12, 18.5) + dot(16, 17.5) + dot(10, 21) + dot(14, 21),
  storm: cloud(14) + 'M12.5 15.5l-2 3h3l-2 3',
};

export type IconName = keyof typeof paths;

/** Whether a name is an icon of the set (a device's own icon may name one this UI does not have). */
export const isIconName = (x: unknown): x is IconName => typeof x === 'string' && Object.hasOwn(paths, x);

interface IconProps {
  name: IconName;
  size?: number;
  class?: string;
  label?: string;
}

/** An icon. Decorative unless it has a label. */
export function Icon({ name, size = 20, class: cls, label }: IconProps): JSX.Element {
  return (
    <svg
      class={cls}
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden={label ? undefined : 'true'}
      role={label ? 'img' : undefined}
      aria-label={label}
      focusable="false"
    >
      <path d={paths[name]} />
    </svg>
  );
}
