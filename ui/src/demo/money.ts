// A demo's money in the visitor's currency (docs/development/ui.md, "The visitor's country"). The demo is
// one home that pays in pounds; for a visitor whose country pays with something else (demo/place.ts),
// every amount and price the core answers or tells is turned into that (`into`), and what is sent is
// turned back into pounds (`back`). Loaded only for them, in any language.
//
// What is money goes by the contract's names (`MONEY`, `COINS`), by a value's capability (`VALUES`) and by
// the unit a rule's number or a series is in. An object that names another currency than the home's keeps
// its own: the usual prices of another country.
import type { Door } from '../api/client';
import type { UnitInfo } from '../text/format';

/** What the home pays in. */
const HOME = 'GBP';
/**
 * What a pound is in each currency. Round figures that make a believable bill, not a rate of exchange: this is a
 * story, and no bank. Each is above 1 and none is a power of ten, so that no two prices of four decimals meet in one.
 */
const POUND: Record<string, number> = {
  EUR: 1.15, USD: 1.3, AUD: 2, BRL: 7, CAD: 1.8, CHF: 1.1, CNY: 9.5, CZK: 28, DKK: 8.6, HUF: 450, ILS: 4.5, INR: 115, JPY: 200,
  KRW: 1900, MXN: 24, NOK: 13.5, NZD: 2.2, PLN: 5, RON: 5.8, RSD: 135, SEK: 12.5, THB: 43, TRY: 55, UAH: 56,
};
/** Currencies nobody pays a fraction of any more. */
const NO_COINS = ['HUF', 'JPY', 'KRW'];
/** Those whose hundredth goes by "c", as the app writes a price a kilowatt-hour; in the others it is said in the whole unit. */
const CENTS = ['AUD', 'CAD', 'CHF', 'EUR', 'NZD', 'USD'];

/** Fields that are money wherever a number stands in them, but a share in `change`: prices, and amounts the home worked out. */
const MONEY = new Set(
  'avg_price capacity_fee common_cost cost cost_at_grid_price cost_change cost_per_kwh credit energy_cost fallback fee fixed_cost losses_cost mean_price more_cost per_kw per_kwh per_unit price price_per_kwh saved saved_cost saved_year_cost solar_cost surcharge year_cost'.split(' '),
);
/** Fields someone typed an amount of money into, in whole coins. */
const COINS = new Set(['amount', 'fixed', 'daily_charge']);
/** A budget's own figures: `limit` is typed; the same names in a goal are energy. */
const BUDGET = new Set(['limit', 'spent', 'left', 'projected']);
/** The devices' values that are money, or say its currency (contracts/capabilities, the units `money` and `money_per_kilowatt_hour`). */
const VALUES = new Set(['electricity_price.price', 'home_energy.price_now', 'home_energy.cost_today', 'home_energy.cost_month', 'home_energy.budget_left', 'home_energy.budget_projected']);
const CURRENCY = new Set(['electricity_price.currency', 'home_energy.currency']);
/** Limits beside a value: a card's scale, a filter card's test, a threshold helper's. */
const LIMITS = new Set(['min', 'max', 'above', 'below', 'hysteresis']);
const UNITS = new Set(['money', 'money_per_kilowatt_hour', 'hundredth_per_kilowatt_hour']);

type Item = Record<string, unknown>;
const isItem = (v: unknown): v is Item => !!v && typeof v === 'object' && !Array.isArray(v);
const isMoney = (v: unknown) => isItem(v) && VALUES.has(`${String(v.capability)}.${String(v.value)}`);

const round = (x: number, digits: number) => {
  const r = Number(x.toFixed(digits));
  return r === 0 ? 0 : r;
};

export interface Money {
  /** An answer or a message of the core, in the visitor's currency. */
  into<T>(came: T): T;
  /** What is sent, in pounds again. */
  back<T>(sent: T): T;
  /** The table of units, whose price a kilowatt-hour is in the currency's whole unit where nobody counts in hundredths. */
  units(table: Record<string, UnitInfo>): Record<string, UnitInfo>;
  /** The columns of the core's file of hours that are money (demo/file.ts). */
  columns: Record<string, (cell: string) => string>;
}

/** The money of a home that pays in `home`, in `currency`; none where we have no figure for it. `locale`: how the currency's sign is written there. */
export function moneyIn(home: string, currency: string, locale: string): Money | undefined {
  const rate = POUND[currency];
  if (home !== HOME || !rate) return undefined;
  const coins = NO_COINS.includes(currency) ? 0 : 2;
  /** Four decimals of a pound, as many figures in the other currency: 0.0978 €, 2.408 kr, 17 ¥. */
  const fine = 4 - Math.floor(Math.log10(rate));
  const cents = CENTS.includes(currency);

  const to = (pounds: number, digits: number) => round(pounds * rate, digits);
  /** The shortest figure in pounds that is shown as `x`: what came from the core goes back as it was, what was typed is shown as typed. */
  const from = (x: number, digits: number) => {
    for (let d = 0; d < 10; d++) {
      const p = round(x / rate, d);
      if (to(p, digits) === x) return p;
    }
    return x / rate;
  };
  /** A number of a unit: a price in hundredths is one of the hundredths shown. */
  const inUnit = (x: number, unit: string, forth: boolean) => {
    if (unit !== 'hundredth_per_kilowatt_hour') return forth ? to(x, fine) : from(x, fine);
    const shown = cents ? 100 : 1;
    return forth ? round(to(x / 100, fine) * shown, 6) : round(from(round(x / shown, 8), fine) * 100, 8);
  };

  /** A sentence of the core's, or of a rule, with an amount in it: "GBP 24.58", "0.085/kWh". */
  const text = (s: string) =>
    !s.includes(HOME) && !s.includes('/kWh')
      ? s
      : s
          .replace(/\bGBP([ \u00a0])(\d[\d,]*(?:\.\d+)?)/g, (_, gap: string, n: string) => `${currency}${gap}${to(Number(n.replaceAll(',', '')), coins).toFixed(coins)}`)
          .replace(/(\d+(?:\.\d+)?)([ \u00a0]?)\/kWh/g, (_, n: string, gap: string) => `${to(Number(n), fine)}${gap}/kWh`);

  const figure = (cell: string) => (cell && Number.isFinite(Number(cell)) ? String(to(Number(cell), fine)) : cell);

  function walk(v: unknown, key: string, forth: boolean): unknown {
    if (Array.isArray(v)) {
      let out = v;
      for (let i = 0; i < v.length; i++) {
        const y = walk(v[i], key, forth);
        if (y === v[i]) continue;
        if (out === v) out = [...v];
        out[i] = y;
      }
      return out;
    }
    if (!isItem(v)) return v;
    // A change's figures are shares of the usual.
    if (key === 'change' && 'direction' in v) return v;
    const [is, says] = forth ? [HOME, currency] : [currency, HOME];
    if (typeof v.currency === 'string' && v.currency !== is) return v;
    const number = (x: number, digits: number) => (forth ? to(x, digits) : from(x, digits));
    if (typeof v.unit === 'string' && UNITS.has(v.unit)) {
      const unit = v.unit;
      if (typeof v.number === 'number') return { ...v, number: inUnit(v.number, unit, forth) };
      // A series: each point is its time, then its figures.
      if (Array.isArray(v.points)) return { ...v, points: v.points.map((p: unknown) => (Array.isArray(p) ? p.map((x, i) => (i && typeof x === 'number' ? number(x, fine) : x)) : p)) };
    }
    const limits = isMoney(v) || (Array.isArray(v.inputs) && isMoney(v.inputs[0]));
    let out = v;
    for (const k in v) {
      const x = v[k];
      let y = x;
      if (typeof x === 'number') {
        // An item of a list has a price in coins.
        if (COINS.has(k) || (k === 'price' && 'text' in v)) y = number(x, coins);
        else if (MONEY.has(k)) y = number(x, fine);
        else if (key === 'budget' && BUDGET.has(k)) y = number(x, k === 'limit' ? coins : fine);
        else if (limits && (k === 'data' || LIMITS.has(k))) y = number(x, fine);
      } else if (typeof x === 'string') {
        if (k === 'currency') y = says;
        else if (k === 'data' && x === is && CURRENCY.has(`${String(v.capability)}.${String(v.value)}`)) y = says;
        else if (forth) y = text(x);
      } else if (x && typeof x === 'object') y = walk(x, k, forth);
      if (y === x) continue;
      if (out === v) out = { ...v };
      out[k] = y;
    }
    return out;
  }

  return {
    into: <T>(came: T): T => walk(came, '', true) as T,
    back: <T>(sent: T): T => walk(sent, '', false) as T,
    units: (table) => {
      const unit = table.hundredth_per_kilowatt_hour;
      if (cents || !unit || unit.factor === 1) return table;
      const sign = new Intl.NumberFormat(locale, { style: 'currency', currency, currencyDisplay: 'narrowSymbol' }).formatToParts(1).find((p) => p.type === 'currency')?.value ?? currency;
      return { ...table, hundredth_per_kilowatt_hour: { ...unit, symbol: `${sign}/kWh`, factor: 1 } };
    },
    columns: { cost: figure, price: figure, currency: (c) => (c === HOME ? currency : c) },
  };
}

/** A demo's door with its money in the visitor's currency: what is asked goes in pounds, what comes is in theirs. */
export const inMoney =
  (money: Money, door: Door): Door =>
  async (method, path, body, ask) => {
    // The system's form is held against what the page shows (demo/door.ts), answered from it, and never sent.
    const form = path === '/system' && method !== 'GET';
    const came = await door(method, path, form ? body : money.back(body), ask);
    // The usual prices of each country are what they are, and the catalogue is the program's.
    return form || path === '/energy/tariffs/presets' || path === '/catalogue' ? came : money.into(came);
  };
