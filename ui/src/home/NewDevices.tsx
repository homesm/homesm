// Devices that have no place yet. Each offers the room its module suggests in
// one tap (creating the room when it does not exist), the whole home (first
// for a service, and in a home without rooms), or any other room. Once a home
// has its first room, what it kept in the whole home can be sorted here too.
import { signal } from '@preact/signals';
import { useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, Place } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { devices, places } from '../state/live';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { compare } from '../text/format';
import { kindName } from '../text/names';
import { t } from '../text/t';
import en from '../text/en';
import { floorGroups, homePlace, deviceIcon, newDevices, placeById, rooms, toSort } from './model';

/** English names of the usual rooms, as modules suggest them, to their keys. */
const USUAL = new Map(
  (['room.living', 'room.kitchen', 'room.bedroom', 'room.kids', 'room.bathroom', 'room.hall', 'room.office', 'room.dining', 'room.garage', 'room.garden'] as const).map((k) => [en[k].toLocaleLowerCase(), k]),
);

/** The room a module suggests: one of the home's rooms, or a name for a new one in the person's language. */
function suggested(d: Device): { place?: Place; name?: string } {
  const s = d.suggested_room?.trim();
  if (!s) return {};
  const byId = placeById.value.get(s);
  if (byId) return { place: byId };
  const usual = USUAL.get(s.toLocaleLowerCase());
  const names = [s, ...(usual ? [t(usual)] : [])].map((x) => x.toLocaleLowerCase());
  const byName = rooms.value.find((r) => names.includes(r.name.toLocaleLowerCase()));
  return byName ? { place: byName } : { name: usual ? t(usual) : s };
}

/** The whole home first: for a service (the weather), and in a home without rooms. */
const wholeHomeFirst = (d: Device) => !!d.service || !rooms.value.length;

/** Whether the sheet to sort the whole home's devices into rooms is open. */
export const sorting = signal(false);

/** After a home's first room is made: offers to sort what the home kept in the
 * whole home while it had no rooms (those that suggest this room go to it by
 * themselves). */
function firstRoomMade(room: Place) {
  const name = room.name.toLocaleLowerCase();
  const left = toSort.peek().filter((d) => d.suggested_room?.toLocaleLowerCase() !== name);
  if (!left.length || !may('configure')) return;
  toast({
    tone: 'info',
    text: t('new.first_room', { room: room.name, count: left.length }),
    ttl: 12000,
    actions: [
      {
        label: t('new.sort'),
        run: () => {
          if (location.pathname !== '/') {
            history.pushState(null, '', '/');
            dispatchEvent(new PopStateEvent('popstate'));
          }
          sorting.value = true;
        },
      },
    ],
  });
}

/** A place just made, into the home's places; for the home's first room, the
 * offer to sort the whole home. */
export function roomAdded(p: Place, hadRooms: boolean) {
  places.value = [...(places.peek() ?? []).filter((x) => x.id !== p.id), p];
  if (!hadRooms && p.type === 'room') firstRoomMade(p);
}

function localPatch(id: string, place: string) {
  devices.value = (devices.peek() ?? []).map((d) => (d.id === id ? { ...d, place } : d));
}

export async function createRoom(name: string, parent?: string): Promise<Place> {
  const home = homePlace.peek();
  const hadRooms = rooms.peek().length > 0;
  const p = await api.addPlace({ name, type: 'room', parent: parent ?? home?.id ?? '' });
  roomAdded(p, hadRooms);
  return p;
}

export async function putInRoom(d: Device, room: Place | string) {
  const before = d.place;
  try {
    const target = typeof room === 'string' ? await createRoom(room) : room;
    localPatch(d.id, target.id);
    const saved = await api.patchDevice(d.id, { place: target.id });
    devices.value = (devices.peek() ?? []).map((x) => (x.id === d.id ? saved : x));
    // The core's record of changes gives this toast its "Undo" (state/undo.ts).
    const whole = target.id === homePlace.peek()?.id;
    toast({ tone: 'ok', text: whole ? t('new.kept', { name: d.name }) : t('new.moved', { name: d.name, room: target.name }) });
  } catch (e) {
    devices.value = (devices.peek() ?? []).map((x) => (x.id === d.id ? { ...x, place: before } : x));
    toast({ tone: 'warn', text: t('new.move_failed', { name: d.name }), detail: errorText(e) });
  }
}

/** A sheet to choose a room, or to name a new one. */
export function RoomChooser({ title, onPick, onClose, current }: { title: string; onPick: (p: Place | string) => void; onClose: () => void; current?: string }) {
  const [name, setName] = useState('');
  const groups = floorGroups.value;
  const home = homePlace.value;
  return (
    <Dialog open onClose={onClose} title={title} size="sm">
      <div class="stack-sm">
        {home && (
          <div class="chips">
            <button type="button" class="chip" aria-pressed={home.id === current} onClick={() => onPick(home)}>
              <Icon name="home" size={14} />
              {t('device.whole_home')}
            </button>
          </div>
        )}
        {groups.map((g) => (
          <div key={g.floor?.id ?? 'home'} class="stack-sm">
            {g.floor && <h3 class="control-title">{g.floor.name}</h3>}
            <div class="chips">
              {[...g.rooms].sort((a, b) => compare(a.name, b.name)).map((r) => (
                <button type="button" class="chip" aria-pressed={r.id === current} key={r.id} onClick={() => onPick(r)}>
                  {r.name}
                </button>
              ))}
            </div>
          </div>
        ))}
        {!rooms.value.length && <p class="muted">{t('new.no_rooms')}</p>}
      </div>
      <form
        class="new-room"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) onPick(name.trim());
        }}
      >
        <TextField label={t('new.new_room')} value={name} onValue={setName} maxLength={60} placeholder={t('new.new_room_hint')} />
        <Button type="submit" icon="plus" disabled={!name.trim()}>
          {t('new.add_room')}
        </Button>
      </form>
    </Dialog>
  );
}

/** A device to put somewhere: a new one, or (`sorting`) one in the whole home. */
function NewDevice({ d, sorting: inWhole = false }: { d: Device; sorting?: boolean }) {
  const [choose, setChoose] = useState(false);
  const s = suggested(d);
  const home = homePlace.value;
  const keep = !inWhole && !s.place && !s.name && wholeHomeFirst(d) ? home : undefined;
  const canMove = may('configure');
  const sub = [d.maker, d.model].filter(Boolean).join(' ') || kindName(d.kind);
  return (
    <li class="new-device">
      <span class="row-icon tone-accent">
        <Icon name={deviceIcon(d)} size={18} />
      </span>
      <span class="row-text">
        <Link href={`/device/${d.id}`} class="row-title">
          {d.name}
        </Link>
        <span class="row-sub">{sub}</span>
      </span>
      {canMove && (
        <span class="new-actions">
          {(s.place || s.name) && (
            <Button size="sm" variant="primary" icon="check" onClick={() => putInRoom(d, s.place ?? s.name!)}>
              {s.place ? t('new.put_in', { room: s.place.name }) : t('new.put_in_new', { room: s.name! })}
            </Button>
          )}
          {keep && (
            <Button size="sm" variant="primary" icon="check" onClick={() => putInRoom(d, keep)}>
              {t('new.keep')}
            </Button>
          )}
          <Button size="sm" variant={s.place || s.name || keep ? 'quiet' : 'secondary'} onClick={() => setChoose(true)}>
            {s.place || s.name ? t('new.other_room') : t('new.choose_room')}
          </Button>
        </span>
      )}
      {choose && (
        <RoomChooser
          title={t('new.where', { name: d.name })}
          onClose={() => setChoose(false)}
          current={d.place}
          onPick={(r) => {
            setChoose(false);
            void putInRoom(d, r);
          }}
        />
      )}
    </li>
  );
}

/** Puts every new device in the whole home, for a home without rooms. */
async function keepAll(list: Device[]) {
  const home = homePlace.peek();
  if (!home) return;
  let kept = 0;
  for (const d of list) {
    try {
      const saved = await api.patchDevice(d.id, { place: home.id });
      devices.value = (devices.peek() ?? []).map((x) => (x.id === d.id ? saved : x));
      kept++;
    } catch (e) {
      toast({ tone: 'warn', text: t('new.move_failed', { name: d.name }), detail: errorText(e) });
    }
  }
  if (kept) toast({ tone: 'ok', text: t('new.kept_all', { count: kept }) });
}

export function NewDevices() {
  const [all, setAll] = useState(false);
  const [busy, setBusy] = useState(false);
  const every = newDevices.value;
  if (!every.length) return null;
  const list = all || every.length <= 4 ? every : every.slice(0, 3);
  const keepEvery = every.length > 1 && !rooms.value.length && may('configure');
  return (
    <section class="card new-devices" aria-labelledby="new-devices">
      <div class="card-head">
        <h2 class="card-title" id="new-devices">
          {t('new.title', { count: every.length })}
        </h2>
        {keepEvery && (
          <Button
            size="sm"
            variant="quiet"
            icon="home"
            busy={busy}
            onClick={async () => {
              setBusy(true);
              await keepAll(every);
              setBusy(false);
            }}
          >
            {t('new.keep_all')}
          </Button>
        )}
      </div>
      <p class="muted small">{t('new.text')}</p>
      <ul class="list">
        {list.map((d) => (
          <NewDevice d={d} key={d.id} />
        ))}
      </ul>
      {list.length < every.length && (
        <div>
          <Button size="sm" variant="ghost" icon="down" onClick={() => setAll(true)}>
            {t('new.show_all', { count: every.length })}
          </Button>
        </div>
      )}
    </section>
  );
}

/** The devices a home kept in the whole home, to put in rooms once it has some. */
export function SortSheet({ onClose }: { onClose: () => void }) {
  const list = toSort.value;
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('new.sort_title')}
      size="sm"
      footer={
        <Button variant="primary" onClick={onClose}>
          {t('common.done')}
        </Button>
      }
    >
      <p class="muted small">{t('new.sort_text')}</p>
      {list.length ? (
        <ul class="list">
          {list.map((d) => (
            <NewDevice d={d} key={d.id} sorting />
          ))}
        </ul>
      ) : (
        <p class="muted">{t('new.sorted')}</p>
      )}
    </Dialog>
  );
}
