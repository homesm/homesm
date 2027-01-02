// The wall panel this browser is, as the hub knows it (`Panel`: its name,
// what it starts on, its clock, whether it has a PIN), read by the panel's
// shell (shell/Panel.tsx) and again whenever it changes. Apart from
// state/panel.ts so that the first load does not carry it: what reads it (the
// panel's shell, the gallery of cards, the Chat card) loads later.
// - The Chat card is offered on a wall panel, and shows its conversation
//   there, only while the panel has a PIN: leaving panel mode then
//   needs it.
import { signal } from '@preact/signals';
import type { Panel } from '../api/types';

/** The hub's panel this browser is; null when it is none, or not read yet. */
export const panelHub = signal<Panel | null>(null);

/** Whether this browser is a wall panel the hub knows that has a PIN. */
export const panelHasPin = () => !!panelHub.value?.pin;
