// The energy set-up's calls (docs/contracts/api.md, "Roles and the device
// tree", "Tariffs"), asked only by Settings › Energy, the Energy page's
// questions card and a device's energy card, so that the first load does not
// carry them; a part's role, parent, invert and exclusion are set with
// `PATCH /devices/{id}`.
import { ApiError, api, request } from '../../../api/client';
import type { components } from '../../../api/schema';
import type { Device, PartRef } from '../../../api/types';
import { errorText } from '../../../state/errors';
import { devices } from '../../../state/live';
import { t } from '../../../text/t';

type S = components['schemas'];
export type EnergyRole = S['EnergyRole'];
export type EnergyRoles = S['EnergyRoles'];
export type RolePart = EnergyRoles['parts'][number];
export type RoleQuestion = EnergyRoles['questions'][number];
export type PartEnergy = S['PartEnergy'];
export type EnergyTariffs = S['EnergyTariffs'];
export type EnergyTariffsSettings = S['EnergyTariffsSettings'];
export type EnergyMediumTariffs = S['EnergyMediumTariffs'];
export type EnergyTariff = S['EnergyTariff'];
export type EnergyPrice = S['EnergyPrice'];
export type EnergyTimeBand = S['EnergyTimeBand'];
export type EnergyTariffPreset = S['EnergyTariffPreset'];
export type Medium = keyof S['EnergyTariffMedia'];

/** The roles as last read or changed here, and when. */
let kept: { at: number; roles: EnergyRoles } | null = null;
const keep = (roles: EnergyRoles) => {
  kept = { at: Date.now(), roles };
  return roles;
};
/** The roles read or changed here less than `ms` ago, or null: the Energy page's questions card, drawn again for each period, reads them once a minute at most. */
export const keptRoles = (ms: number) => (kept && Date.now() - kept.at < ms ? kept.roles : null);

/** How many reads and changes of the roles were sent, and the newest whose answer was taken. */
let sent = 0;
let taken = 0;
/** The roles a read or a change answers, in the order they were sent: one that answers after a newer one gives the newer one's, so a switch never goes back to what an older read said. */
function inOrder(answer: Promise<EnergyRoles>): Promise<EnergyRoles> {
  const n = ++sent;
  return answer.then((roles) => {
    if (n < taken && kept) return kept.roles;
    taken = n;
    return keep(roles);
  });
}

export const energySetup = {
  roles: () => inOrder(request<EnergyRoles>('GET', '/energy/roles')),
  settings: (phases_apart: boolean) => inOrder(request<EnergyRoles>('PATCH', '/energy/roles', { phases_apart })),
  /** A device's question for a role: the answer covers every part it names. */
  answer: (q: Pick<RoleQuestion, 'device' | 'ask'>, yes: boolean) => inOrder(request<EnergyRoles>('POST', '/energy/roles/answer', { device: q.device, ask: q.ask, yes })),
  replace: (from: PartRef, to: PartRef) => inOrder(request<EnergyRoles>('POST', '/energy/roles/replace', { from, to })),
  tariffs: () => request<EnergyTariffs>('GET', '/energy/tariffs'),
  setTariffs: (t: EnergyTariffsSettings) => request<EnergyTariffs>('PUT', '/energy/tariffs', t),
  useDefault: () => request<EnergyTariffs>('DELETE', '/energy/tariffs'),
  presets: () => request<EnergyTariffPreset[]>('GET', '/energy/tariffs/presets'),
};

/** What a refusal says at its field: the UI's words with the core's own where it gives them (a cycle names its parts, a band its quarter hour). */
export function refusal(e: unknown): string {
  return e instanceof ApiError && e.code === 'invalid' && e.detail ? t('esetup.refused', { why: e.detail }) : errorText(e);
}

/** Changes a part's energy settings (only the fields named); the device as the core now has it. */
export async function setPartEnergy(d: Device, part: string, energy: PartEnergy): Promise<Device> {
  const saved = await api.patchDevice(d.id, { parts: { [part]: { energy } } });
  devices.value = (devices.peek() ?? []).map((x) => (x.id === saved.id ? saved : x));
  return saved;
}
