// What a device's tile says of it now, in words: a tile's own line
// (Tile.tsx), and the one line under its name where a device stands in a row
// (a card in a chat message, chat/DeviceCard.tsx), so that both say the same.
import { useEffect, useState } from 'preact/hooks';
import type { Device, Part } from '../api/types';
import { isOn, levelOf } from '../controls/controls';
import { clock, coverText, dateText, mediaText, pressText, thermostatText, timerLeft } from '../controls/more';
import { offlineText, qualityText, unconfirmed, unreachable, valueText } from '../controls/values';
import { shown } from '../state/commands';
import { percent, quantity } from '../text/format';
import { commandName, kindName, optionName } from '../text/names';
import { t } from '../text/t';
import { has, partKind, type TileKind, type TileSpec } from './model';
import { defaultShow, shownOf } from './shows';

interface P {
  device: Device;
  part: Part;
}

/** What a wake-up alarm's tile says and its buttons, loaded with the first one shown (controls/wake.tsx). */
const wake: { m?: typeof import('../controls/wake'); p?: Promise<void> } = {};
/** That part for a wake-up alarm, drawn again once it is there; nothing for any other. */
export function useWake(on: boolean) {
  const [, loaded] = useState(0);
  useEffect(() => {
    if (on && !wake.m) void (wake.p ??= import('../controls/wake').then((m) => void (wake.m = m))).then(() => loaded(1));
  }, [on]);
  return on ? wake.m : undefined;
}

/** The value a tile's state comes from, by its kind: what says whether the device confirmed it. */
const MAIN_VALUE: Partial<Record<TileKind, [string, string]>> = {
  switch: ['onoff', 'on'],
  choice: ['choice', 'option'],
  thermostat: ['thermostat', 'setpoint'],
  cover: ['window_covering', 'position'],
  lock: ['lock', 'state'],
  alarm: ['alarm_panel', 'state'],
  media: ['media_playback', 'state'],
  vacuum: ['vacuum', 'state'],
  valve: ['valve', 'state'],
  siren: ['siren', 'active'],
  number: ['number', 'value'],
  counter: ['counter', 'count'],
};

/** A note on a state the device has not confirmed yet (back after a power cut). */
export function noteText({ device, part }: P, kind: TileKind): string | null {
  const main = MAIN_VALUE[kind];
  if (!main || unreachable(device)) return null;
  const s = shown(device.id, part.id, ...main);
  return s.pending || s.data === undefined ? null : unconfirmed(s.reading);
}

/** The state of a device that is switched: "Off", "On", "On, 40 %"; undefined while it is not known. */
export function switchText(p: P): string | undefined {
  const { device, part } = p;
  const { on } = isOn(p);
  if (on === undefined) return undefined;
  const speed = !has(part, 'level') && has(part, 'fan') ? shown(device.id, part.id, 'fan', 'speed').data : undefined;
  const level = has(part, 'level') ? levelOf(p) : typeof speed === 'number' ? speed : undefined;
  return !on ? t('state.onoff.on.false') : level !== undefined ? t('tile.on_level', { level: percent(level) }) : t('state.onoff.on.true');
}

/** The state of a device whose tile shows it with a few actions. */
export function stateText(p: P, kind: TileKind): string {
  const { device, part } = p;
  const none = t('value.none');
  const v = (cap: string, value: string) => shown(device.id, part.id, cap, value).data;
  const option = (x: unknown) => (typeof x === 'string' ? optionName(x) : none);
  const count = (x: unknown, digits: number) => (typeof x === 'number' ? quantity(x, 'count', digits) : none);
  switch (kind) {
    case 'cover':
      return coverText(p);
    case 'lock':
      return option(v('lock', 'state'));
    case 'alarm':
      return option(v('alarm_panel', 'state'));
    case 'media':
      return mediaText(p);
    case 'vacuum':
      return option(v('vacuum', 'state'));
    case 'valve':
      return option(v('valve', 'state'));
    case 'siren':
      return v('siren', 'active') === true ? t('state.siren.active.true') : t('state.siren.active.false');
    case 'number':
      return count(v('number', 'value'), 3);
    case 'counter':
      return count(v('counter', 'count'), 0);
    case 'press':
      return pressText(p);
    case 'wake':
      return commandName('wake_on_lan', 'wake');
    case 'text':
      return String(v('text', 'text') || none);
    case 'date':
      return dateText(p);
    default:
      return none;
  }
}

/** One line for a device in a row: its state, or the readings its tile shows. */
export function tileText({ device, part, kind }: TileSpec, now: number, alarm: ReturnType<typeof useWake>): string {
  if (unreachable(device)) return offlineText(device);
  const p = { device, part };
  let says: string;
  switch (kind) {
    case 'switch':
      says = (isOn(p).on && has(part, 'media_playback') && mediaText(p)) || (switchText(p) ?? t('value.none'));
      break;
    case 'thermostat':
      says = thermostatText(p) || t('value.none');
      break;
    case 'choice': {
      const x = shown(device.id, part.id, 'choice', 'option').data;
      says = typeof x === 'string' ? valueText('choice', 'option', x) : t('value.none');
      break;
    }
    case 'timer': {
      const { state, left } = timerLeft(p, now);
      says = left !== null && state !== 'idle' ? clock(left) : optionName(state);
      break;
    }
    case 'wakeup':
      says = alarm?.wakeText(p) ?? '';
      break;
    case 'remote_ir':
      says = t('ir.buttons', { count: device.parts.length });
      break;
    case 'sensor':
    case 'weather':
    case 'solar': {
      const items = shownOf(device, part, defaultShow(device, part, 'sensor'));
      const ok = items.filter((x) => x.ok).map((x) => (x.label ? `${x.label} ${x.text}` : x.text));
      says = ok.join(' · ') || (items[0] && qualityText(items[0].reading, device)) || (kind === 'sensor' ? t('value.none') : kindName(partKind(device, part)));
      break;
    }
    case 'button':
    case 'chooser':
    case 'plain':
    case 'list': {
      const effect = has(part, 'light_effect') ? shown(device.id, part.id, 'light_effect', 'effect').data : undefined;
      says = typeof effect === 'string' ? valueText('light_effect', 'effect', effect) : kindName(partKind(device, part));
      break;
    }
    default:
      says = stateText(p, kind);
  }
  const note = noteText(p, kind);
  return note ? `${says} · ${note}` : says;
}
