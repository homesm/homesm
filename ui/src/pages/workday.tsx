// The workday helper's form: the area whose holidays count (the home's
// holiday area, or a country and an area of it, named in the person's
// language), the working days of the week, days of the home's own taken
// off or worked, and this year's holidays as the core works them out, to
// see what counts before saving. The area picker and the list of a year's
// days are shared with Settings › Calendar.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { HelperSettings, HolidayCountries, HolidayDay, Holidays, HolidaySettings } from '../api/types';
import { Button, IconButton, SelectField, TextField } from '../kit/kit';
import { useRead } from '../kit/unread';
import { compare, date, textLocale, weekday } from '../text/format';
import { t } from '../text/t';
import { DAYS } from './week';

type Day = (typeof DAYS)[number];

let countries: Promise<HolidayCountries> | null = null;

/** The countries whose holidays HomeSM knows, read once a page. */
export function useHolidayCountries(): HolidayCountries['countries'] {
  const [list, setList] = useState<HolidayCountries['countries']>([]);
  useEffect(() => {
    void (countries ??= api.holidayCountries()).then((c) => setList(c.countries)).catch(() => (countries = null));
  }, []);
  return list;
}

/** A country's name in the UI's language: "Deutschland", "Німеччина". */
export function countryName(code: string): string {
  try {
    return new Intl.DisplayNames([textLocale()], { type: 'region' }).of(code) ?? code;
  } catch {
    return code;
  }
}

/** An area's id as the data names it: an older code (BY) is found by its alias. */
export function areaOf(list: HolidayCountries['countries'], country: string | undefined, region: string | undefined): string | undefined {
  if (!country || !region) return region;
  return list.find((c) => c.id === country)?.regions.find((r) => r.id === region || r.aliases.includes(region))?.id ?? region;
}

/** The working days of an area when nobody set them: every day but its weekend. */
export function workdaysOf(list: HolidayCountries['countries'], area: string | undefined): Day[] {
  const country = list.find((c) => c.id === area?.slice(0, 2));
  // The nearest area above that says: CC-SUB:below, CC-SUB, CC.
  const own = [area, area?.split(':')[0]].map((id) => country?.regions.find((r) => r.id === id)?.weekend).find((w) => w);
  const weekend: readonly string[] = own ?? country?.weekend ?? ['sat', 'sun'];
  return DAYS.filter((d) => !weekend.includes(d));
}

/**
 * A country and an area of it: two pickers. `none` is what the empty
 * country says ("The home's holiday area"); without it a country is chosen.
 */
export function AreaPicker({ list, area, onArea, none, label }: { list: HolidayCountries['countries']; area: string | undefined; onArea: (a: string | undefined) => void; none?: string; label?: string }) {
  const country = area?.slice(0, 2);
  const regions = list.find((c) => c.id === country)?.regions ?? [];
  return (
    <div class="form-row">
      <SelectField
        label={label ?? t('helper.country')}
        value={country ?? ''}
        onValue={(v) => onArea(v || undefined)}
        options={[...(none !== undefined ? [{ value: '', label: none }] : []), ...list.map((c) => ({ value: c.id, label: countryName(c.id) })).sort((a, b) => compare(a.label, b.label))]}
      />
      {regions.length > 0 && (
        <SelectField
          label={t('helper.region')}
          value={area && area !== country ? area : ''}
          onValue={(v) => onArea(v || country)}
          options={[{ value: '', label: t('helper.region_none') }, ...regions.map((r) => ({ value: r.id, label: r.name })).sort((a, b) => compare(a.label, b.label))]}
        />
      )}
    </div>
  );
}

/** What a day is when it is no plain day off: worked, optional, a half day. */
export function dayNote(h: HolidayDay): string | null {
  if (h.suspended) return t('helper.worked');
  if (h.part?.from) return t('holidays.from', { time: h.part.from });
  if (h.part?.until) return t('holidays.until', { time: h.part.until });
  if (!h.day_off) return t(`holidays.kind_${h.kind}`);
  return null;
}

/** A year's holidays, each with what it is. */
export function HolidayList({ year }: { year: Holidays }) {
  return (
    <ul class="stack-sm small holiday-list">
      {year.days.map((h) => {
        const note = dayNote(h);
        return (
          <li key={h.date + h.id}>
            {date(`${h.date}T12:00:00Z`)} · {h.name}
            {note && <span class="muted"> · {note}</span>}
            {h.estimated && <span class="muted"> · {t('holidays.estimated')}</span>}
          </li>
        );
      })}
    </ul>
  );
}

/** Days of one's own, as dates: a list with a field to add one. */
function OwnDays({ label, value, onChange }: { label: string; value: string[]; onChange: (v: string[]) => void }) {
  const [day, setDay] = useState('');
  return (
    <fieldset class="stack-sm">
      <legend>{label}</legend>
      {value.map((d) => (
        <div class="cluster" key={d}>
          <span class="grow">{date(`${d}T12:00:00Z`)}</span>
          <IconButton icon="x" size="sm" label={t('common.remove')} onClick={() => onChange(value.filter((x) => x !== d))} />
        </div>
      ))}
      <div class="form-row">
        <TextField type="date" label={t('helper.day')} value={day} onValue={setDay} />
        <div>
          <Button size="sm" icon="plus" disabled={!day || value.includes(day)} onClick={() => (onChange([...value, day].sort()), setDay(''))}>
            {t('common.add')}
          </Button>
        </div>
      </div>
    </fieldset>
  );
}

export function WorkdayForm({ s, set }: { s: HelperSettings; set: (x: HelperSettings) => void }) {
  const list = useHolidayCountries();
  const area = s.country ? (areaOf(list, s.country, s.region) ?? s.country) : undefined;
  const { country, region } = s;
  const { data: year } = useRead<Holidays>(country ? () => api.holidays(country, region) : undefined, [country, region]);
  const homes = useRead<HolidaySettings>(() => api.holidaySettings(), []).data?.home.areas[0];
  const days: Day[] = (s.workdays as Day[] | undefined) ?? workdaysOf(list, area ?? homes);
  const flip = (d: Day) => set({ ...s, workdays: days.includes(d) ? days.filter((x) => x !== d) : DAYS.filter((x) => x === d || days.includes(x)) });
  return (
    <div class="stack-sm">
      <AreaPicker
        list={list}
        area={area}
        none={t('helper.country_home')}
        onArea={(a) => set({ ...s, country: a?.slice(0, 2), region: a && a.length > 2 ? a : undefined })}
      />
      <fieldset class="stack-sm">
        <legend>{t('helper.workdays')}</legend>
        <div class="chips">
          {DAYS.map((d, i) => (
            <button type="button" class="chip" aria-pressed={days.includes(d)} key={d} onClick={() => flip(d)}>
              {weekday(i)}
            </button>
          ))}
        </div>
      </fieldset>
      <OwnDays label={t('helper.days_off')} value={s.days_off ?? []} onChange={(v) => set({ ...s, days_off: v.length ? v : undefined, days_on: (s.days_on ?? []).filter((x) => !v.includes(x)) })} />
      <OwnDays label={t('helper.days_on')} value={s.days_on ?? []} onChange={(v) => set({ ...s, days_on: v.length ? v : undefined, days_off: (s.days_off ?? []).filter((x) => !v.includes(x)) })} />
      {year && (
        <details>
          <summary>{t('helper.holidays_of', { year: year.year, count: year.days.length })}</summary>
          <HolidayList year={year} />
        </details>
      )}
    </div>
  );
}
