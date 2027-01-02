// Rooms and floors: add, rename, put in order, move a room to another floor,
// and remove a place that is empty. A room is moved by dragging its grip
// (mouse, pen or finger: pointer events, not the browser's drag and drop,
// which touch screens lack) onto a floor and between its rooms, or with the
// arrows and its dialog, for keyboards. One "Undo" puts back a whole move.
import { useEffect, useRef, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Place } from '../api/types';
import { confirm, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Card, Empty, IconButton, PageHead, SelectField, TextField, cx } from '../kit/kit';
import { childrenOf, devicesByPlace, floorGroups, homePlace, placeIcon, rooms } from '../home/model';
import { roomAdded } from '../home/NewDevices';
import { errorText } from '../state/errors';
import { devices, places, useTopics } from '../state/live';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import '../styles/pages.css';

function put(p: Place) {
  places.value = [...(places.peek() ?? []).filter((x) => x.id !== p.id), p];
}

async function reorder(siblings: Place[], from: number, to: number) {
  if (to < 0 || to >= siblings.length) return;
  const list = [...siblings];
  const [moved] = list.splice(from, 1);
  list.splice(to, 0, moved!);
  const changes = list.map((p, i) => ({ p, order: i })).filter(({ p, order }) => p.order !== order);
  const before = places.peek();
  for (const { p, order } of changes) put({ ...p, order });
  try {
    for (const { p, order } of changes) put(await api.patchPlace(p.id, { order }));
  } catch (e) {
    places.value = before;
    toast({ tone: 'warn', text: t('rooms.order_failed'), detail: errorText(e) });
  }
}

/** A floor's rooms, or the rooms on no floor (`parent` the home), in their order. */
function roomsIn(parent: string): Place[] {
  const home = homePlace.peek()?.id;
  const g = floorGroups.peek().find((x) => (x.floor?.id ?? home) === parent);
  return g?.rooms ?? [];
}

/** Where a place is now: what a move changes, to put it back. */
type Spot = { id: string; parent?: string; order?: number };

async function placeAll(spots: Spot[]) {
  for (const s of spots) put({ ...(places.peek() ?? []).find((x) => x.id === s.id)!, parent: s.parent, order: s.order });
  for (const s of spots) put(await api.patchPlace(s.id, { ...(s.parent ? { parent: s.parent } : {}), ...(s.order !== undefined ? { order: s.order } : {}) }, true));
}

/** Puts a room on a floor (or on none: `parent` the home) at `index` of the
 * rooms there; the rooms there keep their order around it. One message says
 * what moved, with one "Undo" for every order it changed. */
async function moveRoom(id: string, parent: string, index: number) {
  const all = places.peek() ?? [];
  const room = all.find((p) => p.id === id);
  if (!room) return;
  const list = roomsIn(parent).filter((r) => r.id !== id);
  list.splice(Math.max(0, Math.min(index, list.length)), 0, room);
  const changes = list.map((p, order) => ({ p, order })).filter(({ p, order }) => p.parent !== parent || p.order !== order);
  if (!changes.length) return;
  const before: Spot[] = changes.map(({ p }) => ({ id: p.id, parent: p.parent, order: p.order }));
  const after: Spot[] = changes.map(({ p, order }) => ({ id: p.id, parent, order }));
  const kept = places.peek();
  try {
    await placeAll(after);
  } catch (e) {
    places.value = kept;
    toast({ tone: 'warn', text: t('rooms.move_failed'), detail: errorText(e) });
    return;
  }
  const floor = all.find((p) => p.id === parent)?.name ?? '';
  const said =
    room.parent === parent ? t('rooms.order_saved') : parent === homePlace.peek()?.id ? t('rooms.off_one', { name: room.name }) : t('rooms.moved_one', { name: room.name, floor });
  toast({
    tone: 'ok',
    key: 'undo',
    ttl: 8000,
    text: said,
    actions: [
      {
        label: t('common.undo'),
        run: () =>
          placeAll(before).catch((e) => toast({ tone: 'warn', text: t('rooms.move_failed'), detail: errorText(e) })),
      },
    ],
  });
}

interface Editing {
  place?: Place;
  type: 'room' | 'floor';
  parent?: string;
}

function PlaceDialog({ editing, onClose }: { editing: Editing; onClose: () => void }) {
  const home = homePlace.value;
  const [name, setName] = useState(editing.place?.name ?? '');
  const [parent, setParent] = useState(editing.place?.parent ?? editing.parent ?? home?.id ?? '');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const floors = floorGroups.value.flatMap((g) => (g.floor ? [g.floor] : []));
  const isRoom = editing.type === 'room';
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      if (editing.place) {
        const change = { ...(name.trim() !== editing.place.name ? { name: name.trim() } : {}), ...(isRoom && parent !== editing.place.parent ? { parent } : {}) };
        if (Object.keys(change).length) put(await api.patchPlace(editing.place.id, change));
      } else {
        const hadRooms = rooms.peek().length > 0;
        roomAdded(await api.addPlace({ name: name.trim(), type: editing.type, parent: isRoom ? parent : home?.id ?? '' }), hadRooms);
      }
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={editing.place ? t('rooms.edit', { name: editing.place.name }) : isRoom ? t('rooms.add_room') : t('rooms.add_floor')}
      onSubmit={save}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {editing.place ? t('common.save') : t('common.add')}
          </Button>
        </>
      }
    >
      <TextField label={t('rooms.name')} value={name} onValue={setName} maxLength={60} required autoFocus placeholder={isRoom ? t('new.new_room_hint') : t('rooms.floor_hint')} />
      {isRoom && floors.length > 0 && (
        <SelectField
          label={t('rooms.floor')}
          value={parent}
          onValue={setParent}
          options={[...(home ? [{ value: home.id, label: t('rooms.no_floor') }] : []), ...floors.map((f) => ({ value: f.id, label: f.name }))].filter((o) => editing.place || may('configure', { place: o.value }))}
        />
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** A room being dragged: which, where the pointer is, where it would land. */
interface Drag {
  id: string;
  name: string;
  x: number;
  y: number;
  to: { parent: string; index: number } | null;
}

/** The floor's list under a point, and the index among its rooms (but the one dragged) the point is before. */
function dropAt(x: number, y: number, id: string): Drag['to'] {
  const el = document.elementFromPoint(x, y);
  const list = el?.closest('.card')?.querySelector<HTMLElement>('[data-drop]');
  const parent = list?.dataset.drop;
  if (!list || !parent) return null;
  const rows = [...list.querySelectorAll<HTMLElement>('[data-room]')].filter((r) => r.dataset.room !== id);
  const i = rows.findIndex((r) => {
    const b = r.getBoundingClientRect();
    return y < b.top + b.height / 2;
  });
  return { parent, index: i < 0 ? rows.length : i };
}

/** A room moved by dragging: the drag, starting one, and the drop. */
function useRoomDrag() {
  const [drag, setDrag] = useState<Drag | null>(null);
  const now = useRef<Drag | null>(null);
  const set = (d: Drag | null) => {
    now.current = d;
    setDrag(d);
  };
  useEffect(() => {
    if (!drag) return;
    const move = (e: PointerEvent) => {
      const d = now.current;
      if (!d) return;
      e.preventDefault();
      // Near the window's top or bottom edge, the page scrolls along.
      if (e.clientY < 72) window.scrollBy(0, -14);
      else if (e.clientY > window.innerHeight - 72) window.scrollBy(0, 14);
      set({ ...d, x: e.clientX, y: e.clientY, to: dropAt(e.clientX, e.clientY, d.id) });
    };
    const up = () => {
      const d = now.current;
      set(null);
      if (d?.to) void moveRoom(d.id, d.to.parent, d.to.index);
    };
    const stop = () => set(null);
    const key = (e: KeyboardEvent) => e.key === 'Escape' && stop();
    window.addEventListener('pointermove', move, { passive: false });
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', stop);
    window.addEventListener('keydown', key);
    document.body.classList.add('is-dragging-rooms');
    return () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', stop);
      window.removeEventListener('keydown', key);
      document.body.classList.remove('is-dragging-rooms');
    };
  }, [!!drag]);
  const start = (e: PointerEvent, room: Place) => {
    if (e.button !== 0) return;
    e.preventDefault();
    set({ id: room.id, name: room.name, x: e.clientX, y: e.clientY, to: dropAt(e.clientX, e.clientY, room.id) });
  };
  return { drag, start };
}

function PlaceRow({
  p,
  siblings,
  index,
  onEdit,
  onGrip,
  dragged,
}: {
  p: Place;
  siblings: Place[];
  index: number;
  onEdit: () => void;
  onGrip?: (e: PointerEvent) => void;
  dragged?: boolean;
}) {
  const inside = (devicesByPlace.value.get(p.id) ?? []).length;
  const allDevices = (devices.value ?? []).filter((d) => d.place === p.id).length;
  const kids = (childrenOf.value.get(p.id) ?? []).length;
  const empty = allDevices === 0 && kids === 0;
  const remove = async () => {
    const ok = await confirm({ title: t('rooms.remove_title', { name: p.name }), yes: t('common.remove'), danger: true });
    if (!ok) return;
    const before = places.peek();
    places.value = (before ?? []).filter((x) => x.id !== p.id);
    try {
      await api.removePlace(p.id);
    } catch (e) {
      places.value = before;
      toast({ tone: 'warn', text: t('rooms.remove_failed', { name: p.name }), detail: errorText(e) });
    }
  };
  return (
    <div class={cx('place-row', dragged && 'is-dragged')} data-room={p.type === 'room' ? p.id : undefined}>
      {onGrip && (
        <span class="place-grip" title={t('rooms.drag')} aria-hidden="true" onPointerDown={onGrip}>
          <Icon name="grip" size={16} />
        </span>
      )}
      <span class="row-icon">
        <Icon name={placeIcon(p)} size={18} />
      </span>
      <span class="row-text">
        {p.type === 'room' ? (
          <Link href={`/room/${p.id}`} class="row-title">
            {p.name}
          </Link>
        ) : (
          <span class="row-title">{p.name}</span>
        )}
        <span class="row-sub">{p.type === 'room' ? t('rooms.devices', { count: inside }) : t('rooms.rooms', { count: kids })}</span>
      </span>
      <span class="place-tools">
        {may('configure', { place: p.parent }) && (
          <>
            <IconButton icon="arrowup" size="sm" label={t('common.move_up')} disabled={index === 0} onClick={() => reorder(siblings, index, index - 1)} />
            <IconButton icon="arrowdown" size="sm" label={t('common.move_down')} disabled={index === siblings.length - 1} onClick={() => reorder(siblings, index, index + 1)} />
          </>
        )}
        {may('configure', { place: p.id }) && (
          <>
            <IconButton icon="pencil" size="sm" label={t('common.edit')} onClick={onEdit} />
            <IconButton icon="trash" size="sm" label={empty ? t('common.remove') : t('rooms.not_empty')} disabled={!empty} onClick={remove} />
          </>
        )}
      </span>
    </div>
  );
}

export function PlacesPage() {
  useTopics('places', 'devices');
  const [editing, setEditing] = useState<Editing | null>(null);
  const { drag, start } = useRoomDrag();
  const home = homePlace.value;
  const groups = floorGroups.value;
  const floors = groups.flatMap((g) => (g.floor ? [g.floor] : []));
  // The home's floors and their order are the home's; a floor's rooms and a room, their own (`place_right`, api.rs).
  const canEdit = may('configure', { place: home?.id });
  if (!places.value) return <div class="page" aria-busy="true" />;
  const anyRoom = groups.some((g) => g.rooms.length);
  return (
    <div class="page">
      <PageHead
        title={t('rooms.title')}
        sub={t('rooms.intro')}
        actions={
          canEdit && (
            <>
              <Button size="sm" icon="layers" onClick={() => setEditing({ type: 'floor' })}>
                {t('rooms.add_floor')}
              </Button>
              <Button size="sm" variant="primary" icon="plus" onClick={() => setEditing({ type: 'room' })}>
                {t('rooms.add_room')}
              </Button>
            </>
          )
        }
      />
      {canEdit && anyRoom && <p class="muted small place-how">{floors.length ? t('rooms.drag_hint') : t('rooms.drag_hint_order')}</p>}
      {!anyRoom && !floors.length && (
        <Card>
          <Empty icon="room" title={t('rooms.empty_title')} action={canEdit && <Button variant="primary" icon="plus" onClick={() => setEditing({ type: 'room' })}>{t('rooms.add_room')}</Button>}>
            {t('rooms.empty_text')}
          </Empty>
        </Card>
      )}
      {groups.map((g) => {
        const parent = g.floor?.id ?? home?.id ?? '';
        const here = drag?.to?.parent === parent;
        const mayHere = may('configure', { place: parent });
        // The rooms but the one dragged, to place the drop line among them.
        let shown = 0;
        return (
          <Card
            key={g.floor?.id ?? 'home'}
            class={cx(drag && 'place-drop-zone', here && 'is-drop-target')}
            title={g.floor ? g.floor.name : floors.length ? t('rooms.no_floor') : home?.name}
            actions={
              mayHere &&
              g.floor && (
                <>
                  {canEdit && (
                    <>
                      <IconButton icon="arrowup" size="sm" label={t('common.move_up')} disabled={floors.indexOf(g.floor) === 0} onClick={() => reorder(floors, floors.indexOf(g.floor!), floors.indexOf(g.floor!) - 1)} />
                      <IconButton icon="arrowdown" size="sm" label={t('common.move_down')} disabled={floors.indexOf(g.floor) === floors.length - 1} onClick={() => reorder(floors, floors.indexOf(g.floor!), floors.indexOf(g.floor!) + 1)} />
                    </>
                  )}
                  <IconButton icon="pencil" size="sm" label={t('common.edit')} onClick={() => setEditing({ place: g.floor, type: 'floor' })} />
                  <IconButton
                    icon="trash"
                    size="sm"
                    label={g.rooms.length ? t('rooms.not_empty') : t('common.remove')}
                    disabled={g.rooms.length > 0 || (devicesByPlace.value.get(g.floor.id) ?? []).length > 0}
                    onClick={async () => {
                      const f = g.floor!;
                      if (!(await confirm({ title: t('rooms.remove_title', { name: f.name }), yes: t('common.remove'), danger: true }))) return;
                      try {
                        await api.removePlace(f.id);
                        places.value = (places.peek() ?? []).filter((x) => x.id !== f.id);
                      } catch (e) {
                        toast({ tone: 'warn', text: t('rooms.remove_failed', { name: f.name }), detail: errorText(e) });
                      }
                    }}
                  />
                </>
              )
            }
          >
            <div class="place-list" data-drop={parent}>
              {g.rooms.map((r, i) => {
                const dragged = drag?.id === r.id;
                const line = here && !dragged && shown === drag!.to!.index;
                if (!dragged) shown++;
                return [
                  line && <div class="place-drop-line" key={`line-${r.id}`} />,
                  <PlaceRow
                    p={r}
                    siblings={g.rooms}
                    index={i}
                    key={r.id}
                    onEdit={() => setEditing({ place: r, type: 'room' })}
                    onGrip={canEdit ? (e) => start(e, r) : undefined}
                    dragged={dragged}
                  />,
                ];
              })}
              {here && drag!.to!.index >= shown && <div class="place-drop-line" />}
              {!g.rooms.length && <p class="muted small">{drag ? t('rooms.drop_here') : t('rooms.floor_empty')}</p>}
            </div>
            {mayHere && (
              <div>
                <Button size="sm" variant="ghost" icon="plus" onClick={() => setEditing({ type: 'room', parent: g.floor?.id ?? home?.id })}>
                  {g.floor ? t('rooms.add_room_on', { floor: g.floor.name }) : t('rooms.add_room')}
                </Button>
              </div>
            )}
          </Card>
        );
      })}
      {drag && (
        <div class="place-ghost" style={{ left: `${drag.x + 14}px`, top: `${drag.y + 10}px` }} aria-hidden="true">
          <Icon name="room" size={16} />
          {drag.name}
        </div>
      )}
      {editing && <PlaceDialog editing={editing} onClose={() => setEditing(null)} />}
    </div>
  );
}
