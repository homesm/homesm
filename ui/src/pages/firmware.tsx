// Firmware updates, for people who are not technical (docs/development/ui.md,
// "Firmware updates"): a device's firmware and the update its module found,
// what installing it means in plain words, its progress and how it ended,
// on the device's page; the devices with an update and looking for updates
// now, in Settings › Updates, with the devices too old for their module
// beside them; the mark in the device list. Nothing of it is shown while no
// module updates firmware and no device is too old.
import { computed } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, FirmwareSummary, FirmwareUpdate } from '../api/types';
import { confirm } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Card, Meter, Pill } from '../kit/kit';
import { placePath } from '../home/model';
import { errorText } from '../state/errors';
import { devices, operations, upsertOperation } from '../state/live';
import { may, session } from '../state/system';
import { toast } from '../state/toasts';
import { bytes, compare, duration, isoSeconds, percent, relative, when } from '../text/format';
import { deviceName } from '../text/names';
import { t } from '../text/t';
import { isProtectedDevice } from './access';

/** The firmware a device runs, as updates name it. */
export function installedOf(d: Device): string | undefined {
  return d.firmware?.installed ?? d.versions?.software;
}

/** An update waiting to be installed: offered, and none running. */
export function waitingUpdate(d: Device): FirmwareUpdate | undefined {
  return d.firmware?.updating ? undefined : d.firmware?.update;
}

/** "Update" or "Updating" beside a device in a list. */
export function UpdateMark({ device }: { device: Device }) {
  if (device.firmware?.updating) return <Pill tone="info">{t('firmware.mark_updating')}</Pill>;
  if (device.firmware?.update) return <Pill tone="info" icon="arrowup">{t('firmware.mark')}</Pill>;
  return null;
}

/** What installing an update means, sentence by sentence. */
function meaning(u: FirmwareUpdate): string[] {
  const s = isoSeconds(u.duration);
  const time = Number.isNaN(s) ? null : duration(s, 'long', 1);
  return [
    u.sleepy ? t('firmware.sleepy') : null,
    time ? t(u.sleepy ? 'firmware.takes_awake' : 'firmware.takes', { time }) : t('firmware.takes_unknown'),
    t('firmware.restarts'),
    u.keep_powered ? t('firmware.keep_powered') : null,
    u.may_unpair ? t('firmware.may_unpair') : null,
  ].filter((x): x is string => !!x);
}

/** The signed-in person's right for locks, alarms and garage doors. */
const mayProtected = computed(() => !!session.value?.rights.protected_kinds);

/** May the person signed in update this device? */
export function mayUpdate(d: Device): boolean {
  return may('configure', { device: d.id, place: d.place }) && (!isProtectedDevice(d) || mayProtected.value);
}

/** Asks with what it means, then starts the update. */
export async function startUpdate(d: Device, u: FirmwareUpdate): Promise<void> {
  const ok = await confirm({
    title: t('firmware.confirm_title', { name: deviceName(d), version: u.version }),
    text: meaning(u).join(' '),
    yes: t('firmware.confirm_yes'),
  });
  if (!ok) return;
  try {
    upsertOperation(await api.updateFirmware(d.id, u.version));
    toast({ tone: 'info', text: t('firmware.started', { name: deviceName(d) }) });
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}

/** The update that runs: its state in words and its progress. */
function Updating({ device }: { device: Device }) {
  const u = device.firmware!.updating!;
  const sleepy = !!device.firmware?.update?.sleepy;
  const p = u.progress ?? 0;
  const own = operations.value.get(u.operation);
  const [stopping, setStopping] = useState(false);
  const words =
    u.state === 'queued'
      ? t(sleepy ? 'firmware.waiting_wake' : 'firmware.waiting')
      : p >= 100
        ? t('firmware.installing')
        : t('firmware.sending', { percent: percent(p) });
  const stop = async () => {
    if (!(await confirm({ title: t('firmware.stop_title'), text: t('firmware.stop_text'), yes: t('firmware.stop') }))) return;
    setStopping(true);
    try {
      await api.cancelOperation(u.operation);
    } catch (e) {
      toast({ tone: 'warn', text: (e as { code?: string }).code === 'conflict' ? t('firmware.cannot_stop') : errorText(e) });
    } finally {
      setStopping(false);
    }
  };
  return (
    <div class="notice tone-info" role="status">
      <Icon name="refresh" />
      <div class="notice-body">
        <strong>{t('firmware.updating', { version: u.version })}</strong>
        <span>{words}</span>
        {u.state === 'running' && <Meter value={p} max={100} label={t('firmware.updating', { version: u.version })} />}
        <span class="muted small">{t('firmware.dont_worry')}</span>
        {/* Only the person who started it, or an administrator, sees its operation and may stop it. */}
        {own && p < 100 && (
          <div>
            <Button size="sm" variant="quiet" icon="stop" busy={stopping} onClick={stop}>
              {t('firmware.stop')}
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}

/** How the last update ended. */
function LastUpdate({ device }: { device: Device }) {
  const l = device.firmware!.last!;
  const tone = l.state === 'done' ? 'ok' : l.state === 'cancelled' ? 'neutral' : 'warn';
  const head =
    l.state === 'done'
      ? t('firmware.done', { version: l.version, when: when(l.ended) })
      : l.state === 'failed'
        ? t('firmware.failed', { version: l.version })
        : l.state === 'cancelled'
          ? t('firmware.cancelled', { version: l.version })
          : t('firmware.unknown', { version: l.version });
  return (
    <div class={`notice tone-${tone}`} role="status">
      <Icon name={l.state === 'done' ? 'check' : l.state === 'cancelled' ? 'info' : 'warn'} />
      <div class="notice-body">
        <strong>{head}</strong>
        {l.state !== 'done' && l.from && <span>{t('firmware.keeps', { version: l.from })}</span>}
        {l.state === 'failed' && l.error && <span class="muted small">{t('firmware.device_said', { text: l.error })}</span>}
        {l.state === 'unknown' && <span class="muted small">{t('firmware.unknown_text')}</span>}
      </div>
    </div>
  );
}

/** The update the module found: its version, what it changes, what installing it means. */
function Offer({ device, update }: { device: Device; update: FirmwareUpdate }) {
  const allowed = mayUpdate(device);
  return (
    <div class="firmware-offer stack-sm">
      <strong>{t('firmware.available', { version: update.version })}</strong>
      {update.notes && <p class="small">{update.notes}</p>}
      {update.notes_url && /^https:\/\//.test(update.notes_url) && (
        <a class="small" href={update.notes_url} target="_blank" rel="noopener noreferrer">
          {t('firmware.notes_link')}
        </a>
      )}
      <ul class="firmware-means small">
        {meaning(update).map((s) => (
          <li key={s}>{s}</li>
        ))}
      </ul>
      {update.size !== undefined && <span class="muted small">{t('firmware.size', { size: bytes(update.size) })}</span>}
      {allowed ? (
        <div>
          <Button variant="primary" icon="arrowup" onClick={() => void startUpdate(device, update)}>
            {t('firmware.update_to', { version: update.version })}
          </Button>
        </div>
      ) : (
        isProtectedDevice(device) && may('configure', { device: device.id, place: device.place }) && <p class="muted small">{t('firmware.protected')}</p>
      )}
    </div>
  );
}

/** A device's firmware on its page: what it runs, an update, its progress and result. */
export function FirmwareCard({ device }: { device: Device }) {
  const fw = device.firmware;
  const [checking, setChecking] = useState<string | null>(null);
  const op = checking ? operations.value.get(checking) : undefined;
  // A check the person started ends: say what it found.
  useEffect(() => {
    if (!op?.ended) return;
    setChecking(null);
    if (op.state === 'failed') toast({ tone: 'warn', text: t('firmware.check_failed'), detail: op.error });
    else if (!deviceNow(device.id)?.firmware?.update) toast({ tone: 'ok', text: t('firmware.check_none') });
  }, [op?.ended]);
  if (!fw) return null;
  const installed = installedOf(device);
  const configure = may('configure', { device: device.id, place: device.place });
  const check = async () => {
    try {
      const o = await api.checkDeviceFirmware(device.id);
      upsertOperation(o);
      setChecking(o.id);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Card title={t('firmware.title')}>
      <dl class="kv">
        <dt>{t('firmware.installed')}</dt>
        <dd>{installed ?? t('firmware.version_unknown')}</dd>
        <dt>{t('firmware.checked')}</dt>
        <dd>{fw.checked_at ? relative(fw.checked_at) : t('firmware.checked_never')}</dd>
      </dl>
      {fw.updating ? (
        <Updating device={device} />
      ) : (
        <>
          {fw.last && fw.last.state !== 'done' && <LastUpdate device={device} />}
          {fw.update ? (
            <Offer device={device} update={fw.update} />
          ) : (
            <>
              {fw.last?.state === 'done' && <LastUpdate device={device} />}
              {fw.checked_at && !fw.last && (
                <p class="small">
                  <Icon name="check" size={14} /> {t('firmware.up_to_date')}
                </p>
              )}
            </>
          )}
        </>
      )}
      {configure && !fw.updating && (
        <div>
          <Button size="sm" variant={fw.update ? 'quiet' : 'secondary'} icon="search" busy={!!checking} onClick={check}>
            {checking ? t('firmware.checking') : t('firmware.check')}
          </Button>
        </div>
      )}
    </Card>
  );
}

function deviceNow(id: string): Device | undefined {
  return (devices.peek() ?? []).find((d) => d.id === id);
}

// ---------------------------------------------------------------- Settings › Updates

/** A device in the list of updates: its name, room, the versions, and its button or progress. */
function UpdateRow({ device }: { device: Device }) {
  const u = waitingUpdate(device);
  const run = device.firmware?.updating;
  const room = placePath(device.place)
    .map((p) => p.name)
    .join(' › ');
  const versions = run
    ? run.state === 'queued'
      ? t(device.firmware?.update?.sleepy ? 'updates.waiting_wake' : 'updates.waiting')
      : t('updates.updating', { percent: percent(run.progress ?? 0) })
    : u
      ? t('updates.from_to', { from: installedOf(device) ?? '?', to: u.version })
      : '';
  return (
    <div class="row">
      <span class="row-icon">
        <Icon name={run ? 'refresh' : 'arrowup'} size={18} />
      </span>
      <Link href={`/device/${device.id}`} class="row-text firmware-device">
        <span class="row-title">{deviceName(device)}</span>
        <span class="row-sub">{[room, versions].filter(Boolean).join(' · ')}</span>
      </Link>
      <span class="row-end">
        {u && mayUpdate(device) && (
          <Button size="sm" variant="secondary" onClick={() => void startUpdate(device, u)}>
            {t('updates.install')}
          </Button>
        )}
      </span>
    </div>
  );
}

/** A device whose firmware is too old for its module: its name and room, and its update or the maker's instructions. */
function TooOldRow({ device }: { device: Device }) {
  const u = waitingUpdate(device);
  const help = device.firmware_required?.help_url;
  const room = placePath(device.place)
    .map((p) => p.name)
    .join(' › ');
  return (
    <div class="row">
      <span class="row-icon">
        <Icon name="warn" size={18} />
      </span>
      <Link href={`/device/${device.id}`} class="row-text firmware-device">
        <span class="row-title">{deviceName(device)}</span>
        <span class="row-sub">{[room, t('firmware.too_old')].filter(Boolean).join(' · ')}</span>
      </Link>
      <span class="row-end">
        {u && mayUpdate(device) ? (
          <Button size="sm" variant="secondary" onClick={() => void startUpdate(device, u)}>
            {t('firmware.update_here')}
          </Button>
        ) : (
          help &&
          /^https:\/\//.test(help) && (
            <a class="small" href={help} target="_blank" rel="noopener noreferrer">
              {t('firmware.how_to_update')}
            </a>
          )
        )}
      </span>
    </div>
  );
}

/** Settings › Updates: looking for updates now, when it was looked and will be, the devices with one, and those too old for their module. */
export function UpdatesSection() {
  const [summary, setSummary] = useState<FirmwareSummary | null>(null);
  const [checking, setChecking] = useState<string | null>(null);
  const load = () =>
    api.firmware().then(
      (s) => {
        setSummary(s);
        if (s.check && !s.check.ended) setChecking(s.check.id);
      },
      () => setSummary(null),
    );
  useEffect(() => void load(), []);
  const op = checking ? operations.value.get(checking) : undefined;
  useEffect(() => {
    if (!op?.ended) return;
    setChecking(null);
    if (op.state === 'failed') toast({ tone: 'warn', text: t('firmware.check_failed'), detail: op.error });
    void load();
  }, [op?.ended]);
  const list = (devices.value ?? []).filter((d) => d.firmware);
  const shown = list
    .filter((d) => d.firmware?.update || d.firmware?.updating)
    .sort((a, b) => Number(!!b.firmware?.updating) - Number(!!a.firmware?.updating) || compare(deviceName(a), deviceName(b)));
  const current = list.length - shown.length;
  // The devices too old for their module (`FirmwareSummary.too_old`), as they are now.
  const old = (devices.value ?? []).filter((d) => d.firmware_required).sort((a, b) => compare(deviceName(a), deviceName(b)));
  // "Up to date" only once updates were looked for.
  const looked = list.some((d) => d.firmware?.checked_at);
  const check = async () => {
    try {
      const o = await api.checkFirmware();
      upsertOperation(o);
      setChecking(o.id);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Card
      class="updates-card"
      title={t('updates.devices')}
      actions={
        may('configure') && (
          <Button size="sm" variant="primary" icon="search" busy={!!checking} onClick={check}>
            {checking ? t('updates.checking') : t('updates.check')}
          </Button>
        )
      }
    >
      <p class="muted small">{t('updates.intro')}</p>
      {summary && (
        <p class="small">
          {[summary.checked ? t('updates.checked', { when: relative(summary.checked) }) : t('updates.never'), t('updates.next', { when: when(summary.next_check) })].join(' · ')}
        </p>
      )}
      {!list.length ? (
        <p class="muted">{t('updates.no_devices')}</p>
      ) : (
        <>
          {shown.length ? (
            <div class="list">
              {shown.map((d) => (
                <UpdateRow device={d} key={d.id} />
              ))}
            </div>
          ) : looked ? (
            <p>
              <Icon name="check" size={16} class="updates-ok" /> {t('updates.all_current')}
            </p>
          ) : (
            <p class="muted">{t('updates.can_update', { count: list.length })}</p>
          )}
          {shown.length > 0 && current > 0 && <p class="muted small">{t('updates.others_current', { count: current })}</p>}
        </>
      )}
      {old.length > 0 && (
        <section class="stack-sm">
          <h3 class="control-title">{t('firmware.too_old')}</h3>
          <div class="list">
            {old.map((d) => (
              <TooOldRow device={d} key={d.id} />
            ))}
          </div>
        </section>
      )}
    </Card>
  );
}
