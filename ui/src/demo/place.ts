// Where a demo's visitor is at home (docs/development/ui.md, "The visitor's city"): the city they chose
// from the demo's own list on the door's page, else the home's own, London. The region they chose in
// Settings › Language and region, else the city's country, else the browser's region (`region` in
// text/format.ts), says how the demo shows its money and its temperatures; numbers, dates and the clock
// go by the first and the last alone, as in every home.
import type { components } from '../api/schema';
import { formatPrefs, region } from '../text/format';
import { lang } from '../text/t';

/** A city the visitor chose, kept in this browser and sent nowhere. */
export interface City {
  name: string;
  /** ISO 3166-1, "AT". */
  country: string;
  latitude: number;
  longitude: number;
}
/** Where the door's page keeps it (crates/homesm-core/src/demo/door/page.js). */
const KEY = 'homesm.demo.city';

/** The city of this page, where the browser keeps none: the home's own. */
let here: City | undefined;

/** Where no city was chosen, the home's own (`GET /demo/cities`); it is not kept. Asked past the demo's door, which would move it. */
export async function homeCity(): Promise<void> {
  here = undefined;
  if (chosenCity()) return;
  try {
    const r = await fetch(`/api/v1/demo/cities?lang=${lang.peek()}`, { credentials: 'same-origin', signal: AbortSignal.timeout(3000) });
    if (r.ok) [here] = ((await r.json()) as components['schemas']['DemoCities']).cities;
  } catch {
    /* the visitor's region says where they are */
  }
}

/** The city this browser's demo is set in, chosen or the home's own; none without a list. */
export function chosenCity(): City | undefined {
  if (here) return here;
  try {
    const c = JSON.parse(localStorage.getItem(KEY) ?? 'null') as City | null;
    const fits = !!c && typeof c.name === 'string' && /^[A-Z]{2}$/.test(c.country) && Math.abs(c.latitude) <= 90 && Math.abs(c.longitude) <= 180;
    return fits ? c : undefined;
  } catch {
    return undefined;
  }
}

/** The country the demo shows its home as in. */
export const country = () => formatPrefs.value.country ?? chosenCity()?.country ?? region();

/** Where another currency than the dollar is paid with; "150" is Europe as a whole. */
const PAY: Record<string, string> = {
  EUR: 'AD AL AT AX BA BE BG BL BY CY DE EE ES FI FR GF GP GR HR IE IS IT LT LU LV MC MD ME MF MK MQ MT NL PM PT RE RU SI SK SM VA XK YT 150',
  GBP: 'GB GG GI IM JE',
  AUD: 'AU CC CX HM KI NF NR TV',
  BRL: 'BR',
  CAD: 'CA',
  CHF: 'CH LI',
  CNY: 'CN',
  CZK: 'CZ',
  DKK: 'DK FO GL',
  HUF: 'HU',
  ILS: 'IL PS',
  INR: 'BT IN',
  JPY: 'JP',
  KRW: 'KR',
  MXN: 'MX',
  NOK: 'BV NO SJ',
  NZD: 'CK NU NZ PN TK',
  PLN: 'PL',
  RON: 'RO',
  RSD: 'RS',
  SEK: 'SE',
  THB: 'TH',
  TRY: 'TR',
  UAH: 'UA',
};
const FAHRENHEIT = 'AS BS BZ FM GU KY LR MH MP PR PW UM US VI';
const among = (list: string, c: string) => list.split(' ').includes(c);

/** The currency a home in `of` pays with: the dollar where no other is named, and where no country is known the home's own pound. */
export const currencyIn = (of = country()) => (of ? (Object.keys(PAY).find((k) => among(PAY[k]!, of)) ?? 'USD') : 'GBP');
/** Whether temperatures are read in °F there. */
export const fahrenheitIn = (of = country()) => !!of && among(FAHRENHEIT, of);
