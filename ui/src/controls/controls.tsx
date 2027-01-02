// One control per capability, the same on every page: a lamp is switched,
// dimmed and coloured with these whatever module it comes from. Each control
// shows the live value, sends through the one command path and shows a
// pending value until the device answers.
import { useEffect, useState } from 'preact/hooks';
import type { Color, Device, Part } from '../api/types';
import { Icon } from '../kit/icons';
import { ChipList } from '../kit/chips';
import { Button, Slider, Switch, cx } from '../kit/kit';
import { command, outcomeText, partOutcome, shown } from '../state/commands';
import { capOf, has } from '../home/model';
import { isoDuration, percent, quantity } from '../text/format';
import { capName, optionName } from '../text/names';
import { t } from '../text/t';
import { colorCss, colorHs, kelvinCss, limitsOf, optionsOf, valueDef } from './values';
import { AdaptiveRow } from './adaptive';

interface P {
  device: Device;
  part: Part;
}

/** The outcome mark of a part: sending, confirmed for a moment, or a calm warning. */
export function OutcomeMark({ device, part }: P) {
  const o = partOutcome(device.id, part.id);
  if (!o) return null;
  if (o.state === 'sending') return <span class="mark mark-sending" role="status" aria-label={t('outcome.sending')} title={t('outcome.sending')} />;
  if (o.state === 'confirmed') return <span class="mark mark-ok" role="status" aria-label={t('outcome.confirmed')} title={t('outcome.confirmed')}><Icon name="check" size={14} /></span>;
  if (o.state === 'sent') return <span class="mark mark-sent" role="status" title={t('outcome.sent')}>{t('outcome.sent_short')}</span>;
  const demo = o.state === 'demo';
  return (
    <span class={cx('mark mark-warn', demo && 'mark-demo')} role="status" title={o.evidence ?? outcomeText(o.state)}>
      <Icon name={demo ? 'eye' : 'warn'} size={14} />
      {outcomeText(o.state)}
    </span>
  );
}

export function isOn({ device, part }: P): { on: boolean | undefined; pending: boolean } {
  const s = shown(device.id, part.id, 'onoff', 'on');
  return { on: typeof s.data === 'boolean' ? s.data : undefined, pending: s.pending };
}

export function toggle({ device, part }: P, to?: boolean) {
  const cur = isOn({ device, part }).on;
  const next = to ?? !cur;
  void command(device, part.id, 'onoff', next ? 'turn_on' : 'turn_off', undefined, [{ part: part.id, capability: 'onoff', value: 'on', data: next }]);
}

export function OnOffSwitch({ device, part, label }: P & { label?: string }) {
  const { on, pending } = isOn({ device, part });
  return <Switch checked={!!on} pending={pending} onChange={(v) => toggle({ device, part }, v)} label={label ?? capName('onoff')} disabled={device.availability === 'offline' || !!device.firmware_required} />;
}

export function levelOf({ device, part }: P): number | undefined {
  const s = shown(device.id, part.id, 'level', 'level');
  return typeof s.data === 'number' ? s.data : undefined;
}

export function setLevel({ device, part }: P, v: number) {
  const opt = [{ part: part.id, capability: 'level', value: 'level', data: v }];
  if (has(part, 'onoff')) opt.push({ part: part.id, capability: 'onoff', value: 'on', data: true as never });
  void command(device, part.id, 'level', 'set_level', { level: v }, opt);
}

export function LevelSlider({ device, part, hideLabel, class: cls }: P & { hideLabel?: boolean; class?: string }) {
  const v = levelOf({ device, part });
  const lim = limitsOf(part, 'level', 'level');
  return (
    <Slider
      label={t('control.brightness')}
      hideLabel={hideLabel}
      class={cls}
      value={v ?? 0}
      min={lim.min ?? 0}
      max={lim.max ?? 100}
      step={lim.step ?? 1}
      format={(x) => percent(x)}
      onCommit={(x) => setLevel({ device, part }, x)}
      disabled={device.availability === 'offline' || !!device.firmware_required}
    />
  );
}

export function KelvinSlider({ device, part }: P) {
  const s = shown(device.id, part.id, 'color_temperature', 'kelvin');
  const lim = limitsOf(part, 'color_temperature', 'kelvin');
  const min = lim.min ?? 2200;
  const max = lim.max ?? 6500;
  const v = typeof s.data === 'number' ? s.data : Math.round((min + max) / 2);
  return (
    <Slider
      label={t('control.white')}
      value={v}
      min={min}
      max={max}
      step={lim.step ?? 50}
      track="track-kelvin"
      format={(x) => `${quantity(x, 'kelvin', 0)} · ${x < 3300 ? t('control.warm') : x > 5000 ? t('control.cool') : t('control.neutral')}`}
      onCommit={(x) =>
        void command(device, part.id, 'color_temperature', 'set_color_temperature', { kelvin: x }, [
          { part: part.id, capability: 'color_temperature', value: 'kelvin', data: x },
        ])
      }
      disabled={device.availability === 'offline' || !!device.firmware_required}
    />
  );
}

const SWATCHES: [number, number][] = [
  [0, 100],
  [25, 100],
  [45, 100],
  [120, 90],
  [180, 90],
  [215, 100],
  [265, 90],
  [310, 90],
];

export function ColorPicker({ device, part }: P) {
  const s = shown(device.id, part.id, 'color', 'color');
  const [h, sat] = colorHs(s.data as Color);
  const [hue, setHue] = useState<number | null>(null);
  const send = (nh: number, ns: number) => {
    const c = { hs: [nh, ns] } as Color;
    void command(device, part.id, 'color', 'set_color', { color: c }, [{ part: part.id, capability: 'color', value: 'color', data: c }]);
  };
  const curH = hue ?? h;
  return (
    <div class="stack-sm">
      <div class="swatches" role="group" aria-label={t('control.colour')}>
        {SWATCHES.map(([sh, ss]) => (
          <button
            type="button"
            key={sh}
            class={cx('swatch', Math.abs(sh - h) < 8 && Math.abs(ss - sat) < 15 && 'is-on')}
            style={{ background: colorCss({ hs: [sh, ss] } as Color) }}
            aria-label={t('control.colour_hue', { hue: sh })}
            onClick={() => send(sh, ss)}
          />
        ))}
      </div>
      <div onInput={(e) => setHue(Number((e.target as HTMLInputElement).value))}>
        <Slider label={t('control.hue')} value={h} min={0} max={359} track="track-hue" format={(x) => `${Math.round(x)}°`} onCommit={(x) => { setHue(null); send(x, sat); }} />
      </div>
      <div style={{ '--h': curH }}>
        <Slider label={t('control.saturation')} value={sat} min={0} max={100} track="track-sat" format={(x) => percent(x)} onCommit={(x) => send(h, x)} />
      </div>
    </div>
  );
}

export function EffectChooser({ device, part }: P) {
  const s = shown(device.id, part.id, 'light_effect', 'effect');
  const options = optionsOf(part, 'light_effect', 'effect');
  const cur = typeof s.data === 'string' ? s.data : '';
  const set = (effect: string) =>
    void command(device, part.id, 'light_effect', 'set_effect', { effect }, [{ part: part.id, capability: 'light_effect', value: 'effect', data: effect }]);
  return (
    <div class="stack-sm">
      <ChipList
        items={options}
        keyOf={(o) => o}
        textOf={optionName}
        isOn={(o) => o === cur}
        label={capName('light_effect')}
        render={(o) => (
          <button type="button" class="chip" aria-pressed={o === cur} onClick={() => set(o)}>
            {optionName(o)}
          </button>
        )}
      />
      {!options.length && <span class="muted small">{t('control.no_options')}</span>}
      {cur && (
        <div>
          <Button size="sm" icon="stop" onClick={() => void command(device, part.id, 'light_effect', 'stop_effect')}>
            {t('control.stop_effect')}
          </Button>
        </div>
      )}
      {capOf(part, 'light_effect')?.values?.includes('speed') && <SpeedSlider device={device} part={part} effect={cur} />}
    </div>
  );
}

function SpeedSlider({ device, part, effect }: P & { effect: string }) {
  const s = shown(device.id, part.id, 'light_effect', 'speed');
  return (
    <Slider
      label={t('control.effect_speed')}
      value={typeof s.data === 'number' ? s.data : 50}
      format={(x) => percent(x)}
      disabled={!effect}
      onCommit={(x) => void command(device, part.id, 'light_effect', 'set_effect', { effect, speed: x }, [{ part: part.id, capability: 'light_effect', value: 'speed', data: x }])}
    />
  );
}

export function SceneChooser({ device, part }: P) {
  const s = shown(device.id, part.id, 'stored_scenes', 'current');
  const options = optionsOf(part, 'stored_scenes', 'current');
  const cur = typeof s.data === 'string' ? s.data : '';
  if (!options.length) return <span class="muted small">{t('control.no_options')}</span>;
  return (
    <ChipList
      items={options}
      keyOf={(o) => o}
      textOf={optionName}
      isOn={(o) => o === cur}
      label={capName('stored_scenes')}
      render={(o) => (
        <button
          type="button"
          class="chip"
          aria-pressed={o === cur}
          onClick={() => void command(device, part.id, 'stored_scenes', 'recall', { scene: o }, [{ part: part.id, capability: 'stored_scenes', value: 'current', data: o }])}
        >
          {optionName(o)}
        </button>
      )}
    />
  );
}

/** How long a device shows itself when asked, in seconds. */
const IDENTIFY_S = 8;

/** "Identify": the device blinks or beeps for a few seconds, so that a person sees which one it is. */
export function IdentifyButton({ device, part }: P) {
  const [until, setUntil] = useState(0);
  useEffect(() => {
    if (!until) return;
    const timer = setTimeout(() => setUntil(0), Math.max(0, until - Date.now()));
    return () => clearTimeout(timer);
  }, [until]);
  const go = () => {
    setUntil(Date.now() + IDENTIFY_S * 1000);
    void command(device, part.id, 'identify', 'identify', { duration: isoDuration(IDENTIFY_S) });
  };
  return (
    <Button size="sm" icon="wand" onClick={go} disabled={!!until} title={t('control.identify_hint')}>
      {until ? t('control.identifying') : t('control.identify')}
    </Button>
  );
}

/** The part of a device that identifies, if any. */
export const identifyPart = (d: Device) => d.parts.find((p) => p.capabilities.some((c) => c.capability === 'identify'));

/** One of a few named options: a house mode, a fan preset. */
export function ChoiceChooser({ device, part, label }: P & { label?: string }) {
  const s = shown(device.id, part.id, 'choice', 'option');
  const options = optionsOf(part, 'choice', 'option');
  const cur = typeof s.data === 'string' ? s.data : '';
  if (!options.length) return <span class="muted small">{t('control.no_options')}</span>;
  return (
    <ChipList
      items={options}
      keyOf={(o) => o}
      textOf={optionName}
      isOn={(o) => o === cur}
      label={label ?? capName('choice')}
      role="radiogroup"
      render={(o) => (
        <button
          type="button"
          role="radio"
          aria-checked={o === cur}
          class={cx('chip', o === cur && 'is-on')}
          onClick={(e) => {
            e.stopPropagation();
            void command(device, part.id, 'choice', 'choose', { option: o }, [{ part: part.id, capability: 'choice', value: 'option', data: o }]);
          }}
        >
          {optionName(o)}
        </button>
      )}
    />
  );
}

/** Every control a light part has, as in the light sheet and on the device page. */
export function LightControls({ device, part }: P) {
  return (
    <div class="stack">
      {has(part, 'level') && <LevelSlider device={device} part={part} />}
      {has(part, 'color_temperature') && <KelvinSlider device={device} part={part} />}
      {has(part, 'color') && <ColorPicker device={device} part={part} />}
      <AdaptiveRow device={device} part={part} />
      {has(part, 'light_effect') && (
        <div class="stack-sm">
          <h3 class="control-title">{capName('light_effect')}</h3>
          <EffectChooser device={device} part={part} />
        </div>
      )}
      {has(part, 'choice') && <ChoiceChooser device={device} part={part} />}
      {has(part, 'stored_scenes') && (
        <div class="stack-sm">
          <h3 class="control-title">{capName('stored_scenes')}</h3>
          <SceneChooser device={device} part={part} />
        </div>
      )}
    </div>
  );
}

/** A swatch showing the light's colour now, for a tile. */
export function lightSwatch({ device, part }: P): string | undefined {
  if (has(part, 'color')) {
    const c = shown(device.id, part.id, 'color', 'color').data as Color | undefined;
    if (c) return colorCss(c);
  }
  if (has(part, 'color_temperature')) {
    const k = shown(device.id, part.id, 'color_temperature', 'kelvin').data;
    if (typeof k === 'number') return kelvinCss(k);
  }
  return undefined;
}

export { valueDef };
