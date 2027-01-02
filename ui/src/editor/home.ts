// What the editor knows about the home, so that every blank offers only what
// fits: which parts have a capability (grouped by room), which places have
// parts of a kind, what type and unit a value has, and how a value, a target
// or a literal is said in words.
import type { Device, Part } from '../api/types';
import { limitsOf, valueDef } from '../controls/values';
import { devicesByPlace, deviceById, has, partKind, placeById, placeName, within } from '../home/model';
import { devices, places } from '../state/live';
import { capabilities, isAdmin, kinds, people } from '../state/system';
import { compare, isoText, quantity, timeOfDay, weekday, list as listOf, displayUnit } from '../text/format';
import { boolText, capName, commandName, kindName, optionName, partName, valueName } from '../text/names';
import { lang, t, tx, type Key } from '../text/t';
import { isBlank, isEmpty, type Expr, type Node, type Target, type ValueRef } from './doc';

export interface PartRef {
  device: Device;
  part: Part;
}

export interface ValueInfo {
  type: string;
  unit?: string;
  options?: string[];
  min?: number;
  max?: number;
}

/** Every device part, the room it is in first, sorted for pickers; of `list` (another home's) when given. */
export function allParts(filter?: (p: Part, d: Device) => boolean, list?: Device[]): PartRef[] {
  const out: PartRef[] = [];
  for (const d of list ?? devices.value ?? []) for (const p of d.parts) if (!filter || filter(p, d)) out.push({ device: d, part: p });
  return out.sort((a, b) => compare(placeName(a.device.place), placeName(b.device.place)) || compare(partName(a.device, a.part), partName(b.device, b.part)));
}

export const roomOf = (d: Device) => placeName(d.place) || t('device.no_room');

/** The values of a part's capability that it has; never a live one (a position), which no rule uses. */
export function valuesOfPart(p: Part, cap: string): string[] {
  const c = p.capabilities.find((x) => x.capability === cap);
  const def = capabilities.value.get(cap);
  return (def?.values ?? []).filter((v) => !v.live && (!v.optional || (c?.values ?? []).includes(v.id))).map((v) => v.id);
}

export function valueInfo(ref: ValueRef | undefined): ValueInfo | undefined {
  if (!ref || isBlank(ref) || isEmpty(ref)) return undefined;
  const r = ref as { device: string; part: string; capability: string; value: string };
  const def = valueDef(r.capability, r.value);
  if (!def) return undefined;
  if ((ref as Node).place) return { type: def.type, unit: def.unit, options: def.options, min: def.min, max: def.max };
  const part = deviceById.value.get(r.device)?.parts.find((p) => p.id === r.part);
  const lim = part ? limitsOf(part, r.capability, r.value) : {};
  return { type: def.type, unit: def.unit, options: lim.options ?? def.options, min: lim.min ?? def.min, max: lim.max ?? def.max };
}

/** What a sentence calls a device that is not here: it was removed, or this person may not see it. */
export const notHere = () => t(isAdmin.value ? 'ed.device_removed' : 'ed.device_not_shown');

export function refName(ref: ValueRef | undefined): string {
  if (!ref || isEmpty(ref)) return t('ed.choose');
  if (isBlank(ref)) return `?${ref.blank}`;
  const r = ref as { device: string; part: string; capability: string; value: string };
  if ((ref as Node).place) return t('ed.value_of', { value: valueName(r.capability, r.value), name: anyName(ref as Target) });
  const d = deviceById.value.get(r.device);
  const p = d?.parts.find((x) => x.id === r.part);
  const who = d && p ? partName(d, p) : notHere();
  return t('ed.value_of', { value: valueName(r.capability, r.value), name: who });
}

/** A group as a trigger watches it: "any window in the Kitchen", "any door in the Home". */
export function anyName(tg: Target): string {
  const x = tg as Node;
  const k = kindName(x.kind, true);
  return t(x.include_inner_places ? 'ed.any_kind_in_all' : 'ed.any_kind_in', { kind: lang.value === 'de' ? k : k.toLocaleLowerCase(lang.value), place: placeName(x.place) || x.place });
}

export function targetName(tg: Target | undefined): string {
  if (!tg || isEmpty(tg)) return t('ed.choose');
  if (isBlank(tg)) return `?${tg.blank}`;
  const x = tg as Node;
  if (x.trigger) return t('ed.the_one_that_fired');
  if (x.place) {
    // Inside a sentence a kind is a common noun: small in most languages, capital in German.
    const k = kindName(x.kind, true);
    return t(x.include_inner_places ? 'ed.every_kind_in_all' : 'ed.every_kind_in', { kind: lang.value === 'de' ? k : k.toLocaleLowerCase(lang.value), place: placeName(x.place) || x.place });
  }
  const d = deviceById.value.get(x.device);
  const p = d?.parts.find((q) => q.id === x.part);
  return d && p ? partName(d, p) : notHere();
}

/** The parts a target stands for now. */
export function targetParts(tg: Target | undefined): PartRef[] {
  if (!tg || isEmpty(tg) || isBlank(tg)) return [];
  const x = tg as Node;
  if (x.place) {
    const ids = x.include_inner_places ? within(x.place) : new Set([x.place]);
    return allParts((p, d) => !!d.place && ids.has(d.place) && partKind(d, p) === x.kind);
  }
  if (x.device) {
    const d = deviceById.value.get(x.device);
    const p = d?.parts.find((q) => q.id === x.part);
    return d && p ? [{ device: d, part: p }] : [];
  }
  return [];
}

/** Whether a target is or includes a part of a protected kind (a lock, an alarm, a garage door). */
export function isProtectedTarget(tg: Target | undefined): boolean {
  if (tg && (tg as Node).place) return !!kinds.value.get((tg as Node).kind)?.protected;
  return targetParts(tg).some(({ device, part }) => !!kinds.value.get(partKind(device, part))?.protected);
}

/** A capability's commands for a rule's step: not those whose result is for programs (a camera's still picture). */
export const commandsOf = (cap: string) => (capabilities.value.get(cap)?.commands ?? []).filter((c) => !c.result);

/** The capabilities with commands a target offers. */
export function targetCaps(tg: Target | undefined): string[] {
  const caps = new Set<string>();
  const parts = targetParts(tg);
  for (const { part } of parts) for (const c of part.capabilities) if (commandsOf(c.capability).length) caps.add(c.capability);
  if (!parts.length && tg && (tg as Node).trigger) for (const c of capabilities.value.values()) if (commandsOf(c.id).length) caps.add(c.id);
  return [...caps];
}

export interface Choice<T = unknown> {
  label: string;
  sub?: string;
  group?: string;
  data: T;
  icon?: string;
  /** A device's part, or one of its values: the picker shows it under its device, in its room, and by the kind of value. */
  of?: ChoiceOf;
  /** The place a choice stands for ("every light in the Hall"), for the picker's room filter. */
  place?: string;
}

export interface ChoiceOf {
  device: Device;
  part: Part;
  /** The value, for a value of the part. */
  capability?: string;
  value?: string;
}

/** Places that have parts of a kind with a capability, for "every light in the Hall". */
export function groupChoices(cap?: string): Choice<Target>[] {
  const out: Choice<Target>[] = [];
  const byPlace = devicesByPlace.value;
  for (const pl of places.value ?? []) {
    if (pl.type === 'zone') continue;
    const inner = pl.type !== 'room';
    const ids = inner ? within(pl.id) : new Set([pl.id]);
    const kinds = new Map<string, number>();
    for (const id of ids)
      for (const d of byPlace.get(id) ?? [])
        for (const p of d.parts) if (!cap || has(p, cap)) kinds.set(partKind(d, p), (kinds.get(partKind(d, p)) ?? 0) + 1);
    for (const [kind, n] of kinds) {
      if (n < 2) continue;
      const tg = { place: pl.id, kind, ...(inner ? { include_inner_places: true } : {}) } as Target;
      out.push({ label: targetName(tg), sub: t('ed.parts_now', { count: n }), group: t('ed.groups'), data: tg, place: pl.id });
    }
  }
  return out;
}

/** A part as a choice: "Hall lamp", in its room. */
export const partChoice = (device: Device, part: Part): Choice<Target> => ({
  label: partName(device, part),
  group: roomOf(device),
  data: { device: device.id, part: part.id } as Target,
  of: { device, part },
});

/** Parts with a capability (any capability with commands when none is given), grouped by room. */
export function partChoices(cap?: string, withCommands = false, list?: Device[]): Choice<Target>[] {
  return allParts((p) => (cap ? has(p, cap) : !withCommands || p.capabilities.some((c) => commandsOf(c.capability).length)), list).map(({ device, part }) => partChoice(device, part));
}

/** Values of the home that pass a test, grouped by room: "Presence of Hall motion". */
export function valueChoices(test: (info: ValueInfo, cap: string) => boolean, list?: Device[]): Choice<ValueRef>[] {
  const out: Choice<ValueRef>[] = [];
  for (const { device, part } of allParts(undefined, list))
    for (const c of part.capabilities)
      for (const v of valuesOfPart(part, c.capability)) {
        const ref = { device: device.id, part: part.id, capability: c.capability, value: v };
        const info = valueInfo(ref);
        if (!info || !test(info, c.capability)) continue;
        out.push({
          label: partName(device, part),
          sub: valueName(c.capability, v) + (info.unit ? ` (${unitLabel(info.unit)})` : ''),
          group: roomOf(device),
          data: ref,
          of: { device, part, capability: c.capability, value: v },
        });
      }
  return out;
}

export function unitLabel(unit: string): string {
  return quantity(1, unit, 0).replace(/^[^\p{L}%°]*1[^\p{L}%°]*/u, '').trim() || unit;
}

/** Room choices, for presence and groups. */
export function placeChoices(): Choice<string>[] {
  return (places.value ?? []).filter((p) => p.type !== 'zone' || true).map((p) => ({ label: p.type === 'home' ? t('ed.home_place', { name: p.name }) : p.name, data: p.id }));
}

export function personName(id: string): string {
  return (people.value ?? []).find((p) => p.id === id)?.name ?? id;
}

/** A literal in words, using what is known about the value it is compared with. */
export function literalText(e: Expr | undefined, info?: ValueInfo, cap?: string, value?: string): string {
  if (!e || isEmpty(e)) return t('ed.choose');
  if (isBlank(e)) return `?${e.blank}`;
  const x = e as Node;
  if ('bool' in x) return cap && value ? boolText(cap, value, x.bool) : x.bool ? t('common.yes') : t('common.no');
  // As typed: the number the rule holds, never rounded (1,999 W reads 1.999 kW).
  if ('number' in x) return quantity(x.number, x.unit || info?.unit, 2, true);
  if ('duration' in x) return isoText(x.duration);
  if ('time_of_day' in x) return timeOfDay(x.time_of_day);
  if ('option' in x) return optionName(x.option);
  if ('text' in x) return t('ed.quote', { text: x.text });
  if ('person' in x) return personName(x.person);
  if ('var' in x) return t('ed.variable', { name: x.var });
  if ('color' in x) return t('value.colour');
  if ('list' in x) return listOf((x.list as Expr[]).map((i) => literalText(i, info, cap, value)), 'disjunction');
  return t('ed.expression');
}

/** The days a time trigger fires on, in words: days of the week and day types ("on Saturdays and public holidays"). */
export function daysText(days: string[] | undefined): string {
  const all = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
  const types = (days ?? []).filter((d) => !all.includes(d));
  const week = (days ?? []).filter((d) => all.includes(d));
  if (!days?.length || (week.length === 7 && !types.length)) return t('ed.every_day');
  const s = week.sort((a, b) => all.indexOf(a) - all.indexOf(b));
  const named = types.map((d) => t(`ed.days_${d}` as Key));
  if (!named.length && s.join() === 'mon,tue,wed,thu,fri') return t('ed.weekdays');
  if (!named.length && s.join() === 'sat,sun') return t('ed.weekends');
  return t(named.length ? 'ed.on_days_types' : 'ed.on_days', { days: listOf([...s.map((d) => weekday(all.indexOf(d))), ...named]) });
}

/** A command as the start of a sentence: "Set the brightness of". */
export function commandLabel(cap: string, cmd: string): string {
  return cmd ? tx(`ed.cmd.${cap}.${cmd}`, commandName(cap, cmd)) : t('ed.choose');
}

export { capName, placeById, displayUnit };

/** For a yes-or-no value the device's name is enough, when the device has only one such value. */
export function refLabel(ref: ValueRef | undefined): string {
  const info = valueInfo(ref);
  if (!info || info.type !== 'boolean') return refName(ref);
  if ((ref as Node).place) return anyName(ref as Target);
  const r = ref as { device: string; part: string };
  const d = deviceById.value.get(r.device);
  const p = d?.parts.find((x) => x.id === r.part);
  if (!d || !p) return refName(ref);
  const yesNo = p.capabilities.filter((c) => c.capability !== 'battery').flatMap((c) => valuesOfPart(p, c.capability).filter((v) => valueDef(c.capability, v)?.type === 'boolean'));
  return yesNo.length === 1 ? partName(d, p) : refName(ref);
}
