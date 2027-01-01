// The home's own things a message links (docs/development/ui.md, "Chat"): a
// card for each below the message's words, and what is chosen to be linked
// above the writing field. A part of its own, loaded when a message first
// holds one; the cards of a device (DeviceCard.tsx), of an event
// (EventCard.tsx) and of a routine, a scene or an automation
// (DocumentCard.tsx) are parts of their own again. The message holds only
// what a thing is and its ids; its name and how it stands now come from what
// the page follows for any page of it (the devices, a device's values, the
// places), so a card is as its own page says and changes with it. An event's
// title and times, and the name of a routine, a scene or an automation, come
// with the message, which is read again when they changed. Pressing a card
// opens the thing where the interface shows it. A thing the reader does not
// see, or that is gone, is a quiet line that leads nowhere and names nothing.
import { useEffect, useState } from 'preact/hooks';
import type { CalendarTopic } from '../calendar/api';
import { deviceIcon, placeIcon } from '../home/model';
import { Icon, type IconName } from '../kit/icons';
import { IconButton, Row } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { KIND_ICON } from '../lists/api';
import { useOverview } from '../lists/todo/store';
import { deviceById, devices, onTopic, placeById, places, reading, useTopics } from '../state/live';
import { t } from '../text/t';
import { chat, type Part } from './api';
import { DOCUMENTS, isDocument } from './documents';
import './links.css';

const DeviceCard = lazyPart(() => import('./DeviceCard').then((m) => m.DeviceCard));
const EventCard = lazyPart(() => import('./EventCard').then((m) => m.EventCard));
const DocumentCard = lazyPart(() => import('./DocumentCard').then((m) => m.DocumentCard));

/** What stands in place of a thing the reader does not see, by what it is. */
const UNSEEN = {
  list: 'chat.thing.no_list',
  device: 'chat.thing.no_device',
  event: 'chat.thing.no_event',
  place: 'chat.thing.no_place',
  routine: 'chat.thing.no_routine',
  scene: 'chat.thing.no_scene',
  rule: 'chat.thing.no_rule',
} as const;
type To = keyof typeof UNSEEN;

function Quiet({ children }: { children: string }) {
  return <p class="chat-quiet chat-thing-gone">{children}</p>;
}

/** One of the home's lists: its kind's icon, its name, how many are left. */
function ListCard({ p }: { p: Part }) {
  useTopics('devices', p.id && `values:${p.id}`);
  const kind = useOverview()?.lists.get(p.id ?? '')?.kind;
  if (!devices.value) return null;
  const d = deviceById.value.get(p.id ?? '');
  const part = d?.parts.find((x) => x.capabilities.some((c) => c.capability === 'list'));
  if (!d || !part) return <Quiet>{t(UNSEEN.list)}</Quiet>;
  const open = reading(d.id, part.id, 'list', 'open').value?.data;
  return (
    <Row
      icon={kind ? KIND_ICON[kind] : 'checklist'}
      title={d.name}
      sub={typeof open !== 'number' ? undefined : open ? t('cal.list_left', { count: open }) : t('list.nothing')}
      href={`/lists/${encodeURIComponent(d.id)}`}
    />
  );
}

/** A room, a floor or a zone: its icon and its name. */
function PlaceCard({ p }: { p: Part }) {
  useTopics('places');
  if (!places.value) return null;
  const x = placeById.value.get(p.id ?? '');
  return x ? <Row icon={placeIcon(x)} title={x.name} href={`/room/${encodeURIComponent(x.id)}`} /> : <Quiet>{t(UNSEEN.place)}</Quiet>;
}

/** A thing the core named to this reader, by what it is. */
function Card({ p }: { p: Part }) {
  if (p.id)
    switch (p.to) {
      case 'list':
        return <ListCard p={p} />;
      case 'device':
        return <DeviceCard p={p} gone={<Quiet>{t(UNSEEN.device)}</Quiet>} />;
      case 'event':
        return <EventCard p={p} />;
      case 'place':
        return <PlaceCard p={p} />;
      case 'routine':
      case 'scene':
      case 'rule':
        return <DocumentCard p={p} />;
    }
  return <Quiet>{p.id || !p.to || !(p.to in UNSEEN) ? (p.alt ?? '') : t(UNSEEN[p.to as To])}</Quiet>;
}

/** What was read of a message's links, and when. The copy of a conversation keeps a message until the message changes, and a new name or time of what it links is no such change. */
interface Read {
  when: number;
  /** The links of the copy, in place of which `is` stands. */
  of: string;
  is: Part[];
}
const reads = new Map<string, Read>();
/** Messages whose links are kept so. */
const READS = 500;
/** After this long without being told of changes, the links are read again when they are drawn. */
const OLD_MS = 60_000;

/** The links as they are now: with one among them whose name comes with the message, the message (`at`: its conversation and its id) is read again when that thing changed. */
function useFresh(refs: Part[], at?: [string, string]): Part[] {
  const [, draw] = useState(0);
  const calendars = refs.flatMap((p) => (p.to === 'event' && p.calendar) || []);
  const documents = refs.filter((p) => p.id && isDocument(p.to));
  const key = at && (calendars.length || documents.length) ? at.join('/') : '';
  // A newer copy of the message takes the place of what was read here.
  const of = JSON.stringify(refs);
  // Whoever sees an automation sees rules.
  useTopics(!!calendars.length && 'calendar', documents.some((p) => p.to === 'rule') && 'rules');
  useEffect(() => {
    if (!key) return;
    let here = true;
    const keep = (is: Part[]) => {
      const r = { when: Date.now(), of, is };
      reads.delete(key);
      reads.set(key, r);
      if (reads.size > READS) reads.delete(reads.keys().next().value!);
      return r;
    };
    const again = () => {
      const r = keep(held()?.is ?? refs);
      chat.message(...at!).then(
        (a) => {
          if (reads.get(key) !== r) return;
          r.is = (a.message.parts ?? []).filter((p) => p.kind === 'ref');
          if (here) draw((n) => n + 1);
        },
        () => {},
      );
    };
    const held = () => {
      const r = reads.get(key);
      return r?.of === of ? r : undefined;
    };
    const old = () => Date.now() - (held()?.when ?? 0) > OLD_MS;
    if (!held()) keep(refs);
    else if (old()) again();
    const follow = (topic: string, changed: (data: unknown) => boolean) =>
      onTopic(topic, (m) => {
        if (m.type === 'changed' ? changed(m.data) : old()) again();
      });
    const offs = [
      follow('calendar', (data) => {
        const d = (data ?? {}) as CalendarTopic;
        return !d.reminder && (!!d.list || !d.calendars || d.calendars.some((c) => calendars.includes(c)));
      }),
      follow('rules', (data) =>
        ((data ?? []) as { type?: string; id?: string; saved?: boolean; removed?: boolean }[]).some((x) => (x.saved || x.removed) && documents.some((p) => p.to === x.type && p.id === x.id)),
      ),
    ];
    return () => {
      here = false;
      offs.forEach((off) => off());
    };
  }, [of, key]);
  const r = key ? reads.get(key) : undefined;
  return r?.of === of ? r.is : refs;
}

/** The things a message links, each a card; one of a kind this version does not know by its `alt`. */
export function Links({ refs, at }: { refs: Part[]; at?: [string, string] }) {
  return (
    <>
      {useFresh(refs, at).map((p, i) => (
        <div class="chat-thing" key={i}>
          <Card p={p} />
        </div>
      ))}
    </>
  );
}

const ICONS: Record<string, IconName> = { list: 'checklist', event: 'calendar', place: 'room' };

function Chosen({ p, drop }: { p: Part; drop: () => void }) {
  const d = p.to === 'device' ? deviceById.value.get(p.id ?? '') : undefined;
  const name = p.alt || deviceById.value.get(p.id ?? '')?.name || t(UNSEEN[p.to as To]);
  return (
    <li class="chat-chosen">
      <Icon name={d ? deviceIcon(d) : isDocument(p.to) ? DOCUMENTS[p.to].icon : (ICONS[p.to ?? ''] ?? 'chip')} size={16} />
      <span class="chat-chosen-name">{name}</span>
      <IconButton icon="x" size="sm" label={t('chat.thing.take_away', { name })} onClick={drop} />
    </li>
  );
}

/** What is chosen to be linked, above the writing field, each to be taken away. */
export function ChosenLinks({ refs, drop }: { refs: Part[]; drop: (p: Part) => void }) {
  return (
    <ul class="chat-chosen-list" aria-label={t('chat.thing.chosen')}>
      {refs.map((p) => (
        <Chosen key={JSON.stringify(p)} p={p} drop={() => drop(p)} />
      ))}
    </ul>
  );
}
