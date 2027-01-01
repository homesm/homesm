// The rain radar over the map (docs/maps.md, "In the browser"): the map's
// own vector tiles with the radar's pictures over them (radarLayer.ts), the
// home's dot where the person may see its place. Loaded only with a view
// that shows the radar.
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import './map.css';
import { useEffect, useRef, useState } from 'preact/hooks';
import { vectorLayer, zoomButtons, type Source } from './MapView';
import { radarLayers, type Area, type RadarLayers } from './radarLayer';
import { onLook } from '../state/look';

/** The radar's pictures are of about 1 km a pixel: closer shows nothing more. */
const MAX_ZOOM = 11;

export type { Area } from './radarLayer';

export interface RadarMapProps {
  /** The map's own source. */
  source: Source;
  bounds: Area;
  /** The pictures' addresses, oldest first. */
  frames: string[];
  /** The picture shown. */
  index: number;
  /** The source's credit, its words and the link to its terms. */
  credit: { text: string; link: string };
  /** The home's place, where the person may see it. */
  home?: { latitude: number; longitude: number } | null;
  /** On a card: the map does not move under a finger. */
  still?: boolean;
  /** On the page: the radar's whole area; else around the home, as close as the radar still fills the view. */
  whole?: boolean;
  label: string;
}

const HOME_SVG = '<svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><circle cx="8" cy="8" r="5.5" fill="var(--accent)" stroke="var(--surface)" stroke-width="2.5"/></svg>';

export function RadarMap({ source, bounds, frames, index, credit, home, still, whole, label }: RadarMapProps) {
  const el = useRef<HTMLDivElement>(null);
  const radar = useRef<RadarLayers | null>(null);
  /** Counts the maps made, so the pictures and the credit go onto each new one. */
  const [made, setMade] = useState(0);
  const areaKey = `${bounds.south},${bounds.west},${bounds.north},${bounds.east}`;

  useEffect(() => {
    if (!el.current) return;
    const box = L.latLngBounds([bounds.south, bounds.west], [bounds.north, bounds.east]);
    const m = L.map(el.current, {
      maxZoom: MAX_ZOOM,
      minZoom: 3,
      zoomControl: false,
      dragging: !still,
      touchZoom: !still,
      doubleClickZoom: !still,
      boxZoom: !still,
      keyboard: !still,
      // The wheel scrolls the page until the map is taken in hand.
      scrollWheelZoom: false,
    });
    if (!still) {
      zoomButtons(m);
      m.on('mousedown focus', () => m.scrollWheelZoom.enable());
      m.on('mouseout blur', () => m.scrollWheelZoom.disable());
    }
    m.attributionControl.setPrefix('<a href="https://leafletjs.com" target="_blank" rel="noopener">Leaflet</a>');
    const base = vectorLayer(source).addTo(m);
    // The view: the radar's whole area; or around the home where the person
    // may see its place, else the area's middle (the home is in the middle
    // half of a WMS source's area), as close as the radar still fills it.
    if (whole) m.fitBounds(box);
    else {
      const fill = m.getBoundsZoom(box, true);
      m.setView(home ? [home.latitude, home.longitude] : box.getCenter(), Math.min(Math.max(Number.isFinite(fill) ? fill : 6, 4), 9));
      m.panInsideBounds(box, { animate: false });
    }
    if (home) {
      L.marker([home.latitude, home.longitude], {
        interactive: false,
        keyboard: false,
        icon: L.divIcon({ className: 'radar-home', html: HOME_SVG, iconSize: [16, 16], iconAnchor: [8, 8] }),
      }).addTo(m);
    }
    radar.current = radarLayers(m, bounds);
    setMade((n) => n + 1);
    const lookEnds = onLook(() => base.redraw());
    return () => {
      lookEnds();
      m.remove();
      radar.current = null;
    };
  }, [source, areaKey, still, whole, home?.latitude, home?.longitude]);

  useEffect(() => {
    radar.current?.credit(credit.text, credit.link);
  }, [made, credit.text, credit.link]);

  useEffect(() => {
    radar.current?.show(frames, index);
  }, [made, index, frames.join('|')]);

  return <div ref={el} class={still ? 'map-view radar-map is-still' : 'map-view radar-map'} role={still ? 'img' : 'application'} aria-label={label} />;
}
