// A pairing window on a network: it opens, counts down, and shows each device
// as it joins, to name, put in a room and show on the home screen or not; and,
// live, each device already on the network that leaves it or joins it again.
import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { Device, Operation } from '../../api/types';
import { IdentifyButton, identifyPart } from '../../controls/controls';
import { deviceIcon, placeName } from '../../home/model';
import { Icon } from '../../kit/icons';
import { Button, Meter } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { devices, onTopic, operations, upsertOperation } from '../../state/live';
import { may } from '../../state/system';
import { toast } from '../../state/toasts';
import { duration } from '../../text/format';
import { t } from '../../text/t';
import { Arrivals, arrived } from './Arrivals';
import { deviceNetwork, type Net } from './connect';

type Seen = 'left' | 'joined';

/**
 * What a device the network had already did since `since`: it left
 * (`left_at`), or joined again (`joined_at`, or, from a module that does
 * not say, it stopped answering and answers again).
 */
function seenOf(d: Device, since: number, before: Device['availability'] | undefined): Seen | undefined {
  if (d.left_at && Date.parse(d.left_at) >= since) return 'left';
  if (d.joined_at && Date.parse(d.joined_at) >= since) return 'joined';
  if (!d.joined_at && before && before !== 'online' && d.availability === 'online') return 'joined';
  return undefined;
}

/** Devices the network had that left it or joined it again while looking: "Joined again: Desk lamp", beside its room, with Identify. */
function Rejoined({ seen }: { seen: Map<string, Seen> }) {
  const all = devices.value ?? [];
  const list = [...seen].flatMap(([id, what]) => {
    const d = all.find((x) => x.id === id);
    return d ? [{ d, what }] : [];
  });
  if (!list.length) return null;
  return (
    <ul class="list arrivals" aria-live="polite">
      {list.map(({ d, what }) => {
        const identify = what === 'joined' ? identifyPart(d) : undefined;
        return (
          <li class="arrival" key={d.id}>
            <div class="arrival-head">
              <span class={what === 'left' ? 'row-icon tone-warn' : 'row-icon tone-ok'}>
                <Icon name={deviceIcon(d)} size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{what === 'left' ? t('pair.left', { name: d.name }) : t('pair.joined_again', { name: d.name })}</span>
                <span class="row-sub">{placeName(d.place) || t('arrive.no_room')}</span>
              </span>
              {identify && may('control', { device: d.id }) && <IdentifyButton device={d} part={identify} />}
            </div>
          </li>
        );
      })}
    </ul>
  );
}

/** How long a window stays open, in seconds. */
const WINDOW_S = 180;

export function Pairing({ n, autoStart }: { n: Net; autoStart?: boolean }) {
  const [op, setOp] = useState<Operation | null>(null);
  // Devices added since the first window opened here, by the core's clock.
  const [since, setSince] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());
  const [busy, setBusy] = useState(false);
  const started = useRef(false);
  const live = op ? (operations.value.get(op.id) ?? op) : null;
  const open = !!live && (live.state === 'running' || live.state === 'queued');
  useEffect(() => {
    if (!open) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [open]);
  const start = async () => {
    setBusy(true);
    try {
      const o = await api.pairing(n.module.id, 'PT3M', n.net.id);
      upsertOperation(o);
      setOp(o);
      setSince((s) => s ?? o.started);
      setNow(Date.now());
    } catch (e) {
      toast({ tone: 'warn', text: t('pair.failed'), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    if (autoStart && !started.current) {
      started.current = true;
      void start();
    }
  }, [autoStart]);
  const stop = () => op && api.cancelOperation(op.id).catch(() => undefined);
  const left = live ? Math.max(0, WINDOW_S - (now - Date.parse(live.started)) / 1000) : 0;
  const onThis = (d: Parameters<typeof deviceNetwork>[0]) => deviceNetwork(d)?.net.id === n.net.id;
  const joined = since ? (devices.value ?? []).filter((d) => d.module === n.module.id && arrived(d, undefined, since) && onThis(d)).length : 0;
  // Devices the network had, as each change of them arrives.
  const [seen, setSeen] = useState<Map<string, Seen>>(new Map());
  useEffect(() => {
    if (!since) return;
    const from = Date.parse(since) - 1000;
    const last = new Map((devices.peek() ?? []).map((d) => [d.id, d.availability]));
    return onTopic('devices', (m) => {
      const list = (Array.isArray(m.data) ? m.data : [m.data]) as (Device | undefined)[];
      for (const d of list) {
        if (!d?.id || d.module !== n.module.id) continue;
        const before = last.get(d.id);
        last.set(d.id, d.availability);
        if (arrived(d, undefined, since) || !onThis(d)) continue;
        const what = seenOf(d, from, before);
        if (what) setSeen((s) => (s.get(d.id) === what ? s : new Map(s).set(d.id, what)));
      }
    });
  }, [since]);
  return (
    <div class="stack">
      {open ? (
        <div class="notice tone-info pairing" role="status">
          <Icon name="wifi" />
          <div class="notice-body">
            <strong>{t('pair.open', { left: duration(left) })}</strong>
            <span>{t(n.kind === 'zigbee' ? 'pair.how_zigbee' : n.kind === 'zwave' ? 'pair.how_zwave' : 'pair.how')}</span>
            <Meter value={WINDOW_S - left} max={WINDOW_S} label={t('pair.window')} />
            <span class="muted small">{joined ? t('pair.joined', { count: joined }) : t('pair.waiting')}</span>
            <div>
              <Button size="sm" onClick={stop}>
                {t('pair.stop')}
              </Button>
            </div>
          </div>
        </div>
      ) : (
        <div class="stack-sm">
          {live && <p class="muted small">{joined ? t('pair.closed_joined', { count: joined }) : t('pair.closed_none')}</p>}
          <div>
            <Button variant="primary" icon="plus" busy={busy} onClick={start}>
              {live ? t('pair.again') : t('pair.start')}
            </Button>
          </div>
        </div>
      )}
      {since && <Rejoined seen={seen} />}
      {since && <Arrivals module={n.module.id} since={since} network={onThis} />}
    </div>
  );
}
