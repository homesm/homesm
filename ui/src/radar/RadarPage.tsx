// The page Rain radar (/radar): the radar around the home, playing, with
// where its pictures come from and "Use in rules" (radar/RadarPanel.tsx).
import { PageHead } from '../kit/kit';
import { t } from '../text/t';
import { RadarView } from './RadarPanel';

export function RadarPage() {
  return (
    <div class="page radar-page">
      <PageHead title={t('radar.title')} sub={t('radar.intro')} back="/" />
      <RadarView mode="page" />
    </div>
  );
}
