// What is drawn of a floor under the devices one touches: its rooms, the
// hatched areas, the sunlight through its windows, its furniture, walls,
// doors and windows, the dark of the night and the lights' glow over it.
// The Plan page (Canvas.tsx) and a home screen card (home/cards/plan.tsx)
// both draw a floor with it. Each part that follows a value reads it itself,
// so a light or a door that changes draws itself again and nothing else.
import type { Device, Part } from '../api/types';
import { isOn, lightSwatch } from '../controls/controls';
import { valueText } from '../controls/values';
import { has, sensorValues } from '../home/model';
import { shown } from '../state/commands';
import { t } from '../text/t';
import { Night, Sunlight, useDaylight } from './light';
import { inside, openingSpot, shapePath, type Box, type Plan, type PlanItem, type PlanRoom, type Sel } from './model';
import { lampPart } from './says';
import { OpeningLines, PieceOnPlan } from './shapes';
import '../styles/plan-floor.css';

/** What a device on the plan shows: switched on (and its light's colour), what it measures, whether it answers. */
export function useLook(d: Device, onoff: Part | undefined = d.parts.find((p) => has(p, 'onoff'))) {
  const on = onoff ? isOn({ device: d, part: onoff }).on : undefined;
  const swatch = onoff && on ? lightSwatch({ device: d, part: onoff }) : undefined;
  let value: string | undefined;
  if (!onoff) {
    for (const p of d.parts) {
      const [cv] = sensorValues(p);
      if (cv) {
        const s = shown(d.id, p.id, cv[0], cv[1]);
        if (s.data !== undefined && s.data !== null) value = valueText(cv[0], cv[1], s.data);
        break;
      }
    }
  }
  return { onoff, on, swatch, value, offline: d.availability === 'offline' };
}

/** The room a device on the plan is drawn in: its own, else the one whose shape holds it. */
export const roomOf = (plan: Plan, it: PlanItem, d: Device): PlanRoom | undefined => plan.rooms.find((r) => r.place === d.place) ?? plan.rooms.find((r) => inside([it.x, it.y], r.points));

/** A light's glow: its colour and brightness, fading out to `reach` centimetres, clipped to its room. */
function LightGlow({ of, it, d, room, reach }: { of: string; it: PlanItem; d: Device; room?: PlanRoom; reach: number }) {
  const look = useLook(d, lampPart(d));
  if (!look.on || look.offline || !look.onoff) return null;
  const level = has(look.onoff, 'level') ? shown(d.id, look.onoff.id, 'level', 'level').data : 100;
  const k = typeof level === 'number' ? Math.max(0.15, Math.min(1, level / 100)) : 1;
  const colour = look.swatch ?? 'var(--on)';
  const id = `${of}glow-${d.id}`;
  return (
    <g class="plan-glow-area" pointer-events="none">
      <defs>
        <radialGradient id={id} cx={it.x} cy={it.y} r={reach} gradientUnits="userSpaceOnUse">
          <stop offset="0%" style={{ stopColor: colour, stopOpacity: 0.55 * k }} />
          <stop offset="45%" style={{ stopColor: colour, stopOpacity: 0.3 * k }} />
          <stop offset="100%" style={{ stopColor: colour, stopOpacity: 0 }} />
        </radialGradient>
        {room && (
          <clipPath id={`${id}-clip`}>
            <path d={shapePath(room.points, room.round, true)} />
          </clipPath>
        )}
      </defs>
      <circle cx={it.x} cy={it.y} r={reach} fill={`url(#${id})`} clip-path={room ? `url(#${id}-clip)` : undefined} />
    </g>
  );
}

/** Sunlight through the windows, by day. */
function Day({ of, plan }: { of: string; plan: Plan }) {
  const { azimuth, elevation } = useDaylight();
  return <Sunlight of={of} plan={plan} azimuth={azimuth} elevation={elevation} />;
}

/** The dark of the evening and the night over `box`, or over the rooms alone. */
function Dark({ plan, box }: { plan: Plan; box?: Box }) {
  const { dark } = useDaylight();
  return <Night dark={dark} box={box} rooms={plan.rooms} />;
}

export function Floor({
  of = '',
  plan,
  devices,
  s,
  box,
  edit = false,
  sel = null,
  glow,
}: {
  /** What this drawing's own patterns and clips are named with: ids are the whole document's, and a card may show the floor the page shows. */
  of?: string;
  plan: Plan;
  devices: Map<string, Device>;
  /** Centimetres per pixel. */
  s: number;
  /** What of the drawing the night darkens; its rooms alone when left out. */
  box?: Box;
  edit?: boolean;
  sel?: Sel;
  /** How far a light glows whose reach the plan does not say, in centimetres; not at all when left out. */
  glow?: number;
}) {
  return (
    <>
      {plan.rooms.map((r) => (
        <path key={r.place} d={shapePath(r.points, r.round, true)} class={`plan-room${sel?.kind === 'room' && sel.id === r.place ? ' is-selected' : ''}`} data-k="room" data-id={r.place} stroke-width={2 * s} />
      ))}
      {/* Hatched areas nobody walks on */}
      {plan.voids.length > 0 && (
        <defs>
          <pattern id={`${of}plan-hatch`} width={12} height={12} patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
            <path d="M0 0V12" class="plan-hatch-line" stroke-width={Math.max(1, 1 * s)} />
          </pattern>
        </defs>
      )}
      {plan.voids.map((x) => (
        <path key={x.id} d={shapePath(x.points, x.round, true)} class={`plan-void${sel?.kind === 'void' && sel.id === x.id ? ' is-selected' : ''}`} style={{ fill: `url(#${of}plan-hatch)` }} data-k="void" data-id={x.id} stroke-width={1.5 * s} />
      ))}
      {!edit && <Day of={of} plan={plan} />}
      {/* Furniture, under the walls */}
      {plan.furniture.map((f) => (
        <PieceOnPlan key={f.id} p={f} s={s} devices={devices} selected={edit && sel?.kind === 'piece' && sel.id === f.id} />
      ))}
      {/* Walls, with a wider line that is easier to catch */}
      {plan.walls.map((w) => (
        <g key={w.id} data-k="wall" data-id={w.id}>
          <path d={shapePath(w.points, w.round, false)} class="plan-wall" stroke-width={w.thick} />
          {edit && <path d={shapePath(w.points, w.round, false)} class="plan-wall-hit" stroke-width={Math.max(w.thick, 16 * s)} />}
          {sel?.kind === 'wall' && sel.id === w.id && <path d={shapePath(w.points, w.round, false)} class="plan-wall-sel" stroke-width={3 * s} />}
        </g>
      ))}
      {/* Doors and windows */}
      {plan.openings.map((o) => {
        const sp = openingSpot(plan, o);
        if (!sp) return null;
        const half = o.width / 2;
        const thick = sp.thick;
        const title = o.device ? (devices.get(o.device)?.name ?? '') : o.kind === 'door' ? t('plan.door') : t('plan.window');
        return (
          <g key={o.id} data-k="opening" data-id={o.id} class={`plan-opening is-${o.kind}${sel?.kind === 'opening' && sel.id === o.id ? ' is-selected' : ''}`} transform={`translate(${sp.mid[0]} ${sp.mid[1]}) rotate(${(sp.angle * 180) / Math.PI})`}>
            <rect x={-half} y={-thick / 2 - 1} width={o.width} height={thick + 2} class="plan-gap" />
            <OpeningLines o={o} thick={thick} s={s} devices={devices} title={title} />
            {edit && <rect x={-half} y={-Math.max(thick, 16 * s) / 2} width={o.width} height={Math.max(thick, 16 * s)} class="plan-hit" />}
          </g>
        );
      })}
      {/* Darkened at night, walls and windows too, and the lights' glow over it, each kept within its room */}
      {!edit && <Dark plan={plan} box={box} />}
      {plan.items.map((it) => {
        const d = devices.get(it.device);
        const reach = d && (it.glow || (lampPart(d) ? glow : undefined));
        return reach ? <LightGlow key={it.device} of={of} it={it} d={d} room={roomOf(plan, it, d)} reach={reach} /> : null;
      })}
    </>
  );
}
