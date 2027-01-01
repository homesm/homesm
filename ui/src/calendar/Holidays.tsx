// The holidays in Settings › Calendar (docs/contracts/api.md, "Workdays and
// holidays"; docs/contracts/holidays.md, "How a home uses it"). The home has
// those of the country it is in, known from its time zone, until an
// administrator chooses: the first area counts for the home's days off, up
// to 4 more show as well. Every country's are built into HomeSM, so a
// country is only picked from the list. A person may have an area of their
// own, such as where they work. Each change is saved at once. A row opens
// its area: the region, this year's days, and "Report a mistake", which
// opens a filled-in issue on GitHub in the person's own browser: the hub
// sends nothing. Where address search is on, an administrator may have the
// home's area found from one look-up of its location, after saying yes.
import { useEffect, useState } from 'preact/hooks';
import { api, apiUrl } from '../api/client';
import type { HolidaySchool, HolidaySetting, HolidaySettingView, HolidaySettings, Holidays } from '../api/types';
import { confirm, Dialog } from '../kit/dialog';
import { Button, Card, Row, SelectField, Spinner, SwitchRow, TextField } from '../kit/kit';
import { useRead } from '../kit/unread';
import { AreaPicker, countryName, HolidayList, useHolidayCountries } from '../pages/workday';
import { errorText } from '../state/errors';
import { isAdmin, system } from '../state/system';
import { toast } from '../state/toasts';
import { compare, date } from '../text/format';
import { t } from '../text/t';
import { type AreaRow, areasOf, type Countries, hasSchool, MOST, named, rowsOf, schoolAreas } from './holiday-areas';
import { schoolHolidays } from './Repeat';
import { readCalendars } from './store';

type Kinds = NonNullable<HolidaySetting['kinds']>;
const KINDS = ['public', 'bank', 'government', 'school', 'optional', 'observance', 'local'] as const;
/** Where a mistake in the data is reported. */
const ISSUES = 'https://github.com/homesm/homesm/issues/new';

/** The address of a new issue about an area's year, filled in; opened in the person's own browser. */
export function reportUrl(area: string, year: number, updated?: string): string {
  const body = [`Area: ${area}`, `Year: ${year}`, updated ? `Data of: ${updated}` : '', '', 'What is wrong (a day missing, a wrong date or name):', '', 'Official source (a law or an official list):', ''].filter((x, i) => x || i > 2).join('\n');
  return `${ISSUES}?${new URLSearchParams({ title: `Holidays: ${area} ${year}`, body })}`;
}

/** "Germany · Bavaria". */
const areaName = (list: Countries, area: string): string => {
  const region = list.find((c) => c.id === area.slice(0, 2))?.regions.find((r) => r.id === area)?.name;
  return region ? `${countryName(area.slice(0, 2))} · ${region}` : countryName(area.slice(0, 2));
};

/** The kinds that count as days off: a switch for each, the area's defaults until one is changed. */
function KindsOf({ s, onChange }: { s: HolidaySettingView; onChange?: (v: Kinds | null) => void }) {
  const now = s.kinds ?? s.default_kinds;
  return (
    <details>
      <summary>{t('holidays.kinds')}</summary>
      <div class="stack-sm">
        {KINDS.filter((k) => k !== 'school' || s.school).map((k) => (
          <SwitchRow
            key={k}
            label={t(`holidays.kind_${k}`)}
            hint={t(`holidays.kind_${k}_text`)}
            checked={now.includes(k)}
            disabled={!onChange}
            onChange={(on) => onChange?.(KINDS.filter((x) => (x === k ? on : now.includes(x))))}
          />
        ))}
        {s.kinds && onChange && (
          <div>
            <Button size="sm" variant="ghost" onClick={() => onChange(null)}>
              {t('holidays.kinds_default')}
            </Button>
          </div>
        )}
      </div>
    </details>
  );
}

/** An area's days of this year, and where to report a mistake. */
function YearOf({ area, kinds }: { area: string; kinds: string[] | null | undefined }) {
  const { data: year } = useRead<Holidays>(() => api.holidays(area.slice(0, 2), area.length > 2 ? area : undefined, undefined, kinds ?? undefined), [area, (kinds ?? []).join()]);
  if (!year) return <Spinner />;
  return (
    <details>
      <summary>{t('helper.holidays_of', { year: year.year, count: year.days.length })}</summary>
      <HolidayList year={year} />
      <p class="small">
        <a href={reportUrl(area, year.year, year.updated)} target="_blank" rel="noopener noreferrer">
          {t('holidays.report')}
        </a>{' '}
        <span class="muted">{t('holidays.report_text')}</span>
      </p>
    </details>
  );
}

/** An area's school holidays of this year. */
function SchoolOf({ area }: { area: string }) {
  const year = new Date().getFullYear();
  const { data, why } = useRead<HolidaySchool>(() => api.schoolHolidays(area.slice(0, 2), `${year}-01-01`, `${year}-12-31`, area.length > 2 ? area : undefined), [area]);
  if (!data) return why ? null : <Spinner />;
  if (!data.periods.length) return <p class="small muted">{t('holidays.school_nothing')}</p>;
  return (
    <details>
      <summary>{t('holidays.school_of', { year, count: data.periods.length })}</summary>
      <ul class="stack-sm small holiday-list">
        {data.periods.map((p) => (
          <li key={p.from + p.until + p.name}>
            {date(`${p.from}T12:00:00Z`)} – {date(`${p.until}T12:00:00Z`)} · {p.name}
            {p.estimated && <span class="muted"> · {t('holidays.school_estimated')}</span>}
          </li>
        ))}
      </ul>
      {data.ahead && data.ahead < `${year}-12-31` && <p class="small muted">{t('holidays.school_ahead', { date: date(`${data.ahead}T12:00:00Z`) })}</p>}
      <p class="small muted">{t('holidays.school_source')}</p>
    </details>
  );
}

/** What an area has: its school area where the country's school holidays have areas of their own, and this year's days. */
function AreaDays({ list, row, school, kinds, onSchool }: { list: Countries; row: AreaRow; school: boolean; kinds: string[] | null | undefined; onSchool?: (a: string | undefined) => void }) {
  const choices = school ? schoolAreas(list, row.area) : [];
  return (
    <>
      {choices.length > 0 && (
        <SelectField
          label={t('holidays.school_area')}
          value={row.school ?? ''}
          disabled={!onSchool}
          onValue={(v) => onSchool?.(v || undefined)}
          options={[{ value: '', label: t('esetup.choose') }, ...choices.map((r) => ({ value: r.id, label: r.name })).sort((a, b) => compare(a.label, b.label))]}
        />
      )}
      <YearOf area={row.area} kinds={kinds} />
      {school && hasSchool(list, row.area) && <SchoolOf area={row.school ?? row.area} />}
    </>
  );
}

/** One of the home's areas: its region, its days, and for an administrator which one counts for the home. */
function AreaDialog({ list, rows, at, s, onRows, onClose }: { list: Countries; rows: AreaRow[]; at: number; s: HolidaySettingView; onRows?: (r: AreaRow[]) => void; onClose: () => void }) {
  const row = rows[at];
  if (!row) return null;
  const country = row.area.slice(0, 2);
  const regions = list.find((c) => c.id === country)?.regions ?? [];
  const change = (r: AreaRow) => onRows?.(rows.map((x, i) => (i === at ? r : x)));
  const rest = rows.filter((_, i) => i !== at);
  return (
    <Dialog open title={countryName(country)} onClose={onClose}>
      <div class="stack-sm">
        {regions.length > 0 && (
          <SelectField
            label={t('helper.region')}
            value={row.area === country ? '' : row.area}
            disabled={!onRows}
            onValue={(v) => change({ area: v || country })}
            options={[{ value: '', label: t('helper.region_none') }, ...regions.map((r) => ({ value: r.id, label: r.name })).sort((a, b) => compare(a.label, b.label))]}
          />
        )}
        <AreaDays list={list} row={row} school={s.school} kinds={at === 0 ? s.kinds : undefined} onSchool={onRows && ((school) => change({ ...row, school }))} />
        {onRows && (
          <div class="cluster">
            {at > 0 && (
              <Button size="sm" onClick={() => (onRows([row, ...rest]), onClose())}>
                {t('holidays.make_first')}
              </Button>
            )}
            <Button size="sm" variant="ghost" icon="trash" onClick={() => (onRows(rest), onClose())}>
              {t('common.remove')}
            </Button>
          </div>
        )}
      </div>
    </Dialog>
  );
}

/** Every country HomeSM has holidays for, found by its name; a tap adds it. */
function AddCountry({ list, has, onAdd, onClose }: { list: Countries; has: string[]; onAdd: (country: string) => void; onClose: () => void }) {
  const [q, setQ] = useState('');
  const all = list
    .filter((c) => !has.includes(c.id))
    .map((c) => ({ id: c.id, name: countryName(c.id), own: c.name }))
    .filter((c) => named(q, c.name, c.own))
    .sort((a, b) => compare(a.name, b.name));
  return (
    <Dialog open title={t('holidays.add')} onClose={onClose}>
      <div class="stack-sm">
        <TextField type="search" label={t('common.search')} value={q} onValue={setQ} />
        {all.map((c) => (
          <Row key={c.id} icon="plus" title={c.name} onClick={() => onAdd(c.id)} />
        ))}
        {!all.length && <p class="small muted">{t('market.none_found')}</p>}
      </div>
    </Dialog>
  );
}

/** Finds the home's area from one look-up of its location, after the administrator says yes. */
function Locate({ onArea }: { onArea: (area: string) => Promise<boolean> }) {
  const [busy, setBusy] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  const s = system.value;
  if (!s?.maps?.search || !s.location) return null;
  const go = async () => {
    if (!(await confirm({ title: t('holidays.locate'), text: t('holidays.locate_confirm'), yes: t('holidays.locate_yes') }))) return;
    setBusy(true);
    try {
      const r = await api.locateHomeHolidays();
      const place = [r.place.city, r.place.state, r.place.country].filter(Boolean).join(', ');
      if (!r.found || !r.area) setSaid(t('holidays.locate_none', { place: place || '—' }));
      else if (await onArea(r.area)) setSaid(t('holidays.locate_found', { place, area: r.area_name ?? r.area }));
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <Button size="sm" variant="ghost" icon="map" busy={busy} onClick={() => void go()}>
        {t('holidays.locate')}
      </Button>
      {said && <p class="small">{said}</p>}
    </>
  );
}

/** The switch for school holidays, where HomeSM has them for one of the areas. */
function SchoolSwitch({ list, areas, on, onChange }: { list: Countries; areas: string[]; on: boolean; onChange?: (on: boolean) => void }) {
  if (!on && !areas.some((a) => hasSchool(list, a))) return null;
  return <SwitchRow label={t('holidays.kind_school')} hint={t('holidays.school_hint')} checked={on} disabled={!onChange} onChange={(v) => onChange?.(v)} />;
}

const failed = (e: unknown) => toast({ tone: 'danger', text: errorText(e) });

function HomeCard({ s, list, onSaved }: { s: HolidaySettingView; list: Countries; onSaved: (v: HolidaySettingView) => void }) {
  const admin = isAdmin.value;
  const [adding, setAdding] = useState(false);
  const [open, setOpen] = useState<number | null>(null);
  const rows = rowsOf(list, s.areas);
  const save = async (x: { rows?: AreaRow[]; kinds?: Kinds | null; school?: boolean }): Promise<boolean> => {
    const areas = x.rows ?? rows;
    const school = (x.school ?? s.school) && areas.length > 0;
    try {
      const kept = await api.putHomeHolidays({ areas: areasOf(areas, school), kinds: x.kinds === undefined ? (s.kinds as Kinds | null | undefined) : x.kinds, school });
      onSaved(kept);
      schoolHolidays.value = kept.school;
      void readCalendars(true);
      return true;
    } catch (e) {
      failed(e);
      return false;
    }
  };
  const put = admin ? (r: AreaRow[]) => void save({ rows: r }) : undefined;
  const add = async (country: string) => {
    setAdding(false);
    // A country with regions opens at once, to choose one.
    if ((await save({ rows: [...rows, { area: country }] })) && list.find((c) => c.id === country)?.regions.length) setOpen(rows.length);
  };
  return (
    <Card title={t('cal.holidays')}>
      <p class="muted small">{t(rows.length ? 'holidays.home_text' : 'holidays.unknown')}</p>
      {rows.map((r, i) => (
        <Row key={r.area} icon={i === 0 ? 'home' : 'calendar'} title={areaName(list, r.area)} sub={t(i === 0 ? 'holidays.first' : 'holidays.more_area')} onClick={() => setOpen(i)} />
      ))}
      {admin && (
        <div class="cluster">
          {s.areas.length < MOST && (
            <Button size="sm" icon="plus" onClick={() => setAdding(true)}>
              {t('holidays.add')}
            </Button>
          )}
          <Locate onArea={(area) => save({ rows: [{ area }, ...rows.slice(1).filter((r) => r.area !== area)] })} />
        </div>
      )}
      <SchoolSwitch list={list} areas={s.areas} on={s.school} onChange={admin ? (school) => void save({ school }) : undefined} />
      {rows.length > 0 && <KindsOf s={s} onChange={admin ? (kinds) => void save({ kinds }) : undefined} />}
      {admin && (
        <a class="small" href={apiUrl('/holidays/own.toml')} download="own-days.toml">
          {t('holidays.own_export')}
        </a>
      )}
      {open !== null && <AreaDialog list={list} rows={rows} at={open} s={s} onRows={put} onClose={() => setOpen(null)} />}
      {adding && <AddCountry list={list} has={rows.map((r) => r.area)} onAdd={(c) => void add(c)} onClose={() => setAdding(false)} />}
    </Card>
  );
}

/** One's own area: the home's until another is chosen, and the home's again when it is taken away. */
function MeCard({ s, home, list, onSaved }: { s: HolidaySettingView | null | undefined; home: HolidaySettingView; list: Countries; onSaved: (v: HolidaySettingView | null) => void }) {
  const row = s ? rowsOf(list, s.areas)[0] : undefined;
  const save = async (x: { row?: AreaRow; kinds?: Kinds | null; school?: boolean }) => {
    const school = x.school ?? s?.school ?? home.school;
    const mine = x.row ?? row;
    try {
      onSaved(mine ? await api.putMyHolidays({ areas: areasOf([mine], school), kinds: x.kinds === undefined ? (s?.kinds as Kinds | null | undefined) : x.kinds, school }) : null);
      void readCalendars(true);
    } catch (e) {
      failed(e);
    }
  };
  const clear = async () => {
    try {
      await api.putMyHolidays({});
      onSaved(null);
      void readCalendars(true);
    } catch (e) {
      failed(e);
    }
  };
  return (
    <Card title={t('holidays.me')}>
      <p class="muted small">{t('holidays.me_text')}</p>
      <AreaPicker
        list={list}
        area={row?.area}
        none={t('holidays.me_home', { area: home.areas[0] ? countryName(home.areas[0].slice(0, 2)) : '—' })}
        label={t('holidays.area')}
        onArea={(area) => void (area ? save({ row: { area } }) : clear())}
      />
      {s && row && (
        <>
          <SchoolSwitch list={list} areas={s.areas} on={s.school} onChange={(school) => void save({ school })} />
          <AreaDays list={list} row={row} school={s.school} kinds={s.kinds} onSchool={(school) => void save({ row: { ...row, school } })} />
          <KindsOf s={s} onChange={(kinds) => void save({ kinds })} />
        </>
      )}
    </Card>
  );
}

/** The holidays of the home and one's own, in Settings › Calendar. */
export function HolidayCards() {
  const list = useHolidayCountries();
  const [s, setS] = useState<HolidaySettings | null>(null);
  useEffect(() => {
    void api.holidaySettings().then(setS, failed);
  }, []);
  if (!s || !list.length) return <Spinner />;
  return (
    <>
      <HomeCard s={s.home} list={list} onSaved={(home) => setS((x) => x && { ...x, home })} />
      <MeCard s={s.me} home={s.home} list={list} onSaved={(me) => setS((x) => x && { ...x, me })} />
    </>
  );
}
