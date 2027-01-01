// "Make it a rule" for energy (docs/development/ui.md, "Energy"): an ordinary
// rule over the home's Energy device's value (or a part's own power for a
// part left on) with a notify step, the same check a ready-made alert or the
// Always on card makes, handed to the rule editor ready to save, as a hunch
// hands its rule (state/hunches.ts, `fromHunch`).
import type { Device, EnergyAlert } from '../../api/types';
import { fromHunch } from '../../state/hunches';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';

type Doc = Record<string, unknown>;

/** A value of a device part, as a rule's expression reads it. */
const value = (device: string, part: string, capability: string, v: string) => ({ value: { device, part, capability, value: v } });

/** A rule that tells `to` when `expr` becomes true and stays so for `minutes`. */
function rule(name: string, message: string, to: string[], when: Doc): Doc {
  return {
    format: 1,
    type: 'rule',
    id: '',
    name,
    enabled: true,
    when: [{ id: 'when', ...when }],
    then: [{ id: 'tell', do: 'notify', to, message: [{ text: message }] }],
  };
}

/** `of` compared with `than` (`gt`, `ge`, `lt`) becomes true, and stays so for `minutes`. */
const compare = (op: string, of: Doc, than: Doc, minutes?: number): Doc => ({
  kind: 'becomes_true',
  expr: { op, args: [of, than] },
  ...(minutes ? { for: `PT${minutes}M` } : {}),
});

const above = (of: Doc, n: number, unit?: string, minutes?: number): Doc => compare('gt', of, unit ? { number: n, unit } : { number: n }, minutes);

/** The rule of a ready-made alert, for the person `me`; none for one this page cannot write. */
export function alertRule(a: EnergyAlert, energy: string, me: string, parts: Device[]): Doc | null {
  // A protective alert's people as it reaches them now, never everyone (Young ones are among everyone).
  const to = a.protective && a.reaches?.length ? a.reaches : [me];
  const l = a.limits;
  switch (a.kind) {
    case 'left_on': {
      const d = parts.find((x) => x.id === a.device);
      const p = d?.parts.find((x) => x.id === a.part);
      if (!d || !p || !a.device || !a.part) return null;
      const name = d.name;
      const minutes = l.minutes ?? 180;
      const powered = p.capabilities.some((c) => c.capability === 'power_measurement');
      const when: Doc = powered
        ? above(value(a.device, a.part, 'power_measurement', 'power'), l.watts ?? 50, 'watt', minutes)
        : { kind: 'value_changes', value: value(a.device, a.part, 'onoff', 'on').value, to: { bool: true }, for: `PT${minutes}M` };
      return rule(t('energy.alert_rule_left_on', { name }), t('energy.alert_said_left_on', { name }), to, when);
    }
    case 'meter_silent':
      return rule(t('energy.alert_meter_silent'), t('energy.alert_said_meter_silent'), to, above(value(energy, 'main', 'home_energy', 'meters_silent'), 0, undefined, l.minutes ?? 60));
    case 'price_above': {
      const price = a.my_limits?.price ?? l.price;
      if (price === null || price === undefined) return null;
      return rule(t('energy.alert_price_above'), t('energy.alert_said_price'), to, above(value(energy, 'main', 'home_energy', 'price_now'), price, 'money_per_kilowatt_hour'));
    }
    case 'water_running':
      return rule(t('energy.alert_water_running'), t('energy.alert_said_water_running'), to, above(value(energy, 'main', 'home_energy', 'water_continuous_minutes'), l.minutes ?? 30));
    case 'capacity_peak':
      // Before a new peak: the hour's projection above its threshold, never the kW billed.
      return rule(t('energy.alert_capacity_peak'), t('energy.alert_said_capacity'), to, compare('gt', value(energy, 'main', 'home_energy', 'capacity_projected'), value(energy, 'main', 'home_energy', 'capacity_threshold')));
    case 'phase_overload':
      return rule(t('energy.alert_phase_overload'), t('energy.alert_said_phase'), to, compare('ge', value(energy, 'main', 'home_energy', 'phase_load'), { number: l.percent ?? 100, unit: 'percent' }, l.minutes ?? 2));
    case 'solar_below_forecast': {
      const own = { ...l, ...(a.my_limits ?? {}) };
      const percent = Math.round((own.share ?? 0.5) * 100);
      return rule(t('energy.alert_solar_below_forecast'), t('energy.alert_said_solar'), to, compare('lt', value(energy, 'main', 'home_energy', 'solar_vs_forecast'), { number: percent, unit: 'percent' }, own.minutes ?? 60));
    }
    case 'far_above_usual': {
      const percent = a.my_limits?.percent ?? l.percent ?? 50;
      return rule(t('energy.alert_far_above_usual'), t('energy.alert_said_far'), to, above(value(energy, 'main', 'home_energy', 'above_usual'), percent, 'percent'));
    }
    default:
      return null;
  }
}

/** The rule of the Always on card: tell me when always on rises a fifth above today's figure (rounded up to 10 W). */
export function alwaysOnRule(energy: string, me: string, watts: number): Doc {
  const limit = Math.ceil((watts * 1.2) / 10) * 10;
  return rule(t('energy.always_on_rule', { watts: limit }), t('energy.always_on_rule_said', { watts: limit }), [me], above(value(energy, 'main', 'home_energy', 'always_on'), limit, 'watt'));
}

/** Opens the rule editor with a rule ready to save; `go` is the page's navigation. From a notification's address the editor takes its place, so Back does not open it again. */
export function openRule(doc: Doc, go: (to: string, o?: { replace?: boolean }) => void, replace = false) {
  fromHunch.value = { id: '', doc };
  toast({ tone: 'ok', text: t('energy.rule_from') });
  go('/automation/rules/new', { replace });
}
