// The ground a demo's map stands on (docs/maps.md, "In a demo"): a demo that fetches no tiles has its map
// drawn as calm hills in the map's own colours, meadow and wood over the land, with no road and no name
// that would claim to be a place. Heights are sums of smooth noise that belongs to the place in the world,
// so tiles meet, and moving and zooming keep the picture.
import { palette } from './paint';

/** Samples along a tile's side; the browser smooths between them. */
const SAMPLES = 32;
/** The widest hills drawn are this many tiles across. */
const WIDE = 2;

/** A number of 0..1 that belongs to a corner of a grid. */
function corner(x: number, y: number, k: number): number {
  let n = Math.imul(x, 374761393) ^ Math.imul(y, 668265263) ^ Math.imul(k, 982451653);
  n = Math.imul(n ^ (n >>> 13), 1274126177);
  return ((n ^ (n >>> 16)) >>> 0) / 2 ** 32;
}

/** Smooth noise of 0..1 over a grid of 2^k corners around the world. */
function noise(x: number, y: number, k: number): number {
  const [gx, gy] = [x * 2 ** k, y * 2 ** k];
  const [ix, iy] = [Math.floor(gx), Math.floor(gy)];
  const ease = (f: number) => f * f * (3 - 2 * f);
  const [fx, fy] = [ease(gx - ix), ease(gy - iy)];
  const at = (dx: number, dy: number) => corner(ix + dx, iy + dy, k);
  return (at(0, 0) * (1 - fx) + at(1, 0) * fx) * (1 - fy) + (at(0, 1) * (1 - fx) + at(1, 1) * fx) * fy;
}

/** How high the ground is at a place of the world (0..1 each way) as a zoom shows it: 0..1. */
export function height(x: number, y: number, zoom: number): number {
  const first = Math.max(0, zoom - Math.log2(WIDE));
  let sum = 0;
  let of = 0;
  for (let i = 0; i < 3; i++) {
    const w = 0.45 ** i;
    sum += w * noise(x, y, first + i);
    of += w;
  }
  return sum / of;
}

const rgb = (c: string): [number, number, number] => {
  const n = parseInt(c.slice(1, 7), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
};

/** Draws the ground of one tile, `size` pixels wide. */
export function paintGround(ctx: CanvasRenderingContext2D, x: number, y: number, zoom: number, size: number) {
  const p = palette();
  const tones = [p.land, p.green, p.wood].map(rgb);
  // One sample more on every side, so that the smoothing meets the next tile's.
  const n = SAMPLES + 2;
  const small = document.createElement('canvas');
  small.width = small.height = n;
  const into = small.getContext('2d');
  if (!into) return;
  const img = into.createImageData(n, n);
  const world = 2 ** zoom;
  for (let j = 0; j < n; j++)
    for (let i = 0; i < n; i++) {
      const h = height((x + (i - 0.5) / SAMPLES) / world, (y + (j - 0.5) / SAMPLES) / world, zoom);
      // Land below, meadow from the middle, wood on the tops, each turning softly into the next.
      const t = Math.min(1.999, Math.max(0, (h - 0.38) * 5));
      const [a, b] = [tones[Math.floor(t)]!, tones[Math.floor(t) + 1]!];
      const f = t % 1;
      for (let c = 0; c < 3; c++) img.data[(j * n + i) * 4 + c] = a[c]! + (b[c]! - a[c]!) * f;
      img.data[(j * n + i) * 4 + 3] = 255;
    }
  into.putImageData(img, 0, 0);
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = 'high';
  ctx.drawImage(small, 1, 1, SAMPLES, SAMPLES, 0, 0, size, size);
}
