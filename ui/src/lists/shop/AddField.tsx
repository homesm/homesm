// The add field of a list, one field for everything (docs/development/ui.md,
// "Lists"): as the person types it offers the items on the list that match,
// then those ticked off, then what the list remembers (read once, when the
// field is first used), each brought back rather than added twice; it reads
// "2 kg flour" as a quantity (on a shopping list), "tomorrow 17:00" as a due
// time and "@Amy" as whom it is for (read.ts), each shown as a chip that can
// be dropped before saving;
// and on a shopping list it shows the section the item goes to (what the
// household chose for it before, else the starter words of the person's
// language, else Other), which a tap changes. With More options on, it
// reads "#garden" as a tag (more/marks.tsx). Used on a list's page and,
// small, on the home screen's list card.
import { useEffect, useId, useRef, useState } from 'preact/hooks';
import { Avatar } from '../../kit/avatar';
import { Icon } from '../../kit/icons';
import { Button, IconButton, cx } from '../../kit/kit';
import { loadPeople, people } from '../../state/system';
import { toast } from '../../state/toasts';
import { dayWord, timeOfDay } from '../../text/format';
import { lang, t } from '../../text/t';
import { type Item, type Kind, lists, sameText, warn } from '../api';
import { exampleFor } from '../example';
import { TagChips, readTags } from '../more/tags';
import { type Section, sectionName, shop } from './api';
import { SectionMark } from './icons';
import { type Kept, type Reading, dueValue, fold, loadWords, read, starterSection, wordsOf } from './read';
import './shop.css';

type Remembered = { text: string; section?: string; quantity?: string };

/** One offer under the field. */
interface Offer {
  text: string;
  how: 'open' | 'done' | 'remembered';
  section?: string;
  quantity?: string;
}

/** How many offers at most: on a page, on a card. */
const OFFERS = { page: 6, card: 4 };

export function dueText(d: NonNullable<Reading['due']>): string {
  const day = dayWord(d.day);
  return d.at ? t('shop.due_at', { day, time: timeOfDay(d.at) }) : day;
}

export function AddField({
  list,
  kind,
  items,
  sections,
  compact,
  onAdded,
}: {
  list: string;
  kind: Kind;
  items: Item[];
  sections?: Section[];
  compact?: boolean;
  onAdded: (it: Item) => void;
}) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const [text, setText] = useState('');
  const [kept, setKept] = useState<Kept>({});
  /** The section chosen by hand: undefined while it is the field's own choice, null for Other. */
  const [chosen, setChosen] = useState<string | null | undefined>(undefined);
  const [focused, setFocused] = useState(false);
  const [active, setActive] = useState(-1);
  const [busy, setBusy] = useState(false);
  const [known, setKnown] = useState<Remembered[] | null>(null);
  const [, setWordsIn] = useState(0);
  // "#garden" as a tag, kept in the text once its chip is dropped.
  const [tagsKept, setTagsKept] = useState(false);
  const shopping = kind === 'shopping' && !!sections?.length;

  /** What the field needs, once, when it is first used: what the list remembers, the words of the language, the people. */
  const prepare = () => {
    setFocused(true);
    if (known) return;
    setKnown([]);
    lists.remembered(list).then(
      (r) => setKnown(r),
      () => undefined,
    );
    void loadWords(lang.value).then(() => setWordsIn((n) => n + 1));
    void loadPeople();
  };
  useEffect(() => setActive(-1), [text]);

  const words = wordsOf(lang.value);
  const persons = (people.value ?? []).map((p) => ({ id: p.id, name: p.name }));
  // A quantity is a shopping list's: elsewhere "2 kg" stays in the text.
  const tagged = readTags(text, tagsKept);
  const r = read(tagged.text, { words, people: persons, kept: kind === 'shopping' ? kept : { ...kept, quantity: true } });
  const has = (s: string | undefined) => !!s && !!sections?.some((x) => x.id === s);

  /** Where an item of this text goes: where the list has it, where it was before, by the starter words, else Other. */
  const sectionFor = (s: string): string | undefined => {
    const same = items.find((x) => sameText(x.text, s));
    if (same) return has(same.section) ? same.section : undefined;
    const before = known?.find((x) => sameText(x.text, s));
    if (before) return has(before.section) ? before.section : undefined;
    const k = starterSection(s, words);
    return has(k) ? k : undefined;
  };
  const auto = shopping && r.text ? sectionFor(r.text) : undefined;
  const section = chosen === undefined ? auto : chosen ?? undefined;

  // The offers: open items, then those ticked off, then remembered texts, matching a word's beginning.
  const q = fold(r.text.trim());
  const matches = (s: string) => q.length > 0 && ` ${fold(s)}`.includes(` ${q}`);
  const offers: Offer[] = [];
  if (focused && q) {
    const max = compact ? OFFERS.card : OFFERS.page;
    for (const it of items.filter((x) => !x.done && matches(x.text)).slice(0, 2)) offers.push({ text: it.text, how: 'open', section: it.section, quantity: it.quantity });
    for (const it of items.filter((x) => x.done && matches(x.text))) offers.push({ text: it.text, how: 'done', section: it.section, quantity: it.quantity });
    for (const k of known ?? []) {
      if (offers.length >= max) break;
      if (matches(k.text) && !offers.some((o) => sameText(o.text, k.text)) && !items.some((x) => sameText(x.text, k.text))) offers.push({ text: k.text, how: 'remembered', section: k.section, quantity: k.quantity });
    }
    offers.splice(max);
  }

  const reset = () => {
    setText('');
    setKept({});
    setTagsKept(false);
    setChosen(undefined);
    setActive(-1);
  };

  /** Adds the text read, or an offer: brought back by the hub when the list has it or remembers it. */
  const add = async (offer?: Offer) => {
    const s = offer?.text ?? r.text.trim();
    if (!s) return;
    const was = items.find((x) => sameText(x.text, s));
    if (was && !was.done) {
      toast({ tone: 'info', text: t('list.already', { text: was.text }) });
      reset();
      return;
    }
    setBusy(true);
    try {
      const due = dueValue(r.due);
      // An offer brings its own section back unless one was chosen; a text typed goes where the field says.
      const where = chosen !== undefined ? { section: chosen } : offer || !shopping ? {} : section ? { section } : {};
      const it = await shop.add(list, {
        text: s,
        ...(due ? { due } : {}),
        ...(r.quantity ? { quantity: r.quantity } : {}),
        ...(r.person ? { for: [r.person.id] } : {}),
        ...(!offer && tagged.tags.length ? { tags: tagged.tags } : {}),
        ...where,
      });
      if (was?.id === it.id) toast({ tone: 'ok', text: t('list.brought_back', { text: it.text }) });
      onAdded(it);
      reset();
      input.current?.focus();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };

  const key = (e: KeyboardEvent) => {
    if (!offers.length) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActive((a) => (a + 1) % offers.length);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActive((a) => (a <= 0 ? offers.length - 1 : a - 1));
    } else if (e.key === 'Enter' && active >= 0) {
      e.preventDefault();
      void add(offers[active]);
    } else if (e.key === 'Escape') {
      setFocused(false);
    }
  };

  const drop = (k: keyof Kept) => {
    setKept((x) => ({ ...x, [k]: true }));
    input.current?.focus();
  };
  // The section once a word is there to go by.
  const sectionShown = shopping && r.text.trim().length >= 3;
  const chipShown = !!(r.quantity || r.due || r.person || sectionShown || tagged.tags.length);
  const listId = `${id}-offers`;
  const how = { open: t('shop.on_list'), done: t('shop.ticked_off'), remembered: t('shop.before') };
  const nameOf = (s: string | undefined) => {
    const x = s ? sections?.find((y) => y.id === s) : undefined;
    return x ? sectionName(x) : t('shop.other');
  };

  return (
    <form
      class={cx('shop-add', compact && 'is-compact')}
      onSubmit={(e) => {
        e.preventDefault();
        void add();
      }}
    >
      <label class={compact ? 'visually-hidden' : 'field-label'} for={id}>
        {t('list.add_item')}
      </label>
      <div class="shop-add-row">
        <input
          id={id}
          ref={input}
          class="input"
          value={text}
          maxLength={200}
          autoComplete="off"
          placeholder={kind === 'chores' ? exampleFor('shop.placeholder.chores') : t(`shop.placeholder.${kind}`)}
          role="combobox"
          aria-autocomplete="list"
          aria-expanded={offers.length > 0}
          aria-controls={listId}
          aria-activedescendant={active >= 0 ? `${listId}-${active}` : undefined}
          onInput={(e) => setText((e.target as HTMLInputElement).value)}
          onFocus={prepare}
          onBlur={() => setTimeout(() => setFocused(false), 150)}
          onKeyDown={key}
        />
        {compact ? (
          <IconButton icon="plus" type="submit" label={t('common.add')} disabled={busy || !r.text.trim()} class="shop-add-go" />
        ) : (
          <Button type="submit" variant="primary" icon="plus" busy={busy} disabled={!r.text.trim()}>
            {t('common.add')}
          </Button>
        )}
      </div>
      {chipShown && (
        <div class="shop-chips" aria-live="polite">
          {r.quantity && (
            <span class="shop-chip">
              <span class="visually-hidden">{t('shop.chip_quantity')}</span>
              {r.quantity}
              <button type="button" class="shop-chip-x" aria-label={t('shop.chip_keep', { text: r.quantity })} title={t('shop.chip_keep', { text: r.quantity })} onClick={() => drop('quantity')}>
                <Icon name="x" size={14} />
              </button>
            </span>
          )}
          {r.due && (
            <span class="shop-chip">
              <Icon name="clock" size={14} />
              <span class="visually-hidden">{t('shop.chip_due')}</span>
              {dueText(r.due)}
              <button type="button" class="shop-chip-x" aria-label={t('shop.chip_keep_due')} title={t('shop.chip_keep_due')} onClick={() => drop('due')}>
                <Icon name="x" size={14} />
              </button>
            </span>
          )}
          {r.person && (
            <span class="shop-chip">
              <Avatar id={r.person.id} name={r.person.name} size="sm" status={false} />
              {t('shop.for', { name: r.person.name })}
              <button type="button" class="shop-chip-x" aria-label={t('shop.chip_keep', { text: `@${r.person.name}` })} title={t('shop.chip_keep', { text: `@${r.person.name}` })} onClick={() => drop('person')}>
                <Icon name="x" size={14} />
              </button>
            </span>
          )}
          <TagChips
            tags={tagged.tags}
            onDrop={() => {
              setTagsKept(true);
              input.current?.focus();
            }}
          />
          {sectionShown && (
            <label class="shop-chip shop-chip-section">
              {(() => {
                const x = sections!.find((y) => y.id === section);
                return x ? <SectionMark icon={x.icon} color={x.color} size="sm" /> : <Icon name="price" size={14} />;
              })()}
              <span class="visually-hidden">{t('shop.chip_section')}</span>
              <select value={section ?? ''} onChange={(e) => setChosen((e.target as HTMLSelectElement).value || null)}>
                {sections!.map((x) => (
                  <option key={x.id} value={x.id}>
                    {sectionName(x)}
                  </option>
                ))}
                <option value="">{t('shop.other')}</option>
              </select>
              <Icon name="down" size={14} />
            </label>
          )}
        </div>
      )}
      {offers.length > 0 && (
        <ul class="shop-offers" id={listId} role="listbox" aria-label={t('shop.offers')}>
          {offers.map((o, i) => (
            <li
              key={`${o.how}-${o.text}`}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === active}
              class={cx('shop-offer', i === active && 'is-active', o.how === 'open' && 'is-on-list')}
              onPointerDown={(e) => e.preventDefault()}
              onClick={() => void add(o)}
            >
              <Icon name={o.how === 'open' ? 'check' : o.how === 'done' ? 'undo' : 'history'} size={16} />
              <span class="grow">
                {o.text}
                {o.quantity && <span class="muted"> · {o.quantity}</span>}
              </span>
              <span class="small muted shop-offer-how">
                {how[o.how]}
                {shopping && o.how !== 'open' && o.section ? ` · ${nameOf(o.section)}` : ''}
              </span>
            </li>
          ))}
        </ul>
      )}
    </form>
  );
}
