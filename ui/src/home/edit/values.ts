// What a card can show of a device, from the catalogue and the device's own
// parts: the values a device card can list, those worth a graph and the
// numbers a gauge can hold; and the devices that fit each type of card.
import type { CardValue, Device, Part } from '../../api/types';
import { capabilities } from '../../state/system';
import { devices } from '../../state/live';
import { compare } from '../../text/format';
import { partName, valueName } from '../../text/names';
import { DIAGNOSTIC, has, type TileSpec } from '../model';
import type { CardType } from '../cards';
import { cameraPart } from '../../camera/parts';

export interface Val extends CardValue {
  part: string;
  type?: string;
  statistics?: string;
}

/** Whether a part has a value: its capability, and the value where that is one a device may lack. */
export function offers(part: Part, capability: string, value: string): boolean {
  const c = part.capabilities.find((x) => x.capability === capability);
  const v = c && capabilities.value.get(capability)?.values?.find((x) => x.id === value);
  return !!v && (!v.optional || (c.values ?? []).includes(value));
}

/** Every value a part offers: the catalogue's, without the optional ones it lacks. */
function valuesOf(part: Part): Val[] {
  const out: Val[] = [];
  for (const c of part.capabilities) {
    if (c.capability === 'identify') continue;
    for (const v of capabilities.value.get(c.capability)?.values ?? []) {
      if (v.optional && !(c.values ?? []).includes(v.id)) continue;
      if (v.type === 'color') continue;
      out.push({ part: part.id, capability: c.capability, value: v.id, type: v.type, statistics: v.statistics });
    }
  }
  return out;
}

/** Values a device card can show, its own part's first and the details last. */
export function showable(device: Device, main?: Part): Val[] {
  const all = device.parts.flatMap(valuesOf);
  const rank = (v: Val) => (v.part === main?.id ? 0 : 1) + (DIAGNOSTIC.has(v.capability) ? 2 : 0);
  return all.sort((a, b) => rank(a) - rank(b));
}

/** Values worth a graph: measured or counted numbers, and states that switch; not a forecast. */
export function graphable(device: Device): Val[] {
  return device.parts
    .flatMap(valuesOf)
    .filter((v) => v.capability !== 'weather' && v.capability !== 'solar_forecast' && (v.statistics || v.type === 'boolean' || ((v.type === 'number' || v.type === 'integer') && !DIAGNOSTIC.has(v.capability)) || (v.capability === 'battery' && v.value === 'level')));
}

/** Numbers a gauge can hold. */
export function numeric(device: Device): Val[] {
  return device.parts.flatMap(valuesOf).filter((v) => (v.type === 'number' || v.type === 'integer') && v.capability !== 'weather' && v.capability !== 'solar_forecast' && v.capability !== 'signal');
}

export const sameValue = (a: CardValue, b: CardValue, part: string) => (a.part ?? part) === (b.part ?? part) && a.capability === b.capability && a.value === b.value;

export function valueLabel(device: Device, v: Val): string {
  const part = device.parts.find((p) => p.id === v.part);
  const name = valueName(v.capability, v.value);
  return device.parts.length > 1 && part ? `${name} · ${partName(device, part)}` : name;
}

/** Devices shown on the screen (not hidden), by name. */
export const shownDevices = () => (devices.value ?? []).filter((d) => !d.hidden).sort((a, b) => compare(a.name, b.name));

/** The part of a device a card of this type shows, if the device fits it. */
export function partFitting(type: CardType, d: Device): Part | undefined {
  const cap = { forecast: undefined, media: 'media_playback', thermostat: 'thermostat', list: 'list' }[type as 'forecast' | 'media' | 'thermostat' | 'list'];
  if (type === 'forecast') return d.parts.find((p) => has(p, 'weather') || has(p, 'solar_forecast'));
  if (type === 'camera') return cameraPart(d);
  if (cap) return d.parts.find((p) => has(p, cap));
  if (type === 'graph') return graphable(d).length ? d.parts.find((p) => p.id === graphable(d)[0]!.part) : undefined;
  if (type === 'gauge') return numeric(d).length ? d.parts.find((p) => p.id === numeric(d)[0]!.part) : undefined;
  return d.parts[0];
}

/** The other ways a device's own card can look: a forecast, a player, a thermostat, a list or a camera's picture beside its tile. */
export type Look = 'device' | 'forecast' | 'media' | 'thermostat' | 'list' | 'camera';
export function looksOf(spec: TileSpec | undefined): Look[] {
  if (!spec) return [];
  if (spec.kind === 'weather' || spec.kind === 'solar') return ['device', 'forecast'];
  if (has(spec.part, 'thermostat')) return ['device', 'thermostat'];
  if (has(spec.part, 'media_playback')) return ['device', 'media'];
  if (has(spec.part, 'list')) return ['device', 'list'];
  if (cameraPart(spec.device)) return ['device', 'camera'];
  return [];
}

/** Whether a tile has controls a card can leave off. */
export const hasControls = (spec: TileSpec) => !['sensor', 'button', 'plain', 'list', 'weather', 'solar', 'text', 'date'].includes(spec.kind);
