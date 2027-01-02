// A map with a pin (docs/maps.md, "In the browser"): Leaflet moves and zooms,
// HomeSM's own reader and painter draw each vector tile the core serves. This
// file, Leaflet with it, is loaded only by a page that shows a map.
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import './map.css';
import { useEffect, useRef } from 'preact/hooks';
import { system } from '../state/system';
import { t } from '../text/t';
import { paintGround } from './ground';
import { readTile, type Layer } from './mvt';
import { paintTile, palette, type Layout } from './paint';
import { ZONE_PLACES } from './zones';
import { onLook } from '../state/look';

/** Vector tiles exist up to this zoom; above it the zoom-14 tile is enlarged. */
const TILE_ZOOM = 14;
export const MAX_ZOOM = 19;
const TILE = 256;
/** Decoded tiles kept for every map on the page, so the enlarged views share one. */
const KEPT = 96;
const decoded = new Map<string, Promise<Map<string, Layer>>>();

/** The map services, as `System.maps.source` names them. */
export type Source = 'openfreemap' | 'openstreetmap';
const LAYOUT: Record<Source, Layout> = { openfreemap: 'openmaptiles', openstreetmap: 'shortbread' };

function fetchTile(source: Source, z: number, x: number, y: number): Promise<Map<string, Layer>> {
  const key = `${source}/${z}/${x}/${y}`;
  const had = decoded.get(key);
  if (had) return had;
  const p = fetch(`/api/v1/maps/tiles/${key}`, { credentials: 'same-origin', headers: { 'X-Requested-With': 'homesm' } })
    .then((r) => {
      if (!r.ok) throw new Error(`map tile ${key}: ${r.status}`);
      return r.arrayBuffer();
    })
    .then((b) => readTile(b));
  // A failed tile is asked for again next time.
  p.catch(() => decoded.delete(key));
  decoded.set(key, p);
  if (decoded.size > KEPT) {
    const oldest = decoded.keys().next().value;
    if (oldest !== undefined) decoded.delete(oldest);
  }
  return p;
}

const ATTRIBUTION: Record<Source, string> = {
  openfreemap:
    '© <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener">OpenStreetMap</a> contributors · <a href="https://openfreemap.org" target="_blank" rel="noopener">OpenFreeMap</a>',
  openstreetmap: '© <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener">OpenStreetMap</a> contributors',
};

type GridCtor = new (options: L.GridLayerOptions) => L.GridLayer;

/** A Leaflet layer whose tiles are canvases painted from vector tiles; in a demo that fetches none, drawn ground (ground.ts). */
export function vectorLayer(source: Source): L.GridLayer {
  const layout = LAYOUT[source];
  const drawn = !!system.peek()?.maps?.drawn;
  const Grid = L.GridLayer.extend({
    createTile(coords: L.Coords, done: L.DoneCallback) {
      const dpr = Math.min(window.devicePixelRatio || 1, 3);
      const canvas = document.createElement('canvas');
      canvas.width = TILE * dpr;
      canvas.height = TILE * dpr;
      const ctx = canvas.getContext('2d');
      if (!ctx) {
        done(new Error('no canvas'), canvas);
        return canvas;
      }
      ctx.scale(dpr, dpr);
      const z = Math.min(coords.z, TILE_ZOOM);
      const n = 2 ** (coords.z - z);
      const count = 2 ** coords.z;
      // The world repeats sideways; below and above it there is nothing.
      const wx = ((coords.x % count) + count) % count;
      if (coords.y < 0 || coords.y >= count) {
        done(undefined, canvas);
        return canvas;
      }
      if (drawn) {
        paintGround(ctx, wx, coords.y, coords.z, TILE);
        // Leaflet knows the tile only once it was given.
        queueMicrotask(() => done(undefined, canvas));
        return canvas;
      }
      const tx = Math.floor(wx / n);
      const ty = Math.floor(coords.y / n);
      const view = { size: TILE, x0: (wx % n) / n, y0: (coords.y % n) / n, side: 1 / n, zoom: coords.z };
      fetchTile(source, z, tx, ty).then(
        (layers) => {
          paintTile(ctx, layers, layout, view, palette(), document.documentElement.lang || 'en');
          done(undefined, canvas);
        },
        (e: unknown) => {
          ctx.fillStyle = palette().land;
          ctx.fillRect(0, 0, TILE, TILE);
          done(e instanceof Error ? e : new Error(String(e)), canvas);
        },
      );
      return canvas;
    },
  }) as unknown as GridCtor;
  return new Grid({ maxZoom: MAX_ZOOM, tileSize: TILE, attribution: drawn ? '' : ATTRIBUTION[source] });
}

/** The map's + and −, whose names Leaflet has in English alone. */
export const zoomButtons = (m: L.Map) => L.control.zoom({ zoomInTitle: t('plan.zoom_in'), zoomOutTitle: t('plan.zoom_out') }).addTo(m);

const PIN_SVG =
  '<svg viewBox="0 0 28 40" width="28" height="40" aria-hidden="true"><path d="M14 1C7 1 1.5 6.4 1.5 13.3 1.5 22.5 14 39 14 39s12.5-16.5 12.5-25.7C26.5 6.4 21 1 14 1z" fill="var(--accent)" stroke="var(--surface)" stroke-width="2"/><circle cx="14" cy="13.5" r="4.6" fill="var(--surface)"/></svg>';

export interface Pin {
  latitude: number;
  longitude: number;
}

export interface MapViewProps {
  /** Where the pin is; without one the map shows the world. */
  pin: Pin | null;
  /** A click or a drag moves the pin and says where to. */
  onPin?: (p: Pin) => void;
  /** The installation's map service. */
  source: Source;
  /** The home's time zone: without a pin the map opens on its area, so a
   * person finds their place from their own region, not from the globe. */
  zone?: string;
  /** A name for screen readers. */
  label: string;
  /** How close the map opens on its pin; 13 when left out. */
  zoom?: number;
  /** A zone's circle drawn under the pin (an event's place in a zone). */
  circle?: (Pin & { radius: number }) | null;
}

/** Coordinates as a pin keeps them: four decimals, about ten metres. */
const round = (v: number) => Math.round(v * 1e4) / 1e4;

export function MapView({ pin, onPin, source, zone, label, zoom = 13, circle }: MapViewProps) {
  const el = useRef<HTMLDivElement>(null);
  const map = useRef<L.Map | null>(null);
  const marker = useRef<L.Marker | null>(null);
  const onPinRef = useRef(onPin);
  onPinRef.current = onPin;

  useEffect(() => {
    if (!el.current) return;
    const area = zone ? ZONE_PLACES[zone] : undefined;
    const m = L.map(el.current, {
      center: pin ? [pin.latitude, pin.longitude] : area ? [area[0], area[1]] : [30, 10],
      zoom: pin ? zoom : (area?.[2] ?? 2),
      maxZoom: MAX_ZOOM,
      worldCopyJump: true,
      // The wheel scrolls the page until the map is taken in hand.
      scrollWheelZoom: false,
      zoomControl: false,
    });
    zoomButtons(m);
    m.on('mousedown focus', () => m.scrollWheelZoom.enable());
    m.on('mouseout blur', () => m.scrollWheelZoom.disable());
    m.attributionControl.setPrefix('<a href="https://leafletjs.com" target="_blank" rel="noopener">Leaflet</a>');
    const layer = vectorLayer(source).addTo(m);
    if (circle) L.circle([circle.latitude, circle.longitude], { radius: circle.radius, className: 'map-zone', interactive: false }).addTo(m);
    m.on('click', (e: L.LeafletMouseEvent) => onPinRef.current?.({ latitude: round(e.latlng.lat), longitude: round(e.latlng.lng) }));
    // Another look, light or dark: the tiles are drawn again in its colours.
    const lookEnds = onLook(() => layer.redraw());
    map.current = m;
    return () => {
      lookEnds();
      m.remove();
      map.current = null;
      marker.current = null;
    };
  }, [source]);

  useEffect(() => {
    const m = map.current;
    if (!m) return;
    if (!pin) {
      marker.current?.remove();
      marker.current = null;
      return;
    }
    const at: L.LatLngExpression = [pin.latitude, pin.longitude];
    if (!marker.current) {
      const mk = L.marker(at, {
        draggable: !!onPinRef.current,
        keyboard: true,
        title: label,
        icon: L.divIcon({ className: 'map-pin', html: PIN_SVG, iconSize: [28, 40], iconAnchor: [14, 39] }),
      }).addTo(m);
      mk.on('dragend', () => {
        const p = mk.getLatLng();
        onPinRef.current?.({ latitude: round(p.lat), longitude: round(p.lng) });
      });
      marker.current = mk;
      if (m.getZoom() < 10) m.setView(at, 13);
    } else {
      marker.current.setLatLng(at);
    }
    if (!m.getBounds().pad(-0.1).contains(at)) m.panTo(at);
  }, [pin?.latitude, pin?.longitude]);

  return <div ref={el} class="map-view" role="application" aria-label={label} />;
}
