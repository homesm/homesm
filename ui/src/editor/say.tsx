// Sentences. Every trigger, condition and step is said as a sentence with
// blanks ("When [Hall motion] [detects someone], for [5 min]"); each blank
// opens a picker that offers only what fits there. The same sentences, without
// the pickers, tell a run's story.
import { Fragment } from 'preact';
import { signal } from '@preact/signals';
import type { Device } from '../api/types';
import { copyText, sayCopyRefused } from '../kit/copy';
import { capabilities, people } from '../state/system';
import { isoDuration, isoText, list as listOf, percent, quantity } from '../text/format';
import { boolText, capName, eventName, HOME_MODES, kindName, modeName, moduleName, optionName } from '../text/names';
import { t, tx, type Key } from '../text/t';
import { zoneName, zones } from '../people/whereabouts';
import { EMPTY, get, isBlank, isEmpty, pointer, textPieces, type Expr, type Node, type Path, type Target, type ValueRef } from './doc';
import {
  commandLabel,
  commandsOf,
  daysText,
  groupChoices,
  literalText,
  partChoice,
  partChoices,
  personName,
  placeChoices,
  allParts,
  valuesOfPart,
  isProtectedTarget,
  notHere,
  refLabel,
  refName,
  targetCaps,
  targetName,
  targetParts,
  valueChoices,
  valueInfo,
  type Choice,
  type ValueInfo,
} from './home';
import { pick } from './pick';
import { doc, edit, hints, level, recipeMode, routines, rules, scenes, variables } from './state';
import { modules } from '../state/live';
import { deviceById } from '../home/model';
import { limitsOf } from '../controls/values';
import { printExpr, printRef } from './text';
import { convName, convOf, messageTriggers, whoList, whoName, wordsMayGo, wordsVars } from './chat';

/** The text parser, loaded when an expression or a message is first edited. */
const parser = () => import('./parse');
/** The steps made of others and the picture's camera, loaded when first used. */
export const more = () => import('./more-steps');
/** The step that asks an AI model, its pickers loaded when first used. */
export const askAi = () => import('./ask-ai');
export const webReq = () => import('./web-request');
/** Chat's trigger and step: their pickers, loaded when first used. */
export const chatSteps = () => import('./chat-steps');

/** The calendar's pieces (`calendar.tsx`): the trigger "A calendar event" and the event steps, loaded when a rule first shows one. */
export const calRule = signal<typeof import('./calendar') | null>(null);
let calLoading: Promise<unknown> | undefined;
export function calPart() {
  calLoading ??= import('./calendar').then((m) => (calRule.value = m), () => (calLoading = undefined));
  return calRule.value;
}

/** Whether the home has an AI model a rule can ask (a part with language_model). */
export const hasAi = () => allParts((p) => p.capabilities.some((c) => c.capability === 'language_model')).length > 0;

/** A part of a sentence: words, or a blank that can be changed. */
export type Part = string | { text: string; empty?: boolean; go?: () => void; key?: string };

export function Sentence({ parts }: { parts: Part[] }) {
  const ro = recipeMode.value;
  return (
    <span class="sentence">
      {parts.map((x, i) => {
        const gap = i > 0 && !/^[,.;:]/.test(typeof x === 'string' ? x : x.text) ? ' ' : '';
        if (typeof x === 'string') return <span key={i}>{gap}{x}</span>;
        const blank = x.text.startsWith('?');
        const can = x.go && (!ro || blank);
        return (
          <Fragment key={i}>
            {gap}
            {can ? (
              <button type="button" class={`blank${x.empty ? ' is-empty' : ''}${blank ? ' is-recipe' : ''}`} onClick={x.go} key={i}>
                {x.text}
              </button>
            ) : (
              <b class={`said${x.empty ? ' is-empty' : ''}`} key={i}>
                {x.text}
              </b>
            )}
          </Fragment>
        );
      })}
    </span>
  );
}

/** Words only, for a run's story and the list. */
export const plain = (parts: Part[]) =>
  parts
    .map((x) => (typeof x === 'string' ? x : x.text))
    .reduce((s, w, i) => (i && !/^[,.;:]/.test(w) ? `${s} ${w}` : s + w), '');

const slot = (text: string, go?: () => void, empty?: boolean): Part => ({ text, go, empty });

// ---- shared pickers ----

/** Asks for a recipe's blank or a value, and stores the answer. */
async function choose<T>(p: Path, title: string, items: Choice<T>[], current?: unknown, others?: (list: Device[]) => Choice[]): Promise<T | undefined> {
  const v = await pick<T>({ kind: 'list', title, items: items as Choice[], current, others });
  if (v !== undefined) edit(p, v);
  return v;
}

const isNum = (i: ValueInfo) => i.type === 'number' || i.type === 'integer';

/** Asks for a literal of the type a value has. */
export async function askLiteral(p: Path, info: ValueInfo | undefined, ref: Node | undefined, title: string): Promise<Expr | undefined> {
  const cur = get(doc.peek(), p) as Node | undefined;
  let v: Expr | undefined;
  if (!info || isNum(info)) {
    const lim = ref ? limitsOf(targetParts({ device: ref.device, part: ref.part } as Target)[0]?.part ?? { id: '', capabilities: [] }, ref.capability, ref.value) : {};
    v = await pick<Expr>({ kind: 'number', title, value: cur?.number, unit: cur?.unit ?? info?.unit, min: lim.min ?? info?.min, max: lim.max ?? info?.max, integer: info?.type === 'integer' });
  } else if (info.type === 'boolean')
    v = await pick<Expr>({ kind: 'list', title, current: cur, items: [true, false].map((b) => ({ label: boolText(ref?.capability ?? '', ref?.value ?? '', b), data: { bool: b } })) });
  else if (info.type === 'enum') v = await pick<Expr>({ kind: 'list', title, current: cur, items: (info.options ?? []).map((o) => ({ label: optionName(o), data: { option: o } })) });
  else if (info.type === 'duration') {
    const d = await pick<string>({ kind: 'duration', title, value: cur?.duration });
    if (d) v = { duration: d } as Expr;
  } else if (info.type === 'time_of_day') {
    const d = await pick<string>({ kind: 'time', title, value: cur?.time_of_day });
    if (d) v = { time_of_day: d } as Expr;
  }
  else {
    const s = await pick<string>({ kind: 'text', title, value: cur?.text });
    if (s !== undefined) v = { text: s };
  }
  if (v !== undefined) edit(p, v);
  return v;
}

async function askDuration(p: Path, title: string, negative = false, asExpr = false) {
  const cur = get(doc.peek(), p);
  const v = await pick<string>({ kind: 'duration', title, value: asExpr ? cur?.duration : cur, negative });
  if (v !== undefined) edit(p, asExpr ? { duration: v } : v);
}

const durationText = (x: unknown) => (typeof x === 'string' ? isoText(x) : x && (x as Node).duration ? isoText((x as Node).duration) : isBlank(x) ? `?${x.blank}` : x && (x as Node).var ? t('ed.variable', { name: (x as Node).var }) : t('ed.choose'));

/** When a webhook's address was last copied, to say so for a moment. */
export const webhookCopied = signal(0);

/** Asks for an expression in the text view's syntax. */
export async function askExpr(p: Path, title: string) {
  const { parseExprText } = await parser();
  const cur = get(doc.peek(), p) as Expr | undefined;
  const v = await pick<string>({
    kind: 'text',
    title,
    multiline: true,
    value: cur && !isEmpty(cur) ? printExpr(cur) : '',
    hint: t('ed.expr_hint'),
    test: (s) => {
      const r = parseExprText(s);
      return 'error' in r ? r.error : null;
    },
  });
  if (v === undefined) return;
  const r = parseExprText(v);
  if ('expr' in r) edit(p, r.expr);
}

/** A remote's learned button: infrared, or a 433 or 315 MHz radio remote's. */
const isRemoteButton = (cap: string | undefined) => cap === 'infrared' || cap === 'radio_button';

/** Learned buttons of one capability, grouped by the device they control. */
function irChoices(cap = 'infrared'): Choice<Target>[] {
  return allParts((pt) => pt.capabilities.some((c) => c.capability === cap)).map(({ device, part }) => ({ label: part.name || part.id, group: device.name, data: { device: device.id, part: part.id } as Target }));
}

/** "Power" and "Living room TV" for an infrared button. */
function irNames(tg: Target | undefined): [string, string] {
  const x = tg as Node | undefined;
  const d = x?.device ? allParts((_, dv) => dv.id === x.device)[0]?.device : undefined;
  const p = d?.parts.find((q) => q.id === x?.part);
  return [p ? p.name || p.id : t('ed.choose'), d?.name ?? ''];
}

/** The value picker for triggers and conditions: values of the home that fit. */
async function askRef(p: Path, test: (i: ValueInfo, cap: string) => boolean = () => true): Promise<ValueRef | undefined> {
  // A ready-made rule says which capability a slot wants (a motion sensor, not any sensor).
  const hint = hints.peek()[pointer(p)];
  const fits = hint ? (i: ValueInfo, cap: string) => cap === hint && test(i, cap) : test;
  return choose<ValueRef>(p, t('ed.which_value'), valueChoices(fits), get(doc.peek(), p), (l) => valueChoices(fits, l));
}

async function askTarget(p: Path, cap?: string, events = false): Promise<Target | undefined> {
  if (isRemoteButton(cap)) return choose<Target>(p, t('ed.which_button'), irChoices(cap), get(doc.peek(), p));
  const items = events
    ? allParts((pt) => pt.capabilities.some((c) => (cap ? c.capability === cap || (cap === 'button' && c.capability === 'push_button') : capabilities.value.get(c.capability)?.events?.length))).map(({ device, part }) => partChoice(device, part))
    : [...partChoices(cap, !cap), ...groupChoices(cap)];
  const inTrigger = (doc.peek().when as Node[] | undefined)?.some((x) => x.kind === 'value_changes' || x.kind === 'event' || (x.kind === 'calendar' && !['busy', 'free', 'day_type'].includes(x.moment)));
  if (inTrigger && level.peek() !== 'simple') items.push({ label: t('ed.the_one_that_fired'), group: t('ed.groups'), data: { trigger: 'part' } as Target });
  return choose<Target>(p, t('ed.which_device'), items, get(doc.peek(), p), events ? undefined : (l) => partChoices(cap, !cap, l));
}

// ---- triggers ----

const COMPARE: Record<string, Key> = { gt: 'ed.rises_above', lt: 'ed.falls_below', ge: 'ed.reaches', le: 'ed.drops_to' };

/** After a value is chosen for a "something changes" trigger: say how it should change. */
export async function settleValueTrigger(p: Path) {
  const tr = get(doc.peek(), p) as Node;
  const info = valueInfo(tr.value);
  if (!info) return;
  if (info.type === 'boolean') edit([...p, 'to'], { bool: true });
  else if (isNum(info)) {
    edit(p, { id: tr.id, kind: 'becomes_true', expr: { op: 'gt', args: [{ value: tr.value }, EMPTY] }, ...(tr.for ? { for: tr.for } : {}) });
    await askLiteral([...p, 'expr', 'args', 1], info, tr.value, refName(tr.value));
  }
}

/**
 * The device's value an expression reads (`{ value: { device, ... } }`). The counts and the names of a group say `value` too,
 * but as the name of the value they look at (`{ count: ..., value: 'open' }`): those read none.
 */
const readOf = (n: Node | undefined): Node | undefined => (n?.value && typeof n.value === 'object' ? (n.value as Node) : undefined);

function compareOf(e: Node | undefined): { op: string; ref: Node; lit: Node } | null {
  if (!e || !COMPARE[e.op] || e.args?.length !== 2) return null;
  const [a, b] = e.args as Node[];
  const ref = readOf(a);
  return ref ? { op: e.op, ref, lit: b! } : null;
}

/** Who a presence trigger is about, with which of them: "someone", "the last person", "a visitor", "Amy or Bo", "the first of Amy and Bo". */
export function whoText(tr: Node): string {
  const which = tr.which === 'first' || tr.which === 'last' ? tr.which : 'each';
  if (tr.who === 'everyone') return t('ed.who_everyone');
  if (tr.who === 'anyone') return t(`ed.who_anyone_${which}` as Key);
  if (tr.who === 'visitors') return t(`ed.who_visitor_${which}` as Key);
  const names = ((tr.who as string[]) ?? []).map(personName);
  if (which === 'each') return listOf(names, 'disjunction');
  return t(which === 'first' ? 'ed.who_first_of' : 'ed.who_last_of', { names: listOf(names) });
}

/** What happens, as a presence trigger says it: "arrives home", "leaves home", "goes to sleep", "wakes up", "arrives at Work", "leaves School". */
export function changeText(tr: Node): string {
  const change = (tr.change as string | undefined) ?? 'arrives';
  if (typeof tr.place === 'string' && tr.place.startsWith('z_') && (change === 'arrives' || change === 'leaves')) {
    const place = zoneName(tr.place) ?? tr.place;
    return t(change === 'arrives' ? 'ed.change_arrives_at' : 'ed.change_leaves_at', { place });
  }
  return t(`ed.change_${change}` as Key);
}

/** The home's place: where presence at home is known. */
const homePlace = () => zones.value?.home?.id ?? placeChoices()[0]?.data;

/** The choices of who a presence trigger is about: residents (first, last, everyone), visitors, a person. */
function whoChoices(): Choice<Node>[] {
  const g = t('ed.who_group_people');
  return [
    { label: t('ed.who_anyone_each'), data: { who: 'anyone' } },
    { label: t('ed.who_anyone_first'), data: { who: 'anyone', which: 'first' } },
    { label: t('ed.who_anyone_last'), data: { who: 'anyone', which: 'last' } },
    { label: t('ed.who_everyone'), data: { who: 'everyone' } },
    { label: t('ed.who_visitor_each'), data: { who: 'visitors' } },
    { label: t('ed.who_visitor_first'), data: { who: 'visitors', which: 'first' } },
    { label: t('ed.who_visitor_last'), data: { who: 'visitors', which: 'last' } },
    ...(people.value ?? []).map((x) => ({ label: x.name, group: g, data: { who: [x.id] } })),
  ];
}

const WORDS_KEY: Record<string, Key> = { contains: 'ed.msg_has_word', starts_with: 'ed.msg_starts_with', equals: 'ed.msg_is_exactly' };

/** A message trigger's words in a sentence: "has the word “good night” or “night”", "starts with …", "is exactly …", or "anything". */
export function wordsText(w: Node | undefined): string {
  const k = w ? Object.keys(WORDS_KEY).find((x) => Array.isArray(w[x])) : undefined;
  if (!k) return t('ed.msg_any_words');
  return t(WORDS_KEY[k]!, { words: listOf((w![k] as string[]).map((x) => t('ed.quote', { text: x })), 'disjunction') });
}

export function triggerParts(tr: Node, p: Path): Part[] {
  const out: Part[] = [];
  switch (tr.kind) {
    case 'best_hours': {
      const more = async (k: string) => (await import('./more-steps')).changeBest(p, k);
      const ref = { device: tr.device, part: 'now', capability: tr.capability, value: tr.value } as ValueRef;
      out.push(
        t('ed.best_at_start'),
        slot(t(tr.in_a_row ? 'ed.best_n_row' : 'ed.best_n', { count: tr.hours }), () => more('hours')),
        slot(t(tr.pick === 'highest' ? 'ed.best_highest' : 'ed.best_lowest'), () => more('pick')),
        t('ed.best_of'),
        slot(tr.device ? refName(ref) : t('ed.choose'), () => more('device'), !tr.device),
        slot(tr.from ? t('ed.best_from_until', { from: tr.from, until: tr.until }) : t('ed.best_until', { until: tr.until }), () => more('until')),
      );
      break;
    }
    case 'value_changes': {
      const info = valueInfo(tr.value);
      const ref = tr.value as Node;
      const any = (tr.value as Node)?.place;
      out.push(t('ed.when'), slot(refLabel(tr.value), async () => (any ? (await import('./more-steps')).askGroupValue(p) : (await askRef([...p, 'value'], (i) => !tr.to || ('bool' in tr.to ? i.type === 'boolean' : true))) && settleValueTrigger(p)), isEmpty(tr.value)));
      if (isEmpty(tr.value)) break;
      const verb = tr.to ? t('ed.becomes', { value: literalText(tr.to, info, ref?.capability, ref?.value) }) : tr.from ? t('ed.changes_from', { value: literalText(tr.from, info, ref?.capability, ref?.value) }) : t('ed.changes');
      out.push(
        slot(verb, async () => {
          const items: Choice[] = [{ label: t('ed.changes'), data: 'any' }];
          if (info?.type === 'boolean') for (const b of [true, false]) items.unshift({ label: t('ed.becomes', { value: boolText(ref.capability, ref.value, b) }), data: { bool: b } });
          if (info?.type === 'enum') for (const o of info.options ?? []) items.push({ label: t('ed.becomes', { value: optionName(o) }), data: { option: o } });
          if (info && isNum(info) && !any) for (const op of Object.keys(COMPARE)) items.push({ label: t(COMPARE[op]!, { value: '…' }), data: op });
          const v = await pick<unknown>({ kind: 'list', title: refName(tr.value), items, current: tr.to });
          if (v === undefined) return;
          if (v === 'any') edit(p, { ...tr, to: undefined, from: undefined });
          else if (typeof v === 'string') {
            edit(p, { id: tr.id, kind: 'becomes_true', expr: { op: v, args: [{ value: tr.value }, EMPTY] }, ...(tr.for ? { for: tr.for } : {}) });
            await askLiteral([...p, 'expr', 'args', 1], info, ref, refName(tr.value));
          } else edit([...p, 'to'], v);
        }),
      );
      break;
    }
    case 'becomes_true': {
      // When quiet hours begin, or end.
      const quiet = quietOf(tr.expr as Node);
      if (quiet !== undefined) {
        out.push(
          slot(t(quiet ? 'ed.when_quiet_begins' : 'ed.when_quiet_ends'), async () => {
            const v = await pick<boolean>({ kind: 'list', title: t('ed.add_trigger_quiet'), items: [{ label: t('ed.when_quiet_begins'), data: true }, { label: t('ed.when_quiet_ends'), data: false }], current: quiet });
            if (v !== undefined) edit([...p, 'expr'], v ? { fn: 'quiet_hours' } : { op: 'not', args: [{ fn: 'quiet_hours' }] });
          }),
        );
        break;
      }
      const c = compareOf(tr.expr);
      if (c) {
        const info = valueInfo(c.ref as ValueRef);
        out.push(
          t('ed.when'),
          slot(refName(c.ref as ValueRef), () => askRef([...p, 'expr', 'args', 0, 'value'], (i) => isNum(i))),
          slot(t(COMPARE[c.op]!, { value: '' }).trim(), async () => {
            const v = await pick<string>({ kind: 'list', title: refName(c.ref as ValueRef), items: Object.keys(COMPARE).map((op) => ({ label: t(COMPARE[op]!, { value: '…' }), data: op })), current: c.op });
            if (v) edit([...p, 'expr', 'op'], v);
          }),
          slot(literalText(c.lit as Expr, info), () => askLiteral([...p, 'expr', 'args', 1], info, c.ref, refName(c.ref as ValueRef)), isEmpty(c.lit)),
        );
      } else out.push(t('ed.when'), slot(isEmpty(tr.expr) ? t('ed.choose') : printExpr(tr.expr), () => askExpr([...p, 'expr'], t('ed.condition')), isEmpty(tr.expr)), t('ed.becomes_true'));
      break;
    }
    case 'event': {
      const tg = tr.target as Target;
      if (tr.capability === 'infrared') {
        const [button, device] = irNames(tg);
        out.push(t('ed.when'), slot(device ? t('ed.ir_button_of', { device, button }) : button, () => askTarget([...p, 'target'], 'infrared'), isEmpty(tg)), t('ed.ir_seen'));
        break;
      }
      // The events the chosen part can send, from every capability it has.
      const evs = () => {
        const caps = targetParts(get(doc.peek(), [...p, 'target'])).flatMap(({ part }) => part.capabilities.map((c) => c.capability));
        return [...new Set(caps.length ? caps : [tr.capability || 'button'])].flatMap((c) => (capabilities.value.get(c)?.events ?? []).map((e) => [c, e.id] as [string, string]));
      };
      const pickEvent = async () => {
        const v = await pick<[string, string]>({ kind: 'list', title: t('ed.what_happens'), items: evs().map(([c, e]) => ({ label: eventName(c, e), sub: capName(c), data: [c, e] })), current: [tr.capability, tr.event] });
        if (v) edit(p, { ...get(doc.peek(), p), capability: v[0], event: v[1], data: v[1] === 'multi_pressed' ? { count: { number: 2 } } : undefined });
      };
      out.push(
        t('ed.when'),
        slot(targetName(tg), async () => {
          if (!(await askTarget([...p, 'target'], tr.capability || undefined, true))) return;
          const list = evs();
          if (!list.some(([c, e]) => c === tr.capability && e === tr.event)) {
            if (list.length === 1) edit(p, { ...get(doc.peek(), p), capability: list[0]![0], event: list[0]![1] });
            else await pickEvent();
          }
        }, isEmpty(tg)),
      );
      if (!isEmpty(tg) || tr.event)
        out.push(slot(tr.event ? eventName(tr.capability || 'button', tr.event === 'multi_pressed' ? 'pressed' : tr.event).toLowerCase() : t('ed.choose'), pickEvent, !tr.event));
      if (tr.event === 'multi_pressed' && tr.data?.count)
        out.push(slot(t('ed.times', { count: (tr.data.count as Node).number ?? 2 }), async () => {
          const v = await pick<Node>({ kind: 'number', title: t('arg.count'), value: (tr.data.count as Node).number, min: 2, max: 10, integer: true });
          if (v) edit([...p, 'data', 'count'], { number: v.number });
        }));
      break;
    }
    case 'time':
      out.push(
        t('ed.at'),
        slot(typeof tr.at === 'string' ? literalText({ time_of_day: tr.at }) : refName(tr.at), async () => {
          const r = await pick<ValueRef | ''>({ kind: 'list', title: t('ed.at_time'), current: tr.at, items: [{ label: t('ed.at_written'), data: '' }, ...valueChoices((i) => i.type === 'time_of_day' || i.type === 'instant')] });
          const v = r === '' ? await pick<string>({ kind: 'time', title: t('ed.at_time'), value: typeof tr.at === 'string' ? tr.at : '07:00' }) : r;
          if (v) edit([...p, 'at'], v);
        }),
        slot(daysText(tr.days), async () => {
          const v = await pick<string[]>({ kind: 'days', title: t('ed.which_days'), value: tr.days, types: true });
          if (v) edit([...p, 'days'], v.length ? v : undefined);
        }),
      );
      break;
    case 'sun': {
      const off = tr.offset as string | undefined;
      const secs = off ? (off.startsWith('-') ? -1 : 1) : 0;
      out.push(
        t('ed.at_sun'),
        slot(off ? t(secs < 0 ? 'ed.offset_before' : 'ed.offset_after', { time: isoText(off.replace('-', '')) }) : t('ed.exactly'), () => askDuration([...p, 'offset'], t('ed.offset'), true)),
        slot(t(`ed.sun_${tr.event}` as Key), async () => {
          const v = await pick<string>({ kind: 'list', title: t('ed.add_trigger_sun'), items: ['sunrise', 'sunset', 'dawn', 'dusk'].map((e) => ({ label: t(`ed.sun_${e}` as Key), data: e })), current: tr.event });
          if (v) edit([...p, 'event'], v);
        }),
      );
      break;
    }
    case 'presence': {
      const which = tr.which === 'first' || tr.which === 'last' ? (tr.which as 'first' | 'last') : undefined;
      out.push(
        t('ed.when'),
        slot(whoText(tr), async () => {
          const v = await pick<Node>({ kind: 'list', title: t('ed.who'), items: whoChoices(), current: { who: tr.who, ...(which ? { which } : {}) } });
          if (!v) return;
          const next: Node = { ...tr, who: v.who };
          if (v.which) next.which = v.which;
          else delete next.which;
          if (v.who === 'everyone' && (tr.change === 'falls_asleep' || tr.change === 'wakes_up')) next.change = 'arrives';
          edit(p, next);
        }),
        slot(changeText(tr), async () => {
          const changes = tr.who === 'everyone' ? ['arrives', 'leaves'] : ['arrives', 'leaves', 'falls_asleep', 'wakes_up'];
          const home = homePlace() ?? tr.place;
          // At home, or at one of the home's places on the map.
          const items: Choice<string>[] = [
            ...changes.map((c) => ({ label: t(`ed.change_${c}` as Key), data: `${c}|${home}` })),
            ...(zones.value?.zones ?? []).flatMap((z) =>
              (['arrives', 'leaves'] as const).map((c) => ({ label: t(c === 'arrives' ? 'ed.change_arrives_at' : 'ed.change_leaves_at', { place: z.name }), data: `${c}|${z.id}`, group: t('ed.group_places') })),
            ),
          ];
          const v = await pick<string>({ kind: 'list', title: t('ed.what_happens'), items, current: `${tr.change}|${tr.place}` });
          if (!v) return;
          const [change, place] = v.split('|');
          edit(p, { ...get(doc.peek(), p), change, place });
        }),
      );
      // Presence is known at the home: its place is asked for only while it is missing.
      if (!tr.place) out.push(t('ed.at_place'), slot(t('ed.choose'), () => choose([...p, 'place'], t('ed.where'), placeChoices(), tr.place), true));
      break;
    }
    case 'home_mode': {
      // "When the home's mode changes [from any mode] [to Away]".
      const ask = async (key: 'from' | 'to') => {
        const items = [{ label: t('ed.mode_any'), data: '' }, ...HOME_MODES.filter((m) => m !== tr[key === 'from' ? 'to' : 'from']).map((m) => ({ label: modeName(m), data: m }))];
        const v = await pick<string>({ kind: 'list', title: t(key === 'from' ? 'ed.mode_from_title' : 'ed.mode_to_title'), items, current: tr[key] ?? '' });
        if (v === undefined) return;
        const next: Node = { ...tr };
        if (v) next[key] = v;
        else delete next[key];
        edit(p, next);
      };
      out.push(
        t('ed.when_mode'),
        slot(tr.from ? t('ed.mode_from', { mode: modeName(tr.from) }) : t('ed.mode_from_any'), () => void ask('from')),
        slot(tr.to ? t('ed.mode_to', { mode: modeName(tr.to) }) : t('ed.mode_to_any'), () => void ask('to')),
      );
      break;
    }
    case 'system': {
      out.push(
        t('ed.when'),
        slot(t(`ed.system_${tr.event}` as Key), async () => {
          const v = await pick<string>({
            kind: 'list',
            title: t('ed.add_trigger_system'),
            items: ['started', 'module_failed', 'module_recovered', 'device_unavailable', 'device_available', 'device_left'].map((e) => ({ label: t(`ed.system_${e}` as Key), data: e })),
            current: tr.event,
          });
          if (v) edit(p, { id: tr.id, kind: 'system', event: v });
        }),
      );
      if (tr.event?.startsWith('module'))
        out.push(slot(tr.module ? ((m) => (m ? moduleName(m) : tr.module!))((modules.value ?? []).find((m) => m.id === tr.module)) : t('ed.any_module'), () => choose([...p, 'module'], t('ed.which_module'), (modules.value ?? []).map((m) => ({ label: moduleName(m), data: m.id })), tr.module)));
      if (tr.event?.startsWith('device'))
        out.push(slot(tr.device ? targetName({ device: tr.device, part: '' } as Target).split(' ·')[0]! : t('ed.any_device'), async () => {
          const v = await pick<Node>({ kind: 'list', title: t('ed.which_device'), items: partChoices() as Choice[], current: { device: tr.device } });
          if (v) edit([...p, 'device'], v.device);
        }));
      break;
    }
    case 'message': {
      // "When [someone] writes [has the word …] to Home in [Family]": "to Home" is left out where the home hears everything written there.
      out.push(
        t('ed.when'),
        slot((tr.from as string[] | undefined)?.length ? whoList(tr.from) : t('ed.msg_someone'), async () => (await chatSteps()).askWho(p, 'from')),
        t('ed.msg_writes'),
        slot(wordsText(tr.words), async () => (await chatSteps()).askWords(p)),
      );
      if (convOf(tr.in)?.hears !== 'everything') out.push(t('ed.msg_to_home'));
      out.push(t('ed.msg_in'), slot(convName(tr.in), async () => void (await chatSteps()).askConv(p, 'in'), !tr.in));
      if (typeof tr.with_picture === 'boolean') out.push(slot(t(tr.with_picture ? 'ed.msg_with_picture' : 'ed.msg_without_picture'), async () => (await chatSteps()).askWithPicture(p)));
      break;
    }
    case 'calendar':
      out.push(...(calPart()?.calTrigger(tr, p) ?? [t('ed.add_trigger_calendar')]));
      break;
    case 'webhook': {
      // The core keeps the address, which is its secret, from whoever may not change automations.
      if (tr.webhook === 'hidden') {
        out.push(t('ed.add_trigger_webhook'));
        break;
      }
      const path = `/api/v1/webhooks/${tr.webhook}`;
      out.push(
        t('ed.when_webhook'),
        slot(path, async () => {
          // Copied: said beside the address; else the browser did not allow it, and the address stays on the screen.
          if (await copyText(location.origin + path)) webhookCopied.value = Date.now();
          else sayCopyRefused();
        }),
      );
      if (webhookCopied.value && Date.now() - webhookCopied.value < 3000) out.push(`(${t('ed.copied')})`);
      break;
    }
  }
  if (tr.for !== undefined) out.push(t('ed.for_at_least'), slot(durationText(tr.for), () => askDuration([...p, 'for'], t('ed.for_at_least'))));
  return out;
}

// ---- conditions ----

/** A presence condition in words: "someone is home", "no visitor is here", "Amy is asleep", "Amy is at Work". */
function presenceText(fn: string, neg: boolean, person?: string, place?: string): string {
  const name = person ? personName(person) : '';
  switch (fn) {
    case 'person_at': {
      const where = (place && zoneName(place)) ?? place ?? '';
      return t(neg ? 'ed.person_not_at' : 'ed.person_at', { name, place: where });
    }
    case 'anyone_home':
      return t(neg ? 'ed.no_one_home' : 'ed.someone_home');
    case 'everyone_away':
      return t(neg ? 'ed.someone_home' : 'ed.everyone_away');
    case 'everyone_home':
      return t(neg ? 'ed.not_everyone_home' : 'ed.everyone_home');
    case 'everyone_asleep':
      return t(neg ? 'ed.not_everyone_asleep' : 'ed.everyone_asleep');
    case 'visitors_home':
      return t(neg ? 'ed.no_visitors' : 'ed.visitors_home');
    case 'on_holiday':
      return t(neg ? 'ed.not_on_holiday' : 'ed.on_holiday');
    case 'person_asleep':
      return t(neg ? 'ed.person_awake' : 'ed.person_asleep', { name });
    default:
      return t(neg ? 'ed.person_away' : 'ed.person_home', { name });
  }
}

/** The functions a presence condition reads (`people_home` is a number, compared as an expression). */
const PRESENCE_FNS = ['anyone_home', 'everyone_away', 'everyone_home', 'everyone_asleep', 'person_home', 'person_asleep', 'person_at', 'visitors_home', 'on_holiday'];

export type CondKind = 'started_by' | 'compare' | 'between' | 'sun' | 'time' | 'weekday' | 'day' | 'presence' | 'mode' | 'quiet' | 'unchanged' | 'group' | 'text' | 'expr';

/** The day types a condition asks of today (rules.md, "Day types"): a workday, a public holiday, a school day. */
const DAY_FNS = ['is_workday', 'public_holiday', 'school_day'] as const;

/** A condition on the home's mode: `home_mode() == away` or `!=`; none for anything else. */
export function modeOf(e: Node | undefined): { mode: string; not: boolean } | undefined {
  const a = (e?.args ?? []) as Node[];
  if ((e?.op === 'eq' || e?.op === 'ne') && a[0]?.fn === 'home_mode' && typeof a[1]?.option === 'string') return { mode: a[1].option, not: e.op === 'ne' };
  return undefined;
}

const TEXT_OPS = ['contains', 'starts_with', 'ends_with'];

/** Whether an expression says quiet hours are on (true) or not (false); none for anything else. */
export function quietOf(e: Node | undefined): boolean | undefined {
  if (e?.fn === 'quiet_hours') return true;
  if (e?.op === 'not' && (e.args as Node[] | undefined)?.[0]?.fn === 'quiet_hours') return false;
  return undefined;
}

export function condKind(e: Node | undefined): CondKind {
  if (!e || isEmpty(e)) return 'expr';
  const a = (e.args ?? []) as Node[];
  if (e.op === 'and' || e.op === 'or') return 'group';
  if (modeOf(e)) return 'mode';
  if (['eq', 'ne', 'lt', 'le', 'gt', 'ge'].includes(e.op) && readOf(a[0]) && a.length === 2) return 'compare';
  if (e.op === 'between' && readOf(a[0])) return 'between';
  const inner = e.op === 'not' ? a[0] : e;
  if (inner?.fn === 'sun_is_up') return 'sun';
  if (inner?.fn === 'is_weekday') return 'weekday';
  if (DAY_FNS.includes(inner?.fn) && ((inner?.args as Node[] | undefined) ?? []).length <= 1) return 'day';
  if (inner?.fn === 'quiet_hours') return 'quiet';
  if (PRESENCE_FNS.includes(inner?.fn)) return 'presence';
  if (e.fn === 'in_time_range') return 'time';
  if (e.op === 'eq' && a[0]?.trigger === 'id' && a[1]?.text !== undefined) return 'started_by';
  if (e.op === 'ge' && a[0]?.about === 'unchanged_for') return 'unchanged';
  if (inner && TEXT_OPS.includes(inner.op) && (inner.args as Node[] | undefined)?.length === 2 && typeof (inner.args as Node[])[1]?.text === 'string') return 'text';
  return 'expr';
}

export const COND_KINDS: { kind: string; label: Key; advanced?: boolean }[] = [
  { kind: 'compare', label: 'ed.add_cond_value' },
  { kind: 'sun', label: 'ed.add_cond_sun' },
  { kind: 'time', label: 'ed.add_cond_time' },
  { kind: 'weekday', label: 'ed.add_cond_weekday' },
  { kind: 'day', label: 'ed.add_cond_day' },
  { kind: 'presence', label: 'ed.add_cond_presence' },
  { kind: 'mode', label: 'ed.add_cond_mode' },
  { kind: 'quiet', label: 'ed.add_cond_quiet' },
  { kind: 'unchanged', label: 'ed.add_cond_unchanged' },
  { kind: 'text', label: 'ed.add_cond_text' },
  { kind: 'group', label: 'ed.add_cond_group' },
  { kind: 'started_by', label: 'ed.add_cond_started_by', advanced: true },
  { kind: 'expr', label: 'ed.add_cond_expr', advanced: true },
];

export function newCondition(kind: string): Expr {
  switch (kind) {
    case 'compare':
      return { op: 'eq', args: [{ value: EMPTY }, EMPTY] } as Expr;
    case 'sun':
      return { op: 'not', args: [{ fn: 'sun_is_up' }] } as Expr;
    case 'time':
      return { fn: 'in_time_range', args: [{ time_of_day: '22:00' }, { time_of_day: '06:00' }] } as Expr;
    case 'weekday':
      return { fn: 'is_weekday' } as Expr;
    case 'day':
      return { fn: 'is_workday', args: [{ fn: 'now' }] } as Expr;
    case 'presence':
      return { fn: 'anyone_home' } as Expr;
    case 'quiet':
      return { fn: 'quiet_hours' } as Expr;
    case 'mode':
      return { op: 'eq', args: [{ fn: 'home_mode' }, { option: 'away' }] } as Expr;
    case 'unchanged':
      return { op: 'ge', args: [{ about: 'unchanged_for', of: EMPTY }, { duration: 'PT10M' }] } as Expr;
    case 'group':
      return { op: 'or', args: [] } as Expr;
    case 'text':
      return { op: 'contains', args: [{ trigger: 'item' }, { text: '' }] } as Expr;
    case 'started_by':
      return { op: 'eq', args: [{ trigger: 'id' }, { text: ((doc.peek().when as Node[]) ?? [])[0]?.id ?? '' }] } as Expr;
    default:
      return EMPTY as Expr;
  }
}

const OPS_NUM = ['gt', 'lt', 'ge', 'le', 'eq', 'ne', 'between'];
const OPS_EQ = ['eq', 'ne'];

/** After a value is chosen for a comparison: the literal of its type. */
export async function settleCompare(p: Path) {
  const e = get(doc.peek(), p) as Node;
  const ref = (e.args as Node[])[0]!.value;
  const info = valueInfo(ref);
  if (!info) return;
  if (info.type === 'boolean') edit([...p, 'args', 1], { bool: true });
  else {
    if (isNum(info)) edit([...p, 'op'], 'gt');
    await askLiteral([...p, 'args', 1], info, ref, refName(ref));
  }
}

/** What a text condition reads: the item, a variable, a device's text, or the names of a group. */
function operandText(n: Node | undefined): string {
  if (!n || isEmpty(n)) return t('ed.choose');
  if (n.trigger === 'item') return t('ed.the_item');
  if (n.trigger === 'text') return t('ed.chat_fact_text');
  if (n.trigger === 'device') return t('ed.the_one_that_fired');
  if (readOf(n)) return refName(n.value);
  if (n.var) return t('ed.variable', { name: n.var });
  if ((n.op === 'lower' || n.op === 'upper') && Array.isArray(n.args)) return operandText((n.args as Node[])[0]);
  return printExpr(n as Expr);
}

/** The text a text condition looks in. */
async function askTextSubject(p: Path) {
  const items: Choice<Expr>[] = [
    // What someone wrote may be compared anywhere: a comparison passes none of it on.
    ...(messageTriggers(doc.peek()).length ? [{ label: t('ed.chat_fact_text'), data: { trigger: 'text' } as Expr }] : []),
    { label: t('ed.the_item'), data: { trigger: 'item' } as Expr },
    ...variables.peek().map((v) => ({ label: t('ed.variable', { name: v }), data: { var: v } as Expr })),
    ...valueChoices((info) => info.type === 'text').map((c) => ({ label: c.group ? `${c.group} · ${c.label}` : c.label, data: { value: c.data } as Expr })),
  ];
  return choose(p, t('ed.text_in'), items, get(doc.peek(), p));
}

export function condParts(e: Node, p: Path): Part[] {
  const a = (e.args ?? []) as Node[];
  switch (condKind(e)) {
    case 'text': {
      const neg = e.op === 'not';
      const x = (neg ? a[0] : e) as Node;
      const xa = x.args as Node[];
      const ip: Path = neg ? [...p, 'args', 0] : p;
      const key = neg ? 'not_contains' : (x.op as string);
      const ops = ['contains', 'not_contains', 'starts_with', 'ends_with'];
      return [
        slot(operandText(xa[0]), () => askTextSubject([...ip, 'args', 0]), isEmpty(xa[0])),
        slot(t(`ed.text_${key}` as Key), async () => {
          const v = await pick<string>({ kind: 'list', title: operandText(xa[0]), items: ops.map((o) => ({ label: t(`ed.text_${o}` as Key), data: o })), current: key });
          if (!v) return;
          const inner = { op: v === 'not_contains' ? 'contains' : v, args: xa };
          edit(p, v === 'not_contains' ? { op: 'not', args: [inner] } : inner);
        }),
        slot(xa[1]?.text ? t('ed.quote', { text: xa[1].text }) : t('ed.which_text'), () => askLiteral([...ip, 'args', 1], { type: 'text' }, undefined, operandText(xa[0])), !xa[1]?.text),
      ];
    }
    case 'compare':
    case 'between': {
      const ref = a[0]!.value as Node;
      const info = valueInfo(ref as ValueRef);
      const out: Part[] = [slot(refLabel(ref as ValueRef), async () => (await askRef([...p, 'args', 0, 'value'])) && settleCompare(p), isEmpty(ref))];
      if (isEmpty(ref)) return out;
      const ops = info && (isNum(info) || info.type === 'time_of_day') ? OPS_NUM : info?.type === 'boolean' ? [] : OPS_EQ;
      const opWord = (op: string) => t(`ed.op_${op}` as Key);
      if (ops.length)
        out.push(
          slot(opWord(e.op), async () => {
            const v = await pick<string>({ kind: 'list', title: refName(ref as ValueRef), items: ops.map((op) => ({ label: opWord(op), data: op })), current: e.op });
            if (!v) return;
            if (v === 'between') edit(p, { op: 'between', args: [a[0], a[1] ?? EMPTY, EMPTY] });
            else edit(p, { op: v, args: [a[0], a[1] ?? EMPTY] });
          }),
        );
      else out.push(t('ed.is'));
      out.push(slot(literalText(a[1] as Expr, info, ref?.capability, ref?.value), () => askLiteral([...p, 'args', 1], info, ref, refName(ref as ValueRef)), isEmpty(a[1])));
      if (e.op === 'between') out.push(t('ed.and'), slot(literalText(a[2] as Expr, info), () => askLiteral([...p, 'args', 2], info, ref, refName(ref as ValueRef)), isEmpty(a[2])));
      return out;
    }
    case 'quiet': {
      const off = e.op === 'not';
      return [
        slot(t(off ? 'ed.not_quiet_hours' : 'ed.quiet_hours'), async () => {
          const v = await pick<boolean>({ kind: 'list', title: t('ed.add_cond_quiet'), items: [{ label: t('ed.quiet_hours'), data: false }, { label: t('ed.not_quiet_hours'), data: true }], current: off });
          if (v !== undefined) edit(p, v ? { op: 'not', args: [{ fn: 'quiet_hours' }] } : { fn: 'quiet_hours' });
        }),
      ];
    }
    case 'sun': {
      const dark = e.op === 'not';
      return [
        t('ed.it_is'),
        slot(t(dark ? 'ed.dark' : 'ed.light'), async () => {
          const v = await pick<boolean>({ kind: 'list', title: t('ed.add_cond_sun'), items: [{ label: t('ed.dark'), data: true }, { label: t('ed.light'), data: false }], current: dark });
          if (v !== undefined) edit(p, v ? { op: 'not', args: [{ fn: 'sun_is_up' }] } : { fn: 'sun_is_up' });
        }),
      ];
    }
    case 'weekday': {
      const weekend = e.op === 'not';
      return [
        t('ed.it_is'),
        slot(t(weekend ? 'ed.weekend_day' : 'ed.weekday'), async () => {
          const v = await pick<boolean>({ kind: 'list', title: t('ed.add_cond_weekday'), items: [{ label: t('ed.weekday'), data: false }, { label: t('ed.weekend_day'), data: true }], current: weekend });
          if (v !== undefined) edit(p, v ? { op: 'not', args: [{ fn: 'is_weekday' }] } : { fn: 'is_weekday' });
        }),
      ];
    }
    case 'day': {
      const neg = e.op === 'not';
      const fn = ((neg ? a[0] : e) as Node).fn as (typeof DAY_FNS)[number];
      const word = (f: string, not: boolean) => t(`ed.day_${not ? 'not_' : ''}${f}` as Key);
      return [
        t('ed.today_is'),
        slot(word(fn, neg), async () => {
          const items = DAY_FNS.flatMap((f) => [false, true].map((not) => ({ label: word(f, not), data: `${not ? '!' : ''}${f}` })));
          const v = await pick<string>({ kind: 'list', title: t('ed.add_cond_day'), items, current: `${neg ? '!' : ''}${fn}` });
          if (!v) return;
          const x = { fn: v.replace('!', ''), args: [{ fn: 'now' }] };
          edit(p, v.startsWith('!') ? { op: 'not', args: [x] } : x);
        }),
      ];
    }
    case 'mode': {
      const m = modeOf(e)!;
      return [
        slot(t(m.not ? 'ed.mode_is_not' : 'ed.mode_is'), () => edit([...p, 'op'], m.not ? 'eq' : 'ne')),
        slot(modeName(m.mode), () => choose([...p, 'args', 1], t('ed.add_cond_mode'), HOME_MODES.map((x) => ({ label: modeName(x), data: { option: x } })), a[1])),
      ];
    }
    case 'presence': {
      const inner = (e.op === 'not' ? a[0] : e) as Node;
      const neg = e.op === 'not';
      const person = (inner.args?.[0] as Node | undefined)?.person as string | undefined;
      const place = (inner.args?.[1] as Node | undefined)?.place as string | undefined;
      return [
        slot(presenceText(inner.fn, neg, person, place), async () => {
          const one = (fn: string, not = false, who?: string, where?: string): Choice<Expr> => {
            const x = (who ? { fn, args: where ? [{ person: who }, { place: where }] : [{ person: who }] } : { fn }) as Expr;
            return { label: presenceText(fn, not, who, where), data: (not ? { op: 'not', args: [x] } : x) as Expr };
          };
          const g = t('ed.who_group_people');
          const items: Choice<Expr>[] = [
            one('anyone_home'),
            one('everyone_away'),
            one('everyone_home'),
            one('everyone_asleep'),
            one('visitors_home'),
            one('visitors_home', true),
            one('on_holiday'),
            one('on_holiday', true),
            ...(people.value ?? []).flatMap((x) => [one('person_home', false, x.id), one('person_home', true, x.id), one('person_asleep', false, x.id)].map((c) => ({ ...c, group: g }))),
            ...(people.value ?? []).flatMap((x) => (zones.value?.zones ?? []).flatMap((z) => [one('person_at', false, x.id, z.id), one('person_at', true, x.id, z.id)]).map((c) => ({ ...c, group: t('ed.group_places') }))),
          ];
          await choose(p, t('ed.add_cond_presence'), items, e);
        }),
      ];
    }
    case 'time':
      return [
        t('ed.time_between'),
        slot(literalText(a[0] as Expr), async () => {
          const v = await pick<string>({ kind: 'time', title: t('ed.from'), value: (a[0] as Node)?.time_of_day });
          if (v) edit([...p, 'args', 0], { time_of_day: v });
        }),
        t('ed.and'),
        slot(literalText(a[1] as Expr), async () => {
          const v = await pick<string>({ kind: 'time', title: t('ed.time_to'), value: (a[1] as Node)?.time_of_day });
          if (v) edit([...p, 'args', 1], { time_of_day: v });
        }),
      ];
    case 'started_by': {
      const list = (doc.peek().when as Node[]) ?? [];
      const cur = list.find((x) => x.id === a[1]!.text);
      return [
        t('ed.started_by'),
        slot(cur ? plain(triggerParts(cur, [])) : a[1]!.text, () =>
          choose([...p, 'args', 1], t('ed.started_by'), list.map((x) => ({ label: plain(triggerParts(x, [])), data: { text: x.id } })), a[1]),
        ),
      ];
    }
    case 'unchanged': {
      const ref = a[0]!.of;
      return [slot(refName(ref), () => askRef([...p, 'args', 0, 'of']), isEmpty(ref)), t('ed.unchanged_for'), slot(durationText(a[1]), () => askDuration([...p, 'args', 1], t('ed.unchanged_for'), false, true))];
    }
    default:
      return [slot(isEmpty(e) ? t('ed.choose') : printExpr(e as Expr), () => askExpr(p, t('ed.condition')), isEmpty(e))];
  }
}

// ---- steps ----

/** Whether a command opens something (unlocks, disarms, opens a garage door or a gate) in a rule an arrival starts: the core asks the arriving person first. */
function opensAfterArrival(s: Node): boolean {
  const opens = (s.capability === 'lock' && s.command === 'unlock') || (s.capability === 'alarm_panel' && s.command === 'disarm') || (s.capability === 'window_covering' && (s.command === 'open' || s.command === 'set_position'));
  return opens && ((doc.peek().when as Node[] | undefined) ?? []).some((x) => x.kind === 'presence' && x.change === 'arrives');
}

/** Arguments of a command, as the catalogue declares them. */
export function argsOf(cap: string, cmd: string) {
  return capabilities.value.get(cap)?.commands?.find((c) => c.id === cmd)?.args ?? [];
}

/** Asks which command, from those the target can do, and fills its required arguments. */
export async function askCommand(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const caps = targetCaps(s.target);
  const items: Choice<[string, string]>[] = [];
  const parts = targetParts(s.target);
  const part = parts[0]?.part;
  // A command behind a feature only where a part the step names has it (a blind's set_tilt, a player's play_url).
  const takes = (cap: string, f: string | undefined) => !f || !parts.length || parts.some(({ part: x }) => x.capabilities.some((c) => c.capability === cap && !!c.features?.includes(f)));
  for (const c of caps) for (const cmd of commandsOf(c)) if (takes(c, cmd.feature)) items.push({ label: commandLabel(c, cmd.id), data: [c, cmd.id] });
  const v = items.length === 1 ? items[0]!.data : await pick<[string, string]>({ kind: 'list', title: t('ed.what_to_do'), items: items as Choice[], current: [s.capability, s.command], empty: t('ed.choose_device_first') });
  if (!v) return;
  const args: Record<string, unknown> = {};
  const own = part ? valuesOfPart(part, v[0]) : [];
  const want = argsOf(v[0], v[1]).filter((a, _, all) => a.required || (!all.some((x) => x.required) && own.includes(a.id)));
  for (const a of want) args[a.id] = s.args?.[a.id] ?? EMPTY;
  edit(p, { ...s, capability: v[0], command: v[1], args: Object.keys(args).length ? args : undefined });
  for (const a of want) await askArg(p, a.id);
}

/** Asks for one argument of a command, of its type and within the target's limits. */
export async function askArg(p: Path, arg: string) {
  const s = get(doc.peek(), p) as Node;
  const def = argsOf(s.capability, s.command).find((a) => a.id === arg);
  if (!def) return;
  const ap = [...p, 'args', arg];
  const part = targetParts(s.target)[0]?.part;
  const title = `${commandLabel(s.capability, s.command).replace(/:\s*$/, '')}: ${t(`arg.${arg}` as Key)}`;
  if (def.type === 'duration') return askDuration(ap, title, false, true);
  if (def.type === 'instant') return askExpr(ap, title);
  // A player's address may be a radio station's (station.ts, loaded when asked).
  if (s.command === 'play_url' && (await (await import('./station')).askStation(p, title))) return;
  if (def.type === 'text') return askTextWithValues(ap, title, (typeof def.max === 'number' ? def.max : 0) > 120);
  if (def.type === 'time_of_day') return askLiteral(ap, { type: def.type }, undefined, title);
  if (def.type === 'boolean') return choose(ap, title, [true, false].map((b) => ({ label: t(b ? 'common.yes' : 'common.no'), data: { bool: b } })), s.args?.[arg]);
  if (def.type === 'enum') {
    const opts = def.options ?? (part ? limitsOf(part, s.capability, s.capability === 'stored_scenes' ? 'current' : arg).options : undefined) ?? [];
    return choose(ap, title, opts.map((o) => ({ label: optionName(o, s.capability), data: { option: o } })), s.args?.[arg]);
  }
  if (def.type === 'color') {
    const colours: [string, number, number][] = [
      ['red', 0, 100],
      ['orange', 25, 100],
      ['yellow', 50, 100],
      ['green', 120, 90],
      ['cyan', 180, 90],
      ['blue', 220, 100],
      ['purple', 270, 90],
      ['pink', 320, 80],
      ['white', 0, 0],
    ];
    return choose(ap, title, colours.map(([n, h, sat]) => ({ label: t(`colour.${n}` as Key), data: { color: { hs: [h, sat] } } })), s.args?.[arg]);
  }
  const lim = part ? limitsOf(part, s.capability, arg) : {};
  const cur = s.args?.[arg] as Node | undefined;
  if (cur && !isEmpty(cur) && typeof cur.number !== 'number') return askExpr(ap, title);
  const v = await pick<Expr>({
    kind: 'number',
    title,
    value: cur?.number,
    unit: cur?.unit ?? def.unit,
    min: lim.min ?? def.min,
    max: lim.max ?? (typeof def.max === 'number' ? def.max : undefined),
    more: { label: t('ed.use_calculation'), run: () => void askExpr(ap, title) },
  });
  if (v) edit(ap, v);
}

function argText(cap: string, cmd: string, arg: string, v: unknown): string {
  const x = v as Node;
  if (isEmpty(x)) return t('ed.choose');
  if (x?.color) return colourName(x.color);
  if (typeof x?.bool === 'boolean') return boolText(cap, arg, x.bool);
  if (x?.option) return optionName(x.option, cap);
  if (x?.duration) return isoText(x.duration);
  if (readOf(x)) return refName(x.value);
  if (typeof x?.number === 'number') return quantity(x.number, x.unit ?? argsOf(cap, cmd).find((a) => a.id === arg)?.unit, 2, true);
  const words = x?.op === 'join' ? partsOfTextArg(x) : undefined;
  if (words) return t('ed.quote', { text: textShown(words) });
  if (x?.op || x?.fn || x?.var || x?.history) return printExpr(x as Expr);
  return literalText(x as Expr);
}

function colourName(c: Node): string {
  const hs = c.hs as number[] | undefined;
  if (hs && hs[1] === 0) return t('colour.white');
  const h = hs?.[0] ?? 0;
  const names: [number, string][] = [
    [15, 'red'],
    [40, 'orange'],
    [70, 'yellow'],
    [160, 'green'],
    [200, 'cyan'],
    [250, 'blue'],
    [300, 'purple'],
    [345, 'pink'],
    [361, 'red'],
  ];
  return t(`colour.${names.find(([lim]) => h < lim)![1]}` as Key);
}

const ARG_WORD: Record<string, Key> = { level: 'ed.arg_to', kelvin: 'ed.arg_to', color: 'ed.arg_to', transition: 'ed.arg_over', effect: 'ed.arg_effect', speed: 'ed.arg_speed', 'fan.speed': 'ed.arg_to', scene: 'ed.arg_scene', duration: 'ed.arg_for', by: 'ed.arg_by', 'list.text': 'ed.arg_item', due: 'ed.arg_due', due_in: 'ed.arg_due_in' };

export function textParts(parts: Node[] | undefined): string {
  return (parts ?? []).map((x) => (x.text !== undefined ? x.text : `{${printExpr(x.expr)}}`)).join('');
}

/** A text setting of words and values: `join([...], "")`; plain words stay `{text}`. */
export function textArgOf(parts: Node[]): Expr {
  if (parts.every((x) => x.text !== undefined)) return { text: parts.map((x) => x.text).join('') } as Expr;
  return { op: 'join', args: [{ list: parts.map((x) => (x.text !== undefined ? { text: x.text } : x.expr)) }, { text: '' }] } as unknown as Expr;
}

/** A text setting back to its words and values, when it is one. */
export function partsOfTextArg(e: Node | undefined): Node[] | undefined {
  if (!e) return undefined;
  if (typeof e.text === 'string') return [{ text: e.text }];
  const a = e.args as Node[] | undefined;
  if (e.op === 'join' && a?.length === 2 && a[1]?.text === '' && Array.isArray(a[0]?.list)) return (a[0]!.list as Node[]).map((x) => (typeof x.text === 'string' ? { text: x.text } : { expr: x }));
  return undefined;
}

/**
 * What may go into a text as a value ("pill"): the item an event brought, a
 * message's writer and conversation, the rule's variables, and every device
 * value. What someone wrote, and a variable that holds it, only where words
 * may go (`to`: the conversation of the send_message the text is for; none
 * for every other place that takes text).
 */
export function insertables(to?: string): { label: string; text: string }[] {
  const out: { label: string; text: string }[] = [];
  const d = doc.peek();
  const events = ((d.when as Node[] | undefined) ?? []).some((x) => x.kind === 'event' || x.kind === 'value_changes');
  if (events) out.push({ label: t('ed.the_item'), text: `{${printExpr({ trigger: 'item' } as Expr)}}` }, { label: t('ed.the_one_that_fired'), text: `{${printExpr({ trigger: 'device' } as Expr)}}` });
  if (((d.when as Node[] | undefined) ?? []).some((x) => x.kind === 'message')) {
    out.push({ label: t('ed.chat_fact_person'), text: `{${printExpr({ trigger: 'person' } as Expr)}}` }, { label: t('ed.chat_fact_conversation'), text: `{${printExpr({ trigger: 'conversation' } as Expr)}}` });
    if (wordsMayGo(d, 'trigger', to)) out.push({ label: t('ed.chat_fact_text'), text: `{${printExpr({ trigger: 'text' } as Expr)}}` });
  }
  // The event that started the rule: its title, place and calendar, read at the level of who saved the rule,
  // and what is left on the lists it links.
  if (((d.when as Node[] | undefined) ?? []).some((x) => x.kind === 'calendar')) {
    for (const f of EVENT_FACTS) out.push({ label: t(`ed.fact_${f}`), text: `{${printExpr({ trigger: f } as Expr)}}` });
    out.push({ label: t('ed.insert_lists_left'), text: `{${printExpr({ fn: 'list_items', args: [{ trigger: 'event_lists' }] } as Expr)}}` });
  }
  // The calendars the saver reads: today's events ("08:00 school run, 15:30 dentist") and the next one.
  const day = (at: string) => ({ fn: 'today_at', args: [{ time_of_day: at }] });
  out.push(
    { label: t('ed.insert_events_today'), text: `{${printExpr({ fn: 'events', args: [{ calendars: [] }, day('00:00'), day('23:59')] } as Expr)}}` },
    { label: t('ed.insert_next_event'), text: `{${printExpr({ fn: 'next_event', args: [{ calendars: [] }] } as Expr)}}` },
  );
  const words = wordsVars(d);
  for (const v of variables.peek()) {
    const from = words.get(v);
    if (from && ![...from].every((o) => wordsMayGo(d, o, to))) continue;
    out.push({ label: t('ed.variable', { name: v }), text: `{${printExpr({ var: v } as Expr)}}` });
  }
  for (const c of valueChoices(() => true)) out.push({ label: c.group ? `${c.group} · ${c.label}` : c.label, text: `{${printRef(c.data as Node)}}` });
  return out;
}

/** A text setting that may hold values, asked with the values to insert. */
export async function askTextWithValues(ap: Path, title: string, multiline = false) {
  const { parseExprText: pe } = await parser();
  const cur = partsOfTextArg(get(doc.peek(), ap) as Node | undefined);
  const check = (x: string) => {
    const r = toTextParts(x, pe);
    return 'error' in r ? r.error : null;
  };
  const v = await pick<string>({ kind: 'text', title, value: cur ? textParts(cur) : '', multiline, hint: t('ed.text_values_hint'), test: check, values: insertables() });
  if (v === undefined) return;
  const r = toTextParts(v, pe);
  if (!('error' in r)) edit(ap, textArgOf(r));
}

/** Facts said by name in a message's text. */
const FACT_WORD: Record<string, Key> = { device: 'ed.the_one_that_fired', item: 'ed.the_item', person: 'ed.chat_fact_person', text: 'ed.chat_fact_text', conversation: 'ed.chat_fact_conversation' };
/** The facts of the calendar event that started a run that a text may hold. */
const EVENT_FACTS = ['event_title', 'event_place', 'event_calendar', 'event_starts', 'event_ends'] as const;

/** A message as a person reads it: values in angle quotes. */
export function textShown(parts: Node[] | undefined): string {
  return (parts ?? [])
    .map((x) =>
      x.text !== undefined
        ? x.text
        : readOf(x.expr)
          ? `‹${refName(x.expr.value)}›`
          : x.expr?.trigger && FACT_WORD[x.expr.trigger]
            ? `‹${t(FACT_WORD[x.expr.trigger]!)}›`
            : EVENT_FACTS.includes(x.expr?.trigger)
              ? `‹${t(`ed.fact_${x.expr.trigger as (typeof EVENT_FACTS)[number]}`)}›`
              : `‹${printExpr(x.expr)}›`,
    )
    .join('');
}

/** Message text with {expressions} in it, back to parts. */
export function toTextParts(s: string, parseExprText: (s: string) => { expr: Expr } | { error: string }): Node[] | { error: string } {
  const out: Node[] = [];
  const re = /\{([^}]*)\}/g;
  let last = 0;
  for (let m = re.exec(s); m; m = re.exec(s)) {
    if (m.index > last) out.push(...textPieces(s.slice(last, m.index)));
    const r = parseExprText(m[1]!);
    if ('error' in r) return { error: r.error };
    out.push({ expr: r.expr });
    last = m.index + m[0].length;
  }
  if (last < s.length || !out.length) out.push(...textPieces(s.slice(last)));
  return out;
}

/** Paths side by side (`paths.tsx`): their lanes, sentence and pickers, loaded when a rule first shows a parallel step. */
export const paths = signal<typeof import('./paths') | null>(null);
let loading: Promise<unknown> | undefined;
export function pathsPart() {
  loading ??= import('./paths').then((m) => (paths.value = m), () => (loading = undefined));
  return paths.value;
}

/** "(tries up to 2 more times, 30 s apart)", a command's or a saying's. */
function retrySlot(s: Node, p: Path): Part {
  return slot(t('ed.retry_slot', { count: (s.retry as Node).times, gap: isoText((s.retry as Node).gap as string) }), async () => {
    const n = await pick<Node>({ kind: 'number', title: t('ed.retry_times'), value: (s.retry as Node).times, min: 1, max: 5, integer: true });
    if (n) edit([...p, 'retry', 'times'], n.number);
  });
}

export function stepParts(s: Node, p: Path): Part[] {
  switch (s.do) {
    case 'command': {
      const out: Part[] = [];
      if (s.capability === 'calendar' && ['add_event', 'change_event', 'remove_event'].includes(s.command)) {
        const c = calPart();
        if (c) return c.calStep(s, p);
      }
      if (isRemoteButton(s.capability)) {
        const [button, device] = irNames(s.target);
        const times = (s.args?.repeat as Node | undefined)?.number;
        out.push(t('ed.ir_send'), slot(button, () => askTarget([...p, 'target'], s.capability), isEmpty(s.target)));
        if (device) out.push(t('ed.ir_on'), device);
        if (times && times > 1) out.push(slot(t('ed.times', { count: times }), () => askArg(p, 'repeat')));
        return out;
      }
      out.push(slot(s.command ? commandLabel(s.capability, s.command) : t('ed.what_to_do'), () => askCommand(p), !s.command));
      out.push(slot(targetName(s.target), async () => {
        const v = await askTarget([...p, 'target'], s.capability || undefined);
        if (v && !s.command) await askCommand(p);
      }, isEmpty(s.target)));
      for (const a of argsOf(s.capability, s.command)) {
        const v = s.args?.[a.id];
        if (v === undefined) continue;
        out.push(t(ARG_WORD[`${s.capability}.${a.id}`] ?? ARG_WORD[a.id] ?? 'ed.arg_to'), slot(argText(s.capability, s.command, a.id, v), () => askArg(p, a.id), isEmpty(v)));
      }
      if (isProtectedTarget(s.target)) out.push(`(${t(opensAfterArrival(s) ? 'ed.protected_asks' : 'ed.protected')})`);
      if (s.retry) out.push(retrySlot(s, p));
      return out;
    }
    case 'say': {
      // "Say “…” on [Kitchen speaker] and [every speaker in the Living room] with [House voice]"; its pickers load when first used.
      const msg = textParts(s.text);
      const on = (s.on as Target[] | undefined) ?? [];
      const out: Part[] = [t('ed.say'), slot(msg ? t('ed.quote', { text: textShown(s.text) }) : t('ed.say_text'), async () => (await more()).askSayText(p), !msg), t('ed.say_on')];
      on.forEach((x, i) => {
        if (i) out.push(i === on.length - 1 ? t('ed.say_and') : ',');
        out.push(slot(targetName(x), async () => void (await more()).askPlayer(p, i), isEmpty(x)));
      });
      out.push(t('ed.say_with'), slot(targetName(s.voice), async () => void (await more()).askVoice(p), isEmpty(s.voice)));
      if (s.voice_name) out.push(slot(t('ed.say_in_voice', { name: s.voice_name }), async () => (await more()).askVoiceName(p)));
      if (typeof s.volume === 'number') out.push(slot(t('ed.say_at_volume', { volume: percent(s.volume) }), async () => (await more()).askSayVolume(p, true)));
      if (s.retry) out.push(retrySlot(s, p));
      return out;
    }
    case 'delay':
      return [t('ed.wait'), slot(durationText(s.for), () => askDuration([...p, 'for'], t('ed.add_step_delay'), false, true))];
    case 'wait_until': {
      const out: Part[] = [t('ed.wait_until')];
      out.push(...condParts(s.expr, [...p, 'expr']));
      if (s.for) out.push(t('ed.for_at_least'), slot(durationText(s.for), () => askDuration([...p, 'for'], t('ed.for_at_least'))));
      out.push(t('ed.at_most'), slot(durationText(s.timeout), () => askDuration([...p, 'timeout'], t('ed.at_most'))));
      return out;
    }
    case 'wait_for':
      return [t('ed.wait_for'), ...triggerParts(s.trigger ?? {}, [...p, 'trigger']), t('ed.at_most'), slot(durationText(s.timeout), () => askDuration([...p, 'timeout'], t('ed.at_most')))];
    case 'apply_scene':
      return [
        t('ed.apply'),
        slot(scenes.value.find((x) => x.id === s.scene)?.name ?? (s.scene || t('ed.choose')), () => choose([...p, 'scene'], t('ed.which_scene'), scenes.value.map((x) => ({ label: x.name, data: x.id })), s.scene), !s.scene),
        ...(s.transition ? [t('ed.arg_over'), slot(isoText(s.transition), () => askDuration([...p, 'transition'], t('ed.arg_over')))] : []),
      ];
    case 'switch_rule': {
      const r = rules.value.find((x) => x.id === s.rule);
      return [
        t('ed.switch_rule'),
        slot(r?.name ?? (s.rule || t('ed.choose')), () => choose([...p, 'rule'], t('ed.which_rule'), rules.value.filter((x) => x.id !== doc.peek().id).map((x) => ({ label: x.name, data: x.id })), s.rule), !s.rule),
        slot(t(s.on ? 'ed.rule_on' : 'ed.rule_off'), () => edit([...p, 'on'], !s.on)),
      ];
    }
    case 'stop_runs': {
      const ofRoutine = !!s.routine && !s.rule;
      const cur = ofRoutine ? routines.value.find((x) => x.id === s.routine) : rules.value.find((x) => x.id === s.rule);
      // The step as it is, with the rule or the routine chosen in place of the other.
      const base: Node = { ...s };
      delete base.rule;
      delete base.routine;
      const items = [
        ...rules.value.map((x) => ({ label: t('ed.of_rule', { name: x.name }), data: { ...base, rule: x.id } as Node })),
        ...routines.value.map((x) => ({ label: t('ed.of_routine', { name: x.name }), data: { ...base, routine: x.id } as Node })),
      ];
      return [
        t('ed.stop_runs'),
        slot(cur ? t(ofRoutine ? 'ed.of_routine' : 'ed.of_rule', { name: cur.name }) : s.rule || s.routine || t('ed.choose'), () => choose(p, t('ed.which_runs'), items, s), !(s.rule || s.routine)),
      ];
    }
    case 'run_routine': {
      const r = routines.value.find((x) => x.id === s.routine);
      const out: Part[] = [t('ed.run'), slot(r?.name ?? (s.routine || t('ed.choose')), () => choose([...p, 'routine'], t('ed.which_routine'), routines.value.map((x) => ({ label: x.name, data: x.id })), s.routine), !s.routine)];
      for (const prm of (r?.parameters as Node[]) ?? []) {
        const v = s.args?.[prm.name];
        out.push(`${prm.title ?? prm.name}:`, slot(v ? literalText(v) : t('ed.as_usual'), () => askLiteral([...p, 'args', prm.name], { type: prm.type, unit: prm.unit }, undefined, prm.title ?? prm.name)));
      }
      if (s.wait === false) out.push(t('ed.without_waiting'));
      return out;
    }
    case 'notify': {
      const to = s.to === 'everyone' || s.to === 'everyone_home' ? t(`ed.to_${s.to}` as Key) : ((s.to as string[]) ?? []).map(whoName).join(', ');
      const msg = textParts(s.message);
      const out: Part[] = [
        t('ed.tell'),
        slot(to, async () => {
          // People, and groups of people: the group's people when the step runs, each told once.
          const groups = (await chatSteps()).groupChoices();
          const items: Choice[] = [{ label: t('ed.to_everyone'), data: 'everyone' }, { label: t('ed.to_everyone_home'), data: 'everyone_home' }, ...(people.value ?? []).map((x) => ({ label: x.name, data: [x.id] })), ...groups.map((g) => ({ ...g, data: [g.data] }))];
          await choose([...p, 'to'], t('ed.who'), items, s.to);
        }),
        slot(msg ? t('ed.quote', { text: textShown(s.message) }) : t('ed.message'), async () => {
          const { parseExprText: pe } = await parser();
          const check = (x: string) => {
            const r = toTextParts(x, pe);
            return !x.trim() ? t('flow.required') : 'error' in r ? r.error : null;
          };
          const v = await pick<string>({ kind: 'text', title: t('ed.message'), value: msg, multiline: true, hint: t('ed.message_hint'), test: check, values: insertables() });
          if (v !== undefined) edit([...p, 'message'], toTextParts(v, pe));
        }, !msg),
      ];
      if (s.importance === 'high') out.push(t('ed.as_important'));
      if (s.picture) out.push(t('ed.with_picture'), slot(targetName(s.picture), async () => (await more()).askPicture(p, true)));
      const acts = (s.actions as Node[]) ?? [];
      if (acts.length) out.push(t('ed.with_buttons', { buttons: acts.map((a) => t('ed.quote', { text: a.label })).join(', ') }));
      if (s.wait) out.push(t('ed.waits_answer', { time: isoText(s.wait) }), ...(s.answer_into ? [t('ed.answer_into', { name: s.answer_into })] : []));
      return out;
    }
    case 'send_message': {
      // "Write in [Family]: “…”", or "Reply: “…”"; what else it does after, each a blank of its own.
      const msg = textParts(s.text);
      const cs = chatSteps;
      const out: Part[] =
        s.to === 'reply'
          ? [slot(t('ed.msg_reply'), async () => void (await cs()).askConv(p, 'to'))]
          : [t('ed.msg_write_in'), slot(convName(s.to), async () => void (await cs()).askConv(p, 'to'), !s.to)];
      out.push(slot(msg ? t('ed.quote', { text: textShown(s.text) }) : t('ed.message'), async () => (await cs()).askMessage(p), !msg));
      if (s.mention) out.push(slot(t('ed.msg_mention', { names: s.mention === 'everyone' ? t('ed.msg_mention_everyone') : whoList(s.mention, 'conjunction') }), async () => (await cs()).askWho(p, 'mention')));
      if (s.reply_to) {
        const from = s.reply_to === 'trigger' ? undefined : findById(doc.peek(), (s.reply_to as Node).step);
        out.push(slot(s.reply_to === 'trigger' ? t('ed.msg_reply_to_trigger') : t('ed.msg_reply_to_step', { text: from ? textShown(from.text) : (s.reply_to as Node).step }), async () => (await cs()).askReplyTo(p)));
      }
      if (s.picture) out.push(t('ed.with_picture'), slot(targetName(s.picture), async () => (await more()).askPicture(p, true)));
      const acts = (s.actions as Node[]) ?? [];
      if (acts.length)
        out.push(
          slot(t('ed.with_buttons', { buttons: acts.map((a) => (a.routine ? t('ed.msg_button_routine', { label: a.label, routine: routines.value.find((x) => x.id === a.routine)?.name ?? (a.routine || t('ed.choose')) }) : t('ed.quote', { text: a.label }))).join(', ') }), async () => (await cs()).askButtons(p), acts.some((a) => a.routine === '')),
        );
      if (s.quiet) out.push(t('ed.msg_quiet'));
      if (s.wait) out.push(slot(t('ed.waits_answer', { time: isoText(s.wait) }), async () => (await cs()).askWait(p)));
      if (s.answer_into) out.push(t('ed.answer_into', { name: s.answer_into }));
      if (s.answered_by_into) out.push(t('ed.msg_by_into', { name: s.answered_by_into }));
      if (s.reply_into) out.push(t('ed.msg_reply_into', { name: s.reply_into }));
      if ((s.answer_from as string[] | undefined)?.length) out.push(slot(t('ed.msg_answer_from', { names: whoList(s.answer_from) }), async () => (await cs()).askWho(p, 'answer_from')));
      return out;
    }
    case 'set_home_mode':
      return [
        t('ed.set_mode'),
        slot(modeName(s.mode ?? 'night'), () => choose([...p, 'mode'], t('ed.add_step_mode'), HOME_MODES.filter((x) => x !== 'holiday').map((x) => ({ label: modeName(x), data: x })), s.mode)),
      ];
    case 'presence':
      return [
        t('ed.mark'),
        slot(s.person === 'everyone_home' ? t('ed.everyone_at_home') : s.person ? personName(s.person) : t('ed.choose'), () =>
          choose([...p, 'person'], t('ed.who'), [{ label: t('ed.everyone_at_home'), data: 'everyone_home' }, ...(people.value ?? []).map((x) => ({ label: x.name, data: x.id }))], s.person),
        !s.person),
        t('ed.mark_as'),
        slot(t(`ed.set_${s.set ?? 'home'}` as Key), () => choose([...p, 'set'], t('ed.mark_as'), ['home', 'away', 'asleep', 'awake'].map((x) => ({ label: t(`ed.set_${x}` as Key), data: x })), s.set)),
      ];
    case 'if':
      return [t('ed.if')];
    case 'repeat': {
      const lim = s.timeout
        ? [
            slot(t('ed.repeat_in_all', { limit: isoText(s.timeout as string) }), async () => {
              const v = await pick<string>({ kind: 'duration', title: t('ed.repeat_limit_title'), value: s.timeout as string });
              if (v) edit([...p, 'timeout'], v);
            }),
          ]
        : [];
      if (s.count)
        return [
          t('ed.repeat'),
          slot(t('ed.times', { count: (s.count as Node).number ?? '?' }), async () => {
            const v = await pick<Node>({ kind: 'number', title: t('ed.repeat'), value: (s.count as Node).number, min: 1, max: 1000, integer: true });
            if (v) edit(p, { ...s, count: { number: v.number }, max: Math.max(v.number, s.max ?? 1) });
          }),
          ...lim,
        ];
      if (s.while) return [t('ed.repeat_while'), ...lim];
      if (s.until) return [t('ed.repeat_until'), ...lim];
      return [t('ed.repeat_for_each', { name: s.for_each?.as ?? '' }), ...lim];
    }
    case 'parallel':
      return pathsPart()?.parallelParts(s, p) ?? [t('ed.parallel')];
    case 'set':
      return [
        t('ed.set'),
        slot(t('ed.variable', { name: s.variable || '?' }), async () => {
          const v = await pick<string>({ kind: 'text', title: t('ed.variable_name'), value: s.variable, test: (x) => (/^[a-z][a-z0-9_]{0,31}$/.test(x) ? null : t('ed.variable_rule')) });
          if (v) edit([...p, 'variable'], v);
        }),
        t('ed.to'),
        slot(s.value && ('op' in s.value || 'fn' in s.value) ? printExpr(s.value) : literalText(s.value), () => askExpr([...p, 'value'], t('ed.value'))),
      ];
    case 'snapshot':
      return [
        t('ed.remember'),
        slot(((s.targets as Target[]) ?? []).map(targetName).join(', ') || t('ed.choose'), () => askTarget([...p, 'targets', 0]), ((s.targets as Target[]) ?? []).some(isEmpty)),
        t('ed.remember_as', { name: s.into }),
      ];
    case 'restore':
      return [t('ed.put_back', { name: s.from }), ...(s.transition ? [t('ed.arg_over'), slot(isoText(s.transition), () => askDuration([...p, 'transition'], t('ed.arg_over')))] : [])];
    case 'stop':
      return [t(s.error ? 'ed.stop_error' : 'ed.stop'), ...(s.reason ? [`(${s.reason})`] : [])];
    case 'ask_ai': {
      const q = textParts(s.prompt);
      const out: Part[] = [
        t('ed.ai_ask'),
        slot(targetName(s.ai), async () => void (await askAi()).askModel(p), isEmpty(s.ai)),
        slot(q ? t('ed.quote', { text: textShown(s.prompt) }) : t('ed.ai_question'), async () => (await askAi()).askPrompt(p), !q),
      ];
      if (s.max_words) out.push(slot(t('ed.ai_words', { count: s.max_words }), async () => (await askAi()).askWords(p, true)));
      const tools = (s.tools as string[] | undefined) ?? [];
      if (tools.length) {
        const names = tools.map((d) => deviceById.value.get(d)?.name ?? notHere());
        out.push(slot(t('ed.ai_tools', { names: listOf(names) }), async () => (await askAi()).askTools(p)));
      }
      if (s.timeout) out.push(slot(t('ed.ai_waits', { time: isoText(s.timeout as string) }), async () => (await askAi()).askTimeout(p)));
      out.push(slot(t('ed.ai_into', { name: s.into || '?' }), async () => (await askAi()).askName(p)));
      return out;
    }
    case 'web_request': {
      const path = textParts(s.path);
      const body = textParts(s.body);
      const out: Part[] = [
        t('ed.web_send'),
        slot(s.method || 'POST', async () => (await webReq()).askMethod(p)),
        t('ed.web_to'),
        slot(targetName(s.service), async () => void (await webReq()).askService(p), isEmpty(s.service)),
        slot(path ? t('ed.quote', { text: textShown(s.path) }) : t('ed.web_path'), async () => (await webReq()).askPath(p)),
      ];
      ((s.headers as Node[] | undefined) ?? []).forEach((h, i) => out.push(slot(t('ed.web_with_header', { name: h.name, value: textShown(h.value) }), async () => (await webReq()).askHeader(p, i))));
      if (s.method !== 'GET' && s.method !== 'DELETE') out.push(slot(body ? t('ed.web_with_body', { text: textShown(s.body) }) : t('ed.web_no_body'), async () => (await webReq()).askBody(p), false));
      if (s.timeout) out.push(slot(t('ed.ai_waits', { time: isoText(s.timeout as string) }), async () => (await webReq()).askTimeout(p)));
      if (s.into) out.push(slot(t('ed.ai_into', { name: s.into }), async () => (await webReq()).askName(p, true)));
      return out;
    }
    default:
      return [s.do];
  }
}

/** A step of the document by its id, at any depth. */
export function findById(d: Node, id: string | undefined): Node | undefined {
  let found: Node | undefined;
  const walk = (x: unknown) => {
    if (found || !x || typeof x !== 'object') return;
    if (Array.isArray(x)) return x.forEach(walk);
    const n = x as Node;
    if (typeof n.do === 'string' && n.id === id) return void (found = n);
    Object.values(n).forEach(walk);
  };
  if (id) walk([d.then, d.steps]);
  return found;
}

/** Kinds offered when a group is made in a place. */
export const kindWord = (k: string) => kindName(k, true);

/** Every place in the document that has a card, for showing a problem on its card. */
export function cardPlaces(d: Node): string[] {
  const out: string[] = [];
  const cond = (e: Node | undefined, p: Path) => {
    if (!e) return;
    out.push(pointer(p));
    if (e.op === 'and' || e.op === 'or') (e.args as Node[]).forEach((x, i) => cond(x, [...p, 'args', i]));
  };
  const steps = (list: Node[] | undefined, p: Path) =>
    (list ?? []).forEach((s, i) => {
      const sp = [...p, i];
      out.push(pointer(sp));
      if (s.do === 'wait_until') cond(s.expr, [...sp, 'expr']);
      if (s.do === 'if')
        (s.branches as Node[]).forEach((b, j) => {
          cond(b.when, [...sp, 'branches', j, 'when']);
          steps(b.then, [...sp, 'branches', j, 'then']);
        });
      if (s.do === 'parallel') (s.branches as Node[][]).forEach((b, j) => steps(b, [...sp, 'branches', j]));
      steps(s.steps, [...sp, 'steps']);
      steps(s.else, [...sp, 'else']);
      steps(s.timed_out, [...sp, 'timed_out']);
      steps(s.reminder?.steps, [...sp, 'reminder', 'steps']);
      steps(s.failed, [...sp, 'failed']);
      if (s.while) cond(s.while, [...sp, 'while']);
      if (s.until) cond(s.until, [...sp, 'until']);
    });
  ((d.when as Node[]) ?? []).forEach((_, i) => out.push(`/when/${i}`));
  cond(d.if, ['if']);
  steps(d.then, ['then']);
  steps(d.steps, ['steps']);
  ((d.settings as Node[]) ?? []).forEach((_, i) => out.push(`/settings/${i}`));
  return out;
}

/** The ends of a step that have a text elsewhere: an "if" says which way it went, a routine or a stop ends as a run does. */
const ENDS: Record<string, Key> = {
  timed_out: 'run.step_timeout', started: 'cards.started', branch_1: 'run.cond_held', else: 'flow.check_otherwise', no_branch: 'replay.did_not_hold',
  error: 'result.error', finished_with_problems: 'result.finished_with_problems', ignored: 'result.ignored', running: 'result.running',
};

/** How a step ended, in words (docs/contracts/rules.md, "A step's result"). */
export function stepResult(result = ''): string {
  if (ENDS[result]) return t(ENDS[result]);
  // `branch_2`: the second of its conditions held.
  const n = /^branch_(\d+)$/.exec(result)?.[1];
  const end = n ? 'branch' : result;
  const english: Record<string, string> = { branch: `Condition ${n} held`, triggered: 'It happened', no_parts: 'No device for it' };
  return tx(`run.step_${end}`, english[end] ?? end, n ? { n } : undefined);
}

export { isoDuration, kindName };
