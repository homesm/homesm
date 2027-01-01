// "Wake up with the home" asks first (rules.md, "Recipes"): the wake-up
// alarm; the lights to fade up, rooms or single lights, over how long and to
// what level; the blinds to open; the speaker that says good morning in the
// home's voice, or where the home has none a siren with tones (the hub's
// buzzer) that chimes; and the thermostats set before the ring, and to what.
// The rule it makes (`wakeRule`) opens in the editor to change before it is
// saved; loaded when the block is opened.
import { useState } from 'preact/hooks';
import type { Device, Part } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Button, SelectField, SwitchRow, TextField } from '../kit/kit';
import { capOf, floorGroups, has, partKind, placeName } from '../home/model';
import { devices } from '../state/live';
import { people } from '../state/system';
import { duration, percent, unitSymbol } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import { type BlockFormProps, type Target, wakeRule } from './blocks';

const key = (x: Target) => ('device' in x ? `${x.device}/${x.part}` : `${x.place}/${x.kind}`);
const partsWhere = (f: (d: Device, p: Part) => boolean) => (devices.value ?? []).flatMap((device) => device.parts.filter((p) => f(device, p)).map((part) => ({ device, part, target: { device: device.id, part: part.id } as Target })));
const MINUTES = [5, 10, 15, 20, 30, 45, 60];
const LEVELS = [30, 50, 60, 80, 100];
const COVERS = ['blind', 'curtain', 'shutter'];

type Choice = { target: Target; label: string; hint?: string };

/** Targets to switch in or out. */
function Pick({ legend, choices, value, set }: { legend: string; choices: Choice[]; value: Target[]; set: (v: Target[]) => void }) {
  if (!choices.length) return null;
  const on = (x: Target) => value.some((y) => key(y) === key(x));
  return (
    <fieldset class="stack-sm">
      <legend>{legend}</legend>
      {choices.map((c) => (
        <SwitchRow key={key(c.target)} label={c.label} hint={c.hint} checked={on(c.target)} onChange={(v) => set(v ? [...value, c.target] : value.filter((y) => key(y) !== key(c.target)))} />
      ))}
    </fieldset>
  );
}

export function WakeBlock({ alarm, onDone, onClose }: BlockFormProps) {
  const alarms = partsWhere((_, p) => has(p, 'alarm'));
  const [chosen, setChosen] = useState(alarm ?? alarms[0]?.device.id ?? '');
  const lightParts = partsWhere((d, p) => partKind(d, p) === 'light');
  const rooms: Choice[] = floorGroups.value
    .flatMap((g) => g.rooms)
    .filter((r) => lightParts.some((x) => x.device.place === r.id))
    .map((r) => ({ target: { place: r.id, kind: 'light' }, label: r.name }));
  const lights: Choice[] = [...rooms, ...lightParts.map((x) => ({ target: x.target, label: partName(x.device, x.part), hint: placeName(x.device.place) }))];
  const blinds: Choice[] = partsWhere((d, p) => has(p, 'window_covering') && COVERS.includes(partKind(d, p))).map((x) => ({ target: x.target, label: partName(x.device, x.part), hint: placeName(x.device.place) }));
  const thermostats: Choice[] = partsWhere((_, p) => has(p, 'thermostat')).map((x) => ({ target: x.target, label: partName(x.device, x.part), hint: placeName(x.device.place) }));
  const voice = partsWhere((_, p) => has(p, 'speech'))[0];
  // With a voice the players that play addresses; without one the sirens with tones, which chime.
  const speakers = voice ? partsWhere((_, p) => !!capOf(p, 'media_playback')?.features?.includes('play_url')) : partsWhere((_, p) => !!capOf(p, 'siren')?.features?.includes('tones'));
  const [fade, setFade] = useState<Target[]>([]);
  const [minutes, setMinutes] = useState(15);
  const [level, setLevel] = useState(80);
  const [open, setOpen] = useState<Target[]>([]);
  const [speaker, setSpeaker] = useState('');
  const [heat, setHeat] = useState<Target[]>([]);
  const [temperature, setTemperature] = useState('21');
  const person = alarms.find((a) => a.device.id === chosen)?.device.helper?.person;
  const name = (people.value ?? []).find((p) => p.id === person)?.name ?? '';
  const sp = speakers.find((x) => key(x.target) === speaker)?.target;
  const degrees = Number(temperature.replace(',', '.'));
  const ok = !!chosen && (fade.length > 0 || open.length > 0 || !!sp || heat.length > 0) && (!heat.length || Number.isFinite(degrees));
  const make = () =>
    onDone(
      wakeRule({
        alarm: chosen,
        lights: fade,
        minutes,
        level,
        blinds: open,
        ...(sp && voice ? { speaker: sp, voice: { device: voice.device.id, part: voice.part.id } } : sp ? { chime: sp } : {}),
        hello: t('block.wake_alarm_hello', { name }).replace(/,\s*$/, ''),
        thermostats: heat,
        temperature: degrees,
      }),
    );
  return (
    <Dialog
      open
      size="lg"
      title={t('block.wake_alarm')}
      description={t('wake.block_intro')}
      onClose={onClose}
      onSubmit={() => ok && make()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" disabled={!ok}>
            {t('wake.block_make')}
          </Button>
        </>
      }
    >
      {alarms.length ? (
        <SelectField label={t('wake.block_alarm')} value={chosen} onValue={setChosen} options={alarms.map((a) => ({ value: a.device.id, label: a.device.name }))} />
      ) : (
        <p class="muted">{t('wake.block_none')}</p>
      )}
      <Pick legend={t('wake.block_lights')} choices={lights} value={fade} set={setFade} />
      {fade.length > 0 && (
        <div class="form-row">
          <SelectField label={t('wake.block_minutes')} value={String(minutes)} onValue={(v) => setMinutes(Number(v))} options={MINUTES.map((m) => ({ value: String(m), label: duration(m * 60) }))} />
          <SelectField label={t('wake.block_level')} value={String(level)} onValue={(v) => setLevel(Number(v))} options={LEVELS.map((l) => ({ value: String(l), label: percent(l) }))} />
        </div>
      )}
      <Pick legend={t('wake.block_blinds')} choices={blinds} value={open} set={setOpen} />
      {speakers.length > 0 && (
        <SelectField
          label={voice ? t('wake.block_speaker') : t('wake.block_chime')}
          value={speaker}
          onValue={setSpeaker}
          options={[{ value: '', label: t('wake.block_nothing') }, ...speakers.map((x) => ({ value: key(x.target), label: partName(x.device, x.part), group: placeName(x.device.place) }))]}
        />
      )}
      <Pick legend={t('wake.block_heat')} choices={thermostats} value={heat} set={setHeat} />
      {heat.length > 0 && <TextField label={t('wake.block_temperature')} suffix={unitSymbol('celsius')} inputMode="decimal" value={temperature} onValue={setTemperature} />}
    </Dialog>
  );
}
