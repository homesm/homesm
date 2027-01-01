// The rain radar's pictures as layers of a Leaflet map (docs/maps.md, "In
// the browser"): each picture an image layer stretched over the radar's
// area, the one shown at full strength and the others hidden, swapped at once
// when the new one has loaded. A picture is loaded when first shown, and the
// next one with it, so a map that does not play fetches only the newest. Any
// map can carry it: the radar's own (RadarMap.tsx) or another page's.
import L from 'leaflet';
import './radar.css';

/** How strongly the radar covers the map. */
const OPACITY = 0.78;

export interface Area {
  south: number;
  west: number;
  north: number;
  east: number;
}

export interface RadarLayers {
  /** Shows one of the pictures (their addresses, oldest first); those no longer listed go. */
  show(frames: string[], index: number): void;
  /** The source's credit, on the map with the others; replaces the one before. */
  credit(text: string, link: string): void;
  /** Takes the pictures and the credit off the map. */
  remove(): void;
}

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

export function radarLayers(map: L.Map, area: Area): RadarLayers {
  const box = L.latLngBounds([area.south, area.west], [area.north, area.east]);
  const layers = new Map<string, L.ImageOverlay>();
  let shown: L.ImageOverlay | null = null;
  let said: string | null = null;
  const layerOf = (url: string) => {
    let l = layers.get(url);
    if (!l) {
      l = L.imageOverlay(url, box, { opacity: 0, interactive: false, className: 'radar-frame', alt: '' }).addTo(map);
      layers.set(url, l);
    }
    return l;
  };
  return {
    show(frames, index) {
      for (const [url, l] of layers) {
        if (!frames.includes(url)) {
          l.remove();
          layers.delete(url);
          if (shown === l) shown = null;
        }
      }
      const url = frames[index];
      if (!url) return;
      const next = layerOf(url);
      // The next picture starts loading now, so playing waits less.
      const after = frames[index + 1];
      if (after) layerOf(after);
      const before = shown;
      const swap = () => {
        next.setOpacity(OPACITY);
        if (before && before !== next) before.setOpacity(0);
        shown = next;
      };
      const img = next.getElement();
      if (!img || img.complete) swap();
      else {
        img.addEventListener('load', swap, { once: true });
        img.addEventListener('error', swap, { once: true });
      }
    },
    credit(text, link) {
      if (said) map.attributionControl?.removeAttribution(said);
      said = `<a href="${esc(link)}" target="_blank" rel="noopener">${esc(text)}</a>`;
      map.attributionControl?.addAttribution(said);
    },
    remove() {
      for (const l of layers.values()) l.remove();
      layers.clear();
      shown = null;
      if (said) map.attributionControl?.removeAttribution(said);
      said = null;
    },
  };
}
