// What the people's screens say about presence, shared by the sheet "Who is
// home", the People page and a person's page: a state in words ("Home since
// 17:42"), a role ("Lives here", "Visits · Tuesdays 9–12"), what decided it,
// a source's live state ("on the home network now", "last heard 8:10"), how
// long leaving takes with it, and a person's row with their avatar.
import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, HouseholdPerson, Person, Presence, PresenceBy, PresenceSettings, Reading } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { deviceById } from '../home/model';
import { hoursText } from '../pages/access';
import { reading, useTopics } from '../state/live';
import { mayOpen } from '../state/presence';
import { people } from '../state/system';
import { isoSeconds, relative, sinceWhen } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import { distanceText, metres, zoneName, zones } from './whereabouts';

/** A person's state in words: "Home since 17:42", "Asleep since 23:10", "At Work since 8:02", "Away since 8:10", "Not known". */
export function stateText(pr: Presence | undefined): string {
  if (!pr || pr.state === 'unknown') return t('presence.state_unknown');
  if (pr.state === 'home' && pr.asleep) return pr.asleep_since ? t('presence.asleep_since', { when: sinceWhen(pr.asleep_since) }) : t('presence.asleep');
  if (pr.state === 'home') return pr.since ? t('presence.home_since', { when: sinceWhen(pr.since) }) : t('presence.home');
  const place = zoneName(pr.zone);
  if (place) return pr.zone_since ? t('presence.at_zone_since', { place, when: sinceWhen(pr.zone_since) }) : t('presence.at_zone', { place });
  return pr.since ? t('presence.away_since', { when: sinceWhen(pr.since) }) : t('presence.away');
}

/** The group a person is listed under in the sheet. */
export type Group = 'home' | 'asleep' | 'away' | 'unknown';
export const groupOf = (pr: Presence | undefined): Group => (!pr || pr.state === 'unknown' ? 'unknown' : pr.state === 'home' ? (pr.asleep ? 'asleep' : 'home') : 'away');

/** "Lives here", "Visits", "Visits · Tuesdays 9–12", "Not tracked". */
export function roleText(p: Pick<Person, 'role' | 'tracking' | 'rights' | 'effective'>): string {
  if (p.tracking === false) return t('presence.not_tracked');
  if (p.role === 'visitor') {
    const h = hoursText((p.effective ?? p.rights)?.valid);
    return h ? `${t('presence.visits')} · ${h}` : t('presence.visits');
  }
  return t('presence.lives_here');
}

/** A person's name by id, as far as the asker sees them. */
export const nameOf = (id: string | undefined) => (id ? (people.value ?? []).find((p) => p.id === id)?.name : undefined);

/** A device part with `presence`: the device, and its reading of `present`. */
export interface Source {
  device: string;
  part: string;
}

const sourceReading = (s: Source): Reading | undefined => reading(s.device, s.part, 'presence', 'present').value;

/** A source's name, from its device. */
export function sourceName(s: Source): string {
  const d = deviceById.value.get(s.device);
  const p = d?.parts.find((x) => x.id === s.part);
  return d && p ? partName(d, p) : (d?.name ?? t('presence.source_gone'));
}

const isPhone = (d: Device | undefined) => d?.kind === 'phone' || d?.module === 'phones';

/** A source with a place on the map (a tracker, a car): its latitude and longitude now. */
function placeOf(s: Source): { latitude: number; longitude: number; at: string; fresh: boolean } | null {
  for (const cap of ['location', 'vehicle']) {
    const a = reading(s.device, s.part, cap, 'latitude').value;
    const b = reading(s.device, s.part, cap, 'longitude').value;
    if (typeof a?.data === 'number' && typeof b?.data === 'number') return { latitude: a.data, longitude: b.data, at: a.at, fresh: a.quality === 'fresh' };
  }
  return null;
}

/** Whether a source says where it is on the map rather than whether it is near. */
export const isPlaceSource = (s: Source) => {
  const d = deviceById.value.get(s.device);
  return !!d?.parts.find((p) => p.id === s.part)?.capabilities.some((c) => c.capability === 'location' || c.capability === 'vehicle');
};

/** How long a source takes to say someone has gone, in minutes: a phone 10, a Bluetooth tag 2, a place none. */
export function holdMinutes(s: Source): number {
  if (isPlaceSource(s)) return 0;
  const d = deviceById.value.get(s.device);
  if (isPhone(d)) return 10;
  if (d?.module === 'bluetooth' || d?.kind === 'tag') return 2;
  return 0;
}

/** A source's live state: "on the home network now", "heard now", "last seen 8:10", "not known". */
export function sourceState(s: Source): { text: string; here?: boolean } {
  if (isPlaceSource(s)) {
    const at = placeOf(s);
    if (!at || !at.fresh) return { text: t('presence.source_place_unknown') };
    const home = zones.value?.home;
    if (!home) return { text: t('presence.source_place_known', { when: sinceWhen(at.at) }) };
    const m = metres(home, at);
    if (m <= (zones.value?.home_radius ?? 100)) return { text: t('presence.source_place_home'), here: true };
    return { text: t('presence.source_place_away', { distance: distanceText(m) }), here: false };
  }
  const r = sourceReading(s);
  const phone = isPhone(deviceById.value.get(s.device));
  if (!r || r.quality === 'unknown' || r.quality === 'unavailable' || r.data === undefined) return { text: r?.at ? t('presence.source_unknown_since', { when: sinceWhen(r.at) }) : t('presence.source_unknown') };
  if (r.data === true) return { text: phone ? t('presence.source_phone_here') : t('presence.source_tag_here'), here: true };
  return { text: phone ? t('presence.source_phone_gone', { when: sinceWhen(r.at) }) : t('presence.source_tag_gone', { when: sinceWhen(r.at) }), here: false };
}

/** How many whole days a source has not seen its person: its `present` is false or not known, last reported that long ago. */
export function daysUnseen(s: Source, now = Date.now()): number {
  const r = sourceReading(s);
  if (!r?.at || r.data === true) return 0;
  return Math.floor((now - Date.parse(r.at)) / 86400_000);
}

/** What decided a presence: "Amy's iPhone on the home network", "School bag tag no longer heard", "set by Bo", "set by hand", "set by a rule". `here` is whether it made the person home (or awake) rather than away. */
export function byText(by: PresenceBy | undefined, subject: string, here = true): string {
  if (!by) return '';
  if (by.kind === 'source' && by.device) {
    const s = { device: by.device, part: by.part ?? 'main' };
    if (isPlaceSource(s)) return t(here ? 'presence.by_place' : 'presence.by_place_gone', { source: sourceName(s) });
    const phone = isPhone(deviceById.value.get(by.device));
    if (here) return t(phone ? 'presence.by_phone' : 'presence.by_tag', { source: sourceName(s) });
    return t(phone ? 'presence.by_phone_gone' : 'presence.by_tag_gone', { source: sourceName(s) });
  }
  if (by.kind === 'location') return t('presence.by_location');
  if (by.kind === 'rule') return t('presence.by_rule');
  if (by.person && by.person !== subject) return t('presence.by_person', { name: nameOf(by.person) ?? t('presence.someone') });
  return t('presence.by_hand');
}

/** "HomeSM notices that Amy left about 12 minutes after she goes", from the longest hold of the sources and the leave delay. */
export function leavingText(name: string, own: boolean, sources: Source[], delay: string): string {
  const hold = Math.max(0, ...sources.map(holdMinutes));
  const minutes = Math.round(hold + Math.max(0, isoSeconds(delay) || 0) / 60);
  if (own) return minutes > 0 ? t('presence.leaving_takes_you', { count: minutes }) : t('presence.leaving_at_once_you');
  return minutes > 0 ? t('presence.leaving_takes', { name, count: minutes }) : t('presence.leaving_at_once', { name });
}

/** "Active now", "Last active 2 hours ago", "Never signed in", for the person and administrators. */
export function activeText(p: Person): string | null {
  if (p.sign_in === false) return t('presence.no_sign_in');
  if (!p.active) return null;
  if (p.active.now) return t('presence.active_now');
  return p.active.last ? t('presence.active_last', { when: relative(p.active.last) }) : t('presence.never_active');
}

/** The presence settings of these people, read for the asker (themselves, or anyone for an administrator), and the values of their sources. */
export function useSettings(ids: string[]): Map<string, PresenceSettings> {
  const [got, setGot] = useState<Map<string, PresenceSettings>>(new Map());
  const key = ids.join(',');
  useEffect(() => {
    let live = true;
    void Promise.all(ids.map((id) => api.presenceSettings(id).then((s) => [id, s] as const, () => null))).then((list) => {
      if (live) setGot(new Map(list.filter((x): x is readonly [string, PresenceSettings] => !!x)));
    });
    return () => {
      live = false;
    };
  }, [key]);
  useTopics(...[...new Set([...got.values()].flatMap((s) => s.sources.map((x) => `values:${x.device}`)))]);
  return got;
}

/** A person in a list: the avatar, the name, a line under it, and a link to their page for those who may see it. */
export function PersonRow({ p, sub, end, faded }: { p: Pick<HouseholdPerson, 'id' | 'name' | 'colour' | 'role'>; sub?: ComponentChildren; end?: ComponentChildren; faded?: boolean }) {
  const inner = (
    <>
      <Avatar id={p.id} name={p.name} colour={p.colour} outline={p.role === 'visitor'} faded={faded} />
      <span class="row-text">
        <span class="row-title">{p.name}</span>
        {sub && <span class="row-sub">{sub}</span>}
      </span>
      {end && <span class="row-end">{end}</span>}
    </>
  );
  if (mayOpen(p.id) && !end)
    return (
      <Link href={`/people/${p.id}`} class={cx('row', 'row-link', 'person-row')}>
        {inner}
        <Icon name="right" size={16} class="row-chevron" />
      </Link>
    );
  return <div class="row person-row">{inner}</div>;
}
