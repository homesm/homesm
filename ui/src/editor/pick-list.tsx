// A list of devices' parts or values, as a blank opens it (`pick({ kind:
// 'list' })` with choices of devices): every device once, in its room, with
// everything that can be chosen of it right under it, the technical values
// last and quieter. Values can instead be listed by kind ("Temperature", "On
// or off"), each with the devices that have it. A room filter and the search
// work in both. Other choices (groups, words) are listed as they come. While
// energy is off in the home, the home's Energy device says that a rule on its
// values does not fire until energy is turned on. Its own chunk, loaded with
// the first such list.
import { signal } from '@preact/signals';
import { useEffect, useId, useMemo, useRef, useState } from 'preact/hooks';
import type { Device } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Segmented, SelectField, TextField, cx, type Option } from '../kit/kit';
import { deviceIcon, floorGroups, placeName, sensorValues, within } from '../home/model';
import { capabilities, energyOn } from '../state/system';
import { compare } from '../text/format';
import { capName, deviceName, partOwnName, valueName } from '../text/names';
import { t, tx } from '../text/t';
import type { Choice, ChoiceOf } from './home';
import { isOn, PlainList } from './pick';
import './pick-list.css';

type View = 'device' | 'kind';
/** How values are listed: kept while the editor is open. */
const view = signal<View>('device');

/** Kinds of value that read as one: a helper's "on" is on or off too. */
const KIND_AS: Record<string, string> = { flag: 'onoff' };
/** The everyday kinds, first and in this order; the others follow by name, the technical ones last. */
const EVERYDAY = ['onoff', 'occupancy', 'contact', 'temperature_measurement', 'humidity_measurement', 'illuminance_measurement', 'water_leak', 'smoke', 'carbon_monoxide', 'level', 'power_measurement', 'energy_meter'];

const kindTitle = (k: string) => tx(`ed.vkind.${k}`, capName(k));
const roomName = (d: Device) => placeName(d.place) || t('device.no_room');

/** A choice of a device's part or value, with what the list shows and filters by. */
interface Entry {
  c: Choice;
  /** Its place in the list it came in. */
  n: number;
  of: ChoiceOf;
  dev: string;
  /** The part's own name, empty for the device itself. */
  part: string;
  /** The value's name, empty for a part. */
  what: string;
  /** The kind of value, empty for a part. */
  kind: string;
  /** Of a capability the catalogue keeps out of the way (`category`: battery, signal, network link, program): last and quieter. */
  technical: boolean;
  /** Whether the kind has several values, so that its name alone does not say which ("Battery level", "Battery low"). */
  several: boolean;
  partAt: number;
  /** On or off first, then the device's main reading, the others, the technical ones last. */
  tier: number;
  /** What the search reads, in small letters. */
  text: string;
}

interface Row {
  device: Device;
  entries: Entry[];
}

function entryOf(c: Choice, n: number, of: ChoiceOf): Entry {
  const { device, part, capability: cap, value } = of;
  const kind = cap ? (KIND_AS[cap] ?? cap) : '';
  const def = cap ? capabilities.value.get(cap) : undefined;
  const technical = !!def?.category;
  const main = sensorValues(part)[0];
  const tier = !cap ? 0 : technical ? 3 : kind === 'onoff' ? 0 : main?.[0] === cap && main[1] === value ? 1 : 2;
  return {
    c,
    n,
    of,
    dev: deviceName(device),
    part: partOwnName(device, part),
    what: cap && value ? valueName(cap, value) : '',
    kind,
    technical,
    several: (def?.values?.length ?? 0) > 1,
    partAt: device.parts.indexOf(part),
    tier,
    text: [c.label, c.sub, roomName(device), kind && kindTitle(kind)].join(' ').toLocaleLowerCase(),
  };
}

/** The choices of devices, and the others before and after them. */
function split(items: Choice[]) {
  const lead: Choice[] = [];
  const tail: Choice[] = [];
  const entries: Entry[] = [];
  items.forEach((c, n) => {
    if (c.of) entries.push(entryOf(c, n, c.of));
    else (entries.length ? tail : lead).push(c);
  });
  return { lead, tail, entries };
}

/** Rooms in the home's order: by floor, as the rooms page has them. */
function roomRank(): Map<string, number> {
  const m = new Map<string, number>();
  for (const g of floorGroups.value) {
    if (g.floor) m.set(g.floor.id, m.size);
    for (const r of g.rooms) m.set(r.id, m.size);
  }
  return m;
}

const byOrder = (a: Entry, b: Entry) => a.partAt - b.partAt || a.tier - b.tier || a.n - b.n;

/** Every device once, with its choices in order; by room, then by name. */
function rowsOf(list: Entry[], rank: Map<string, number>): Row[] {
  const m = new Map<string, Row>();
  for (const e of list) {
    let r = m.get(e.of.device.id);
    if (!r) m.set(e.of.device.id, (r = { device: e.of.device, entries: [] }));
    r.entries.push(e);
  }
  const at = (d: Device) => (d.place ? (rank.get(d.place) ?? 1e6) : 1e7);
  const rows = [...m.values()];
  for (const r of rows) r.entries.sort(byOrder);
  return rows.sort((a, b) => at(a.device) - at(b.device) || compare(roomName(a.device), roomName(b.device)) || compare(a.entries[0]!.dev, b.entries[0]!.dev));
}

/** "All rooms" and the rooms that have something to choose, by floor; a floor of several rooms also as a whole. */
function roomOptions(entries: Entry[]): Option[] {
  const used = new Set<string>();
  for (const e of entries) if (e.of.device.place) used.add(e.of.device.place);
  const out: Option[] = [{ value: '', label: t('ed.pick_all_rooms') }];
  const seen = new Set<string>();
  for (const g of floorGroups.value) {
    const rooms = g.rooms.filter((r) => used.has(r.id));
    if (g.floor && (rooms.length > 1 || used.has(g.floor.id))) out.push({ value: g.floor.id, label: t('ed.pick_floor', { name: g.floor.name }), group: g.floor.name });
    for (const r of rooms) out.push({ value: r.id, label: r.name, group: g.floor?.name });
    if (g.floor) seen.add(g.floor.id);
    for (const r of g.rooms) seen.add(r.id);
  }
  for (const id of used) if (!seen.has(id)) out.push({ value: id, label: placeName(id) || id });
  return out;
}

type Line = { label: string; chips: [Entry, string][] };

/**
 * A device's choices as lines of chips: its values part by part (the part's
 * name above them when it has several); its parts, or the values of one
 * kind, on one line, each named by its part when there are several.
 */
function linesOf(entries: Entry[], byKind: boolean): Line[] {
  const parts = new Map<string, Entry[]>();
  for (const e of entries) {
    const list = parts.get(e.of.part.id);
    if (list) list.push(e);
    else parts.set(e.of.part.id, [e]);
  }
  const several = parts.size > 1;
  if (byKind || entries.every((e) => !e.what))
    return [{ label: '', chips: entries.map((e) => [e, several ? [e.part || e.dev, e.several ? e.what : ''].filter(Boolean).join(' · ') : e.what || e.part || e.dev]) }];
  return [...parts.values()].map((list) => ({ label: several ? list[0]!.part : '', chips: list.map((e) => [e, e.what]) }));
}

function DeviceRow({ row, kind, showRoom, cur, onPick }: { row: Row; kind?: string; showRoom: boolean; cur: string; onPick: (c: Choice) => void }) {
  const id = useId();
  const { device, entries } = row;
  const room = showRoom ? roomName(device) : '';
  const first = entries[0]!;
  // The home's Energy device while energy is off: its values are unknown, and a rule on them does not fire.
  const off = device.module === 'energy' && !energyOn.value ? t('ed.energy_off') : '';
  // One choice: the device itself is it, with what it is when its kind or its name does not say it.
  if (entries.length === 1) {
    const on = isOn(first.c, cur);
    const what = (kind && !first.several) || first.what.toLocaleLowerCase() === first.dev.toLocaleLowerCase() ? '' : first.what;
    const sub = [first.part, what, room, off].filter(Boolean).join(' · ');
    return (
      <button type="button" class="pick-item" aria-pressed={on} onClick={() => onPick(first.c)}>
        <Icon name={deviceIcon(device)} size={18} />
        <span class="pick-label">{first.dev}</span>
        {sub && <span class="pick-sub">{sub}</span>}
        {on && <Icon name="check" size={16} />}
      </button>
    );
  }
  return (
    <div class="pick-dev" role="group" aria-labelledby={id}>
      <div class="pick-dev-head">
        <Icon name={deviceIcon(device)} size={18} />
        <span class="pick-label" id={id}>
          {first.dev}
        </span>
        {room && <span class="pick-sub">{room}</span>}
        {off && <span class="pick-sub">{off}</span>}
      </div>
      {linesOf(entries, !!kind).map((l, i) => (
        <div class="pick-line" key={i}>
          {l.label && <span class="pick-part">{l.label}</span>}
          {l.chips.map(([e, label]) => {
            const on = isOn(e.c, cur);
            return (
              <button type="button" class={cx('chip', e.technical && 'is-quiet')} aria-pressed={on} onClick={() => onPick(e.c)} key={e.n}>
                {on && <Icon name="check" size={14} />}
                {label}
              </button>
            );
          })}
        </div>
      ))}
    </div>
  );
}

export function DeviceList({ items, cur, onPick }: { items: Choice[]; cur: string; onPick: (v: unknown) => void }) {
  const [q, setQ] = useState('');
  const [room, setRoom] = useState('');
  const box = useRef<HTMLDivElement>(null);
  const all = useMemo(() => split(items), [items]);
  const kinds = useMemo(() => new Set(all.entries.map((e) => e.kind).filter(Boolean)), [all]);
  const options = useMemo(() => roomOptions(all.entries), [all]);
  // The current choice in sight when the list opens.
  useEffect(() => box.current?.querySelector('[aria-pressed="true"]')?.scrollIntoView({ block: 'center' }), []);

  const words = q.toLocaleLowerCase().split(/\s+/).filter(Boolean);
  const hit = (text: string) => words.every((w) => text.includes(w));
  const inside = room ? within(room) : null;
  const inRoom = (place?: string) => !inside || (!!place && inside.has(place));
  const entries = all.entries.filter((e) => inRoom(e.of.device.place) && hit(e.text));
  // A group is in the room when it is the room, in it, or around it (the floor, the home).
  const plain = (list: Choice[]) => list.filter((c) => (!c.place || !inside || inside.has(c.place) || within(c.place).has(room)) && hit(`${c.label} ${c.sub ?? ''} ${c.group ?? ''}`.toLocaleLowerCase()));
  const lead = plain(all.lead);
  const tail = plain(all.tail);
  const rank = roomRank();
  const showRoom = new Set(entries.map((e) => e.of.device.place ?? '')).size > 1;
  const byKind = kinds.size > 1 && view.value === 'kind';
  const pickIt = (c: Choice) => onPick(c.data);

  let body;
  if (byKind) {
    const m = new Map<string, Entry[]>();
    for (const e of entries) {
      const l = m.get(e.kind);
      if (l) l.push(e);
      else m.set(e.kind, [e]);
    }
    const at = (k: string) => (m.get(k)![0]!.technical ? 1000 : 0) + (EVERYDAY.includes(k) ? EVERYDAY.indexOf(k) : 100);
    body = [...m.keys()]
      .sort((a, b) => at(a) - at(b) || compare(kindTitle(a), kindTitle(b)))
      .map((k) => (
        <div class="pick-group" key={k}>
          <h3 class="control-title">{kindTitle(k)}</h3>
          <div class="pick-list">
            {rowsOf(m.get(k)!, rank).map((r) => (
              <DeviceRow row={r} kind={k} showRoom={showRoom} cur={cur} onPick={pickIt} key={r.device.id} />
            ))}
          </div>
        </div>
      ));
  } else {
    const m = new Map<string, Row[]>();
    for (const r of rowsOf(entries, rank)) {
      const g = roomName(r.device);
      const l = m.get(g);
      if (l) l.push(r);
      else m.set(g, [r]);
    }
    const headings = !room || m.size > 1;
    body = [...m].map(([g, rows]) => (
      <div class="pick-group" key={g}>
        {headings && <h3 class="control-title">{g}</h3>}
        <div class="pick-list">
          {rows.map((r) => (
            <DeviceRow row={r} showRoom={false} cur={cur} onPick={pickIt} key={r.device.id} />
          ))}
        </div>
      </div>
    ));
  }

  const nothing = !entries.length && !lead.length && !tail.length;
  return (
    <div class="pick" ref={box}>
      {items.length > 10 && (
        <div class="pick-tools">
          {/* A touch screen keeps its keyboard down until the search is tapped. */}
          <TextField label={t('common.search')} value={q} onValue={setQ} type="search" autoFocus={matchMedia('(pointer: fine)').matches} />
          {(kinds.size > 1 || options.length > 2) && (
            <div class="pick-bar">
              {kinds.size > 1 && (
                <Segmented
                  label={t('ed.pick_show')}
                  value={view.value}
                  options={[
                    { value: 'device', label: t('ed.pick_by_device') },
                    { value: 'kind', label: t('ed.pick_by_kind') },
                  ]}
                  onChange={(v) => (view.value = v)}
                />
              )}
              {options.length > 2 && <SelectField label={t('ed.pick_room')} hideLabel value={room} onValue={setRoom} options={options} />}
            </div>
          )}
        </div>
      )}
      {nothing && (
        <div class="pick-none">
          <p class="muted">{q.trim() ? t('ed.pick_no_match', { text: q.trim() }) : t('ed.pick_no_room')}</p>
          {room && (
            <Button size="sm" onClick={() => setRoom('')}>
              {t('ed.pick_all_rooms')}
            </Button>
          )}
        </div>
      )}
      {!!lead.length && <PlainList list={lead} cur={cur} onPick={pickIt} />}
      {body}
      {!!tail.length && <PlainList list={tail} cur={cur} onPick={pickIt} />}
    </div>
  );
}
