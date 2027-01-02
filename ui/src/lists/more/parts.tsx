// More options' parts, loaded when the person's switch is on (marks.tsx):
// an item sheet's group (steps, tags, "show it N days before it is due",
// stars, who takes turns, a price, a photo made in the browser as a
// person's picture is), the bar of a list's sheets, and those sheets:
// saved views, stores with their order of the sections, rewards, and
// templates (the household's own, kept with a list, and a few of the UI's
// in the person's language) to fill a list or start a new one from.
import { useEffect, useRef, useState } from 'preact/hooks';
import { Avatar } from '../../kit/avatar';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { lazyPart } from '../../kit/lazy';
import { Button, IconButton, Segmented, SelectField, TextField, cx } from '../../kit/kit';
import { Unread } from '../../kit/unread';
import { errorText } from '../../state/errors';
import { toast } from '../../state/toasts';
import { list as joined, num } from '../../text/format';
import { lang, perLanguage, t } from '../../text/t';
import { type Item, type Kind, type List, warn } from '../api';
import { type Section, sectionName } from '../shop/api';
import { personName, usePeople } from '../todo/who';
import { type Every, type Step, type Store, type TemplateItem, type TemplateSummary, type View, type Window, asTemplateItem, more, photoUrl } from './api';
import { askedForGroup, offers, priceText } from './marks';

const PictureEditor = lazyPart(() => import('../../people/PictureEditor').then((m) => m.PictureEditor));

/** What the group adds to the sheet's change, only what changed. */
export type Collect = () => Record<string, unknown>;

const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/** Tags as typed: words, with or without #, between spaces or commas. */
export function tagsOf(s: string): string[] {
  const out: string[] = [];
  for (const w of s.split(/[\s,]+/)) {
    const g = w.replace(/^#+/, '').trim();
    if (g && !out.some((x) => x.toLocaleLowerCase() === g.toLocaleLowerCase())) out.push(g.slice(0, 32));
  }
  return out.slice(0, 10);
}

/** A price as typed, in either decimal mark, with or without a thousands mark: a number from 0 to a million, or none. */
export function priceOf(s: string): number | null | undefined {
  let x = s.trim().replace(/[\s'’]/g, '');
  // With both marks, the first is the thousands mark ("1.234,50", "1,234.50").
  if (x.includes(',') && x.includes('.')) x = x.replace(x.indexOf(',') < x.indexOf('.') ? /,/g : /\./g, '');
  x = x.replace(',', '.');
  if (!x) return null;
  const n = Number(x);
  return Number.isFinite(n) && n >= 0 && n <= 1_000_000 ? Math.round(n * 1000) / 1000 : undefined;
}

// ------------------------------------------------------------------ an item's group

export function ItemMore({ list, kind, item, register, onItem }: { list: string; kind: Kind; item: Item; register: (c: Collect) => void; onItem: (x: Item) => void }) {
  const o = offers(kind);
  const people = usePeople();
  const [steps, setSteps] = useState<Step[] | null>(item.steps ? null : []);
  const [was, setWas] = useState<Step[]>([]);
  /** Why the steps could not be read: they are then neither shown nor saved. */
  const [unread, setUnread] = useState<string>();
  const [next, setNext] = useState('');
  const [tags, setTags] = useState((item.tags ?? []).map((g) => `#${g}`).join(' '));
  const [before, setBefore] = useState(item.show_before ? String(item.show_before) : '');
  const [stars, setStars] = useState(item.stars ?? 0);
  const [turns, setTurns] = useState<string[]>(item.rotate?.people ?? []);
  const [every, setEvery] = useState<Every>(item.rotate?.every ?? 'week');
  // The price as the person writes a number, without a thousands mark, so that it reads back as typed.
  const [price, setPrice] = useState(item.price !== undefined ? String(item.price).replace('.', num(1.5, 1).charAt(1)) : '');
  const [now, setNow] = useState(item);
  const [photo, setPhoto] = useState(false);
  const top = useRef<HTMLDivElement>(null);
  // The steps are on disk: read when the group opens.
  const readSteps = () =>
    more.one(list, item.id).then(
      (x) => {
        setSteps(x.step_list ?? []);
        setWas(x.step_list ?? []);
        setUnread(undefined);
      },
      (e) => setUnread(errorText(e)),
    );
  useEffect(() => {
    if (item.steps) void readSteps();
  }, [item.id]);
  // Shown when "More options for this item" was chosen: the group comes into view.
  useEffect(() => {
    if (!askedForGroup.now) return;
    askedForGroup.now = false;
    top.current?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  }, []);
  const priceN = priceOf(price);
  register(() => {
    const b: Record<string, unknown> = {};
    if (steps !== null) {
      const s = steps.filter((x) => x.text.trim()).map((x) => ({ text: x.text.trim(), done: !!x.done }));
      if (!same(s, was.map((x) => ({ text: x.text, done: !!x.done })))) b.step_list = s.length ? s : null;
    }
    const g = tagsOf(tags);
    if (!same(g, item.tags ?? [])) b.tags = g.length ? g : null;
    const n = Math.round(Number(before));
    const sb = before.trim() && n >= 1 ? Math.min(366, n) : null;
    if ((sb ?? null) !== (item.show_before ?? null)) b.show_before = sb;
    if ((stars || null) !== (item.stars ?? null)) b.stars = stars || null;
    const r = turns.length >= 2 ? { people: turns, every } : null;
    if (!same(r, item.rotate ? { people: item.rotate.people, every: item.rotate.every } : null)) b.rotate = r;
    if (priceN !== undefined && priceN !== (item.price ?? null)) b.price = priceN;
    return b;
  });
  const setStep = (i: number, s: Partial<Step>) => setSteps((cur) => (cur ?? []).map((x, k) => (k === i ? { ...x, ...s } : x)));
  const addStep = () => {
    const s = next.trim();
    if (!s || (steps?.length ?? 0) >= 20) return;
    setSteps((cur) => [...(cur ?? []), { text: s.slice(0, 200), done: false }]);
    setNext('');
  };
  const pickTurn = (id: string) => setTurns((cur) => (cur.includes(id) ? cur.filter((x) => x !== id) : cur.length >= 10 ? cur : [...cur, id]));
  const savePhoto = async (b: Blob) => {
    const x = await more.photo(list, item.id, b);
    setNow(x);
    onItem(x);
  };
  const removePhoto = async () => {
    const x = await more.unphoto(list, item.id);
    setNow(x);
    onItem(x);
  };
  return (
    <div class="lmore-group" ref={top}>
      <h3 class="lmore-group-title">
        <Icon name="layers" size={16} />
        {t('lmore.group')}
      </h3>
      {o.steps && (
        <fieldset class="field lmore-steps-edit">
          <legend class="field-label">{t('lmore.steps')}</legend>
          {unread ? (
            <Unread text={t('common.unread', { why: unread })} again={readSteps} />
          ) : steps === null ? (
            <p class="muted small" aria-busy="true">
              {t('lmore.steps_reading')}
            </p>
          ) : (
            <ul class="lmore-step-rows">
              {steps.map((s, i) => (
                <li key={i} class="lmore-step-row">
                  <input type="checkbox" class="list-check" checked={!!s.done} aria-label={s.text} onChange={() => setStep(i, { done: !s.done })} />
                  <input class="input" value={s.text} maxLength={200} aria-label={t('lmore.step_n', { n: i + 1 })} onInput={(e) => setStep(i, { text: (e.target as HTMLInputElement).value })} />
                  <IconButton icon="x" size="sm" variant="ghost" label={t('lmore.step_remove', { text: s.text })} onClick={() => setSteps((cur) => (cur ?? []).filter((_, k) => k !== i))} />
                </li>
              ))}
            </ul>
          )}
          {steps !== null && steps.length < 20 && (
            <div class="lmore-step-add">
              <input
                class="input"
                value={next}
                maxLength={200}
                placeholder={t('lmore.step_add')}
                aria-label={t('lmore.step_add')}
                onInput={(e) => setNext((e.target as HTMLInputElement).value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    addStep();
                  }
                }}
              />
              <IconButton icon="plus" size="sm" label={t('lmore.step_add')} disabled={!next.trim()} onClick={addStep} />
            </div>
          )}
          <p class="field-hint">{t('lmore.steps_hint')}</p>
        </fieldset>
      )}
      <TextField label={t('lmore.tags')} value={tags} onValue={setTags} placeholder="#garden #tools" hint={t('lmore.tags_hint')} />
      {o.later && (
        <TextField
          label={t('lmore.show_before')}
          type="number"
          min={1}
          max={366}
          value={before}
          onValue={setBefore}
          class="lmore-days"
          suffix={t('lmore.days_before', { count: Math.max(1, Math.round(Number(before)) || 1) })}
          hint={item.due ? t('lmore.show_before_hint') : t('lmore.show_before_needs_date')}
        />
      )}
      {o.stars && (
        <div class="field">
          <span class="field-label" id={`lmore-stars-${item.id}`}>
            {t('lmore.stars')}
          </span>
          <div class="chips" role="group" aria-labelledby={`lmore-stars-${item.id}`}>
            {[0, 1, 2, 3, 5].map((n) => (
              <button type="button" key={n} class={cx('chip', stars === n && 'is-on')} aria-pressed={stars === n} onClick={() => setStars(n)}>
                {n ? (
                  <>
                    <Icon name="star" size={14} />
                    {num(n)}
                  </>
                ) : (
                  t('lmore.stars_none')
                )}
              </button>
            ))}
          </div>
          <p class="field-hint">{t('lmore.stars_hint')}</p>
        </div>
      )}
      {o.turns && people.length > 1 && (
        <div class="field">
          <span class="field-label">{t('lmore.turns')}</span>
          <div class="todo-people" role="group" aria-label={t('lmore.turns')}>
            {people.map((p) => {
              const at = turns.indexOf(p.id);
              return (
                <button type="button" class={cx('todo-pick', at >= 0 && 'is-on')} aria-pressed={at >= 0} key={p.id} onClick={() => pickTurn(p.id)}>
                  <Avatar id={p.id} name={p.name} colour={p.colour} size="md" status={false} />
                  <span>{p.name}</span>
                  {at >= 0 && <span class="lmore-turn-n">{num(at + 1)}</span>}
                </button>
              );
            })}
          </div>
          {turns.length >= 2 && (
            <>
              <Segmented
                label={t('lmore.turns_every')}
                value={every}
                onChange={setEvery}
                options={(['done', 'day', 'week', 'month'] as const).map((e) => ({ value: e, label: t(`lmore.every.${e}`) }))}
              />
              <p class="field-hint">{t(`lmore.turns_said.${every}`, { names: joined(turns.map(personName)) })}</p>
            </>
          )}
          {turns.length < 2 && <p class="field-hint">{t('lmore.turns_hint')}</p>}
        </div>
      )}
      {o.price && (
        <TextField
          label={t('lmore.price')}
          value={price}
          onValue={setPrice}
          inputMode="decimal"
          error={priceN === undefined ? t('lmore.price_bad') : null}
          hint={priceN ? t('lmore.price_hint', { price: priceText(priceN) }) : t('lmore.price_hint_none')}
        />
      )}
      <div class="field">
        <span class="field-label">{t('lmore.photo')}</span>
        <div class="cluster">
          {now.photo && <img class="lmore-photo-small" src={photoUrl(list, now)} alt={t('lmore.photo_of', { text: now.text })} width={72} height={72} />}
          <Button size="sm" icon={now.photo ? 'pencil' : 'plus'} onClick={() => setPhoto(true)}>
            {now.photo ? t('lmore.photo_change') : t('lmore.photo_add')}
          </Button>
        </div>
        <p class="field-hint">{t('lmore.photo_hint')}</p>
      </div>
      {photo && (
        <PictureEditor
          person=""
          name={now.text}
          has={!!now.photo}
          square
          title={t('lmore.photo_title', { text: now.text })}
          words={{ intro: t('lmore.photo_intro'), saved: t('lmore.photo_saved'), removed: t('lmore.photo_removed'), remove: t('lmore.photo_remove') }}
          save={savePhoto}
          remove={removePhoto}
          onClose={() => setPhoto(false)}
        />
      )}
    </div>
  );
}

// ------------------------------------------------------------------ a list's sheets

type Sheet = 'views' | 'stores' | 'rewards' | 'templates' | null;

/** The buttons of a list's sheets of More options, above its items. */
export function MoreBar({ list, kind, items, sections, configure, onList, onItems }: { list: List; kind: Kind; items: Item[]; sections?: Section[]; configure: boolean; onList: (l: List) => void; onItems: (x: Item[]) => void }) {
  const [sheet, setSheet] = useState<Sheet>(null);
  const close = () => setSheet(null);
  return (
    <div class="cluster lmore-bar" role="group" aria-label={t('lmore.switch')}>
      <Button size="sm" variant="ghost" icon="filter" onClick={() => setSheet('views')}>
        {t('lmore.views')}
      </Button>
      {kind === 'shopping' && (
        <Button size="sm" variant="ghost" icon="cart" onClick={() => setSheet('stores')}>
          {t('lmore.stores')}
        </Button>
      )}
      {kind === 'chores' && configure && (
        <Button size="sm" variant="ghost" icon="star" onClick={() => setSheet('rewards')}>
          {t('lmore.rewards')}
        </Button>
      )}
      <Button size="sm" variant="ghost" icon="copy" onClick={() => setSheet('templates')}>
        {t('lmore.templates')}
      </Button>
      {sheet === 'views' && <ViewsSheet list={list} onClose={close} onDone={onList} />}
      {sheet === 'stores' && <StoresSheet list={list} sections={sections ?? []} onClose={close} onDone={onList} />}
      {sheet === 'rewards' && <RewardsSheet list={list} onClose={close} onDone={onList} />}
      {sheet === 'templates' && <TemplatesSheet list={list} kind={kind} items={items} onClose={close} onItems={onItems} />}
    </div>
  );
}

/** Up and down buttons for a row of a sheet. */
function Moves({ i, n, label, move }: { i: number; n: number; label: string; move: (from: number, to: number) => void }) {
  return (
    <>
      <IconButton icon="up" size="sm" variant="ghost" label={t('lmore.up', { name: label })} disabled={i === 0} onClick={() => move(i, i - 1)} />
      <IconButton icon="down" size="sm" variant="ghost" label={t('lmore.down', { name: label })} disabled={i === n - 1} onClick={() => move(i, i + 1)} />
    </>
  );
}

function moved<T>(rows: T[], from: number, to: number): T[] {
  const out = [...rows];
  const [x] = out.splice(from, 1);
  out.splice(to, 0, x!);
  return out;
}

/** Saves a sheet: busy meanwhile, closed when done, the problem said when not. */
function useSave(onClose: () => void) {
  const [busy, setBusy] = useState(false);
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
  return [busy, run] as const;
}

function SheetFooter({ busy, onClose, disabled }: { busy: boolean; onClose: () => void; disabled?: boolean }) {
  return (
    <>
      <Button onClick={onClose}>{t('common.cancel')}</Button>
      <Button type="submit" variant="primary" busy={busy} disabled={disabled}>
        {t('common.save')}
      </Button>
    </>
  );
}

const nameTaken = (names: string[], i: number) => names.some((n, k) => k !== i && n.trim() && n.trim().toLocaleLowerCase() === names[i]!.trim().toLocaleLowerCase());

function ViewsSheet({ list, onClose, onDone }: { list: List; onClose: () => void; onDone: (l: List) => void }) {
  const people = usePeople();
  const [rows, setRows] = useState<(View & { tagText: string })[]>(() => (list.views ?? []).map((v) => ({ ...v, tagText: (v.tags ?? []).map((g) => `#${g}`).join(' ') })));
  const [busy, run] = useSave(onClose);
  const set = (i: number, v: Partial<View & { tagText: string }>) => setRows((r) => r.map((x, k) => (k === i ? { ...x, ...v } : x)));
  const names = rows.map((r) => r.name);
  const ok = rows.every((r, i) => r.name.trim() && !nameTaken(names, i));
  const save = () =>
    run(async () => {
      onDone(
        await more.views(
          list.id,
          rows.map((r) => {
            const tags = tagsOf(r.tagText);
            return { ...(r.id ? { id: r.id } : {}), name: r.name.trim(), ...(r.for ? { for: r.for } : {}), ...(tags.length ? { tags } : {}), ...(r.due ? { due: r.due } : {}) };
          }),
        ),
      );
    });
  const whom = [{ value: '', label: t('lmore.view_anyone') }, { value: 'me', label: t('lmore.view_me') }, ...people.map((p) => ({ value: p.id, label: p.name }))];
  const due: { value: Window | ''; label: string }[] = [{ value: '', label: t('lmore.due.any') }, ...(['late', 'today', 'week', 'month', 'undated'] as const).map((w) => ({ value: w, label: t(`lmore.due.${w}`) }))];
  return (
    <Dialog open onClose={onClose} title={t('lmore.views')} description={t('lmore.views_text')} onSubmit={() => ok && void save()} footer={<SheetFooter busy={busy} onClose={onClose} disabled={!ok} />}>
      <ul class="lmore-rows">
        {rows.map((r, i) => (
          <li key={r.id || i} class="lmore-row">
            <div class="lmore-row-head">
              <TextField label={t('lmore.view_name')} value={r.name} onValue={(v) => set(i, { name: v })} maxLength={40} error={nameTaken(names, i) ? t('lmore.name_taken') : null} />
              <IconButton icon="trash" variant="ghost" label={t('lmore.remove', { name: r.name })} onClick={() => setRows((x) => x.filter((_, k) => k !== i))} />
            </div>
            <div class="form-row">
              <SelectField label={t('lmore.view_for')} value={r.for ?? ''} onValue={(v) => set(i, { for: v || undefined })} options={whom} />
              <SelectField label={t('lmore.view_due')} value={r.due ?? ''} onValue={(v) => set(i, { due: (v || undefined) as Window | undefined })} options={due} />
            </div>
            <TextField label={t('lmore.view_tags')} value={r.tagText} onValue={(v) => set(i, { tagText: v })} placeholder="#garden" hint={t('lmore.view_tags_hint')} />
          </li>
        ))}
      </ul>
      {rows.length < 10 && (
        <Button icon="plus" onClick={() => setRows((r) => [...r, { id: '', name: '', tagText: '' }])}>
          {t('lmore.view_add')}
        </Button>
      )}
    </Dialog>
  );
}

function StoresSheet({ list, sections, onClose, onDone }: { list: List; sections: Section[]; onClose: () => void; onDone: (l: List) => void }) {
  const ordered = (s: Pick<Store, 'order'>) => [...s.order.filter((id) => sections.some((x) => x.id === id)), ...sections.map((x) => x.id).filter((id) => !s.order.includes(id))];
  const [rows, setRows] = useState<Store[]>(() => (list.stores ?? []).map((s) => ({ ...s, order: ordered(s) })));
  const [open, setOpen] = useState<number>(rows.length ? 0 : -1);
  const [busy, run] = useSave(onClose);
  const names = rows.map((r) => r.name);
  const ok = rows.every((r, i) => r.name.trim() && !nameTaken(names, i));
  const set = (i: number, s: Partial<Store>) => setRows((r) => r.map((x, k) => (k === i ? { ...x, ...s } : x)));
  const save = () => run(async () => onDone(await more.stores(list.id, rows.map((r) => ({ ...(r.id ? { id: r.id } : {}), name: r.name.trim(), order: r.order })))));
  const nameOf = (id: string) => {
    const s = sections.find((x) => x.id === id);
    return s ? sectionName(s) : id;
  };
  return (
    <Dialog open onClose={onClose} title={t('lmore.stores')} description={t('lmore.stores_text')} onSubmit={() => ok && void save()} footer={<SheetFooter busy={busy} onClose={onClose} disabled={!ok} />}>
      <ul class="lmore-rows">
        {rows.map((r, i) => (
          <li key={r.id || i} class="lmore-row">
            <div class="lmore-row-head">
              <TextField label={t('lmore.store_name')} value={r.name} onValue={(v) => set(i, { name: v })} maxLength={40} error={nameTaken(names, i) ? t('lmore.name_taken') : null} />
              <IconButton icon="trash" variant="ghost" label={t('lmore.remove', { name: r.name })} onClick={() => setRows((x) => x.filter((_, k) => k !== i))} />
            </div>
            <button type="button" class="chip-more" aria-expanded={open === i} onClick={() => setOpen(open === i ? -1 : i)}>
              {open === i ? t('lmore.store_order_hide') : t('lmore.store_order', { first: joined(r.order.slice(0, 3).map(nameOf)) })}
            </button>
            {open === i && (
              <ol class="lmore-order">
                {r.order.map((id, k) => (
                  <li key={id} class="lmore-order-row">
                    <span class="num muted">{num(k + 1)}</span>
                    <span class="grow">{nameOf(id)}</span>
                    <Moves i={k} n={r.order.length} label={nameOf(id)} move={(a, b) => set(i, { order: moved(r.order, a, b) })} />
                  </li>
                ))}
              </ol>
            )}
          </li>
        ))}
      </ul>
      {rows.length < 10 && (
        <Button
          icon="plus"
          onClick={() => {
            setRows((r) => [...r, { id: '', name: '', order: sections.map((s) => s.id) }]);
            setOpen(rows.length);
          }}
        >
          {t('lmore.store_add')}
        </Button>
      )}
    </Dialog>
  );
}

const REWARD_ICONS = ['🍦', '🎬', '🎮', '📱', '🍕', '🧁', '🎁', '⚽', '🛝', '📚', '🌙', '💶'];

function RewardsSheet({ list, onClose, onDone }: { list: List; onClose: () => void; onDone: (l: List) => void }) {
  const [rows, setRows] = useState(() => (list.rewards ?? []).map((r) => ({ ...r, starsText: String(r.stars) })));
  const [busy, run] = useSave(onClose);
  const names = rows.map((r) => r.name);
  const starsOk = (s: string) => /^\d{1,3}$/.test(s.trim()) && Number(s) >= 1;
  const ok = rows.every((r, i) => r.name.trim() && !nameTaken(names, i) && starsOk(r.starsText));
  const set = (i: number, v: Partial<(typeof rows)[number]>) => setRows((r) => r.map((x, k) => (k === i ? { ...x, ...v } : x)));
  const save = () => run(async () => onDone(await more.rewards(list.id, rows.map((r) => ({ ...(r.id ? { id: r.id } : {}), name: r.name.trim(), stars: Number(r.starsText), ...(r.icon ? { icon: r.icon } : {}) })))));
  return (
    <Dialog open onClose={onClose} title={t('lmore.rewards')} description={t('lmore.rewards_text')} onSubmit={() => ok && void save()} footer={<SheetFooter busy={busy} onClose={onClose} disabled={!ok} />}>
      <ul class="lmore-rows">
        {rows.map((r, i) => (
          <li key={r.id || i} class="lmore-row">
            <div class="lmore-row-head">
              <TextField label={t('lmore.reward_name')} value={r.name} onValue={(v) => set(i, { name: v })} maxLength={40} error={nameTaken(names, i) ? t('lmore.name_taken') : null} />
              <TextField label={t('lmore.reward_stars')} type="number" min={1} max={999} value={r.starsText} onValue={(v) => set(i, { starsText: v })} class="lmore-reward-stars" error={starsOk(r.starsText) ? null : t('lmore.reward_stars_bad')} />
              <IconButton icon="trash" variant="ghost" label={t('lmore.remove', { name: r.name })} onClick={() => setRows((x) => x.filter((_, k) => k !== i))} />
            </div>
            <div class="todo-icons" role="group" aria-label={t('lmore.reward_icon')}>
              {REWARD_ICONS.map((x) => (
                <button type="button" key={x} class={cx('todo-icon-pick', r.icon === x && 'is-on')} aria-pressed={r.icon === x} onClick={() => set(i, { icon: r.icon === x ? undefined : x })}>
                  {x}
                </button>
              ))}
            </div>
          </li>
        ))}
      </ul>
      {rows.length < 20 && (
        <Button icon="plus" onClick={() => setRows((r) => [...r, { id: '', name: '', stars: 10, starsText: '10' }])}>
          {t('lmore.reward_add')}
        </Button>
      )}
    </Dialog>
  );
}

// ------------------------------------------------------------------ templates

/** A template the UI brings, in the person's language. */
export interface Builtin {
  id: string;
  name: string;
  kind: Kind;
  items: TemplateItem[];
}

const builtins = perLanguage(import.meta.glob<{ default: Builtin[] }>('./templates/*.ts'));

/** The UI's templates in the person's language, English for any other. */
export function useBuiltins(): Builtin[] {
  const [b, setB] = useState<Builtin[]>([]);
  useEffect(() => {
    void (builtins.get(lang.value) ?? builtins.get('en')!)().then((m) => setB(m.default), () => undefined);
  }, [lang.value]);
  return b;
}

/** Templates to choose from: the household's own, then the UI's, those of the kind first. */
function useChoices(kind: Kind) {
  const [own, setOwn] = useState<TemplateSummary[] | null>(null);
  const built = useBuiltins();
  const reload = () => more.templates().then(setOwn, () => setOwn([]));
  useEffect(() => void reload(), []);
  const ofKind = [...built.filter((b) => b.kind === kind), ...built.filter((b) => b.kind !== kind)];
  return { own, built: ofKind, reload };
}

/** A template chosen: one of a list's (`list:template`) or one of the UI's (`ui:id`). */
export type Chosen = string;

/** Fills a list from a template chosen; answers the items as they are now. */
export async function fillFrom(list: string, chosen: Chosen, built: Builtin[]): Promise<Item[]> {
  const [from, id] = chosen.split(':') as [string, string];
  const r = from === 'ui' ? await more.fill(list, { items: built.find((b) => b.id === id)?.items ?? [] }) : await more.fill(list, { list: from, template: id });
  if (r.skipped) toast({ tone: 'warn', text: t('lmore.fill_full', { count: r.skipped }) });
  return r.items;
}

/** "Start from a template", in the sheet that adds a list: the choice and what it would add. */
export function StartFrom({ kind, value, onValue }: { kind: Kind; value: Chosen; onValue: (v: Chosen, built: Builtin[]) => void }) {
  const { own, built } = useChoices(kind);
  const options = [
    { value: '', label: t('lmore.start_empty') },
    ...(own ?? []).map((x) => ({ value: `${x.list}:${x.id}`, label: t('lmore.template_count', { name: x.name, count: x.items }), group: t('lmore.templates_own') })),
    ...built.map((b) => ({ value: `ui:${b.id}`, label: t('lmore.template_count', { name: b.name, count: b.items.length }), group: t('lmore.templates_ui') })),
  ];
  return <SelectField label={t('lmore.start_from')} value={value} onValue={(v) => onValue(v, built)} options={options} hint={t('lmore.start_from_hint')} />;
}

function TemplatesSheet({ list, kind, items, onClose, onItems }: { list: List; kind: Kind; items: Item[]; onClose: () => void; onItems: (x: Item[]) => void }) {
  const { own, built, reload } = useChoices(kind);
  const [name, setName] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const open = items.filter((x) => !x.done);
  const mine = (own ?? []).filter((x) => x.list === list.id);
  const others = (own ?? []).filter((x) => x.list !== list.id);
  const taken = mine.some((x) => x.name.toLocaleLowerCase() === name.trim().toLocaleLowerCase());
  const act = async (key: string, f: () => Promise<void>) => {
    setBusy(key);
    try {
      await f();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(null);
    }
  };
  const use = (chosen: Chosen, label: string) =>
    act(chosen, async () => {
      const x = await fillFrom(list.id, chosen, built);
      onItems(x);
      toast({ tone: 'ok', text: t('lmore.filled', { name: label, count: x.length }) });
      onClose();
    });
  const keep = () =>
    act('keep', async () => {
      await more.keep(list.id, { name: name.trim(), items: open.slice(0, 100).map(asTemplateItem) });
      setName('');
      toast({ tone: 'ok', text: t('lmore.kept', { name: name.trim() }) });
      await reload();
    });
  const drop = (x: TemplateSummary) =>
    act(x.id, async () => {
      await more.drop(x.list, x.id);
      await reload();
    });
  const row = (key: Chosen, label: string, count: number, extra?: preact.ComponentChildren) => (
    <li key={key} class="lmore-template">
      <span class="grow">
        <span class="row-title">{label}</span>
        <span class="small muted">{t('lmore.items_count', { count })}</span>
      </span>
      {extra}
      <Button size="sm" busy={busy === key} onClick={() => void use(key, label)}>
        {t('lmore.fill')}
      </Button>
    </li>
  );
  return (
    <Dialog open onClose={onClose} title={t('lmore.templates')} description={t('lmore.templates_text')}>
      <form
        class="lmore-keep"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim() && !taken && open.length) void keep();
        }}
      >
        <TextField label={t('lmore.keep')} value={name} onValue={setName} maxLength={40} placeholder={t('lmore.keep_placeholder')} error={taken ? t('lmore.name_taken') : null} hint={open.length ? t('lmore.keep_hint', { count: Math.min(100, open.length) }) : t('lmore.keep_none')} />
        <Button type="submit" icon="copy" busy={busy === 'keep'} disabled={!name.trim() || taken || !open.length || mine.length >= 10}>
          {t('lmore.keep_go')}
        </Button>
      </form>
      {own === null && <p class="muted" aria-busy="true" />}
      {mine.length > 0 && (
        <section>
          <h3 class="control-title">{t('lmore.templates_here')}</h3>
          <ul class="lmore-templates">{mine.map((x) => row(`${x.list}:${x.id}`, x.name, x.items, <IconButton icon="trash" size="sm" variant="ghost" label={t('lmore.remove', { name: x.name })} onClick={() => void drop(x)} />))}</ul>
        </section>
      )}
      {others.length > 0 && (
        <section>
          <h3 class="control-title">{t('lmore.templates_own')}</h3>
          <ul class="lmore-templates">{others.map((x) => row(`${x.list}:${x.id}`, x.name, x.items))}</ul>
        </section>
      )}
      {built.length > 0 && (
        <section>
          <h3 class="control-title">{t('lmore.templates_ui')}</h3>
          <ul class="lmore-templates">{built.map((b) => row(`ui:${b.id}`, b.name, b.items.length))}</ul>
        </section>
      )}
    </Dialog>
  );
}
