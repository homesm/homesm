// Energy while it is off in the home (docs/contracts/api.md, "Energy is a
// switch"; `energyOn`, state/system.ts): what Energy does, and for an
// administrator of the home Turn on (`PATCH /system` with `energy_on`), the
// page then following the System the core answers; for anyone else, that an
// administrator can turn it on. Nothing here reads `/energy`. Shown by the
// Energy page in place of its tabs, by Settings › Energy, by the page of a
// device that counts something for the home's energy and of the home's
// Energy device, and under devices that just arrived (pages/add/Arrivals.tsx)
// when one of them counts something: never a change made without a tap.
import { useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device } from '../api/types';
import { Button, Card } from '../kit/kit';
import { NOT_OWN, has } from '../home/model';
import { errorText } from '../state/errors';
import { may, setSystem } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';

/** What counts something for the home's energy: a meter or a plug that measures power, a home battery, a charger, a gas, water or heat meter, the sun's forecast, a price. */
const COUNTS = ['energy_meter', 'power_measurement', 'energy_storage', 'ev_charger', 'gas_meter', 'water_meter', 'heat_meter', 'solar_forecast', 'electricity_price'];

/** Whether a device counts something for the home's energy (a solar inverter counts energy too), so that while energy is off it is offered to turn it on. */
export const countsEnergy = (d: Device) => !NOT_OWN.includes(d.module) && d.parts.some((p) => COUNTS.some((c) => has(p, c)));

/** Turns the home's energy on or off, as an administrator of the home; the page follows the System the core answers. Answers whether it was done; a refusal is said. */
export async function turnEnergy(on: boolean): Promise<boolean> {
  try {
    setSystem(await api.patchSystem({ energy_on: on }));
    if (on) toast({ tone: 'ok', text: t('energy.turned_on') });
    return true;
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
    return false;
  }
}

/** Turn on, for an administrator of the home; for anyone else, that an administrator can turn it on. */
export function TurnOn() {
  const [busy, setBusy] = useState(false);
  if (!may('administer')) return <p class="small muted">{t('energy.off_ask')}</p>;
  const on = async () => {
    setBusy(true);
    await turnEnergy(true);
    setBusy(false);
  };
  return (
    <div class="form-actions">
      <Button variant="primary" icon="meter" busy={busy} onClick={() => void on()}>
        {t('energy.turn_on')}
      </Button>
    </div>
  );
}

/** The one card in place of Energy while it is off: what Energy does (or `text`, a device's own words), and Turn on. */
export function EnergyOff({ text }: { text?: string }) {
  return (
    <Card title={t('energy.off_title')} class="energy-off">
      <div class="stack-sm">
        <p>{text ?? t('energy.off_what')}</p>
        <TurnOn />
      </div>
    </Card>
  );
}

/** Under devices that just arrived, one of which counts something for the home's energy, while energy is off: the offer to turn it on. */
export function EnergyOffer() {
  return (
    <div class="stack-sm energy-offer">
      <p class="small">{t('energy.off_offer')}</p>
      <TurnOn />
    </div>
  );
}
