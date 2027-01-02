// A device's card on the plan, over the plan beside the device: its room,
// its switch when it has one, what it reports most (a few values) and, with
// "See more", every value it reports with when; "Open the device" goes to
// its page. Opened by a long press, or a tap on a device without on and off.
import { useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Device, Part } from '../api/types';
import { OnOffSwitch } from '../controls/controls';
import { valueText } from '../controls/values';
import { Icon } from '../kit/icons';
import { IconButton } from '../kit/kit';
import { deviceIcon, has, sensorValues } from '../home/model';
import { reading } from '../state/live';
import { catalogue } from '../state/system';
import { relative } from '../text/format';
import { partName, valueName } from '../text/names';
import { t } from '../text/t';
import { networkOf, WIFI } from './network';

/** Every value a part reports, by its capabilities. */
function valuesOf(part: Part): [string, string][] {
  const out: [string, string][] = [];
  for (const c of part.capabilities) {
    if (c.capability === 'list' || c.capability === 'identify') continue;
    const def = catalogue.value?.capabilities.find((x) => x.id === c.capability);
    const ids = new Set([...(def?.values ?? []).filter((v) => !v.optional).map((v) => v.id), ...(c.values ?? [])]);
    for (const v of ids) out.push([c.capability, v]);
  }
  return out;
}

function Row({ d, part, cap, value, when }: { d: Device; part: Part; cap: string; value: string; when?: boolean }) {
  const r = reading(d.id, part.id, cap, value).value;
  return (
    <div class="plan-card-row">
      <span class="plan-card-name">{valueName(cap, value)}</span>
      <span class="num">{r && r.data !== undefined && r.data !== null ? valueText(cap, value, r.data) : t('value.none')}</span>
      {when && r && <span class="plan-card-when">{relative(r.at)}</span>}
    </div>
  );
}

export function DeviceCard({ d, room, at, onClose, byId, onNetwork }: { d: Device; room: string; at: [number, number]; onClose: () => void; byId: Map<string, Device>; onNetwork: (net: string) => void }) {
  const [more, setMore] = useState(false);
  const net = networkOf(d, byId);
  const onoff = d.parts.find((p) => has(p, 'onoff'));
  // What it reports most: what a sensor measures, then its battery.
  const main: { part: Part; cap: string; value: string }[] = [];
  for (const p of d.parts) for (const [cap, value] of sensorValues(p)) main.push({ part: p, cap, value });
  for (const p of d.parts) if (has(p, 'battery')) main.push({ part: p, cap: 'battery', value: 'level' });
  const all = d.parts.flatMap((p) => valuesOf(p).map(([cap, value]) => ({ part: p, cap, value })));
  const several = d.parts.length > 1;
  return (
    <div class="plan-card" style={{ left: `${at[0]}px`, top: `${at[1]}px` }} role="dialog" aria-label={d.name} onPointerDown={(e) => e.stopPropagation()}>
      <div class="plan-card-head">
        <span class="row-icon">
          <Icon name={deviceIcon(d)} size={18} />
        </span>
        <span class="row-text">
          <span class="row-title">{d.name}</span>
          <span class="row-sub">{[room, d.availability === 'offline' ? t('plan.not_answering') : null].filter(Boolean).join(' · ')}</span>
        </span>
        <IconButton icon="x" size="sm" label={t('common.close')} onClick={onClose} />
      </div>
      {onoff && d.availability !== 'offline' && !d.firmware_required && (
        <div class="plan-card-switch">
          <span>{several ? partName(d, onoff) : t('plan.switch')}</span>
          <OnOffSwitch device={d} part={onoff} label={partName(d, onoff)} />
        </div>
      )}
      {!more && main.length > 0 && (
        <div class="plan-card-values">
          {main.slice(0, 4).map((x) => (
            <Row key={`${x.part.id}.${x.cap}.${x.value}`} d={d} part={x.part} cap={x.cap} value={x.value} />
          ))}
        </div>
      )}
      {more && (
        <div class="plan-card-values is-all">
          {all.length ? (
            all.map((x) => (
              <Row key={`${x.part.id}.${x.cap}.${x.value}`} d={d} part={x.part} cap={x.cap} value={x.value} when />
            ))
          ) : (
            <p class="small muted">{t('plan.nothing_reported')}</p>
          )}
        </div>
      )}
      {net && (
        <button type="button" class="btn btn-secondary btn-sm" onClick={() => onNetwork(net)}>
          <Icon name="signal" size={16} />
          <span class="btn-label">{t(net === WIFI ? 'plan.wifi_show' : 'plan.net_show')}</span>
        </button>
      )}
      <div class="plan-card-foot">
        {all.length > 0 && (
          <button type="button" class="chip-more" onClick={() => setMore(!more)} aria-expanded={more}>
            {more ? t('plan.see_less') : t('plan.see_more')}
          </button>
        )}
        <Link href={`/device/${d.id}`} class="plan-card-open">
          {t('plan.open_device')}
          <Icon name="right" size={14} />
        </Link>
      </div>
    </div>
  );
}
