// The rain radar as a page shows it (docs/maps.md, "In the browser"): the
// map around the home with the radar, play and pause, a time line to drag
// to any picture and the picture's time; on the page, where the pictures
// come from and, for someone who may configure the home, "Use in rules".
// Loaded with the first view that shows the radar, Leaflet with it.
import { useEffect, useRef, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { errorText } from '../state/errors';
import { Icon } from '../kit/icons';
import { Button, Card, IconButton, Spinner } from '../kit/kit';
import { sourceOf } from '../map/lazy';
import { RadarMap } from '../map/RadarMap';
import { devices } from '../state/live';
import { isAdmin, may, system } from '../state/system';
import { toast } from '../state/toasts';
import { time } from '../text/format';
import { t } from '../text/t';
import { addRadarDevice, frameUrl, homeAt, preload, radarFailed, read, useRadar, type Radar } from './api';
import './radar.css';

/** How long each picture shows while playing, and the newest before it starts again. */
const STEP = 500;
const HOLD = 1800;

const reducedMotion = () => window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;

export interface Player {
  index: number;
  playing: boolean;
  play: (on: boolean) => void;
  /** Shows a picture and stops playing. */
  show: (i: number) => void;
}

/** Plays pictures oldest to newest, waiting for each to load; a new picture is shown when the newest was. */
export function usePlayer(urls: string[], autoplay: boolean): Player {
  const n = urls.length;
  const [index, setIndex] = useState(n - 1);
  const [playing, setPlaying] = useState(autoplay && n > 1);
  const newest = useRef(n - 1);
  const key = urls.join('|');
  useEffect(() => {
    setIndex((i) => (i === newest.current || i >= n || i < 0 ? n - 1 : i));
    newest.current = n - 1;
  }, [key]);
  useEffect(() => {
    if (!playing || n < 2) return;
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const step = (i: number) => {
      const next = i >= n - 1 ? 0 : i + 1;
      const wait = i >= n - 1 ? HOLD : STEP;
      const from = Date.now();
      void preload(urls[next]!).then(() => {
        if (!alive) return;
        timer = setTimeout(
          () => {
            if (!alive) return;
            setIndex(next);
            step(next);
          },
          Math.max(0, wait - (Date.now() - from)),
        );
      });
    };
    step(Math.min(index, n - 1));
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [playing, key]);
  return {
    index: Math.min(Math.max(index, 0), Math.max(n - 1, 0)),
    playing,
    play: setPlaying,
    show: (i) => {
      setPlaying(false);
      setIndex(i);
    },
  };
}

/** Play or pause, the time line and the picture's time. */
export function PlayerBar({ radar, player }: { radar: Radar; player: Player }) {
  const frames = radar.frames ?? [];
  const at = frames[player.index]?.at;
  const first = frames[0]?.at;
  const last = frames[frames.length - 1]?.at;
  return (
    <div class="radar-player">
      <IconButton icon={player.playing ? 'pause' : 'play'} label={player.playing ? t('radar.pause') : t('radar.play')} onClick={() => player.play(!player.playing)} disabled={frames.length < 2} />
      <div class="radar-line">
        <input
          type="range"
          class="radar-range"
          min={0}
          max={Math.max(frames.length - 1, 0)}
          step={1}
          value={player.index}
          aria-label={t('radar.timeline')}
          aria-valuetext={at ? time(at) : undefined}
          onInput={(e) => player.show(Number(e.currentTarget.value))}
          disabled={frames.length < 2}
        />
        <div class="radar-ends small muted num" aria-hidden="true">
          <span>{first ? time(first) : ''}</span>
          <span>{last ? time(last) : ''}</span>
        </div>
      </div>
      <span class="radar-at num" aria-live="off">
        {at ? time(at) : ''}
      </span>
    </div>
  );
}

/** Why there is no radar, and what to do about it. */
function NoRadar({ radar }: { radar: Radar }) {
  const weather = devices.value?.find((d) => d.parts.some((p) => p.capabilities.some((c) => c.capability === 'weather')));
  return (
    <div class="radar-none stack-sm">
      <p class="radar-none-title">
        <Icon name="rain" size={20} /> {t(`radar.none_${radar.none ?? 'not_covered'}`)}
      </p>
      {radar.none === 'not_covered' && weather && (
        <p class="muted small">
          {t('radar.none_not_covered_hint')} <Link href={`/device/${weather.id}`}>{weather.name}</Link>
        </p>
      )}
      {isAdmin.value && radar.none !== 'not_covered' && !system.value?.demo && (
        <p class="small">
          <Link href="/settings/home">{t('radar.settings_link')}</Link>
        </p>
      )}
    </div>
  );
}

/** "Use in rules": the home's rain radar device. */
function ForRules({ radar }: { radar: Radar }) {
  const [busy, setBusy] = useState(false);
  const device = radar.device ? devices.value?.find((d) => d.id === radar.device) : undefined;
  if (radar.device)
    return (
      <p class="small radar-has">
        <Icon name="check" size={16} /> {t('radar.rules_has')} <Link href={`/device/${radar.device}`}>{device?.name ?? t('radar.device_name')}</Link>
      </p>
    );
  if (!may('configure')) return null;
  const add = async () => {
    setBusy(true);
    try {
      const d = await addRadarDevice(t('radar.device_name'));
      toast({ tone: 'ok', text: t('radar.rules_added', { name: d.name }) });
      await read();
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="radar-rules">
      <Button icon="sparkles" busy={busy} onClick={() => void add()}>
        {t('radar.rules_add')}
      </Button>
      <p class="muted small">{t('radar.rules_add_hint')}</p>
    </div>
  );
}

function Shown({ radar, mode }: { radar: Radar; mode: 'page' | 'embed' }) {
  const s = radar.source!;
  const frames = radar.frames ?? [];
  const urls = frames.map(frameUrl);
  const player = usePlayer(urls, mode === 'page' && !reducedMotion());
  return (
    <div class="radar stack-sm">
      {frames.length > 0 && radar.bounds ? (
        <>
          <RadarMap
            source={sourceOf(system.value?.maps?.source)}
            bounds={radar.bounds}
            frames={urls}
            index={player.index}
            credit={{ text: t('radar.credit', { name: s.name }), link: s.link }}
            home={homeAt()}
            whole={mode === 'page'}
            label={t('radar.label')}
          />
          <PlayerBar radar={radar} player={player} />
        </>
      ) : (
        <p class="muted">{radar.problem ? t('radar.problem', { name: s.name }) : t('radar.no_frames')}</p>
      )}
      {radar.problem && frames.length > 0 && <p class="muted small">{t('radar.problem', { name: s.name })}</p>}
      {mode === 'page' && (
        <>
          <p class="muted small">
            {t('radar.about', { name: s.name, minutes: Math.round(s.every_s / 60) })}{' '}
            <a href={s.link} target="_blank" rel="noopener">
              {t('radar.terms')}
            </a>
          </p>
          <ForRules radar={radar} />
          {isAdmin.value && (
            <p class="small">
              <Link href="/settings/home">{t('radar.settings_link')}</Link>
            </p>
          )}
        </>
      )}
    </div>
  );
}

/** The radar on its page, or under a weather forecast (`embed`, nothing shown without a radar). */
export function RadarView({ mode }: { mode: 'page' | 'embed' }) {
  const r = useRadar();
  if (!r) return radarFailed.value ? <p class="muted">{t('radar.failed')}</p> : <Spinner label={t('radar.loading')} />;
  if (!r.source) return mode === 'page' ? <NoRadar radar={r} /> : null;
  return <Shown radar={r} mode={mode} />;
}

/** The radar as a section of a device's page: a weather forecast's, or the rain radar device's. */
export function RadarSection() {
  const r = useRadar();
  if (r && !r.source) return null;
  return (
    <Card
      title={t('radar.title')}
      actions={
        <Link href="/radar" class="btn btn-ghost btn-sm">
          {t('radar.open')}
        </Link>
      }
    >
      <RadarView mode="embed" />
    </Card>
  );
}
