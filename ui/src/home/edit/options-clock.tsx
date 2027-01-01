// A clock card's places, in its sheet: the home's time and any city's,
// in the order they show (the first large), each with a label of one's own
// ("London:", "LDN:") or its city's name; moved up and down, removed, and
// added by finding a city among the time zones this browser knows, by its
// name in the UI's language too (Wien; München, which keeps its name as the
// label). Kept in options.zones; the home alone keeps no option.
import { useEffect, useMemo, useState } from 'preact/hooks';
import { IconButton, TextField } from '../../kit/kit';
import { t } from '../../text/t';
import { zoneText } from '../../text/zone-names';
import type { Card, CardOf } from '../cards';
import { cityIn, findZones, foundBy, loadCityNames } from '../cards/zone-find';
import { HOME, MAX_LABEL, MAX_PLACES, cityOf, timeIn, zoneOf, type ClockPlace } from '../cards/zones';

const ONLY_HOME: ClockPlace[] = [{ zone: HOME }];

/** The card with these places: none kept for the home alone without a label. */
function withPlaces(card: CardOf<'clock'>, places: ClockPlace[]): Card {
  const { zones: _z, ...rest } = card.options ?? {};
  void _z;
  const plain = places.length === 1 && places[0]!.zone === HOME && !places[0]!.label;
  const options = plain ? rest : { ...rest, zones: places };
  const { options: _o, ...c } = card;
  void _o;
  return (Object.keys(options).length ? { ...c, options } : c) as Card;
}


export function ClockOptions({ card, set }: { card: CardOf<'clock'>; set: (c: Card) => void }) {
  const places = card.options?.zones?.length ? card.options.zones : ONLY_HOME;
  const [q, setQ] = useState('');
  // The names of the UI's language, loaded when a city is first searched for.
  const [names, setNames] = useState(0);
  useEffect(() => void (q.trim().length >= 2 && loadCityNames().then((n) => n && setNames((x) => x + 1))), [q]);
  const now = Date.now();
  const put = (next: ClockPlace[]) => set(withPlaces(card, next));
  const move = (i: number, by: number) => {
    const next = [...places];
    [next[i], next[i + by]] = [next[i + by]!, next[i]!];
    put(next);
  };
  const label = (i: number, v: string) => {
    const { label: _l, ...p } = places[i]!;
    void _l;
    const l = v.slice(0, MAX_LABEL);
    put(places.map((x, j) => (j === i ? (l.trim() ? { ...p, label: l } : p) : x)));
  };
  const placeName = (p: ClockPlace) => (p.zone === HOME ? t('clock.here') : cityOf(p.zone));
  const taken = new Set(places.map((p) => p.zone));
  const found = useMemo(() => findZones(q, taken), [q, places, names]);
  const homeMatches = !taken.has(HOME) && q.trim().length >= 2 && t('clock.here').toLocaleLowerCase().includes(q.trim().toLocaleLowerCase());
  const full = places.length >= MAX_PLACES;
  return (
    <section class="sheet-section">
      <h3 class="control-title">{t('clock.places')}</h3>
      <p class="small muted">{t('clock.places_hint')}</p>
      <ol class="shown-list clock-rows">
        {places.map((p, i) => {
          const n = placeName(p);
          return (
            <li class="clock-row" key={`${p.zone}-${i}`}>
              <div class="shown-row">
                <span class="grow">
                  {n} <span class="muted num">{timeIn(now, zoneOf(p.zone))}</span>
                </span>
                <IconButton icon="up" size="sm" label={t('edit.value_up', { name: n })} disabled={i === 0} onClick={() => move(i, -1)} />
                <IconButton icon="down" size="sm" label={t('edit.value_down', { name: n })} disabled={i === places.length - 1} onClick={() => move(i, 1)} />
                <IconButton icon="x" size="sm" label={t('edit.value_remove', { name: n })} disabled={places.length === 1} onClick={() => put(places.filter((_, j) => j !== i))} />
              </div>
              <TextField label={t('clock.label_for', { name: n })} placeholder={p.zone === HOME ? cityOf(zoneOf(HOME)) : cityOf(p.zone)} value={p.label ?? ''} onValue={(v) => label(i, v)} maxLength={MAX_LABEL} />
            </li>
          );
        })}
      </ol>
      {full ? (
        <p class="small muted">{t('clock.full', { count: MAX_PLACES })}</p>
      ) : (
        <>
          <TextField label={t('clock.add')} placeholder={t('clock.find')} value={q} onValue={setQ} type="search" />
          {(found.length > 0 || homeMatches) && (
            <ul class="clock-found">
              {homeMatches && (
                <li>
                  <button type="button" class="row row-link" onClick={() => (put([...places, { zone: HOME }]), setQ(''))}>
                    <span class="row-text">
                      <span class="row-title">{t('clock.here')}</span>
                    </span>
                    <span class="muted num">{timeIn(now, zoneOf(HOME))}</span>
                  </button>
                </li>
              )}
              {found.map((z) => (
                <li key={z}>
                  <button type="button" class="row row-link" onClick={() => (put([...places, foundBy(z, q) === cityIn(z) ? { zone: z } : { zone: z, label: foundBy(z, q).slice(0, MAX_LABEL) }]), setQ(''))}>
                    <span class="row-text">
                      <span class="row-title">{foundBy(z, q)}</span>
                      <span class="row-sub">{zoneText(z)}</span>
                    </span>
                    <span class="muted num">{timeIn(now, z)}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
          {q.trim().length >= 2 && !found.length && !homeMatches && <p class="small muted">{t('clock.none_found')}</p>}
        </>
      )}
    </section>
  );
}
