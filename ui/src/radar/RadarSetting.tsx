// Settings › Home › Map › Rain radar (docs/maps.md, "Which source a home
// has"): Automatic, saying which source it takes here, or Off; with more
// options, one of the sources for every home. A source chosen with more
// options stays listed while the switch is off, so a simple save keeps it.
import { useEffect, useState } from 'preact/hooks';
import { SelectField } from '../kit/kit';
import { moreOptions } from '../state/menu';
import { t } from '../text/t';
import { getRadar } from './api';

export type RadarChoice = 'auto' | 'off' | 'noaa' | 'geomet' | 'dwd' | 'arso';
const SOURCES = ['noaa', 'geomet', 'dwd', 'arso'] as const;

export function RadarSetting({ value, onValue }: { value: RadarChoice; onValue: (v: RadarChoice) => void }) {
  // What Automatic takes here: known when it is the setting now.
  const [auto, setAuto] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    let alive = true;
    getRadar().then(
      (r) => {
        if (alive && r.setting === 'auto') setAuto(r.source ? r.source.name : r.none === 'not_covered' ? null : undefined);
      },
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, []);
  const autoLabel = auto ? t('settings.radar_auto_is', { name: auto }) : auto === null ? t('settings.radar_auto_none') : t('settings.radar_auto');
  const listed = SOURCES.filter((s) => moreOptions.value || s === value);
  return (
    <SelectField
      label={t('settings.radar')}
      value={value}
      onValue={(v) => onValue(v as RadarChoice)}
      options={[{ value: 'auto', label: autoLabel }, ...listed.map((s) => ({ value: s, label: t(`radar.src.${s}`) })), { value: 'off', label: t('settings.radar_off') }]}
      hint={moreOptions.value ? t('settings.radar_hint_more') : t('settings.radar_hint')}
    />
  );
}
