// Finding a time zone by its city, as the home screen's clock of places finds
// one (home/cards/zones.ts): an event's own zone and the zone its end is in
// (a flight's), in the event's sheet under More options, and the time grid's
// second zone in Settings › Calendar, by its city's name in the UI's
// language too (München, Wien, Київ: home/cards/zone-find.ts). A zone is kept
// by today's name (Asia/Kolkata, never Asia/Calcutta) and shown with its offset
// from UTC on the day it is for. Loaded with the sheet and with the settings.
import { useEffect, useState } from 'preact/hooks';
import { IconButton, TextField } from '../kit/kit';
import { cityIn, findZones, foundBy, loadCityNames } from '../home/cards/zone-find';
import { nameOf, offsetOf } from '../home/cards/zones';
import { t } from '../text/t';
import { zoneText } from '../text/zone-names';
import './where.css';

/** A zone's offset from UTC at an instant: "UTC−5", "UTC+5:30". */
export function utcText(at: number, zone: string): string {
  const m = offsetOf(at, zone);
  const a = Math.abs(m);
  return `UTC${m < 0 ? '−' : '+'}${Math.floor(a / 60)}${a % 60 ? `:${String(a % 60).padStart(2, '0')}` : ''}`;
}

/** A zone, or none (`unset` says what none is), found by its city. */
export function ZonePicker({ label, value, at, unset, onValue }: { label: string; value: string | null | undefined; at: number; unset: string; onValue: (zone: string | null) => void }) {
  const [q, setQ] = useState('');
  // The names of the UI's language, loaded when a city is first searched for.
  const [, setNames] = useState(0);
  useEffect(() => void (q.trim().length >= 2 && loadCityNames().then((n) => n && setNames((x) => x + 1))), [q]);
  const found = [...new Set(findZones(q, new Set()).map(nameOf))];
  return (
    <fieldset class="stack-sm cal-zone">
      <legend>{label}</legend>
      <div class="cluster">
        <span class="grow">
          {value ? (
            <>
              {cityIn(value)} <span class="muted small">{`${zoneText(value)} · ${utcText(at, value)}`}</span>
            </>
          ) : (
            <span class="muted">{unset}</span>
          )}
        </span>
        {value && <IconButton icon="x" size="sm" label={t('cal.zone_clear', { city: cityIn(value) })} onClick={() => onValue(null)} />}
      </div>
      <TextField label={t('clock.find')} placeholder={t('clock.find')} value={q} onValue={setQ} type="search" />
      {found.length > 0 && (
        <ul class="cal-where-list">
          {found.map((z) => (
            <li key={z}>
              <button type="button" class="cal-where-row" onClick={() => (onValue(z), setQ(''))}>
                <span class="row-text">
                  <span class="row-title">{foundBy(z, q)}</span>
                  <span class="row-sub">{zoneText(z)}</span>
                </span>
                <span class="muted num">{utcText(at, z)}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {q.trim().length >= 2 && !found.length && <p class="small muted">{t('clock.none_found')}</p>}
    </fieldset>
  );
}
