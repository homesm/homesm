// The top of the home screen and each room's status line. A status line is
// a short summary from the devices, built from their capabilities and kinds
// ("21 °C · 2 lights on · Balcony door open"), at most four items, the most
// pressing first; each opens a sheet with the devices it counts. The badges
// above the rooms say the home's mode (Mode.tsx), who is home (People.tsx), the alarm's state, the weather now and the
// way to energy while it is on. Above the status line, the alerts strip shows only while
// something is wrong: an Alert for an alarm going off, water, smoke or
// carbon monoxide; a Warning for a device not heard for 10 minutes that
// does not answer (since when it was last heard), one that left its
// network, a low battery, a module that stopped and a rule that keeps
// failing (rule health, for someone who may configure the home). Each item
// opens what it is about. A person chooses in the arrangement whether the
// lines show and which badges, the alerts strip among them
// (Screen.status_lines, Screen.badges).
import { computed, signal, type Signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import type { ComponentChildren, ComponentType, JSX } from 'preact';
import { Link } from 'wouter-preact';
import type { Device, Part, Place, Reading } from '../api/types';
import { conditionIcon, fx, isWeather, nowPart } from '../controls/weather';
import { Icon, type IconName } from '../kit/icons';
import { cx } from '../kit/kit';
import { useChunk } from '../kit/lazy';
import { shown } from '../state/commands';
import { allReadings, devices, modules, reading, valuesTick } from '../state/live';
import { energyOn, may } from '../state/system';
import { quantity } from '../text/format';
import { optionName } from '../text/names';
import { t } from '../text/t';
import { unreachable } from '../controls/values';
import { has, measuresAir, partKind, trusted } from './model';
import { ModeBadge } from './Mode';
import { PeopleBadge } from './People';
import { layers, top } from './screen';
import { last, placeLast } from './layers';
import { holds } from './when';

/** What one item of a status line or one alert counts: parts of devices, and the value it reads of each. */
export interface Counted {
  device: Device;
  part: Part;
  capability: string;
  value: string;
}

export interface StatusItem {
  key: string;
  text: string;
  icon: IconName;
  tone?: 'danger' | 'warn' | 'on';
  counted: Counted[];
}

const MAX_ITEMS = 4;

/** A part's value when it can be trusted; undefined otherwise. */
const now = (d: Device, p: Part, cap: string, value: string) => {
  const r = reading(d.id, p.id, cap, value).value;
  return trusted(r) ? r!.data : undefined;
};

const average = (xs: number[]) => xs.reduce((a, b) => a + b, 0) / xs.length;

/** What a status line can say, the most pressing first: its order when no layer chooses (Screen's `StatusItem`). */
export const STATUS_ITEMS = ['water', 'smoke', 'temperature', 'lights', 'open', 'unlocked', 'playing', 'humidity'] as const;
export type StatusKey = (typeof STATUS_ITEMS)[number];

/** A part an item may count, with the signal of its value. */
type Watched = Counted & { reading: Signal<Reading | undefined> };
interface Scan {
  water: Watched[];
  smoke: Watched[];
  temps: Watched[];
  hums: Watched[];
  lights: Counted[];
  open: Watched[];
  locks: Watched[];
  players: Watched[];
  alarms: Watched[];
  batteries: Watched[];
}

/**
 * What each item and alert reads of a list of devices, looked up once for the list: a
 * reading then costs a line its values alone, not a search of every part of
 * every device. A device that changes comes in a new list (state/live.ts), and
 * what no longer shows lets go of its list.
 */
const scans = new WeakMap<Device[], Scan>();
function scan(list: Device[]): Scan {
  const known = scans.get(list);
  if (known) return known;
  const s: Scan = { water: [], smoke: [], temps: [], hums: [], lights: [], open: [], locks: [], players: [], alarms: [], batteries: [] };
  for (const d of list) {
    if (d.hidden) continue;
    for (const p of d.parts) {
      const watch = (to: Watched[], capability: string, value: string) => {
        if (has(p, capability)) to.push({ device: d, part: p, capability, value, reading: reading(d.id, p.id, capability, value) });
      };
      watch(s.water, 'water_leak', 'leak');
      watch(s.smoke, 'smoke', 'detected');
      watch(s.smoke, 'carbon_monoxide', 'detected');
      if (measuresAir(d, p)) {
        watch(s.temps, 'temperature_measurement', 'temperature');
        watch(s.hums, 'humidity_measurement', 'humidity');
      }
      if (has(p, 'onoff') && partKind(d, p) === 'light') s.lights.push({ device: d, part: p, capability: 'onoff', value: 'on' });
      watch(s.open, 'contact', 'open');
      watch(s.locks, 'lock', 'state');
      watch(s.players, 'media_playback', 'state');
      watch(s.alarms, 'alarm_panel', 'state');
      watch(s.batteries, 'battery', 'low');
      watch(s.batteries, 'battery', 'level');
    }
  }
  scans.set(list, s);
  return s;
}

/** Those whose value can be trusted and is `data`. */
const being = (list: Watched[], data: unknown): Counted[] =>
  list.filter((x) => {
    const r = x.reading.value;
    return trusted(r) && r!.data === data;
  });

/** Those whose value can be trusted and is a number, and the numbers. */
function numbers(list: Watched[]): [Counted[], number[]] {
  const counted: Counted[] = [];
  const data: number[] = [];
  for (const x of list) {
    const r = x.reading.value;
    if (trusted(r) && typeof r!.data === 'number') counted.push(x), data.push(r!.data);
  }
  return [counted, data];
}

/** A place's status from its devices, at most four items: those chosen in their order, else the most pressing first. */
export function statusOf(list: Device[], choice?: readonly StatusKey[]): StatusItem[] {
  const s = scan(list);
  const water = being(s.water, true);
  const smoke = being(s.smoke, true);
  const [temps, degrees] = numbers(s.temps);
  const [hums, percents] = numbers(s.hums);
  const lights = s.lights.filter((x) => shown(x.device.id, x.part.id, 'onoff', 'on').data === true);
  const open = being(s.open, true);
  const unlocked = being(s.locks, 'unlocked');
  const playing = being(s.players, 'playing');
  const name = (x: Counted[]) => x[0]!.device.name;
  const out: StatusItem[] = [];
  if (water.length) out.push({ key: 'water', text: water.length === 1 ? t('status.water_one', { name: name(water) }) : t('status.water', { count: water.length }), icon: 'leak', tone: 'danger', counted: water });
  if (smoke.length) out.push({ key: 'smoke', text: smoke.length === 1 ? t('status.smoke_one', { name: name(smoke) }) : t('status.smoke', { count: smoke.length }), icon: 'smoke', tone: 'danger', counted: smoke });
  if (temps.length) out.push({ key: 'temperature', text: quantity(average(degrees), 'celsius', 1), icon: 'thermo', counted: temps });
  if (lights.length) out.push({ key: 'lights', text: t('home.lights_on', { count: lights.length }), icon: 'light', tone: 'on', counted: lights });
  if (open.length) out.push({ key: 'open', text: open.length === 1 ? t('status.open_one', { name: name(open) }) : t('status.open', { count: open.length }), icon: 'door', tone: 'warn', counted: open });
  if (unlocked.length) out.push({ key: 'unlocked', text: unlocked.length === 1 ? t('status.unlocked_one', { name: name(unlocked) }) : t('status.unlocked', { count: unlocked.length }), icon: 'unlock', tone: 'warn', counted: unlocked });
  if (playing.length) out.push({ key: 'playing', text: playing.length === 1 ? t('status.playing_one', { name: name(playing) }) : t('status.playing', { count: playing.length }), icon: 'speaker', counted: playing });
  if (hums.length) out.push({ key: 'humidity', text: quantity(average(percents), 'percent', 0), icon: 'droplet', counted: hums });
  const chosen = choice ? choice.flatMap((k) => out.filter((x) => x.key === k)) : out;
  return chosen.slice(0, MAX_ITEMS);
}

/** Whether the status lines show (the arrangement's choice). */
export const linesOn = () => top.value.status_lines !== false;

/** The sheet of the devices an item counts, a chunk of its own: loaded with the first tap, then opened. */
type SheetProps = { title: string; counted: Counted[]; place?: Place; onClose: () => void };
let DevicesSheet: ComponentType<SheetProps> | null = null;
const loadSheet = () => (DevicesSheet ? Promise.resolve() : import('./DevicesSheet').then((m) => void (DevicesSheet = m.DevicesSheet)));

/** Opens the sheet of what an item counts. */
export function useCounted() {
  const [open, setOpen] = useState<{ title: string; counted: Counted[] } | null>(null);
  return {
    show: (title: string, counted: Counted[]) => void loadSheet().then(() => setOpen({ title, counted })),
    sheet: (place?: Place) => open && DevicesSheet && <DevicesSheet title={open.title} counted={open.counted} place={place} onClose={() => setOpen(null)} />,
  };
}

/**
 * A place's status line from its devices, under its heading: each item opens the devices it counts. It reads the
 * values itself, so that one that changes redraws this line and not the place's cards with it.
 */
export function StatusLine({ list, place, class: cls }: { list: Device[]; place: Place; class?: string }) {
  const c = useCounted();
  const items = linesOn() ? statusOf(list, placeLast(layers.value, place.id, 'status')) : [];
  if (!items.length) return null;
  return (
    <p class={cx('status-line', cls)}>
      {items.map((x) => (
        <button type="button" class={cx('status-item', 'num', x.tone && `is-${x.tone}`)} key={x.key} onClick={() => c.show(x.text, x.counted)}>
          {x.text}
        </button>
      ))}
      {c.sheet(place)}
    </p>
  );
}

// ---- badges ----

export const BADGES = ['mode', 'people', 'alarm', 'weather', 'energy', 'alerts'] as const;
export type Badge = (typeof BADGES)[number];

/** How long a device has not been heard before the strip says it does not answer. */
const OFFLINE_AFTER = 10 * 60_000;
/** Moves on when a device that does not answer reaches OFFLINE_AFTER (a timer set to that moment). */
const clock = signal(Date.now());

/** Devices with a place that do not answer. One too old for its module answers: its page says what to do. A gateway's radio is counted only while the gateway itself answers. */
const quiet = computed(() => {
  const all = devices.value ?? [];
  const byId = new Map(all.map((d) => [d.id, d]));
  return all.filter((d) => !d.hidden && d.place && !d.left_at && !d.firmware_required && unreachable(d) && d.parts[0]).filter((d) => !d.part_of || !unreachable(byId.get(d.part_of)));
});

let lastHeard: ReadonlyMap<string, number> = new Map();
/** When each of those was last heard, its newest reading; one never heard is not in it. It follows every reading that arrives only while there are such devices, and is a new map only when one of them was heard. */
const heard = computed(() => {
  const ids = new Set(quiet.value.map((d) => d.id));
  const at = new Map<string, number>();
  if (ids.size) {
    void valuesTick.value;
    for (const r of allReadings()) if (ids.has(r.device)) at.set(r.device, Math.max(at.get(r.device) ?? 0, Date.parse(r.at)));
  }
  if (at.size !== lastHeard.size || [...at].some(([id, x]) => lastHeard.get(id) !== x)) lastHeard = at;
  return lastHeard;
});

/** What is wrong now: alarms going off, water, smoke or carbon monoxide found, devices that left their network or do not answer, low batteries, modules that stopped. It reads the values that can say so and no others, so that a home's readings pass it by. */
export const alerts = computed(() => {
  const now = clock.value;
  const all = devices.value ?? [];
  const s = scan(all);
  const water = being(s.water, true);
  const [smoke, co] = ['smoke', 'carbon_monoxide'].map((c) => being(s.smoke.filter((x) => x.capability === c), true)) as [Counted[], Counted[]];
  const alarm = being(s.alarms, 'triggered');
  const battery: Counted[] = [];
  for (const x of s.batteries) {
    const r = x.reading.value;
    if (trusted(r) && (r!.data === true || (typeof r!.data === 'number' && r!.data <= 15)) && !battery.some((b) => b.device === x.device)) battery.push(x);
  }
  const first = (d: Device): Counted => ({ device: d, part: d.parts[0]!, capability: '', value: '' });
  const left = all.filter((d) => !d.hidden && d.place && d.left_at && d.parts[0]).map(first);
  // Said once it has not been heard for OFFLINE_AFTER; one never heard at once.
  const late = (d: Device) => now - (heard.value.get(d.id) ?? 0) >= OFFLINE_AFTER;
  const offline = quiet.value.filter(late).map(first);
  const soon = quiet.value.filter((d) => !late(d)).map((d) => heard.value.get(d.id)! + OFFLINE_AFTER);
  const stopped = (modules.value ?? []).filter((m) => m.app?.stopped || (m.enabled && (m.state === 'failing' || m.state === 'stopped_after_failures' || m.state === 'incompatible')));
  // The home's energy alerts active now, by its Energy device's count, while energy is on; the strip reads which (Alerts.tsx).
  const e = energyOn.value && all.find((d) => d.module === 'energy');
  const energy = e ? Number(reading(e.id, 'main', 'home_energy', 'active_alerts').value?.data) || 0 : 0;
  return { water, smoke, co, alarm, battery, left, offline, heard: heard.value, next: soon.length ? Math.min(...soon) : undefined, stopped, energy };
});

/** Whether the alerts strip shows (the arrangement's choice: the badge `alerts`). */
export const alertsOn = () => (top.value.badges ?? BADGES).includes('alerts');

/**
 * The alerts strip (Alerts.tsx, a chunk of its own): loaded once something
 * is wrong, and for someone who may configure the home, whose rules may keep
 * failing. A device that does not answer moves the strip on when it has not
 * been heard for 10 minutes, by a timer set to that moment.
 */
export function AlertsStrip() {
  const a = alerts.value;
  useEffect(() => {
    if (a.next === undefined) return;
    const timer = setTimeout(() => (clock.value = Date.now()), Math.max(0, a.next - Date.now()) + 50);
    return () => clearTimeout(timer);
  }, [a.next]);
  const wrong = a.alarm.length + a.water.length + a.smoke.length + a.co.length + a.offline.length + a.left.length + a.battery.length + a.stopped.length + a.energy > 0;
  const want = alertsOn() && (wrong || may('configure'));
  const m = useChunk(want, () => import('./Alerts'));
  return m && <m.Alerts />;
}

const ALARM_TONE: Record<string, string> = { triggered: 'danger', pending: 'danger', arming: 'warn', disarmed: 'neutral' };

/** A badge: a pill that opens a device, a page or the devices it counts. */
function Pill({ icon, tone = 'neutral', children, href, onClick }: { icon: IconName; tone?: string; children: ComponentChildren; href?: string; onClick?: () => void }) {
  const cls = cx('pill', 'badge', `tone-${tone}`);
  if (href)
    return (
      <Link href={href} class={cls}>
        <Icon name={icon} size={14} />
        {children}
      </Link>
    );
  return (
    <button type="button" class={cls} onClick={onClick}>
      <Icon name={icon} size={14} />
      {children}
    </button>
  );
}

/** The badges at the top of the home screen, those the arrangement chose, in its order. */
export function Badges() {
  const which = top.value.badges ?? BADGES;
  const all = devices.value ?? [];
  const badge = (b: Badge): JSX.Element[] => {
    switch (b) {
      case 'mode':
        return [<ModeBadge key="mode" />];
      case 'people':
        return [<PeopleBadge key="people" />];
      case 'alarm':
        return all
          .filter((d) => !d.hidden)
          .flatMap((d) => d.parts.filter((p) => has(p, 'alarm_panel')).map((p) => ({ d, p, st: now(d, p, 'alarm_panel', 'state') })))
          .map(({ d, p, st }) => (
            <Pill key={`alarm-${d.id}/${p.id}`} icon="shield" tone={typeof st === 'string' ? (ALARM_TONE[st] ?? 'accent') : 'neutral'} href={`/device/${d.id}`}>
              {typeof st === 'string' ? t('badge.alarm', { state: optionName(st) }) : d.name}
            </Pill>
          ));
      case 'weather': {
        const d = all.find((x) => !x.hidden && isWeather(x));
        if (!d) return [];
        const part = nowPart(d, 'weather');
        const temp = fx(d, part, 'weather', 'temperature');
        const cond = fx(d, part, 'weather', 'condition');
        if (temp === undefined && cond === undefined) return [];
        return [
          <Pill key="weather" icon={conditionIcon(cond, fx(d, part, 'weather', 'daylight'))} href={`/device/${d.id}`}>
            <span class="num">{typeof temp === 'number' ? quantity(temp, 'celsius', 0) : ''}</span>
            {typeof cond === 'string' && <span class="badge-words">{optionName(cond)}</span>}
          </Pill>,
        ];
      }
      case 'energy':
        return energyOn.value && all.some((d) => d.parts.some((p) => has(p, 'energy_meter')))
          ? [
              <Pill key="energy" icon="meter" href="/energy">
                {t('energy.title')}
              </Pill>,
            ]
          : [];
      case 'alerts':
        // Drawn as the alerts strip, above the status line (AlertsStrip).
        return [];
    }
  };
  const when = last(layers.value, 'badges_when');
  const shownBadges = which.filter((b) => holds(when?.[b])).flatMap(badge);
  if (!shownBadges.length) return null;
  return (
    <section class="summary" aria-label={t('home.summary')}>
      {shownBadges}
    </section>
  );
}
