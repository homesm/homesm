// Devices controlled by a remote's learned buttons: each button is a part
// with the `infrared` capability, or `radio_button` for a 433 or 315 MHz
// radio remote's, and the device has no values. A button is sent; the UI
// says it was sent and never claims the device followed, because neither
// gives an answer.
import type { Device, Part } from '../api/types';
import { cx } from '../kit/kit';
import { command, outcomeText, partOutcome } from '../state/commands';
import { t } from '../text/t';

/** A learned button of a remote: infrared, or a radio remote's. */
export const isRemoteCap = (c: string | undefined) => c === 'infrared' || c === 'radio_button';

/** A device whose every part is a learned button of a remote. */
export function isRemoteDevice(d: Device): boolean {
  return d.parts.length > 0 && d.parts.every((p) => p.capabilities.length > 0 && p.capabilities.every((c) => isRemoteCap(c.capability)));
}

/** A button's name: the person's own, else the label it was learned with. */
export const buttonName = (p: Part) => p.name || p.id;

export function sendIr(device: Device, part: Part, repeat?: number) {
  const cap = part.capabilities.find((c) => isRemoteCap(c.capability))?.capability ?? 'infrared';
  void command(device, part.id, cap, 'send', repeat && repeat > 1 ? { repeat } : undefined);
}

/** The latest outcome of any of the device's buttons, for its tile. */
export function lastSend(device: Device): { part: string; state: string } | null {
  let best: { part: string; state: string; at: number } | null = null;
  for (const p of device.parts) {
    const o = partOutcome(device.id, p.id);
    if (o && (!best || o.at > best.at)) best = { part: p.id, state: o.state, at: o.at };
  }
  return best;
}

/** A small word for a send: on its way, sent, or not sent. */
export function SendMark({ state }: { state?: string }) {
  if (!state) return null;
  if (state === 'sending') return <span class="mark mark-sending" role="status" aria-label={t('outcome.sending')} />;
  if (state === 'sent' || state === 'confirmed') return <span class="mark mark-sent" role="status">{t('outcome.sent_short')}</span>;
  return (
    <span class="mark mark-warn" role="status">
      {outcomeText(state)}
    </span>
  );
}

/** Every button of a remote-controlled device, as a grid of send buttons. */
export function IrGrid({ device }: { device: Device }) {
  return (
    <div class="ir-grid">
      {device.parts.map((p) => {
        const o = partOutcome(device.id, p.id);
        return (
          <button type="button" class={cx('ir-btn', o?.state === 'sending' && 'is-sending')} key={p.id} onClick={() => sendIr(device, p)} disabled={device.availability === 'offline'}>
            <span class="ir-label">{buttonName(p)}</span>
            <SendMark state={o?.state} />
          </button>
        );
      })}
    </div>
  );
}
