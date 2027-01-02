// People and things at one place, side by side: on a map that does not zoom
// (a card's) they would cover each other, and four at home would read as one.

/** Nearer than this, in px, two marks cover each other. */
const NEAR = 26;
/** How far apart they then stand, in px: their rings still touch, as a group's do. */
const APART = 32;
/** How near the map's edge the middle of one may stand, in px. */
const EDGE = 24;

/** How far each point moves sideways, in px, so that those near each other stand in a row around their place, inside a map `width` px wide. */
export function sideBySide(points: { x: number; y: number }[], width: number): number[] {
  const groups: number[][] = [];
  points.forEach((p, i) => {
    const g = groups.find((g) => Math.hypot(points[g[0]!]!.x - p.x, points[g[0]!]!.y - p.y) < NEAR);
    if (g) g.push(i);
    else groups.push([i]);
  });
  const out = points.map(() => 0);
  for (const g of groups) {
    // One alone stays where it is.
    if (g.length < 2) continue;
    const row = (g.length - 1) * APART;
    const from = Math.max(EDGE, Math.min(points[g[0]!]!.x - row / 2, width - EDGE - row));
    g.forEach((i, n) => (out[i] = Math.round(from + n * APART - points[i]!.x)));
  }
  return out;
}
