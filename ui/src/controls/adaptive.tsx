// A light's line for Adaptive Lighting, in its controls: whether it follows
// the sun's colour, what it is given now, a pause after its colour was set
// by hand with "Follow again", and for those who may configure the home a
// switch to turn it on or off for this light.
import { useState } from 'preact/hooks';
import type { Device, Part } from '../api/types';
import { Button, SwitchRow } from '../kit/kit';
import { adaptive, canFollow, followingOf, pausedText, resumeLight, setLightFollows, useAdaptive } from '../state/adaptive';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { may } from '../state/system';
import { percent, quantity } from '../text/format';
import { t } from '../text/t';

export function AdaptiveRow({ device, part }: { device: Device; part: Part }) {
  useAdaptive();
  const [busy, setBusy] = useState(false);
  const a = adaptive.value;
  if (!a || !canFollow(device, part, a.brightness ?? false)) return null;
  const l = followingOf(a, device.id, part.id);
  const configure = may('configure');
  if (!l && !configure) return null;
  const paused = (l?.paused ?? []).length > 0;
  const now = [l?.kelvin !== undefined ? quantity(l.kelvin, 'kelvin', 0) : '', l?.level !== undefined ? percent(l.level) : ''].filter(Boolean).join(' · ');
  const hint = !l
    ? a.needs_location
      ? t('adaptive.needs_location')
      : t('adaptive.off_hint')
    : paused
      ? pausedText(l.paused, true)
      : now
        ? t('adaptive.now', { now })
        : t('adaptive.on_hint');
  const flip = async (on: boolean) => {
    setBusy(true);
    try {
      await setLightFollows(a, device, part.id, on);
    } catch (x) {
      toast({ tone: 'danger', text: errorText(x) });
    } finally {
      setBusy(false);
    }
  };
  const resume = async () => {
    setBusy(true);
    try {
      await resumeLight(device.id, part.id);
    } catch (x) {
      toast({ tone: 'danger', text: errorText(x) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="stack-sm">
      {configure ? (
        <SwitchRow label={t('adaptive.follows')} hint={hint} checked={!!l} disabled={busy} onChange={(on) => void flip(on)} />
      ) : (
        <p class="muted small">
          {t('adaptive.follows')} · {hint}
        </p>
      )}
      {paused && may('control', { device: device.id, place: device.place ?? undefined }) && (
        <div>
          <Button size="sm" variant="quiet" icon="refresh" busy={busy} onClick={() => void resume()}>
            {t('adaptive.resume')}
          </Button>
        </div>
      )}
    </div>
  );
}
