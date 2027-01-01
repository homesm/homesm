// Devices shown from another home (Multihome, the module `homes`): which
// home, by the module's networks (one per linked home), and whether it can
// be reached. A device someone brought in from another home is a device of
// this home for everyone here; screens add the home's name to its own.
import type { Device } from '../api/types';
import { t } from '../text/t';
import { modules } from './live';

export const OTHER_HOMES = 'homes';

/** A linked home as the module `homes` reports it: its network. */
function network(link: string | undefined) {
  if (!link) return undefined;
  return modules.value?.find((m) => m.id === OTHER_HOMES)?.networks?.find((n) => n.id === link);
}

/** The name of a linked home, by its link's id. */
export const homeName = (link: string | undefined) => network(link)?.title || t('homes.other_home');

/** For a device shown from another home: that home's name. */
export const otherHomeName = (d: Device | undefined): string | undefined => (d?.module === OTHER_HOMES ? homeName(d.network) : undefined);

/** For a device of another home that cannot be reached now: that home's name. */
export function homeDown(d: Device | undefined): string | undefined {
  if (d?.module !== OTHER_HOMES) return undefined;
  const n = network(d.network);
  return n && n.state !== 'running' ? homeName(d.network) : undefined;
}
