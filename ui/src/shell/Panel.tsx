// A wall panel: one page of the home screen, full screen, for a tablet on a
// wall. No menus, larger cards and touch targets, the screen kept awake. A
// panel the hub knows (state/panel.ts) shows its own layer of the home
// screen and starts where an administrator chose (the home screen, a page,
// the Plan page, the Calendar tab as a family board, calendar/Board.tsx, or
// the Energy page with its Overview), and follows a change of either at
// once (the topic `screens`). Once nobody has touched it for two minutes
// it shows the time and the date, large, or small over the home's photos
// when it has some (photos.tsx); between sunset and sunrise (the home's sun
// times) the screen is dimmed, the clock faint on it, without photos; a tap
// brings the screen back and does nothing else. A card whose tap or hold
// opens a device, a room or a page opens it over the panel's screen, closed
// by Back or by tapping outside it. The Energy page's Overview and Now
// (`/energy`, `/energy/now`, where the energy card's tap goes) open over it
// the same way, or show as its own page on a panel that starts on it, its
// content moved a few pixels every 10 minutes against burn-in (drift.ts); so
// does the Plan page (`/plan`, where a floor plan's card leads); any other address goes back to what it shows. The way out is a long press
// on the lock in the corner, then the panel's PIN when it has one, or
// someone signing in, which always works; in a demo a button that says so. A
// chunk of its own, loaded only in this mode.
import { useEffect, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, ApiError } from '../api/client';
import { panels } from '../api/panels';
import type { Panel as HubPanel } from '../api/types';
import { anotherPerson } from '../app';
import { Home, OwnPage, RoomPage } from '../home/Home';
import { loadScreen, pageOf } from '../home/screen';
import { deviceById } from '../home/model';
import { ConfirmHost, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, cx } from '../kit/kit';
import { lazyPage } from '../kit/lazy';
import { errorText } from '../state/errors';
import { onTopic, places, useTopics } from '../state/live';
import { covered, panel, setPanel } from '../state/panel';
import { panelHub } from '../state/panel-hub';
import { takeRegion } from '../state/region';
import { demo, system } from '../state/system';
import { DeveloperMark } from './DeveloperMark';
import { DRIFT_EVERY, useDrift } from './drift';
import { Photos, usePhotos } from './photos';
import { clockDate, time } from '../text/format';
import { t } from '../text/t';
import { SignIn } from './SignIn';
import { Toasts } from './Toasts';
import './panel.css';

const DevicePage = lazyPage(() => import('../pages/Device').then((m) => m.DevicePage));
const PlanPage = lazyPage(() => import('../plan/PlanPage').then((m) => m.PlanPage));
const Board = lazyPage(() => import('../calendar/Board').then((m) => m.Board));
const KidsPanel = lazyPage(() => import('../calendar/kids').then((m) => m.KidsPanel));
const EnergyPage = lazyPage(() => import('../pages/Energy').then((m) => m.EnergyPage));

/** How long the lock is held to leave. */
const HOLD_MS = 2000;
/** How long a tap brightens the dimmed screen. */
const BRIGHT_MS = 60_000;
/** How long nobody touches it before the clock shows. */
const IDLE_MS = 120_000;
const MINUTE = 60_000;

/** The lock in the corner: held for two seconds, it asks for the PIN or someone to sign in. */
function ExitMark({ onHeld }: { onHeld: () => void }) {
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const [holding, setHolding] = useState(false);
  const stop = () => {
    clearTimeout(timer.current);
    setHolding(false);
  };
  return (
    <button
      type="button"
      class={cx('panel-exit', holding && 'is-holding')}
      aria-label={t('panel.leave_hold')}
      title={t('panel.leave_hold')}
      onPointerDown={() => {
        setHolding(true);
        timer.current = setTimeout(() => {
          setHolding(false);
          onHeld();
        }, HOLD_MS);
      }}
      onPointerUp={stop}
      onPointerLeave={stop}
      onPointerCancel={stop}
      onContextMenu={(e) => e.preventDefault()}
    >
      <Icon name="lock" size={18} />
    </button>
  );
}

/** The panel's PIN, typed on large keys; it leaves panel mode on this browser only. */
function PinPad({ id, onLeft, onSignIn }: { id: string; onLeft: () => void; onSignIn: () => void }) {
  const [pin, setPin] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const press = (d: string) => {
    setError(null);
    setPin((p) => (p.length < 8 ? p + d : p));
  };
  const submit = async () => {
    if (pin.length < 4 || busy) return;
    setBusy(true);
    try {
      await panels.leave(id, pin);
      onLeft();
    } catch (e) {
      setPin('');
      setError(e instanceof ApiError && e.status === 429 ? t('panel.pin_wait') : e instanceof ApiError && e.status === 422 ? t('panel.pin_wrong') : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="pin-pad stack">
      <output class={cx('pin-dots', pin.length > 0 && 'is-typed')} aria-live="polite" aria-label={t('panel.pin_typed', { count: pin.length })}>
        {pin.length ? '•'.repeat(pin.length) : t('panel.pin_ask')}
      </output>
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
      <div class="pin-keys">
        {['1', '2', '3', '4', '5', '6', '7', '8', '9'].map((d) => (
          <button type="button" class="pin-key" key={d} onClick={() => press(d)}>
            {d}
          </button>
        ))}
        <button type="button" class="pin-key" aria-label={t('panel.pin_erase')} onClick={() => setPin((p) => p.slice(0, -1))}>
          <Icon name="back" size={20} />
        </button>
        <button type="button" class="pin-key" onClick={() => press('0')}>
          0
        </button>
        <button type="button" class="pin-key is-ok" aria-label={t('panel.pin_ok')} disabled={pin.length < 4 || busy} onClick={() => void submit()}>
          <Icon name="check" size={20} />
        </button>
      </div>
      <Button variant="quiet" onClick={onSignIn}>
        {t('panel.sign_in_instead')}
      </Button>
    </div>
  );
}

/** Where the small clock stands over a photo, a place for each 10 minutes, against burn-in: the corners but the lock's. */
const CORNERS = ['at-end', 'at-top', 'at-top-end'] as const;

/** The time and the date, large, moved on at each whole minute; small in a corner while one of `photos` shows behind them. */
function IdleClock({ night, photos, onWake }: { night: boolean; photos: string[]; onWake: () => void }) {
  const [now, setNow] = useState(Date.now());
  const [shown, setShown] = useState(false);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    const next = () => {
      timer = setTimeout(
        () => {
          setNow(Date.now());
          next();
        },
        MINUTE - (Date.now() % MINUTE) + 50,
      );
    };
    next();
    return () => clearTimeout(timer);
  }, []);
  return (
    <button type="button" class={cx('panel-clock', night && 'is-night', shown && 'has-photo', shown && CORNERS[Math.floor(now / DRIFT_EVERY) % CORNERS.length])} aria-label={t('panel.wake')} onClick={onWake}>
      {!night && photos.length > 0 && <Photos ids={photos} onShown={setShown} />}
      <span class="panel-clock-face">
        <time class="panel-clock-time num" dateTime={new Date(now).toISOString()}>
          {time(now)}
        </time>
        <span class="panel-clock-date">{clockDate(now, 'long')}</span>
      </span>
    </button>
  );
}

/**
 * The Energy page on the panel, its content drifting a few pixels every 10 minutes while it is shown (`.panel-drift`, which
 * panel.css reaches through); `wall`, the panel's own page (one that starts on it), not one shown over another screen.
 */
function PanelEnergy({ wall = false }: { wall?: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  useDrift(box);
  return (
    <div class="panel-drift" ref={box}>
      <EnergyPage wall={wall} />
    </div>
  );
}

/** What a card's tap or hold opened, over the panel's screen: a device, a room or a page. */
function Over({ path, start, onClose }: { path: string; start?: string; onClose: () => void }) {
  const [, kind, id] = path.split('/');
  if (!id || (kind === 'page' && id === start)) return null;
  const title =
    kind === 'device' ? (deviceById.value.get(id)?.name ?? '') : kind === 'room' ? ((places.value ?? []).find((p) => p.id === id)?.name ?? '') : (pageOf(id)?.name ?? '');
  return (
    <Dialog open size="lg" title={title} onClose={onClose}>
      <div class="panel-over">
        {kind === 'device' && <DevicePage params={{ id }} />}
        {kind === 'room' && <RoomPage params={{ id }} />}
        {kind === 'page' && <OwnPage params={{ id }} />}
      </div>
    </Dialog>
  );
}

export function Panel() {
  const choice = panel.value;
  useTopics('system', 'operations', 'screens');
  const [loc, go] = useLocation();
  // Kept where the gallery and the Chat card read it too: a Chat card wants a PIN here.
  const hub: HubPanel | null = panelHub.value;
  const setHub = (h: HubPanel | null) => (panelHub.value = h);
  const [leaving, setLeaving] = useState<'pin' | 'sign_in' | null>(null);
  const [bright, setBright] = useState(false);
  const [idle, setIdle] = useState(false);
  // The panel the hub knows: what it starts on, its clock, its PIN; again whenever it or its screen changes.
  useEffect(() => {
    const id = choice?.id;
    if (!id) return void setHub(null);
    const read = () =>
      panels.one(id).then(setHub, (e: unknown) => {
        // Removed on the hub: a wall panel of this browser alone.
        if (e instanceof ApiError && e.status === 404) setHub(null);
      });
    // Its own layers, not those of whoever is signed in here.
    void read();
    void loadScreen();
    return onTopic('screens', (m) => {
      const owner = (m.data as { owner?: string } | null)?.owner;
      if (owner === `panel:${id}`) void read().then(() => loadScreen());
      else if (owner === 'home') void loadScreen();
    });
  }, [choice?.id]);
  // Full screen with the first touch (a browser allows it only then), and the screen kept on.
  useEffect(() => {
    const root = document.documentElement;
    root.classList.add('is-panel');
    let lock: WakeLockSentinel | null = null;
    const wake = () => {
      if (document.visibilityState === 'visible')
        navigator.wakeLock?.request('screen').then(
          (l) => (lock = l),
          () => undefined,
        );
    };
    const full = () => {
      if (!document.fullscreenElement && !demo.peek()) root.requestFullscreen?.().catch(() => undefined);
    };
    wake();
    document.addEventListener('visibilitychange', wake);
    document.addEventListener('pointerdown', full);
    return () => {
      root.classList.remove('is-panel');
      document.removeEventListener('visibilitychange', wake);
      document.removeEventListener('pointerdown', full);
      void lock?.release();
      if (document.fullscreenElement) void document.exitFullscreen().catch(() => undefined);
    };
  }, []);
  // A tap on the dimmed screen brightens it for a minute.
  useEffect(() => {
    if (!bright) return;
    const tm = setTimeout(() => setBright(false), BRIGHT_MS);
    return () => clearTimeout(tm);
  }, [bright]);
  // Nobody has touched it for two minutes: the clock, unless the panel has it off.
  const clock = hub ? hub.clock : true;
  useEffect(() => {
    if (!clock || leaving) {
      setIdle(false);
      return;
    }
    let tm = setTimeout(() => setIdle(true), IDLE_MS);
    const touched = () => {
      clearTimeout(tm);
      tm = setTimeout(() => setIdle(true), IDLE_MS);
    };
    document.addEventListener('pointerdown', touched, true);
    document.addEventListener('keydown', touched, true);
    return () => {
      clearTimeout(tm);
      document.removeEventListener('pointerdown', touched, true);
      document.removeEventListener('keydown', touched, true);
    };
  }, [clock, leaving]);
  // The home's photos behind the clock, unless the panel has them off.
  const photos = usePhotos(idle && hub?.photos !== false);
  // Under the clock nothing is looked at: a camera's card asks for no pictures (camera/still.ts).
  useEffect(() => {
    covered.value = idle;
    return () => void (covered.value = false);
  }, [idle]);
  // Anywhere but what it shows, what a card opens over it and the Energy page's Overview and Now: back to what it shows.
  const over = /^\/(device|room|page)\/[a-z0-9_]+$/.test(loc);
  const energy = /^\/energy(\/now)?$/.test(loc);
  // Where a floor plan's card leads (home/cards/plan.tsx).
  const plan = loc === '/plan';
  useEffect(() => {
    if (loc !== '/' && !over && !energy && !plan) go('/', { replace: true });
  }, [loc, over, energy, plan]);
  if (!choice) return null;
  const start = hub ? hub.start : choice.page ? 'page' : 'home';
  const close = () => (history.length > 1 ? history.back() : go('/', { replace: true }));
  const page = hub ? hub.page : choice.page;
  const night = system.value?.sun?.up === false;
  // A visitor of a demo sees the panel as it is by day, and leaves it with one tap.
  const dark = night && !bright && !demo.value;
  const left = () => {
    setPanel(null);
    setHub(null);
    go('/');
    // Their language and region again, in the place of the panel's.
    if (!demo.value) void api.ownSession().then(takeRegion, () => undefined);
    // The person's own screen again, where it was the panel's.
    if (choice.id) void loadScreen();
  };
  return (
    <div class="panel-shell">
      <main id="main" class="main panel-main" tabIndex={-1}>
        <DeveloperMark link={false} />
        {start === 'plan' ? <PlanPage /> : start === 'calendar' ? hub?.calendar?.view === 'kids' ? <KidsPanel /> : <Board options={hub?.calendar} /> : start === 'energy' ? <PanelEnergy wall /> : start === 'page' && page ? <OwnPage params={{ id: page }} /> : <Home />}
      </main>
      {over && <Over path={loc} start={start === 'page' ? page : undefined} onClose={close} />}
      {energy && start !== 'energy' && (
        <Dialog open size="lg" title={t('energy.title')} onClose={close}>
          <div class="panel-over">
            <PanelEnergy />
          </div>
        </Dialog>
      )}
      {plan && start !== 'plan' && (
        <Dialog open size="lg" title={t('plan.title')} onClose={close}>
          <div class="panel-over">
            <PlanPage />
          </div>
        </Dialog>
      )}
      {demo.value ? (
        <div class="panel-back">
          <Button variant="primary" icon="back" onClick={left}>
            {t('panel.back_to_demo')}
          </Button>
        </div>
      ) : (
        <ExitMark onHeld={() => setLeaving(hub?.pin ? 'pin' : 'sign_in')} />
      )}
      {idle ? (
        <IdleClock
          night={night}
          photos={hub?.photos === false ? [] : photos}
          onWake={() => {
            setIdle(false);
            if (night) setBright(true);
          }}
        />
      ) : (
        dark && <button type="button" class="panel-dim" aria-label={t('panel.wake')} onClick={() => setBright(true)} />
      )}
      {leaving && (
        <Dialog
          open
          onClose={() => setLeaving(null)}
          title={t('panel.leave_title')}
          description={leaving === 'pin' ? t('panel.pin_text') : t('panel.leave_text')}
          size="sm"
        >
          {leaving === 'pin' && hub ? <PinPad id={hub.id} onLeft={left} onSignIn={() => setLeaving('sign_in')} /> : <SignIn bare onDone={() => (left(), anotherPerson())} />}
        </Dialog>
      )}
      <Toasts />
      <ConfirmHost />
    </div>
  );
}
