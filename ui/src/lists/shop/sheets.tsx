// The shopping list's sheets, loaded when first opened: a list's sections
// (in the order of a walk through the shop, each with its name, icon and
// colour; added, moved up and down and removed, never two of one name, or
// back to the usual ones) and "I'm going shopping" (who to tell; the trip
// ends when the shopper says so, when the last item is ticked off, or after
// 3 hours).
import { useEffect, useState } from 'preact/hooks';
import type { Person } from '../../api/types';
import { Avatar } from '../../kit/avatar';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, IconButton, SelectField, cx } from '../../kit/kit';
import { toast } from '../../state/toasts';
import { list as joined } from '../../text/format';
import { t } from '../../text/t';
import { type List, warn } from '../api';
import { COLOURS, ICONS, type Section, type SectionIcon, isUsual, sectionName, shop, usualSections } from './api';
import { SectionMark } from './icons';

/** A section as the sheet edits it: `key` keeps a row's identity while its id may still be unknown. */
interface Row {
  key: string;
  id?: string;
  name: string;
  icon: SectionIcon;
  color: string;
}

const usualRows = (): Row[] => usualSections().map((s) => ({ key: s.id, id: s.id, name: '', icon: s.icon, color: s.color }));

/** The name a row shows: its own, else the usual one's in this language. */
const shownName = (r: Row) => r.name.trim() || (r.id && isUsual(r.id) ? sectionName({ id: r.id }) : '');

export function SectionsSheet({ list, sections, onClose, onDone }: { list: string; sections: Section[]; onClose: () => void; onDone: (l: List) => void }) {
  const [rows, setRows] = useState<Row[]>(() => sections.map((s) => ({ key: s.id, id: s.id, name: s.name ?? '', icon: s.icon, color: s.color })));
  const [open, setOpen] = useState<string | null>(null);
  /** A row just added, whose name field takes the focus once it is drawn. */
  const [fresh, setFresh] = useState<string | null>(null);
  useEffect(() => {
    if (!fresh) return;
    document.querySelector<HTMLInputElement>(`[data-section="${fresh}"]`)?.focus();
    setFresh(null);
  }, [fresh]);
  const [busy, setBusy] = useState(false);
  const set = (key: string, change: Partial<Row>) => setRows((rs) => rs.map((r) => (r.key === key ? { ...r, ...change } : r)));
  const moveBy = (i: number, by: -1 | 1) =>
    setRows((rs) => {
      const out = [...rs];
      const [r] = out.splice(i, 1);
      out.splice(i + by, 0, r!);
      return out;
    });
  // Never two of one name; a section of the list's own needs one.
  const twice = new Set<string>();
  const seen = new Set<string>();
  for (const r of rows) {
    const n = shownName(r).toLocaleLowerCase();
    if (!n) continue;
    if (seen.has(n)) twice.add(n);
    seen.add(n);
  }
  const problem = (r: Row) => (!shownName(r) ? t('shop.section_unnamed') : twice.has(shownName(r).toLocaleLowerCase()) ? t('shop.section_twice', { name: shownName(r) }) : null);
  const ok = rows.every((r) => !problem(r));
  const save = async () => {
    setBusy(true);
    try {
      const l = await shop.sections(
        list,
        rows.map((r) => {
          const usual = r.id && isUsual(r.id);
          // A usual section keeps no name of its own while it has the usual one, so that each reader sees it in their language.
          const own = r.name.trim() && !(usual && r.name.trim() === sectionName({ id: r.id! })) ? r.name.trim() : undefined;
          return { ...(r.id ? { id: r.id } : {}), ...(own ? { name: own } : {}), icon: r.icon, color: r.color as Section['color'] };
        }),
      );
      onDone(l);
      toast({ tone: 'ok', text: t('shop.sections_saved') });
      onClose();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };
  const add = () => {
    const key = `new-${Date.now()}`;
    setRows((rs) => [...rs, { key, name: '', icon: 'tag', color: 'slate' }]);
    setOpen(key);
    setFresh(key);
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('shop.sections')}
      description={t('shop.sections_text')}
      onSubmit={() => ok && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!ok}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <ol class="shop-sections">
        {rows.map((r, i) => {
          const err = problem(r);
          return (
            <li key={r.key} class={cx('shop-section-row', err && 'has-error')}>
              <div class="shop-section-line">
                <button type="button" class="shop-section-look" aria-expanded={open === r.key} aria-label={t('shop.section_look', { name: shownName(r) || t('shop.section_new') })} title={t('shop.section_look', { name: shownName(r) || t('shop.section_new') })} onClick={() => setOpen(open === r.key ? null : r.key)}>
                  <SectionMark icon={r.icon} color={r.color} />
                </button>
                <input
                  class="input"
                  data-section={r.key}
                  value={r.name || (r.id && isUsual(r.id) ? sectionName({ id: r.id }) : '')}
                  maxLength={40}
                  aria-label={t('shop.section_name')}
                  aria-invalid={err ? true : undefined}
                  onInput={(e) => set(r.key, { name: (e.target as HTMLInputElement).value })}
                />
                <IconButton icon="up" size="sm" label={t('shop.section_up', { name: shownName(r) })} disabled={i === 0} onClick={() => moveBy(i, -1)} />
                <IconButton icon="down" size="sm" label={t('shop.section_down', { name: shownName(r) })} disabled={i === rows.length - 1} onClick={() => moveBy(i, 1)} />
                <IconButton icon="trash" size="sm" label={t('shop.section_remove', { name: shownName(r) })} onClick={() => setRows((rs) => rs.filter((x) => x.key !== r.key))} />
              </div>
              {err && (
                <p class="field-error" role="alert">
                  <Icon name="warn" size={14} />
                  {err}
                </p>
              )}
              {open === r.key && (
                <div class="shop-look">
                  <div class="shop-icons" role="radiogroup" aria-label={t('shop.section_icon')}>
                    {ICONS.map((ic) => (
                      <button type="button" key={ic} role="radio" aria-checked={ic === r.icon} class="shop-pick" aria-label={t(`shop.icon.${ic}`)} title={t(`shop.icon.${ic}`)} onClick={() => set(r.key, { icon: ic })}>
                        <SectionMark icon={ic} color={r.color} />
                      </button>
                    ))}
                  </div>
                  <div class="shop-icons" role="radiogroup" aria-label={t('shop.section_colour')}>
                    {COLOURS.map((c) => (
                      <button type="button" key={c} role="radio" aria-checked={c === r.color} class="shop-pick" aria-label={t(`colour.${c}`)} title={t(`colour.${c}`)} onClick={() => set(r.key, { color: c })}>
                        <span class={cx('shop-swatch', `c-${c}`)} />
                      </button>
                    ))}
                  </div>
                </div>
              )}
            </li>
          );
        })}
      </ol>
      <p class="field-hint">{t('shop.sections_hint')}</p>
      <div class="cluster">
        <Button icon="plus" onClick={add} disabled={rows.length >= 30}>
          {t('shop.section_add')}
        </Button>
        <Button variant="ghost" onClick={() => setRows(usualRows())}>
          {t('shop.sections_usual')}
        </Button>
      </div>
    </Dialog>
  );
}

export function TripSheet({ list, people, stores, onClose, onDone }: { list: string; people: Person[]; stores?: NonNullable<List['stores']>; onClose: () => void; onDone: (l: List) => void }) {
  const [tell, setTell] = useState<Set<string>>(() => new Set(people.map((p) => p.id)));
  // The store whose order the list follows, when it has stores (More options).
  const [store, setStore] = useState('');
  const [busy, setBusy] = useState(false);
  const go = async () => {
    setBusy(true);
    try {
      const l = await shop.go(list, [...tell], store || undefined);
      onDone(l);
      const told = people.filter((p) => l.trip?.tell.includes(p.id)).map((p) => p.name);
      toast({ tone: 'ok', text: told.length ? t('shop.trip_told', { names: joined(told), count: told.length }) : t('shop.trip_started') });
      onClose();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };
  const flip = (id: string) =>
    setTell((s) => {
      const n = new Set(s);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('shop.going')}
      description={t('shop.going_text')}
      onSubmit={() => void go()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" icon="cart" busy={busy}>
            {tell.size ? t('shop.go_tell', { count: tell.size }) : t('shop.go')}
          </Button>
        </>
      }
    >
      {people.length > 0 ? (
        <fieldset class="stack-sm">
          <legend class="field-label">{t('shop.tell')}</legend>
          <ul class="shop-tell">
            {people.map((p) => (
              <li key={p.id}>
                <label class="shop-tell-row">
                  <input type="checkbox" class="list-check" checked={tell.has(p.id)} onChange={() => flip(p.id)} />
                  <Avatar id={p.id} name={p.name} colour={p.colour} size="sm" status={false} />
                  <span class="grow">{p.name}</span>
                </label>
              </li>
            ))}
          </ul>
        </fieldset>
      ) : (
        <p class="muted">{t('shop.tell_nobody')}</p>
      )}
      {!!stores?.length && (
        <SelectField label={t('lmore.trip_store')} value={store} onValue={setStore} options={[{ value: '', label: t('lmore.order_list') }, ...stores.map((s) => ({ value: s.id, label: s.name }))]} hint={t('lmore.trip_store_hint')} />
      )}
    </Dialog>
  );
}
