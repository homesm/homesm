// The plan itself: an SVG in centimetres, drawn and used in the browser.
// Viewing: drag or two fingers to move, the wheel or a pinch to zoom; a tap
// on a device switches it, a long press (or a device that cannot be
// switched) opens it. Editing: select and move, a room's shape dragged on
// the grid, walls corner by corner, doors and windows on a wall, furniture
// put down; corners snap to the grid and to other corners, walls keep
// straight unless Shift, and a corner chosen can be rounded. Doors and
// windows linked to a sensor or a blind are drawn as it says they are.
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { Device } from '../api/types';
import { Icon } from '../kit/icons';
import { IconButton } from '../kit/kit';
import { toggle } from '../controls/controls';
import { planIcons } from '../state/prefs';
import { deviceIcon, has } from '../home/model';
import { lang, t } from '../text/t';
import { boolText } from '../text/names';
import {
  DOOR,
  WINDOW,
  gridAt,
  bounds,
  centroid,
  areaM2,
  dist,
  fitted,
  lengthText,
  nearestCorner,
  nearestWall,
  newId,
  onSegment,
  openingSpot,
  rect,
  shift,
  snapPt,
  withCorner,
  roundAfterCorner,
  PIECES,
  type PieceKind,
  type Plan,
  type PlanItem,
  type Pt,
  type Sel,
  type View,
} from './model';
import { Floor, useLook } from './Floor';
import { NAME, namePlaces } from './names';
import { LabelOnPlan } from './shapes';
import { useSize } from './size';
import { member, NetworkLines, networkCount, useNetworkMap } from './network';
import { relative } from '../text/format';
import { may } from '../state/system';
import { NorthArrow, useDaylight } from './light';
import { PeopleOnPlan } from './people';
import { DeviceCard } from './DeviceCard';

export type { Sel } from './model';
export type Tool = 'select' | 'room' | 'wall' | 'door' | 'window' | 'furniture' | 'text' | 'void';
/** A corner of the room or wall chosen, to round. */
export type Corner = { of: 'room' | 'wall' | 'void'; id: string; i: number } | null;

export type { View } from './model';

export interface Editing {
  tool: Tool;
  /** The room a new shape is for. */
  room?: string;
  /** How thick a new wall is. */
  thick: number;
  /** The furniture the Furniture tool puts down. */
  piece?: PieceKind;
}

/** Changes to the plan: `mark` starts one step of "Undo"; `live` changes it within that step; `commit` does both. */
export interface Changes {
  mark: () => void;
  live: (p: Plan) => void;
  commit: (p: Plan) => void;
}

type Act =
  | { t: 'pan'; from: Pt; view: View }
  | { t: 'rect'; a: Pt; b: Pt }
  | { t: 'room'; id: string; from: Pt; orig: Pt[] }
  | { t: 'wall'; id: string; from: Pt; orig: Pt[] }
  | { t: 'corner'; of: 'room' | 'wall' | 'void'; id: string; i: number }
  | { t: 'item'; id: string; from: Pt; orig: Pt }
  | { t: 'piece'; id: string; from: Pt; orig: Pt }
  | { t: 'label'; id: string; from: Pt; orig: Pt }
  | { t: 'void'; id: string; from: Pt; orig: Pt[] }
  | { t: 'slide'; id: string }
  | { t: 'press'; id: string; at: Pt; moved: boolean; done: boolean };

const LONG = 550;

/** Centimetres to a pixel from which the plan is seen from afar, as a whole floor is on a phone: the devices are small there and without their values, which come with zooming in. */
const FAR = 3;

/** What the network's bar says: how many of its devices are here and elsewhere, and where it starts. */
function netBar(n: { wifi: boolean; here: number; elsewhere: number; hub: boolean }) {
  const said = t(n.wifi ? 'plan.wifi_shown' : 'plan.net_shown', { count: n.here, elsewhere: n.elsewhere });
  return n.hub ? said : `${said} · ${t(n.wifi ? 'plan.wifi_no_hub' : 'plan.net_hub_elsewhere')}`;
}

function Marker({ item, d, s, selected, ghost, dim }: { item: PlanItem; d: Device; s: number; selected?: boolean; ghost?: boolean; dim?: boolean }) {
  const look = useLook(d);
  const small = planIcons.value === 'small' || s > FAR;
  const r = (small ? 9 : 17) * s;
  const fill = look.offline ? 'var(--surface)' : look.on ? (look.swatch ?? 'var(--on)') : 'var(--surface)';
  return (
    <g class={`plan-item${look.on ? ' is-on' : ''}${look.offline ? ' is-offline' : ''}${ghost ? ' is-ghost' : ''}${dim ? ' is-dim' : ''}`} data-k="item" data-id={d.id} transform={`translate(${item.x} ${item.y})`}>
      <title>{`${d.name}${look.offline ? ` · ${t('quality.offline')}` : look.on !== undefined ? ` · ${boolText('onoff', 'on', look.on)}` : look.value ? ` · ${look.value}` : ''}`}</title>
      {look.on && <circle r={r * 1.9} class="plan-glow" style={{ fill: look.swatch ?? 'var(--on)' }} />}
      <circle r={r} class="plan-dot" style={{ fill }} stroke-width={(selected ? 3 : 1.5) * s} />
      <g transform={`translate(${-r * 0.62} ${-r * 0.62})`} class="plan-icon">
        <Icon name={deviceIcon(d)} size={r * 1.24} />
      </g>
      {look.value && s <= FAR && (
        <text y={r + (small ? 10 : 14) * s} class="plan-value" font-size={(small ? 10 : 12) * s} stroke-width={4 * s}>
          {look.value}
        </text>
      )}
    </g>
  );
}

export function Canvas({
  plan,
  edit,
  editing,
  sel,
  setSel,
  corner,
  setCorner,
  onPlaced,
  net,
  setNet,
  changes,
  view,
  setView,
  names,
  devices,
  carry,
  onCarried,
  fitKey,
  arrived,
}: {
  plan: Plan;
  edit: boolean;
  editing: Editing;
  sel: Sel;
  setSel: (s: Sel) => void;
  corner: Corner;
  setCorner: (c: Corner) => void;
  /** A piece of furniture or a text was put down: the page goes back to Select. */
  onPlaced: () => void;
  /** The network drawn from its coordinator, when one is. */
  net: string | null;
  setNet: (n: string | null) => void;
  changes: Changes;
  view: View | null;
  setView: (v: View) => void;
  names: Map<string, string>;
  devices: Map<string, Device>;
  /** A device dragged from the list of those not on the plan yet. */
  carry: { device: string; x: number; y: number } | null;
  onCarried: () => void;
  /** Changes when the plan should be fitted to the screen again (another floor). */
  fitKey: string;
  /** The floor's plan was read: until then `plan` is not that floor's. */
  arrived: boolean;
}) {
  // The device whose card is open, in view mode.
  const [info, setInfo] = useState<string | null>(null);
  // The shown network's map, when its module reads one.
  const mesh = useNetworkMap(edit ? null : net);
  const svg = useRef<SVGSVGElement>(null);
  const px = useSize(svg, [800, 520]);
  const act = useRef<Act | null>(null);
  const [rectNow, setRectNow] = useState<Pt[] | null>(null);
  const [draft, setDraft] = useState<Pt[]>([]);
  const [cursor, setCursor] = useState<Pt | null>(null);
  const [hover, setHover] = useState<{ wall: string; seg: number; at: number } | null>(null);
  const pointers = useRef(new Map<number, Pt>());
  const pinch = useRef<{ d: number; mid: Pt; view: View } | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const planRef = useRef(plan);
  planRef.current = plan;

  /** The person moved or zoomed the view: it is theirs until it is fitted again. */
  const theirs = useRef(false);
  const look = (to: View) => {
    theirs.current = true;
    setView(to);
  };
  const fit = () => {
    theirs.current = false;
    const b = bounds(planRef.current);
    setView(fitted(b, px));
  };
  useEffect(() => {
    if (!view) fit();
  }, [view, px[0], px[1]]);
  useEffect(() => fit(), [fitKey]);
  // The floor's plan arrives after its canvas is drawn: fitted then, once, unless the person moved the view meanwhile.
  useEffect(() => {
    if (arrived && !theirs.current) fit();
  }, [arrived]);

  const v = view ?? { x: 0, y: 0, w: 1200 };
  const h = (v.w * px[1]) / px[0];
  /** Centimetres per pixel: what keeps labels and handles the same size on the screen. */
  const s = v.w / px[0];
  const far = s > FAR;
  const small = planIcons.value === 'small' || far;
  /** Where the rooms' names stand: worked out again when the plan, a name or the zoom changes, not when the view moves. */
  const named = useMemo(() => {
    const r = (small ? 10 : 18) * s;
    const value = (small ? 6 : 7) * s;
    const signs = plan.items.flatMap((i) => {
      const d = devices.get(i.device);
      if (!d) return [];
      // A sensor's value stands under its sign.
      const says = !far && !d.parts.some((p) => has(p, 'onoff'));
      return [{ at: { x: i.x, y: i.y, w: r, h: r }, ...(says ? { value: { x: i.x, y: i.y + r + value, w: 22 * s, h: value } } : {}) }];
    });
    return namePlaces(plan.rooms, names, s, signs, plan.labels, far && !edit);
  }, [plan, names, devices, s, small, edit]);
  // The grid follows the zoom, and corners snap to the lines shown: 10 cm when close.
  const grid = gridAt(s);
  const step = grid.minor;

  const toWorld = (cx: number, cy: number): Pt => {
    const r = svg.current!.getBoundingClientRect();
    return [v.x + ((cx - r.left) * v.w) / r.width, v.y + ((cy - r.top) * h) / r.height];
  };
  /** Where a new corner goes: another corner nearby, else the grid. */
  const place = (p: Pt): Pt => nearestCorner(planRef.current, p, 12 * s) ?? snapPt(p, step);
  /** A wall's next corner: straight across or along from the last unless Shift. */
  const straight = (p: Pt, free: boolean): Pt => {
    const last = draft[draft.length - 1];
    if (!last || free) return p;
    const dx = Math.abs(p[0] - last[0]);
    const dy = Math.abs(p[1] - last[1]);
    if (dy < dx * 0.18) return [p[0], last[1]];
    if (dx < dy * 0.18) return [last[0], p[1]];
    return p;
  };

  const zoomAt = (factor: number, at: Pt) => {
    const w = Math.max(150, Math.min(20000, v.w * factor));
    look({ x: at[0] - ((at[0] - v.x) * w) / v.w, y: at[1] - ((at[1] - v.y) * w) / v.w, w });
  };

  const finishWall = () => {
    const pts = draft.filter((p, i) => i === 0 || dist(p, draft[i - 1]!) > 1);
    setDraft([]);
    setCursor(null);
    if (pts.length < 2) return;
    const wall = { id: newId('w'), points: pts, thick: editing.thick };
    changes.commit({ ...planRef.current, walls: [...planRef.current.walls, wall] });
    setSel({ kind: 'wall', id: wall.id });
  };

  const removeSel = () => {
    const p = planRef.current;
    if (!sel) return;
    if (sel.kind === 'room') changes.commit({ ...p, rooms: p.rooms.filter((r) => r.place !== sel.id) });
    if (sel.kind === 'wall') changes.commit({ ...p, walls: p.walls.filter((w) => w.id !== sel.id), openings: p.openings.filter((o) => o.wall !== sel.id) });
    if (sel.kind === 'opening') changes.commit({ ...p, openings: p.openings.filter((o) => o.id !== sel.id) });
    if (sel.kind === 'item') changes.commit({ ...p, items: p.items.filter((i) => i.device !== sel.id) });
    if (sel.kind === 'piece') changes.commit({ ...p, furniture: p.furniture.filter((f) => f.id !== sel.id) });
    if (sel.kind === 'label') changes.commit({ ...p, labels: p.labels.filter((l) => l.id !== sel.id) });
    if (sel.kind === 'void') changes.commit({ ...p, voids: p.voids.filter((x) => x.id !== sel.id) });
    setSel(null);
  };

  // Keys while editing: Escape, Enter, Delete.
  useEffect(() => {
    if (!edit) return;
    const key = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement)?.tagName;
      if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return;
      if (e.key === 'Escape') {
        if (draft.length) setDraft([]);
        else setSel(null);
        setCursor(null);
      } else if (e.key === 'Enter' && draft.length) finishWall();
      else if ((e.key === 'Delete' || e.key === 'Backspace') && sel) {
        e.preventDefault();
        removeSel();
      }
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });
  useEffect(() => {
    if (!info) return;
    const key = (e: KeyboardEvent) => e.key === 'Escape' && setInfo(null);
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [info]);
  useEffect(() => setInfo(null), [edit, fitKey]);
  useEffect(() => {
    if (!net) return;
    const key = (e: KeyboardEvent) => e.key === 'Escape' && setNet(null);
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [net]);
  // A tool given up leaves no half-drawn wall.
  useEffect(() => {
    setDraft([]);
    setCursor(null);
    setHover(null);
  }, [editing.tool, edit]);

  // A device carried from the list: dropped on the plan, it is placed there.
  useEffect(() => {
    if (!carry) return;
    const up = (e: PointerEvent) => {
      const r = svg.current?.getBoundingClientRect();
      if (r && e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom) {
        const [x, y] = snapPt(toWorld(e.clientX, e.clientY), 5);
        const p = planRef.current;
        changes.commit({ ...p, items: [...p.items.filter((i) => i.device !== carry.device), { device: carry.device, x, y }] });
        setSel({ kind: 'item', id: carry.device });
      }
      onCarried();
    };
    window.addEventListener('pointerup', up);
    return () => window.removeEventListener('pointerup', up);
  }, [carry?.device]);

  const target = (e: Event) => {
    const el = (e.target as Element).closest('[data-k]') as SVGElement | null;
    return el ? { k: el.dataset.k!, id: el.dataset.id ?? '', of: el.dataset.of as 'room' | 'wall' | undefined, i: Number(el.dataset.i ?? -1) } : null;
  };

  const down = (e: PointerEvent) => {
    if (e.button !== 0 && e.pointerType === 'mouse') return;
    try {
      svg.current?.setPointerCapture(e.pointerId);
    } catch {
      /* A pointer the browser no longer knows: the drag goes on without capture. */
    }
    pointers.current.set(e.pointerId, [e.clientX, e.clientY]);
    if (pointers.current.size === 2) {
      // Two fingers: a pinch, whatever the first one started.
      const [a, b] = [...pointers.current.values()] as [Pt, Pt];
      act.current = null;
      clearTimeout(timer.current);
      pinch.current = { d: dist(a, b), mid: toWorld((a[0] + b[0]) / 2, (a[1] + b[1]) / 2), view: v };
      return;
    }
    const w = toWorld(e.clientX, e.clientY);
    const tg = target(e);
    const p = planRef.current;
    if (!edit) {
      if (tg?.k === 'item') {
        act.current = { t: 'press', id: tg.id, at: [e.clientX, e.clientY], moved: false, done: false };
        timer.current = setTimeout(() => {
          const a = act.current;
          if (a?.t === 'press' && !a.moved) {
            a.done = true;
            setInfo(a.id);
          }
        }, LONG);
      } else {
        setInfo(null);
        act.current = { t: 'pan', from: [e.clientX, e.clientY], view: v };
      }
      return;
    }
    const tool = editing.tool;
    if (tool === 'wall') {
      const q = place(straight(w, e.shiftKey));
      const first = draft[0];
      if (draft.length >= 3 && first && dist(q, first) < 1) {
        // Back at the first corner: the wall goes round.
        setDraft([...draft, first]);
        setTimeout(finishWall, 0);
        return;
      }
      setDraft([...draft, q]);
      return;
    }
    if (tool === 'room') {
      if (!editing.room) return;
      const a = snapPt(w, step);
      act.current = { t: 'rect', a, b: a };
      setRectNow(rect(a, a));
      return;
    }
    if (tool === 'text') {
      const [x, y] = snapPt(w, step);
      const l = { id: newId('l'), text: t('plan.label_new'), x, y, rot: 0 };
      changes.commit({ ...p, labels: [...p.labels, l] });
      setSel({ kind: 'label', id: l.id });
      onPlaced();
      return;
    }
    if (tool === 'void') {
      const a = snapPt(w, step);
      act.current = { t: 'rect', a, b: a };
      setRectNow(rect(a, a));
      return;
    }
    if (tool === 'furniture') {
      const kind = editing.piece;
      const size = PIECES.find((x) => x.kind === kind);
      if (!kind || !size) return;
      const [x, y] = snapPt(w, step);
      const f = { id: newId('f'), kind, x, y, w: size.w, h: size.h, rot: 0 };
      changes.commit({ ...p, furniture: [...p.furniture, f] });
      setSel({ kind: 'piece', id: f.id });
      onPlaced();
      return;
    }
    if (tool === 'door' || tool === 'window') {
      const near = nearestWall(p.walls, w, 30 * s);
      if (!near) return;
      const width = tool === 'door' ? DOOR : WINDOW;
      const len = dist(near.wall.points[near.seg]!, near.wall.points[near.seg + 1]!);
      const half = Math.min(0.5, width / 2 / Math.max(len, 1));
      const o = { id: newId('o'), kind: tool, wall: near.wall.id, seg: near.seg, at: Math.max(half, Math.min(1 - half, near.at)), width: Math.min(width, len), flip: 0 as const };
      changes.commit({ ...p, openings: [...p.openings, o] });
      setSel({ kind: 'opening', id: o.id });
      return;
    }
    // Select and move.
    if (tg?.k === 'corner' && tg.of) {
      setCorner({ of: tg.of, id: tg.id, i: tg.i });
      changes.mark();
      act.current = { t: 'corner', of: tg.of, id: tg.id, i: tg.i };
      return;
    }
    if (tg?.k === 'item') {
      const it = p.items.find((i) => i.device === tg.id);
      if (!it) return;
      setSel({ kind: 'item', id: tg.id });
      changes.mark();
      act.current = { t: 'item', id: tg.id, from: w, orig: [it.x, it.y] };
      return;
    }
    if (tg?.k === 'label') {
      const l = p.labels.find((x) => x.id === tg.id);
      if (!l) return;
      setSel({ kind: 'label', id: tg.id });
      changes.mark();
      act.current = { t: 'label', id: tg.id, from: w, orig: [l.x, l.y] };
      return;
    }
    if (tg?.k === 'void') {
      const vd = p.voids.find((x) => x.id === tg.id);
      if (!vd) return;
      setSel({ kind: 'void', id: tg.id });
      changes.mark();
      act.current = { t: 'void', id: tg.id, from: w, orig: vd.points };
      return;
    }
    if (tg?.k === 'piece') {
      const f = p.furniture.find((x) => x.id === tg.id);
      if (!f) return;
      setSel({ kind: 'piece', id: tg.id });
      changes.mark();
      act.current = { t: 'piece', id: tg.id, from: w, orig: [f.x, f.y] };
      return;
    }
    if (tg?.k === 'opening') {
      setSel({ kind: 'opening', id: tg.id });
      changes.mark();
      act.current = { t: 'slide', id: tg.id };
      return;
    }
    if (tg?.k === 'wall') {
      const wl = p.walls.find((x) => x.id === tg.id);
      if (!wl) return;
      setSel({ kind: 'wall', id: tg.id });
      changes.mark();
      act.current = { t: 'wall', id: tg.id, from: w, orig: wl.points };
      return;
    }
    if (tg?.k === 'room') {
      const rm = p.rooms.find((x) => x.place === tg.id);
      if (!rm) return;
      setSel({ kind: 'room', id: tg.id });
      changes.mark();
      act.current = { t: 'room', id: tg.id, from: w, orig: rm.points };
      return;
    }
    setSel(null);
    act.current = { t: 'pan', from: [e.clientX, e.clientY], view: v };
  };

  const move = (e: PointerEvent) => {
    if (pointers.current.has(e.pointerId)) pointers.current.set(e.pointerId, [e.clientX, e.clientY]);
    if (pinch.current && pointers.current.size === 2) {
      const [a, b] = [...pointers.current.values()] as [Pt, Pt];
      const pv = pinch.current.view;
      const w2 = Math.max(150, Math.min(20000, (pv.w * pinch.current.d) / Math.max(dist(a, b), 1)));
      const r = svg.current!.getBoundingClientRect();
      const mx = ((a[0] + b[0]) / 2 - r.left) / r.width;
      const my = ((a[1] + b[1]) / 2 - r.top) / r.height;
      look({ x: pinch.current.mid[0] - mx * w2, y: pinch.current.mid[1] - (my * w2 * px[1]) / px[0], w: w2 });
      return;
    }
    const w = toWorld(e.clientX, e.clientY);
    const a = act.current;
    const p = planRef.current;
    if (edit && editing.tool === 'wall') setCursor(draft.length ? place(straight(w, e.shiftKey)) : place(w));
    if (edit && (editing.tool === 'door' || editing.tool === 'window') && !a) {
      const near = nearestWall(p.walls, w, 30 * s);
      setHover(near ? { wall: near.wall.id, seg: near.seg, at: near.at } : null);
    }
    if (!a) return;
    switch (a.t) {
      case 'press':
        if (dist(a.at, [e.clientX, e.clientY]) > 8) {
          a.moved = true;
          clearTimeout(timer.current);
          act.current = { t: 'pan', from: [e.clientX, e.clientY], view: v };
        }
        return;
      case 'pan': {
        const dx = ((e.clientX - a.from[0]) * a.view.w) / px[0];
        const dy = ((e.clientY - a.from[1]) * a.view.w) / px[0];
        if (dx || dy) look({ x: a.view.x - dx, y: a.view.y - dy, w: a.view.w });
        return;
      }
      case 'rect':
        a.b = snapPt(w, step);
        setRectNow(rect(a.a, a.b));
        return;
      case 'room': {
        const d = snapPt([w[0] - a.from[0], w[1] - a.from[1]], step);
        changes.live({ ...p, rooms: p.rooms.map((r) => (r.place === a.id ? { ...r, points: shift(a.orig, d[0], d[1]) } : r)) });
        return;
      }
      case 'wall': {
        const d = snapPt([w[0] - a.from[0], w[1] - a.from[1]], step);
        changes.live({ ...p, walls: p.walls.map((x) => (x.id === a.id ? { ...x, points: shift(a.orig, d[0], d[1]) } : x)) });
        return;
      }
      case 'corner': {
        const q = snapPt(w, step);
        if (a.of === 'room') changes.live({ ...p, rooms: p.rooms.map((r) => (r.place === a.id ? { ...r, points: r.points.map((pt, i) => (i === a.i ? q : pt)) } : r)) });
        else if (a.of === 'void') changes.live({ ...p, voids: p.voids.map((x) => (x.id === a.id ? { ...x, points: x.points.map((pt, i) => (i === a.i ? q : pt)) } : x)) });
        else changes.live({ ...p, walls: p.walls.map((x) => (x.id === a.id ? { ...x, points: x.points.map((pt, i) => (i === a.i ? q : pt)) } : x)) });
        return;
      }
      case 'item': {
        const [x, y] = snapPt([a.orig[0] + w[0] - a.from[0], a.orig[1] + w[1] - a.from[1]], 5);
        changes.live({ ...p, items: p.items.map((i) => (i.device === a.id ? { ...i, x, y } : i)) });
        return;
      }
      case 'label': {
        const [x, y] = snapPt([a.orig[0] + w[0] - a.from[0], a.orig[1] + w[1] - a.from[1]], step);
        changes.live({ ...p, labels: p.labels.map((l) => (l.id === a.id ? { ...l, x, y } : l)) });
        return;
      }
      case 'void': {
        const d = snapPt([w[0] - a.from[0], w[1] - a.from[1]], step);
        changes.live({ ...p, voids: p.voids.map((x) => (x.id === a.id ? { ...x, points: shift(a.orig, d[0], d[1]) } : x)) });
        return;
      }
      case 'piece': {
        const [x, y] = snapPt([a.orig[0] + w[0] - a.from[0], a.orig[1] + w[1] - a.from[1]], step);
        changes.live({ ...p, furniture: p.furniture.map((f) => (f.id === a.id ? { ...f, x, y } : f)) });
        return;
      }
      case 'slide': {
        const o = p.openings.find((x) => x.id === a.id);
        const wl = o && p.walls.find((x) => x.id === o.wall);
        if (!o || !wl) return;
        const pa = wl.points[o.seg]!;
        const pb = wl.points[o.seg + 1]!;
        const half = Math.min(0.5, o.width / 2 / Math.max(dist(pa, pb), 1));
        const at = Math.max(half, Math.min(1 - half, onSegment(w, pa, pb).at));
        changes.live({ ...p, openings: p.openings.map((x) => (x.id === a.id ? { ...x, at } : x)) });
        return;
      }
    }
  };

  const up = (e: PointerEvent) => {
    pointers.current.delete(e.pointerId);
    if (pinch.current) {
      if (pointers.current.size < 2) pinch.current = null;
      act.current = null;
      return;
    }
    const a = act.current;
    act.current = null;
    clearTimeout(timer.current);
    if (!a) return;
    if (a.t === 'press' && !a.moved && !a.done) {
      const d = devices.get(a.id);
      const onoff = d?.parts.find((x) => has(x, 'onoff'));
      if (d && onoff && d.availability !== 'offline') toggle({ device: d, part: onoff });
      else setInfo(a.id);
    }
    if (a.t === 'rect') {
      setRectNow(null);
      const pts = rect(a.a, a.b);
      if (editing.tool === 'void' && Math.abs(a.a[0] - a.b[0]) >= 20 && Math.abs(a.a[1] - a.b[1]) >= 20) {
        const p = planRef.current;
        const vd = { id: newId('v'), points: pts };
        changes.commit({ ...p, voids: [...p.voids, vd] });
        setSel({ kind: 'void', id: vd.id });
      } else if (Math.abs(a.a[0] - a.b[0]) >= 20 && Math.abs(a.a[1] - a.b[1]) >= 20 && editing.room) {
        const p = planRef.current;
        changes.commit({ ...p, rooms: [...p.rooms.filter((r) => r.place !== editing.room), { place: editing.room, points: pts }] });
        setSel({ kind: 'room', id: editing.room });
      }
    }
  };

  const dbl = (e: MouseEvent) => {
    if (!edit) return;
    if (editing.tool === 'wall') {
      finishWall();
      return;
    }
    // A double click on the room chosen adds a corner on its nearest edge.
    const tg = target(e);
    if (editing.tool === 'select' && tg?.k === 'room' && sel?.kind === 'room' && sel.id === tg.id) {
      const p = planRef.current;
      const w = toWorld(e.clientX, e.clientY);
      changes.commit({
        ...p,
        rooms: p.rooms.map((r) => {
          if (r.place !== tg.id) return r;
          const points = withCorner(r.points, w, step);
          return { ...r, points, round: roundAfterCorner(points, r.points, r.round) };
        }),
      });
    }
  };

  const wheel = (e: WheelEvent) => {
    e.preventDefault();
    zoomAt(Math.exp(e.deltaY * 0.0015), toWorld(e.clientX, e.clientY));
  };
  useEffect(() => {
    const el = svg.current;
    if (!el) return;
    el.addEventListener('wheel', wheel, { passive: false });
    return () => el.removeEventListener('wheel', wheel);
  });

  const selRoom = sel?.kind === 'room' ? plan.rooms.find((r) => r.place === sel.id) : undefined;
  const selWall = sel?.kind === 'wall' ? plan.walls.find((w) => w.id === sel.id) : undefined;
  const selVoid = sel?.kind === 'void' ? plan.voids.find((x) => x.id === sel.id) : undefined;
  const shapeSel = selRoom ? { of: 'room' as const, id: selRoom.place, pts: selRoom.points } : selWall ? { of: 'wall' as const, id: selWall.id, pts: selWall.points } : selVoid ? { of: 'void' as const, id: selVoid.id, pts: selVoid.points } : null;
  const day = useDaylight();
  const ptsAttr = (pts: Pt[]) => pts.map((p) => p.join(',')).join(' ');
  const hoverSpot = hover && openingSpot(plan, { id: '', kind: editing.tool === 'window' ? 'window' : 'door', wall: hover.wall, seg: hover.seg, at: hover.at, width: editing.tool === 'window' ? WINDOW : DOOR });
  const lastDraft = draft[draft.length - 1];
  const carried = carry && devices.get(carry.device);
  const carryAt = carry && svg.current ? (() => {
    const r = svg.current!.getBoundingClientRect();
    return carry.x >= r.left && carry.x <= r.right && carry.y >= r.top && carry.y <= r.bottom ? toWorld(carry.x, carry.y) : null;
  })() : null;

  return (
    <div class="plan-stage">
    <svg
      ref={svg}
      class={`plan-svg${edit ? ` is-edit tool-${editing.tool}` : ''}`}
      viewBox={`${v.x} ${v.y} ${v.w} ${h}`}
      onPointerDown={down}
      onPointerMove={move}
      onPointerUp={up}
      onPointerCancel={up}
      onDblClick={dbl}
      onPointerLeave={() => {
        setHover(null);
      }}
      role="img"
      aria-label={t('plan.title')}
    >
      <defs>
        <pattern id="plan-grid-minor" width={grid.minor} height={grid.minor} patternUnits="userSpaceOnUse">
          <path d={`M${grid.minor} 0H0V${grid.minor}`} fill="none" class="plan-grid-line" stroke-width={0.6 * s} />
        </pattern>
        <pattern id="plan-grid-major" width={grid.major} height={grid.major} patternUnits="userSpaceOnUse">
          <rect width={grid.major} height={grid.major} fill="url(#plan-grid-minor)" />
          <path d={`M${grid.major} 0H0V${grid.major}`} fill="none" class="plan-grid-line is-major" stroke-width={1 * s} />
        </pattern>
      </defs>
      {edit && <rect x={v.x} y={v.y} width={v.w} height={h} fill="url(#plan-grid-major)" />}
      <Floor plan={plan} devices={devices} s={s} box={{ x: v.x, y: v.y, w: v.w, h }} edit={edit} sel={sel} />
      {/* People that sensors follow, and their fields */}
      <PeopleOnPlan plan={plan} devices={devices} s={s} edit={edit} />
      {/* A network from its coordinator */}
      {net && !edit && <NetworkLines plan={plan} net={net} all={devices} s={s} map={mesh.map} />}
      {/* Room names */}
      {plan.rooms.map((r) => {
        // In the editor every room has its name, with its area below.
        const spot = named.get(r.place) ?? (edit ? centroid(r.points) : undefined);
        if (!spot) return null;
        const [cx, cy] = spot;
        return (
          <g key={`label-${r.place}`} class="plan-label" pointer-events="none">
            <text x={cx} y={cy} font-size={NAME * s} stroke-width={4 * s}>
              {names.get(r.place) ?? ''}
            </text>
            {edit && (
              <text x={cx} y={cy + 15 * s} font-size={11 * s} class="plan-area" stroke-width={4 * s}>
                {`${areaM2(r.points).toLocaleString(lang.value, { maximumFractionDigits: 1 })} m²`}
              </text>
            )}
          </g>
        );
      })}
      {/* Texts */}
      {plan.labels.map((l) => (
        <LabelOnPlan key={l.id} l={l} s={s} selected={edit && sel?.kind === 'label' && sel.id === l.id} />
      ))}
      {/* Devices; another network's dimmed while one is shown */}
      {plan.items.map((it) => {
        const d = devices.get(it.device);
        return d ? <Marker key={it.device} item={it} d={d} s={s} selected={sel?.kind === 'item' && sel.id === it.device} dim={!!net && !member(d, net) && !d.parts.some((p) => has(p, 'network_radio')) && !(d.module === 'machine' && net !== 'wifi')} /> : null;
      })}
      {carried && carryAt && <Marker item={{ device: carried.id, x: carryAt[0], y: carryAt[1] }} d={carried} s={s} ghost />}
      {/* While editing: the corners of what is chosen, and what is being drawn */}
      {edit && editing.tool === 'select' && shapeSel &&
        shapeSel.pts.map((pt, i) => (
          <circle
            key={i}
            cx={pt[0]}
            cy={pt[1]}
            r={7 * s}
            class={`plan-corner${corner && corner.i === i && corner.id === shapeSel.id ? ' is-on' : ''}`}
            data-k="corner"
            data-of={shapeSel.of}
            data-id={shapeSel.id}
            data-i={i}
            stroke-width={2 * s}
          />
        ))}
      {rectNow && <polygon points={ptsAttr(rectNow)} class="plan-draft" stroke-width={2 * s} stroke-dasharray={`${6 * s} ${4 * s}`} />}
      {draft.length > 0 && (
        <g class="plan-draft-wall" pointer-events="none">
          <polyline points={ptsAttr(cursor ? [...draft, cursor] : draft)} stroke-width={editing.thick} class="plan-wall is-draft" />
          {draft.map((pt, i) => (
            <circle key={i} cx={pt[0]} cy={pt[1]} r={4 * s} class="plan-corner is-draft" />
          ))}
          {cursor && lastDraft && (
            <text x={(cursor[0] + lastDraft[0]) / 2} y={(cursor[1] + lastDraft[1]) / 2 - 10 * s} font-size={12 * s} class="plan-length" stroke-width={4 * s}>
              {lengthText(dist(cursor, lastDraft), lang.value)}
            </text>
          )}
        </g>
      )}
      {edit && editing.tool === 'wall' && cursor && !draft.length && <circle cx={cursor[0]} cy={cursor[1]} r={4 * s} class="plan-corner is-draft" pointer-events="none" />}
      {hoverSpot && (
        <g transform={`translate(${hoverSpot.mid[0]} ${hoverSpot.mid[1]}) rotate(${(hoverSpot.angle * 180) / Math.PI})`} pointer-events="none">
          <rect x={-(editing.tool === 'window' ? WINDOW : DOOR) / 2} y={-hoverSpot.thick / 2 - 2} width={editing.tool === 'window' ? WINDOW : DOOR} height={hoverSpot.thick + 4} class="plan-hover" />
        </g>
      )}
    </svg>
      {info &&
        !edit &&
        (() => {
          const it = plan.items.find((i) => i.device === info);
          const d = devices.get(info);
          if (!it || !d) return null;
          const sx = ((it.x - v.x) / v.w) * px[0];
          const sy = ((it.y - v.y) / h) * px[1];
          const at: [number, number] = [Math.max(8, Math.min(sx + 24, px[0] - 296)), Math.max(8, Math.min(sy - 24, px[1] - 220))];
          return <DeviceCard d={d} room={names.get(d.place ?? '') ?? ''} at={at} onClose={() => setInfo(null)} byId={devices} onNetwork={(n) => (setNet(n), setInfo(null))} />;
        })()}
      {net && !edit && (
        <div class="plan-net-bar">
          <span>
            {netBar(networkCount(plan, net, devices))}
            {mesh.map ? ` · ${t('plan.map_read_at', { when: relative(mesh.map.read_at) })}` : mesh.readable ? ` · ${t('plan.map_none')}` : ''}
          </span>
          {mesh.readable && may('configure') && (
            <button type="button" class="btn btn-quiet btn-sm" disabled={mesh.reading} onClick={() => void mesh.read()}>
              {mesh.reading ? t('plan.map_reading') : mesh.map ? t('plan.map_again') : t('plan.map_read')}
            </button>
          )}
          <IconButton icon="x" size="sm" label={t('common.close')} onClick={() => setNet(null)} />
        </div>
      )}
      <NorthArrow north={plan.north} azimuth={day.azimuth} elevation={day.elevation} />
      <div class="plan-zoom">
        <IconButton icon="plus" size="sm" label={t('plan.zoom_in')} onClick={() => zoomAt(1 / 1.3, [v.x + v.w / 2, v.y + h / 2])} />
        <IconButton icon="minus" size="sm" label={t('plan.zoom_out')} onClick={() => zoomAt(1.3, [v.x + v.w / 2, v.y + h / 2])} />
        <IconButton icon="grid" size="sm" label={t('plan.fit')} onClick={fit} />
        <button
          type="button"
          class={`plan-size${planIcons.value === 'small' ? ' is-small' : ''}`}
          aria-label={planIcons.value === 'small' ? t('plan.icons_big') : t('plan.icons_small')}
          title={planIcons.value === 'small' ? t('plan.icons_big') : t('plan.icons_small')}
          onClick={() => (planIcons.value = planIcons.value === 'small' ? 'big' : 'small')}
        >
          <span />
        </button>
      </div>
    </div>
  );
}

export { removeSelection };
/** Removing what is chosen, for the page's own button. */
function removeSelection(plan: Plan, sel: Sel): Plan {
  if (!sel) return plan;
  if (sel.kind === 'room') return { ...plan, rooms: plan.rooms.filter((r) => r.place !== sel.id) };
  if (sel.kind === 'wall') return { ...plan, walls: plan.walls.filter((w) => w.id !== sel.id), openings: plan.openings.filter((o) => o.wall !== sel.id) };
  if (sel.kind === 'opening') return { ...plan, openings: plan.openings.filter((o) => o.id !== sel.id) };
  if (sel.kind === 'piece') return { ...plan, furniture: plan.furniture.filter((f) => f.id !== sel.id) };
  if (sel.kind === 'label') return { ...plan, labels: plan.labels.filter((l) => l.id !== sel.id) };
  if (sel.kind === 'void') return { ...plan, voids: plan.voids.filter((x) => x.id !== sel.id) };
  return { ...plan, items: plan.items.filter((i) => i.device !== sel.id) };
}
