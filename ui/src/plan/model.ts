// A floor's plan, drawn in the browser: its rooms as shapes on a grid, its
// walls as lines with doors and windows in them, and its devices placed on
// it. Lengths are centimetres. The hub keeps one per floor, as it was sent
// (`GET` and `PUT /places/{id}/plan`, docs/contracts/api.md, "A floor's
// plan"); drawing it and using it are the browser's.

/** A point, in centimetres. */
export type Pt = [number, number];

/** A room's shape: the room (a place), its corners in order, and how much each corner is rounded. */
export interface PlanRoom {
  place: string;
  points: Pt[];
  round?: number[];
}

/** A wall: its corners in order, how much each is rounded, and how thick it is. */
export interface PlanWall {
  id: string;
  points: Pt[];
  thick: number;
  round?: number[];
}

export type DoorStyle = 'swing' | 'sliding' | 'roller' | 'passage';

/** A door or a window in a wall: on which of its segments, how far along it (0 to 1), how wide. */
export interface PlanOpening {
  id: string;
  kind: 'door' | 'window';
  wall: string;
  seg: number;
  at: number;
  width: number;
  /** A door: which side it swings to and from which end; a window: which side its covering is on. */
  flip?: 0 | 1 | 2 | 3;
  /** A door's way of opening; left out, on hinges. */
  style?: DoorStyle;
  /** What covers a window: a roller shutter outside, or curtains inside. */
  cover?: 'shutter' | 'curtain';
  /** The device whose state it shows: a contact sensor, or a blind, shutter or curtain motor; and its part. */
  device?: string;
  part?: string;
  /** What moves it: a roller door's motor, a window's shutter or curtain motor; and its part. */
  motor?: string;
  motor_part?: string;
  /** A door's lock, and its part. */
  lock?: string;
  lock_part?: string;
}

export type PieceKind = 'kitchen' | 'sink' | 'toilet' | 'bathtub' | 'shower' | 'bed' | 'wardrobe' | 'nightstand' | 'table' | 'chair' | 'sofa' | 'tv' | 'laptop' | 'heater' | 'plant' | 'lamp' | 'car' | 'printer' | 'hub' | 'mailbox' | 'bicycle' | 'motorbike' | 'skylight';

/** The furniture offered, each with its usual width and depth in centimetres. */
export const PIECES: { kind: PieceKind; w: number; h: number }[] = [
  { kind: 'bed', w: 160, h: 200 },
  { kind: 'nightstand', w: 45, h: 40 },
  { kind: 'wardrobe', w: 120, h: 60 },
  { kind: 'sofa', w: 210, h: 90 },
  { kind: 'table', w: 140, h: 80 },
  { kind: 'chair', w: 45, h: 48 },
  { kind: 'tv', w: 140, h: 22 },
  { kind: 'laptop', w: 34, h: 24 },
  { kind: 'printer', w: 45, h: 40 },
  { kind: 'hub', w: 40, h: 24 },
  { kind: 'mailbox', w: 36, h: 26 },
  { kind: 'skylight', w: 80, h: 100 },
  { kind: 'bicycle', w: 175, h: 60 },
  { kind: 'motorbike', w: 210, h: 80 },
  { kind: 'kitchen', w: 240, h: 60 },
  { kind: 'sink', w: 60, h: 45 },
  { kind: 'toilet', w: 40, h: 65 },
  { kind: 'bathtub', w: 170, h: 75 },
  { kind: 'shower', w: 90, h: 90 },
  { kind: 'heater', w: 100, h: 12 },
  { kind: 'plant', w: 45, h: 45 },
  { kind: 'lamp', w: 40, h: 40 },
  { kind: 'car', w: 450, h: 185 },
];

/** A piece of furniture: its middle, width and depth, turned clockwise by `rot` degrees. */
export interface PlanPiece {
  id: string;
  kind: PieceKind;
  x: number;
  y: number;
  w: number;
  h: number;
  rot: number;
  /** A skylight: its contact sensor or blind motor, and its part. */
  device?: string;
  part?: string;
}

/** A text on the plan: its middle, its height in centimetres, turned by `rot` degrees. */
export interface PlanLabel {
  id: string;
  text: string;
  x: number;
  y: number;
  size?: number;
  rot: number;
}

/** A hatched area nobody walks on: a stairwell, a shaft. */
export interface PlanVoid {
  id: string;
  points: Pt[];
  round?: number[];
}

/** A device where it is on the plan. */
export interface PlanItem {
  device: string;
  x: number;
  y: number;
  /** A light: how far its colour lights the floor around it while on, in centimetres. */
  glow?: number;
  /** A sensor that follows people: which way it looks, in degrees clockwise from up. */
  facing?: number;
}

/** What is chosen on the plan while editing. */
export type Sel = { kind: 'room' | 'wall' | 'opening' | 'item' | 'piece' | 'label' | 'void'; id: string } | null;

/** What a drawing of the plan shows: its top left corner and width, in centimetres. */
export interface View {
  x: number;
  y: number;
  w: number;
}

/** A rectangle on the plan, in centimetres. */
export interface Box extends View {
  h: number;
}

/** How far a light's glow reaches: small (the halo), around it, wide, the whole room. */
export const GLOWS = [0, 150, 300, 2000] as const;

export interface Plan {
  v: 1;
  rooms: PlanRoom[];
  walls: PlanWall[];
  openings: PlanOpening[];
  items: PlanItem[];
  furniture: PlanPiece[];
  labels: PlanLabel[];
  voids: PlanVoid[];
  /** Which way is north, in degrees clockwise from the plan's up. */
  north?: number;
}

/** The grid's steps, finest first: the finest at least GRID_PX pixels apart is drawn, and points snap to it. */
export const GRID_STEPS = [10, 25, 50, 100, 250, 500];
export const GRID_PX = 6;
/** Snapping where the zoom does not say otherwise. */
export const SNAP = 10;

/** The grid at a zoom of `s` centimetres a pixel: its step, and the stronger lines every metre (or more, far out). */
export function gridAt(s: number): { minor: number; major: number } {
  const minor = GRID_STEPS.find((g) => g / s >= GRID_PX) ?? 1000;
  return { minor, major: minor <= 50 ? 100 : minor <= 100 ? 500 : minor * 5 };
}
/** An inner wall and an outer one. */
export const THIN = 10;
export const THICK = 25;
export const DOOR = 90;
export const WINDOW = 120;

export const emptyPlan = (): Plan => ({ v: 1, rooms: [], walls: [], openings: [], items: [], furniture: [], labels: [], voids: [] });

export const isEmpty = (p: Plan) => !p.rooms.length && !p.walls.length && !p.items.length && !p.furniture.length && !p.labels.length && !p.voids.length;

/** A plan as the hub sent it, with every list there. */
export const asPlan = (p: Partial<Plan> | null | undefined): Plan => ({ ...emptyPlan(), ...(p ?? {}), v: 1 });

export const newId = (prefix: string) => `${prefix}_${Math.random().toString(36).slice(2, 9)}`;

export const snap = (v: number, step = SNAP) => Math.round(v / step) * step;
export const snapPt = (p: Pt, step = SNAP): Pt => [snap(p[0], step), snap(p[1], step)];

export const dist = (a: Pt, b: Pt) => Math.hypot(a[0] - b[0], a[1] - b[1]);

/** "3.5 m", "12 m", "80 cm", in the viewer's way of writing numbers. */
export function lengthText(cm: number, lang: string): string {
  if (cm < 100) return `${Math.round(cm)} cm`;
  return `${(cm / 100).toLocaleString(lang, { maximumFractionDigits: 2 })} m`;
}

/** Where a polygon's label goes: its centre of area (the middle of its corners for a shape with no area). */
export function centroid(pts: Pt[]): Pt {
  let a = 0;
  let x = 0;
  let y = 0;
  for (let i = 0; i < pts.length; i++) {
    const [x0, y0] = pts[i]!;
    const [x1, y1] = pts[(i + 1) % pts.length]!;
    const f = x0 * y1 - x1 * y0;
    a += f;
    x += (x0 + x1) * f;
    y += (y0 + y1) * f;
  }
  if (Math.abs(a) < 1e-6) {
    const n = pts.length || 1;
    return [pts.reduce((s, p) => s + p[0], 0) / n, pts.reduce((s, p) => s + p[1], 0) / n];
  }
  return [x / (3 * a), y / (3 * a)];
}

/** A polygon's area in square metres. */
export function areaM2(pts: Pt[]): number {
  let a = 0;
  for (let i = 0; i < pts.length; i++) {
    const [x0, y0] = pts[i]!;
    const [x1, y1] = pts[(i + 1) % pts.length]!;
    a += x0 * y1 - x1 * y0;
  }
  return Math.abs(a) / 2 / 10000;
}

export function inside(p: Pt, pts: Pt[]): boolean {
  let hit = false;
  for (let i = 0, j = pts.length - 1; i < pts.length; j = i++) {
    const [xi, yi] = pts[i]!;
    const [xj, yj] = pts[j]!;
    if (yi > p[1] !== yj > p[1] && p[0] < ((xj - xi) * (p[1] - yi)) / (yj - yi) + xi) hit = !hit;
  }
  return hit;
}

/** The point of segment a–b nearest to p, how far along it (0 to 1), and how far from p. */
export function onSegment(p: Pt, a: Pt, b: Pt): { at: number; point: Pt; d: number } {
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const len2 = dx * dx + dy * dy;
  const at = len2 ? Math.max(0, Math.min(1, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2)) : 0;
  const point: Pt = [a[0] + at * dx, a[1] + at * dy];
  return { at, point, d: dist(p, point) };
}

/** The wall segment nearest to p, within `max` centimetres. */
export function nearestWall(walls: PlanWall[], p: Pt, max: number): { wall: PlanWall; seg: number; at: number; point: Pt; d: number } | null {
  let best: { wall: PlanWall; seg: number; at: number; point: Pt; d: number } | null = null;
  for (const w of walls) {
    for (let i = 0; i < w.points.length - 1; i++) {
      const s = onSegment(p, w.points[i]!, w.points[i + 1]!);
      if (s.d <= max && (!best || s.d < best.d)) best = { wall: w, seg: i, ...s };
    }
  }
  return best;
}

/** Where an opening is: its middle, the direction of its wall (radians), and its wall's thickness. */
export function openingSpot(plan: Plan, o: PlanOpening): { mid: Pt; angle: number; thick: number; len: number } | null {
  const w = plan.walls.find((x) => x.id === o.wall);
  const a = w?.points[o.seg];
  const b = w?.points[o.seg + 1];
  if (!w || !a || !b) return null;
  return { mid: [a[0] + (b[0] - a[0]) * o.at, a[1] + (b[1] - a[1]) * o.at], angle: Math.atan2(b[1] - a[1], b[0] - a[0]), thick: w.thick, len: dist(a, b) };
}

/** The corner nearest to p among the walls' and rooms' corners, within `max`: what a new corner snaps to. */
export function nearestCorner(plan: Plan, p: Pt, max: number): Pt | null {
  let best: Pt | null = null;
  let bd = max;
  for (const pts of [...plan.walls.map((w) => w.points), ...plan.rooms.map((r) => r.points)]) {
    for (const q of pts) {
      const d = dist(p, q);
      if (d <= bd) {
        bd = d;
        best = q;
      }
    }
  }
  return best;
}

/** What the plan covers, with a margin: what "Fit" shows. */
export function bounds(plan: Plan, m = 150): Box {
  const pts: Pt[] = [
    ...plan.rooms.flatMap((r) => r.points),
    ...plan.walls.flatMap((w) => w.points),
    ...plan.items.map((i): Pt => [i.x, i.y]),
    ...plan.labels.map((l): Pt => [l.x, l.y]),
    ...plan.voids.flatMap((v) => v.points),
    ...plan.furniture.flatMap((f): Pt[] => [
      [f.x - Math.max(f.w, f.h) / 2, f.y - Math.max(f.w, f.h) / 2],
      [f.x + Math.max(f.w, f.h) / 2, f.y + Math.max(f.w, f.h) / 2],
    ]),
  ];
  if (!pts.length) return { x: -100, y: -100, w: 1200, h: 800 };
  const xs = pts.map((p) => p[0]);
  const ys = pts.map((p) => p[1]);
  const x = Math.min(...xs) - m;
  const y = Math.min(...ys) - m;
  return { x, y, w: Math.max(...xs) - x + m, h: Math.max(...ys) - y + m };
}

/** The view that shows a whole box on a drawing of that size, in its middle. */
export function fitted(b: Box, px: readonly [number, number]): View {
  const aspect = px[1] / px[0];
  if (b.h / b.w > aspect) {
    const w = b.h / aspect;
    return { x: b.x - (w - b.w) / 2, y: b.y, w };
  }
  return { x: b.x, y: b.y - (b.w * aspect - b.h) / 2, w: b.w };
}

/** The nearest of some points within `max` of one; undefined when none is that near. */
export function nearest<T extends { x: number; y: number }>(list: readonly T[], p: Pt, max: number): T | undefined {
  let best: T | undefined;
  for (const q of list) {
    const d = dist([q.x, q.y], p);
    if (d <= max && (!best || d < dist([best.x, best.y], p))) best = q;
  }
  return best;
}

/** A room's shape as a rectangle from two corners. */
export const rect = (a: Pt, b: Pt): Pt[] => [
  [Math.min(a[0], b[0]), Math.min(a[1], b[1])],
  [Math.max(a[0], b[0]), Math.min(a[1], b[1])],
  [Math.max(a[0], b[0]), Math.max(a[1], b[1])],
  [Math.min(a[0], b[0]), Math.max(a[1], b[1])],
];

/** Moves every point of a list. */
export const shift = (pts: Pt[], dx: number, dy: number): Pt[] => pts.map(([x, y]) => [x + dx, y + dy]);

/** A corner added in the middle of the edge nearest to p. */
export function withCorner(pts: Pt[], p: Pt, step = SNAP): Pt[] {
  let best = 0;
  let bd = Infinity;
  for (let i = 0; i < pts.length; i++) {
    const s = onSegment(p, pts[i]!, pts[(i + 1) % pts.length]!);
    if (s.d < bd) {
      bd = s.d;
      best = i;
    }
  }
  const a = pts[best]!;
  const b = pts[(best + 1) % pts.length]!;
  const mid = snapPt([(a[0] + b[0]) / 2, (a[1] + b[1]) / 2], step);
  return [...pts.slice(0, best + 1), mid, ...pts.slice(best + 1)];
}

/** An SVG path through corners, each rounded by its radius (cut down to half its edges);
 * closed for a room, open for a wall, whose two ends are never rounded. */
export function shapePath(pts: Pt[], round: number[] | undefined, closed: boolean): string {
  const n = pts.length;
  if (n < 2) return '';
  const corner = (i: number): { a: Pt; p: Pt; b: Pt } => {
    const p = pts[i]!;
    const r = round?.[i] ?? 0;
    if (r <= 0 || (!closed && (i === 0 || i === n - 1))) return { a: p, p, b: p };
    const prev = pts[(i - 1 + n) % n]!;
    const next = pts[(i + 1) % n]!;
    const lp = dist(prev, p);
    const ln = dist(p, next);
    const rr = Math.min(r, lp / 2, ln / 2);
    if (!lp || !ln) return { a: p, p, b: p };
    return { a: [p[0] + ((prev[0] - p[0]) * rr) / lp, p[1] + ((prev[1] - p[1]) * rr) / lp], p, b: [p[0] + ((next[0] - p[0]) * rr) / ln, p[1] + ((next[1] - p[1]) * rr) / ln] };
  };
  const f = (q: Pt) => `${q[0]} ${q[1]}`;
  const cs = pts.map((_, i) => corner(i));
  if (closed) {
    let d = `M${f(cs[0]!.b)}`;
    for (let i = 1; i < n; i++) d += `L${f(cs[i]!.a)}Q${f(cs[i]!.p)} ${f(cs[i]!.b)}`;
    return `${d}L${f(cs[0]!.a)}Q${f(cs[0]!.p)} ${f(cs[0]!.b)}Z`;
  }
  let d = `M${f(pts[0]!)}`;
  for (let i = 1; i < n - 1; i++) d += `L${f(cs[i]!.a)}Q${f(cs[i]!.p)} ${f(cs[i]!.b)}`;
  return `${d}L${f(pts[n - 1]!)}`;
}

/** A shape's roundings with one changed, as long as its corners. */
export function withRound(pts: Pt[], round: number[] | undefined, i: number, r: number): number[] {
  const out = pts.map((_, k) => round?.[k] ?? 0);
  out[i] = Math.max(0, Math.min(1000, r));
  return out;
}

/** Corners added or removed change which rounding is whose: a new corner is not rounded. */
export function roundAfterCorner(pts: Pt[], before: Pt[], round: number[] | undefined): number[] | undefined {
  if (!round) return undefined;
  const at = new Map(before.map((p, i) => [p.join(','), round[i] ?? 0]));
  const out = pts.map((p) => at.get(p.join(',')) ?? 0);
  return out.some((r) => r > 0) ? out : undefined;
}
