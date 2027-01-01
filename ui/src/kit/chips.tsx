// A row of chips that stays short. More than four: the first four (and any
// that is on, wherever it is in the list) with "See all", which shows the
// rest; open, a list of more than ten gets a search field above it. Fewer
// than five are all shown, as before. Used for a device's options (effects,
// stored scenes, modes), which can run to a hundred.
import { Fragment, type ComponentChildren } from 'preact';
import { useState } from 'preact/hooks';
import { t } from '../text/t';

/** Chips shown before "See all". */
export const CHIPS_SHOWN = 4;
/** Chips above which an open list gets a search field. */
export const CHIPS_SEARCH = 10;

export function ChipList<T>({
  items,
  keyOf,
  textOf,
  isOn,
  render,
  label,
  role = 'group',
}: {
  items: T[];
  keyOf: (x: T) => string;
  textOf: (x: T) => string;
  isOn: (x: T) => boolean;
  render: (x: T) => ComponentChildren;
  label: string;
  role?: 'group' | 'radiogroup';
}) {
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState('');
  const long = items.length > CHIPS_SHOWN;
  const wanted = q.trim().toLocaleLowerCase();
  const shown = !long ? items : open ? items.filter((x) => !wanted || textOf(x).toLocaleLowerCase().includes(wanted)) : items.filter((x, i) => i < CHIPS_SHOWN || isOn(x));
  return (
    <div class="chip-list">
      {open && items.length > CHIPS_SEARCH && (
        <input
          class="input chip-search"
          type="search"
          value={q}
          placeholder={t('chips.find')}
          aria-label={t('chips.find_in', { list: label })}
          onInput={(e) => setQ((e.target as HTMLInputElement).value)}
        />
      )}
      <div class="chips" role={role} aria-label={label}>
        {shown.map((x) => (
          <Fragment key={keyOf(x)}>{render(x)}</Fragment>
        ))}
        {open && wanted && !shown.length && <span class="muted small">{t('chips.none')}</span>}
      </div>
      {long && (
        <button
          type="button"
          class="chip-more"
          aria-expanded={open}
          onClick={(e) => {
            e.stopPropagation();
            setOpen(!open);
            setQ('');
          }}
        >
          {open ? t('chips.fewer') : t('chips.all', { count: items.length })}
        </button>
      )}
    </div>
  );
}
