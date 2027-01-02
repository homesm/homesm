// A wake-up alarm's tile and device page (docs/contracts/api.md, "A wake-up
// alarm"), in a chunk of its own loaded when one is first shown: what it
// says (ringing, snoozed until when, or its next ring and why) and its
// buttons (Skip next, Ring next once skipped; Snooze and Stop while it
// rings, Stop while it is snoozed), each a command on the one command path.
import type { Device, Part } from '../api/types';
import type { IconName } from '../kit/icons';
import { command, shown } from '../state/commands';
import { dayName, time } from '../text/format';
import { t } from '../text/t';
import { ActionRow } from './more';

interface P {
  device: Device;
  part: Part;
}

const val = ({ device, part }: P, value: string) => shown(device.id, part.id, 'alarm', value).data;

/** What a wake-up alarm says: ringing, snoozed until when, or its next ring and why ("Mon 06:45 · early event"). */
export function wakeText(p: P): string {
  const st = val(p, 'state');
  if (st === 'ringing') return t('wake.ringing');
  const until = val(p, 'snoozed_until');
  if (st === 'snoozed' && typeof until === 'string') return t('wake.snoozed', { time: time(until) });
  const next = val(p, 'next');
  if (typeof next !== 'string') return t('wake.none');
  const marks = [val(p, 'why') === 'early_event' ? t('wake.early_mark') : '', val(p, 'skip_next') === true ? t('wake.skipping_mark') : ''];
  return [`${dayName(next, 'short')} ${time(next)}`, ...marks].filter(Boolean).join(' · ');
}

/** A wake-up alarm's buttons: Skip next (Ring next once skipped), Snooze and Stop while it rings, Stop while it is snoozed. */
export function wakeActions(p: P): { icon: IconName; label: string; run: () => void }[] {
  const st = val(p, 'state');
  const go = (cmd: string, args?: Record<string, unknown>) => () => void command(p.device, p.part.id, 'alarm', cmd, args);
  const stop = { icon: 'stop' as const, label: t('command.alarm.stop'), run: go('stop') };
  if (st === 'ringing') return [{ icon: 'clock', label: t('command.alarm.snooze'), run: go('snooze') }, stop];
  if (st === 'snoozed') return [stop];
  const skip = val(p, 'skip_next') === true;
  return [{ icon: skip ? 'bell' : 'next', label: skip ? t('wake.ring_next') : t('wake.skip_next'), run: go('skip', { skip_next: !skip }) }];
}

/** On the device page. */
export function WakeControls(p: P) {
  return (
    <div class="stack-sm">
      <p class="control-state" aria-live="polite">
        {wakeText(p)}
      </p>
      <ActionRow actions={wakeActions(p)} />
    </div>
  );
}
