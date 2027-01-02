// A floor plan's card, a chunk of its own loaded with the first one shown
// (docs/development/ui.md, "Cards"): one floor drawn as on the Plan page
// (plan/Floor.tsx), without its devices' icons: its lamps are round buttons,
// a person a room sensor follows is a dot, and what is wrong is marked in
// its room. Above it the floor's name and one line on it, below it the
// floors that are drawn. A tap on a lamp switches it, the nearest within a
// finger's reach; a tap anywhere else opens the Plan page on that floor.
// The line, each lamp, each glow and each dot read their own values, so a
// change draws those again and not the floor.
import { computed, type ReadonlySignal } from '@preact/signals';
import type { ComponentChildren } from 'preact';
import { useId, useMemo, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import type { Device, Part } from '../../api/types';
import { toggle } from '../../controls/controls';
import { unreachable } from '../../controls/values';
import { Icon, type IconName } from '../../kit/icons';
import { useWidths } from '../../kit/fit';
import { cx, SelectField } from '../../kit/kit';
import { lazyPart } from '../../kit/lazy';
import { Floor, roomOf, useLook } from '../../plan/Floor';
import { devicesOn, floorTabs, lastFloor, lookAt, planOf, usePlans, type FloorTab } from '../../plan/floors';
import { bounds, centroid, fitted, nearest, openingSpot, shapePath, type Plan, type PlanItem, type Pt } from '../../plan/model';
import { PeopleOnPlan } from '../../plan/people';
import { floorNow, lampPart, type FloorNow, type WrongKind } from '../../plan/says';
import { useSize } from '../../plan/size';
import { devices as allDevices } from '../../state/live';
import { may } from '../../state/system';
import { list } from '../../text/format';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import { has, placeById } from '../model';
import { Frame, Gone, type CardProps } from './frame';
import './plan.css';

const ReconnectSheet = lazyPart(() => import('../../pages/Reconnect').then((m) => m.ReconnectSheet));

/** How near a lamp a tap switches it, in pixels: half of the 44 a finger needs. */
const REACH = 22;
/** What is left free around the floor, in centimetres: half a wall, and a lamp on it. */
const AROUND = 30;
/** How far a lamp lights its room when the plan does not say, in centimetres. */
const GLOW = 300;

export function PlanCard({ card }: CardProps<'plan'>) {
  const [, go] = useLocation();
  const plans = usePlans();
  // A card that names its floor shows another only until it is drawn anew.
  const [picked, setPicked] = useState('');
  const name = card.name || (card.place ? placeById.value.get(card.place)?.name : undefined) || t('edit.type_plan');
  // Drawn only while the screen is arranged (cards.ts): one who may not see the floor gets no card and no gap.
  if (card.place && !placeById.value.has(card.place)) return <Gone name={card.name} text={t('floor.gone')} />;
  if (!plans) return <Frame icon="plan" name={name} state={t('common.loading')} class="floor-wait" />;
  const tabs = floorTabs.value.filter((x) => plans.drawn.has(x.id));
  const want = card.place ? picked || card.place : lastFloor();
  const tab = tabs.find((x) => x.id === want) ?? (card.place ? undefined : tabs[0]);
  const open = (floor?: string) => {
    if (floor) lookAt(floor);
    go('/plan');
  };
  if (!tab) {
    const why = plans.failed ? 'floor.unread' : !may('configure') ? 'floor.none_ask' : card.place ? 'floor.none_here' : 'floor.none';
    return <Frame icon="plan" name={name} state={t(why)} tone="is-off" href="/plan" />;
  }
  return (
    <Drawn
      key={tab.id}
      tab={tab}
      stored={plans.drawn.get(tab.id)!}
      name={card.name || tab.name}
      onOpen={() => open(tab.id)}
      floors={tabs.length > 1 && <Floors tabs={tabs} at={tab.id} onPick={card.place ? setPicked : lookAt} />}
    />
  );
}

/** The room between two floors, in pixels. */
const GAP = 8;

/** The floors to choose from: side by side where they all fit on one line, else a select. */
function Floors({ tabs, at, onPick }: { tabs: FloorTab[]; at: string; onPick: (id: string) => void }) {
  const { box, part, room, width } = useWidths(tabs.map((x) => x.id));
  const fits = room === undefined || tabs.reduce((x, f) => x + width(f.id) + GAP, -GAP) <= room;
  return (
    <div class="fit floor-tabs" ref={box} role="group" aria-label={t('floor.floors')} style={{ gap: `${GAP}px` }}>
      {tabs.map((x) => (
        <button type="button" class={cx('fit-part', 'chip', !fits && 'is-out')} key={x.id} ref={part(x.id)} aria-pressed={x.id === at} onClick={() => onPick(x.id)}>
          {x.name}
        </button>
      ))}
      {!fits && <SelectField label={t('floor.floors')} hideLabel value={at} onValue={onPick} options={tabs.map((x) => ({ value: x.id, label: x.name }))} />}
    </div>
  );
}

function Drawn({ tab, stored, name, floors, onOpen }: { tab: FloorTab; stored: Plan; name: string; floors: ComponentChildren; onOpen: () => void }) {
  const all = allDevices.value ?? [];
  const plan = useMemo(() => planOf(stored, tab, all), [stored, tab, all]);
  const byId = useMemo(() => new Map(all.map((d) => [d.id, d])), [all]);
  // Worked out once for the line and the marks, and again when a value it read changes.
  const now = useMemo(() => {
    const here = devicesOn(tab, all);
    return computed(() => floorNow(here, all));
  }, [tab, all]);
  return (
    <div class="tile card floor-card">
      <button type="button" class="floor-top" onClick={onOpen}>
        <span class="tile-icon">
          <Icon name="plan" size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <Line now={now} />
      </button>
      <Stage plan={plan} devices={byId} now={now} onOpen={onOpen} />
      {floors}
    </div>
  );
}

const roomName = (id: string | undefined) => (id ? (placeById.value.get(id)?.name ?? '') : '');

/** The floor in one line: what is wrong first, then its lights and where someone is. */
function Line({ now }: { now: ReadonlySignal<FloorNow> }) {
  const { lamps, lights, someone, wrong } = now.value;
  const kinds = [...new Set(wrong.map((x) => x.kind))];
  return (
    <span class="tile-state num">
      {kinds.map((k) => {
        const where = [...new Set(wrong.filter((x) => x.kind === k).map((x) => (k === 'open' ? x.device.name : roomName(x.device.place) || x.device.name)))];
        return (
          <span class="floor-wrong-said" key={k}>
            {t(`floor.wrong_${k}`, { where: list(where) })}
            {' · '}
          </span>
        );
      })}
      {[lights ? t('home.lights_on', { count: lights }) : lamps ? t('floor.lights_off') : '', someone.length ? t('floor.someone', { rooms: list(someone.map(roomName)) }) : ''].filter(Boolean).join(' · ')}
    </span>
  );
}

interface Lamp {
  x: number;
  y: number;
  device: Device;
  part: Part;
  room: string;
}

function Stage({ plan, devices, now, onOpen }: { plan: Plan; devices: Map<string, Device>; now: ReadonlySignal<FloorNow>; onOpen: () => void }) {
  const of = `${useId()}-`;
  const box = useRef<HTMLDivElement>(null);
  const px = useSize(box, [400, 240]);
  const [help, setHelp] = useState<Device | null>(null);
  // Its lamps, in the order of their rooms.
  const lamps = useMemo(() => {
    const order = new Map(plan.rooms.map((r, i) => [r.place, i]));
    return plan.items
      .flatMap((it): Lamp[] => {
        const device = devices.get(it.device);
        const part = device && !device.hidden ? lampPart(device) : undefined;
        return device && part ? [{ x: it.x, y: it.y, device, part, room: device.place ?? '' }] : [];
      })
      .sort((a, b) => (order.get(a.room) ?? 999) - (order.get(b.room) ?? 999));
  }, [plan, devices]);
  // The house fills the card: cut to what is drawn of it here, not to devices or texts beside it.
  const v = useMemo(() => {
    const lit = new Set(lamps.map((l) => l.device.id));
    return fitted(bounds({ ...plan, labels: [], items: plan.items.filter((i) => lit.has(i.device)) }, AROUND), px);
  }, [plan, lamps, px]);
  const s = v.w / px[0];
  // As on a tile: a lamp that does not answer says why, any other is switched.
  const press = ({ device, part }: Lamp) => (unreachable(device) ? setHelp(device) : toggle({ device, part }));
  const tap = (e: MouseEvent) => {
    const own = (e.target as Element).closest<HTMLElement>('[data-lamp]')?.dataset.lamp;
    const r = box.current!.getBoundingClientRect();
    // A key or a screen reader presses the lamp itself; a finger the nearest one.
    const near = e.detail === 0 ? undefined : nearest(lamps, [v.x + (e.clientX - r.left) * s, v.y + (e.clientY - r.top) * s], REACH * s);
    const lamp = near ?? lamps.find((l) => l.device.id === own);
    if (lamp) press(lamp);
    else onOpen();
  };
  return (
    <>
      {/* The way to the Plan page for a keyboard and a screen reader is the head above. */}
      <div class="floor-stage" ref={box} onClick={tap}>
        <svg class="floor-svg" viewBox={`${v.x} ${v.y} ${v.w} ${px[1] * s}`} aria-hidden="true">
          <Floor of={of} plan={plan} devices={devices} s={s} glow={GLOW} />
          <Wrongs plan={plan} now={now} s={s} />
          <PeopleOnPlan plan={plan} devices={devices} s={s} fields={false} />
        </svg>
        {lamps.length > 0 && (
          <ul class="floor-lamps" aria-label={t('floor.lamps')}>
            {lamps.map((l) => (
              <LampButton lamp={l} left={(l.x - v.x) / s} top={(l.y - v.y) / s} key={l.device.id} />
            ))}
          </ul>
        )}
      </div>
      {help && <ReconnectSheet device={help} onClose={() => setHelp(null)} />}
    </>
  );
}

function LampButton({ lamp, left, top }: { lamp: Lamp; left: number; top: number }) {
  const { device, part, room } = lamp;
  const { on, swatch } = useLook(device, part);
  const off = unreachable(device);
  const several = device.parts.filter((p) => has(p, 'onoff')).length > 1;
  const name = [several ? partName(device, part) : device.name, roomName(room), off && t('floor.no_answer')].filter(Boolean).join(', ');
  return (
    <li style={{ left: `${left}px`, top: `${top}px` }}>
      <button type="button" class={cx('floor-lamp', on && 'is-on', off && 'is-off')} data-lamp={device.id} aria-pressed={!!on} aria-label={name} title={name} style={swatch ? { '--swatch': swatch } : undefined}>
        <span>
          <Icon name="light" size={12} />
        </span>
      </button>
    </li>
  );
}

const WRONG_ICON: Record<WrongKind, IconName> = { water: 'leak', smoke: 'smoke', co: 'smoke', open: 'door' };

/** What is wrong, in its room: the room in red, and a mark where the sensor is, or in the room's middle. */
function Wrongs({ plan, now, s }: { plan: Plan; now: ReadonlySignal<FloorNow>; s: number }) {
  const { wrong } = now.value;
  if (!wrong.length) return null;
  const at = wrong.map((x) => {
    const it: PlanItem | undefined = plan.items.find((i) => i.device === x.device.id);
    const opening = plan.openings.find((o) => o.device === x.device.id);
    const room = it ? roomOf(plan, it, x.device) : plan.rooms.find((r) => r.place === x.device.place);
    // Where its sensor is: on the plan, at the door or window it watches, else in the middle of its room.
    const spot: Pt | undefined = (opening && openingSpot(plan, opening)?.mid) ?? (it ? [it.x, it.y] : room && centroid(room.points));
    return { ...x, room, spot };
  });
  const rooms = [...new Set(at.flatMap((x) => (x.room ? [x.room] : [])))];
  const r = 13 * s;
  return (
    <g class="floor-wrong">
      {rooms.map((x) => (
        <path d={shapePath(x.points, x.round, true)} stroke-width={3 * s} key={x.place} />
      ))}
      {at.map(
        (x) =>
          x.spot && (
            <g class="floor-wrong-mark" transform={`translate(${x.spot[0]} ${x.spot[1]})`} key={`${x.kind}-${x.device.id}`}>
              <circle r={r} stroke-width={2 * s} />
              <g transform={`translate(${-r * 0.62} ${-r * 0.62})`}>
                <Icon name={WRONG_ICON[x.kind]} size={r * 1.24} />
              </g>
            </g>
          ),
      )}
    </g>
  );
}
