// A voice's page (a part with speech, such as the online module's voice
// from ElevenLabs): a box to try a sentence on one of the home's players,
// as a rule's step "Say on a speaker" says it (docs/modules/online.md, "A
// voice from ElevenLabs"). Loaded when such a page is first shown.
import { useState } from 'preact/hooks';
import type { Device, Part } from '../api/types';
import { Button, SelectField, TextField } from '../kit/kit';
import { say } from '../state/commands';
import { devices } from '../state/live';
import { may } from '../state/system';
import { partName } from '../text/names';
import { t, tx } from '../text/t';
import { limitsOf } from './values';

interface P {
  device: Device;
  part: Part;
}

/** The parts that play addresses (media_playback with play_url) the person may control. */
function players(): { value: string; label: string }[] {
  const out: { value: string; label: string }[] = [];
  for (const d of devices.value ?? [])
    for (const p of d.parts)
      if (p.capabilities.some((c) => c.capability === 'media_playback' && !!c.features?.includes('play_url')) && may('control', { device: d.id, place: d.place ?? undefined }))
        out.push({ value: `${d.id}/${p.id}`, label: partName(d, p) });
  return out;
}

export function SpeakBox({ device, part }: P) {
  const list = players();
  const voices = limitsOf(part, 'speech', 'voice').options ?? [];
  const [text, setText] = useState('');
  const [on, setOn] = useState(list[0]?.value ?? '');
  const [voice, setVoice] = useState('');
  const [busy, setBusy] = useState(false);
  if (!list.length) return <p class="muted small">{t('speak.no_player')}</p>;
  const go = async () => {
    const [d, p] = on.split('/');
    if (!d || !p || !text.trim()) return;
    setBusy(true);
    await say(device, { part: part.id, text: text.trim().slice(0, 1000), on: [{ device: d, part: p }], ...(voice ? { voice_name: voice } : {}) });
    setBusy(false);
  };
  return (
    <div class="stack-sm">
      <TextField label={t('speak.text')} value={text} onValue={setText} maxLength={1000} placeholder={t('speak.example')} />
      <SelectField label={t('speak.on')} value={on} onValue={setOn} options={list} />
      {voices.length > 1 && <SelectField label={t('speak.voice')} value={voice} onValue={setVoice} options={[{ value: '', label: t('speak.own_voice') }, ...voices.map((v) => ({ value: v, label: tx(`option.${v}`, v) }))]} />}
      <div>
        <Button icon="volume" size="sm" busy={busy} disabled={!text.trim() || busy} onClick={() => void go()}>
          {t('speak.go')}
        </Button>
      </div>
    </div>
  );
}
