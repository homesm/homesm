// The rain radar on another map (People › Map): shown only while its "Rain"
// button is on, so nothing of the radar is read before (docs/maps.md, "In the
// browser"). It reads the radar as its page does and hands the map what to
// draw (radarLayer.ts takes it); under the map, play, pause and the time
// line.
import { useEffect } from 'preact/hooks';
import { Spinner } from '../kit/kit';
import type { Area } from '../map/radarLayer';
import { t } from '../text/t';
import { frameUrl, radarFailed, useRadar } from './api';
import { PlayerBar, usePlayer } from './RadarPanel';

/** What a map draws of the radar: its pictures, the one shown, their area and the credit. */
export interface RadarOnMap {
  frames: string[];
  index: number;
  bounds: Area;
  credit: { text: string; link: string };
}

export function RainOnMap({ onLayer }: { onLayer: (l: RadarOnMap | null) => void }) {
  const r = useRadar();
  const urls = (r?.frames ?? []).map(frameUrl);
  const key = urls.join('|');
  const player = usePlayer(urls, false);
  useEffect(() => {
    if (r?.source && r.bounds && urls.length) onLayer({ frames: urls, index: player.index, bounds: r.bounds, credit: { text: t('radar.credit', { name: r.source.name }), link: r.source.link } });
    else onLayer(null);
  }, [key, player.index, r?.source?.id]);
  useEffect(() => () => onLayer(null), []);
  if (!r) return radarFailed.value ? <p class="small muted">{t('radar.failed')}</p> : <Spinner label={t('radar.loading')} />;
  if (!r.source) return <p class="small muted">{t(`radar.none_${r.none ?? 'not_covered'}`)}</p>;
  if (!urls.length) return <p class="small muted">{r.problem ? t('radar.problem', { name: r.source.name }) : t('radar.no_frames')}</p>;
  return <PlayerBar radar={r} player={player} />;
}
