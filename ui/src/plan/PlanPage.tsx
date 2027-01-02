// The Plan page (/plan): each floor of the home drawn from above, with its
// devices where they are, switched with a tap and opened with a long press.
// People who may configure the home draw it: room shapes on a grid, walls
// corner by corner, doors and windows in them, and devices dragged from the
// list of those not on the plan yet. A chunk of its own; the hub keeps each
// floor's plan (plan/model.ts).
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { Link, useSearch } from 'wouter-preact';
import { api, ApiError } from '../api/client';
import type { Device } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { Button, Card, Empty, IconButton, PageHead, Segmented, SelectField, TextField, cx } from '../kit/kit';
import { deviceIcon, homePlace } from '../home/model';
import { devices, places, useTopics } from '../state/live';
import { may } from '../state/system';
import { lang, t } from '../text/t';
import { compare } from '../text/format';
import { Canvas, removeSelection, type Changes, type Corner, type Sel, type Tool, type View } from './Canvas';
import { PieceIcon } from './shapes';
import { FacingControl, followsPeople } from './people';
import { devicesOn, floorTabs, lastFloor, lookAt, planOf } from './floors';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { GLOWS, PIECES, THICK, THIN, areaM2, asPlan, dist, emptyPlan, isEmpty, lengthText, roundAfterCorner, withCorner, withRound, type DoorStyle, type PieceKind, type Plan, type PlanOpening } from './model';
import '../styles/pages.css';
import '../styles/plan.css';

/** A floor's plan from the hub, with "Undo" and "Redo"; saved on the hub a
 * moment after each change, and at once when editing ends or the floor
 * changes. Read again when the home's places change (another page saved
 * one), unless it is being edited here. Nothing is drawn on a floor before
 * its own plan has arrived: what is saved is always that plan, changed. */
function usePlan(floor: string, editing: boolean) {
  const [plan, setPlan] = useState<Plan>(emptyPlan);
  // `unread`: the plan could not be read; `failed`: it could not be saved.
  const [state, setState] = useState<'loading' | 'unread' | 'ready' | 'saving' | 'failed' | 'hidden'>('loading');
  const now = useRef(floor);
  now.current = floor;
  /** The floor whose plan was read: `plan` is that floor's. */
  const of = useRef('');
  const arrived = of.current === floor;
  /** Whether this floor is still the one shown, with its plan. */
  const shows = (f: string) => f === now.current && f === of.current;
  const cur = useRef(plan);
  const past = useRef<Plan[]>([]);
  // A press marks where an undo goes back to; it counts once the plan changes, so a click alone leaves none.
  const marked = useRef<Plan | null>(null);
  const future = useRef<Plan[]>([]);
  /** The plans changed and not saved yet, by floor: the one shown, and one left whose save failed, sent again with the next. */
  const dirty = useRef(new Map<string, Plan>());
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const [, bump] = useState(0);
  const flush = async () => {
    clearTimeout(timer.current);
    await Promise.all(
      [...dirty.current].map(async ([f, p]) => {
        if (shows(f)) setState('saving');
        try {
          await api.putPlan(f, p);
          if (dirty.current.get(f) === p) dirty.current.delete(f);
          if (shows(f)) setState('ready');
        } catch (e) {
          if (shows(f)) setState('failed');
          toast({ tone: 'warn', text: t('plan.save_failed'), detail: errorText(e) });
        }
      }),
    );
  };
  const take = (f: string, p: Plan) => {
    of.current = f;
    setPlan((cur.current = p));
    setState('ready');
  };
  const read = (f: string) =>
    api.plan(f).then(
      (p) => {
        // An answer for a floor left meanwhile is not this floor's plan.
        if (f === now.current && !dirty.current.has(f)) take(f, asPlan(p));
      },
      (e) => {
        if (f !== now.current) return;
        const hidden = e instanceof ApiError && e.status === 403;
        // Read again without an answer: the plan read before stays.
        if (of.current === f && !hidden) return setState((s) => (s === 'loading' ? 'ready' : s));
        of.current = '';
        setPlan((cur.current = emptyPlan()));
        setState(hidden ? 'hidden' : 'unread');
      },
    );
  const again = () => {
    setState('loading');
    void read(floor);
  };
  useEffect(() => {
    if (!floor) return;
    past.current = [];
    future.current = [];
    marked.current = null;
    // Drawn here and not saved yet (it is being sent again): newer than what the hub has.
    const mine = dirty.current.get(floor);
    if (mine) take(floor, mine);
    else again();
    return () => void flush();
  }, [floor]);
  // Another page saved a plan: the home's places are sent again.
  const placesNow = places.value;
  useEffect(() => {
    if (floor && !editing && !dirty.current.has(floor) && state === 'ready') void read(floor);
  }, [placesNow]);
  useEffect(() => {
    if (!editing) void flush();
  }, [editing]);
  const live = (p: Plan) => {
    // Drawn before this floor's plan arrived, or on a floor left meanwhile: it is not this floor's.
    if (!arrived || !shows(floor)) return;
    if (marked.current && p !== marked.current) {
      past.current = [...past.current.slice(-99), marked.current];
      future.current = [];
      marked.current = null;
      bump((n) => n + 1);
    }
    cur.current = p;
    setPlan(p);
    dirty.current.set(floor, p);
    clearTimeout(timer.current);
    timer.current = setTimeout(() => void flush(), 700);
  };
  const mark = () => {
    if (arrived) marked.current = cur.current;
  };
  const changes: Changes = { mark, live, commit: (p) => (mark(), live(p)) };
  const undo = () => {
    marked.current = null;
    const p = past.current.pop();
    if (!p) return;
    future.current = [cur.current, ...future.current];
    live(p);
  };
  const redo = () => {
    marked.current = null;
    const [p, ...rest] = future.current;
    if (!p) return;
    past.current = [...past.current, cur.current];
    future.current = rest;
    live(p);
  };
  return { plan, arrived, state, again, changes, undo, redo, canUndo: past.current.length > 0, canRedo: future.current.length > 0 };
}

const TOOLS: { value: Tool; icon: IconName; key: 'plan.tool.select' | 'plan.tool.room' | 'plan.tool.wall' | 'plan.tool.door' | 'plan.tool.window' | 'plan.tool.furniture' | 'plan.tool.text' | 'plan.tool.void' }[] = [
  { value: 'select', icon: 'move', key: 'plan.tool.select' },
  { value: 'room', icon: 'room', key: 'plan.tool.room' },
  { value: 'wall', icon: 'pencil', key: 'plan.tool.wall' },
  { value: 'door', icon: 'door', key: 'plan.tool.door' },
  { value: 'window', icon: 'blind', key: 'plan.tool.window' },
  { value: 'furniture', icon: 'sofa', key: 'plan.tool.furniture' },
  { value: 'text', icon: 'text', key: 'plan.tool.text' },
  { value: 'void', icon: 'hatch', key: 'plan.tool.void' },
];

const HINTS: Record<Tool, 'plan.hint.select' | 'plan.hint.room' | 'plan.hint.wall' | 'plan.hint.door' | 'plan.hint.window' | 'plan.hint.furniture' | 'plan.hint.text' | 'plan.hint.void'> = {
  select: 'plan.hint.select',
  room: 'plan.hint.room',
  wall: 'plan.hint.wall',
  door: 'plan.hint.door',
  window: 'plan.hint.window',
  furniture: 'plan.hint.furniture',
  text: 'plan.hint.text',
  void: 'plan.hint.void',
};

const GLOW_KEYS: Record<(typeof GLOWS)[number], 'plan.glow.small' | 'plan.glow.around' | 'plan.glow.wide' | 'plan.glow.room'> = {
  0: 'plan.glow.small',
  150: 'plan.glow.around',
  300: 'plan.glow.wide',
  2000: 'plan.glow.room',
};

const STYLE_KEYS: Record<DoorStyle, 'plan.style.swing' | 'plan.style.sliding' | 'plan.style.roller' | 'plan.style.passage'> = {
  swing: 'plan.style.swing',
  sliding: 'plan.style.sliding',
  roller: 'plan.style.roller',
  passage: 'plan.style.passage',
};

/** The sizes a text comes in, in centimetres. */
const TEXT_SIZES = [12, 18, 30] as const;


export function PlanPage() {
  const home = homePlace.value;
  const tabs = floorTabs.value;
  const [floorId, setFloorId] = useState<string>(lastFloor);
  const tab = tabs.find((x) => x.id === floorId) ?? tabs[0];
  const floor = tab?.id ?? '';
  useEffect(() => {
    if (floor) lookAt(floor);
  }, [floor]);
  // Modules too: which radio runs which network, and which network's map can be read.
  useTopics('devices', 'places', 'modules', ...(tab?.rooms ?? []).map((r) => `values:${r.id}`), floor && `values:${floor}`);
  const canEdit = may('configure', { place: floor });
  const [editing, setEdit] = useState(false);
  const { plan: stored, arrived, state, again, changes, undo, redo, canUndo, canRedo } = usePlan(floor, editing && canEdit);
  const edit = editing && canEdit && state !== 'unread';
  const [tool, setTool] = useState<Tool>('select');
  const [thick, setThick] = useState(THICK);
  const [sel, setSel] = useState<Sel>(null);
  const [corner, setCorner] = useState<Corner>(null);
  // The network drawn, on the floor it was chosen on: another floor starts with none.
  const [chosen, choose] = useState<{ floor: string; net: string } | null>(null);
  const net = chosen?.floor === floor ? chosen.net : null;
  const setNet = (n: string | null) => choose(n ? { floor, net: n } : null);
  // A link names a floor, and a network to draw on it (`/plan?floor=…&net=…`).
  const search = useSearch();
  useEffect(() => {
    const q = new URLSearchParams(search);
    const at = q.get('floor');
    if (at) setFloorId(at);
    if (q.get('net')) choose({ floor: at ?? floor, net: q.get('net')! });
  }, [search]);
  const [piece, setPiece] = useState<PieceKind>('bed');
  // A corner belongs to the room or wall chosen.
  useEffect(() => {
    if (!sel || (sel.kind !== 'room' && sel.kind !== 'wall') || corner?.id !== sel.id) setCorner(null);
  }, [sel?.kind, sel && 'id' in sel ? sel.id : '']);
  const [view, setView] = useState<View | null>(null);
  const [carry, setCarry] = useState<{ device: string; x: number; y: number } | null>(null);
  const [fitN, setFitN] = useState(0);

  const roomIds = new Set((tab?.rooms ?? []).map((r) => r.id));
  const plan: Plan = useMemo(() => planOf(stored, tab, devices.value ?? []), [stored, devices.value, tab?.rooms]);
  const names = useMemo(() => new Map((places.value ?? []).map((p) => [p.id, p.name])), [places.value]);
  const byId = useMemo(() => new Map((devices.value ?? []).map((d) => [d.id, d])), [devices.value]);
  // The floor's devices: in its rooms, or on the floor (or the home) itself; not helpers or parts of another device.
  const floorDevices = (tab ? devicesOn(tab, devices.value ?? []) : []).filter((d) => !d.helper && !d.part_of);
  const placed = new Set(plan.items.map((i) => i.device));
  const unplaced = floorDevices.filter((d) => !placed.has(d.id)).sort((a, b) => compare(a.name, b.name));
  const drawn = new Set(plan.rooms.map((r) => r.place));
  /** The floor's devices that can do this: contact sensors, blinds and motors, locks. */
  const able = (cap: 'contact' | 'window_covering' | 'lock') =>
    floorDevices.filter((d) => d.parts.some((p) => p.capabilities.some((c) => c.capability === cap))).sort((a, b) => compare(a.name, b.name));
  const pick = (label: string, value: string | undefined, cap: 'contact' | 'window_covering' | 'lock', set: (v: string | undefined) => void) => (
    <SelectField label={label} value={value ?? ''} onValue={(v) => set(v || undefined)} options={[{ value: '', label: t('plan.follows_none') }, ...able(cap).map((d) => ({ value: d.id, label: d.name }))]} />
  );
  const [room, setRoom] = useState<string | undefined>();
  const roomChoice = room && roomIds.has(room) ? room : (tab?.rooms.find((r) => !drawn.has(r.id)) ?? tab?.rooms[0])?.id;

  // Another floor: nothing chosen, the plan fitted again.
  useEffect(() => {
    setSel(null);
    setView(null);
    setFitN((n) => n + 1);
  }, [floor]);

  // While a device is carried from the list, it follows the pointer.
  useEffect(() => {
    if (!carry) return;
    const mv = (e: PointerEvent) => setCarry((c) => (c ? { ...c, x: e.clientX, y: e.clientY } : c));
    const key = (e: KeyboardEvent) => e.key === 'Escape' && setCarry(null);
    window.addEventListener('pointermove', mv);
    window.addEventListener('keydown', key);
    document.body.classList.add('is-carrying');
    return () => {
      window.removeEventListener('pointermove', mv);
      window.removeEventListener('keydown', key);
      document.body.classList.remove('is-carrying');
    };
  }, [!!carry]);

  // Undo and Redo from the keyboard while editing.
  useEffect(() => {
    if (!edit) return;
    const key = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey)) return;
      const k = e.key.toLowerCase();
      if (k === 'z' && !e.shiftKey) (e.preventDefault(), undo());
      else if (k === 'y' || (k === 'z' && e.shiftKey)) (e.preventDefault(), redo());
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });

  if (!places.value || !home) return <div class="page" aria-busy="true" />;

  const hint = tool === 'room' && !tab?.rooms.length ? t('plan.no_rooms') : t(HINTS[tool]);
  const selected = sel && describe(sel);

  /** Rounding the corner chosen of a room or a wall, or every corner the same. */
  function Rounding({ of, id, pts, round }: { of: 'room' | 'wall' | 'void'; id: string; pts: [number, number][]; round?: number[] }) {
    const c = corner && corner.of === of && corner.id === id && corner.i < pts.length ? corner : null;
    if (!c) return <p class="small muted">{t('plan.corner_pick')}</p>;
    const r = round?.[c.i] ?? 0;
    const set = (next: number[]) => {
      const keep = next.some((x) => x > 0) ? next : undefined;
      if (of === 'room') changes.commit({ ...plan, rooms: plan.rooms.map((x) => (x.place === id ? { ...x, round: keep } : x)) });
      else if (of === 'void') changes.commit({ ...plan, voids: plan.voids.map((x) => (x.id === id ? { ...x, round: keep } : x)) });
      else changes.commit({ ...plan, walls: plan.walls.map((x) => (x.id === id ? { ...x, round: keep } : x)) });
    };
    return (
      <div class="stack-sm">
        <span class="small">{t('plan.corner', { n: c.i + 1 })}</span>
        <div class="plan-width">
          <IconButton icon="minus" size="sm" label={t('plan.round_less')} onClick={() => set(withRound(pts, round, c.i, r - 10))} disabled={r <= 0} />
          <span class="num">{`${t('plan.rounding')}: ${lengthText(r, lang.value)}`}</span>
          <IconButton icon="plus" size="sm" label={t('plan.round_more')} onClick={() => set(withRound(pts, round, c.i, r + 10))} />
        </div>
        <Button size="sm" variant="ghost" onClick={() => set(pts.map(() => r))}>
          {t('plan.round_all')}
        </Button>
      </div>
    );
  }

  function describe(s: NonNullable<Sel>) {
    if (s.kind === 'room') {
      const r = plan.rooms.find((x) => x.place === s.id);
      if (!r) return null;
      return {
        title: names.get(s.id) ?? '',
        sub: `${t('plan.room')} · ${areaM2(r.points).toLocaleString(lang.value, { maximumFractionDigits: 1 })} m²`,
        body: (
          <>
            <Button
              size="sm"
              icon="plus"
              onClick={() => {
                // A corner in the middle of its longest edge, to drag where it belongs.
                let best = 0;
                let len = 0;
                r.points.forEach((p, i) => {
                  const d = dist(p, r.points[(i + 1) % r.points.length]!);
                  if (d > len) (len = d), (best = i);
                });
                const a = r.points[best]!;
                const b = r.points[(best + 1) % r.points.length]!;
                changes.commit({
                  ...plan,
                  rooms: plan.rooms.map((x) => {
                    if (x.place !== s.id) return x;
                    const points = withCorner(x.points, [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2]);
                    return { ...x, points, round: roundAfterCorner(points, x.points, x.round) };
                  }),
                });
              }}
            >
              {t('plan.add_corner')}
            </Button>
            <p class="small muted">{t('plan.corner_hint')}</p>
            <Rounding of="room" id={s.id} pts={r.points} round={r.round} />
          </>
        ),
      };
    }
    if (s.kind === 'wall') {
      const w = plan.walls.find((x) => x.id === s.id);
      if (!w) return null;
      const len = w.points.slice(1).reduce((sum, p, i) => sum + dist(p, w.points[i]!), 0);
      return {
        title: t('plan.wall'),
        sub: lengthText(len, lang.value),
        body: (
          <>
            <Segmented
              label={t('plan.thickness')}
              value={w.thick === THIN ? 'thin' : 'thick'}
              onChange={(v) => changes.commit({ ...plan, walls: plan.walls.map((x) => (x.id === s.id ? { ...x, thick: v === 'thin' ? THIN : THICK } : x)) })}
              options={[
                { value: 'thin', label: t('plan.thin') },
                { value: 'thick', label: t('plan.thick') },
              ]}
            />
            <Rounding of="wall" id={s.id} pts={w.points} round={w.round} />
          </>
        ),
      };
    }
    if (s.kind === 'opening') {
      const o = plan.openings.find((x) => x.id === s.id);
      if (!o) return null;
      const setWidth = (d: number) => changes.commit({ ...plan, openings: plan.openings.map((x) => (x.id === s.id ? { ...x, width: Math.max(40, Math.min(400, x.width + d)) } : x)) });
      const setOpening = (c: Partial<PlanOpening>) => changes.commit({ ...plan, openings: plan.openings.map((x) => (x.id === s.id ? { ...x, ...c } : x)) });
      return {
        title: o.kind === 'door' ? t('plan.door') : t('plan.window'),
        sub: lengthText(o.width, lang.value),
        body: (
          <>
            <div class="plan-width">
              <IconButton icon="minus" size="sm" label={t('plan.narrower')} onClick={() => setWidth(-10)} />
              <span class="num">{lengthText(o.width, lang.value)}</span>
              <IconButton icon="plus" size="sm" label={t('plan.wider')} onClick={() => setWidth(10)} />
            </div>
            {o.kind === 'door' ? (
              <>
                <Segmented
                  label={t('plan.style')}
                  value={o.style ?? 'swing'}
                  onChange={(v) => setOpening({ style: v === 'swing' ? undefined : v, ...(v === 'passage' ? { device: undefined, part: undefined, motor: undefined, motor_part: undefined, lock: undefined, lock_part: undefined } : {}) })}
                  options={(['swing', 'sliding', 'roller', 'passage'] as DoorStyle[]).map((v) => ({ value: v, label: t(STYLE_KEYS[v]) }))}
                />
                {(o.style ?? 'swing') !== 'roller' && o.style !== 'passage' && (
                  <Button size="sm" icon="refresh" onClick={() => setOpening({ flip: (((o.flip ?? 0) + 1) % 4) as 0 | 1 | 2 | 3 })}>
                    {t('plan.flip')}
                  </Button>
                )}
                {o.style !== 'passage' && (
                  <>
                    {pick(t('plan.follows'), o.device, 'contact', (v) => setOpening({ device: v, part: undefined }))}
                    {o.style === 'roller' && pick(t('plan.moved_by'), o.motor, 'window_covering', (v) => setOpening({ motor: v, motor_part: undefined }))}
                    {pick(t('plan.locked_by'), o.lock, 'lock', (v) => setOpening({ lock: v, lock_part: undefined }))}
                    <p class="small muted">{o.device || o.motor ? t('plan.follows_hint_door') : t('plan.unlinked_door')}</p>
                  </>
                )}
              </>
            ) : (
              <>
                <Segmented
                  label={t('plan.cover')}
                  value={o.cover ?? 'none'}
                  onChange={(v) => setOpening({ cover: v === 'none' ? undefined : v, ...(v === 'none' ? { motor: undefined, motor_part: undefined } : {}) })}
                  options={[
                    { value: 'none', label: t('plan.cover.none') },
                    { value: 'shutter', label: t('plan.cover.shutter') },
                    { value: 'curtain', label: t('plan.cover.curtain') },
                  ]}
                />
                {o.cover && (
                  <Button size="sm" icon="refresh" onClick={() => setOpening({ flip: (((o.flip ?? 0) ^ 2) as 0 | 1 | 2 | 3) })}>
                    {t('plan.cover_side')}
                  </Button>
                )}
                {pick(t('plan.follows'), o.device, 'contact', (v) => setOpening({ device: v, part: undefined }))}
                {o.cover && pick(t('plan.moved_by'), o.motor, 'window_covering', (v) => setOpening({ motor: v, motor_part: undefined }))}
                <p class="small muted">{o.device ? t('plan.follows_hint_contact') : t('plan.unlinked_window')}</p>
              </>
            )}
          </>
        ),
      };
    }
    if (s.kind === 'label') {
      const l = plan.labels.find((x) => x.id === s.id);
      if (!l) return null;
      const setLabel = (c: Partial<typeof l>) => changes.commit({ ...plan, labels: plan.labels.map((x) => (x.id === s.id ? { ...x, ...c } : x)) });
      return {
        title: t('plan.tool.text'),
        sub: '',
        body: (
          <>
            <TextField label={t('plan.label_text')} value={l.text} maxLength={80} onValue={(v) => v.trim() && setLabel({ text: v })} />
            <Segmented
              label={t('plan.label_size')}
              value={String(TEXT_SIZES.reduce((b, x) => (Math.abs(x - (l.size ?? 18)) < Math.abs(b - (l.size ?? 18)) ? x : b), 18))}
              onChange={(v) => setLabel({ size: Number(v) })}
              options={[
                { value: '12', label: t('plan.size.small') },
                { value: '18', label: t('plan.size.medium') },
                { value: '30', label: t('plan.size.large') },
              ]}
            />
            <div class="plan-width">
              <IconButton icon="undo" size="sm" label={t('plan.turn_left')} onClick={() => setLabel({ rot: (((l.rot - 15) % 360) + 360) % 360 })} />
              <span class="num">{`${t('plan.turn')}: ${Math.round(l.rot)}°`}</span>
              <IconButton icon="redo" size="sm" label={t('plan.turn_right')} onClick={() => setLabel({ rot: (l.rot + 15) % 360 })} />
            </div>
          </>
        ),
      };
    }
    if (s.kind === 'void') {
      const vd = plan.voids.find((x) => x.id === s.id);
      if (!vd) return null;
      return {
        title: t('plan.tool.void'),
        sub: `${areaM2(vd.points).toLocaleString(lang.value, { maximumFractionDigits: 1 })} m²`,
        body: <Rounding of="void" id={s.id} pts={vd.points} round={vd.round} />,
      };
    }
    if (s.kind === 'piece') {
      const f = plan.furniture.find((x) => x.id === s.id);
      if (!f) return null;
      const setPiece = (c: Partial<typeof f>) => changes.commit({ ...plan, furniture: plan.furniture.map((x) => (x.id === s.id ? { ...x, ...c } : x)) });
      const turn = (d: number) => setPiece({ rot: (((f.rot + d) % 360) + 360) % 360 });
      const size = (k: 'w' | 'h', d: number) => setPiece({ [k]: Math.max(5, Math.min(2000, f[k] + d)) });
      return {
        title: t(`plan.piece.${f.kind}`),
        sub: `${lengthText(f.w, lang.value)} × ${lengthText(f.h, lang.value)}`,
        body: (
          <>
            <div class="plan-width">
              <IconButton icon="undo" size="sm" label={t('plan.turn_left')} onClick={() => turn(-15)} />
              <span class="num">{`${t('plan.turn')}: ${Math.round(f.rot)}°`}</span>
              <IconButton icon="redo" size="sm" label={t('plan.turn_right')} onClick={() => turn(15)} />
              <Button size="sm" variant="ghost" onClick={() => turn(90)}>
                90°
              </Button>
            </div>
            {f.kind === 'skylight' && (
              <SelectField
                label={t('plan.follows')}
                value={f.device ?? ''}
                onValue={(v) => setPiece({ device: v || undefined, part: undefined })}
                options={[{ value: '', label: t('plan.follows_none') }, ...[...able('contact'), ...able('window_covering')].filter((d, i, all) => all.findIndex((x) => x.id === d.id) === i).map((d) => ({ value: d.id, label: d.name }))]}
              />
            )}
            {(['w', 'h'] as const).map((k) => (
              <div class="plan-width" key={k}>
                <IconButton icon="minus" size="sm" label={k === 'w' ? t('plan.narrower') : t('plan.shallower')} onClick={() => size(k, -10)} />
                <span class="num">{`${k === 'w' ? t('plan.width_label') : t('plan.depth')}: ${lengthText(f[k], lang.value)}`}</span>
                <IconButton icon="plus" size="sm" label={k === 'w' ? t('plan.wider') : t('plan.deeper')} onClick={() => size(k, 10)} />
              </div>
            ))}
          </>
        ),
      };
    }
    const d = byId.get(s.id);
    if (!d) return null;
    const it = plan.items.find((x) => x.device === s.id);
    // A light: how far its glow reaches over the floor.
    const light = d.kind === 'light' || d.parts.some((p) => p.capabilities.some((c) => c.capability === 'color' || c.capability === 'color_temperature'));
    const glow = it?.glow ?? 0;
    return {
      title: d.name,
      sub: names.get(d.place ?? '') ?? '',
      body: (
        <>
          {light && (
            <>
              <Segmented
                label={t('plan.glow')}
                value={String(GLOWS.reduce((best, g) => (Math.abs(g - glow) < Math.abs(best - glow) ? g : best), 0))}
                onChange={(v) => changes.commit({ ...plan, items: plan.items.map((x) => (x.device === s.id ? { ...x, glow: Number(v) || undefined } : x)) })}
                options={GLOWS.map((g) => ({ value: String(g), label: t(GLOW_KEYS[g]) }))}
              />
              <p class="small muted">{t('plan.glow_hint')}</p>
            </>
          )}
          {it && followsPeople(d) && <FacingControl it={it} onTurn={(facing) => changes.commit({ ...plan, items: plan.items.map((x) => (x.device === s.id ? { ...x, facing } : x)) })} />}
          <Link href={`/device/${d.id}`} class="btn btn-secondary btn-sm">
            <Icon name="right" size={16} />
            <span class="btn-label">{t('plan.open_device')}</span>
          </Link>
        </>
      ),
    };
  }

  return (
    <div class={cx('page', 'plan-page', edit && 'is-editing')}>
      <PageHead
        title={t('plan.title')}
        sub={t('plan.intro')}
        actions={
          canEdit &&
          state !== 'unread' &&
          (edit ? (
            <Button size="sm" variant="primary" icon="check" onClick={() => (setEdit(false), setSel(null), setTool('select'))}>
              {t('plan.done')}
            </Button>
          ) : (
            <Button size="sm" icon="pencil" onClick={() => setEdit(true)}>
              {t('plan.edit')}
            </Button>
          ))
        }
      />
      {tabs.length > 1 && (
        <div class="plan-tabs" role="tablist" aria-label={t('plan.floors')}>
          {tabs.map((x) => (
            <button key={x.id} type="button" role="tab" aria-selected={x.id === floor} class={cx('plan-tab', x.id === floor && 'is-on')} onClick={() => (setFloorId(x.id), setNet(null))}>
              <Icon name="layers" size={16} />
              {x.name}
            </button>
          ))}
        </div>
      )}
      {edit && (
        <div class="plan-tools">
          <div class="plan-toolset" role="toolbar" aria-label={t('plan.tools')}>
            {TOOLS.map((x) => (
              <button key={x.value} type="button" class={cx('plan-tool', tool === x.value && 'is-on')} aria-pressed={tool === x.value} onClick={() => (setTool(x.value), setSel(null))} title={t(x.key)}>
                <Icon name={x.icon} size={18} />
                <span>{t(x.key)}</span>
              </button>
            ))}
          </div>
          {tool === 'room' && (tab?.rooms.length ?? 0) > 0 && (
            <SelectField
              label={t('plan.which_room')}
              value={roomChoice ?? ''}
              onValue={setRoom}
              options={(tab?.rooms ?? []).map((r) => ({ value: r.id, label: drawn.has(r.id) ? t('plan.room_drawn', { name: r.name }) : r.name }))}
            />
          )}
          {tool === 'furniture' && (
            <div class="plan-pieces" role="radiogroup" aria-label={t('plan.tool.furniture')}>
              {PIECES.map((x) => (
                <button key={x.kind} type="button" role="radio" aria-checked={piece === x.kind} class={cx('plan-piece-pick', piece === x.kind && 'is-on')} onClick={() => setPiece(x.kind)} title={t(`plan.piece.${x.kind}`)}>
                  <PieceIcon kind={x.kind} w={x.w} h={x.h} />
                  <span>{t(`plan.piece.${x.kind}`)}</span>
                </button>
              ))}
            </div>
          )}
          {tool === 'wall' && (
            <Segmented
              label={t('plan.thickness')}
              value={thick === THIN ? 'thin' : 'thick'}
              onChange={(v) => setThick(v === 'thin' ? THIN : THICK)}
              options={[
                { value: 'thin', label: t('plan.thin') },
                { value: 'thick', label: t('plan.thick') },
              ]}
            />
          )}
          <span class="plan-north-set" title={t('plan.north_hint')}>
            <IconButton icon="undo" size="sm" label={t('plan.north_left')} onClick={() => changes.commit({ ...plan, north: ((((plan.north ?? 0) - 15) % 360) + 360) % 360 })} />
            <span class="num">{plan.north === undefined ? t('plan.north_unset') : `${t('plan.north')} ${Math.round(plan.north)}°`}</span>
            <IconButton icon="redo" size="sm" label={t('plan.north_right')} onClick={() => changes.commit({ ...plan, north: ((plan.north ?? 0) + 15) % 360 })} />
          </span>
          <span class="plan-undo">
            <IconButton icon="undo" size="sm" label={t('common.undo')} disabled={!canUndo} onClick={undo} />
            <IconButton icon="redo" size="sm" label={t('plan.redo')} disabled={!canRedo} onClick={redo} />
          </span>
        </div>
      )}
      {edit && (
        <p class="muted small plan-hint">
          {hint}
          <span class={cx('plan-saved', state === 'failed' && 'is-failed')}>{state === 'saving' ? t('plan.saving') : state === 'failed' ? t('plan.not_saved') : t('plan.saved')}</span>
        </p>
      )}
      <div class="plan-body">
        <div class="plan-main">
          <Canvas
            plan={plan}
            edit={edit && arrived}
            editing={{ tool, room: roomChoice, thick, piece }}
            sel={sel}
            setSel={setSel}
            corner={corner}
            setCorner={setCorner}
            onPlaced={() => setTool('select')}
            net={net}
            setNet={setNet}
            changes={changes}
            view={view}
            setView={setView}
            names={names}
            devices={byId}
            carry={carry}
            onCarried={() => setCarry(null)}
            fitKey={`${floor}:${fitN}`}
            arrived={arrived}
          />
          {state === 'hidden' && (
            <div class="plan-empty">
              <Empty icon="room" title={t('plan.hidden_title')}>
                {t('plan.hidden_text')}
              </Empty>
            </div>
          )}
          {state === 'unread' && (
            <div class="plan-empty">
              <Empty icon="warn" title={t('floor.unread')} action={<Button icon="refresh" onClick={again}>{t('common.try_again')}</Button>} />
            </div>
          )}
          {arrived && isEmpty(plan) && !edit && (
            <div class="plan-empty">
              <Empty icon="room" title={t('plan.empty_title')} action={canEdit && <Button variant="primary" icon="pencil" onClick={() => setEdit(true)}>{t('plan.start')}</Button>}>
                {canEdit ? t('plan.empty_text') : t('plan.empty_text_ask')}
              </Empty>
            </div>
          )}
        </div>
        {edit && (
          <aside class="plan-side">
            {selected && (
              <Card
                title={selected.title}
                actions={
                  <IconButton
                    icon="trash"
                    size="sm"
                    label={sel?.kind === 'item' ? t('plan.off_plan') : t('plan.remove')}
                    onClick={() => {
                      changes.commit(removeSelection(plan, sel));
                      setSel(null);
                    }}
                  />
                }
              >
                {selected.sub && <p class="small muted">{selected.sub}</p>}
                <div class="stack-sm">{selected.body}</div>
              </Card>
            )}
            <Card title={t('plan.tray')}>
              {unplaced.length ? (
                <>
                  <p class="small muted">{t('plan.tray_hint')}</p>
                  <div class="list plan-tray">
                    {unplaced.map((d) => (
                      <TrayRow key={d.id} d={d} room={names.get(d.place ?? '') ?? ''} onCarry={(e) => (e.preventDefault(), setCarry({ device: d.id, x: e.clientX, y: e.clientY }))} />
                    ))}
                  </div>
                </>
              ) : (
                <p class="small muted">{t('plan.tray_empty', { floor: tab?.name ?? '' })}</p>
              )}
            </Card>
          </aside>
        )}
      </div>
      {carry && byId.get(carry.device) && (
        <div class="plan-carry" style={{ left: `${carry.x + 14}px`, top: `${carry.y + 10}px` }} aria-hidden="true">
          <Icon name={deviceIcon(byId.get(carry.device)!)} size={16} />
          {byId.get(carry.device)!.name}
        </div>
      )}
    </div>
  );
}

function TrayRow({ d, room, onCarry }: { d: Device; room: string; onCarry: (e: PointerEvent) => void }) {
  return (
    <div class="row plan-tray-row" onPointerDown={onCarry} title={t('plan.tray_hint')}>
      <span class="plan-grip" aria-hidden="true">
        <Icon name="grip" size={16} />
      </span>
      <span class="row-icon">
        <Icon name={deviceIcon(d)} size={18} />
      </span>
      <span class="row-text">
        <span class="row-title">{d.name}</span>
        {room && <span class="row-sub">{room}</span>}
      </span>
    </div>
  );
}
