// Internet radio on a player that plays addresses (feature play_url), loaded
// when first opened (docs/modules/online.md, "Internet radio"). It lists the
// home's stations (the parts with radio_station: of the online module's
// device `radio`, or of any other device) to play here, and finds more on
// radio-browser.info through that module's set-up conversation `radio`; a
// station chosen there is kept and played. Playing
// is two commands on the one command path: `tune` to the station (the
// directory gives its address now and counts the listen), then `play_url`
// to the player with the address the station reports. When the directory
// cannot be reached, the address it gave before is played. Nothing is
// loaded from the internet here: the directory's logos are left out.
import { effect } from '@preact/signals';
import { useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, Operation, Part, SetupStep } from '../api/types';
import { Button, IconButton, LinkButton, SelectField, TextField } from '../kit/kit';
import { command } from '../state/commands';
import { devices, modules, onOperation, onSetupStep, operations, reading, useTopics } from '../state/live';
import { may } from '../state/system';
import { errorText } from '../state/errors';
import { compare, quantity } from '../text/format';
import { partName } from '../text/names';
import { lang, t } from '../text/t';

interface P {
  device: Device;
  part: Part;
}
type Step = SetupStep['step'];

const MODULE = 'online';
const FINAL = new Set(['confirmed', 'sent', 'failed', 'unknown', 'cancelled', 'done']);
const COUNTRIES =
  'ADAEAFAGAIALAMAOARASATAUAWAXAZBABBBDBEBFBGBHBIBJBLBMBNBOBQBRBSBTBWBYBZCACCCDCFCGCHCICKCLCMCNCOCRCUCVCWCXCYCZDEDJDKDMDODZECEEEGEHERESETFIFJFKFMFOFRGAGBGDGEGFGGGHGIGLGMGNGPGQGRGTGUGWGYHKHNHRHTHUIDIEILIMINIOIQIRISITJEJMJOJPKEKGKHKIKMKNKPKRKWKYKZLALBLCLILKLRLSLTLULVLYMAMCMDMEMFMGMHMKMLMMMNMOMPMQMRMSMTMUMVMWMXMYMZNANCNENFNGNINLNONPNRNUNZOMPAPEPFPGPHPKPLPMPNPRPSPTPWPYQARERORSRURWSASBSCSDSESGSHSISJSKSLSMSNSOSRSSSTSVSXSYSZTCTDTGTHTJTKTLTMTNTOTRTTTVTWTZUAUGUSUYUZVAVCVEVGVIVNVUWFWSXKYEYTZAZMZW'.match(/../g)!;
// Languages as the directory names them: in English, from their codes.
const LANGUAGES = 'ar bg bs ca cs da de el en es et fa fi fr he hi hr hu id it ja ko lt lv mk nl no pl pt ro ru sk sl sq sr sv th tr uk vi zh'.split(' ');

/** The online module's device whose parts are the stations it keeps. */
const radioDevice = () => devices.value?.find((d) => d.module === MODULE && d.module_device === 'radio');
const isStation = (x: Part) => x.capabilities.some((c) => c.capability === 'radio_station');

/** A station's part, as the module names it after the directory's uuid. */
const partOf = (uuid: string) => `s_${uuid.replace(/-/g, '').toLowerCase().slice(0, 24)}`;

/** Waits for an operation to end, at most `ms`; it may have ended on the event connection already. */
function ended(op: Operation, ms: number): Promise<void> {
  if (FINAL.has(op.state) || FINAL.has(operations.peek().get(op.id)?.state ?? '')) return Promise.resolve();
  return new Promise((done) => {
    const stop = onOperation((o) => o.id === op.id && FINAL.has(o.state) && finish());
    const timer = setTimeout(finish, ms);
    function finish() {
      stop();
      clearTimeout(timer);
      done();
    }
  });
}

/** Waits until a condition on the live store holds, at most `ms`. */
function until(ok: () => boolean, ms: number): Promise<boolean> {
  return new Promise((done) => {
    let stop = () => {};
    const timer = setTimeout(() => {
      stop();
      done(false);
    }, ms);
    stop = effect(() => {
      if (!ok()) return;
      clearTimeout(timer);
      queueMicrotask(() => stop());
      done(true);
    });
  });
}

/** Answers a step; a progress step is followed by the step the module pushes. */
async function answer(flow: string, input: Record<string, unknown>): Promise<Step> {
  let stop = () => {};
  const pushed = new Promise<Step | null>((done) => {
    const timer = setTimeout(() => done(null), 30_000);
    const off = onSetupStep((s) => {
      const x = s as SetupStep;
      if (x.flow_id === flow && x.step.kind !== 'progress') {
        clearTimeout(timer);
        done(x.step);
      }
    });
    stop = () => {
      off();
      clearTimeout(timer);
    };
  });
  try {
    const s = await api.setupStep(flow, input);
    if (s.step.kind !== 'progress') return s.step;
    return (await pushed) ?? (await api.setupStep(flow, {})).step;
  } finally {
    stop();
  }
}

export function RadioPicker(p: P) {
  // Every station the person may play: the online module's, and any other device's.
  const radios = (devices.value ?? []).filter((d) => d.parts.some(isStation) && may('control', { device: d.id }));
  useTopics('devices', 'modules', ...radios.map((d) => `values:${d.id}`));
  const online = modules.value?.find((m) => m.id === MODULE);
  const running = online?.state === 'running' || online?.state === 'degraded';
  const [busy, setBusy] = useState('');
  const [note, setNote] = useState('');
  const [q, setQ] = useState({ name: '', country: '', language: '', tag: '' });
  const [found, setFound] = useState<{ flow: string; choices: NonNullable<Step['choices']> } | null>(null);
  const configure = may('configure') && running;

  async function play(r: Device, part: string) {
    setBusy(part);
    try {
      await ended(await api.command(r.id, { part, capability: 'radio_station', command: 'tune' }), 10_000);
    } catch {
      // The address the directory gave before is played.
    }
    setBusy('');
    const url = reading(r.id, part, 'radio_station', 'url').peek()?.data;
    if (typeof url === 'string') void command(p.device, p.part.id, 'media_playback', 'play_url', { url }, [{ part: p.part.id, capability: 'media_playback', value: 'state', data: 'playing' }]);
  }

  async function talk(f: () => Promise<void>) {
    setNote('');
    try {
      await f();
    } catch (e) {
      setNote(errorText(e));
    }
    setBusy('');
  }

  const search = () =>
    talk(async () => {
      setBusy('search');
      const s = await api.startSetup(MODULE, 'radio');
      const step = s.step.kind === 'form' ? await answer(s.flow_id, q) : s.step;
      if (step.kind === 'choice') setFound({ flow: s.flow_id, choices: (step.choices ?? []).filter((c) => c.id !== 'search') });
      else setNote([step.title, step.text].filter(Boolean).join(': '));
    });

  const keep = (flow: string, uuid: string) =>
    talk(async () => {
      setBusy(uuid);
      const step = await answer(flow, { choice: uuid });
      if (step.kind !== 'done') return setNote([step.title, step.text].filter(Boolean).join(': '));
      setFound(null);
      const part = partOf(uuid);
      if (await until(() => !!radioDevice()?.parts.some((x) => x.id === part), 10_000)) await play(radioDevice()!, part);
    });

  const remove = (part: string) =>
    talk(async () => {
      setBusy(part);
      const s = await api.startSetup(MODULE, 'radio_remove');
      const step = s.step.kind === 'choice' ? await answer(s.flow_id, { choice: part }) : s.step;
      if (step.kind !== 'done') setNote([step.title, step.text].filter(Boolean).join(': '));
    });

  if (!running && !radios.length)
    return (
      <div class="stack-sm">
        <p class="muted">{t('radio.module_off')}</p>
        {may('administer') && <LinkButton href="/modules" size="sm">{t('modules.title')}</LinkButton>}
      </div>
    );
  const regions = new Intl.DisplayNames([lang.value], { type: 'region' });
  const languages = new Intl.DisplayNames([lang.value], { type: 'language' });
  const english = new Intl.DisplayNames(['en'], { type: 'language' });
  const byName = (a: { label: string }, b: { label: string }) => compare(a.label, b.label);
  return (
    <div class="stack-sm">
      {!radios.length && <p class="muted">{t('radio.none')}</p>}
      <div class="list">
        {radios.flatMap((r) =>
          r.parts.filter(isStation).map((s) => {
            const codec = reading(r.id, s.id, 'radio_station', 'codec').value?.data;
            const rate = reading(r.id, s.id, 'radio_station', 'bitrate').value?.data;
            return (
              <div class="row" key={`${r.id}/${s.id}`}>
                <span class="row-text">
                  <span class="row-title">{s.name || partName(r, s)}</span>
                  <span class="row-sub">{[typeof codec === 'string' && codec, typeof rate === 'number' && quantity(rate, 'bit_per_second', 0)].filter(Boolean).join(' · ')}</span>
                </span>
                <span class="row-end">
                  <IconButton icon="play" size="sm" label={t('command.media_playback.play')} disabled={!!busy} onClick={() => void play(r, s.id)} />
                  {configure && r.module === MODULE && <IconButton icon="trash" size="sm" label={t('common.remove')} disabled={!!busy} onClick={() => void remove(s.id)} />}
                </span>
              </div>
            );
          }),
        )}
      </div>
      {configure && (
        <form
          class="stack-sm"
          onSubmit={(e) => {
            e.preventDefault();
            void search();
          }}
        >
          <TextField label={t('device.name')} value={q.name} maxLength={100} onValue={(name) => setQ({ ...q, name })} />
          <SelectField
            label={t('radio.country')}
            value={q.country}
            onValue={(country) => setQ({ ...q, country })}
            options={[{ value: '', label: t('radio.any') }, ...COUNTRIES.map((c) => ({ value: c, label: regions.of(c) ?? c })).sort(byName)]}
          />
          <SelectField
            label={t('radio.language')}
            value={q.language}
            onValue={(language) => setQ({ ...q, language })}
            options={[{ value: '', label: t('radio.any') }, ...LANGUAGES.map((c) => ({ value: (english.of(c) ?? c).toLowerCase(), label: languages.of(c) ?? c })).sort(byName)]}
          />
          <TextField label={t('radio.tag')} value={q.tag} maxLength={40} onValue={(tag) => setQ({ ...q, tag })} />
          <div>
            <Button type="submit" size="sm" icon="search" busy={busy === 'search'} disabled={!!busy || !Object.values(q).some((x) => x.trim())}>
              {t('radio.find')}
            </Button>
          </div>
        </form>
      )}
      {note && <p class="muted">{note}</p>}
      {found && (
        <div class="list">
          {found.choices.map((c) => (
            <div class="row" key={c.id}>
              <span class="row-text">
                <span class="row-title">{c.title}</span>
                {c.text && <span class="row-sub">{c.text}</span>}
              </span>
              <span class="row-end">
                <IconButton icon="play" size="sm" label={t('command.media_playback.play')} disabled={!!busy} onClick={() => void keep(found.flow, c.id)} />
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
