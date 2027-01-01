// The map of people and things (docs/maps.md, "People and places on the
// map"): the home's zones as circles with their names, the home's own in the
// accent colour; each person the asker may see at their latest place, as
// their avatar, with a ring for how accurate it is; cars, trackers and other
// things where they are, by their icons. Tapping one says which; a zone
// being edited is drawn apart, and a tap or a drag moves its middle. Leaflet
// moves and zooms, MapView's painter draws the tiles. On a card (`still`) the
// map does not move under a finger: it keeps the people, the things and the
// home in view by itself, and those at one place side by side. Loaded only by
// a page or a card that shows this map.
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import './map.css';
import './people.css';
import { render } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Colour } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Icon, type IconName } from '../kit/icons';
import { MAX_ZOOM, vectorLayer, zoomButtons, type Source } from './MapView';
import { sideBySide } from './beside';
import { ZONE_PLACES } from './zones';
import { radarLayers, type RadarLayers } from './radarLayer';
import type { RadarOnMap } from '../radar/RainOnMap';
import { onLook } from '../state/look';

export interface Spot {
  latitude: number;
  longitude: number;
}

export interface MapZone extends Spot {
  key: string;
  name: string;
  radius: number;
  icon: IconName;
  home?: boolean;
}

export interface MapMark extends Spot {
  /** A person's id, or a device part's `device/part`. */
  key: string;
  name: string;
  accuracy?: number;
  /** A person: drawn as their avatar. */
  person?: { id: string; colour?: Colour; visitor?: boolean };
  /** A thing: drawn as this icon. */
  icon?: IconName;
  /** An old place: drawn faded. */
  old?: boolean;
}

export interface PeopleMapProps {
  source: Source;
  /** The home's time zone: with nothing to show, the map opens on its area. */
  zone?: string;
  zones: MapZone[];
  marks: MapMark[];
  /** A zone being added or changed. */
  editing?: (Spot & { radius: number }) | null;
  onPick?: (p: Spot) => void;
  onSelect?: (key: string) => void;
  /** The map flies there whenever `n` changes. */
  focus?: (Spot & { n: number }) | null;
  /** Where the map opens, close in, instead of taking in everything on it (an event's place, "Open in maps"). */
  start?: Spot | null;
  label: string;
  class?: string;
  /** The rain radar over the map, while its button is on (radar/RainOnMap.tsx). */
  radar?: RadarOnMap | null;
  /** On a card: nothing is moved, zoomed or tapped on it. */
  still?: boolean;
}

const round = (v: number) => Math.round(v * 1e5) / 1e5;
/** The closest the map shows the rain radar from: its pictures are of about 1 km a pixel. */
const RAIN_ZOOM = 8;
/** A still map's closest view: the streets around. */
const STILL_ZOOM = 15;
/** A still map lower than this, in px, shows no names of places: they would stand on the people. */
const LOW = 160;

/** A marker's picture, drawn by Preact into an element Leaflet places. */
function picture(m: MapMark): HTMLElement {
  const el = document.createElement('div');
  render(
    m.person ? (
      <span class={`map-person${m.old ? ' is-old' : ''}`}>
        <Avatar id={m.person.id} name={m.name} colour={m.person.colour} outline={m.person.visitor} status={false} />
      </span>
    ) : (
      <span class={`map-thing${m.old ? ' is-old' : ''}`}>
        <Icon name={m.icon ?? 'pin'} size={18} />
      </span>
    ),
    el,
  );
  return el;
}

function zoneLabel(z: MapZone): HTMLElement {
  const el = document.createElement('div');
  render(
    <span class={`map-zone-label${z.home ? ' is-home' : ''}`}>
      <Icon name={z.icon} size={14} />
      <span>{z.name}</span>
    </span>,
    el,
  );
  return el;
}

const PIN_SVG =
  '<svg viewBox="0 0 28 40" width="28" height="40" aria-hidden="true"><path d="M14 1C7 1 1.5 6.4 1.5 13.3 1.5 22.5 14 39 14 39s12.5-16.5 12.5-25.7C26.5 6.4 21 1 14 1z" fill="var(--accent)" stroke="var(--surface)" stroke-width="2"/><circle cx="14" cy="13.5" r="4.6" fill="var(--surface)"/></svg>';

export function PeopleMap({ source, zone, zones, marks, editing, onPick, onSelect, focus, start, label, class: cls, radar, still }: PeopleMapProps) {
  const el = useRef<HTMLDivElement>(null);
  const map = useRef<L.Map | null>(null);
  const layers = useRef<{ zones: L.LayerGroup; marks: L.LayerGroup; edit: L.LayerGroup } | null>(null);
  const fitted = useRef(false);
  const onPickRef = useRef(onPick);
  onPickRef.current = onPick;
  const onSelectRef = useRef(onSelect);
  onSelectRef.current = onSelect;
  /** Counts a still map's views: each says anew who stands beside whom. */
  const [viewed, setViewed] = useState(0);

  /** Everything on it in view, with room for the names that stand over the places; a still map's own things: people, things and the home, else every zone. */
  const takeIn = () => {
    const m = map.current;
    if (!m) return;
    const bounds = L.latLngBounds(marks.map((x) => L.latLng(x.latitude, x.longitude)));
    for (const z of zones) if (!still || z.home || !marks.length) bounds.extend(L.latLng(z.latitude, z.longitude).toBounds(z.radius * 2));
    if (!bounds.isValid()) return;
    if (!still) {
      fitted.current = true;
      m.fitBounds(bounds, { padding: [56, 44], maxZoom: 14, animate: false });
      return;
    }
    const { x, y } = m.getSize();
    const low = y < LOW;
    m.getContainer().classList.toggle('is-low', low);
    // Room for half a picture, over it a place's name; under it the credit.
    const top = L.point(Math.min(64, x / 6), low ? 24 : 64);
    const bottom = L.point(top.x, low ? 28 : 36);
    const closest = Math.min(STILL_ZOOM, m.getBoundsZoom(bounds, false, top.add(bottom)));
    // It stays where it is while they are in view and it need not step far closer.
    if (fitted.current && m.getBounds().contains(bounds) && closest - m.getZoom() < 2) return;
    fitted.current = true;
    m.fitBounds(bounds, { paddingTopLeft: top, paddingBottomRight: bottom, maxZoom: STILL_ZOOM, animate: false });
  };
  const takeInRef = useRef(takeIn);
  takeInRef.current = takeIn;

  /** The circle of the zone being edited in view: at first, and when it no longer fits. */
  const showEdited = (z: NonNullable<PeopleMapProps['editing']>) => {
    const m = map.current;
    if (!m) return;
    const b = L.latLng(z.latitude, z.longitude).toBounds(z.radius * 2.6);
    if (!fitted.current || !m.getBounds().contains(b)) m.fitBounds(b, { maxZoom: 16, animate: fitted.current });
    fitted.current = true;
  };
  const openRef = useRef(takeIn);
  openRef.current = () => (editing ? showEdited(editing) : takeIn());

  useEffect(() => {
    if (!el.current) return;
    const area = zone ? ZONE_PLACES[zone] : undefined;
    const m = L.map(el.current, {
      center: start ? [start.latitude, start.longitude] : area ? [area[0], area[1]] : [30, 10],
      zoom: start ? 15 : (area?.[2] ?? 2),
      maxZoom: MAX_ZOOM,
      worldCopyJump: true,
      scrollWheelZoom: false,
      zoomControl: false,
      dragging: !still,
      touchZoom: !still,
      doubleClickZoom: !still,
      boxZoom: !still,
      keyboard: !still,
    });
    let sized: ResizeObserver | undefined;
    if (still) {
      m.on('moveend', () => setViewed((n) => n + 1));
      // A card changes its size with the screen and in the editor.
      m.on('resize', () => {
        fitted.current = false;
        takeInRef.current();
      });
      if (typeof ResizeObserver !== 'undefined') {
        sized = new ResizeObserver(() => m.invalidateSize({ animate: false }));
        sized.observe(el.current);
      }
    } else {
      zoomButtons(m);
      m.on('mousedown focus', () => m.scrollWheelZoom.enable());
      m.on('mouseout blur', () => m.scrollWheelZoom.disable());
    }
    m.attributionControl.setPrefix('<a href="https://leafletjs.com" target="_blank" rel="noopener">Leaflet</a>');
    map.current = m;
    fitted.current = !!start;
    // What is known already is in view before the first tile is asked for: none
    // is fetched for a view nobody sees, and one may be half a megabyte.
    if (!start) openRef.current();
    const tiles = vectorLayer(source).addTo(m);
    m.on('click', (e: L.LeafletMouseEvent) => onPickRef.current?.({ latitude: round(e.latlng.lat), longitude: round(e.latlng.lng) }));
    const lookEnds = onLook(() => tiles.redraw());
    layers.current = { zones: L.layerGroup().addTo(m), marks: L.layerGroup().addTo(m), edit: L.layerGroup().addTo(m) };
    return () => {
      lookEnds();
      sized?.disconnect();
      m.remove();
      map.current = null;
      layers.current = null;
    };
  }, [source]);

  // The zones, as circles with their names at their tops.
  const zonesKey = JSON.stringify(zones);
  useEffect(() => {
    const g = layers.current?.zones;
    if (!g) return;
    g.clearLayers();
    for (const z of zones) {
      const c = L.circle([z.latitude, z.longitude], { radius: z.radius, className: z.home ? 'map-zone is-home' : 'map-zone', interactive: false });
      g.addLayer(c);
      const top = L.latLng(z.latitude + z.radius / 111_195, z.longitude);
      g.addLayer(L.marker(top, { icon: L.divIcon({ className: 'map-zone-mark', html: zoneLabel(z), iconSize: undefined }), interactive: false, keyboard: false }));
    }
  }, [zonesKey]);

  // People and things, each with its accuracy.
  const marksKey = JSON.stringify(marks);
  useEffect(() => {
    const g = layers.current?.marks;
    if (!g) return;
    g.clearLayers();
    const m = map.current;
    const aside = still && m ? sideBySide(marks.map((x) => m.latLngToContainerPoint([x.latitude, x.longitude])), m.getSize().x) : [];
    for (const [i, mk] of marks.entries()) {
      const at: L.LatLngExpression = [mk.latitude, mk.longitude];
      if (mk.accuracy && mk.accuracy > 25) g.addLayer(L.circle(at, { radius: mk.accuracy, className: 'map-accuracy', interactive: false }));
      const size = mk.person ? 36 : 30;
      const marker = L.marker(at, {
        icon: L.divIcon({ className: 'map-mark', html: picture(mk), iconSize: [size, size], iconAnchor: [size / 2 - (aside[i] ?? 0), size / 2] }),
        interactive: !still,
        title: mk.name,
        alt: mk.name,
        keyboard: !still,
        riseOnHover: true,
        zIndexOffset: mk.person ? 1000 : 0,
      });
      marker.on('click', () => onSelectRef.current?.(mk.key));
      g.addLayer(marker);
    }
  }, [marksKey, viewed]);

  // The zone being edited: its circle and a pin to drag.
  const editKey = JSON.stringify(editing ?? null);
  useEffect(() => {
    const g = layers.current?.edit;
    const m = map.current;
    if (!g || !m) return;
    g.clearLayers();
    if (!editing) return;
    const at: L.LatLngExpression = [editing.latitude, editing.longitude];
    g.addLayer(L.circle(at, { radius: editing.radius, className: 'map-zone is-editing', interactive: false }));
    const pin = L.marker(at, {
      draggable: true,
      keyboard: true,
      title: label,
      icon: L.divIcon({ className: 'map-pin', html: PIN_SVG, iconSize: [28, 40], iconAnchor: [14, 39] }),
    });
    pin.on('dragend', () => {
      const p = pin.getLatLng();
      onPickRef.current?.({ latitude: round(p.lat), longitude: round(p.lng) });
    });
    g.addLayer(pin);
    showEdited(editing);
  }, [editKey]);

  // The first time there is something to show, the map takes it all in; a still one keeps it in view.
  useEffect(() => {
    if (still || !fitted.current) takeIn();
  }, [marksKey, zonesKey]);

  useEffect(() => {
    const m = map.current;
    if (!m || !focus) return;
    // Zoom 14 is the tiles' own: their names are drawn at their size.
    m.flyTo([focus.latitude, focus.longitude], Math.max(m.getZoom(), 14), { duration: 0.6 });
  }, [focus?.n]);

  // The rain radar's pictures, on the map that is there now.
  const rain = useRef<{ map: L.Map; area: string; layers: RadarLayers } | null>(null);
  const area = radar ? JSON.stringify(radar.bounds) : '';
  useEffect(() => {
    const m = map.current;
    if (rain.current && (!radar || rain.current.map !== m || rain.current.area !== area)) {
      if (rain.current.map === m) rain.current.layers.remove();
      rain.current = null;
    }
    if (!m || !radar) return;
    if (!rain.current) {
      rain.current = { map: m, area, layers: radarLayers(m, radar.bounds) };
      // Rain is seen from further out than a street: the map steps back to it.
      if (m.getZoom() > RAIN_ZOOM) m.flyTo(m.getCenter(), RAIN_ZOOM, { duration: 0.6 });
    }
    rain.current.layers.credit(radar.credit.text, radar.credit.link);
    rain.current.layers.show(radar.frames, radar.index);
  }, [area, radar?.frames.join('|'), radar?.index, radar?.credit.text, source]);

  return <div ref={el} class={`map-view people-map${still ? ' is-still' : ''}${cls ? ` ${cls}` : ''}`} role={still ? 'img' : 'application'} aria-label={label} />;
}
