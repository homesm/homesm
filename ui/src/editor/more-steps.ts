// Steps and triggers made of others, loaded when one is chosen: "Wait for
// whichever happens first" (two waits side by side, the first goes on),
// "Send a web request" (a message to a web request set up in the messages
// module, whose address and secret header stay there), "Any device of a
// kind changes" (a trigger on a group's value), the camera a notification's
// picture comes from, and "Say on a speaker" (its speakers, voice and volume).
import type { Part } from '../api/types';
import { limitsOf, valueDef } from '../controls/values';
import { partKind } from '../home/model';
import { valueName } from '../text/names';
import { t } from '../text/t';
import { toast } from '../state/toasts';
import { EMPTY, get, isEmpty, newId, set, type Node, type Path, type Target } from './doc';
import { allParts, anyName, groupChoices, partChoice, partChoices, refName, targetParts, valueChoices, valuesOfPart, type Choice } from './home';
import { devices } from '../state/live';
import { pick } from './pick';
import { textParts, toTextParts } from './say';
import { doc, edit, replace } from './state';
import { printRef } from './text';

export function moreSteps(kind: 'race' | 'say'): Node[] {
  const id = (base: string) => newId(doc.peek(), base);
  if (kind === 'say') return [{ id: id('say'), do: 'say', text: [{ text: '' }], voice: EMPTY, on: [EMPTY] }];
  const wait = (n: string) => ({ id: id(n), do: 'wait_for', trigger: { id: id(`${n}_event`), kind: 'event', target: EMPTY, capability: 'button', event: 'pressed' }, timeout: 'PT1H' });
  const first = wait('first');
  const d = doc.peek();
  // The second's ids, after the first's are taken.
  const second = { ...wait('second'), id: newId({ ...d, then: [...((d.then as Node[]) ?? []), first] }, 'second') };
  return [{ id: id('first_of'), do: 'parallel', continue_after: 1, others: 'stop', branches: [[first], [second]] }];
}

/** The camera a notification's picture comes from (a part with camera that takes still pictures), or none. */
export async function askPicture(p: Path, ask: boolean) {
  if (!ask) return edit([...p, 'picture'], undefined);
  const items = allParts((x) => x.capabilities.some((c) => c.capability === 'camera' && !!c.features?.includes('snapshot'))).map(({ device, part }) => partChoice(device, part));
  if (!items.length) return void toast({ tone: 'info', text: t('ed.picture_none') });
  const tg = items.length === 1 ? items[0]!.data : await pick({ kind: 'list', title: t('ed.which_camera'), items });
  if (tg) edit([...p, 'picture'], tg);
}

/** "Any device of a kind changes": which kind in which place, then which of its yes/no or choice values. */
export async function askGroupValue(p: Path) {
  const at = [...p, 'value'];
  const groups = groupChoices().map((c) => ({ ...c, label: anyName(c.data) }));
  const g = await pick<Target>({ kind: 'list', title: t('ed.which_group'), items: groups });
  if (!g) return;
  const seen = new Map<string, { label: string; data: { capability: string; value: string } }>();
  for (const { part } of targetParts(g))
    for (const c of part.capabilities)
      for (const v of valuesOfPart(part, c.capability)) {
        const type = valueDef(c.capability, v)?.type;
        if (type === 'boolean' || type === 'enum') seen.set(`${c.capability}.${v}`, { label: valueName(c.capability, v), data: { capability: c.capability, value: v } });
      }
  const items = [...seen.values()];
  if (!items.length) return void toast({ tone: 'info', text: t('ed.group_no_values') });
  const cv = items.length === 1 ? items[0]!.data : await pick<{ capability: string; value: string }>({ kind: 'list', title: t('ed.which_value'), items });
  if (!cv) return;
  edit(at, { ...(g as object), ...cv });
  if (valueDef(cv.capability, cv.value)?.type === 'boolean') edit([...p, 'to'], { bool: true });
}

/** The forecasts a "best hours" trigger can read: devices with hour parts that say when they start, and a number. */
function forecastChoices() {
  const out: { label: string; data: { device: string; capability: string; value: string } }[] = [];
  for (const d of devices.value ?? []) {
    const hour = d.parts.find((x) => x.id.startsWith('hour_'));
    if (!hour) continue;
    for (const c of hour.capabilities) {
      const vals = valuesOfPart(hour, c.capability);
      if (!vals.includes('starts')) continue;
      for (const v of vals) if (valueDef(c.capability, v)?.type === 'number') out.push({ label: refName({ device: d.id, part: 'now', capability: c.capability, value: v } as never), data: { device: d.id, capability: c.capability, value: v } });
    }
  }
  return out;
}

/** "The best hours of a forecast": which forecast, then the rest from the sentence. */
export async function askBestHours(p: Path) {
  const items = forecastChoices();
  if (!items.length) return void toast({ tone: 'info', text: t('ed.best_none') });
  const f = items.length === 1 ? items[0]!.data : await pick<{ device: string; capability: string; value: string }>({ kind: 'list', title: t('ed.which_forecast'), items });
  if (!f) return;
  edit(p, { ...(doc.peek() as Node).when[p[1] as number], ...f });
}

/** A slot of a "best hours" sentence. */
export async function changeBest(p: Path, k: string) {
  const tr = (doc.peek() as Node).when[p[1] as number] as Node;
  if (k === 'device') return askBestHours(p);
  if (k === 'pick') return edit([...p, 'pick'], tr.pick === 'highest' ? 'lowest' : 'highest');
  if (k === 'hours') {
    const n = await pick<number>({ kind: 'number', title: t('ed.best_how_many'), value: tr.hours, min: 1, max: 24, integer: true });
    if (n === undefined) return;
    const row = await pick<boolean>({ kind: 'list', title: t('ed.best_row_q'), current: !!tr.in_a_row, items: [{ label: t('ed.best_row_yes'), data: true }, { label: t('ed.best_row_no'), data: false }] });
    edit(p, { ...tr, hours: n, in_a_row: row ?? tr.in_a_row });
    return;
  }
  const until = await pick<string>({ kind: 'time', title: t('ed.best_until_q'), value: tr.until });
  if (!until) return;
  const from = await pick<string | null>({ kind: 'list', title: t('ed.best_from_q'), current: tr.from ?? null, items: [{ label: t('ed.best_from_day'), data: null }, { label: t('ed.best_from_pick'), data: 'pick' }] });
  let f: string | undefined = tr.from;
  if (from === null) f = undefined;
  else if (from === 'pick') f = (await pick<string>({ kind: 'time', title: t('ed.best_from_time'), value: tr.from ?? '22:00' })) ?? tr.from;
  edit(p, { ...tr, until, from: f });
}
// ---- say on a speaker ----

/** Whether a part plays addresses (media_playback with play_url). */
const plays = (p: Part) => p.capabilities.some((c) => c.capability === 'media_playback' && !!c.features?.includes('play_url'));

/** A new step's voice (the only one, or the one chosen), first speaker and text. */
export async function askSay(p: Path) {
  if (!(await askVoice(p))) return;
  if (!(await askPlayer(p, 0))) return;
  await askSayText(p);
}

/** The voice that speaks: a part with speech. */
export async function askVoice(p: Path): Promise<boolean> {
  const items = partChoices('speech');
  if (!items.length) {
    toast({ tone: 'info', text: t('ed.say_no_voice') });
    return false;
  }
  const cur = get(doc.peek(), [...p, 'voice']);
  const tg = items.length === 1 && isEmpty(cur) ? items[0]!.data : await pick<Target>({ kind: 'list', title: t('ed.which_voice'), items, current: cur });
  if (!tg) return false;
  // A voice of another device's is not this one's.
  replace(set(set(doc.peek(), [...p, 'voice'], tg), [...p, 'voice_name'], undefined));
  return true;
}

/** A player (a part that plays addresses, or every one of a kind in a place), at `i`; with more than one, "Not on this one" removes it. */
export async function askPlayer(p: Path, i: number): Promise<boolean> {
  const on = ((get(doc.peek(), [...p, 'on']) as Target[] | undefined) ?? []).slice();
  const parts = allParts(plays).map(({ device, part }) => partChoice(device, part));
  if (!parts.length) {
    toast({ tone: 'info', text: t('ed.say_no_player') });
    return false;
  }
  const kinds = new Set(allParts(plays).map(({ device, part }) => partKind(device, part)));
  const groups = groupChoices('media_playback').filter((c) => kinds.has((c.data as Node).kind));
  const remove = on.length > 1 ? [{ label: t('ed.say_not_this_one'), data: 'remove', group: '' } as Choice] : [];
  const v = await pick<Target | 'remove'>({ kind: 'list', title: t('ed.which_player'), items: [...remove, ...parts, ...groups] as Choice[], current: on[i] });
  if (!v) return false;
  if (v === 'remove') on.splice(i, 1);
  else on[i] = v;
  edit([...p, 'on'], on);
  return true;
}

/** What to say: text with values in it, as a notification's message. */
export async function askSayText(p: Path) {
  const { parseExprText: pe } = await import('./parse');
  const s = get(doc.peek(), p) as Node;
  const cur = textParts(s.text);
  const check = (x: string) => {
    const r = toTextParts(x, pe);
    return !x.trim() ? t('flow.required') : 'error' in r ? r.error : x.length > 1000 ? t('ed.say_too_long') : null;
  };
  const values = valueChoices(() => true).map((c) => ({ label: c.group ? `${c.group} · ${c.label}` : c.label, text: `{${printRef(c.data as Node)}}` }));
  const v = await pick<string>({ kind: 'text', title: t('ed.say_text'), value: cur, multiline: true, hint: t('ed.say_text_hint'), test: check, values });
  if (v !== undefined) edit([...p, 'text'], toTextParts(v, pe));
}

/** The volume it is said at, or none (the volume each player has). */
export async function askSayVolume(p: Path, ask: boolean) {
  if (!ask) return edit([...p, 'volume'], undefined);
  const cur = get(doc.peek(), [...p, 'volume']) as number | undefined;
  const v = await pick<Node>({ kind: 'number', title: t('ed.say_volume_title'), value: cur ?? 40, unit: 'percent', min: 0, max: 100, integer: true });
  if (v) edit([...p, 'volume'], v.number);
}

/** One of the voice's voices, or its own. */
export async function askVoiceName(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const part = targetParts(s.voice as Target)[0]?.part;
  const names = part ? (limitsOf(part, 'speech', 'voice').options ?? []) : [];
  if (!names.length) return void toast({ tone: 'info', text: t('ed.choose_device_first') });
  const own = { label: t('ed.say_own_voice'), data: '' } as Choice<string>;
  const v = await pick<string>({ kind: 'list', title: t('ed.which_voice_name'), items: [own, ...names.map((n) => ({ label: n, data: n }))], current: s.voice_name ?? '' });
  if (v !== undefined) edit([...p, 'voice_name'], v || undefined);
}

