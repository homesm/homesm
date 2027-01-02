// Settings › Language and region: how HomeSM shows things to one person,
// the same on every device they are signed in on (docs/development/ui.md,
// "The person's own way"). The first choice of each leaves it to what is
// around them and says what that is: the browser's language and region, the
// home's unit, the region's clock and week. Each is saved as it is chosen
// (state/region.ts). The time zone and the currency are the home's: one
// line says so, with the way there for whoever may change it.
import { Link } from 'wouter-preact';
import type { RegionChoice } from '../../api/types';
import { DAY_KEYS, regionFirstDay } from '../../calendar/time';
import { Card, SelectField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { chooseRegion } from '../../state/region';
import { building, demo, may, runs, system } from '../../state/system';
import { toast } from '../../state/toasts';
import { browserRegion, compare, date, languageChoices, nativeLanguageName, num, regionClock, weekday } from '../../text/format';
import { zoneText } from '../../text/zone-names';
import { own } from '../../text/own';
import { browserLanguage, lang, t } from '../../text/t';

/** The countries the core knows the ways of (crates/homesm-words/src/regions.rs), by their ISO 3166-1 codes. */
export const COUNTRIES = (
  'AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ ' +
  'DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP ' +
  'KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM ' +
  'PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ ' +
  'UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS XK YE YT ZA ZM ZW'
).split(' ');

export function RegionSection() {
  const s = system.value;
  const mine = own.value;
  const names = new Intl.DisplayNames([lang.value], { type: 'region', fallback: 'none' });
  const here = browserRegion();
  const homeUnit = s?.units?.temperature === 'fahrenheit' ? 'fahrenheit' : 'celsius';
  const choose = (c: RegionChoice) => void chooseRegion(c).catch((e: unknown) => toast({ tone: 'warn', text: errorText(e) }));
  const mayZone = building.value ? runs('administer') : may('administer');
  return (
    <Card title={t('settings.region')}>
      <p class="muted small">{t(demo.value ? 'region.here' : 'region.intro')}</p>
      <SelectField
        label={t('settings.language')}
        value={mine.language ?? ''}
        onValue={(v) => choose({ language: v || null })}
        options={[{ value: '', label: t('region.as_browser', { what: nativeLanguageName(browserLanguage()) }) }, ...languageChoices()]}
      />
      <SelectField
        label={t('region.temperature')}
        value={mine.temperature ?? ''}
        onValue={(v) => choose({ temperature: (v || null) as RegionChoice['temperature'] })}
        options={[
          { value: '', label: t('region.as_home', { what: t(`settings.${homeUnit}`) }) },
          { value: 'celsius', label: t('settings.celsius') },
          { value: 'fahrenheit', label: t('settings.fahrenheit') },
        ]}
      />
      <SelectField
        label={t('region.formats')}
        value={mine.country ?? ''}
        onValue={(v) => choose({ country: v || null })}
        options={[
          { value: '', label: t('region.as_browser', { what: here ? (names.of(here) ?? here) : '–' }) },
          // A country this browser has no name for is left out, but not the one that was chosen in another.
          ...COUNTRIES.filter((c) => names.of(c) || c === mine.country)
            .map((c) => ({ value: c, label: names.of(c) ?? c }))
            .sort((a, b) => compare(a.label, b.label)),
        ]}
        hint={`${date(Date.now(), 'short')} · ${num(1234.5, 1)}`}
      />
      <SelectField
        label={t('region.clock')}
        value={mine.clock ?? ''}
        onValue={(v) => choose({ clock: (v || null) as RegionChoice['clock'] })}
        options={[
          { value: '', label: t('region.as_region', { what: t(`region.${regionClock()}`) }) },
          { value: 'h24', label: t('region.h24') },
          { value: 'h12', label: t('region.h12') },
        ]}
      />
      <SelectField
        label={t('cal.first_day_week')}
        value={mine.first_day ?? ''}
        onValue={(v) => choose({ first_day: (v || null) as RegionChoice['first_day'] })}
        options={[{ value: '', label: t('region.as_region', { what: weekday(regionFirstDay(), 'long') }) }, ...DAY_KEYS.map((d, i) => ({ value: d, label: weekday(i, 'long') }))]}
      />
      {s?.time_zone && (
        <p class="muted small">
          {t('region.zone', { zone: zoneText(s.time_zone) })} {mayZone && <Link href="/settings/home">{t('region.zone_change')}</Link>}
        </p>
      )}
    </Card>
  );
}
