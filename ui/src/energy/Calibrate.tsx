// Calibration by switching on a device's energy card (docs/contracts/api.md,
// "Calibration by switching"), a chunk of its own with its texts, loaded when
// the card first shows it through quietPart (energy/quiet.tsx): offered for a
// part that can take an estimate, to someone who may configure the device, in
// a home whose meter of its power the core names (`GET /energy/calibrate`),
// the part named on its button when the device has several. "Measure it by
// switching" first says what will happen, with Start and Cancel; nothing is
// sent before Start. Then the step it is at with Stop, the job read again
// every 2 s while it runs (about 2 minutes); then the result with "Use 46 W",
// which sets the estimate as the card does, or why there is none, in words of
// its own. A job that ended in the last 15 minutes is shown when the card
// opens again. A job the core no longer knows (a restart) ends on screen as
// interrupted, with the offer again; reads that fail go on until the job's
// end and a margin, then say so with Try again; a Stop that fails is said,
// with Stop again. "As it was" is said only of a job that says it stopped.
import { useEffect, useState } from 'preact/hooks';
import { ApiError, request } from '../api/client';
import type { Device, EnergyCalibration, EnergyCalibrations, Part } from '../api/types';
import { Button } from '../kit/kit';
import { setEstimate, watts } from '../pages/energyParts';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { num, percent } from '../text/format';
import { deviceName, partName } from '../text/names';
import { t } from '../text/t';

const PATH = '/energy/calibrate';
/** How often a running job is read again; a test reads faster. */
export const every = { ms: 2000 };
/** How long after a running job's `ends` reads that fail go on before the card says so, with Try again. */
export const MARGIN_MS = 30_000;

/** A job's reason as a name: a core newer than these types may give one they do not list (`not_back`). */
const reasonOf = (j: EnergyCalibration): string | undefined => j.reason;

/** The switch back was not heard (`not_back`): the part may be left away from its state, said in the warning tone. */
export const notBack = (j: EnergyCalibration) => reasonOf(j) === 'not_back';

/** The words for a job that ended without a result, or with one. */
export function endText(j: EnergyCalibration, name: string): string {
  const [a = 0, b = 0, c = 0] = j.measured_w;
  const steps = { a: num(a, 0), b: num(b, 0), c: num(c, 0) };
  switch (reasonOf(j)) {
    case 'meter_slow':
      return t('energy.calibrate_meter_slow');
    case 'unclear':
      return t('energy.calibrate_unclear', { a: watts(a), b: watts(b), c: watts(c) });
    case 'too_small':
      return t('energy.calibrate_too_small', { watts: watts(j.watts ?? 0) });
    case 'noisy':
      return t('energy.calibrate_noisy', { noise: watts(j.noise_w ?? 0), watts: watts(j.watts ?? 0) });
    case 'changed':
      return t('energy.calibrate_changed', { name });
    case 'stopped':
      return t('energy.calibrate_stopped', { name });
    case 'no_answer':
      return t('energy.calibrate_no_answer', { name });
    case 'command_failed':
      return t('energy.calibrate_failed', { name });
    case 'not_back':
      // Away from its state is off for a part found on, on for one found off.
      return t(j.was_on ? 'energy.calibrate_not_back' : 'energy.calibrate_not_back_on', { name });
    default:
      return t('energy.calibrate_done', { watts: watts(j.watts ?? 0), ...steps });
  }
}

/** A start the core refused, in words of its own; anything that is not a refusal as errors are said. */
function startRefused(e: unknown, name: string): string {
  if (e instanceof ApiError && e.code === 'invalid' && e.field === '/device') return t('energy.calibrate_no_meter');
  if (e instanceof ApiError && e.code === 'invalid' && e.field === '/part') return t('energy.calibrate_cannot', { name });
  if (e instanceof ApiError && e.code === 'device_unavailable') return t('energy.calibrate_unreachable', { name });
  return errorText(e);
}

/** The core no longer knows the job: a restart took it, and nothing more is switched. */
const isGone = (e: unknown) => e instanceof ApiError && e.code === 'not_found';

export function Calibrate({ device, part, onSaved }: { device: Device; part: Part; onSaved: () => void }) {
  const [home, setHome] = useState<EnergyCalibrations | null>(null);
  const [job, setJob] = useState<EnergyCalibration | null>(null);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  /** The job Stop was pressed for, until it ends. */
  const [stopping, setStopping] = useState<string | null>(null);
  /** The last Stop was not taken. */
  const [stopFailed, setStopFailed] = useState(false);
  /** The running job's reads failed past its end: said, with Try again. */
  const [lost, setLost] = useState(false);
  /** The core no longer knows the job that ran: it ended on screen as interrupted. */
  const [gone, setGone] = useState(false);
  const mine = (j: EnergyCalibration) => j.device === device.id && j.part === part.id;
  useEffect(() => {
    let live = true;
    request<EnergyCalibrations>('GET', PATH).then(
      (c) => {
        if (!live) return;
        setHome(c);
        setJob(c.jobs.find(mine) ?? null);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [device.id, part.id]);
  const endGone = () => {
    setJob(null);
    setGone(true);
    setLost(false);
    setStopping(null);
  };
  /** A read that failed: the job gone, or past its end and the margin, else read again. */
  const failed = (e: unknown, j: EnergyCalibration) => {
    if (isGone(e)) endGone();
    else if (Date.now() > Date.parse(j.ends) + MARGIN_MS) setLost(true);
    else setJob((x) => (x ? { ...x } : x));
  };
  // A running job is read again until it ends, or until its reads fail past its end.
  const running = job?.state === 'running' && !lost ? job.id : null;
  useEffect(() => {
    if (!running || !job) return;
    let live = true;
    const was = job;
    const timer = setTimeout(() => {
      request<EnergyCalibration>('GET', `${PATH}/${running}`).then(
        (j) => live && setJob(j),
        (e) => live && failed(e, was),
      );
    }, every.ms);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [running, job]);
  if (!home || !home.meters.length) return null;
  const several = device.parts.length > 1;
  const named = several ? partName(device, part) : deviceName(device);
  const start = async () => {
    setBusy(true);
    setSaid(null);
    setGone(false);
    setLost(false);
    setStopFailed(false);
    try {
      setJob(await request<EnergyCalibration>('POST', PATH, { device: device.id, part: part.id }));
      setAsking(false);
    } catch (e) {
      setAsking(false);
      if (e instanceof ApiError && e.code === 'conflict') {
        // One runs in the home: this part's (shown as it runs), another part of this device's, or another device's.
        const now = await request<EnergyCalibrations>('GET', PATH).catch(() => null);
        const on = now?.jobs.find((j) => j.state === 'running');
        if (on && mine(on)) setJob(on);
        else setSaid(t(on?.device === device.id ? 'energy.calibrate_busy_part' : 'energy.calibrate_busy'));
      } else setSaid(startRefused(e, named));
    } finally {
      setBusy(false);
    }
  };
  const stop = async (j: EnergyCalibration) => {
    setBusy(true);
    setStopping(j.id);
    setStopFailed(false);
    try {
      setJob(await request<EnergyCalibration>('DELETE', `${PATH}/${j.id}`));
    } catch (e) {
      if (isGone(e)) endGone();
      else {
        setStopping(null);
        setStopFailed(true);
      }
    } finally {
      setBusy(false);
    }
  };
  const readAgain = async (j: EnergyCalibration) => {
    setBusy(true);
    try {
      setJob(await request<EnergyCalibration>('GET', `${PATH}/${j.id}`));
      setLost(false);
    } catch (e) {
      if (isGone(e)) endGone();
    } finally {
      setBusy(false);
    }
  };
  const use = async (w: number) => {
    setBusy(true);
    try {
      await setEstimate(device, part.id, w, part.estimate?.off_watts);
      toast({ tone: 'ok', text: t('common.saved') });
      setJob(null);
      onSaved();
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  if (job?.state === 'running' && lost)
    return (
      <div class="stack-sm">
        <p class="small" role="status">
          {t('energy.calibrate_read_failed')}
        </p>
        <div class="cluster">
          <Button busy={busy} onClick={() => void readAgain(job)}>
            {t('common.try_again')}
          </Button>
        </div>
      </div>
    );
  if (job?.state === 'running')
    return (
      <div class="stack-sm">
        <p class="small" role="status">
          {stopping === job.id ? t('energy.calibrate_stopping', { name: named }) : t('energy.calibrate_step', { step: job.step })}
        </p>
        {stopFailed && (
          <p class="small" role="alert">
            {t('energy.calibrate_stop_failed')}
          </p>
        )}
        {stopping !== job.id && (
          <div class="cluster">
            <Button busy={busy} onClick={() => void stop(job)}>
              {t('energy.calibrate_stop')}
            </Button>
          </div>
        )}
      </div>
    );
  if (asking)
    return (
      <div class="stack-sm" role="alert">
        <p class="small">{t('energy.calibrate_warn', { name: named })}</p>
        <div class="cluster">
          <Button variant="primary" busy={busy} onClick={() => void start()}>
            {t('energy.calibrate_start')}
          </Button>
          <Button variant="quiet" disabled={busy} onClick={() => setAsking(false)}>
            {t('common.cancel')}
          </Button>
        </div>
      </div>
    );
  const again = !!job || gone;
  const offer = (
    <div class="cluster">
      <Button
        onClick={() => {
          setSaid(null);
          setGone(false);
          setAsking(true);
        }}
      >
        {several
          ? t(again ? 'energy.calibrate_again_part' : 'energy.calibrate_offer_part', { part: named })
          : t(again ? 'energy.calibrate_again' : 'energy.calibrate_offer')}
      </Button>
    </div>
  );
  const warn = !!job && notBack(job);
  return (
    <div class="stack-sm">
      {gone && (
        <p class="small" role="status">
          {t('energy.calibrate_gone')}
        </p>
      )}
      {job && (
        <p class={warn ? 'attention' : 'small'} role={warn ? 'alert' : 'status'}>
          {endText(job, named)}
        </p>
      )}
      {job?.state === 'done' && job.estimate_w !== undefined && (
        <>
          {job.estimate_w !== job.watts && (
            <p class="small muted">
              {job.level !== undefined && job.level < 100
                ? t('energy.calibrate_at_level', { level: percent(job.level), watts: watts(job.estimate_w) })
                : t('energy.calibrate_at_colour', { watts: watts(job.estimate_w) })}
            </p>
          )}
          <div class="cluster">
            <Button variant="primary" busy={busy} onClick={() => void use(job.estimate_w!)}>
              {t('energy.calibrate_use', { watts: watts(job.estimate_w) })}
            </Button>
          </div>
        </>
      )}
      {said && (
        <p class="small" role="status">
          {said}
        </p>
      )}
      {offer}
    </div>
  );
}
