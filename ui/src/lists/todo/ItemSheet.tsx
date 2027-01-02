// An item's sheet in a to-do list or a list of chores: its text, its icon
// or emoji (chores), its due date and time with Today and Tomorrow, how it
// repeats (every day, week on chosen days, month or year, every so many, or
// so long after it was done, said in a sentence), who it is for (anyone,
// one person, each of several), its part of the day (chores), Important,
// and a note of up to 500 characters whose addresses open as links, read
// when the sheet opens. Only what changed is sent, so nothing set
// elsewhere is lost; a repeat by the calendar without a date starts today
// or on its next weekday. More options add their group while the switch is
// on, and say in one sentence what they set while it is off (more/).
import { useEffect, useRef, useState } from 'preact/hooks';
import { request } from '../../api/client';
import { Avatar } from '../../kit/avatar';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, Segmented, SelectField, SwitchRow, TextField, cx } from '../../kit/kit';
import { Unread } from '../../kit/unread';
import { errorText } from '../../state/errors';
import { weekday, when } from '../../text/format';
import { t } from '../../text/t';
import { type Item, type Kind, lists, warn, whoName } from '../api';
import { MoreSaid, useParts } from '../more/marks';
import type { Collect } from '../more/parts';
import { usePeople } from './who';
import { PARTS, WEEKDAYS, addDays, firstDay, linksIn, readRule, repeatWords, today, writeRule, type Freq, type Part, type Rule, type Weekday } from './words';

/** Emoji for chores, a tap each; any other can be typed. */
const ICONS = ['🛏️', '🪥', '🧹', '🧺', '🍽️', '🗑️', '♻️', '🌱', '🐕', '🐈', '🐟', '🧸', '📚', '🎒', '🚿', '🧽', '🪴', '👕', '🛒', '🍳', '💊', '🚗', '📬', '🎹'];

type How = 'none' | 'daily' | 'weekly' | 'monthly' | 'yearly' | 'after' | 'own';
const FREQ: Record<'daily' | 'weekly' | 'monthly' | 'yearly', Freq> = { daily: 'DAILY', weekly: 'WEEKLY', monthly: 'MONTHLY', yearly: 'YEARLY' };
type Who = 'anyone' | 'one' | 'each';
const UNIT = { DAILY: 'days', WEEKLY: 'weeks', MONTHLY: 'months', YEARLY: 'years' } as const;

/** The date and time fields as the API takes them: a date, or an instant when a time is given. */
function dueValue(day: string, at: string): string | undefined {
  if (!day && !at) return undefined;
  const d = day || today();
  return at ? new Date(`${d}T${at}`).toISOString() : d;
}

/** A due value back to the date and time fields, in this browser's time. */
function dueFields(due: string | undefined): [string, string] {
  if (!due) return ['', ''];
  if (due.length === 10) return [due, ''];
  const x = new Date(due);
  const p = (n: number) => String(n).padStart(2, '0');
  return [`${x.getFullYear()}-${p(x.getMonth() + 1)}-${p(x.getDate())}`, `${p(x.getHours())}:${p(x.getMinutes())}`];
}

function howOf(it: Item): [How, Rule] {
  if (!it.repeat) return ['none', { freq: 'WEEKLY', every: 1, days: [], after: false }];
  const r = readRule(it.repeat);
  if (r.own) return ['own', r];
  if (r.after) return ['after', r];
  return [({ DAILY: 'daily', WEEKLY: 'weekly', MONTHLY: 'monthly', YEARLY: 'yearly' } as const)[r.freq], r];
}

const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

export function ItemSheet({ list, kind, item, onClose, onDone, onRemove }: { list: string; kind: Kind; item: Item; onClose: () => void; onDone: (x: Item) => void; onRemove: (x: Item) => Promise<void> }) {
  const chores = kind === 'chores';
  const people = usePeople();
  const [text, setText] = useState(item.text);
  const [first, second] = dueFields(item.due);
  const [day, setDay] = useState(first);
  const [at, setAt] = useState(second);
  const [startHow, startRule] = howOf(item);
  const [how, setHow] = useState<How>(startHow);
  const [rule, setRule] = useState<Rule>(startRule);
  const startWho: Who = !item.for?.length ? 'anyone' : item.for.length === 1 ? 'one' : 'each';
  const [who, setWho] = useState<Who>(startWho);
  const [picked, setPicked] = useState<string[]>(item.for ?? []);
  const [part, setPart] = useState<Part | 'any'>(item.part ?? 'any');
  const [icon, setIcon] = useState(item.icon ?? '');
  const [important, setImportant] = useState(!!item.important);
  const [note, setNote] = useState<string | null>(item.has_note ? null : '');
  /** The note as it was read, to send it only when it changed. */
  const [was, setWas] = useState('');
  /** Why the note could not be read: it is then neither shown nor saved. */
  const [unread, setUnread] = useState<string>();
  const [busy, setBusy] = useState(false);
  // More options' group, while the switch is on; it adds what changed in it.
  const M = useParts();
  const collect = useRef<Collect | null>(null);
  // The note is on disk: read when the sheet opens.
  const readNote = () =>
    request<Item & { note?: string }>('GET', `/lists/${encodeURIComponent(list)}/items/${encodeURIComponent(item.id)}`).then(
      (x) => {
        setNote(x.note ?? '');
        setWas(x.note ?? '');
        setUnread(undefined);
      },
      (e) => setUnread(errorText(e)),
    );
  useEffect(() => {
    if (item.has_note) void readNote();
  }, [item.id]);

  const repeat = how === 'none' ? null : how === 'own' ? item.repeat! : how === 'after' ? writeRule({ ...rule, after: true, days: [], until: undefined }) : writeRule({ ...rule, freq: FREQ[how], after: false });
  const forNow = who === 'anyone' ? [] : who === 'one' ? picked.slice(0, 1) : picked;
  const whoOk = who === 'anyone' || (who === 'one' ? picked.length >= 1 : picked.length >= 2);
  const choose = (h: How) => {
    setHow(h);
    // A repeat by the calendar starts on a date: today, or its next weekday.
    if (h !== 'none' && h !== 'after' && h !== 'own' && !day) setDay(firstDay({ ...rule, freq: FREQ[h] }));
  };
  const toggleDay = (d: Weekday) => {
    const days = rule.days.includes(d) ? rule.days.filter((x) => x !== d) : [...rule.days, d];
    setRule({ ...rule, days });
    if (!item.due && first === day) setDay(firstDay({ ...rule, freq: 'WEEKLY', days }));
  };
  const pick = (id: string) => {
    if (who === 'one') return setPicked([id]);
    setPicked(picked.includes(id) ? picked.filter((x) => x !== id) : [...picked, id]);
  };

  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    try {
      await f();
      onClose();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };
  const save = () =>
    run(async () => {
      const due = dueValue(day, at) ?? null;
      const b: Parameters<typeof lists.change>[2] = {};
      if (text.trim() !== item.text) b.text = text.trim();
      if (!same(due, item.due)) b.due = due;
      if (!same(repeat, item.repeat ? { rule: item.repeat.rule, after_done: !!item.repeat.after_done } : null)) b.repeat = repeat;
      if (!same(forNow, item.for ?? [])) b.for = forNow;
      const p = part === 'any' ? null : part;
      if (!same(p, item.part)) b.part = p;
      if (icon.trim() !== (item.icon ?? '')) b.icon = icon.trim() || null;
      if (important !== !!item.important) b.important = important;
      if (note !== null && note.trim() !== was) b.note = note.trim() || null;
      if (M) Object.assign(b, collect.current?.());
      onDone(Object.keys(b).length ? await lists.change(list, item.id, b) : item);
    });
  const added = item.added_by ? t('list.added_by_when', { who: whoName(item.added_by), when: when(item.added) }) : t('list.added_when', { when: when(item.added) });
  const ticked = item.done_at && (item.done_by ? t('list.done_by_when', { who: whoName(item.done_by), when: when(item.done_at) }) : t('list.done_when', { when: when(item.done_at) }));
  const links = note ? linksIn(note) : [];
  const freqNow: Freq = how === 'after' ? rule.freq : how in FREQ ? FREQ[how as keyof typeof FREQ] : 'DAILY';
  const unit = (f: Freq, n: number) => t(`todo.unit.${UNIT[f]}`, { count: n });
  // A date can go unless a repeat by the calendar needs it.
  const byCalendar = how !== 'none' && how !== 'after';
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('list.edit')}
      onSubmit={() => text.trim() && whoOk && void save()}
      footer={
        <>
          <Button variant="danger" icon="trash" busy={busy} onClick={() => void run(() => onRemove(item))}>
            {t('list.remove')}
          </Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!text.trim() || !whoOk}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField label={t('list.item')} value={text} onValue={setText} maxLength={200} required />
      {chores && (
        <div class="field">
          <span class="field-label">{t('todo.icon')}</span>
          <div class="todo-icons" role="group" aria-label={t('todo.icon')}>
            <button type="button" class={cx('todo-icon-pick', !icon && 'is-on')} aria-pressed={!icon} onClick={() => setIcon('')} title={t('todo.icon_none')}>
              <Icon name="x" size={16} />
              <span class="visually-hidden">{t('todo.icon_none')}</span>
            </button>
            {ICONS.map((x) => (
              <button type="button" class={cx('todo-icon-pick', icon === x && 'is-on')} aria-pressed={icon === x} key={x} onClick={() => setIcon(x)}>
                {x}
              </button>
            ))}
          </div>
          <TextField label={t('todo.icon_own')} value={ICONS.includes(icon) ? '' : icon} onValue={(v) => setIcon(v.replace(/\s/g, '').slice(0, 16))} maxLength={16} class="todo-icon-own" />
        </div>
      )}
      <div class="field">
        <div class="list-due">
          <TextField label={t('list.due_date')} type="date" value={day} onValue={setDay} />
          <TextField label={t('list.due_time')} type="time" value={at} onValue={setAt} />
        </div>
        <div class="chips">
          <button type="button" class={cx('chip', day === today() && 'is-on')} onClick={() => setDay(today())}>
            {t('todo.today')}
          </button>
          <button type="button" class={cx('chip', day === addDays(today(), 1) && 'is-on')} onClick={() => setDay(addDays(today(), 1))}>
            {t('todo.tomorrow')}
          </button>
          {(day || at) && !byCalendar && (
            <button
              type="button"
              class="chip"
              onClick={() => {
                setDay('');
                setAt('');
              }}
            >
              {t('todo.no_date')}
            </button>
          )}
        </div>
      </div>
      <div class="field todo-repeat-field">
        <SelectField
          label={t('todo.repeat')}
          value={how}
          onValue={(v) => choose(v as How)}
          options={[
            { value: 'none', label: t('todo.repeat.none') },
            { value: 'daily', label: t('todo.repeat.daily') },
            { value: 'weekly', label: t('todo.repeat.weekly') },
            { value: 'monthly', label: t('todo.repeat.monthly') },
            { value: 'yearly', label: t('todo.repeat.yearly') },
            { value: 'after', label: t('todo.repeat.after') },
            ...(startHow === 'own' ? [{ value: 'own', label: t('todo.rep.own') }] : []),
          ]}
        />
        {how !== 'none' && how !== 'own' && (
          <div class="todo-every">
            <TextField label={t('todo.every')} type="number" min={1} max={99} value={String(rule.every)} onValue={(v) => setRule({ ...rule, every: Math.min(99, Math.max(1, Math.round(Number(v) || 1))) })} suffix={how === 'after' ? undefined : unit(freqNow, rule.every)} />
            {how === 'after' && (
              <SelectField
                label={t('todo.unit')}
                value={rule.freq}
                onValue={(v) => setRule({ ...rule, freq: v as Freq })}
                options={(Object.keys(UNIT) as Freq[]).map((f) => ({ value: f, label: unit(f, rule.every) }))}
              />
            )}
          </div>
        )}
        {how === 'weekly' && (
          <div class="chips" role="group" aria-label={t('todo.weekdays')}>
            {WEEKDAYS.map((d, i) => (
              <button type="button" class={cx('chip', rule.days.includes(d) && 'is-on')} aria-pressed={rule.days.includes(d)} key={d} onClick={() => toggleDay(d)}>
                {weekday(i)}
              </button>
            ))}
          </div>
        )}
        {repeat && (
          <p class="field-hint todo-repeat-words">
            <Icon name="refresh" size={14} />
            {repeatWords(repeat)}
          </p>
        )}
      </div>
      <div class="field">
        <span class="field-label">{t('todo.who')}</span>
        <Segmented
          label={t('todo.who')}
          value={who}
          onChange={(w) => {
            setWho(w);
            if (w === 'one') setPicked(picked.slice(0, 1));
          }}
          options={[
            { value: 'anyone', label: t('todo.who.anyone') },
            { value: 'one', label: t('todo.who.one') },
            { value: 'each', label: t('todo.who.each') },
          ]}
        />
        {who !== 'anyone' && (
          <div class="todo-people" role="group" aria-label={t('todo.who')}>
            {people.map((p) => (
              <button type="button" class={cx('todo-pick', picked.includes(p.id) && 'is-on')} aria-pressed={picked.includes(p.id)} key={p.id} onClick={() => pick(p.id)}>
                <Avatar id={p.id} name={p.name} colour={p.colour} size="md" status={false} />
                <span>{p.name}</span>
              </button>
            ))}
          </div>
        )}
        <p class="field-hint">{t(`todo.who.${who}_hint`)}</p>
      </div>
      {chores && (
        <div class="field">
          <span class="field-label">{t('todo.part')}</span>
          <Segmented label={t('todo.part')} value={part} onChange={setPart} options={[...PARTS, 'any' as const].map((p) => ({ value: p, label: t(`todo.part.${p}`) }))} />
        </div>
      )}
      <SwitchRow label={t('todo.important')} hint={t('todo.important_hint')} checked={important} onChange={setImportant} />
      <div class="field">
        <label class="field-label" for="todo-note">
          {t('todo.note')}
        </label>
        {unread ? (
          <Unread text={t('common.unread', { why: unread })} again={readNote} />
        ) : (
          <textarea id="todo-note" class="input todo-note" rows={3} maxLength={500} value={note ?? ''} disabled={note === null} aria-busy={note === null} onInput={(e) => setNote((e.target as HTMLTextAreaElement).value)} />
        )}
        <p class="field-hint">{t('todo.note_hint')}</p>
        {links.length > 0 && (
          <ul class="todo-links">
            {links.map((l) => (
              <li key={l}>
                <a href={l} target="_blank" rel="noopener noreferrer">
                  <Icon name="link" size={14} />
                  {l.replace(/^https?:\/\//, '')}
                </a>
              </li>
            ))}
          </ul>
        )}
      </div>
      {M ? (
        <M.ItemMore
          list={list}
          kind={kind}
          item={item}
          register={(c) => {
            collect.current = c;
          }}
          onItem={onDone}
        />
      ) : (
        <MoreSaid it={item} />
      )}
      <p class="small muted list-history">
        {added}
        {ticked && (
          <>
            <br />
            {ticked}
          </>
        )}
      </p>
    </Dialog>
  );
}
