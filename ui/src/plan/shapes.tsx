// What the plan draws besides rooms and walls: furniture from above, and
// doors, windows, shutters and curtains as their device says they are. Each is drawn
// in its own box, its middle at 0,0, x along its wall or its width.
import type { Device } from '../api/types';
import { shown } from '../state/commands';
import { has } from '../home/model';
import { boolText, optionName } from '../text/names';
import type { PieceKind, PlanOpening, PlanPiece } from './model';

/** A piece of furniture's lines, w wide and h deep, its middle at 0,0. */
export function PieceLines({ kind, w, h }: { kind: PieceKind; w: number; h: number }) {
  const x0 = -w / 2;
  const y0 = -h / 2;
  const m = Math.min(w, h);
  switch (kind) {
    case 'bed': {
      const two = w >= 120;
      const pw = two ? w * 0.4 : w * 0.7;
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={4} />
          <rect x={two ? x0 + w * 0.06 : -pw / 2} y={y0 + h * 0.05} width={pw} height={h * 0.15} rx={6} />
          {two && <rect x={w * 0.04} y={y0 + h * 0.05} width={pw} height={h * 0.15} rx={6} />}
          <path d={`M${x0} ${y0 + h * 0.3}H${-x0}`} />
          <path d={`M${x0} ${y0 + h * 0.3}L${x0 + w * 0.25} ${y0 + h * 0.42}`} class="is-thin" />
        </>
      );
    }
    case 'wardrobe':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={2} />
          <path d={`M0 ${y0}V${-y0}`} />
          <path d={`M${x0 + 6} 0H${-x0 - 6}`} class="is-dashed" />
        </>
      );
    case 'nightstand':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={3} />
          <circle r={m * 0.2} />
        </>
      );
    case 'table':
      return <rect x={x0} y={y0} width={w} height={h} rx={Math.abs(w - h) < 10 ? m / 2 : 6} />;
    case 'chair':
      return (
        <>
          <rect x={x0} y={y0 + h * 0.22} width={w} height={h * 0.78} rx={5} />
          <rect x={x0} y={y0} width={w} height={h * 0.18} rx={3} />
        </>
      );
    case 'sofa':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={8} />
          <rect x={x0 + w * 0.1} y={y0} width={w * 0.8} height={h * 0.25} rx={4} />
          <rect x={x0} y={y0} width={w * 0.1} height={h} rx={6} />
          <rect x={-x0 - w * 0.1} y={y0} width={w * 0.1} height={h} rx={6} />
          <path d={`M0 ${y0 + h * 0.25}V${-y0}`} class="is-thin" />
        </>
      );
    case 'toilet':
      return (
        <>
          <rect x={x0 + w * 0.05} y={y0} width={w * 0.9} height={h * 0.25} rx={3} />
          <ellipse cx={0} cy={y0 + h * 0.25 + h * 0.375} rx={w * 0.42} ry={h * 0.36} />
          <ellipse cx={0} cy={y0 + h * 0.25 + h * 0.4} rx={w * 0.25} ry={h * 0.22} class="is-thin" />
        </>
      );
    case 'bathtub':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={6} />
          <rect x={x0 + 7} y={y0 + 7} width={w - 14} height={h - 14} rx={Math.min(30, (h - 14) / 2)} class="is-thin" />
          <circle cx={x0 + w * 0.15} cy={0} r={3} />
        </>
      );
    case 'shower':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={2} />
          <path d={`M${x0} ${y0}L${-x0} ${-y0}M${-x0} ${y0}L${x0} ${-y0}`} class="is-thin" />
          <circle r={5} />
        </>
      );
    case 'sink':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={3} />
          <ellipse cx={0} cy={h * 0.06} rx={w * 0.36} ry={h * 0.32} class="is-thin" />
          <circle cx={0} cy={y0 + h * 0.12} r={2.5} />
        </>
      );
    case 'kitchen': {
      const r = Math.min(h * 0.16, w * 0.06);
      const hx = x0 + w * 0.22;
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={2} />
          {[
            [-1, -1],
            [1, -1],
            [-1, 1],
            [1, 1],
          ].map(([a, b], i) => (
            <circle key={i} cx={hx + (a! * w) / 12} cy={(b! * h) / 5} r={r} class="is-thin" />
          ))}
          <rect x={w * 0.12} y={y0 + h * 0.18} width={w * 0.22} height={h * 0.64} rx={4} class="is-thin" />
          <circle cx={w * 0.23} cy={y0 + h * 0.1} r={2.5} />
        </>
      );
    }
    case 'tv':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={2} />
          <path d={`M${x0 + 4} ${h * 0.15}H${-x0 - 4}`} class="is-thin" />
        </>
      );
    case 'laptop':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h * 0.2} rx={1.5} />
          <rect x={x0} y={y0 + h * 0.22} width={w} height={h * 0.78} rx={2} />
          <rect x={x0 + w * 0.3} y={y0 + h * 0.68} width={w * 0.4} height={h * 0.2} rx={1} class="is-thin" />
        </>
      );
    case 'printer':
      return (
        <>
          <rect x={x0} y={y0 + h * 0.18} width={w} height={h * 0.82} rx={3} />
          <rect x={x0 + w * 0.2} y={y0} width={w * 0.6} height={h * 0.3} rx={1} class="is-thin" />
          <path d={`M${x0 + w * 0.15} ${y0 + h * 0.62}H${-x0 - w * 0.15}`} class="is-thin" />
          <circle cx={-x0 - w * 0.14} cy={y0 + h * 0.4} r={Math.max(1.2, m * 0.05)} />
        </>
      );
    case 'hub': {
      const ports = Math.max(3, Math.min(8, Math.round(w / 6)));
      const pw = (w * 0.8) / ports;
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={3} />
          {Array.from({ length: ports }, (_, i) => (
            <rect key={i} x={x0 + w * 0.1 + i * pw + pw * 0.15} y={-y0 - h * 0.38} width={pw * 0.7} height={h * 0.24} rx={0.6} class="is-thin" />
          ))}
          {[0, 1, 2].map((i) => (
            <circle key={i} cx={x0 + w * 0.14 + i * w * 0.08} cy={y0 + h * 0.28} r={Math.max(0.8, m * 0.06)} class="plan-led" />
          ))}
        </>
      );
    }
    case 'bicycle': {
      // From above: two thin wheels in a line, the frame between, the handlebar across.
      const wl = w * 0.36;
      return (
        <>
          <rect x={x0} y={-h * 0.06} width={wl} height={h * 0.12} rx={h * 0.06} />
          <rect x={-x0 - wl} y={-h * 0.06} width={wl} height={h * 0.12} rx={h * 0.06} />
          <path d={`M${x0 + wl * 0.6} 0H${-x0 - wl * 0.6}`} />
          <path d={`M${x0 + w * 0.22} ${y0 + h * 0.08}V${-y0 - h * 0.08}`} />
          <ellipse cx={w * 0.12} cy={0} rx={w * 0.06} ry={h * 0.12} class="is-thin" />
        </>
      );
    }
    case 'motorbike': {
      const wl = w * 0.3;
      return (
        <>
          <rect x={x0} y={-h * 0.1} width={wl} height={h * 0.2} rx={h * 0.1} />
          <rect x={-x0 - wl} y={-h * 0.1} width={wl} height={h * 0.2} rx={h * 0.1} />
          <rect x={x0 + w * 0.22} y={-h * 0.22} width={w * 0.56} height={h * 0.44} rx={h * 0.2} />
          <path d={`M${x0 + w * 0.2} ${y0 + h * 0.05}V${-y0 - h * 0.05}`} />
          <rect x={w * 0.02} y={-h * 0.13} width={w * 0.22} height={h * 0.26} rx={h * 0.1} class="is-thin" />
        </>
      );
    }
    case 'skylight':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={2} />
          <rect x={x0 + w * 0.08} y={y0 + h * 0.08} width={w * 0.84} height={h * 0.84} rx={1} class="is-thin plan-glass" />
          <path d={`M${x0 + w * 0.08} ${y0 + h * 0.08}L${-x0 - w * 0.08} ${-y0 - h * 0.08}M${-x0 - w * 0.08} ${y0 + h * 0.08}L${x0 + w * 0.08} ${-y0 - h * 0.08}`} class="is-thin" />
        </>
      );
    case 'mailbox':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={Math.min(w, h) * 0.3} />
          <path d={`M${x0 + w * 0.22} ${y0 + h * 0.4}H${-x0 - w * 0.22}`} />
          <path d={`M${-x0 - w * 0.12} ${y0 + h * 0.15}V${-y0 - h * 0.3}H${-x0 - w * 0.3}`} class="is-thin" />
        </>
      );
    case 'heater': {
      const n = Math.max(2, Math.round(w / 9));
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={2} />
          <path d={Array.from({ length: n - 1 }, (_, i) => `M${x0 + ((i + 1) * w) / n} ${y0}V${-y0}`).join('')} class="is-thin" />
        </>
      );
    }
    case 'plant':
      return (
        <>
          <circle r={m * 0.48} class="is-thin" />
          {[0, 72, 144, 216, 288].map((a) => (
            <ellipse key={a} cx={0} cy={-m * 0.22} rx={m * 0.1} ry={m * 0.22} transform={`rotate(${a})`} />
          ))}
        </>
      );
    case 'lamp':
      return (
        <>
          <circle r={m * 0.45} />
          <circle r={m * 0.16} />
        </>
      );
    case 'car':
      return (
        <>
          <rect x={x0} y={y0} width={w} height={h} rx={h * 0.28} />
          <path d={`M${x0 + w * 0.3} ${y0 + h * 0.12}Q${x0 + w * 0.25} 0 ${x0 + w * 0.3} ${-y0 - h * 0.12}`} />
          <path d={`M${x0 + w * 0.78} ${y0 + h * 0.15}Q${x0 + w * 0.84} 0 ${x0 + w * 0.78} ${-y0 - h * 0.15}`} />
          <path d={`M${x0 + w * 0.3} ${y0 + h * 0.12}H${x0 + w * 0.78}M${x0 + w * 0.3} ${-y0 - h * 0.12}H${x0 + w * 0.78}`} class="is-thin" />
        </>
      );
  }
}

/** A piece on the plan: its lines turned and placed. */
export function PieceOnPlan({ p, s, selected, devices }: { p: PlanPiece; s: number; selected?: boolean; devices?: Map<string, Device> }) {
  const sky = p.kind === 'skylight' && devices && p.device ? skylightState(p, devices) : null;
  return (
    <g class={`plan-piece${selected ? ' is-selected' : ''}${sky?.open ? ' is-open' : ''}`} data-k="piece" data-id={p.id} transform={`translate(${p.x} ${p.y}) rotate(${p.rot})`} stroke-width={Math.max(1.2, 1.1 * s)}>
      <rect x={-p.w / 2} y={-p.h / 2} width={p.w} height={p.h} class="plan-piece-hit" />
      <PieceLines kind={p.kind} w={p.w} h={p.h} />
      {sky && sky.closed > 0 && <rect x={-p.w / 2} y={-p.h / 2} width={p.w} height={p.h * sky.closed} class="plan-shutter plan-move" style={{ opacity: 0.5 }} />}
      {selected && <rect x={-p.w / 2 - 4 * s} y={-p.h / 2 - 4 * s} width={p.w + 8 * s} height={p.h + 8 * s} class="plan-piece-sel" stroke-width={2 * s} />}
    </g>
  );
}

/** A small picture of a piece, for the list to choose from. */
export function PieceIcon({ kind, w, h }: { kind: PieceKind; w: number; h: number }) {
  const pad = Math.max(w, h) * 0.08;
  return (
    <svg class="plan-piece-icon" viewBox={`${-w / 2 - pad} ${-h / 2 - pad} ${w + 2 * pad} ${h + 2 * pad}`} aria-hidden="true">
      <g class="plan-piece" stroke-width={Math.max(w, h) / 30}>
        <PieceLines kind={kind} w={w} h={h} />
      </g>
    </svg>
  );
}

/** One device's state, from its part that has the capability (the part named, when there is one). */
function read(devices: Map<string, Device>, id: string | undefined, part: string | undefined, cap: string, value: string): unknown {
  const d = id ? devices.get(id) : undefined;
  if (!d) return undefined;
  const p = (part ? d.parts.filter((x) => x.id === part) : d.parts).find((x) => has(x, cap));
  return p ? shown(d.id, p.id, cap, value).data : undefined;
}

/** What an opening's devices say: open or closed (its contact sensor), how far open (its motor), locked or not (its lock).
 * A plan saved before motors had their own field names a blind or shutter as `device`: that counts as its motor. */
export function openingState(o: PlanOpening, devices: Map<string, Device>): { open?: boolean; pos?: number; lock?: 'locked' | 'unlocked' | 'jammed'; linked: boolean } {
  const open = read(devices, o.device, o.part, 'contact', 'open');
  const motor = o.motor ?? (o.device && devices.get(o.device)?.parts.some((p) => has(p, 'window_covering')) ? o.device : undefined);
  const pos = read(devices, motor, o.motor ? o.motor_part : o.part, 'window_covering', 'position');
  const lock = read(devices, o.lock, o.lock_part, 'lock', 'state');
  return {
    open: typeof open === 'boolean' ? open : undefined,
    pos: typeof pos === 'number' ? pos : undefined,
    lock: lock === 'locked' || lock === 'unlocked' || lock === 'jammed' ? lock : undefined,
    linked: !!(o.device || o.motor || o.lock),
  };
}

/** Curtains across a window, from both ends: `closed` 0 gathered at the ends, 1 drawn shut. */
function Curtains({ half, y, closed, s }: { half: number; y: number; closed: number; s: number }) {
  const reach = Math.max(10, closed * half);
  const wave = (from: number, dir: 1 | -1) => {
    const n = Math.max(2, Math.round(reach / 6));
    let d = `M${from} ${y}`;
    for (let i = 1; i <= n; i++) d += `L${from + (dir * reach * i) / n} ${y + (i % 2 ? 3 : -3)}`;
    return d;
  };
  return (
    <>
      <path d={wave(-half, 1)} class="plan-curtain" stroke-width={Math.max(1.4, 1.2 * s)} />
      <path d={wave(half, -1)} class="plan-curtain" stroke-width={Math.max(1.4, 1.2 * s)} />
    </>
  );
}

/** A padlock in the middle of a door: closed and green when locked, open and amber when not, red when jammed. */
function Padlock({ state, s, x }: { state: 'locked' | 'unlocked' | 'jammed'; s: number; x: number }) {
  const k = 9.5 * s;
  return (
    <g class={`plan-lock is-${state}`} transform={`translate(${x} 0) scale(${k / 10})`}>
      <circle r={11} class="plan-lock-ring" />
      <rect x={-5} y={-1} width={10} height={8} rx={1.5} />
      <path d={state === 'unlocked' ? 'M-3 -1V-4a3 3 0 0 1 6 0' : 'M-3 -1V-4a3 3 0 0 1 6 0V-1'} class="plan-lock-shackle" />
    </g>
  );
}

/** A door, a window and what covers it as they are now, moving smoothly when
 * that changes. Without a device a door is open and a window closed, its
 * shutter up and its curtains open; a roller door, a shutter or curtains show
 * how far they are closed; a lock shows locked or not. */
export function OpeningLines({ o, thick, s, devices, title }: { o: PlanOpening; thick: number; s: number; devices: Map<string, Device>; title: string }) {
  const st = openingState(o, devices);
  const half = o.width / 2;
  const t = thick;
  const f = o.flip ?? 0;
  const line = Math.max(2.5, 1.8 * s);
  const thin = Math.max(1.2, 1.1 * s);
  const said = [st.pos !== undefined ? `${Math.round(st.pos)} %` : null, st.open === undefined ? null : boolText('contact', 'open', st.open), st.lock ? optionName(st.lock) : null].filter(Boolean).join(' · ');
  const label = said ? `${title} · ${said}` : title;
  // The lock on the latch side, away from the hinge.
  const lock = st.lock ? <Padlock state={st.lock} s={s} x={(f & 1 ? -1 : 1) * half * 0.55} /> : null;
  if (o.kind === 'door') {
    const style = o.style ?? 'swing';
    if (style === 'passage') return <title>{label}</title>;
    if (style === 'roller') {
      // How far down: from its motor's position, else its sensor, else up.
      const down = st.pos !== undefined ? 1 - st.pos / 100 : st.open === false ? 1 : 0;
      return (
        <>
          <title>{label}</title>
          <rect x={-half} y={-t * 0.3} width={o.width} height={t * 0.6} class="plan-roller plan-move" style={{ transform: `scaleX(${Math.max(0.001, down)})`, transformOrigin: `${-half}px 0px`, opacity: down > 0 ? 0.35 + 0.65 * down : 0 }} />
          <path d={`M${-half} 0H${half}`} class="plan-track" stroke-width={thin} stroke-dasharray={`${4 * s} ${3 * s}`} />
          {lock}
        </>
      );
    }
    const open = st.open ?? (st.pos !== undefined ? st.pos > 0 : true);
    if (style === 'sliding') {
      // A fixed half and one that slides over it when open.
      return (
        <>
          <g transform={`scale(${f & 1 ? -1 : 1} ${f & 2 ? -1 : 1})`} class={st.linked ? (open ? 'is-open' : 'is-closed') : ''}>
            <title>{label}</title>
            <rect x={-half} y={-t * 0.3} width={half} height={t * 0.22} class="plan-panel" stroke-width={thin} />
            <rect x={0} y={t * 0.08} width={half} height={t * 0.22} class="plan-panel is-moving plan-move" stroke-width={thin} style={{ transform: `translateX(${open ? -half + 2 : 0}px)` }} />
          </g>
          {lock}
        </>
      );
    }
    // On hinges: the leaf turns about its hinge, a quarter turn open; the arc fades with it.
    return (
      <>
        <g transform={`scale(${f & 1 ? -1 : 1} ${f & 2 ? -1 : 1})`} class={st.linked ? (open ? 'is-open' : 'is-closed') : ''}>
          <title>{label}</title>
          <path d={`M${half} 0A${o.width} ${o.width} 0 0 0 ${-half} ${-o.width}`} class="plan-swing plan-move" stroke-width={thin} style={{ opacity: open ? 1 : 0 }} />
          <path d={`M${-half} 0H${half}`} class="plan-leaf plan-move" stroke-width={line} style={{ transform: `rotate(${open ? -90 : 0}deg)`, transformOrigin: `${-half}px 0px` }} />
        </g>
        {lock}
      </>
    );
  }
  // A window: glass, opened outwards when its sensor says so; its shutter outside, or curtains inside.
  const open = st.open === true;
  const down = o.cover ? (st.pos !== undefined ? 1 - st.pos / 100 : 0) : 0;
  const side = f & 2 ? -1 : 1;
  return (
    <g class={st.linked ? (open ? 'is-open' : 'is-closed') : ''}>
      <title>{label}</title>
      <path d={`M${-half} ${-t / 4}H${0}`} class="plan-pane plan-move" stroke-width={thin * (open ? 1.4 : 1)} style={{ transform: `rotate(${open ? -28 : 0}deg)`, transformOrigin: `${-half}px ${-t / 4}px` }} />
      <path d={`M${half} ${-t / 4}H${0}`} class="plan-pane plan-move" stroke-width={thin * (open ? 1.4 : 1)} style={{ transform: `rotate(${open ? 28 : 0}deg)`, transformOrigin: `${half}px ${-t / 4}px` }} />
      <path d={`M${-half} ${t / 4}H${half}`} class="plan-pane" stroke-width={thin} />
      <path d={`M${-half} ${-t / 2}V${t / 2}M${half} ${-t / 2}V${t / 2}`} class="plan-pane" stroke-width={thin} />
      {o.cover === 'curtain' && (
        <g transform={`scale(1 ${-side})`}>
          <Curtains half={half} y={t / 2 + 7} closed={down} s={s} />
        </g>
      )}
      {o.cover === 'shutter' && (
        <g transform={`scale(1 ${side})`}>
          <rect x={-half} y={t / 2 + 3} width={o.width} height={7} class="plan-shutter-box" stroke-width={thin} />
          <rect x={-half} y={t / 2 + 3} width={o.width} height={7} class="plan-shutter plan-move" style={{ opacity: down > 0 ? 0.25 + 0.75 * down : 0 }} />
        </g>
      )}
    </g>
  );
}

/** A skylight's state, as its sensor or blind says: open, and how far its blind is closed. */
export function skylightState(p: PlanPiece, devices: Map<string, Device>): { open?: boolean; closed: number } {
  const open = read(devices, p.device, p.part, 'contact', 'open');
  const pos = read(devices, p.device, p.part, 'window_covering', 'position');
  return { open: typeof open === 'boolean' ? open : undefined, closed: typeof pos === 'number' ? 1 - pos / 100 : 0 };
}

/** A text on the plan, its middle at x, y. */
export function LabelOnPlan({ l, s, selected }: { l: { id: string; text: string; x: number; y: number; size?: number; rot: number }; s: number; selected?: boolean }) {
  const size = l.size ?? 18;
  return (
    <g class={`plan-text${selected ? ' is-selected' : ''}`} data-k="label" data-id={l.id} transform={`translate(${l.x} ${l.y}) rotate(${l.rot})`}>
      <text font-size={size} stroke-width={Math.max(2, size / 5)}>
        {l.text}
      </text>
      {selected && <rect x={-(l.text.length * size * 0.3) - 6 * s} y={-size * 0.75} width={l.text.length * size * 0.6 + 12 * s} height={size * 1.3} class="plan-piece-sel" stroke-width={2 * s} />}
    </g>
  );
}
