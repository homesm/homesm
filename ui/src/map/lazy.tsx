// The map, loaded only by a page that shows one (Leaflet with it).
import { lazyPart } from '../kit/lazy';
import type { Source } from './MapView';

export const LazyMap = lazyPart(() => import('./MapView').then((m) => m.MapView));

export type { Pin, Source } from './MapView';

/** The installation's map service, from `System.maps.source`. */
export const sourceOf = (source: string | undefined): Source => (source === 'openstreetmap' ? 'openstreetmap' : 'openfreemap');
