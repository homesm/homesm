// "Try it with…" (a chunk of its own, loaded when first opened): a dry run in
// which steps end as the person picks (the lamp fails, the wait runs out of
// time or reminds, the answer is "Later"), device values read as the
// person types them, and the home's mode is the one picked. Nothing is sent
// and nothing really fails.
import no from 'virtual:homesm-texts/every/common.no,common.off,state.contact.open.false,option.clear';
import yes from 'virtual:homesm-texts/every/common.yes,common.on,state.contact.open.true';
import { useState } from 'preact/hooks';
import { Button } from '../kit/kit';
import { t } from '../text/t';
import type { Node, Path } from './doc';
import { refName } from './home';
import { HOME_MODES, modeName } from '../text/names';
import { plain, stepParts } from './say';
import { people } from '../state/system';

export type ValueRef = { device: string; part: string; capability: string; value: string };
export type StepOutcome = { step: string; outcome: 'failed' | 'timed_out' | 'reminded' | 'answered' | 'replied'; answer?: string; by?: string; reply?: string };
/** `pretend_calendar`: "Try with this event", the run as at one occurrence's moment (rules.md, "Calendars in rules"). */
export type TryBody = { pretend?: { value: ValueRef; data: unknown }[]; pretend_steps?: StepOutcome[]; pretend_home_mode?: string; pretend_calendar?: { calendar: string; occurrence: string; moment: string; trigger?: string } };

/** `by`: a send_message's answer may say who gave it; `reply`: its reply in words is typed. */
type Outcome = { key: string; label: string; outcome: StepOutcome['outcome']; answer?: string; by?: boolean; reply?: boolean };
export type Choice = { id: string; text: string; outcomes: Outcome[] };

/** A reply's words in a try: at most 1,000 characters, as the API takes them. */
export const REPLY_CHARS = 1000;

/** The ending the API is told for a step: the outcome picked, who answered and the reply's words where it takes them. */
export function outcomeOf(c: Choice, key: string | undefined, by?: string, reply?: string): StepOutcome | null {
  const o = c.outcomes.find((x) => x.key === key);
  if (!o) return null;
  const words = reply?.trim().slice(0, REPLY_CHARS);
  // A reply in words needs its words.
  if (o.reply && !words) return null;
  return { step: c.id, outcome: o.outcome, ...(o.answer ? { answer: o.answer } : {}), ...(o.by && by ? { by } : {}), ...(o.reply ? { reply: words } : {}) };
}

/** Who may be said to have answered: the home's people. */
function ByPick({ value, onPick }: { value: string; onPick: (v: string) => void }) {
  return (
    <label class="field">
      <span class="field-label">{t('ed.try_by')}</span>
      <select class="input select" value={value} onChange={(e) => onPick((e.target as HTMLSelectElement).value)}>
        <option value="">{t('ed.try_by_nobody')}</option>
        {(people.value ?? []).map((x) => (
          <option value={x.id} key={x.id}>
            {x.name}
          </option>
        ))}
      </select>
    </label>
  );
}

/** What else a picked ending asks: who answered, or the reply's words. */
export function OutcomeMore({ c, picked, by, reply, onBy, onReply }: { c: Choice; picked: string | undefined; by: string; reply: string; onBy: (v: string) => void; onReply: (v: string) => void }) {
  const o = c.outcomes.find((x) => x.key === picked);
  if (o?.by) return <ByPick value={by} onPick={onBy} />;
  if (o?.reply)
    return (
      <label class="field">
        <span class="field-label">{t('ed.try_reply_words')}</span>
        <input class="input" value={reply} maxLength={REPLY_CHARS} onInput={(e) => onReply((e.target as HTMLInputElement).value)} />
      </label>
    );
  return null;
}

const LISTS = ['then', 'steps', 'else', 'timed_out', 'failed'] as const;

/** Every step whose ending can be pretended, with the endings it can have. */
export function choicesOf(d: Node): Choice[] {
  const out: Choice[] = [];
  const walk = (list: unknown, p: Path) => {
    if (!Array.isArray(list)) return;
    list.forEach((s: Node, i) => {
      if (!s || typeof s !== 'object') return;
      const at = [...p, i];
      const o: Outcome[] = [];
      if (s.do === 'command' || s.do === 'ask_ai' || s.do === 'web_request' || s.do === 'say' || s.do === 'send_message') o.push({ key: 'failed', label: t('ed.try_fails'), outcome: 'failed' });
      // A message that waits: a button's answer, with who gave it; or a reply in words.
      if (s.do === 'send_message' && s.wait) {
        for (const a of (s.actions as Node[] | undefined) ?? [])
          if (typeof a.answer === 'string' && a.answer) o.push({ key: `a:${a.answer}`, label: t('ed.try_answered', { answer: (a.label as string) || a.answer }), outcome: 'answered', answer: a.answer, by: true });
        if (s.reply_into) o.push({ key: 'replied', label: t('ed.try_replied'), outcome: 'replied', reply: true });
      }
      if (s.do === 'wait_until' || s.do === 'wait_for') {
        if (s.timeout) o.push({ key: 'timed_out', label: t('ed.try_times_out'), outcome: 'timed_out' });
        if (s.reminder) o.push({ key: 'reminded', label: t('ed.try_reminds'), outcome: 'reminded' });
      }
      if (s.do === 'notify' && s.answer_into)
        for (const a of (s.actions as Node[] | undefined) ?? [])
          if (typeof a.answer === 'string' && a.answer)
            o.push({ key: `a:${a.answer}`, label: t('ed.try_answered', { answer: (a.label as string) || a.answer }), outcome: 'answered', answer: a.answer });
      if (o.length && typeof s.id === 'string') out.push({ id: s.id, text: plain(stepParts(s, at)), outcomes: o });
      for (const k of LISTS) walk(s[k], [...at, k]);
      walk((s.reminder as Node | undefined)?.steps, [...at, 'reminder', 'steps']);
      ((s.branches as unknown[] | undefined) ?? []).forEach((b, j) =>
        Array.isArray(b) ? walk(b, [...at, 'branches', j]) : walk((b as Node).then, [...at, 'branches', j, 'then']),
      );
    });
  };
  walk(d.then, ['then']);
  walk(d.steps, ['steps']);
  return out;
}

/** Every device value a rule reads, once each. */
export function readsOf(d: Node): ValueRef[] {
  const out = new Map<string, ValueRef>();
  const walk = (v: unknown) => {
    if (Array.isArray(v)) return v.forEach(walk);
    if (!v || typeof v !== 'object') return;
    const o = v as Node;
    const r = (o.value ?? o.of) as Node | undefined;
    if (r && typeof r === 'object' && typeof r.device === 'string' && typeof r.capability === 'string' && typeof r.value === 'string')
      out.set(keyOf(r as unknown as ValueRef), { device: r.device, part: (r.part as string) ?? 'main', capability: r.capability, value: r.value });
    Object.values(o).forEach(walk);
  };
  walk([d.if, d.then, d.steps, d.when]);
  return [...out.values()];
}

const keyOf = (r: ValueRef) => `${r.device}/${r.part ?? 'main'}/${r.capability}/${r.value}`;

/** Whether a rule reads the home's mode (`home_mode()`), so a try may pretend it. */
export function readsMode(d: Node): boolean {
  let found = false;
  const walk = (v: unknown) => {
    if (found || !v || typeof v !== 'object') return;
    if (Array.isArray(v)) return v.forEach(walk);
    if ((v as Node).fn === 'home_mode') found = true;
    else Object.values(v as Node).forEach(walk);
  };
  walk([d.if, d.then, d.steps, d.when]);
  return found;
}

/** "The home's mode: as it is now, Home, Away, Night, Holiday", for a try. */
export function ModePick({ value, onPick, class: cls = 'field' }: { value: string; onPick: (m: string) => void; class?: string }) {
  return (
    <label class={cls}>
      <span class="field-label">{t('ed.try_mode')}</span>
      <select class="input select" value={value} onChange={(e) => onPick((e.target as HTMLSelectElement).value)}>
        <option value="">{t('ed.try_mode_as_is')}</option>
        {HOME_MODES.map((m) => (
          <option value={m} key={m}>
            {modeName(m)}
          </option>
        ))}
      </select>
    </label>
  );
}

/** Words for true and false in the UI's languages: on, open, yes; off, closed, no, clear; and what else people type for them. */
const TRUE_WORDS = [...yes, 'true', 'on', 'yes', 'open', 'occupied', 'an', 'ein', 'ja', 'offen', 'belegt', 'vklop', 'vklopljeno', 'da', 'odprto', 'zasedeno', 'увімк', 'увімкнено', 'так', 'відчинено', 'зайнято'];
const FALSE_WORDS = [...no, 'false', 'off', 'no', 'closed', 'clear', 'aus', 'nein', 'zu', 'geschlossen', 'frei', 'izklop', 'izklopljeno', 'ne', 'zaprto', 'prosto', 'вимк', 'вимкнено', 'ні', 'зачинено', 'вільно'];

/** What a person types, as a value: true and false (on, off, yes, no, in any of the UI's languages), a number, or a text. */
export function dataOf(s: string): unknown {
  const x = s.trim();
  const is = (w: string) => w.toLowerCase() === x.toLowerCase();
  if (TRUE_WORDS.some(is)) return true;
  if (FALSE_WORDS.some(is)) return false;
  if (x !== '' && !Number.isNaN(Number(x.replace(',', '.')))) return Number(x.replace(',', '.'));
  return x;
}

export function TryWith({ d, busy, onTry }: { d: Node; busy: boolean; onTry: (b: TryBody) => void }) {
  const choices = choicesOf(d);
  const reads = readsOf(d);
  const mode = readsMode(d);
  const [picked, setPicked] = useState<Record<string, string>>({});
  const [vals, setVals] = useState<Record<string, string>>({});
  const [homeMode, setHomeMode] = useState('');
  const [by, setBy] = useState<Record<string, string>>({});
  const [reply, setReply] = useState<Record<string, string>>({});
  const go = () => {
    const pretend_steps = choices.flatMap((c) => outcomeOf(c, picked[c.id], by[c.id], reply[c.id]) ?? []);
    const pretend = reads.flatMap((r) => {
      const v = vals[keyOf(r)];
      return v?.trim() ? [{ value: r, data: dataOf(v) }] : [];
    });
    onTry({ pretend, pretend_steps, ...(mode && homeMode ? { pretend_home_mode: homeMode } : {}) });
  };
  return (
    <div class="try-with stack-sm">
      <p class="muted small">{t('ed.try_with_text')}</p>
      {choices.length > 0 && <p class="field-label">{t('ed.try_steps')}</p>}
      {choices.map((c) => (
        <div class="stack-sm" key={c.id}>
          <label class="field">
            <span class="field-label">{c.text}</span>
            <select class="input select" value={picked[c.id] ?? ''} onChange={(e) => setPicked({ ...picked, [c.id]: (e.target as HTMLSelectElement).value })}>
              <option value="">{t('ed.try_as_it_goes')}</option>
              {c.outcomes.map((o) => (
                <option value={o.key} key={o.key}>
                  {o.label}
                </option>
              ))}
            </select>
          </label>
          <OutcomeMore c={c} picked={picked[c.id]} by={by[c.id] ?? ''} reply={reply[c.id] ?? ''} onBy={(v) => setBy({ ...by, [c.id]: v })} onReply={(v) => setReply({ ...reply, [c.id]: v })} />
        </div>
      ))}
      {reads.length > 0 && <p class="field-label">{t('ed.try_values')}</p>}
      {reads.map((r) => (
        <label class="field" key={keyOf(r)}>
          <span class="field-label">{refName(r)}</span>
          <input class="input" value={vals[keyOf(r)] ?? ''} placeholder={t('ed.try_as_is')} onInput={(e) => setVals({ ...vals, [keyOf(r)]: (e.target as HTMLInputElement).value })} />
        </label>
      ))}
      {mode && <ModePick value={homeMode} onPick={setHomeMode} />}
      {!choices.length && !reads.length && !mode && <p class="muted small">{t('ed.try_nothing')}</p>}
      <div>
        <Button size="sm" variant="primary" icon="play" busy={busy} onClick={go}>
          {t('ed.try_with_go')}
        </Button>
      </div>
    </div>
  );
}
