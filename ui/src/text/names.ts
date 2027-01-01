// Names of the catalogue's capabilities, values, commands, events and kinds
// in the UI language. The catalogue's own titles are English; a translation
// key wins when it exists, so a capability added to the catalogue later shows
// its English title until its texts are added.
import { otherHomeName } from '../state/homes';
import type { Device, Module, Part, QuietHoursChange } from '../api/types';
import { num, percent } from './format';
import { capabilities, kinds } from '../state/system';
import { has, lang, t, tx, type Key } from './t';

const human = (id: string) => {
  const s = id.replace(/^vendor\.[^.]+\./, '').replace(/_/g, ' ');
  return s.charAt(0).toUpperCase() + s.slice(1);
};

/**
 * A module's name in a sentence of HomeSM's own (the Home screen's alert,
 * the activity log): its name, or, for a program of the administrator's own
 * (`Module.developer`), HomeSM's words with the program's id, "Your own
 * program (nimbus)", never the name the program gave itself; for an app
 * from the Marketplace (`Module.app`) its name as an app's.
 */
export const moduleName = (m: Pick<Module, 'id' | 'name' | 'developer' | 'app'>): string => (m.developer ? t('modules.developer_named', { id: m.id }) : m.app ? t('modules.app_named', { name: m.name }) : m.name);

/** The home's modes, in their order. */
export const HOME_MODES = ['home', 'away', 'night', 'holiday'] as const;

/** A mode of the home by its name: Home, Away, Night, Holiday. */
export function modeName(m: string | undefined): string {
  return tx(`mode.${m ?? 'home'}`, m ?? '');
}

/** What the home's quiet hours changed of a command on its way out: "Dimmed for quiet hours: 100 % → 20 %". */
export function quietText(q: QuietHoursChange | undefined): string | undefined {
  if (!q) return undefined;
  const v = (n: number) => (q.value === 'kelvin' ? `${num(n)} K` : percent(n));
  if (q.asked === undefined) return t('quiet.turned_on_at', { to: v(q.sent) });
  const key = q.value === 'kelvin' ? 'quiet.warmer' : q.value === 'volume' ? 'quiet.quieter' : 'quiet.dimmed';
  return t(key, { from: v(q.asked), to: v(q.sent) });
}

export function capName(cap: string): string {
  return tx(`cap.${cap}`, capabilities.value.get(cap)?.title ?? human(cap));
}

export function valueName(cap: string, value: string): string {
  const v = capabilities.value.get(cap)?.values?.find((x) => x.id === value);
  return tx(`value.${cap}.${value}`, v?.title ?? human(value));
}

export function commandName(cap: string, cmd: string): string {
  const c = capabilities.value.get(cap)?.commands?.find((x) => x.id === cmd);
  return tx(`command.${cap}.${cmd}`, c?.title ?? human(cmd));
}

/** An event as said; quick presses that carry their count say how many. */
export function eventName(cap: string, ev: string, data?: unknown): string {
  const count = ev === 'multi_pressed' && data && typeof data === 'object' ? (data as { count?: unknown }).count : undefined;
  if (typeof count === 'number' && Number.isFinite(count) && count >= 2) return t('event.pressed_times', { count: Math.round(count) });
  const e = capabilities.value.get(cap)?.events?.find((x) => x.id === ev);
  return tx(`event.${cap}.${ev}`, e?.title ?? human(ev));
}

export function argName(arg: string): string {
  return tx(`arg.${arg}`, human(arg));
}

export function kindName(kind: string | undefined, plural = false): string {
  const k = kind ?? 'other';
  if (plural) return tx(`kinds.${k}`, kindName(k));
  return tx(`kind.${k}`, kinds.value.get(k)?.title ?? human(k));
}

/** A kind's plural as a word inside a sentence: small in most languages, capital in German. */
export function kindWord(kind: string | undefined): string {
  const k = kindName(kind, true);
  return lang.value === 'de' ? k : k.toLocaleLowerCase(lang.value);
}

/** An option a device supplies (an effect, a stored scene): its own name, made readable; a capability's own name for it first. */
export function optionName(option: string, cap?: string): string {
  const plain = tx(`option.${option}`, human(option));
  return cap ? tx(`option.${cap}.${option}`, plain) : plain;
}

/** A boolean value said as a person would: "On", "Open", "Detected". */
export function boolText(cap: string, value: string, data: boolean): string {
  return tx(`state.${cap}.${value}.${data}`, data ? t('state.yes') : t('state.no'));
}

/** The parts that have a word already: a forecast's, and a doorbell's button. */
const PART_WORDS: Record<string, Key> = { now: 'forecast.now', today: 'forecast.today', tomorrow: 'forecast.tomorrow', doorbell: 'kind.doorbell' };

/** What a part without a name of its own is called by: its id, made readable ("Load 2" for `load_2`). */
export function partId(id: string): string {
  const word = PART_WORDS[id];
  if (word) return t(word);
  const [, kind, n] = /^(.+)_(\d+)$/.exec(id) ?? [];
  return tx(`part.${kind && has(`part.${kind}`) ? kind : id}`, human(id), n ? { n } : undefined);
}

/** A part's name: its own, else the device's (with the part's id when the device has several). */
export function partName(device: Device, part: Part): string {
  const home = otherHomeName(device);
  const named = (s: string) => (home ? `${s} · ${home}` : s);
  if (device.parts.length <= 1 || (part.id === 'main' && !part.name)) return named(device.name);
  if (part.name) return named(part.name.toLocaleLowerCase().includes(device.name.toLocaleLowerCase()) ? part.name : `${device.name} · ${part.name}`);
  return named(`${device.name} · ${partId(part.id)}`);
}

/** A part's own name inside its device ("Left", "Button 1"); empty for the device itself, or a part named as the device. */
export function partOwnName(device: Device, part: Part): string {
  if (device.parts.length <= 1 || (part.id === 'main' && !part.name) || part.name?.toLocaleLowerCase() === device.name.toLocaleLowerCase()) return '';
  return part.name || partId(part.id);
}

/** A device's name as screens show it: one shown from another home with that home's name ("Hall lamp · Home-1"). */
export function deviceName(device: Device): string {
  const home = otherHomeName(device);
  return home ? `${device.name} · ${home}` : device.name;
}
