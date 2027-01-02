// Controls of the catalogue beyond lights: blinds, thermostats, locks, fans,
// valves, sirens, alarm panels, media, vacuums, numbers, timers, texts,
// dates and times, buttons on the screen, counters and messages to publish
// on a topic; a wake-up alarm's in a chunk of its own (`wake.tsx`). Each
// sends through the one command path; commands to devices of a protected
// kind (locks, alarms, garage doors, gates) ask first, and so does
// disarming.
import type { ComponentType } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Device, Part } from '../api/types';
import { confirm } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { ChipList } from '../kit/chips';
import { Button, Slider, cx } from '../kit/kit';
import { command, shown } from '../state/commands';
import { devices } from '../state/live';
import { kinds } from '../state/system';
import { date, dateTime, duration, formatPrefs, isoDuration, isoSeconds, percent, quantity, relative, timeOfDay } from '../text/format';
import { commandName, optionName, partName } from '../text/names';
import { t } from '../text/t';
import { capOf, has, partKind } from '../home/model';
import { LightControls } from './controls';
import { limitsOf, optionsOf, valueDef } from './values';

interface P {
  device: Device;
  part: Part;
}

/** Whether commands to this part need a person's confirmation. */
export function isProtected({ device, part }: P): boolean {
  return !!kinds.value.get(partKind(device, part))?.protected;
}

/** Asks before a command to a protected device; answers whether to go on. */
export async function confirmProtected(p: P, verb: string, always = false): Promise<boolean> {
  if (!always && !isProtected(p)) return true;
  return confirm({ title: t('confirm.title', { what: verb, name: partName(p.device, p.part) }), text: t('confirm.text'), yes: verb });
}

const val = ({ device, part }: P, cap: string, value: string) => shown(device.id, part.id, cap, value).data;

/** Sends a command, after asking when the device is protected. */
export async function send(p: P, cap: string, cmd: string, verb: string, args?: Record<string, unknown>, optimistic?: { value: string; data: unknown }, always = false) {
  if (!(await confirmProtected(p, verb, always))) return;
  void command(p.device, p.part.id, cap, cmd, args, optimistic ? [{ part: p.part.id, capability: cap, value: optimistic.value, data: optimistic.data }] : []);
}

/** Asks before a command that stops what the part does (a restart, a program stopped), then sends it. */
async function sendAfterAsking(p: P, cap: string, cmd: string, verb: string, text: string) {
  if (!(await confirm({ title: t('confirm.title', { what: verb, name: partName(p.device, p.part) }), text, yes: verb }))) return;
  void command(p.device, p.part.id, cap, cmd);
}

/** Re-renders every second while `active`, for countdowns. */
export function useNow(active: boolean): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!active) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [active]);
  return now;
}

export function ActionRow({ actions }: { actions: { icon: IconName; label: string; run: () => void; on?: boolean }[] }) {
  return (
    <div class="action-row">
      {actions.map((a) => (
        <Button key={a.label} icon={a.icon} size="sm" variant={a.on ? 'primary' : 'secondary'} onClick={a.run}>
          {a.label}
        </Button>
      ))}
    </div>
  );
}

function Chips({ options, current, label, pick }: { options: string[]; current: unknown; label: string; pick: (o: string) => void }) {
  return (
    <ChipList
      items={options}
      keyOf={(o) => o}
      textOf={optionName}
      isOn={(o) => o === current}
      label={label}
      role="radiogroup"
      render={(o) => (
        <button type="button" role="radio" aria-checked={o === current} class={cx('chip', o === current && 'is-on')} onClick={() => pick(o)}>
          {optionName(o)}
        </button>
      )}
    />
  );
}

// ---- blinds, curtains, shutters, garage doors, gates ----

export function coverText(p: P): string {
  const pos = val(p, 'window_covering', 'position');
  const moving = val(p, 'window_covering', 'moving');
  if (moving === 'opening' || moving === 'closing') return optionName(moving as string);
  if (typeof pos === 'number') return pos <= 0 ? t('state.cover.closed') : pos >= 100 ? t('state.cover.open') : t('state.cover.open_by', { percent: percent(pos) });
  return t('value.none');
}

export function coverActions(p: P) {
  return [
    { icon: 'up' as IconName, label: t('command.window_covering.open'), run: () => send(p, 'window_covering', 'open', t('command.window_covering.open')) },
    { icon: 'stop' as IconName, label: t('command.window_covering.stop'), run: () => send(p, 'window_covering', 'stop', t('command.window_covering.stop')) },
    { icon: 'down' as IconName, label: t('command.window_covering.close'), run: () => send(p, 'window_covering', 'close', t('command.window_covering.close')) },
  ];
}

export function CoverControls(p: P) {
  const pos = val(p, 'window_covering', 'position');
  const tilt = val(p, 'window_covering', 'tilt');
  const c = p.part.capabilities.find((x) => x.capability === 'window_covering');
  const hasPos = typeof pos === 'number' || c?.features?.includes('position') || c?.values?.includes('position');
  const hasTilt = typeof tilt === 'number' || c?.features?.includes('tilt') || c?.values?.includes('tilt');
  return (
    <div class="stack">
      <p class="control-state">{coverText(p)}</p>
      <ActionRow actions={coverActions(p)} />
      {hasPos && (
        <Slider
          label={t('control.position')}
          value={typeof pos === 'number' ? pos : 0}
          format={(x) => t('state.cover.open_by', { percent: percent(x) })}
          onCommit={(x) => send(p, 'window_covering', 'set_position', t('command.window_covering.set_position'), { position: x }, { value: 'position', data: x })}
        />
      )}
      {hasTilt && (
        <Slider
          label={t('control.tilt')}
          value={typeof tilt === 'number' ? tilt : 0}
          format={(x) => percent(x)}
          onCommit={(x) => send(p, 'window_covering', 'set_tilt', t('command.window_covering.set_tilt'), { tilt: x }, { value: 'tilt', data: x })}
        />
      )}
    </div>
  );
}

// ---- thermostats ----

/** The setpoint with − and +: steps are collected for a moment and sent once. */
export function Setpoint({ device, part, big }: P & { big?: boolean }) {
  const cur = val({ device, part }, 'thermostat', 'setpoint');
  const lim = limitsOf(part, 'thermostat', 'setpoint');
  const def = valueDef('thermostat', 'setpoint');
  const step = lim.step ?? def?.step ?? 0.5;
  const min = lim.min ?? def?.min ?? 4;
  const max = lim.max ?? def?.max ?? 35;
  const [draft, setDraft] = useState<number | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const shownValue = draft ?? (typeof cur === 'number' ? cur : null);
  const nudge = (dir: number) => {
    const base = draft ?? (typeof cur === 'number' ? cur : 20);
    const next = Math.min(max, Math.max(min, Math.round((base + dir * step) / step) * step));
    setDraft(next);
    clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      setDraft(null);
      void command(device, part.id, 'thermostat', 'set_setpoint', { setpoint: next }, [{ part: part.id, capability: 'thermostat', value: 'setpoint', data: next }]);
    }, 700);
  };
  useEffect(() => () => clearTimeout(timer.current), []);
  return (
    <div class={cx('setpoint', big && 'setpoint-big')} onClick={(e) => e.stopPropagation()}>
      <button type="button" class="icon-btn setpoint-btn" aria-label={t('control.colder')} onClick={() => nudge(-1)} disabled={shownValue !== null && shownValue <= min}>
        <Icon name="minus" />
      </button>
      <span class="setpoint-value num" aria-live="polite">
        {shownValue === null ? '–' : quantity(shownValue, 'celsius', 1)}
      </span>
      <button type="button" class="icon-btn setpoint-btn" aria-label={t('control.warmer')} onClick={() => nudge(1)} disabled={shownValue !== null && shownValue >= max}>
        <Icon name="plus" />
      </button>
    </div>
  );
}

export function thermostatText(p: P): string {
  const parts: string[] = [];
  const measured = val(p, 'temperature_measurement', 'temperature');
  if (typeof measured === 'number') parts.push(t('control.now_measured', { value: quantity(measured, 'celsius', 1) }));
  const action = val(p, 'thermostat', 'action');
  const mode = val(p, 'thermostat', 'mode');
  if (typeof action === 'string' && action !== 'idle') parts.push(optionName(action));
  else if (mode === 'off') parts.push(optionName('off'));
  return parts.join(' · ');
}

export function ThermostatControls(p: P) {
  const mode = val(p, 'thermostat', 'mode');
  const options = optionsOf(p.part, 'thermostat', 'mode');
  return (
    <div class="stack">
      <Setpoint {...p} big />
      <p class="control-state center">{thermostatText(p)}</p>
      {options.length > 0 && (
        <Chips options={options} current={mode} label={t('value.thermostat.mode')} pick={(o) => send(p, 'thermostat', 'set_mode', optionName(o), { mode: o }, { value: 'mode', data: o })} />
      )}
    </div>
  );
}

// ---- locks ----

export function lockToggle(p: P) {
  const st = val(p, 'lock', 'state');
  const locked = st === 'locked';
  const verb = locked ? t('command.lock.unlock') : t('command.lock.lock');
  return () => send(p, 'lock', locked ? 'unlock' : 'lock', verb, undefined, { value: 'state', data: locked ? 'unlocked' : 'locked' });
}

export function LockControls(p: P) {
  const st = val(p, 'lock', 'state');
  return (
    <div class="stack">
      <p class={cx('control-state', st === 'jammed' && 'is-warn')}>{typeof st === 'string' ? optionName(st) : t('value.none')}</p>
      <ActionRow
        actions={[
          { icon: 'lock', label: t('command.lock.lock'), on: st === 'locked', run: () => send(p, 'lock', 'lock', t('command.lock.lock'), undefined, { value: 'state', data: 'locked' }) },
          { icon: 'unlock', label: t('command.lock.unlock'), on: st === 'unlocked', run: () => send(p, 'lock', 'unlock', t('command.lock.unlock'), undefined, { value: 'state', data: 'unlocked' }) },
        ]}
      />
    </div>
  );
}

// ---- fans, valves, sirens ----

export function FanControls(p: P) {
  const speed = val(p, 'fan', 'speed');
  const mode = val(p, 'fan', 'mode');
  const options = optionsOf(p.part, 'fan', 'mode');
  return (
    <div class="stack">
      <Slider
        label={t('value.fan.speed')}
        value={typeof speed === 'number' ? speed : 0}
        format={(x) => percent(x)}
        onCommit={(x) => send(p, 'fan', 'set_speed', t('command.fan.set_speed'), { speed: x }, { value: 'speed', data: x })}
      />
      {options.length > 0 && <Chips options={options} current={mode} label={t('value.fan.mode')} pick={(o) => send(p, 'fan', 'set_mode', optionName(o), { mode: o }, { value: 'mode', data: o })} />}
    </div>
  );
}

export function valveToggle(p: P) {
  const open = val(p, 'valve', 'state') === 'open';
  return () => send(p, 'valve', open ? 'close' : 'open', open ? t('command.valve.close') : t('command.valve.open'), undefined, { value: 'state', data: open ? 'closed' : 'open' });
}

export function ValveControls(p: P) {
  const st = val(p, 'valve', 'state');
  const level = val(p, 'valve', 'level');
  return (
    <div class="stack">
      <p class="control-state">{typeof st === 'string' ? optionName(st) : t('value.none')}</p>
      <ActionRow
        actions={[
          { icon: 'up', label: t('command.valve.open'), on: st === 'open', run: () => send(p, 'valve', 'open', t('command.valve.open'), undefined, { value: 'state', data: 'open' }) },
          { icon: 'down', label: t('command.valve.close'), on: st === 'closed', run: () => send(p, 'valve', 'close', t('command.valve.close'), undefined, { value: 'state', data: 'closed' }) },
        ]}
      />
      {(typeof level === 'number' || p.part.capabilities.find((c) => c.capability === 'valve')?.values?.includes('level')) && (
        <Slider label={t('value.valve.level')} value={typeof level === 'number' ? level : 0} format={(x) => percent(x)} onCommit={(x) => send(p, 'valve', 'set_level', t('command.valve.set_level'), { level: x }, { value: 'level', data: x })} />
      )}
    </div>
  );
}

const SIREN_FOR = [10, 30, 60, 300];

export function SirenControls(p: P) {
  const active = val(p, 'siren', 'active') === true;
  const tones = optionsOf(p.part, 'siren', 'tone');
  return (
    <div class="stack-sm">
      <p class={cx('control-state', active && 'is-alarm')}>{active ? t('state.siren.active.true') : t('state.siren.active.false')}</p>
      {tones.length > 0 && (
        <Chips options={tones} current={active ? val(p, 'siren', 'tone') : undefined} label={t('value.siren.tone')} pick={(o) => send(p, 'siren', 'start', optionName(o), { tone: o }, { value: 'active', data: true })} />
      )}
      <div class="action-row">
        {SIREN_FOR.map((s) => (
          <Button key={s} size="sm" icon="siren" onClick={() => send(p, 'siren', 'start', t('command.siren.start'), { duration: isoDuration(s) }, { value: 'active', data: true })}>
            {t('control.sound_for', { time: duration(s) })}
          </Button>
        ))}
        <Button size="sm" variant={active ? 'primary' : 'secondary'} icon="stop" onClick={() => void command(p.device, p.part.id, 'siren', 'stop', undefined, [{ part: p.part.id, capability: 'siren', value: 'active', data: false }])}>
          {t('command.siren.stop')}
        </Button>
      </div>
    </div>
  );
}

// ---- alarm panels ----

export function AlarmControls(p: P) {
  const st = val(p, 'alarm_panel', 'state');
  const modes = (valueDef('alarm_panel', 'state')?.options ?? []).filter((o) => o.startsWith('armed_'));
  return (
    <div class="stack-sm">
      <p class={cx('control-state', st === 'triggered' && 'is-alarm')}>{typeof st === 'string' ? optionName(st) : t('value.none')}</p>
      <div class="action-row">
        {modes.map((m) => (
          <Button key={m} size="sm" icon="shield" variant={st === m ? 'primary' : 'secondary'} onClick={() => send(p, 'alarm_panel', 'arm', t('control.arm', { mode: optionName(m) }), { mode: m }, { value: 'state', data: m })}>
            {optionName(m)}
          </Button>
        ))}
        <Button size="sm" icon="unlock" variant={st === 'disarmed' ? 'primary' : 'secondary'} onClick={() => send(p, 'alarm_panel', 'disarm', t('command.alarm_panel.disarm'), undefined, { value: 'state', data: 'disarmed' }, true)}>
          {t('command.alarm_panel.disarm')}
        </Button>
      </div>
    </div>
  );
}

// ---- media ----

export function mediaActions(p: P) {
  const playing = val(p, 'media_playback', 'state') === 'playing';
  return [
    { icon: 'prev' as IconName, label: t('command.media_playback.previous'), run: () => void command(p.device, p.part.id, 'media_playback', 'previous') },
    playing
      ? { icon: 'pause' as IconName, label: t('command.media_playback.pause'), run: () => void command(p.device, p.part.id, 'media_playback', 'pause', undefined, [{ part: p.part.id, capability: 'media_playback', value: 'state', data: 'paused' }]) }
      : { icon: 'play' as IconName, label: t('command.media_playback.play'), run: () => void command(p.device, p.part.id, 'media_playback', 'play', undefined, [{ part: p.part.id, capability: 'media_playback', value: 'state', data: 'playing' }]) },
    { icon: 'next' as IconName, label: t('command.media_playback.next'), run: () => void command(p.device, p.part.id, 'media_playback', 'next') },
  ];
}

/** What a player does and what plays; not the address of a sound it plays by its address. */
export function mediaText(p: P): string {
  const [st, ...plays] = ['state', 'title', 'artist'].map((x) => {
    const v = val(p, 'media_playback', x);
    return typeof v === 'string' && !v.includes('://') ? v : '';
  });
  return [st && optionName(st), ...plays].filter(Boolean).join(' · ') || t('value.none');
}

/** Plays an address on a player that can (feature play_url): a stream or a file on the home network or the internet. */
function PlayAddress(p: P) {
  const [text, setText] = useState('');
  const url = text.trim();
  const ok = /^https?:\/\/\S+$/i.test(url) && url.length <= 1024;
  return (
    <form
      class="inline-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (!ok) return;
        void command(p.device, p.part.id, 'media_playback', 'play_url', { url }, [{ part: p.part.id, capability: 'media_playback', value: 'state', data: 'playing' }]);
        setText('');
      }}
    >
      <input class="input" type="url" inputMode="url" value={text} onInput={(e) => setText((e.target as HTMLInputElement).value)} aria-label={t('control.play_address')} placeholder={t('control.play_address_hint')} />
      <Button type="submit" size="sm" icon="play" disabled={!ok}>
        {t('command.media_playback.play')}
      </Button>
    </form>
  );
}

export function VolumeControls(p: P) {
  const vol = val(p, 'volume', 'volume');
  const muted = val(p, 'volume', 'muted') === true;
  return (
    <div class="volume-row">
      <button
        type="button"
        class="icon-btn"
        aria-pressed={muted}
        aria-label={muted ? t('control.unmute') : t('control.mute')}
        title={muted ? t('control.unmute') : t('control.mute')}
        onClick={() => void command(p.device, p.part.id, 'volume', 'mute', { muted: !muted }, [{ part: p.part.id, capability: 'volume', value: 'muted', data: !muted }])}
      >
        <Icon name={muted ? 'mute' : 'volume'} />
      </button>
      <Slider
        class="grow"
        label={t('value.volume.volume')}
        hideLabel
        value={typeof vol === 'number' ? vol : 0}
        format={(x) => percent(x)}
        onCommit={(x) => void command(p.device, p.part.id, 'volume', 'set_volume', { volume: x }, [{ part: p.part.id, capability: 'volume', value: 'volume', data: x }])}
      />
    </div>
  );
}

export function MediaControls(p: P) {
  const album = val(p, 'media_playback', 'album');
  const canPlayUrl = !!p.part.capabilities.find((c) => c.capability === 'media_playback')?.features?.includes('play_url');
  return (
    <div class="stack-sm">
      <p class="control-state">{mediaText(p)}</p>
      {typeof album === 'string' && album && <p class="muted">{t('control.from_album', { album })}</p>}
      <div class="media-buttons">
        {mediaActions(p).map((a) => (
          <button type="button" class="icon-btn media-btn" key={a.label} aria-label={a.label} title={a.label} onClick={a.run}>
            <Icon name={a.icon} size={22} />
          </button>
        ))}
      </div>
      {canPlayUrl && <PlayAddress {...p} />}
      {canPlayUrl && <RadioControls {...p} />}
      {canPlayUrl && hasLibrary() && <LibraryControls {...p} />}
    </div>
  );
}

interface Lazy {
  c?: ComponentType<P>;
  p?: Promise<void>;
}

/** Controls in a chunk of their own, loaded when first shown (`on`): the component, or what to say meanwhile. */
function useLazy(slot: Lazy, load: () => Promise<ComponentType<P>>, on = true): ComponentType<P> {
  const [, setTick] = useState(0);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!on || slot.c) return;
    slot.p ??= load().then((c) => {
      slot.c = c;
    });
    slot.p.then(
      () => setTick((x) => x + 1),
      () => {
        slot.p = undefined;
        setFailed(true);
      },
    );
  }, [on]);
  return slot.c ?? (() => <p class="muted">{failed ? t('app.load_failed') : t('common.loading')}</p>);
}

const radio: Lazy = {};
const wakeSlot: Lazy = {};

/** A wake-up alarm's, loaded when first shown (controls/wake.tsx). */
function WakeControls(p: P) {
  const Box = useLazy(wakeSlot, () => import('./wake').then((m) => m.WakeControls));
  return <Box {...p} />;
}

/** The home's radio stations to play on this player (controls/radio.tsx). */
function RadioControls(p: P) {
  const [open, setOpen] = useState(false);
  const Picker = useLazy(radio, () => import('./radio').then((m) => m.RadioPicker), open);
  return (
    <div class="stack-sm">
      <div>
        <Button size="sm" icon="speaker" aria-expanded={open} onClick={() => setOpen(!open)}>
          {t('radio.open')}
        </Button>
      </div>
      {open && <Picker {...p} />}
    </div>
  );
}

const library: Lazy = {};

/** Whether the home has a media library the person may see. */
const hasLibrary = () => (devices.value ?? []).some((d) => d.parts.some((x) => x.capabilities.some((c) => c.capability === 'media_library')));

/** The home's media libraries to play from on this player (controls/library.tsx). */
function LibraryControls(p: P) {
  const [open, setOpen] = useState(false);
  const Picker = useLazy(library, () => import('./library').then((m) => m.LibraryPicker), open);
  return (
    <div class="stack-sm">
      <div>
        <Button size="sm" icon="book" aria-expanded={open} onClick={() => setOpen(!open)}>
          {t('library.open')}
        </Button>
      </div>
      {open && <Picker {...p} />}
    </div>
  );
}

const speak: Lazy = {};

/** A box to try a sentence on a player, for a voice (controls/speak.tsx). */
function SpeechControls(p: P) {
  const Box = useLazy(speak, () => import('./speak').then((m) => m.SpeakBox));
  return <Box {...p} />;
}

// ---- vacuums ----

export function vacuumActions(p: P) {
  const st = val(p, 'vacuum', 'state');
  return [
    { icon: 'play' as IconName, label: t('command.vacuum.start'), on: st === 'cleaning', run: () => void command(p.device, p.part.id, 'vacuum', 'start', undefined, [{ part: p.part.id, capability: 'vacuum', value: 'state', data: 'cleaning' }]) },
    { icon: 'pause' as IconName, label: t('command.vacuum.pause'), on: st === 'paused', run: () => void command(p.device, p.part.id, 'vacuum', 'pause', undefined, [{ part: p.part.id, capability: 'vacuum', value: 'state', data: 'paused' }]) },
    { icon: 'home' as IconName, label: t('command.vacuum.return_to_dock'), on: st === 'returning' || st === 'docked', run: () => void command(p.device, p.part.id, 'vacuum', 'return_to_dock', undefined, [{ part: p.part.id, capability: 'vacuum', value: 'state', data: 'returning' }]) },
  ];
}

export function VacuumControls(p: P) {
  const st = val(p, 'vacuum', 'state');
  return (
    <div class="stack-sm">
      <p class={cx('control-state', st === 'error' && 'is-warn')}>{typeof st === 'string' ? optionName(st) : t('value.none')}</p>
      <ActionRow actions={vacuumActions(p)} />
    </div>
  );
}

// ---- numbers and timers ----

export function numberStep(part: Part): number {
  return limitsOf(part, 'number', 'value').step ?? 1;
}

export function NumberControls(p: P) {
  const v = val(p, 'number', 'value');
  const lim = limitsOf(p.part, 'number', 'value');
  const step = numberStep(p.part);
  const [text, setText] = useState('');
  const n = Number(text.replace(',', '.'));
  const ok = text !== '' && !Number.isNaN(n) && (lim.min === undefined || n >= lim.min) && (lim.max === undefined || n <= lim.max);
  const nudge = (cmd: 'increment' | 'decrement') =>
    void command(p.device, p.part.id, 'number', cmd, { by: step }, typeof v === 'number' ? [{ part: p.part.id, capability: 'number', value: 'value', data: v + (cmd === 'increment' ? step : -step) }] : []);
  return (
    <div class="stack-sm">
      <div class="setpoint setpoint-big">
        <button type="button" class="icon-btn setpoint-btn" aria-label={t('command.number.decrement')} onClick={() => nudge('decrement')} disabled={typeof v === 'number' && lim.min !== undefined && v <= lim.min}>
          <Icon name="minus" />
        </button>
        <span class="setpoint-value num">{typeof v === 'number' ? quantity(v, 'count', 3) : '–'}</span>
        <button type="button" class="icon-btn setpoint-btn" aria-label={t('command.number.increment')} onClick={() => nudge('increment')} disabled={typeof v === 'number' && lim.max !== undefined && v >= lim.max}>
          <Icon name="plus" />
        </button>
      </div>
      <form
        class="inline-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (!ok) return;
          void command(p.device, p.part.id, 'number', 'set_value', { value: n }, [{ part: p.part.id, capability: 'number', value: 'value', data: n }]);
          setText('');
        }}
      >
        <input class="input" inputMode="decimal" value={text} onInput={(e) => setText((e.target as HTMLInputElement).value)} aria-label={t('command.number.set_value')} placeholder={t('command.number.set_value')} />
        <Button type="submit" size="sm" disabled={!ok}>
          {t('common.set')}
        </Button>
      </form>
    </div>
  );
}

/** What a timer shows: the time left, counting down while it runs. */
export function timerLeft(p: P, now: number): { state: string; left: number | null } {
  const st = (val(p, 'timer', 'state') as string) ?? 'idle';
  if (st === 'running') {
    const end = val(p, 'timer', 'ends_at');
    const at = typeof end === 'number' ? end : typeof end === 'string' ? Date.parse(end) : NaN;
    return { state: st, left: Number.isNaN(at) ? null : Math.max(0, Math.round((at - now) / 1000)) };
  }
  if (st === 'paused') {
    const rem = val(p, 'timer', 'remaining');
    const s = typeof rem === 'string' ? isoSeconds(rem) : typeof rem === 'number' ? rem : NaN;
    return { state: st, left: Number.isNaN(s) ? null : s };
  }
  return { state: st, left: null };
}

/** A countdown as 4:05 or 1:02:03. */
export function clock(seconds: number): string {
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = seconds % 60;
  const two = (x: number) => String(x).padStart(2, '0');
  return h ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`;
}

export function timerText(p: P, now: number): string {
  const { state, left } = timerLeft(p, now);
  if (left !== null && state !== 'idle') return `${clock(left)}${state === 'paused' ? ` · ${optionName('paused')}` : ''}`;
  return optionName(state);
}

const TIMER_FOR = [60, 300, 600, 900, 1800, 3600];

export function timerActions(p: P) {
  const st = val(p, 'timer', 'state');
  const out: { icon: IconName; label: string; run: () => void }[] = [];
  if (st === 'running') out.push({ icon: 'pause', label: t('command.timer.pause'), run: () => void command(p.device, p.part.id, 'timer', 'pause') });
  else out.push({ icon: 'play', label: st === 'paused' ? t('control.resume') : t('command.timer.start'), run: () => void command(p.device, p.part.id, 'timer', 'start') });
  if (st === 'running' || st === 'paused') out.push({ icon: 'x', label: t('command.timer.cancel'), run: () => void command(p.device, p.part.id, 'timer', 'cancel') });
  return out;
}

export function TimerControls(p: P) {
  const st = val(p, 'timer', 'state');
  const now = useNow(st === 'running');
  return (
    <div class="stack-sm">
      <p class="timer-big num" aria-live="off">
        {timerText(p, now)}
      </p>
      <ActionRow actions={timerActions(p)} />
      <div class="chips" role="group" aria-label={t('control.start_for')}>
        {TIMER_FOR.map((s) => (
          <button type="button" class="chip" key={s} onClick={() => void command(p.device, p.part.id, 'timer', 'start', { duration: isoDuration(s) })}>
            {duration(s)}
          </button>
        ))}
      </div>
    </div>
  );
}

// ---- texts, dates and times, buttons on the screen, counters ----

/** A form with one field and a Set button. */
function SetForm({ label, type = 'text', value, maxLength, onSet }: { label: string; type?: string; value: string; maxLength?: number; onSet: (v: string) => void }) {
  const [text, setText] = useState(value);
  useEffect(() => setText(value), [value]);
  return (
    <form
      class="inline-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (text || type === 'text') onSet(text);
      }}
    >
      <input class="input" type={type} value={text} maxLength={maxLength} onInput={(e) => setText((e.target as HTMLInputElement).value)} aria-label={label} placeholder={label} />
      <Button type="submit" size="sm" disabled={text === value}>
        {t('common.set')}
      </Button>
    </form>
  );
}

/** A message to publish on an MQTT topic (a part with the feature `publish`); the topic's own retain setting applies. */
export function PublishControls(p: P) {
  const [text, setText] = useState('');
  const label = t('control.publish_message');
  return (
    <form
      class="inline-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (!text) return;
        void command(p.device, p.part.id, 'message_topic', 'publish', { text });
        setText('');
      }}
    >
      <input class="input" value={text} maxLength={1000} onInput={(e) => setText((e.target as HTMLInputElement).value)} aria-label={label} placeholder={label} />
      <Button type="submit" size="sm" icon="broadcast" disabled={!text}>
        {commandName('message_topic', 'publish')}
      </Button>
    </form>
  );
}

export function TextControls(p: P) {
  const v = val(p, 'text', 'text');
  return (
    <SetForm
      label={t('command.text.set_text')}
      value={typeof v === 'string' ? v : ''}
      maxLength={limitsOf(p.part, 'text', 'text').max}
      onSet={(text) => void command(p.device, p.part.id, 'text', 'set_text', { text }, [{ part: p.part.id, capability: 'text', value: 'text', data: text }])}
    />
  );
}

/** Which value a date and time part has: date, time or at. */
export const dateValue = (part: Part) => (['time', 'date', 'at'] as const).find((v) => part.capabilities.find((c) => c.capability === 'date_time')?.values?.includes(v)) ?? 'at';

/** An instant's wall time in the home's time zone, as an input shows it: 2026-12-24T07:30. */
function wall(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const parts = new Intl.DateTimeFormat('en-GB', { timeZone: formatPrefs.value.timeZone || undefined, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' }).formatToParts(d);
  const g = (k: string) => parts.find((x) => x.type === k)?.value ?? '00';
  return `${g('year')}-${g('month')}-${g('day')}T${g('hour')}:${g('minute')}`;
}

/** A wall time in the home's time zone as an instant. */
function instant(local: string): string {
  const guess = Date.parse(`${local}Z`);
  const off = (t: number) => Date.parse(`${wall(new Date(t).toISOString())}Z`) - t;
  return new Date(guess - off(guess - off(guess))).toISOString();
}

/** What a date and time part holds, in words. */
export function dateText(p: P): string {
  const v = dateValue(p.part);
  const x = val(p, 'date_time', v);
  if (typeof x !== 'string') return t('value.none');
  return v === 'time' ? timeOfDay(x) : v === 'date' ? date(x) : dateTime(x);
}

export function DateTimeControls(p: P) {
  const v = dateValue(p.part);
  const x = val(p, 'date_time', v);
  const cur = typeof x !== 'string' ? '' : v === 'time' ? x.slice(0, 5) : v === 'date' ? wall(x).slice(0, 10) : wall(x);
  const send = (s: string) => {
    // A date is sent as its noon, which the core takes to the start of its day.
    const data = v === 'time' ? s : instant(v === 'date' ? `${s}T12:00` : s);
    void command(p.device, p.part.id, 'date_time', 'set', { [v]: data }, v === 'date' ? [] : [{ part: p.part.id, capability: 'date_time', value: v, data }]);
  };
  return (
    <div class="stack-sm">
      <p class="control-state">{dateText(p)}</p>
      <SetForm label={t(`value.date_time.${v}`)} type={v === 'time' ? 'time' : v === 'date' ? 'date' : 'datetime-local'} value={cur} onSet={send} />
    </div>
  );
}

export const press = (p: P) => void command(p.device, p.part.id, 'push_button', 'press');

export function pressText(p: P): string {
  const x = val(p, 'push_button', 'last_pressed');
  return typeof x === 'string' ? t('control.pressed', { when: relative(x) }) : t('tile.no_press');
}

/**
 * A program on a machine (an app on a hub): Start and Stop where it can be started and stopped
 * (`program`'s feature `control`), and Restart where the part has `restart`. Stopping and
 * restarting ask first: what the program does stops meanwhile.
 */
export function ProgramControls(p: P) {
  const control = !!p.part.capabilities.find((c) => c.capability === 'program')?.features?.includes('control');
  const state = val(p, 'program', 'state');
  const running = state === 'running' || state === 'starting';
  const restart = has(p.part, 'restart');
  if (!control && !restart) return null;
  return (
    <div class="action-row">
      {control && !running && (
        <Button icon="play" size="sm" onClick={() => void send(p, 'program', 'start', commandName('program', 'start'))}>
          {commandName('program', 'start')}
        </Button>
      )}
      {control && state !== 'stopped' && (
        <Button icon="stop" size="sm" onClick={() => void sendAfterAsking(p, 'program', 'stop', commandName('program', 'stop'), t('confirm.program_stop'))}>
          {commandName('program', 'stop')}
        </Button>
      )}
      {restart && <RestartButton {...p} />}
    </div>
  );
}

/** Fetch now for a value from the web: its address is read at once. */
export function FetchButton(p: P) {
  return (
    <div class="action-row">
      <Button icon="refresh" size="sm" onClick={() => void command(p.device, p.part.id, 'web_value', 'fetch')}>
        {commandName('web_value', 'fetch')}
      </Button>
    </div>
  );
}

const aiBox: Lazy = {};

/** An AI model's page: a question to try, its answer, and what was used today; loaded when first shown. */
export function AiControls(p: P) {
  const Box = useLazy(aiBox, () => import('./ai').then((m) => m.AiBox));
  return <Box {...p} />;
}

/** Shut down for a device with `shutdown`: it stays off until its power button or Wake on LAN starts it. Asks first. */
export function ShutdownButton(p: P) {
  const verb = commandName('shutdown', 'shut_down');
  return (
    <Button icon="power" size="sm" onClick={() => void sendAfterAsking(p, 'shutdown', 'shut_down', verb, t('confirm.shutdown'))}>
      {verb}
    </Button>
  );
}

/**
 * A network tool's buttons: Wake for a machine with Wake on LAN, Measure now for an internet speed test (while
 * none is under way), Block or Allow for a device the router may keep off the network, and Restart for a part of
 * a device (a switch's port, which it turns off and on again).
 */
export function NetworkControls(p: P) {
  const wake = has(p.part, 'wake_on_lan');
  const speed = has(p.part, 'speed_test');
  const access = has(p.part, 'network_access');
  const restart = has(p.part, 'restart') && !has(p.part, 'program') && p.part.id !== 'main';
  if (!wake && !speed && !access && !restart) return null;
  const allowed = val(p, 'network_access', 'allowed') !== false;
  const running = val(p, 'speed_test', 'running') === true;
  return (
    <div class="action-row">
      {wake && (
        <Button icon="power" size="sm" onClick={() => void command(p.device, p.part.id, 'wake_on_lan', 'wake')}>
          {commandName('wake_on_lan', 'wake')}
        </Button>
      )}
      {speed && (
        <Button icon="chart" size="sm" disabled={running} onClick={() => void command(p.device, p.part.id, 'speed_test', 'run')}>
          {running ? t('control.measuring') : commandName('speed_test', 'run')}
        </Button>
      )}
      {access && (
        <Button icon={allowed ? 'shield' : 'check'} size="sm" onClick={() => void command(p.device, p.part.id, 'network_access', allowed ? 'block' : 'allow')}>
          {commandName('network_access', allowed ? 'block' : 'allow')}
        </Button>
      )}
      {restart && <RestartButton {...p} />}
    </div>
  );
}

/** Restart for a part with `restart`: a device, a radio in it, a program on it. Asks first. */
export function RestartButton(p: P) {
  const verb = commandName('restart', 'restart');
  return (
    <Button icon="refresh" size="sm" onClick={() => void sendAfterAsking(p, 'restart', 'restart', verb, t('confirm.restart'))}>
      {verb}
    </Button>
  );
}

export function PushButtonControls(p: P) {
  return (
    <div class="stack-sm">
      <p class="control-state">{pressText(p)}</p>
      <div>
        <Button icon="button" variant="primary" onClick={() => press(p)}>
          {t('command.push_button.press')}
        </Button>
      </div>
    </div>
  );
}

export function counterActions(p: P) {
  const n = val(p, 'counter', 'count');
  const step = limitsOf(p.part, 'counter', 'count').step ?? 1;
  const go = (cmd: 'increment' | 'decrement') =>
    void command(p.device, p.part.id, 'counter', cmd, undefined, typeof n === 'number' ? [{ part: p.part.id, capability: 'counter', value: 'count', data: n + (cmd === 'increment' ? step : -step) }] : []);
  return [
    { icon: 'minus' as IconName, label: t('command.counter.decrement'), run: () => go('decrement') },
    { icon: 'plus' as IconName, label: t('command.counter.increment'), run: () => go('increment') },
    { icon: 'refresh' as IconName, label: t('command.counter.reset'), run: () => void command(p.device, p.part.id, 'counter', 'reset') },
  ];
}

export function CounterControls(p: P) {
  const n = val(p, 'counter', 'count');
  return (
    <div class="stack-sm">
      <p class="timer-big num">{typeof n === 'number' ? quantity(n, 'count', 0) : '–'}</p>
      <ActionRow actions={counterActions(p)} />
    </div>
  );
}

/** Every control a part has, in a fixed order, as on the device page and in a tile's sheet. */
// ---- a TV's remote ----

const pad: Lazy = {};

/** The app and the input in front, and the remote's keys, loaded when first shown. */
export function RemoteControls(p: P) {
  const Pad = useLazy(pad, () => import('./remote').then((m) => m.RemotePad));
  const app = val(p, 'tv_remote', 'app');
  const input = val(p, 'tv_remote', 'input');
  const now = [app, input].filter((x): x is string => typeof x === 'string' && x !== '');
  return (
    <div class="stack-sm">
      {now.length > 0 && <p class="control-state">{t('remote.now', { what: now.join(' · ') })}</p>}
      <Pad {...p} />
    </div>
  );
}

export function PartControls({ device, part, control }: P & { control: boolean }) {
  const p = { device, part };
  if (!control) return null;
  return (
    <div class="stack">
      {(has(part, 'level') || has(part, 'color') || has(part, 'color_temperature') || has(part, 'light_effect') || has(part, 'stored_scenes') || has(part, 'choice')) && <LightControls {...p} />}
      {has(part, 'thermostat') && <ThermostatControls {...p} />}
      {has(part, 'window_covering') && <CoverControls {...p} />}
      {has(part, 'lock') && <LockControls {...p} />}
      {has(part, 'fan') && <FanControls {...p} />}
      {has(part, 'valve') && <ValveControls {...p} />}
      {has(part, 'alarm_panel') && <AlarmControls {...p} />}
      {has(part, 'media_playback') && <MediaControls {...p} />}
      {has(part, 'volume') && <VolumeControls {...p} />}
      {has(part, 'vacuum') && <VacuumControls {...p} />}
      {has(part, 'siren') && <SirenControls {...p} />}
      {has(part, 'number') && <NumberControls {...p} />}
      {has(part, 'timer') && <TimerControls {...p} />}
      {has(part, 'alarm') && <WakeControls {...p} />}
      {has(part, 'text') && <TextControls {...p} />}
      {!!capOf(part, 'message_topic')?.features?.includes('publish') && <PublishControls {...p} />}
      {has(part, 'date_time') && <DateTimeControls {...p} />}
      {has(part, 'push_button') && <PushButtonControls {...p} />}
      {has(part, 'counter') && <CounterControls {...p} />}
      {has(part, 'tv_remote') && <RemoteControls {...p} />}
      {has(part, 'program') && <ProgramControls {...p} />}
      {has(part, 'web_value') && <FetchButton {...p} />}
      {has(part, 'language_model') && <AiControls {...p} />}
      {has(part, 'speech') && <SpeechControls {...p} />}
      <NetworkControls {...p} />
    </div>
  );
}

/** Capabilities whose values the controls above already show. */
export const SHOWN_BY_CONTROLS = new Set([
  'onoff',
  'level',
  'color',
  'color_temperature',
  'light_effect',
  'stored_scenes',
  'choice',
  'thermostat',
  'window_covering',
  'lock',
  'fan',
  'valve',
  'alarm_panel',
  'media_playback',
  'volume',
  'vacuum',
  'siren',
  'number',
  'timer',
  'alarm',
  'text',
  'date_time',
  'push_button',
  'counter',
  'tv_remote',
]);

