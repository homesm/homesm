// Draws a vector tile on a canvas in the theme's colours (the `--map-*`
// tokens): land, water, green, buildings, roads by their weight, borders and
// places' names. Two layouts are known: OpenMapTiles (OpenFreeMap's) and
// Shortbread (OpenStreetMap's own vector tiles).

import type { Feature, Layer, Value } from './mvt';

export type Layout = 'openmaptiles' | 'shortbread';

export interface Palette {
  land: string;
  water: string;
  green: string;
  wood: string;
  building: string;
  road: string;
  major: string;
  casing: string;
  rail: string;
  boundary: string;
  label: string;
  halo: string;
}

/** The palette from the page's tokens, as the theme has them now. */
export function palette(): Palette {
  const css = getComputedStyle(document.documentElement);
  const v = (n: string, d: string) => css.getPropertyValue(`--map-${n}`).trim() || d;
  return {
    land: v('land', '#f2efe9'),
    water: v('water', '#aad3df'),
    green: v('green', '#d8ebcf'),
    wood: v('wood', '#c5dfb8'),
    building: v('building', '#e0d9d0'),
    road: v('road', '#ffffff'),
    major: v('road-major', '#fcd6a4'),
    casing: v('road-casing', '#d6cfc4'),
    rail: v('rail', '#9ca3a0'),
    boundary: v('boundary', '#9e7fb0'),
    label: v('label', '#2d3a33'),
    halo: v('label-halo', '#ffffff'),
  };
}

/** Where the tile's square lands on the canvas: a zoom-14 tile drawn at a
 * higher zoom shows only part of itself, enlarged. */
export interface View {
  /** The canvas's side in CSS pixels. */
  size: number;
  /** The part of the tile shown: its corner and side, as fractions of the tile. */
  x0: number;
  y0: number;
  side: number;
  /** The zoom the map shows. */
  zoom: number;
}

type Weight = 'major' | 'medium' | 'minor' | 'path' | 'rail' | null;

const str = (v: Value | undefined) => (typeof v === 'string' ? v : '');

function roadWeight(layout: Layout, p: Record<string, Value>): Weight {
  const c = layout === 'openmaptiles' ? str(p.class) : str(p.kind);
  if (layout === 'openmaptiles' && (str(p.brunnel) === 'tunnel')) return null;
  switch (c) {
    case 'motorway':
    case 'trunk':
      return 'major';
    case 'primary':
    case 'secondary':
      return 'medium';
    case 'tertiary':
    case 'minor':
    case 'residential':
    case 'unclassified':
    case 'living_street':
    case 'service':
    case 'street':
      return 'minor';
    case 'track':
    case 'path':
    case 'footway':
    case 'cycleway':
    case 'pedestrian':
    case 'steps':
    case 'bridleway':
      return 'path';
    case 'rail':
    case 'transit':
      return 'rail';
    default:
      return null;
  }
}

/** Width of a road in CSS pixels at a zoom. */
function width(w: Weight, zoom: number): number {
  const f = Math.max(0.35, (zoom - 9) / 4);
  switch (w) {
    case 'major':
      return 2.6 * f;
    case 'medium':
      return 2 * f;
    case 'minor':
      return 1.3 * f;
    case 'path':
      return 0.6 * Math.max(1, f / 2);
    case 'rail':
      return 0.9 * f;
    default:
      return 0;
  }
}

const GREEN_OMT = new Set(['grass', 'farmland', 'park', 'garden', 'meadow', 'recreation_ground', 'golf_course', 'cemetery']);
const WOOD = new Set(['wood', 'forest', 'scrub']);

function fillOf(layout: Layout, l: string, p: Record<string, Value>, c: Palette): string | null {
  if (layout === 'openmaptiles') {
    if (l === 'water') return c.water;
    if (l === 'park') return c.green;
    if (l === 'landcover') return WOOD.has(str(p.class)) ? c.wood : GREEN_OMT.has(str(p.class)) ? c.green : null;
    if (l === 'landuse') return GREEN_OMT.has(str(p.class)) ? c.green : null;
    if (l === 'building') return c.building;
    return null;
  }
  if (l === 'ocean' || l === 'water_polygons') return c.water;
  if (l === 'land') return WOOD.has(str(p.kind)) ? c.wood : GREEN_OMT.has(str(p.kind)) || str(p.kind) === 'grassland' ? c.green : null;
  if (l === 'buildings') return c.building;
  return null;
}

/** The order layers are drawn in, bottom first. */
const ORDER: Record<Layout, { fills: string[]; water: string; roads: string; boundary: string; places: string; countries: string }> = {
  openmaptiles: { fills: ['landcover', 'landuse', 'park', 'water', 'building'], water: 'waterway', roads: 'transportation', boundary: 'boundary', places: 'place', countries: 'place' },
  shortbread: { fills: ['land', 'ocean', 'water_polygons', 'buildings'], water: 'water_lines', roads: 'streets', boundary: 'boundaries', places: 'place_labels', countries: 'boundary_labels' },
};

/** Places' names by their size: the larger, the earlier they show. */
const PLACE_ZOOM: Record<string, number> = {
  // Shortbread names capitals apart from other cities.
  capital: 4,
  state_capital: 4,
  city: 4,
  town: 8,
  village: 11,
  suburb: 11,
  hamlet: 13,
  neighbourhood: 14,
  quarter: 13,
};
/** Drawn as large as a city. */
const BIG = new Set(['capital', 'state_capital', 'city']);
/** Countries' names show from the world's view until cities take over. */
const COUNTRY_ZOOM = [2, 6] as const;
/** From this zoom the cities' names come before the countries'. */
const CITIES_FIRST_ZOOM = 5;
/** States' and provinces' borders show from this zoom; countries' always. */
const STATE_BORDER_ZOOM = 6;

/** A place's name in the page's language where the tile has it, else its
 * own; a country's falls back to English before its own. */
function nameOf(layout: Layout, p: Record<string, Value>, lang: string, country = false): string {
  const own = layout === 'openmaptiles' ? str(p[`name:${lang}`]) : str(p[`name_${lang}`]);
  const english = country ? str(p.name_en) || str(p['name:en']) : '';
  return own || english || str(p.name);
}

export function paintTile(ctx: CanvasRenderingContext2D, layers: Map<string, Layer>, layout: Layout, view: View, c: Palette, lang = 'en') {
  const { size, zoom } = view;
  ctx.fillStyle = c.land;
  ctx.fillRect(0, 0, size, size);
  const o = ORDER[layout];
  // Tile coordinates to canvas: the shown part fills the canvas.
  const tr = (extent: number) => {
    const k = size / (extent * view.side);
    const dx = view.x0 * extent;
    const dy = view.y0 * extent;
    return (x: number, y: number): [number, number] => [(x - dx) * k, (y - dy) * k];
  };
  const pathOf = (f: Feature, t: (x: number, y: number) => [number, number], close: boolean) => {
    ctx.beginPath();
    for (const part of f.geom) {
      for (let i = 0; i + 1 < part.length; i += 2) {
        const [x, y] = t(part[i]!, part[i + 1]!);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      if (close) ctx.closePath();
    }
  };

  for (const name of o.fills) {
    const l = layers.get(name);
    if (!l) continue;
    if ((name === 'building' || name === 'buildings') && zoom < 14) continue;
    const t = tr(l.extent);
    for (const f of l.features) {
      if (f.type !== 3) continue;
      const fill = fillOf(layout, name, f.props, c);
      if (!fill) continue;
      ctx.fillStyle = fill;
      pathOf(f, t, true);
      ctx.fill('evenodd');
    }
  }

  const water = layers.get(o.water);
  if (water) {
    const t = tr(water.extent);
    ctx.strokeStyle = c.water;
    ctx.lineCap = 'round';
    for (const f of water.features) {
      if (f.type !== 2) continue;
      const k = layout === 'openmaptiles' ? str(f.props.class) : str(f.props.kind);
      ctx.lineWidth = k === 'river' || k === 'canal' ? Math.max(1, (zoom - 8) / 2) : 0.8;
      pathOf(f, t, false);
      ctx.stroke();
    }
  }

  const roads = layers.get(o.roads);
  if (roads) {
    const t = tr(roads.extent);
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    const by: Record<string, Feature[]> = { major: [], medium: [], minor: [], path: [], rail: [] };
    for (const f of roads.features) {
      if (f.type !== 2) continue;
      const w = roadWeight(layout, f.props);
      if (w) by[w]!.push(f);
    }
    // Casings under, then the roads, the heavier on top.
    for (const w of ['minor', 'medium', 'major'] as const) {
      ctx.strokeStyle = c.casing;
      ctx.lineWidth = width(w, zoom) + 1.2;
      for (const f of by[w]!) {
        pathOf(f, t, false);
        ctx.stroke();
      }
    }
    for (const w of ['path', 'rail', 'minor', 'medium', 'major'] as const) {
      ctx.strokeStyle = w === 'major' || w === 'medium' ? c.major : w === 'rail' ? c.rail : c.road;
      ctx.lineWidth = width(w, zoom);
      ctx.setLineDash(w === 'path' ? [2, 2] : []);
      for (const f of by[w]!) {
        pathOf(f, t, false);
        ctx.stroke();
      }
    }
    ctx.setLineDash([]);
  }

  const borders = layers.get(o.boundary);
  if (borders) {
    const t = tr(borders.extent);
    ctx.strokeStyle = c.boundary;
    for (const f of borders.features) {
      const lvl = Number(f.props.admin_level ?? 99);
      if (f.type !== 2 || lvl > (zoom < STATE_BORDER_ZOOM ? 2 : 4) || f.props.maritime === 1 || f.props.maritime === true) continue;
      // A country's border stronger than a state's.
      const country = lvl <= 2;
      ctx.lineWidth = country ? 1.3 : 0.7;
      ctx.globalAlpha = country ? 1 : 0.55;
      ctx.setLineDash(country ? [5, 3] : [3, 3]);
      pathOf(f, t, false);
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
    ctx.setLineDash([]);
  }

  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.lineJoin = 'round';
  const taken: [number, number, number, number][] = [];
  /** Writes a name with a halo where it fits: over no other name of the tile. */
  const label = (name: string, x: number, y: number, font: string, px: number, colour: string) => {
    ctx.font = font;
    const w = ctx.measureText(name).width;
    const box: [number, number, number, number] = [x - w / 2 - 2, y - px / 2 - 2, x + w / 2 + 2, y + px / 2 + 2];
    // A name across the tile's edge is drawn by both tiles, each its part:
    // a tile carries the places just beyond its edge too. One wholly outside
    // is the neighbour's.
    if (box[2] < 0 || box[3] < 0 || box[0] > size || box[1] > size) return;
    if (taken.some((b) => b[0] < box[2] && box[0] < b[2] && b[1] < box[3] && box[1] < b[3])) return;
    taken.push(box);
    ctx.strokeStyle = c.halo;
    ctx.lineWidth = 3;
    ctx.strokeText(name, x, y);
    ctx.fillStyle = colour;
    ctx.fillText(name, x, y);
  };

  const drawCountries = () => {
    const countries = zoom >= COUNTRY_ZOOM[0] && zoom <= COUNTRY_ZOOM[1] ? layers.get(o.countries) : undefined;
    if (!countries) return;
    const t = tr(countries.extent);
    for (const f of countries.features) {
      const pt = f.geom[0];
      if (f.type !== 1 || !pt || pt.length < 2) continue;
      const country = layout === 'openmaptiles' ? str(f.props.class) === 'country' : Number(f.props.admin_level) === 2;
      if (!country) continue;
      const name = nameOf(layout, f.props, lang, true);
      if (!name) continue;
      const [x, y] = t(pt[0]!, pt[1]!);
      label(name, x, y, '500 11px system-ui, sans-serif', 11, c.boundary);
    }
  };

  const drawPlaces = () => {
    const places = layers.get(o.places);
    if (!places) return;
    const t = tr(places.extent);
    // Larger places first, so a city keeps its name over a village; among
    // the same kind the weightier first (OpenMapTiles' rank, else the
    // population), so a country's capital keeps its name over a town's.
    const weight = (f: Feature) => (typeof f.props.rank === 'number' ? f.props.rank : -Number(f.props.population ?? 0));
    const list = places.features
      .filter((f) => f.type === 1)
      .map((f) => ({ f, kind: str(layout === 'openmaptiles' ? f.props.class : f.props.kind) }))
      .filter((p) => PLACE_ZOOM[p.kind] !== undefined && zoom >= PLACE_ZOOM[p.kind]!)
      .sort((a, b) => PLACE_ZOOM[a.kind]! - PLACE_ZOOM[b.kind]! || weight(a.f) - weight(b.f));
    for (const { f, kind } of list) {
      const name = nameOf(layout, f.props, lang);
      const pt = f.geom[0];
      if (!name || !pt || pt.length < 2) continue;
      const [x, y] = t(pt[0]!, pt[1]!);
      const px = BIG.has(kind) ? 14 : kind === 'town' ? 12.5 : 11;
      label(name, x, y, `${BIG.has(kind) || kind === 'town' ? 600 : 500} ${px}px system-ui, sans-serif`, px, c.label);
    }
  };

  // Seen from far, countries name the map; nearer, the cities do, and the
  // countries' names fill the room left.
  if (zoom < CITIES_FIRST_ZOOM) {
    drawCountries();
    drawPlaces();
  } else {
    drawPlaces();
    drawCountries();
  }
}
