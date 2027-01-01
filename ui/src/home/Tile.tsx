// A device on the home screen. Its control comes from its capabilities: a
// switch acts on one tap and opens the device on a long press or with its
// arrow; a dimmable light has its slider on the tile; colour, white and
// effects open a sheet; a sensor shows its value and how fresh it is; a
// button shows its last press. Values that cannot be trusted look calmer and
// say since when. A card may give a tile its own name, the values it shows,
// whether its controls are on it, and what a tap and a hold do (Look,
// act.ts).
import { createContext, type ComponentChildren, type ComponentType } from 'preact';
import { useContext, useEffect, useState } from 'preact/hooks';
import { request } from '../api/client';
import { Link, useLocation } from 'wouter-preact';
import type { CardAction, CardValue, Device, Part } from '../api/types';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { ChoiceChooser, isOn, LevelSlider, lightSwatch, OutcomeMark, toggle } from '../controls/controls';
import { clock, counterActions, coverActions, lockToggle, mediaActions, mediaText, numberStep, press, Setpoint, thermostatText, timerActions, timerLeft, useNow, vacuumActions, valveToggle } from '../controls/more';
import { command } from '../state/commands';
import { buttonName, IrGrid, lastSend, SendMark, sendIr } from '../controls/infrared';
import { Dialog } from '../kit/dialog';
import { LinkButton } from '../kit/kit';
import { optionName } from '../text/names';
import { airLevel, LEVEL_TONE } from '../controls/values';
import type { IconName } from '../kit/icons';
import { marked, nothingOn, offlineText, qualityText, unconfirmed, unreachable, valueText } from '../controls/values';
import { FromHome } from './fromHome';
import { onTopic, reading, useTopics } from '../state/live';
import { shown } from '../state/commands';
import { relative } from '../text/format';
import { eventName, kindName, partName } from '../text/names';
import { t } from '../text/t';
import { lastEvents } from './feeds';
import { deviceIcon, has, iconOf, partKind, sensorValues, trusted, type TileKind, type TileSpec } from './model';
import { defaultShow, fullLabel, hasHistory, shownOf, type Shown } from './shows';
import { LightSheet } from './LightSheet';
import { noteText, stateText, switchText, useWake } from './says';
import { SolarTile, WeatherTile } from '../controls/weather';
import { lazyPart } from '../kit/lazy';
import { act, useLongPress } from './act';

/** What a tap on the tile of a device that does not answer opens: why, and Reconnect. A chunk of its own. */
const ReconnectSheet = lazyPart(() => import('../pages/Reconnect').then((m) => m.ReconnectSheet));

function batteryLow(d: Device): boolean {
  for (const p of d.parts) {
    if (!has(p, 'battery')) continue;
    const low = reading(d.id, p.id, 'battery', 'low').value;
    if (low?.data === true) return true;
    const lvl = reading(d.id, p.id, 'battery', 'level').value;
    if (typeof lvl?.data === 'number' && lvl.data <= 15) return true;
  }
  return false;
}

function Badges({ device }: { device: Device }) {
  const low = batteryLow(device);
  // A device shown from another home has a small home badge.
  const from = device.module === 'homes' ? <FromHome device={device} /> : null;
  if (!low) return from;
  return (
    <>
      {from}
      <span class="tile-badge tone-warn" title={t('tile.battery_low')}>
        <Icon name="battery" size={14} />
        <span class="visually-hidden">{t('tile.battery_low')}</span>
      </span>
    </>
  );
}

/** How a card shows a tile: its name on the screen, the values it shows, its controls, its size. */
export interface Look {
  name?: string;
  show?: CardValue[];
  controls?: boolean;
  size?: 'small' | 'wide' | 'large' | 'full';
  /** What a tap does, when not the tile's own. */
  tap?: CardAction;
  /** What a hold does, when not opening the device. */
  hold?: CardAction;
  /** An icon in place of the device's own (a picture card's). */
  icon?: IconName;
}
const LookOf = createContext<Look>({});
const useLook = () => useContext(LookOf);

/**
 * A tile's main button: a tap does `own` (or what the card says), a hold
 * opens the device (or what the card says). `held` tiles take a hold even
 * when the card says nothing of it.
 */
function useMain(device: Device, own: () => void, held = false) {
  const look = useLook();
  const [, go] = useLocation();
  const open = `/device/${device.id}`;
  const lp = useLongPress(() => act(look.hold, () => go(open), go, open));
  const long = held || !!look.hold;
  return {
    ...(long ? lp.handlers : {}),
    onClick: () => {
      if (long && lp.fired.current) return;
      act(look.tap, own, go, open);
    },
  };
}
const nameOf = (look: Look, device: Device, part?: Part) => look.name || (part ? partName(device, part) : device.name);
const controlsOn = (look: Look) => look.controls !== false;

/** A value's graph, a chunk of its own: loaded with the first tap on a value, then opened. */
let ValueSheet: ComponentType<{ device: Device; part: Part; value: CardValue; onClose: () => void }> | null = null;
const loadSheet = () => (ValueSheet ? Promise.resolve() : import('./ValueSheet').then((m) => void (ValueSheet = m.ValueSheet)));

/** What a card shows of its values: its own choice, else its tile's by kind. */
const chosen = (look: Look, device: Device, part: Part, kind: TileKind) => (look.show?.length ? look.show : defaultShow(device, part, kind));

/**
 * The values a card shows, below its main button, each with its label; a
 * tap on one opens its graph. On a card of readings the first is its main
 * value, large with its label above it; the rest are small, on one line, or
 * named one under the other on a large card.
 */
function Vals({ device, items, main, children }: { device: Device; items: Shown[]; main: boolean; children?: ComponentChildren }) {
  const look = useLook();
  const [open, setOpen] = useState<Shown | null>(null);
  if (!items.length && !children) return null;
  const rows = look.size === 'large' || look.size === 'full';
  const one = (x: Shown, big: boolean) => {
    const body = big ? (
      <>
        {x.label && <span class="tile-v-label">{x.label}</span>}
        <span class="tile-value num">{x.text}</span>
      </>
    ) : (
      <>
        {x.label && <span class="tile-v-label">{x.label}</span>}
        <span class="num">{x.text}</span>
      </>
    );
    const cls = cx('tile-v', big && 'tile-v-main');
    if (!hasHistory(x.v.capability, x.v.value)) return (
      <span class={cls} key={x.key}>
        {body}
      </span>
    );
    return (
      <button type="button" class={cls} key={x.key} onClick={() => void loadSheet().then(() => setOpen(x))} aria-label={t('tile.value_graph', { value: `${x.label ?? fullLabel(x.v)} ${x.text}` })}>
        {body}
      </button>
    );
  };
  const [first, ...rest] = main ? items : [undefined, ...items];
  return (
    <div class={cx('tile-vals', rows && 'is-rows')}>
      {first && one(first, true)}
      {rest.length > 0 && <span class="tile-v-more">{rest.map((x) => x && one(x, false))}</span>}
      {children}
      {open && ValueSheet && <ValueSheet device={device} part={open.part} value={open.v} onClose={() => setOpen(null)} />}
    </div>
  );
}

export function Tile({ spec, look }: { spec: TileSpec; look?: Look }) {
  return <LookOf.Provider value={look ?? {}}>{tileOf(spec)}</LookOf.Provider>;
}

function tileOf(spec: TileSpec) {
  if (spec.kind === 'switch') return <SwitchTile device={spec.device} part={spec.part} />;
  if (spec.kind === 'sensor') return <SensorTile device={spec.device} part={spec.part} />;
  if (spec.kind === 'button') return <ButtonTile device={spec.device} />;
  if (spec.kind === 'choice') return <ChoiceTile device={spec.device} part={spec.part} />;
  if (spec.kind === 'remote_ir') return <RemoteTile device={spec.device} />;
  if (spec.kind === 'weather') return <ForecastTile device={spec.device} solar={false} />;
  if (spec.kind === 'solar') return <ForecastTile device={spec.device} solar />;
  if (spec.kind === 'thermostat') return <ThermostatTile device={spec.device} part={spec.part} />;
  if (spec.kind === 'timer') return <TimerTile device={spec.device} part={spec.part} />;
  if (spec.kind === 'list') return <ListTile device={spec.device} part={spec.part} />;
  if (spec.kind !== 'chooser' && spec.kind !== 'plain') return <ActionTile device={spec.device} part={spec.part} kind={spec.kind} />;
  return <PlainTile device={spec.device} part={spec.part} chooser={spec.kind === 'chooser'} />;
}

function ForecastTile({ device, solar }: { device: Device; solar: boolean }) {
  const look = useLook();
  return solar ? <SolarTile device={device} name={look.name} /> : <WeatherTile device={device} name={look.name} />;
}

function OpenLink({ device, name }: { device: Device; name: string }) {
  return (
    <Link href={`/device/${device.id}`} class="tile-open" aria-label={t('tile.open', { name })} title={t('tile.open', { name })}>
      <Icon name="right" size={16} />
    </Link>
  );
}

function SwitchTile({ device, part }: { device: Device; part: Part }) {
  const [, go] = useLocation();
  const [sheet, setSheet] = useState(false);
  const [help, setHelp] = useState(false);
  const look = useLook();
  const name = nameOf(look, device, part);
  const controls = controlsOn(look);
  const { on, pending } = isOn({ device, part });
  const r = reading(device.id, part.id, 'onoff', 'on').value;
  // "No answer" when the device does not answer, not because one value cannot be read.
  const offline = unreachable(device);
  const main = useMain(
    device,
    () => {
      if (offline) setHelp(true);
      else if (controls) toggle({ device, part });
      else go(`/device/${device.id}`);
    },
    true,
  );
  const dimmable = has(part, 'level');
  const more = ['color', 'color_temperature', 'light_effect', 'stored_scenes', 'fan', 'media_playback', 'volume', 'tv_remote'].some((c) => has(part, c));
  const remote = has(part, 'tv_remote');
  const media = has(part, 'media_playback') ? mediaText({ device, part }) : null;
  // A purifier or a fan with a sensor says how good the air is.
  const airCap = part.capabilities.find((c) => c.capability === 'air_quality' || c.capability === 'pm25_measurement' || c.capability === 'co2_measurement')?.capability;
  const air = airCap ? airLevel(airCap, reading(device.id, part.id, airCap, airCap === 'air_quality' ? 'level' : airCap.replace('_measurement', '')).value?.data) : null;
  const swatch = on ? lightSwatch({ device, part }) : undefined;
  const q = offline ? qualityText(r ?? undefined, device) : r && r.quality !== 'fresh' ? qualityText(r, device) : null;
  // Its last known state, when the device has not confirmed it yet (back after a power cut).
  const note = !offline && on !== undefined && !pending ? unconfirmed(r) : null;
  const items = shownOf(device, part, chosen(look, device, part, 'switch'));
  const state = switchText({ device, part }) ?? q ?? t('value.none');
  return (
    <div class={cx('tile', 'tile-switch', on && 'is-on', offline && 'is-off', marked(device) && 'is-left', pending && 'is-pending', items.length > 0 && 'has-vals')}>
      <button
        type="button"
        class="tile-main"
        aria-pressed={!!on}
        aria-label={`${name}: ${offline && q ? q : state}${note ? `, ${note}` : ''}`}
        {...main}
      >
        <span class="tile-icon" style={swatch ? { '--swatch': swatch } : undefined}>
          <Icon name={look.icon ?? iconOf(device, part)} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-state num">{offline && q ? q : on && media ? media : state}</span>
        {note && <span class="tile-quality">{note}</span>}
        {air && <span class={`tile-level tone-${LEVEL_TONE[air]}`}>{t('air.level', { level: optionName(air) })}</span>}
      </button>
      <Vals device={device} items={items} main={false} />
      <div class="tile-corner">
        <OutcomeMark device={device} part={part} />
        <Badges device={device} />
        <OpenLink device={device} name={name} />
      </div>
      {(dimmable || more) && !offline && controls && (
        <div class="tile-extra">
          {dimmable && <LevelSlider device={device} part={part} hideLabel class="tile-slider" />}
          {more && (
            <button type="button" class="tile-more" aria-label={t(remote ? 'tile.remote' : 'tile.light_settings', { name })} title={t(remote ? 'tile.remote' : 'tile.light_settings', { name })} onClick={() => setSheet(true)}>
              <Icon name={remote ? 'grid' : has(part, 'color') || has(part, 'color_temperature') ? 'palette' : 'sliders'} size={18} />
            </button>
          )}
        </div>
      )}
      {sheet && <LightSheet device={device} part={part} onClose={() => setSheet(false)} />}
      {help && <ReconnectSheet device={device} onClose={() => setHelp(false)} />}
    </div>
  );
}

function sensorTone(cap: string, data: unknown): string | false {
  if (cap === 'internet_connection') return data === 'disconnected' || data === 'unconfigured' ? 'is-warn' : false;
  if (cap === 'printer' || cap === 'supply_level') return data === 'stopped' || data === 'low' || data === 'empty' ? 'is-warn' : false;
  if (cap === 'ups') return data === 'low_battery' ? 'is-alarm' : data === 'on_battery' || data === 'off' ? 'is-warn' : false;
  if (cap === 'storage_health') return data === 'failed' ? 'is-alarm' : typeof data === 'string' && data !== 'healthy' ? 'is-warn' : false;
  if (cap === 'internet_line') return data === 'down' ? 'is-warn' : false;
  if (cap === 'network_access') return data === false ? 'is-warn' : false;
  if (data !== true) return false;
  if (cap === 'water_leak') return 'is-alarm';
  if (cap === 'contact') return 'is-warn';
  if (cap === 'occupancy' || cap === 'presence') return 'is-active';
  return false;
}

/** A calendar's tile: what is on now and next as the person sees it (its owner reads their own titles), as the agenda card reads them; its values `event` and `next_event` carry the household's text ("(private event)"), which rules and history keep. */
function useOwnTitles(device: Device): { event?: string; next?: string } | null {
  const isCal = device.parts.some((p) => has(p, 'calendar'));
  const [own, setOwn] = useState<{ event?: string; next?: string } | null>(null);
  useTopics(isCal && 'calendar');
  useEffect(() => {
    if (!isCal) return;
    const read = () => {
      const now = Date.now();
      const at = (x: number) => encodeURIComponent(new Date(x).toISOString());
      void request<{ items: { starts: string; ends: string; title?: string; detail: string }[] }>('GET', `/calendar/items?from=${at(now)}&to=${at(now + 2 * 86_400_000)}&calendars=${encodeURIComponent(device.id)}`).then(
        (r) => {
          const said = (x?: { title?: string; detail: string }) => (x ? (x.detail === 'busy' ? t('cal.busy') : (x.title ?? '')) : undefined);
          setOwn({ event: said(r.items.find((x) => Date.parse(x.starts) <= now)), next: said(r.items.find((x) => Date.parse(x.starts) > now)) });
        },
        () => setOwn(null),
      );
    };
    read();
    return onTopic('calendar', read);
  }, [device.id, isCal]);
  return own;
}

function SensorTile({ device, part }: { device: Device; part: Part }) {
  const [, go] = useLocation();
  const look = useLook();
  const own = useOwnTitles(device);
  const main = useMain(device, () => go(`/device/${device.id}`));
  const name = nameOf(look, device, part);
  // Smoke and carbon monoxide that are detected are what the card says, whatever it chose.
  const alarms = sensorValues(part).filter(([c, v]) => {
    if (c !== 'smoke' && c !== 'carbon_monoxide') return false;
    const r = reading(device.id, part.id, c, v).value;
    return trusted(r) && r!.data === true;
  });
  const list: CardValue[] = alarms.length ? alarms.map(([capability, value]) => ({ capability, value })) : chosen(look, device, part, 'sensor');
  const items = shownOf(device, part, list).map((x) => (own && x.v.capability === 'calendar' && (x.v.value === 'event' || x.v.value === 'next_event') ? { ...x, text: (x.v.value === 'event' ? own.event : own.next) ?? x.text } : x));
  const first = items[0];
  // A total of today is shown without a live reading; the tone and the air's level are of a reading.
  const tone = first?.ok && first.reading ? sensorTone(first.v.capability, first.reading.data) : false;
  const untrusted = items.every((x) => !x.ok || x.reading?.quality === 'stale');
  const q = first && !nothingOn(device, first.v.capability, first.v.value, first.reading) ? qualityText(first.reading, device) : null;
  const air = items.map((x) => (x.ok && x.reading ? airLevel(x.v.capability, x.reading.data) : null)).find(Boolean);
  const said = items.filter((x) => x.ok).map((x) => (x.label ? `${x.label} ${x.text}` : x.text));
  return (
    <div class={cx('tile', 'tile-sensor', 'has-vals', alarms.length ? 'is-alarm' : tone, untrusted && 'is-off')}>
      <button type="button" class="tile-main" {...main} aria-label={`${name}: ${said.join(', ') || q || t('value.none')}`}>
        <span class="tile-icon">
          <Icon name={look.icon ?? iconOf(device, part)} size={22} />
        </span>
        <span class="tile-name">{name}</span>
      </button>
      <Vals device={device} items={items} main>
        {!items.length && <span class="tile-value">{t('value.none')}</span>}
        {air && <span class={`tile-level tone-${LEVEL_TONE[air]}`}>{t('air.level', { level: optionName(air) })}</span>}
        {q && <span class="tile-quality">{q}</span>}
      </Vals>
      <div class="tile-corner">
        <Badges device={device} />
      </div>
    </div>
  );
}

function ButtonTile({ device }: { device: Device }) {
  const [, go] = useLocation();
  const look = useLook();
  const main = useMain(device, () => go(`/device/${device.id}`));
  const ev = lastEvents.value.get(device.id);
  const what = ev ? t('tile.last_press', { what: eventName(ev.capability ?? 'button', ev.value ?? 'pressed'), when: relative(ev.at) }) : t('tile.no_press');
  const part = device.parts[0]!;
  const items = shownOf(device, part, chosen(look, device, part, 'button'));
  return (
    <div class={cx('tile', 'tile-sensor', items.length > 0 && 'has-vals')}>
      <button type="button" class="tile-main" {...main}>
        <span class="tile-icon">
          <Icon name="button" size={22} />
        </span>
        <span class="tile-name">{nameOf(look, device)}</span>
        <span class="tile-state">{what}</span>
      </button>
      <Vals device={device} items={items} main={false} />
      <div class="tile-corner">
        <Badges device={device} />
      </div>
    </div>
  );
}

function PlainTile({ device, part, chooser }: { device: Device; part: Part; chooser: boolean }) {
  const [, go] = useLocation();
  const [sheet, setSheet] = useState(false);
  const look = useLook();
  const main = useMain(device, () => (chooser && controlsOn(look) ? setSheet(true) : go(`/device/${device.id}`)));
  const name = nameOf(look, device, part);
  const effect = has(part, 'light_effect') ? shown(device.id, part.id, 'light_effect', 'effect').data : undefined;
  const items = shownOf(device, part, chosen(look, device, part, 'plain'));
  return (
    <div class={cx('tile', 'tile-sensor', unreachable(device) && 'is-off', marked(device) && 'is-left', items.length > 0 && 'has-vals')}>
      <button type="button" class="tile-main" {...main}>
        <span class="tile-icon">
          <Icon name={look.icon ?? iconOf(device, part)} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-state">
          {unreachable(device) ? offlineText(device) : typeof effect === 'string' ? valueText('light_effect', 'effect', effect) : kindName(partKind(device, part))}
        </span>
      </button>
      <Vals device={device} items={items} main={false} />
      <div class="tile-corner">
        <OpenLink device={device} name={name} />
      </div>
      {sheet && <LightSheet device={device} part={part} onClose={() => setSheet(false)} />}
    </div>
  );
}

function ChoiceTile({ device, part }: { device: Device; part: Part }) {
  const [, go] = useLocation();
  const look = useLook();
  const main = useMain(device, () => go(`/device/${device.id}`));
  const name = nameOf(look, device, part);
  const s = shown(device.id, part.id, 'choice', 'option');
  const items = shownOf(device, part, chosen(look, device, part, 'choice'));
  const offline = unreachable(device);
  const note = !offline && !s.pending ? unconfirmed(s.reading) : null;
  return (
    <div class={cx('tile', 'tile-sensor', offline && 'is-off', marked(device) && 'is-left', items.length > 0 && 'has-vals')}>
      <button type="button" class="tile-main" {...main}>
        <span class="tile-icon">
          <Icon name={look.icon ?? iconOf(device, part)} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-value">{offline ? offlineText(device) : typeof s.data === 'string' ? valueText('choice', 'option', s.data) : t('value.none')}</span>
        {note && <span class="tile-quality">{note}</span>}
      </button>
      <Vals device={device} items={items} main={false} />
      <div class="tile-corner">
        <OutcomeMark device={device} part={part} />
      </div>
      {controlsOn(look) && (
        <div class="tile-extra tile-choices">
          <ChoiceChooser device={device} part={part} label={name} />
        </div>
      )}
    </div>
  );
}

interface Act {
  icon: IconName;
  label: string;
  run: () => void;
  on?: boolean;
}

/** Small buttons along the bottom of a tile. */
function TileActions({ actions }: { actions: Act[] }) {
  return (
    <div class="tile-actions">
      {actions.map((a) => (
        <button
          type="button"
          class={cx('tile-act', a.on && 'is-on')}
          key={a.label}
          aria-label={a.label}
          title={a.label}
          onClick={(e) => {
            e.stopPropagation();
            a.run();
          }}
        >
          <Icon name={a.icon} size={18} />
        </button>
      ))}
    </div>
  );
}

/** A device whose tile shows its state and a few actions: blinds, locks, alarms, media, vacuums, valves, sirens, numbers, counters, buttons on the screen, texts and dates. */
function ActionTile({ device, part, kind }: { device: Device; part: Part; kind: TileKind }) {
  const [, go] = useLocation();
  const [sheet, setSheet] = useState(false);
  const [help, setHelp] = useState(false);
  const wake = useWake(kind === 'wakeup');
  const p = { device, part };
  const look = useLook();
  const name = nameOf(look, device, part);
  const v = (cap: string, value: string) => shown(device.id, part.id, cap, value).data;
  let state = stateText(p, kind);
  let actions: Act[] = [];
  let main: () => void = () => setSheet(true);
  let tone: string | false = false;
  let icon: IconName = look.icon ?? iconOf(device, part);
  switch (kind) {
    case 'cover':
      actions = coverActions(p);
      break;
    case 'lock': {
      const st = v('lock', 'state');
      main = lockToggle(p);
      tone = st === 'jammed' ? 'is-warn' : st === 'unlocked' ? 'is-active' : false;
      icon = st === 'unlocked' ? 'unlock' : 'lock';
      break;
    }
    case 'alarm': {
      const st = v('alarm_panel', 'state');
      tone = st === 'triggered' || st === 'pending' ? 'is-alarm' : st && st !== 'disarmed' ? 'is-active' : false;
      break;
    }
    case 'media':
      actions = mediaActions(p);
      tone = v('media_playback', 'state') === 'playing' ? 'is-active' : false;
      break;
    case 'vacuum': {
      const st = v('vacuum', 'state');
      actions = vacuumActions(p);
      tone = st === 'error' ? 'is-warn' : st === 'cleaning' ? 'is-active' : false;
      break;
    }
    case 'valve': {
      const st = v('valve', 'state');
      main = valveToggle(p);
      tone = st === 'open' ? 'is-active' : false;
      break;
    }
    case 'siren': {
      const on = v('siren', 'active') === true;
      tone = on ? 'is-alarm' : false;
      if (on) main = () => void command(device, part.id, 'siren', 'stop', undefined, [{ part: part.id, capability: 'siren', value: 'active', data: false }]);
      break;
    }
    case 'number': {
      const n = v('number', 'value');
      const step = numberStep(part);
      actions = [
        { icon: 'minus', label: t('command.number.decrement'), run: () => void command(device, part.id, 'number', 'decrement', { by: step }, typeof n === 'number' ? [{ part: part.id, capability: 'number', value: 'value', data: n - step }] : []) },
        { icon: 'plus', label: t('command.number.increment'), run: () => void command(device, part.id, 'number', 'increment', { by: step }, typeof n === 'number' ? [{ part: part.id, capability: 'number', value: 'value', data: n + step }] : []) },
      ];
      break;
    }
    case 'counter':
      actions = counterActions(p).slice(0, 2);
      break;
    case 'press':
      main = () => press(p);
      break;
    case 'wake':
      main = () => void command(device, part.id, 'wake_on_lan', 'wake');
      break;
    // Its next ring and why, or that it rings, in words; Skip next, and Snooze and Stop while it rings.
    case 'wakeup':
      state = wake?.wakeText(p) ?? '';
      actions = wake?.wakeActions(p) ?? [];
      tone = v('alarm', 'state') === 'ringing' && 'is-active';
      main = () => go(`/device/${device.id}`);
      break;
  }
  const offline = unreachable(device);
  const note = noteText(p, kind);
  if (!controlsOn(look)) {
    actions = [];
    main = () => go(`/device/${device.id}`);
  }
  const own = main;
  const tap = useMain(
    device,
    () => {
      if (offline) setHelp(true);
      else own();
    },
    true,
  );
  const items = shownOf(device, part, chosen(look, device, part, kind));
  return (
    <div class={cx('tile', 'tile-sensor', tone, offline && 'is-off', marked(device) && 'is-left', items.length > 0 && 'has-vals')}>
      <button type="button" class="tile-main" aria-label={`${name}: ${offline ? offlineText(device) : state}${note ? `, ${note}` : ''}`} {...tap}>
        <span class="tile-icon">
          <Icon name={icon} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class={cx(kind === 'number' || kind === 'counter' ? 'tile-value' : 'tile-state', 'num')}>{offline ? offlineText(device) : state}</span>
        {note && <span class="tile-quality">{note}</span>}
      </button>
      <Vals device={device} items={items} main={false} />
      <div class="tile-corner">
        <OutcomeMark device={device} part={part} />
        <Badges device={device} />
        <OpenLink device={device} name={name} />
      </div>
      {actions.length > 0 && !offline && <TileActions actions={actions} />}
      {sheet && <LightSheet device={device} part={part} onClose={() => setSheet(false)} />}
      {help && <ReconnectSheet device={device} onClose={() => setHelp(false)} />}
    </div>
  );
}

function ThermostatTile({ device, part }: { device: Device; part: Part }) {
  const [, go] = useLocation();
  const look = useLook();
  const main = useMain(device, () => go(`/device/${device.id}`));
  const name = nameOf(look, device, part);
  const p = { device, part };
  const action = shown(device.id, part.id, 'thermostat', 'action').data;
  const offline = unreachable(device);
  const set = shown(device.id, part.id, 'thermostat', 'setpoint');
  const note = !offline && !set.pending ? unconfirmed(set.reading) : null;
  const items = shownOf(device, part, chosen(look, device, part, 'thermostat'));
  return (
    <div class={cx('tile', 'tile-sensor', 'tile-thermostat', action === 'heating' && 'is-heating', action === 'cooling' && 'is-cooling', offline && 'is-off', marked(device) && 'is-left', items.length > 0 && 'has-vals')}>
      <button type="button" class="tile-main" {...main}>
        <span class="tile-icon">
          <Icon name={look.icon ?? iconOf(device, part)} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-state num">{offline ? offlineText(device) : thermostatText(p) || t('value.none')}</span>
        {note && <span class="tile-quality">{note}</span>}
      </button>
      <Vals device={device} items={items} main={false} />
      <div class="tile-corner">
        <OutcomeMark device={device} part={part} />
        <Badges device={device} />
      </div>
      {!offline && controlsOn(look) && (
        <div class="tile-extra">
          <Setpoint {...p} />
        </div>
      )}
    </div>
  );
}

function TimerTile({ device, part }: { device: Device; part: Part }) {
  const [, go] = useLocation();
  const look = useLook();
  const main = useMain(device, () => go(`/device/${device.id}`));
  const name = nameOf(look, device, part);
  const p = { device, part };
  const st = shown(device.id, part.id, 'timer', 'state').data;
  const now = useNow(st === 'running');
  const { state, left } = timerLeft(p, now);
  return (
    <div class={cx('tile', 'tile-sensor', state === 'running' && 'is-active')}>
      <button type="button" class="tile-main" {...main}>
        <span class="tile-icon">
          <Icon name="clock" size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-value num">{left !== null && state !== 'idle' ? clock(left) : optionName(state)}</span>
      </button>
      <div class="tile-corner">
        <OutcomeMark device={device} part={part} />
      </div>
      {controlsOn(look) && <TileActions actions={timerActions(p)} />}
    </div>
  );
}

/** A device taught to the hub by infrared: one tile, a few of its buttons, the rest in a sheet. */
function RemoteTile({ device }: { device: Device }) {
  const [sheet, setSheet] = useState(false);
  const look = useLook();
  const name = nameOf(look, device);
  const main = useMain(device, () => setSheet(true), true);
  const last = lastSend(device);
  const lastButton = last ? device.parts.find((p) => p.id === last.part) : undefined;
  const offline = unreachable(device);
  const few = device.parts.slice(0, 2);
  return (
    <div class={cx('tile', 'tile-sensor', offline && 'is-off', marked(device) && 'is-left')}>
      <button
        type="button"
        class="tile-main"
        {...main}
        aria-label={`${name}: ${t('ir.buttons', { count: device.parts.length })}`}
      >
        <span class="tile-icon">
          <Icon name={deviceIcon(device)} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-state">
          {offline ? offlineText(device) : lastButton && last?.state !== 'sending' ? t('ir.last_sent', { button: buttonName(lastButton) }) : t('ir.buttons', { count: device.parts.length })}
        </span>
      </button>
      <div class="tile-corner">
        <SendMark state={last?.state} />
        <OpenLink device={device} name={name} />
      </div>
      {!offline && controlsOn(look) && (
        <div class="tile-actions">
          {few.map((p) => (
            <button
              type="button"
              class="tile-act tile-act-text"
              key={p.id}
              title={t('ir.send_named', { button: buttonName(p) })}
              onClick={(e) => {
                e.stopPropagation();
                sendIr(device, p);
              }}
            >
              {buttonName(p)}
            </button>
          ))}
        </div>
      )}
      {sheet && (
        <Dialog
          open
          onClose={() => setSheet(false)}
          title={device.name}
          description={t('ir.no_answer')}
          footer={
            <LinkButton href={`/device/${device.id}`} icon="right">
              {t('tile.all_details')}
            </LinkButton>
          }
        >
          <IrGrid device={device} />
        </Dialog>
      )}
    </div>
  );
}

/** A shopping or to-do list: how many items are to do, and how many are due; a tap opens it. */
function ListTile({ device, part }: { device: Device; part: Part }) {
  const [, go] = useLocation();
  const name = nameOf(useLook(), device);
  const main = useMain(device, () => go(`/lists/${encodeURIComponent(device.id)}`));
  const open = reading(device.id, part.id, 'list', 'open').value?.data;
  const due = reading(device.id, part.id, 'list', 'due').value?.data;
  const n = typeof due === 'number' ? due : 0;
  const state = typeof open !== 'number' ? t('value.none') : open ? t('list.to_do', { count: open }) : t('list.nothing');
  return (
    <div class={cx('tile', 'tile-sensor', n > 0 && 'is-warn')}>
      <button type="button" class="tile-main" {...main} aria-label={`${name}: ${state}`}>
        <span class="tile-icon">
          <Icon name="checklist" size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-value num">{state}</span>
        {n > 0 && <span class="tile-quality">{t('list.due', { count: n })}</span>}
      </button>
    </div>
  );
}
