// The rain radar card, a chunk of its own loaded with the first one shown
// (docs/maps.md, "In the browser"): the newest picture over the map around
// the home, still (the map does not move under a finger), its time and the
// source's credit; play plays the last two hours in the card, and a tap
// anywhere else opens the radar's page. Without a radar it says why, small.
import { useLocation } from 'wouter-preact';
import { Icon } from '../../kit/icons';
import { sourceOf } from '../../map/lazy';
import { RadarMap } from '../../map/RadarMap';
import { frameUrl, homeAt, useRadar } from '../../radar/api';
import { usePlayer } from '../../radar/RadarPanel';
import { system } from '../../state/system';
import { time } from '../../text/format';
import { t } from '../../text/t';
import { Frame, type CardProps } from './frame';
import '../../radar/radar.css';

export function RadarCard({ card }: CardProps<'radar'>) {
  const [, go] = useLocation();
  const r = useRadar();
  const name = card.name || t('radar.title');
  const frames = r?.frames ?? [];
  const urls = frames.map(frameUrl);
  const player = usePlayer(urls, false);
  if (!r?.source || !r.bounds || frames.length === 0) {
    const said = !r ? t('radar.loading') : r.source ? t(r.problem ? 'radar.unreachable_short' : 'radar.no_frames_short') : t(`radar.none_short_${r.none ?? 'not_covered'}`);
    return <Frame icon="rain" name={name} state={said} tone={!r?.source && 'is-off'} href="/radar" />;
  }
  const at = frames[player.index]?.at;
  const open = (e: MouseEvent) => {
    // The credit's links open the source's terms.
    if ((e.target as HTMLElement).closest('a, button')) return;
    go('/radar');
  };
  return (
    <div class="tile card radar-card" onClick={open}>
      <RadarMap
        still
        source={sourceOf(system.value?.maps?.source)}
        bounds={r.bounds}
        frames={urls}
        index={player.index}
        credit={{ text: t('radar.credit', { name: r.source.name }), link: r.source.link }}
        home={homeAt()}
        label={t('radar.label')}
      />
      <div class="radar-card-head">
        <button type="button" class="radar-card-name" onClick={() => go('/radar')}>
          <Icon name="rain" size={18} />
          <span>{name}</span>
        </button>
        {at && <span class="radar-card-at num">{time(at)}</span>}
      </div>
      {frames.length > 1 && (
        <button type="button" class="radar-card-play" aria-label={player.playing ? t('radar.pause') : t('radar.play')} title={player.playing ? t('radar.pause') : t('radar.play')} onClick={() => player.play(!player.playing)}>
          <Icon name={player.playing ? 'pause' : 'play'} size={20} />
        </button>
      )}
    </div>
  );
}
