// "Your other homes", folded below a picker's devices (rules, routines,
// scenes, recipes, cards), for a person with Multihome on and homes linked.
// Unfolded, it reads each linked home's devices through this core and
// offers the ones that fit, made into the picker's own choices. Picking one
// asks once whether to show it in this home; it then becomes a device of
// this home (of the module `homes`) and is what the picker answers.
// Loaded only when a picker shows it.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, HomeCard } from '../api/types';
import { confirm } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Spinner } from '../kit/kit';
import { devices } from '../state/live';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import '../styles/homes.css';

export interface Choice {
  label: string;
  sub?: string;
  group?: string;
  data: unknown;
}

/** The person's linked homes, read once per page. */
let homes: Promise<HomeCard[]> | null = null;
function linked(): Promise<HomeCard[]> {
  homes ??= api.homes().then(
    (r) => r.homes.filter((h) => !h.here),
    (e) => {
      homes = null;
      throw e;
    },
  );
  return homes;
}

/** The choice's data, naming the device here in place of the one there. */
function here(data: unknown, there: string, id: string): unknown {
  if (Array.isArray(data)) return data.map((x) => here(x, there, id));
  if (data && typeof data === 'object') {
    const o: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(data)) o[k] = k === 'device' && v === there ? id : here(v, there, id);
    return o;
  }
  return data;
}

const remoteOf = (data: unknown): string | undefined => (data && typeof data === 'object' ? ((data as { device?: unknown }).device as string | undefined) : undefined);

type Found = { home: HomeCard; devices: Device[]; choices: Choice[] } | { home: HomeCard; failed: string };

function HomeChoices({ f, onPick }: { f: Found; onPick: (data: unknown) => void }) {
  const [busy, setBusy] = useState(false);
  if ('failed' in f) return <p class="muted small">{f.failed}</p>;
  if (!f.choices.length) return <p class="muted small">{t('homes.other_none')}</p>;
  const take = async (c: Choice) => {
    const remote = remoteOf(c.data);
    const d = f.devices.find((x) => x.id === remote);
    if (!remote || !d) return;
    const ok = await confirm({ title: t('homes.show_title', { home: f.home.name, name: d.name }), text: t('homes.show_text'), yes: t('homes.show_yes') });
    if (!ok) return;
    setBusy(true);
    try {
      const mine = await api.showDevice(f.home.id, remote);
      const list = devices.peek() ?? [];
      if (!list.some((x) => x.id === mine.id)) devices.value = [...list, mine];
      onPick(here(c.data, remote, mine.id));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="pick-list" aria-busy={busy}>
      {f.choices.map((c, n) => (
        <button type="button" class="pick-item" disabled={busy} onClick={() => void take(c)} key={n}>
          <span class="pick-label">{c.label}</span>
          {c.sub && <span class="pick-sub">{c.sub}</span>}
          <Icon name="home" size={14} />
        </button>
      ))}
    </div>
  );
}

export function OtherHomes({ build, onPick }: { build: (list: Device[]) => Choice[]; onPick: (data: unknown) => void }) {
  const [list, setList] = useState<HomeCard[] | null>(null);
  const [found, setFound] = useState<Found[] | null>(null);
  useEffect(() => {
    linked().then(setList, () => setList([]));
  }, []);
  // Only with homes linked.
  if (!list?.length) return null;
  const load = async () => {
    if (found) return;
    const out = await Promise.all(
      list.map(async (home): Promise<Found> => {
        try {
          // A device shown here already is among this home's own.
          const shown = new Set((devices.peek() ?? []).filter((d) => d.module === 'homes').map((d) => d.module_device));
          const devs = (await api.homeDevices(home.id)).filter((d) => !shown.has(`${home.id}.${d.id}`));
          return { home, devices: devs, choices: build(devs).map((c) => ({ ...c, group: home.name })) };
        } catch (e) {
          return { home, failed: `${t('homes.other_failed', { home: home.name })} ${errorText(e)}` };
        }
      }),
    );
    setFound(out);
  };
  return (
    <details class="pick-group other-homes" onToggle={(e) => (e.currentTarget as HTMLDetailsElement).open && void load()}>
      <summary class="control-title">{t('homes.other_homes')}</summary>
      {!found && <Spinner label={t('common.loading')} />}
      {found?.map((f) => (
        <div class="pick-group" key={f.home.id}>
          <h4 class="pick-home">{f.home.name}</h4>
          <HomeChoices f={f} onPick={onPick} />
        </div>
      ))}
    </details>
  );
}
