// Moods (a chunk of its own, loaded on a room's page when it has lights):
// ready-made light moods for the room (Bright, Relax, Reading, Night) and the
// moods people saved for it. A mood is a scene labelled "Mood" whose settings
// are the room's lights, so a rule applies it like any scene. A ready-made
// mood becomes such a scene the first time someone who may configure uses
// it; for anyone else it is sent to the lights as it is.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { AutomationEntry, Device, Part, Place } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, TextField } from '../kit/kit';
import { limitsOf } from '../controls/values';
import { command, shown } from '../state/commands';
import { errorText } from '../state/errors';
import { upsertOperation } from '../state/live';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { t, type Key } from '../text/t';
import { has, partKind } from './model';

type Light = { d: Device; p: Part };
type Setting = { target: { device: string; part: string }; capability: string; command: string; args?: Record<string, unknown> };

/** The ready-made moods: how bright and how warm. */
const MOODS = [
  { id: 'bright', level: 100, kelvin: 4000, plainOn: true },
  { id: 'reading', level: 80, kelvin: 3500, plainOn: true },
  { id: 'relax', level: 40, kelvin: 2700, plainOn: false },
  { id: 'night', level: 5, kelvin: 2200, plainOn: false },
] as const;

/** The label that makes a scene a mood (`mood.label`), in every language the UI speaks: whoever saved it, everyone sees it. */
export const MOOD_LABELS =
  'mood|настроение|nálada|stemning|stimmung|ατμόσφαιρα|ambiente|meeleolu|tunnelma|ambiance|raspoloženje|hangulat|atmosfera|ムード|분위기|nuotaika|noskaņa|sfeer|nastrój|atmosferă|razpoloženje|stämning|บรรยากาศ|настрій|氛围'.split('|');
const isMood = (s: AutomationEntry) => ((s.document as { labels?: string[] }).labels ?? []).some((l) => MOOD_LABELS.includes(l.toLowerCase()));

export function lightsOf(list: Device[]): Light[] {
  return list.flatMap((d) => d.parts.filter((p) => partKind(d, p) === 'light' && (has(p, 'onoff') || has(p, 'level'))).map((p) => ({ d, p })));
}

const clamp = (v: number, l: { min?: number; max?: number }) => Math.min(l.max ?? v, Math.max(l.min ?? v, v));

/** A ready-made mood's settings for these lights. */
function settingsFor(m: (typeof MOODS)[number], lights: Light[]): Setting[] {
  const out: Setting[] = [];
  for (const { d, p } of lights) {
    const target = { device: d.id, part: p.id };
    if (has(p, 'level')) out.push({ target, capability: 'level', command: 'set_level', args: { level: { number: m.level, unit: 'percent' } } });
    else out.push({ target, capability: 'onoff', command: m.plainOn ? 'turn_on' : 'turn_off' });
    if (has(p, 'color_temperature'))
      out.push({ target, capability: 'color_temperature', command: 'set_color_temperature', args: { kelvin: { number: clamp(m.kelvin, limitsOf(p, 'color_temperature', 'kelvin')), unit: 'kelvin' } } });
  }
  return out;
}

/** The lights as they are now, as settings (as the scene editor's "Remember how it is now"). */
function settingsNow(lights: Light[]): Setting[] {
  const out: Setting[] = [];
  for (const { d, p } of lights) {
    const target = { device: d.id, part: p.id };
    const v = (c: string, val: string) => shown(d.id, p.id, c, val).data;
    if (has(p, 'onoff') && v('onoff', 'on') === false) {
      out.push({ target, capability: 'onoff', command: 'turn_off' });
      continue;
    }
    if (has(p, 'onoff') && !has(p, 'level')) out.push({ target, capability: 'onoff', command: 'turn_on' });
    if (has(p, 'level') && typeof v('level', 'level') === 'number') out.push({ target, capability: 'level', command: 'set_level', args: { level: { number: v('level', 'level'), unit: 'percent' } } });
    if (has(p, 'color_temperature') && typeof v('color_temperature', 'kelvin') === 'number')
      out.push({ target, capability: 'color_temperature', command: 'set_color_temperature', args: { kelvin: { number: v('color_temperature', 'kelvin'), unit: 'kelvin' } } });
    else if (has(p, 'color') && v('color', 'color')) out.push({ target, capability: 'color', command: 'set_color', args: { color: { color: v('color', 'color') } } });
    if (has(p, 'light_effect') && typeof v('light_effect', 'effect') === 'string') out.push({ target, capability: 'light_effect', command: 'set_effect', args: { effect: { option: v('light_effect', 'effect') } } });
  }
  return out;
}

/** An id for a mood's scene: letters, digits and _ from its words. */
function idOf(...words: string[]): string {
  const s = words
    .join('_')
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .slice(0, 48);
  return /^[a-z]/.test(s) ? s : `mood_${s}`.slice(0, 48);
}

/** Sends settings to the lights straight away, for someone who may not save scenes. */
async function sendNow(lights: Light[], settings: Setting[]) {
  const plain = (a?: Record<string, unknown>) => (a ? Object.fromEntries(Object.entries(a).map(([k, v]) => [k, (v as { number?: number }).number ?? v])) : undefined);
  await Promise.all(
    settings.map((s) => {
      const l = lights.find((x) => x.d.id === s.target.device && x.p.id === s.target.part);
      return l ? command(l.d, s.target.part, s.capability, s.command, plain(s.args)) : undefined;
    }),
  );
}

export function Moods({ place, devices }: { place: Place; devices: Device[] }) {
  const lights = lightsOf(devices);
  const [scenes, setScenes] = useState<AutomationEntry[] | null>(null);
  const [busy, setBusy] = useState('');
  const [naming, setNaming] = useState<string | null>(null);
  const configure = may('configure');
  const load = () => api.automation('scenes').then(setScenes, () => setScenes([]));
  useEffect(() => void load(), [place.id]);
  if (!lights.length) return null;
  const ids = new Set(lights.map((l) => l.d.id));
  // Moods of this room: scenes labelled Mood whose every setting is a light here.
  const saved = (scenes ?? []).filter((s) => {
    const st = (s.document as { settings?: Setting[] }).settings ?? [];
    return isMood(s) && st.length > 0 && st.every((x) => ids.has(x.target.device));
  });
  const run = async (id: string) => {
    upsertOperation(await api.run('scenes', id));
  };
  const save = async (id: string, name: string, settings: Setting[]) => {
    const doc = { format: 1, type: 'scene', id, name, labels: [t('mood.label')], settings };
    await api.createAutomation('scenes', doc);
    await load();
  };
  const ready = async (m: (typeof MOODS)[number]) => {
    setBusy(m.id);
    try {
      const name = `${t(`mood.${m.id}` as Key)} · ${place.name}`;
      const id = idOf(m.id, place.id.replace(/^p_/, ''));
      const have = saved.find((s) => (s.document as { id: string }).id === id) ?? (scenes ?? []).find((s) => (s.document as { id: string }).id === id);
      const settings = settingsFor(m, lights);
      if (have) await run(id);
      else if (configure) {
        await save(id, name, settings);
        await run(id);
      } else await sendNow(lights, settings);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy('');
    }
  };
  const keep = async () => {
    const name = (naming ?? '').trim();
    if (!name) return;
    setBusy('save');
    try {
      const base = idOf(name, place.id.replace(/^p_/, ''));
      const taken = new Set((scenes ?? []).map((s) => (s.document as { id: string }).id));
      let id = base;
      for (let i = 2; taken.has(id); i++) id = `${base.slice(0, 44)}_${i}`;
      await save(id, name, settingsNow(lights));
      setNaming(null);
      toast({ tone: 'ok', text: t('mood.saved', { name }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy('');
    }
  };
  // A mood of the room's own by a ready-made one's name stands in its place.
  const names = new Set(saved.map((s) => (s.document as { name: string }).name.toLocaleLowerCase()));
  const readyIds = new Set(MOODS.map((m) => idOf(m.id, place.id.replace(/^p_/, ''))));
  return (
    <section class="moods" aria-label={t('mood.title')}>
      <div class="moods-row">
        <Icon name="palette" size={16} />
        {MOODS.filter((m) => !names.has(t(`mood.${m.id}` as Key).toLocaleLowerCase())).map((m) => (
          <button type="button" class="chip" key={m.id} aria-busy={busy === m.id || undefined} disabled={!!busy} onClick={() => void ready(m)}>
            {t(`mood.${m.id}` as Key)}
          </button>
        ))}
        {saved
          .filter((s) => !readyIds.has((s.document as { id: string }).id))
          .map((s) => {
            const d = s.document as { id: string; name: string };
            return (
              <button type="button" class="chip" key={d.id} aria-busy={busy === d.id || undefined} disabled={!!busy} onClick={() => (setBusy(d.id), run(d.id).catch((e) => toast({ tone: 'warn', text: errorText(e) })).finally(() => setBusy('')))}>
                {d.name}
              </button>
            );
          })}
        {configure && naming === null && (
          <button type="button" class="chip" onClick={() => setNaming('')} title={t('mood.save_hint')}>
            <Icon name="plus" size={14} /> {t('mood.save')}
          </button>
        )}
      </div>
      {naming !== null && (
        <form
          class="moods-save"
          onSubmit={(e) => {
            e.preventDefault();
            void keep();
          }}
        >
          <TextField label={t('mood.name')} value={naming} onValue={setNaming} maxLength={60} />
          <Button type="submit" size="sm" variant="primary" busy={busy === 'save'} disabled={!naming.trim()}>
            {t('common.save')}
          </Button>
          <Button size="sm" variant="quiet" onClick={() => setNaming(null)}>
            {t('common.cancel')}
          </Button>
        </form>
      )}
    </section>
  );
}
