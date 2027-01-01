// Daylight on the plan: patches of sunlight through the windows the sun
// shines in at, by the sun's real place over the home (its location and the
// plan's north), each kept within its room; and the plan darkened from dusk,
// so that the lights that are on show. Without the home's location (it is
// shown to administrators only) the plan still darkens, by the hub's sunrise
// and sunset.
import { signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import { sunPlace, system } from '../state/system';
import { inside, openingSpot, shapePath, type Box, type Plan, type PlanRoom, type Pt } from './model';
import { darkness, sunAt } from './sun';

/** The time the sun is worked out for, moved on each minute while anything shows it: one timer for all of them. */
const minute = signal(new Date());
let users = 0;
let timer: ReturnType<typeof setInterval> | undefined;

/** The sun now, and how dark the plan is; read again each minute. */
export function useDaylight(): { azimuth?: number; elevation?: number; dark: number } {
  useEffect(() => {
    if (!users++) {
      minute.value = new Date();
      timer = setInterval(() => (minute.value = new Date()), 60_000);
    }
    return () => {
      if (!--users) clearInterval(timer);
    };
  }, []);
  const now = minute.value;
  const loc = sunPlace();
  if (loc) {
    const sun = sunAt(now, loc.latitude, loc.longitude);
    return { ...sun, dark: darkness(sun.elevation) };
  }
  const up = system.value?.sun?.up;
  return { dark: up === false ? 1 : 0 };
}

/** The room a point is in: the one whose shape holds it. */
function roomAt(plan: Plan, p: Pt) {
  return plan.rooms.find((r) => inside(p, r.points));
}

/** Whether segments p1-p2 and q1-q2 cross. */
function crosses(p1: Pt, p2: Pt, q1: Pt, q2: Pt): boolean {
  const d = (p2[0] - p1[0]) * (q2[1] - q1[1]) - (p2[1] - p1[1]) * (q2[0] - q1[0]);
  if (Math.abs(d) < 1e-9) return false;
  const u = ((q1[0] - p1[0]) * (q2[1] - q1[1]) - (q1[1] - p1[1]) * (q2[0] - q1[0])) / d;
  const v = ((q1[0] - p1[0]) * (p2[1] - p1[1]) - (q1[1] - p1[1]) * (p2[0] - p1[0])) / d;
  return u >= 0 && u <= 1 && v >= 0 && v <= 1;
}

/** Whether a wall stands between an opening and the sun: the way to the sun,
 * 30 m of it, crosses a wall other than the opening's own. So a door onto a
 * landing gets no sun, nor a window behind the garage. */
function shaded(plan: Plan, from: Pt, toSun: Pt, wall: string, seg: number): boolean {
  const to: Pt = [from[0] + toSun[0] * 3000, from[1] + toSun[1] * 3000];
  return plan.walls.some((w) => w.points.some((q, i) => i > 0 && !(w.id === wall && i - 1 === seg) && crosses(from, to, w.points[i - 1]!, q)));
}

/** Beams of sunlight through each window and glass door the sun shines in
 * at, in the sun's direction on the floor: longer as the sun is lower, fading
 * away from the window, kept within the room inside. */
export function Sunlight({ of = '', plan, azimuth, elevation }: { of?: string; plan: Plan; azimuth?: number; elevation?: number }) {
  if (azimuth === undefined || elevation === undefined || elevation <= 0 || plan.north === undefined) return null;
  // Where the sun's light goes on the plan: from the sun's azimuth, turned by the plan's north.
  const a = ((azimuth + 180 + plan.north) * Math.PI) / 180;
  const dir: Pt = [Math.sin(a), -Math.cos(a)];
  // The top of a window, 220 cm up, throws its light this far into the room.
  const far = Math.min(1200, 220 / Math.tan((Math.max(elevation, 6) * Math.PI) / 180));
  const strength = 0.35 + 0.35 * Math.min(1, elevation / 30);
  return (
    <g class="plan-sun" pointer-events="none">
      {plan.openings
        .filter((o) => o.kind === 'window' || (o.kind === 'door' && (o.style === 'sliding' || o.style === undefined)))
        .map((o) => {
          const sp = openingSpot(plan, o);
          if (!sp) return null;
          const along: Pt = [Math.cos(sp.angle), Math.sin(sp.angle)];
          const half = o.width / 2;
          // In from outside: the side the sun is on has no room, the other has one.
          const step = sp.thick / 2 + 8;
          const inPt: Pt = [sp.mid[0] + dir[0] * step, sp.mid[1] + dir[1] * step];
          const outPt: Pt = [sp.mid[0] - dir[0] * step, sp.mid[1] - dir[1] * step];
          const room = roomAt(plan, inPt);
          if (!room || roomAt(plan, outPt) || shaded(plan, outPt, [-dir[0], -dir[1]], o.wall, o.seg)) return null;
          // Facing the sun at all: light crossing the wall, not along it.
          const normal = Math.abs(dir[0] * -along[1] + dir[1] * along[0]);
          if (normal < 0.15) return null;
          const a1: Pt = [sp.mid[0] - along[0] * half, sp.mid[1] - along[1] * half];
          const a2: Pt = [sp.mid[0] + along[0] * half, sp.mid[1] + along[1] * half];
          const quad: Pt[] = [a1, a2, [a2[0] + dir[0] * far, a2[1] + dir[1] * far], [a1[0] + dir[0] * far, a1[1] + dir[1] * far]];
          const id = `${of}sun-${o.id}`;
          return (
            <g key={o.id}>
              <defs>
                <clipPath id={`${id}-c`}>
                  <path d={shapePath(room.points, room.round, true)} />
                </clipPath>
                <linearGradient id={`${id}-g`} gradientUnits="userSpaceOnUse" x1={sp.mid[0]} y1={sp.mid[1]} x2={sp.mid[0] + dir[0] * far} y2={sp.mid[1] + dir[1] * far}>
                  <stop offset="0" stop-opacity={strength * (0.5 + 0.5 * normal)} />
                  <stop offset="1" stop-opacity="0" />
                </linearGradient>
              </defs>
              <polygon points={quad.map((p) => p.join(',')).join(' ')} clip-path={`url(#${id}-c)`} fill={`url(#${id}-g)`} />
            </g>
          );
        })}
    </g>
  );
}

/** The plan darkened at night, over the floor and the furniture, all of `box` or the rooms alone; the lights' glow is drawn above it. */
export function Night({ dark, box, rooms }: { dark: number; box?: Box; rooms: PlanRoom[] }) {
  if (dark <= 0) return null;
  const style = { opacity: 0.32 * dark };
  if (!box) return <path class="plan-night" d={rooms.map((r) => shapePath(r.points, r.round, true)).join('')} style={style} pointer-events="none" />;
  return <rect class="plan-night" x={box.x} y={box.y} width={box.w} height={box.h} style={style} pointer-events="none" />;
}

/** The compass, in a corner of the plan: north turned by the plan's north,
 * and the sun on its ring while it is up. */
export function NorthArrow({ north, azimuth, elevation }: { north?: number; azimuth?: number; elevation?: number }) {
  if (north === undefined) return null;
  const sun = azimuth !== undefined && elevation !== undefined && elevation > 0 ? (azimuth * Math.PI) / 180 : undefined;
  return (
    <div class="plan-north" aria-hidden="true">
      <svg viewBox="-21 -21 42 42" width="42" height="42">
        <g transform={`rotate(${north})`}>
          <path d="M0 -13L4.5 3L0 0.5L-4.5 3Z" class="plan-north-arrow" />
          <path d="M0 13L4.5 3L0 0.5L-4.5 3Z" class="plan-north-tail" />
          <text x="0" y="-15" transform={`rotate(${-north} 0 -15)`} class="plan-north-n">
            N
          </text>
          {sun !== undefined && <circle cx={Math.sin(sun) * 17} cy={-Math.cos(sun) * 17} r="3.6" class="plan-north-sun" />}
        </g>
      </svg>
    </div>
  );
}
