// The words of the energy set-up that Settings › Energy, the Energy page's
// questions card and a device's energy card share: a role's name and a
// part's, as the person reads them.
import type { PartRef } from '../../../api/types';
import { deviceById } from '../../../home/model';
import { partName } from '../../../text/names';
import { t } from '../../../text/t';
import type { EnergyRole } from './api';

/** The roles in the order Settings › Energy lists them. */
export const ROLES: EnergyRole[] = ['grid', 'home', 'solar', 'battery', 'charger', 'consumer', 'gas', 'water', 'heat'];

/** A role's name: "Grid meter". */
export const roleName = (r: EnergyRole) => t(`erole.${r}`);

/** A part by its device and part: "Mains meter · Phase 1", or its ids when the person does not see the device. */
export function refName(r: PartRef): string {
  const d = deviceById.value.get(r.device);
  const p = d?.parts.find((x) => x.id === r.part);
  return d && p ? partName(d, p) : d ? `${d.name} · ${r.part}` : r.device;
}

/** Two parts are the same. */
export const same = (a: PartRef, b: PartRef) => a.device === b.device && a.part === b.part;
