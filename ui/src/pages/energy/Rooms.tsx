// Energy per room on the Energy page (`rooms` of `GET /energy` with
// `include=rooms`; docs/contracts/api.md, "Energy"): one row per place with
// its energy, measured and estimated apart, and its cost beside it, nested
// under the place it is in, the most costly first at each level and "Not in a
// room" last. A row opens to its parts, the most costly first, a helper's
// with the device whose power it counts; the parts of someone else's own room
// are in the totals and counted, not named. It is the Energy page's Rooms
// tab (energy/slots.tsx, `/energy/rooms`), which reads the period shown again
// with the rooms (`include=rooms`), leaving the page's own read as it is.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { EnergyContext } from '../../energy/slots';
import type { EnergyRoom, EnergyUse } from '../../api/types';
import { Card, Pill, Row } from '../../kit/kit';
import { Icon } from '../../kit/icons';
import { deviceById, placeName } from '../../home/model';
import { quantity } from '../../text/format';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import { cost, energySplit } from '../energyParts';

/** The rows in the order shown, with how deep each sits: each place under the place it is in, in the answer's order (the most costly first), the parts in no room last. */
export function nested(rooms: EnergyRoom[]): { room: EnergyRoom; depth: number }[] {
  const listed = new Set(rooms.map((r) => r.place));
  const under = new Map<string | null, EnergyRoom[]>();
  for (const r of rooms) {
    const at = r.parent && listed.has(r.parent) ? r.parent : null;
    under.set(at, [...(under.get(at) ?? []), r]);
  }
  const out: { room: EnergyRoom; depth: number }[] = [];
  const seen = new Set<string>();
  const walk = (parent: string | null, depth: number) => {
    for (const r of under.get(parent) ?? []) {
      if (r.place === null || seen.has(r.place)) continue;
      seen.add(r.place);
      out.push({ room: r, depth });
      walk(r.place, depth + 1);
    }
  };
  walk(null, 0);
  const none = rooms.find((r) => r.place === null);
  if (none) out.push({ room: none, depth: 0 });
  return out;
}

/** A room's parts the person may see named, and how many are not shown. */
function Parts({ use, room, id }: { use: EnergyUse; room: EnergyRoom; id: string }) {
  return (
    <div class="list energy-room-parts" id={id} style={{ paddingInlineStart: 'var(--s-4)' }}>
      {room.parts.map((p) => {
        const d = deviceById.value.get(p.device);
        const part = d?.parts.find((x) => x.id === p.part);
        const source = p.counts && deviceById.value.get(p.counts.device);
        const sub = [quantity(p.wh, 'watt_hour', 0), source ? t('energy.counts', { name: source.name }) : null].filter(Boolean).join(' · ');
        return (
          <Row
            key={`${p.device}/${p.part}`}
            href={`/device/${p.counts?.device ?? p.device}`}
            title={d && part ? partName(d, part) : (d?.name ?? p.device)}
            sub={sub}
            end={
              <span class="cluster">
                {p.estimated && <Pill>{t('energy.estimated')}</Pill>}
                <span class="num">{cost(use, p.cost) ?? ''}</span>
              </span>
            }
          />
        );
      })}
      {room.hidden_parts > 0 && <p class="small muted energy-room-hidden" style={{ paddingBlock: 'var(--s-2)' }}>{t('energy.not_named', { count: room.hidden_parts })}</p>}
    </div>
  );
}

/** Energy and cost per room, when the home has a room with energy in the period. */
export function Rooms({ use }: { use: EnergyUse }) {
  const [open, setOpen] = useState<Set<string>>(new Set());
  const rooms = use.rooms ?? [];
  if (!rooms.some((r) => r.place !== null)) return null;
  const toggle = (key: string) =>
    setOpen((was) => {
      const next = new Set(was);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  return (
    <Card title={t('energy.rooms')}>
      <div class="list">
        {nested(rooms).map(({ room, depth }) => {
          const key = room.place ?? '';
          const id = `energy-room-${key || 'none'}`;
          const shown = open.has(key);
          return (
            <div class="energy-room" key={key} style={{ '--depth': depth, paddingInlineStart: 'calc(var(--depth) * var(--s-4))' }}>
              <button type="button" class="row row-link" aria-expanded={shown} aria-controls={shown ? id : undefined} onClick={() => toggle(key)}>
                <span class="row-text">
                  <span class="row-title">{room.place === null ? t('energy.no_room') : placeName(room.place) || room.place}</span>
                  <span class="row-sub">{energySplit(room)}</span>
                </span>
                <span class="row-end">
                  <span class="num">{cost(use, room.cost) ?? ''}</span>
                  <Icon name={shown ? 'up' : 'down'} size={16} class="row-chevron" />
                </span>
              </button>
              {shown && <Parts use={use} room={room} id={id} />}
            </div>
          );
        })}
      </div>
    </Card>
  );
}

/** The Rooms tab: the period shown, read again with its rooms, and again as the page reads it again. */
export function RoomsTab({ ctx }: { ctx: EnergyContext }) {
  const [got, setGot] = useState<EnergyUse | null | 'failed'>(null);
  const key = JSON.stringify(ctx.query);
  useEffect(() => {
    let live = true;
    api.energy({ ...ctx.query, include: 'rooms' }).then(
      // An answer not of its shape is a read that failed: never drawn, so that it cannot take the page down.
      (u) => live && setGot(Array.isArray(u?.rooms) && Array.isArray(u.parts) ? u : 'failed'),
      () => live && setGot('failed'),
    );
    return () => {
      live = false;
    };
  }, [key, ctx.use]);
  if (got === 'failed') return <p class="muted">{t('energy.failed')}</p>;
  if (!got) return <div class="energy-loading" aria-busy="true" />;
  return got.rooms?.some((r) => r.place !== null) ? <Rooms use={got} /> : <p class="muted">{t('energy.rooms_none')}</p>;
}
