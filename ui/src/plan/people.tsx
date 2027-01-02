// People on the plan. A sensor that follows them (`target_position`, such as
// an LD2450 radar), placed on the plan and turned the way it faces, draws its
// field of view faintly and each person it follows as a dot with a short
// trail that fades, where the sensor says they are: across (x) and ahead (y)
// of it, turned by its facing. A person outside every room drawn on the plan
// is not shown: a radar sees through a thin wall and is fooled by what a wall
// reflects. Positions are live only (docs/contracts/capabilities.md,
// "People's positions"): at most 5 a second, the dot easing between them,
// and the trail is the browser's alone, for 3 s.
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Device, Part, Reading } from '../api/types';
import { has } from '../home/model';
import { Button, IconButton } from '../kit/kit';
import { reading } from '../state/live';
import { t } from '../text/t';
import { inside, shapePath, type Plan, type PlanItem, type PlanRoom, type Pt } from './model';
import '../styles/plan-people.css';

/** How long a trail lasts, and its points at most (3 s at 5 a second). */
const TRAIL_MS = 3000;
const TRAIL_POINTS = 16;

/** The parts of a sensor that each follow one person. */
export const targetParts = (d: Device): Part[] => d.parts.filter((p) => has(p, 'target_position'));

/** Whether a device follows people: it can be turned on the plan. */
export const followsPeople = (d: Device) => targetParts(d).length > 0;

/** The way `deg` points on the plan (degrees clockwise from up), as a unit vector. */
function toward(deg: number): Pt {
  const a = (deg * Math.PI) / 180;
  return [Math.sin(a), -Math.cos(a)];
}

/** Where a point the sensor reports (metres across it and ahead of it) is on the plan, in centimetres. */
export function onPlan(it: PlanItem, x: number, y: number): Pt {
  const ahead = toward(it.facing ?? 0);
  const right: Pt = [-ahead[1], ahead[0]];
  return [it.x + (x * right[0] + y * ahead[0]) * 100, it.y + (x * right[1] + y * ahead[1]) * 100];
}

const fresh = (r: Reading | undefined) => !!r && r.quality === 'fresh';
const num = (r: Reading | undefined) => (typeof r?.data === 'number' ? r.data : undefined);

/** The sensor's field of view: a faint wedge as wide as it sees and as far, within its room. */
function Field({ it, d, room, s, edit }: { it: PlanItem; d: Device; room?: PlanRoom; s: number; edit: boolean }) {
  const first = targetParts(d)[0];
  const field = first ? num(reading(d.id, first.id, 'target_position', 'field').value) : undefined;
  const range = first ? num(reading(d.id, first.id, 'target_position', 'range').value) : undefined;
  const facing = it.facing ?? 0;
  const ahead = toward(facing);
  // While editing, a line shows which way it faces, field or not.
  const arrow = edit && <line x1={it.x} y1={it.y} x2={it.x + ahead[0] * 120} y2={it.y + ahead[1] * 120} class="plan-facing" stroke-width={3 * s} />;
  if (field === undefined || range === undefined) return arrow || null;
  const r = range * 100;
  const half = Math.min(field, 359.9) / 2;
  const a = toward(facing - half);
  const b = toward(facing + half);
  const wedge = `M${it.x} ${it.y}L${it.x + a[0] * r} ${it.y + a[1] * r}A${r} ${r} 0 ${field > 180 ? 1 : 0} 1 ${it.x + b[0] * r} ${it.y + b[1] * r}Z`;
  const id = `plan-field-${d.id}`;
  return (
    <g class={`plan-field${edit ? ' is-edit' : ''}`} pointer-events="none">
      {room && (
        <defs>
          <clipPath id={id}>
            <path d={shapePath(room.points, room.round, true)} />
          </clipPath>
        </defs>
      )}
      <path d={wedge} clip-path={room ? `url(#${id})` : undefined} stroke-width={1.5 * s} stroke-dasharray={`${6 * s} ${5 * s}`} />
      {arrow}
    </g>
  );
}

/** One person a part follows: a dot where they are now, and where they were in the last 3 s. */
function Person({ it, d, part, rooms, s }: { it: PlanItem; d: Device; part: Part; rooms: PlanRoom[]; s: number }) {
  const present = reading(d.id, part.id, 'target_position', 'present').value;
  const xr = reading(d.id, part.id, 'target_position', 'x').value;
  const yr = reading(d.id, part.id, 'target_position', 'y').value;
  const trail = useRef<{ p: Pt; at: number }[]>([]);
  const last = useRef('');
  const [, wake] = useState(0);
  const now = Date.now();
  const x = num(xr);
  const y = num(yr);
  let p: Pt | null = null;
  if (present?.data === true && fresh(present) && fresh(xr) && fresh(yr) && x !== undefined && y !== undefined) {
    p = onPlan(it, x, y);
    if (rooms.length && !rooms.some((r) => inside(p!, r.points))) p = null;
  }
  if (p) {
    const key = `${xr?.at}|${yr?.at}`;
    if (key !== last.current) {
      last.current = key;
      trail.current = [...trail.current, { p, at: now }].slice(-TRAIL_POINTS);
    }
  } else {
    last.current = '';
  }
  trail.current = trail.current.filter((q) => now - q.at < TRAIL_MS);
  // The trail fades on its own: the page is drawn again when its oldest point is due to go.
  useEffect(() => {
    const oldest = trail.current[0];
    if (!oldest) return;
    const timer = window.setTimeout(() => wake((n) => n + 1), Math.max(40, oldest.at + TRAIL_MS - Date.now()));
    return () => window.clearTimeout(timer);
  });
  const pts = p ? trail.current.slice(0, -1) : trail.current;
  if (!p && pts.length < 2) return null;
  const r = Math.max(16, 5 * s);
  return (
    <g class="plan-person-g">
      <g pointer-events="none">
        {pts.slice(1).map((q, i) => {
          const age = Math.min(1, (now - q.at) / TRAIL_MS);
          const from = pts[i]!;
          return <line key={i} x1={from.p[0]} y1={from.p[1]} x2={q.p[0]} y2={q.p[1]} class="plan-trail" stroke-width={r * (0.9 - 0.5 * age)} style={{ opacity: 0.4 * (1 - age) }} />;
        })}
      </g>
      {p && (
        <g class="plan-person" style={{ transform: `translate(${p[0]}px, ${p[1]}px)` }}>
          <title>{t('plan.person', { name: d.name })}</title>
          <circle r={r * 2.1} class="plan-person-halo" />
          <circle r={r} class="plan-person-dot" stroke-width={Math.max(3, 1.5 * s)} />
        </g>
      )}
    </g>
  );
}

/** Every sensor on the plan that follows people: its field (unless only the people are wanted), and while viewing, the people it follows. */
export function PeopleOnPlan({ plan, devices, s, edit = false, fields = true }: { plan: Plan; devices: Map<string, Device>; s: number; edit?: boolean; fields?: boolean }) {
  const sensors = plan.items.flatMap((it) => {
    const d = devices.get(it.device);
    return d && followsPeople(d) ? [{ it, d }] : [];
  });
  if (!sensors.length) return null;
  return (
    <g class="plan-people">
      {sensors.map(({ it, d }) => {
        const room = plan.rooms.find((r) => r.place === d.place) ?? plan.rooms.find((r) => inside([it.x, it.y], r.points));
        return (
          <g key={d.id}>
            {fields && <Field it={it} d={d} room={room} s={s} edit={edit} />}
            {!edit && d.availability !== 'offline' && targetParts(d).map((p) => <Person key={p.id} it={it} d={d} part={p} rooms={plan.rooms} s={s} />)}
          </g>
        );
      })}
    </g>
  );
}

/** In the editor: turning a sensor that follows people the way it faces. */
export function FacingControl({ it, onTurn }: { it: PlanItem; onTurn: (facing: number) => void }) {
  const f = it.facing ?? 0;
  const turn = (by: number) => onTurn((((f + by) % 360) + 360) % 360);
  return (
    <div class="stack-sm">
      <div class="plan-width">
        <IconButton icon="undo" size="sm" label={t('plan.turn_left')} onClick={() => turn(-15)} />
        <span class="num">{`${t('plan.facing')}: ${Math.round(f)}°`}</span>
        <IconButton icon="redo" size="sm" label={t('plan.turn_right')} onClick={() => turn(15)} />
        <Button size="sm" variant="ghost" onClick={() => turn(90)}>
          90°
        </Button>
      </div>
      <p class="small muted">{t('plan.facing_hint')}</p>
    </div>
  );
}
