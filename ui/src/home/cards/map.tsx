// The map card, a chunk of its own loaded with the first one shown, Leaflet
// in the map's (docs/maps.md, "In the browser"): where the household and
// their things are now, as whoever looks may see them, over a map that stays
// still and keeps everyone in view. It follows the topic `map`. A tap opens
// the page Map, but on a wall panel, which shows no other page. With no home
// place and nobody on the map it says so, small.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { Icon } from '../../kit/icons';
import { sourceOf } from '../../map/lazy';
import { PeopleMap } from '../../map/PeopleMap';
import { circles, marks, OLD_MS, whereText } from '../../people/onmap';
import { loadZones, mapNow, type MapNow, useMapKnown } from '../../people/whereabouts';
import { useTopics } from '../../state/live';
import { panel } from '../../state/panel';
import { loadHousehold, usePresence } from '../../state/presence';
import { loadPeople, system } from '../../state/system';
import { t } from '../../text/t';
import { Frame, type CardProps } from './frame';
import '../../radar/radar.css';

/** Draws again when the next place turns old, as no message says it. */
function useAging(now: MapNow | null) {
  const [, again] = useState(0);
  const next = Math.min(...[...(now?.people ?? []), ...(now?.devices ?? [])].map((x) => Date.parse(x.at) + OLD_MS + 1000).filter((x) => x > Date.now()));
  useEffect(() => {
    if (!Number.isFinite(next)) return;
    const timer = setTimeout(() => again((n) => n + 1), next - Date.now());
    return () => clearTimeout(timer);
  }, [next]);
}

export function MapCard({ card }: CardProps<'map'>) {
  const [, go] = useLocation();
  usePresence();
  useTopics('map', 'devices');
  useEffect(() => {
    void loadZones();
    void loadHousehold();
    void loadPeople();
  }, []);
  const now = mapNow.value;
  useAging(now);
  const known = useMapKnown();
  const name = card.name || t('onmap.title');
  const href = panel.value ? undefined : '/people/map';
  const places = circles();
  const all = marks(now);
  if (!known || (!all.length && !places.some((x) => x.home))) return <Frame icon="map" name={name} state={known && now ? t('onmap.nobody_yet') : t('common.loading')} href={href} />;
  const said = [...(now?.people ?? []), ...(now?.devices ?? [])].flatMap((p) => {
    const key = 'id' in p ? p.id : `${p.device}/${p.part}`;
    const who = all.find((m) => m.key === key)?.name;
    return who ? [[who, whereText(p)].filter(Boolean).join(': ')] : [];
  });
  const head = (
    <>
      <Icon name="map" size={18} />
      <span>{name}</span>
    </>
  );
  return (
    <div
      class="tile card radar-card"
      onClick={(e) => {
        // The credit's links open the map's terms.
        if (href && !(e.target as HTMLElement).closest('a, button')) go(href);
      }}
    >
      <PeopleMap still source={sourceOf(system.value?.maps?.source)} zone={system.value?.time_zone} zones={places} marks={all} label={[t('onmap.label'), ...said].join('. ')} />
      <div class="radar-card-head">
        {href ? (
          <button type="button" class="radar-card-name" onClick={() => go(href)}>
            {head}
          </button>
        ) : (
          <span class="radar-card-name">{head}</span>
        )}
      </div>
    </div>
  );
}
