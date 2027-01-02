// A value's history in a small sheet, opened by tapping the value on a card:
// what it is now, and the last 24 hours or 7 days in the history graph
// (pages/Chart.tsx). A chunk of its own, loaded when first opened.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { CardValue, Device, Part, Series } from '../api/types';
import { qualityText, valueDef, valueText } from '../controls/values';
import { Dialog } from '../kit/dialog';
import { LinkButton, Segmented } from '../kit/kit';
import { Chart } from '../pages/Chart';
import { reading } from '../state/live';
import { DASH } from '../text/format';
import { boolText, partName } from '../text/names';
import { t } from '../text/t';
import { trusted } from './model';
import { fullLabel, isTotal, todayOf } from './shows';

const SPAN = { day: 86400e3, week: 7 * 86400e3 } as const;
type Span = keyof typeof SPAN;

export function ValueSheet({ device, part, value: v, onClose }: { device: Device; part: Part; value: CardValue; onClose: () => void }) {
  const [span, setSpan] = useState<Span>('day');
  const [series, setSeries] = useState<Series | null>(null);
  const [failed, setFailed] = useState(false);
  const [now, setNow] = useState(Date.now());
  const def = valueDef(v.capability, v.value);
  // A total is drawn as what it counted each hour; a measurement as its readings for a day, its hourly summaries for a week.
  const total = isTotal(v.capability, v.value);
  useEffect(() => {
    const to = Date.now();
    setNow(to);
    setFailed(false);
    setSeries(null);
    let gone = false;
    const resolution = def?.type === 'boolean' ? 'raw' : total || span === 'week' ? '1h' : 'raw';
    api.samples({ device: device.id, part: part.id, capability: v.capability, value: v.value, from: new Date(to - SPAN[span]).toISOString(), resolution }).then(
      (s) => !gone && setSeries(s),
      () => !gone && setFailed(true),
    );
    return () => {
      gone = true;
    };
  }, [device.id, part.id, v.capability, v.value, span]);
  const r = reading(device.id, part.id, v.capability, v.value).value;
  const today = v.total === 'today' && total ? todayOf(device.id, part.id, v.capability, v.value, r) : undefined;
  const ok = v.total === 'today' && total ? today !== undefined : trusted(r);
  const text = ok ? valueText(v.capability, v.value, today ?? r!.data) : (qualityText(r, device) ?? DASH);
  const label = fullLabel(v);
  return (
    <Dialog
      open
      onClose={onClose}
      title={label}
      description={partName(device, part)}
      footer={
        <LinkButton href={`/device/${device.id}`} icon="right">
          {t('tile.all_details')}
        </LinkButton>
      }
    >
      <p class="value-now num">{text}</p>
      <Segmented
        label={t('device.history_range')}
        value={span}
        onChange={setSpan}
        options={[
          { value: 'day', label: t('tile.graph_day') },
          { value: 'week', label: t('tile.graph_week') },
        ]}
      />
      {failed ? (
        <p class="muted">{t('device.history_failed')}</p>
      ) : series ? (
        <Chart
          series={series}
          from={now - SPAN[span]}
          to={now}
          label={t('device.history_label', { value: label, name: partName(device, part) })}
          words={def?.type === 'boolean' ? [boolText(v.capability, v.value, true), boolText(v.capability, v.value, false)] : undefined}
          decimals={Math.min(def?.decimals ?? 1, 1)}
        />
      ) : (
        <div class="chart chart-loading" aria-busy="true" />
      )}
    </Dialog>
  );
}
