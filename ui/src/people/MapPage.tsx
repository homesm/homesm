// The map (/people/map), under People: where the household and their
// things are now (docs/contracts/api.md, "Zones and the map"). The map
// shows the home's zones as circles, each person the asker may see at their
// latest place and the cars and trackers the asker may see; beside it on a
// wide screen, under it on a phone, the people with where they are in words
// ("At Work since 8:02"), the things, the places (zones) and, for the
// signed-in person, whether their own phone shares where they are. Someone
// who may configure the home adds and changes places here. An event's
// sheet opens it on its place ("Open in maps", `?at=lat,lon&name=`), with
// a pin and a card "From the calendar" naming the place and where it is.
// A wall panel's own person is no one on the map. Nothing of it is
// kept in the browser; the hub keeps only the latest place of each, in
// memory. A chunk of its own, with Leaflet in one of its own.
import { useEffect, useState } from 'preact/hooks';
import { useSearch } from 'wouter-preact';
import type { HouseholdPerson } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Icon, type IconName } from '../kit/icons';
import { Button, Card, IconButton, PageHead, Spinner } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { deviceById, deviceIcon } from '../home/model';
import { sourceOf } from '../map/lazy';
import type { RadarOnMap } from '../radar/RainOnMap';
import { useTopics } from '../state/live';
import { household, loadHousehold, usePresence } from '../state/presence';
import { loadPeople, may, people, session, system } from '../state/system';
import { compare, relative, time } from '../text/format';
import { deviceName } from '../text/names';
import { t } from '../text/t';
import { OwnPlaceCard } from './MapCard';
import { stateText } from './words';
import { circles, homeName, isOld, marks, whereText } from './onmap';
import { distanceText, loadZones, mapNow, useMapKnown, zoneIcon, zones, type MapDevice, type MapPerson, type Zone } from './whereabouts';
import { ZoneSheet } from './ZoneSheet';
import '../styles/pages.css';
import '../styles/people.css';
import './map-page.css';

const readMap = () => import('../map/PeopleMap').then((m) => m.PeopleMap);
const PeopleMap = lazyPart(readMap);
const RainOnMap = lazyPart(() => import('../radar/RainOnMap').then((m) => m.RainOnMap));

/** "as of 8:02", or "2 hours ago" when it is not today's; nothing for a place of the last minutes. */
const saidText = (at: string) => (isOld(at) ? t('onmap.said_at', { when: Date.now() - Date.parse(at) < 12 * 3600_000 ? time(at) : relative(at) }) : null);

export function MapPage() {
  usePresence();
  useTopics('map', 'devices');
  const [focus, setFocus] = useState<{ latitude: number; longitude: number; n: number } | null>(null);
  // A place an event's sheet opened the map on ("Open in maps"): `?at=lat,lon&name=`.
  const q = new URLSearchParams(useSearch());
  const at = (q.get('at') ?? '').split(',').map(Number);
  const pinned = at.length === 2 && at.every(Number.isFinite) ? { latitude: at[0]!, longitude: at[1]! } : null;
  const [editing, setEditing] = useState<Zone | 'new' | 'home' | null>(null);
  // The rain radar over the map, while its button is on.
  const [rain, setRain] = useState(false);
  const [radar, setRadar] = useState<RadarOnMap | null>(null);
  useEffect(() => {
    void loadZones(true);
    void loadHousehold();
    void loadPeople();
    // Its code comes meanwhile; the map itself says when it cannot.
    readMap().catch(() => undefined);
  }, []);
  const known = useMapKnown();
  const z = zones.value;
  const now = mapNow.value;

  const me = session.value?.person.id;
  const seen = household.value?.people ?? [];
  const show = (p: { latitude: number; longitude: number }) => setFocus({ latitude: p.latitude, longitude: p.longitude, n: (focus?.n ?? 0) + 1 });
  const select = (key: string) => document.getElementById(`on-map-${key.replace(/\//g, '-')}`)?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
  const configure = may('configure');
  // A wall panel's own person is no one who is somewhere.
  const panels = new Set((people.value ?? []).filter((p) => p.panel).map((p) => p.id));
  const listed = seen.filter((p) => !panels.has(p.id)).sort((a, b) => (a.id === me ? -1 : b.id === me ? 1 : compare(a.name, b.name)));
  const pinName = q.get('name') || t('onmap.from_calendar');
  return (
    <div class="page map-page">
      <PageHead title={t('onmap.title')} back="/people" sub={t('onmap.intro')} />
      <div class="map-layout">
        <div class="map-main">
          {known || pinned ? (
            <PeopleMap
              source={sourceOf(system.value?.maps?.source)}
              zone={system.value?.time_zone}
              zones={circles()}
              marks={[...(pinned ? [{ key: 'at', name: pinName, icon: 'pin' as IconName, ...pinned }] : []), ...marks(now)]}
              focus={focus}
              start={pinned}
              onSelect={select}
              label={t('onmap.label')}
              radar={rain ? radar : null}
            />
          ) : (
            <Spinner label={t('common.loading')} />
          )}
          <div class="map-rain">
            <Button size="sm" variant={rain ? 'primary' : 'secondary'} icon="rain" aria-pressed={rain} onClick={() => setRain(!rain)}>
              {t('radar.on_map')}
            </Button>
            {rain && <RainOnMap onLayer={setRadar} />}
          </div>
          {z && !z.home && <p class="small muted">{t('onmap.home_no_place')}</p>}
          {!pinned && now && !now.people.length && !now.devices.length && <p class="small muted">{t('onmap.nothing')}</p>}
        </div>
        <div class="map-side stack">
          {pinned && (
            <Card title={t('onmap.from_calendar')}>
              <div class="list">
                <div class="row" id="on-map-at">
                  <span class="row-icon">
                    <Icon name="pin" size={18} />
                  </span>
                  <span class="row-text">
                    <span class="row-title">{pinName}</span>
                    {whereText(pinned) && <span class="row-sub">{whereText(pinned)}</span>}
                  </span>
                  <span class="row-end">
                    <IconButton size="sm" icon="map" label={t('onmap.show', { name: pinName })} onClick={() => show(pinned)} />
                  </span>
                </div>
              </div>
            </Card>
          )}
          {(!household.value || listed.length > 0) && (
            <Card title={t('onmap.people')}>
              {!household.value && <Spinner />}
              <div class="list">
                {listed.map((p) => {
                  const at = now?.people.find((x) => x.id === p.id);
                  return <PersonPlace key={p.id} p={p} at={at} onShow={show} />;
                })}
              </div>
            </Card>
          )}
          {!!now?.devices.length && (
            <Card title={t('onmap.things')}>
              <div class="list">
                {now.devices.map((d) => (
                  <ThingPlace key={`${d.device}/${d.part}`} d={d} onShow={show} />
                ))}
              </div>
            </Card>
          )}
          {me && <OwnPlaceCard person={me} />}
          {z && (configure || z.zones.length > 0) && (
            <Card
              title={t('onmap.places')}
              actions={
                configure && (
                  <Button size="sm" icon="plus" onClick={() => setEditing('new')}>
                    {t('onmap.add_place')}
                  </Button>
                )
              }
            >
              <p class="small muted">{t('onmap.places_intro')}</p>
              <div class="list">
                {z.home && (
                  <PlaceRow icon="home" name={homeName()} radius={z.home_radius} onEdit={configure ? () => setEditing('home') : undefined} onShow={() => show(z.home!)} />
                )}
                {z.zones.map((x) => (
                  <PlaceRow key={x.id} icon={zoneIcon(x)} name={x.name} radius={x.radius} onEdit={configure ? () => setEditing(x) : undefined} onShow={() => show(x)} />
                ))}
              </div>
            </Card>
          )}
        </div>
      </div>
      {editing && z && <ZoneSheet zones={z} which={editing} onClose={() => setEditing(null)} />}
    </div>
  );
}

function PersonPlace({ p, at, onShow }: { p: Pick<HouseholdPerson, 'id' | 'name' | 'colour' | 'role' | 'presence'>; at?: MapPerson; onShow: (x: MapPerson) => void }) {
  const where = at ? whereText(at) : null;
  const state = stateText(p.presence);
  const sub = [state, at && p.presence?.state !== 'home' && !p.presence?.zone ? where : null, at ? saidText(at.at) : null].filter(Boolean).join(' · ');
  return (
    <div class="row" id={`on-map-${p.id}`}>
      <span class="row-icon map-row-avatar">
        <Avatar id={p.id} name={p.name} colour={p.colour} size="sm" outline={p.role === 'visitor'} />
      </span>
      <span class="row-text">
        <span class="row-title">{p.name}</span>
        <span class="row-sub">{sub}</span>
      </span>
      {at && (
        <span class="row-end">
          <IconButton size="sm" icon="map" label={t('onmap.show', { name: p.name })} onClick={() => onShow(at)} />
        </span>
      )}
    </div>
  );
}


function ThingPlace({ d, onShow }: { d: MapDevice; onShow: (x: MapDevice) => void }) {
  const dev = deviceById.value.get(d.device);
  const name = dev ? deviceName(dev) : d.device;
  return (
    <div class="row" id={`on-map-${d.device}-${d.part}`}>
      <span class="row-icon">
        <Icon name={dev ? deviceIcon(dev) : 'pin'} size={18} />
      </span>
      <span class="row-text">
        <span class="row-title">{name}</span>
        <span class="row-sub">{[whereText(d), saidText(d.at)].filter(Boolean).join(' · ')}</span>
      </span>
      <span class="row-end">
        <IconButton size="sm" icon="map" label={t('onmap.show', { name })} onClick={() => onShow(d)} />
      </span>
    </div>
  );
}

function PlaceRow({ icon, name, radius, onEdit, onShow }: { icon: IconName; name: string; radius: number; onEdit?: () => void; onShow: () => void }) {
  return (
    <div class="row">
      <span class="row-icon">
        <Icon name={icon} size={18} />
      </span>
      <span class="row-text">
        <span class="row-title">{name}</span>
        <span class="row-sub">{t('zones.within', { distance: distanceText(radius) })}</span>
      </span>
      <span class="row-end cluster">
        <IconButton size="sm" icon="map" label={t('onmap.show', { name })} onClick={onShow} />
        {onEdit && <IconButton size="sm" icon="pencil" label={t('zones.edit', { name })} onClick={onEdit} />}
      </span>
    </div>
  );
}
