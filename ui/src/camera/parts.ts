// Which devices a camera's card can show: one that takes still pictures, of
// this home. A camera of another home, shown here through a link, keeps its
// pictures in its own home (docs/contracts/api.md, "A camera's still"), and
// so does every camera while a linked home is open. A camera's picture is for
// who may control it, so any other person has no card of it.
import { away } from '../api/client';
import type { Device, Part } from '../api/types';
import { may } from '../state/system';

/** The module of devices of other homes shown here (Multihome). */
const OTHER_HOMES = 'homes';

/** Whether a camera's pictures stay in another home. */
export const keepsPictures = (d: Device) => !!away || d.module === OTHER_HOMES;

/** The parts of a device that take still pictures. */
export const takesStills = (d: Device): Part[] => d.parts.filter((p) => p.capabilities.some((c) => c.capability === 'camera' && !!c.features?.includes('snapshot')));

/** Whether the person may look through a camera: with the right to control it, as the core judges it. */
export const mayLook = (device: string) => may('control', { device });

/** The parts a camera's card can show the person. */
export const cameraParts = (d: Device): Part[] => (keepsPictures(d) || !mayLook(d.id) ? [] : takesStills(d));

/** The part a camera's card shows: the one it names, else the first that takes pictures. */
export function cameraPart(d: Device, id?: string): Part | undefined {
  const all = cameraParts(d);
  return all.find((p) => p.id === id) ?? all[0];
}

/** How old a still of a camera may get while someone looks, in milliseconds: 10 s, or longer when its module says so, as for one behind its maker's cloud. The core's own rule: a younger one is given again. */
export const everyOf = (p: Part) => 1000 * Math.min(3600, Math.max(10, p.capabilities.find((c) => c.capability === 'camera')?.still_every_s ?? 10));

/** Whether a camera runs on a battery: a picture wakes it, so it is asked only on a person's word or when it reports something. */
export const onBattery = (d: Device) => d.parts.some((p) => p.capabilities.some((c) => c.capability === 'battery'));
