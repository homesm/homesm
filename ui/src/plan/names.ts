// Where the rooms' names stand on the plan (docs/development/ui.md, "The Plan page"): inside their own room, clear of the
// devices' signs, of the texts and of each other. Sizes on the screen stay the same at every zoom, so a name that finds no
// place from afar is left out and comes with zooming in; the largest rooms are served first.
import { areaM2, centroid, inside, type PlanLabel, type PlanRoom, type Pt } from './model';

/** A rectangle: its middle and half its sides. */
export interface Spot {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** The size of a name's letters, in pixels. */
export const NAME = 13;
/** Places tried across and down a room, at most. */
const TRIED = 24;

/** How wide a text is, a little generously: its letters are not measured, so that a plan is drawn the same everywhere. */
export const textWidth = (text: string, size: number) => [...text].reduce((w, c) => w + (c > '\u2e80' ? 1 : 0.58), 0) * size;

const touch = (a: Spot, b: Spot) => Math.abs(a.x - b.x) < a.w + b.w && Math.abs(a.y - b.y) < a.h + b.h;
const within = (a: Spot, room: Pt[]) => [-1, 0, 1].every((i) => [-1, 0, 1].every((j) => inside([a.x + i * a.w, a.y + j * a.h], room)));

/** What a device covers: its sign, which a name never lies under, and the value below it, which it avoids where it can. */
export interface Sign {
  at: Spot;
  value?: Spot;
}

/**
 * Each room's place for its name, by room: in the room, the nearest to its middle that is clear of signs, texts and other
 * names. `s`: centimetres to a pixel; `far`: seen from afar, as a whole floor on a phone. Nearer, a name wider than its room
 * may reach over the walls. A name without a place is left out, and comes with zooming in.
 */
export function namePlaces(rooms: PlanRoom[], names: ReadonlyMap<string, string>, s: number, signs: Sign[], texts: PlanLabel[] = [], far = false): Map<string, Pt> {
  const out = new Map<string, Pt>();
  const taken: Spot[] = signs.map((o) => o.at);
  for (const l of texts) {
    const size = l.size ?? 18;
    const [w, h] = [textWidth(l.text, size) / 2, size / 2];
    const turned = Math.abs(l.rot % 180) > 45 && Math.abs(l.rot % 180) < 135;
    taken.push({ x: l.x, y: l.y, w: turned ? h : w, h: turned ? w : h });
  }
  for (const r of [...rooms].sort((a, b) => areaM2(b.points) - areaM2(a.points))) {
    const name = names.get(r.place);
    if (!name || r.points.length < 3) continue;
    const w = (textWidth(name, NAME) / 2 + 2) * s;
    const h = (NAME / 2 + 1) * s;
    const [mx, my] = centroid(r.points);
    const xs = r.points.map((p) => p[0]);
    const ys = r.points.map((p) => p[1]);
    const [left, right, top, bottom] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
    const values = signs.flatMap((o) => o.value ?? []);
    const wide = !far && 2 * w > right - left;
    const dx = Math.max(6 * s, (right - left) / TRIED);
    const dy = Math.max(5 * s, (bottom - top) / TRIED);
    let best: { at: Spot; covers: number; off: number } | undefined;
    for (let i = -TRIED; i <= TRIED; i++) {
      const x = mx + i * dx;
      if (wide ? i : x - w < left || x + w > right) continue;
      for (let j = -TRIED; j <= TRIED; j++) {
        const at = { x, y: my + j * dy, w, h };
        if (at.y - h < top || at.y + h > bottom) continue;
        // The middle first: a step up or down costs as much as two aside.
        const off = Math.abs(i * dx) + 2 * Math.abs(j * dy);
        if (best && best.covers === 0 && off >= best.off) continue;
        if (!within(wide ? { ...at, w: 0 } : at, r.points) || taken.some((o) => touch(at, o))) continue;
        const covers = values.filter((o) => touch(at, o)).length;
        if (!best || covers < best.covers || (covers === best.covers && off < best.off)) best = { at, covers, off };
      }
    }
    if (!best) continue;
    out.set(r.place, [best.at.x, best.at.y]);
    taken.push(best.at);
  }
  return out;
}
