// The flow picture, "where the energy went" (docs/development/ui.md,
// "Energy"), drawn from the data it is given, never fetched: a house in the
// middle whose outline is a ring split by where the house's energy came
// from. The top row always holds the grid (left), the sun (centre) and the
// battery (right), those the data has: the three that both give and take, one
// node each, the lines between them along that row and every line into the
// house onto its roof; the battery's losses hang off the battery. Under the
// house stand the car first (its charging is part of the house's use), its
// largest rooms or devices and "Everything else": what the house used beyond
// them, worked out here, so that what leaves the house always adds up to what
// it used. Gas, water and heat are
// tiles beside the picture, never joined to its lines. Each line carries its
// number and an arrowhead, in one of three weights so a small flow stays
// visible, and moves only when the data says so and the person has not asked
// for less motion. No label touches another or a node, nor leaves the
// picture: a name and its values wrap at spaces to the room under their node,
// never cut, a word longer than any room it can have broken with a hyphen
// (under the house, every other one stands a level lower where one row is too
// narrow for their words), and a line's number stands at its middle unless
// it would touch another, when the smaller flow's moves along its own line,
// the picture growing taller where a line has no free place. Everything is placed by SVG
// attributes (the content security policy allows them, no <style> block); a
// screen reader reads the picture's label and a hidden list of every value.
// Given a height, the picture is laid out at the width that, scaled to the
// width it has, makes it about that tall (a wall panel's, a card's).
import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import { Icon, type IconName } from '../kit/icons';
import { cx } from '../kit/kit';
import { textWidth, wrapText } from '../kit/textWidth';
import { displayUnit, list, percent, quantity, textLocale } from '../text/format';
import { t } from '../text/t';
import './colors.css';
import './flow.css';

export interface FlowData {
  /** Power now, or energy over a period. */
  unit: 'W' | 'Wh';
  /** Lines move (now, today); still otherwise. */
  moving: boolean;
  grid?: {
    drawn: number;
    returned: number;
    /** The grid's low-carbon share, 0 to 1: the green arc on its node. */
    lowCarbon?: number;
    /**
     * Which share it is, its device's name (none where the person does not see it) and, over a period, the hours with energy
     * drawn and no share: said with the share in one line under the node, "62% fossil-free · Electricity Maps".
     */
    lowCarbonOf?: { kind: 'fossil_free' | 'renewable'; source?: string; missing?: number };
    stale?: boolean;
  };
  sun?: { produced: number; stale?: boolean };
  battery?: { charged: number; discharged: number; /** % */ level?: number; losses?: number; stale?: boolean };
  /**
   * The car, under the house: its charging is part of the house's use (in
   * `home.used` and `home.from`), drawn as a line from the house; what it gave
   * back (`returned`) is one line from the car up into the house.
   */
  car?: { charged: number; returned?: number; stale?: boolean };
  /** What the house used, the car's charging included (null where it is not known), and where it came from. */
  home: { used: number | null; from: { grid: number; sun: number; battery: number } };
  /**
   * At most 3, none inside another or holding the car's charging, so that each is a share of its own of what the house used; what the
   * house used beyond the car and them is the picture's "Everything else". `stale` for an item whose value is the last known.
   */
  items: { id: string; name: string; value: number; kind: 'room' | 'device'; estimated?: boolean; stale?: boolean }[];
  /** Between the grid, the sun and the battery, and from each into the house; never to the car, whose charging is the house's. */
  flows: { from: 'grid' | 'sun' | 'battery'; to: 'home' | 'battery' | 'grid'; value: number }[];
  /** In litres, read in m³, or (`watt_hour`) its energy in Wh where it has one; `note`, what that figure leaves out, said under it. */
  gas?: { value: number; unit: 'litre' | 'watt_hour'; note?: string };
  /** Litres. */
  water?: { value: number };
  /** Wh. */
  heat?: { value: number };
}

type Kind = 'grid' | 'sun' | 'battery' | 'car' | 'home' | 'rest' | 'losses' | 'room' | 'device';
/** A node's or a line's colour: its kind's, or `estimated` for an item whose value is estimated. */
type Tone = Kind | 'estimated';
type P = [number, number];
/** A cubic Bézier: from, two controls, to. */
type Seg = [P, P, P, P];
/** A box: left, top, right, bottom. */
export type Box = [number, number, number, number];

export interface FlowNode {
  id: string;
  kind: Kind;
  tone: Tone;
  x: number;
  y: number;
  r: number;
  /** Its whole name and values, as a screen reader reads them. */
  name: string;
  values: string[];
  /** Its label as drawn under it: the name's lines, then the values', wrapped to its room, never cut. */
  nameLines: string[];
  valueLines: string[];
  /** Where its label stands. */
  box: Box;
  stale: boolean;
  /** The top row (the grid, the sun, the battery), under the house (the car, the items, everything else), or beside the battery (its losses). */
  row: 'top' | 'under' | 'side';
}

export interface FlowLine {
  from: string;
  to: string;
  value: number;
  text: string;
  tone: Tone;
  /** It begins or ends at a node whose value is the last known. */
  stale: boolean;
  weight: 1 | 2 | 3;
  d: string;
  arrow: string;
  /** Where its number stands: the middle of its line, or moved along it so that it touches no other label and no node. */
  at: P;
  box: Box;
}

export interface FlowTile {
  id: 'gas' | 'water' | 'heat';
  name: string;
  value: string;
  /** What the value leaves out, under it: "of 4.2 m³, 3 hours without energy". */
  note?: string;
}

export interface FlowLayout {
  width: number;
  height: number;
  /** One column: the tiles under the picture. */
  narrow: boolean;
  house: { x: number; y: number; name: string; value: string; box: Box };
  /** The house's outline split by source: where each part starts along it and how long it is. */
  ring: { kind: 'sun' | 'battery' | 'grid'; start: number; len: number }[];
  perimeter: number;
  nodes: FlowNode[];
  lines: FlowLine[];
  tiles: FlowTile[];
  /** The grid's low-carbon share, 0 to 1, drawn on its node. */
  lowCarbon?: number;
}

/** Below this width the picture is one column, the tiles under it. */
export const NARROW = 560;
/** The tiles' column beside the picture, and the gap before it. */
const TILES = 148;
const GAP = 16;
const R = 22;
const LOSS_R = 11;
/** The battery's losses: their middle from the battery's, across and up. */
const LOSS_DX = R + 12 + LOSS_R;
const LOSS_UP = 10;
/** What the losses keep free on their right: half their name's or their number's width, the same whatever the number, so the row stays put. */
const LOSS_ROOM = 36;
/** The house: half its width, its apex and eaves above its middle, its base below. */
const HW = 54;
const ROOF = 54;
const EAVE = 8;
const BASE = 46;
/** A line of a node's label, and the sizes of its name and its values. */
const LINE_H = 14;
const NAME_PX = 12;
const VALUE_PX = 11;
/** The room kept between two labels side by side. */
const LABEL_GAP = 8;
/** A line's number: the height of its pill and the room around its words. */
const PILL_H = 18;
const PILL_PAD = 12;
/** How far apart the arcs over the top row stand. */
const LANE = 24;
/** From the top row's lowest label to the house's apex, and from its floor to the tops of what stands under it. */
const TO_ROOF = 48;
const TO_UNDER = 76;
/** Under the house, from the labels of those standing higher to the tops of those standing lower. */
const LEVEL_GAP = 12;
/** What the picture keeps free at its left and right edges. */
const EDGE = 2;
/** Where a line's number finds no free place, how much the gap it crosses grows at a time, and how many times at most. */
const MORE = 16;
const TRIES = 12;
/** The outline from the apex round to it again: two roof slopes, two walls, the floor. */
const HOUSE: P[] = [
  [0, -ROOF],
  [HW, -EAVE],
  [HW, BASE],
  [-HW, BASE],
  [-HW, -EAVE],
];
const PERIMETER = HOUSE.reduce((s, p, i) => {
  const q = HOUSE[(i + 1) % HOUSE.length]!;
  return s + Math.hypot(q[0] - p[0], q[1] - p[1]);
}, 0);
/** Where along its line a number is tried: its middle first, then ever farther from it. */
const ALONG = [0.5, ...Array.from({ length: 9 }, (_, i) => [0.5 - (i + 1) * 0.05, 0.5 + (i + 1) * 0.05]).flat()];

const ICONS: Record<Kind, IconName> = { grid: 'bolt', sun: 'sun', battery: 'battery', car: 'car', home: 'home', rest: 'more', losses: 'minus', room: 'room', device: 'plug' };
const TILE_ICONS: Record<FlowTile['id'], IconName> = { gas: 'meter', water: 'droplet', heat: 'thermo' };
const TOP = ['grid', 'sun', 'battery'] as const;

const clamp = (v: number, a: number, b: number) => Math.min(b, Math.max(a, v));
const at = (s: Seg, k: number): P => {
  const m = 1 - k;
  const f = (i: 0 | 1) => m * m * m * s[0][i] + 3 * m * m * k * s[1][i] + 3 * m * k * k * s[2][i] + k * k * k * s[3][i];
  return [f(0), f(1)];
};
/** From a to b, leaving and arriving upright. */
const upright = (a: P, b: P): Seg => {
  const k = (b[1] - a[1]) / 2;
  return [a, [a[0], a[1] + k], [b[0], b[1] - k], b];
};
/** From a to b at one height, rising in an arc whose middle stands at `apex`. */
const arc = (a: P, b: P, apex: number): Seg => {
  const c = (8 * apex - a[1] - b[1]) / 6;
  return [a, [a[0], c], [b[0], c], b];
};
const straight = (a: P, b: P): Seg => [a, a, b, b];
const path = (segs: Seg[]) => segs.map((s, i) => `${i ? '' : `M${s[0][0].toFixed(1)} ${s[0][1].toFixed(1)}`}C${s[1][0].toFixed(1)} ${s[1][1].toFixed(1)} ${s[2][0].toFixed(1)} ${s[2][1].toFixed(1)} ${s[3][0].toFixed(1)} ${s[3][1].toFixed(1)}`).join('');
/** A point a share of the way along a line, by its length. */
function along(segs: Seg[], share: number): P {
  const pts = segs.flatMap((s) => Array.from({ length: 25 }, (_, i) => at(s, i / 24)));
  const len = [0];
  for (let i = 1; i < pts.length; i++) len.push(len[i - 1]! + Math.hypot(pts[i]![0] - pts[i - 1]![0], pts[i]![1] - pts[i - 1]![1]));
  const want = share * len[len.length - 1]!;
  let i = 1;
  while (i < len.length - 1 && len[i]! < want) i++;
  const k = (want - len[i - 1]!) / Math.max(1e-9, len[i]! - len[i - 1]!);
  return [pts[i - 1]![0] + (pts[i]![0] - pts[i - 1]![0]) * k, pts[i - 1]![1] + (pts[i]![1] - pts[i - 1]![1]) * k];
}
/** An arrowhead at a line's end, pointing the way it arrives. */
function arrowAt(s: Seg, weight: number): string {
  const end = s[3];
  let dx = end[0] - s[2][0];
  let dy = end[1] - s[2][1];
  if (Math.hypot(dx, dy) < 0.01) {
    dx = end[0] - s[0][0];
    dy = end[1] - s[0][1];
  }
  const n = Math.hypot(dx, dy) || 1;
  const ux = dx / n;
  const uy = dy / n;
  const len = 7 + weight * 1.5;
  const half = 3 + weight * 1.5;
  const bx = end[0] - ux * len;
  const by = end[1] - uy * len;
  return `M${end[0].toFixed(1)} ${end[1].toFixed(1)}L${(bx - uy * half).toFixed(1)} ${(by + ux * half).toFixed(1)}L${(bx + uy * half).toFixed(1)} ${(by - ux * half).toFixed(1)}Z`;
}

/** Whether two boxes share any room. */
export const overlaps = (a: Box, b: Box) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
/** Whether a box reaches into a circle. */
export const hitsCircle = (b: Box, x: number, y: number, r: number) => Math.hypot(clamp(x, b[0], b[2]) - x, clamp(y, b[1], b[3]) - y) < r;
const grow = (b: Box, by: number): Box => [b[0] - by, b[1] - by, b[2] + by, b[3] + by];
/** The room two boxes share. */
const shared = (a: Box, b: Box) => Math.max(0, Math.min(a[2], b[2]) - Math.max(a[0], b[0])) * Math.max(0, Math.min(a[3], b[3]) - Math.max(a[1], b[1]));
/** A line's number: how wide its pill is. */
const pillW = (text: string) => textWidth(text, VALUE_PX) + PILL_PAD;

/** The middles of labels `w` wide from the left, as near one another as they may stand, side by side or, with `two`, every other one lower. */
function packed(w: number[], two: boolean): number[] {
  const x: number[] = [];
  w.forEach((wi, i) => {
    let v = EDGE + wi / 2;
    if (i && !two) v = Math.max(v, x[i - 1]! + w[i - 1]! / 2 + LABEL_GAP + wi / 2);
    // An upper one's label clear of the line passing down beside it to a lower one, and two labels on one level clear of each other.
    if (i && two) v = Math.max(v, x[i - 1]! + (i % 2 ? w[i - 1]! : wi) / 2 + LABEL_GAP);
    if (i > 1 && two) v = Math.max(v, x[i - 2]! + w[i - 2]! / 2 + LABEL_GAP + wi / 2);
    x.push(v);
  });
  return x;
}
const spanOf = (x: number[], w: number[]) => Math.max(0, ...x.map((v, i) => v + w[i]! / 2)) + EDGE;

/**
 * Where what stands under the house goes across the width `W`, each needing the room of its longest word (`need`): side by side
 * when the row has that room for all; else every other one a level lower, so that each label may spread under its neighbours'
 * places, the lines to the lower ones passing down between the upper ones' labels; and where even that is too narrow (a word
 * longer than a good part of the width), each with as much of what it needs as the width allows, its longest words then split.
 * The room left over is shared alike. Gives each one's middle, the half width its label may take, and whether it stands lower.
 */
function across(need: number[], W: number): { x: number[]; half: number[]; lower: boolean[] } {
  const n = need.length;
  let w = need;
  let two = false;
  let x = packed(w, false);
  if (spanOf(x, w) > W) {
    two = true;
    x = packed(w, true);
    if (spanOf(x, w) > W) {
      let fits = 2 * R;
      let wide = Math.max(...need);
      for (let k = 0; k < 24; k++) {
        const cap = (fits + wide) / 2;
        const capped = need.map((v) => Math.min(v, cap));
        if (spanOf(packed(capped, true), capped) <= W) fits = cap;
        else wide = cap;
      }
      w = need.map((v) => Math.min(v, fits));
      x = packed(w, true);
    }
  }
  const slack = Math.max(0, W - spanOf(x, w));
  x = x.map((v, i) => v + (slack * (i + 0.5)) / n);
  const lower = x.map((_, i) => two && i % 2 === 1);
  // Each label's half width: to the edges, to the line down to a lower neighbour, and to the next label on its level, the free room
  // between them shared alike.
  const half = x.map((xi, i) => {
    let h = Math.min(xi - EDGE, W - EDGE - xi);
    for (const j of [i - 2, i - 1, i + 1, i + 2]) {
      if (j < 0 || j >= n || (!two && Math.abs(j - i) > 1)) continue;
      const d = Math.abs(x[j]! - xi);
      if (lower[j] === lower[i]) h = Math.min(h, w[i]! / 2 + (d - LABEL_GAP - w[i]! / 2 - w[j]! / 2) / 2);
      else if (lower[j]) h = Math.min(h, d - LABEL_GAP);
    }
    return h;
  });
  return { x, half, lower };
}

/**
 * The grid's low-carbon share under its node, one line: "62% fossil-free · Electricity Maps", over a period with "3 hours without
 * a share" where hours had none; "62% low-carbon" where its kind is not given.
 */
function shareLine(share: number, of: NonNullable<FlowData['grid']>['lowCarbonOf']): string {
  const p = percent(clamp(share, 0, 1) * 100);
  if (!of) return t('energy_flow.low_carbon', { share: p });
  const hours = of.missing ? new Intl.NumberFormat(textLocale(), { style: 'unit', unit: 'hour', unitDisplay: 'long' }).format(of.missing) : '';
  return [t(of.kind === 'renewable' ? 'energy_flow.renewable' : 'energy_flow.fossil_free', { share: p }), of.source, hours && t('energy_flow.share_missing', { hours })].filter(Boolean).join(' · ');
}

/** Where the picture's parts stand at a width (the picture's and its tiles' together), and what each says. */
export function layoutFlow(data: FlowData, total: number): FlowLayout {
  const now = data.unit === 'W';
  const value = (v: number) => quantity(v, now ? 'watt' : 'watt_hour', 0);
  const tiles: FlowTile[] = [];
  // Water in whole litres, from 1,000 L in m³ with up to two decimals; gas always in m³, up to three decimals below 1 m³; energy in
  // Wh, from 1,000 Wh in kWh: as the Overview's table and the Gas and Water tabs write the same figures (pages/energyParts.ts).
  const litres = (l: number) => quantity(l, 'litre', displayUnit('litre', l) === 'litre' ? 0 : 2);
  const cubic = (l: number) => quantity(l / 1000, 'cubic_metre', Math.abs(l) < 1000 ? 3 : 2);
  if (data.gas) tiles.push({ id: 'gas', name: t('energy_flow.gas'), value: data.gas.unit === 'litre' ? cubic(data.gas.value) : quantity(data.gas.value, 'watt_hour', 0), note: data.gas.note });
  if (data.water) tiles.push({ id: 'water', name: t('energy_flow.water'), value: litres(data.water.value) });
  if (data.heat) tiles.push({ id: 'heat', name: t('energy_flow.heat'), value: quantity(data.heat.value, 'watt_hour', 0) });
  const narrow = total < NARROW;
  const W = Math.max(240, narrow || !tiles.length ? total : total - TILES - GAP);
  const hx = W / 2;

  // The nodes, each only when the data has it.
  const nodes: FlowNode[] = [];
  const node = (id: string, kind: Kind, name: string, values: string[], row: FlowNode['row'], stale = false, tone: Tone = kind): FlowNode => {
    const n: FlowNode = { id, kind, tone, x: 0, y: 0, r: kind === 'losses' ? LOSS_R : R, name, values: stale ? [...values, t('energy_flow.last_known')] : values, nameLines: [], valueLines: [], box: [0, 0, 0, 0], stale, row };
    nodes.push(n);
    return n;
  };
  const g = data.grid;
  const grid =
    g &&
    node(
      'grid',
      'grid',
      t('energy_flow.grid'),
      [
        t('energy_flow.drawn', { value: value(g.drawn) }),
        ...(g.returned > 0 ? [t('energy_flow.returned', { value: value(g.returned) })] : []),
        ...(g.lowCarbon !== undefined ? [shareLine(g.lowCarbon, g.lowCarbonOf)] : []),
      ],
      'top',
      g.stale,
    );
  const sun = data.sun && node('sun', 'sun', t('energy_flow.sun'), [t('energy_flow.produced', { value: value(data.sun.produced) })], 'top', data.sun.stale);
  const b = data.battery;
  const battery =
    b &&
    node(
      'battery',
      'battery',
      t('energy_flow.battery'),
      [
        ...(b.discharged > 0 ? [t('energy_flow.discharged', { value: value(b.discharged) })] : []),
        ...(b.charged > 0 || !(b.discharged > 0) ? [t('energy_flow.charged', { value: value(b.charged) })] : []),
        ...(b.level !== undefined ? [t('energy_flow.level', { level: percent(b.level) })] : []),
      ],
      'top',
      b.stale,
    );
  const losses = b && battery && b.losses !== undefined ? node('losses', 'losses', t('energy_flow.losses'), [value(b.losses)], 'side') : undefined;
  const c = data.car;
  const car = c && node('car', 'car', t('energy_flow.car'), [t('energy_flow.charged', { value: value(c.charged) }), ...(c.returned ? [t('energy_flow.returned', { value: value(c.returned) })] : [])], 'under', c.stale);
  const shown = data.items.slice(0, 3);
  const items = shown.map((it) => node(it.id, it.kind, it.name, [value(it.value), ...(it.estimated ? [t('energy_flow.estimated')] : [])], 'under', !!it.stale, it.estimated ? 'estimated' : it.kind));
  // Everything else: all the house used that has no node of its own here, the devices past the third as much as what no device
  // counted, so the lines that leave the house add up to what it used. None where that is not known, nor below a half, which would
  // read 0 (below zero, the devices counted more than the house used).
  const left = (data.home.used ?? 0) - (c?.charged ?? 0) - shown.reduce((sum, it) => sum + it.value, 0);
  const rest = left >= 0.5 ? node('rest', 'rest', t('energy_flow.rest'), [value(left)], 'under') : undefined;
  const byId = new Map(nodes.map((n) => [n.id, n]));

  // The lines, each between two nodes the picture has, with what flowed along it.
  type Raw = { from: string; to: string; value: number; tone: Tone; way: 'row' | 'roof' | 'down' | 'up' | 'losses' };
  const raw: Raw[] = [];
  const isTop = (id: string) => (TOP as readonly string[]).includes(id) && byId.has(id);
  for (const f of data.flows) {
    if (!(f.value > 0) || f.from === f.to || !isTop(f.from)) continue;
    if (f.to === 'home') raw.push({ from: f.from, to: 'home', value: f.value, tone: f.from, way: 'roof' });
    else if (isTop(f.to)) raw.push({ from: f.from, to: f.to, value: f.value, tone: f.from, way: 'row' });
  }
  for (const s of TOP) {
    const v = data.home.from[s];
    if (v > 0 && byId.has(s) && !raw.some((l) => l.from === s && l.to === 'home')) raw.push({ from: s, to: 'home', value: v, tone: s, way: 'roof' });
  }
  if (car && c!.charged > 0) raw.push({ from: 'home', to: 'car', value: c!.charged, tone: 'car', way: 'down' });
  if (car && (c!.returned ?? 0) > 0) raw.push({ from: 'car', to: 'home', value: c!.returned!, tone: 'car', way: 'up' });
  for (const it of items) {
    const v = data.items.find((x) => x.id === it.id)!.value;
    if (v > 0) raw.push({ from: 'home', to: it.id, value: v, tone: it.tone, way: 'down' });
  }
  if (rest) raw.push({ from: 'home', to: 'rest', value: left, tone: 'rest', way: 'down' });
  if (losses && b!.losses! > 0) raw.push({ from: 'battery', to: 'losses', value: b!.losses!, tone: 'losses', way: 'losses' });
  const texts = new Map(raw.map((l) => [l, value(l.value)]));

  // The top row, in fixed places: the grid left, the sun in the middle, the battery right, each a third of the width apart; where the
  // battery's losses need room on its right, the battery alone stands nearer the sun, so the grid's label keeps its third. Each
  // keeps the room its longest word needs, so a word is not split where the row has room: where the thirds leave too little, a node
  // moves along the row only as far as that takes, the battery left of its losses' room and the grid right of the edge, in order.
  const top = TOP.flatMap((id) => (byId.has(id) ? [byId.get(id)!] : []));
  /** The widths of a node's words as drawn: its name's semibold, its values'. */
  const words = (n: FlowNode) => [...n.name.split(/\s+/).map((w) => textWidth(w, NAME_PX, true)), ...n.values.flatMap((v) => v.split(/\s+/)).map((w) => textWidth(w, VALUE_PX))];
  const longest = (n: FlowNode) => Math.max(2 * R, ...words(n));
  // A pixel over the longest word, so a word that fits is never split on a rounding.
  const need = new Map(top.map((n) => [n, longest(n) + 1]));
  const apart = (a: FlowNode, z: FlowNode) => need.get(a)! / 2 + need.get(z)! / 2 + LABEL_GAP;
  /** How much wider the row's needs are than the row: from the left edge, each node as near the one before as its room lets it stand, to the right edge or the losses' room. */
  const short = () => {
    let x = 0;
    top.forEach((n, i) => (x = i ? x + apart(top[i - 1]!, n) : need.get(n)! / 2 + LABEL_GAP / 2));
    const end = top[top.length - 1];
    return end ? x - (end === battery && losses ? W - EDGE - LOSS_DX - LOSS_ROOM : W - need.get(end)! / 2 - LABEL_GAP / 2) : 0;
  };
  // Where the whole row is too narrow for all their longest words (a 320 px phone in a language of long words, with the battery's
  // losses and the grid's low-carbon share), the row's longest word gives way first: its node keeps the room of its next-longest
  // word, or as little less than it had as the row needs, and so on; a word longer than its label's room then breaks with a hyphen.
  const levels = top.reduce((s, n) => s + words(n).length + 1, 0);
  for (let k = 0; k < levels && short() > 0.01; k++) {
    const n = top.reduce((a, z) => (need.get(z)! > need.get(a)! ? z : a));
    const had = need.get(n)!;
    const floor = 2 * R + 1;
    if (had <= floor + 0.01) break;
    const next = Math.max(floor, ...words(n).map((w) => w + 1).filter((w) => w < had - 0.01));
    const was = short();
    need.set(n, next);
    const now = short();
    // The row's shortage falls in step with the node's room (by all of it, or half for the battery beside its losses): where the
    // next word's room gives more than is short, the node gives only what is short.
    if (now < 0 && was > now) need.set(n, had - ((had - next) * was) / (was - now));
  }
  const d = W / 3;
  const dBattery = losses ? Math.max(2 * R + LABEL_GAP, Math.min(d, W / 2 - LOSS_DX - LOSS_ROOM - 2)) : d;
  if (grid) grid.x = hx - d;
  if (sun) sun.x = hx;
  if (battery) battery.x = hx + dBattery;
  top.forEach((n, i) => (n.x = Math.max(n.x, i ? top[i - 1]!.x + apart(top[i - 1]!, n) : need.get(n)! / 2 + LABEL_GAP / 2)));
  for (let i = top.length - 1; i >= 0; i--) {
    const n = top[i]!;
    const right = i < top.length - 1 ? top[i + 1]!.x - apart(n, top[i + 1]!) : n === battery && losses ? W - EDGE - LOSS_DX - LOSS_ROOM : W - need.get(n)! / 2 - LABEL_GAP / 2;
    n.x = Math.min(n.x, right);
  }
  /** Where the label of `a` ends and that of `z`, on its right, begins: half way, unless one of them would have less than its longest word. */
  const split = (a: FlowNode, z: FlowNode) => {
    const lo = a.x + need.get(a)! / 2 + LABEL_GAP / 2;
    const hi = z.x - need.get(z)! / 2 - LABEL_GAP / 2;
    return lo <= hi ? clamp((a.x + z.x) / 2, lo, hi) : a.x + ((z.x - a.x) * need.get(a)!) / (need.get(a)! + need.get(z)!);
  };
  // Lines between them run along the row: the larger of two neighbours' straight between them when its number fits there, the others
  // in arcs above the row, one lane each, those over the sun above those between neighbours. Two arcs on either side of the sun share
  // a lane only while their numbers, at their middles, stand clear of each other.
  const lane = new Map<Raw, number>();
  const arcs: { k: number; x: number; w: number }[] = [];
  const clear = (k: number, x: number, w: number) => arcs.every((o) => o.k !== k || Math.abs(o.x - x) >= (o.w + w) / 2 + 2 * LABEL_GAP);
  const between = (a: FlowNode, z: FlowNode) => top.some((n) => (n.x - a.x) * (n.x - z.x) < 0);
  const pairs = new Map<string, Raw[]>();
  for (const l of raw.filter((x) => x.way === 'row')) {
    const k = [l.from, l.to].sort().join('|');
    pairs.set(k, [...(pairs.get(k) ?? []), l]);
  }
  const groups = [...pairs.values()].map((ls) => ls.sort((p, q) => q.value - p.value));
  let lanes = 0;
  for (const ls of groups) {
    const a = byId.get(ls[0]!.from)!;
    const z = byId.get(ls[0]!.to)!;
    if (between(a, z)) continue;
    let k = pillW(texts.get(ls[0]!)!) + 2 * LABEL_GAP <= Math.abs(z.x - a.x) - a.r - z.r - 4 ? 0 : 1;
    for (const l of ls) {
      if (k) {
        const x = (a.x + z.x) / 2;
        const w = pillW(texts.get(l)!);
        while (!clear(k, x, w)) k++;
        arcs.push({ k, x, w });
      }
      lane.set(l, k++);
    }
    lanes = Math.max(lanes, k - 1);
  }
  const over = lanes;
  for (const ls of groups) {
    if (!between(byId.get(ls[0]!.from)!, byId.get(ls[0]!.to)!)) continue;
    let k = over + 1;
    for (const l of ls) lane.set(l, k++);
    lanes = Math.max(lanes, k - 1);
  }
  // Room above the row for the arcs' numbers and the losses' number.
  let roomAbove = 12 + R;
  if (lanes) roomAbove = Math.max(roomAbove, 4 + PILL_H / 2 + 2 + LANE * lanes + R + 2);
  if (losses) roomAbove = Math.max(roomAbove, 4 + PILL_H + 6 + LOSS_R + LOSS_UP);

  // A node's label under it: its name, then its values, each wrapped to `half` either side of the node.
  const label = (n: FlowNode, half: number) => {
    // Never wider than the picture leaves it on either side of its node, so a label never leaves the picture.
    const room = Math.min(Math.max(2 * R, 2 * half), 2 * (Math.min(n.x, W - n.x) - EDGE));
    const small = n.kind === 'losses';
    n.nameLines = wrapText(n.name, room, small ? VALUE_PX : NAME_PX, !small);
    n.valueLines = small ? [] : n.values.flatMap((v) => wrapText(v, room, VALUE_PX));
    const w = Math.max(...n.nameLines.map((s) => textWidth(s, small ? VALUE_PX : NAME_PX, !small)), ...n.valueLines.map((s) => textWidth(s, VALUE_PX)));
    const y0 = n.y + n.r + (small ? 3 : 4);
    n.box = [n.x - w / 2, y0, n.x + w / 2, y0 + LINE_H * (n.nameLines.length + n.valueLines.length)];
  };

  // Under the house: the car first, then the items and everything else, across the width as `across` places them by the room
  // their longest words need, every other one lower where the row is too narrow; the same however tall the picture grows.
  const under = [...(car ? [car] : []), ...items, ...(rest ? [rest] : [])];
  const spread = across(under.map(longest), W);
  under.forEach((n, i) => (n.x = spread.x[i]!));
  const lowered = new Set(under.filter((_, i) => spread.lower[i]));

  // Each line's way.
  let yTop = 0;
  let hy = 0;
  let yu = 0;
  const topOf = (n: FlowNode, dx = 0): P => [n.x + dx, n.y - Math.sqrt(Math.max(0, n.r * n.r - dx * dx)) - 2];
  // Under its label, so a line never crosses the words.
  const bottomOf = (n: FlowNode): P => [n.x, n.box[3] + 4];
  const roof = (x: number): P => {
    const dx = clamp((x - hx) * 0.35, -HW + 6, HW - 6);
    return [hx + dx, hy - ROOF + ((ROOF - EAVE) * Math.abs(dx)) / HW - 3];
  };
  // The lines under the house leave its floor in the order of what they reach, spread along it, and all come down to the height of
  // the upper ones' tops, so that none crosses another; to one standing lower a line then drops straight between the upper ones'
  // labels. The car's two, to it and back, side by side.
  const both = raw.some((l) => l.way === 'up') && raw.some((l) => l.way === 'down' && l.to === 'car');
  const floor = raw.filter((l) => l.way === 'down' || l.way === 'up');
  const slot = (l: Raw) => {
    const i = floor.indexOf(l);
    return hx + (HW - 10) * ((2 * (i + 0.5)) / floor.length - 1);
  };
  const base = (l: Raw): P => [slot(l), hy + BASE + 3];
  const segsOf = (l: Raw): Seg[] => {
    const a = byId.get(l.from);
    const z = byId.get(l.to);
    if (l.way === 'roof') return [upright(bottomOf(a!), roof(a!.x))];
    if (l.way === 'down') {
      const end = topOf(z!, both && z === car ? -6 : 0);
      if (!lowered.has(z!)) return [upright(base(l), end)];
      const drop: P = [end[0], yu - R - 2];
      return [upright(base(l), drop), straight(drop, end)];
    }
    if (l.way === 'up') {
      const start = topOf(a!, both ? 6 : 0);
      if (!lowered.has(a!)) return [upright(start, base(l))];
      const rise: P = [start[0], yu - R - 2];
      return [straight(start, rise), upright(rise, base(l))];
    }
    if (l.way === 'losses') {
      const dx = z!.x - a!.x;
      const dy = z!.y - a!.y;
      const n = Math.hypot(dx, dy) || 1;
      return [straight([a!.x + (dx / n) * (a!.r + 1), a!.y + (dy / n) * (a!.r + 1)], [z!.x - (dx / n) * (z!.r + 2), z!.y - (dy / n) * (z!.r + 2)])];
    }
    const k = lane.get(l) ?? 0;
    const s = Math.sign(z!.x - a!.x) || 1;
    if (!k) return [straight([a!.x + s * (a!.r + 1), a!.y], [z!.x - s * (z!.r + 2), z!.y])];
    // An arc's ends stand apart on a node's top, an inner lane nearer the other node.
    const off = clamp(14 - 6 * k, -R + 6, R - 6);
    return [arc(topOf(a!, s * off), topOf(z!, -s * off), yTop - R - 2 - LANE * k)];
  };

  // The numbers: the largest flows' first, each at its line's middle or, when that would touch a label or a node, as near it along
  // its line as there is room; the losses' above the losses. Where a number finds no free place on its line at all, the gap the
  // line crosses (above the row, from the row to the roof, from the floor to what stands under it) grows a little and everything
  // is placed again, until every number has its place.
  const BAND = { row: 'top', losses: 'top', roof: 'roof', down: 'under', up: 'under' } as const;
  const more = { top: 0, roof: 0, under: 0 };
  const pillAt = (p: P, w: number): Box => {
    const x = clamp(p[0], w / 2 + 1, W - w / 2 - 1);
    return [x - w / 2, p[1] - PILL_H / 2, x + w / 2, p[1] + PILL_H / 2];
  };
  const order = raw.map((_, i) => i).sort((i, j) => (raw[i]!.way === 'losses' ? -1 : raw[j]!.way === 'losses' ? 1 : raw[j]!.value - raw[i]!.value || i - j));
  const boxes = new Map<number, Box>();
  let segs: Seg[][] = [];
  let houseBox: Box = [0, 0, 0, 0];
  let height = 0;
  for (let tries = 0; ; tries++) {
    yTop = roomAbove + more.top;
    top.forEach((n, i) => {
      n.y = yTop;
      const lb = i ? split(top[i - 1]!, n) : 0;
      const rb = i < top.length - 1 ? split(n, top[i + 1]!) : W;
      label(n, Math.min(n.x - lb, rb - n.x) - LABEL_GAP / 2);
    });
    if (losses && battery) {
      // Off the battery, up on its right, its name above the battery's label.
      losses.x = battery.x + LOSS_DX;
      losses.y = battery.y - LOSS_UP;
      label(losses, W - EDGE - losses.x);
    }
    // The house under the top row; under it the upper ones, and the lower ones under the upper ones' labels.
    hy = (top.length ? Math.max(...top.map((n) => n.box[3])) + TO_ROOF + more.roof : 16) + ROOF;
    yu = hy + BASE + TO_UNDER + more.under + R;
    const upper = under.filter((n) => !lowered.has(n));
    for (const n of upper) {
      n.y = yu;
      label(n, spread.half[under.indexOf(n)]!);
    }
    const yLow = Math.max(yu, ...upper.map((n) => n.box[3])) + LEVEL_GAP + R;
    for (const n of lowered) {
      n.y = yLow;
      label(n, spread.half[under.indexOf(n)]!);
    }
    houseBox = [hx - HW - 5, hy - ROOF - 6, hx + HW + 5, hy + BASE + 5];
    height = Math.max(houseBox[3], ...nodes.map((n) => Math.max(n.y + n.r, n.box[3]))) + 10;
    segs = raw.map(segsOf);

    const circles = nodes.map((n) => [n.x, n.y, n.r + 2] as const);
    const fixed: Box[] = [...nodes.map((n) => grow(n.box, 1)), houseBox];
    const placed: Box[] = [];
    const cost = (bx: Box) =>
      (bx[1] < 0 || bx[3] > height ? 1e6 : 0) +
      circles.reduce((s, [x, y, r]) => s + (hitsCircle(bx, x, y, r) ? 1e4 : 0), 0) +
      [...fixed, ...placed.map((p) => grow(p, 2))].reduce((s, o) => s + (overlaps(bx, o) ? 1e4 + shared(bx, o) : 0), 0);
    const crowded = new Set<keyof typeof more>();
    boxes.clear();
    for (const i of order) {
      const l = raw[i]!;
      const w = pillW(texts.get(l)!);
      let best: Box;
      let least: number;
      if (l.way === 'losses') {
        const z = byId.get(l.to)!;
        best = pillAt([z.x, z.y - z.r - 6 - PILL_H / 2], w);
        least = cost(best);
      } else {
        best = pillAt(along(segs[i]!, 0.5), w);
        least = cost(best);
        for (const share of ALONG) {
          if (!least) break;
          const bx = pillAt(along(segs[i]!, share), w);
          const c2 = cost(bx);
          if (c2 < least) {
            least = c2;
            best = bx;
          }
        }
      }
      if (least) crowded.add(BAND[l.way]);
      boxes.set(i, best);
      placed.push(best);
    }
    if (!crowded.size || tries >= TRIES) break;
    for (const k of crowded) more[k] += MORE;
  }

  const most = Math.max(0, ...raw.map((l) => l.value));
  const lines: FlowLine[] = raw.map((l, i) => {
    const s = segs[i]!;
    const box = boxes.get(i)!;
    const ratio = most > 0 ? l.value / most : 0;
    const weight = ratio >= 0.5 ? 3 : ratio >= 0.15 ? 2 : 1;
    return {
      from: l.from,
      to: l.to,
      value: l.value,
      text: texts.get(l)!,
      tone: l.tone,
      stale: !!byId.get(l.from)?.stale || !!byId.get(l.to)?.stale,
      weight,
      d: path(s),
      arrow: arrowAt(s[s.length - 1]!, weight),
      at: [(box[0] + box[2]) / 2, (box[1] + box[3]) / 2],
      box,
    };
  });

  // The ring: the house's outline split by where its energy came from.
  const from = data.home.from;
  const whole = Math.max(0, from.sun) + Math.max(0, from.battery) + Math.max(0, from.grid);
  const ring: FlowLayout['ring'] = [];
  let start = 0;
  if (whole > 0) {
    for (const kind of ['sun', 'battery', 'grid'] as const) {
      const v = Math.max(0, from[kind]);
      if (!v) continue;
      const len = (v / whole) * PERIMETER;
      ring.push({ kind, start, len });
      start += len;
    }
  }
  return {
    width: W,
    height,
    narrow,
    house: { x: hx, y: hy, name: t('energy_flow.home'), value: data.home.used === null ? t('energy_flow.not_known') : value(data.home.used), box: houseBox },
    ring,
    perimeter: PERIMETER,
    nodes,
    lines,
    tiles,
    lowCarbon: g?.lowCarbon !== undefined ? clamp(g.lowCarbon, 0, 1) : undefined,
  };
}

/** The house's sentence and the others', for the picture's label: "The house used 6.6 kWh: 4.3 kWh from the sun and 2.3 kWh from the grid. Sun: 5.2 kWh produced." */
export function flowLabel(data: FlowData, layout: FlowLayout): string {
  const now = data.unit === 'W';
  const value = (v: number) => quantity(v, now ? 'watt' : 'watt_hour', 0);
  const parts = TOP.map((s) => ({ s, v: data.home.from[s] }))
    .filter((x) => x.v > 0)
    .sort((a, b) => b.v - a.v)
    .map((x) => t(`energy_flow.from_${x.s}`, { value: value(x.v) }));
  const used = data.home.used === null ? null : value(data.home.used);
  const first =
    used === null
      ? t(now ? 'energy_flow.summary_now_unknown' : 'energy_flow.summary_unknown')
      : parts.length
        ? t(now ? 'energy_flow.summary_now' : 'energy_flow.summary', { used, from: list(parts) })
        : t(now ? 'energy_flow.summary_now_plain' : 'energy_flow.summary_plain', { used });
  const others = layout.nodes.filter((n) => n.kind === 'sun' || n.kind === 'grid' || n.kind === 'battery' || n.kind === 'car').map(nodeText);
  return [first, ...others].join(' ');
}

const nodeText = (n: { name: string; values: string[] }) => t('energy_flow.node_text', { name: n.name, values: list(n.values) });
/** What the house used, in words: "6.6 kWh used", or "Not known". */
const houseUse = (data: FlowData, layout: FlowLayout) => (data.home.used === null ? layout.house.value : t('energy_flow.used', { value: layout.house.value }));

/** Every value the picture shows, as sentences: the top row and the losses, the house, what is under it, each line, each tile. */
export function flowValues(data: FlowData, layout: FlowLayout): string[] {
  const nameOf = (id: string) => (id === 'home' ? layout.house.name : (layout.nodes.find((n) => n.id === id)?.name ?? id));
  const now = data.unit === 'W';
  const value = (v: number) => quantity(v, now ? 'watt' : 'watt_hour', 0);
  const house = {
    name: layout.house.name,
    values: [
      houseUse(data, layout),
      ...(['sun', 'battery', 'grid'] as const).filter((s) => data.home.from[s] > 0).map((s) => t(`energy_flow.from_${s}`, { value: value(data.home.from[s]) })),
    ],
  };
  return [
    ...layout.nodes.filter((n) => n.row === 'top' || n.row === 'side').map(nodeText),
    nodeText(house),
    ...layout.nodes.filter((n) => n.row === 'under').map(nodeText),
    ...layout.lines.map((l) => t('energy_flow.line', { from: nameOf(l.from), to: nameOf(l.to), value: l.text })),
    ...layout.tiles.map((x) => nodeText({ name: x.name, values: [x.note ? `${x.value} ${x.note}` : x.value] })),
  ];
}

/** Whether the person asked for less motion. */
const still = () => typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
/** How far a picture fitted to a height may shrink, so that its words stay readable. */
const LEAST = 0.8;

/**
 * The layout for a box `box` wide that is about `height` tall when scaled to the box: laid out narrower to grow, wider to shrink
 * (its words with it, never below `LEAST` of their size), as the picture's height changes little with its width; and the scale.
 */
export function fitFlow(data: FlowData, box: number, height: number): { layout: FlowLayout; scale: number } {
  let w = box;
  let L = layoutFlow(data, w);
  for (let i = 0; i < 4; i++) {
    const next = clamp((L.height * box) / Math.max(1, height), 240, box / LEAST);
    if (Math.abs(next - w) < 1) break;
    w = next;
    L = layoutFlow(data, w);
  }
  return { layout: L, scale: box / w };
}

/**
 * The picture. `onNode` makes each node, the house and each tile a button that calls it with its id, those `tappable` says
 * (every one when left out); `height`, the height in px it is fitted to (`fitFlow`), or `screen`, the share of the window's
 * height, read again as its width changes (a wall panel turned); `width`, a width of its own in place of its box's.
 */
export function Flow({ data, onNode, tappable, height, screen, width }: { data: FlowData; onNode?: (id: string) => void; tappable?: (id: string) => boolean; height?: number; screen?: number; width?: number }) {
  const box = useRef<HTMLDivElement>(null);
  const [measured, setMeasured] = useState(640);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || width !== undefined) return;
    setMeasured(el.clientWidth || 640);
    const ro = new ResizeObserver(() => setMeasured(el.clientWidth || 640));
    ro.observe(el);
    return () => ro.disconnect();
  }, [width]);
  const room = width ?? measured;
  const fit = height ?? (screen && typeof innerHeight === 'number' && innerHeight > 0 ? screen * innerHeight : undefined);
  const { layout: L, scale } = fit ? fitFlow(data, room, fit) : { layout: layoutFlow(data, room), scale: 1 };
  const moving = data.moving && !still();
  const taps = (id: string) => !!onNode && (!tappable || tappable(id));
  // Inside a group (with `onNode`) a node that is no button is hidden from screen readers: the hidden list reads every value.
  const tap = (id: string, label: string) =>
    !onNode
      ? {}
      : !taps(id)
        ? { 'aria-hidden': 'true' as const }
        : {
            role: 'button' as const,
            tabIndex: 0,
            'aria-label': label,
            onClick: () => onNode(id),
            onKeyDown: (e: KeyboardEvent) => {
              if (e.key === 'Enter' || e.key === ' ') {
                e.preventDefault();
                onNode(id);
              }
            },
          };
  const { x: hx, y: hy } = L.house;
  const outline = `M${HOUSE.map(([px, py]) => `${(hx + px).toFixed(1)} ${(hy + py).toFixed(1)}`).join('L')}Z`;
  return (
    <div class={cx('eflow', L.narrow && 'is-narrow')} ref={box}>
      <svg class="eflow-svg" width={L.width * scale} height={L.height * scale} viewBox={`0 0 ${L.width} ${L.height}`} role={onNode ? 'group' : 'img'} aria-label={flowLabel(data, L)}>
        <g aria-hidden="true">
          {L.lines.map((l) => (
            <g key={`${l.from}>${l.to}`} class={cx('eflow-flow', `tone-${l.tone}`, l.stale && 'is-stale')}>
              <path d={l.d} class={cx('eflow-line', `is-w${l.weight}`, l.tone === 'rest' && 'is-rest')} />
              {moving && <path d={l.d} class="eflow-dash is-moving" />}
              <path d={l.arrow} class="eflow-arrow" />
            </g>
          ))}
          {L.lines.map((l) => (
            <g key={`${l.from}>${l.to}#`} class="eflow-pill">
              <rect x={l.box[0]} y={l.box[1]} width={l.box[2] - l.box[0]} height={l.box[3] - l.box[1]} rx={9} />
              <text x={l.at[0]} y={l.at[1] + 4} text-anchor="middle">
                {l.text}
              </text>
            </g>
          ))}
        </g>
        {L.nodes.map((n) => {
          // The battery's losses: a small node named under it, its number on its line.
          const small = n.kind === 'losses';
          return (
            <g key={n.id} class={cx('eflow-node', `tone-${n.tone}`, n.stale && 'is-stale', taps(n.id) && 'is-tappable')} {...tap(n.id, nodeText(n))}>
              <circle cx={n.x} cy={n.y} r={n.r + 5} class="eflow-focus" />
              {n.kind === 'grid' && L.lowCarbon !== undefined && L.lowCarbon > 0 && (
                <circle cx={n.x} cy={n.y} r={n.r + 4} class="eflow-low-carbon" stroke-dasharray={`${(L.lowCarbon * 2 * Math.PI * (n.r + 4)).toFixed(1)} ${(2 * Math.PI * (n.r + 4)).toFixed(1)}`} transform={`rotate(-90 ${n.x} ${n.y})`} />
              )}
              <circle cx={n.x} cy={n.y} r={n.r} class={cx('eflow-ring-node', n.kind === 'rest' && 'is-rest')} />
              <g transform={`translate(${n.x - (small ? 7 : 10)} ${n.y - (small ? 7 : 10)})`} class="eflow-icon">
                <Icon name={ICONS[n.kind]} size={small ? 14 : 20} />
              </g>
              <text x={n.x} y={n.box[1] + 10} text-anchor="middle">
                {n.nameLines.map((s, i) => (
                  <tspan key={`n${i}`} x={n.x} dy={i ? LINE_H : 0} class={small ? 'eflow-value' : 'eflow-name'}>
                    {s}
                  </tspan>
                ))}
                {n.valueLines.map((v, i) => (
                  <tspan key={`v${i}`} x={n.x} dy={LINE_H} class="eflow-value">
                    {v}
                  </tspan>
                ))}
              </text>
            </g>
          );
        })}
        <g class={cx('eflow-house', taps('home') && 'is-tappable')} {...tap('home', nodeText({ name: L.house.name, values: [houseUse(data, L)] }))}>
          <path d={outline} class="eflow-house-body" />
          {L.ring.length ? (
            L.ring.map((s) => <path key={s.kind} d={outline} class={cx('eflow-ring', `tone-${s.kind}`)} stroke-dasharray={`${s.len.toFixed(1)} ${L.perimeter.toFixed(1)}`} stroke-dashoffset={(-s.start).toFixed(1)} />)
          ) : (
            <path d={outline} class="eflow-ring is-empty" />
          )}
          <text x={hx} y={hy + 12} text-anchor="middle" class="eflow-name">
            {L.house.name}
          </text>
          <text x={hx} y={hy + 30} text-anchor="middle" class="eflow-house-value num">
            {L.house.value}
          </text>
        </g>
      </svg>
      {L.tiles.length > 0 && (
        <div class="eflow-tiles">
          {L.tiles.map((x) => {
            const inner = (
              <>
                <Icon name={TILE_ICONS[x.id]} size={18} class={`eflow-tile-icon tone-${x.id}`} />
                <span class="eflow-tile-name">{x.name}</span>
                <span class="eflow-tile-value num">{x.value}</span>
                {x.note && <span class="eflow-tile-note">{x.note}</span>}
              </>
            );
            return onNode && taps(x.id) ? (
              <button type="button" key={x.id} class="eflow-tile" onClick={() => onNode(x.id)}>
                {inner}
              </button>
            ) : (
              <div key={x.id} class="eflow-tile">
                {inner}
              </div>
            );
          })}
        </div>
      )}
      <ul class="visually-hidden" aria-label={t('energy_flow.values')}>
        {flowValues(data, L).map((s, i) => (
          <li key={i}>{s}</li>
        ))}
      </ul>
    </div>
  );
}
