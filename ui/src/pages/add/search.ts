// The search of the home network that "Add a device › Wi-Fi or cable" runs
// when it opens: every module that connects devices that way is asked what
// it finds. For an administrator the modules of HomeSM's own that are off
// are turned on for the search, and turned off again when they found
// nothing. A program of the administrator's own (Module.developer) or an app
// (Module.app) that is off is left off and is asked nothing: it is turned on
// only at its own switch.
import { api } from '../../api/client';
import type { Module, ModuleFlow, SetupStep } from '../../api/types';
import { devices, modules, onSetupStep } from '../../state/live';
import { flowsFor, mayTurnOn, modulesFor, ready, turnOn } from './connect';

export interface Search {
  m: Module;
  f: ModuleFlow;
  step?: SetupStep;
  used?: boolean;
}

export type Found = NonNullable<SetupStep['step']['choices']>[number];

/** The next step of a conversation the module sends by itself (a search that ended), or undefined after `ms`. */
function pushed(flowId: string, ms: number): Promise<SetupStep | undefined> {
  return new Promise((resolve) => {
    const off = onSetupStep((d) => {
      const s = d as SetupStep;
      if (s?.flow_id === flowId && s.step && s.step.kind !== 'progress') {
        clearTimeout(timer);
        off();
        resolve(s);
      }
    });
    const timer = setTimeout(() => {
      off();
      resolve(undefined);
    }, ms);
  });
}

/** The entries of a search's step that are no device found: "Enter an address", and the camera module's "Enter a picture or stream address". */
const BY_HAND = new Set(['address', 'url']);

/** What a search found: the choices of a step that offers "Enter an address" beside them (the module protocol's search). */
export const foundIn = (s?: SetupStep): Found[] => {
  const choices = s?.step.kind === 'choice' ? (s.step.choices ?? []) : [];
  return choices.some((c) => c.id === 'address') ? choices.filter((c) => !BY_HAND.has(c.id)) : [];
};

/** Asks every module that connects devices over the home network what it finds; `admin` turns the ones of HomeSM's own that are off on for it. */
export async function searchLan(admin: boolean, wait = 20_000): Promise<Search[]> {
  const turned = admin ? await turnOn(modulesFor('lan').filter(mayTurnOn)) : [];
  const mods = modulesFor('lan').filter(ready);
  const out = await Promise.all(
    mods.flatMap((m) =>
      flowsFor(m, 'lan', 'add')
        .slice(0, 1)
        .map(async (f): Promise<Search> => {
          try {
            let s = await api.startSetup(m.id, f.id);
            if (s.step.kind === 'progress') s = (await pushed(s.flow_id, wait)) ?? s;
            return { m, f, step: s };
          } catch {
            return { m, f };
          }
        }),
    ),
  );
  // What was turned on only for the search and found nothing is turned off again.
  for (const m of turned) {
    const found = foundIn(out.find((r) => r.m.id === m.id)?.step).length;
    if (found || (devices.peek() ?? []).some((d) => d.module === m.id)) continue;
    try {
      const saved = await api.patchModule(m.id, false, true);
      modules.value = (modules.peek() ?? []).map((x) => (x.id === saved.id ? saved : x));
    } catch {
      /* it stays on */
    }
  }
  return out;
}
