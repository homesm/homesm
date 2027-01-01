// Room Lighting in words (RoomLighting.tsx, roomLighting.tsx): what a room's
// lighting is doing now, and what a run did with why.
import type { RoomLighting, RoomLightingRun } from '../api/types';
import { devices } from '../state/live';
import { duration, isoSeconds, percent, quantity, time } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';

/** A part's name, as its device and part are called. */
export function partLabel(r: { device: string; part: string }): string {
  const d = (devices.value ?? []).find((x) => x.id === r.device);
  const p = d?.parts.find((x) => x.id === r.part);
  return d && p ? partName(d, p) : r.device;
}

/** A run in plain words: what it did and why. */
export function runText(r: RoomLightingRun): string {
  const period = r.period ? t(`rl.period_${r.period}`) : '';
  let s: string;
  switch (`${r.what}/${r.because}`) {
    case 'turned_on/motion':
      s = r.level !== undefined ? t('rl.run_on', { sensor: r.sensor ? partLabel(r.sensor) : '', level: percent(r.level), period }) : t('rl.run_on_plain', { sensor: r.sensor ? partLabel(r.sensor) : '' });
      if (r.lux !== undefined && r.below !== undefined) s += ` · ${t('rl.run_dark', { lux: quantity(r.lux, 'lux', 0), below: quantity(r.below, 'lux', 0) })}`;
      break;
    case 'turned_off/nobody':
      s = t('rl.run_off', { time: duration(isoSeconds(r.empty_for), 'long') });
      break;
    case 'level/period':
      s = t('rl.run_level', { period, level: r.level !== undefined ? percent(r.level) : '' });
      break;
    case 'held/by_hand':
      s = t('rl.run_held', { light: r.light ? partLabel(r.light) : '', time: r.until ? time(r.until) : '' });
      break;
    case 'released/nobody':
      s = t('rl.run_released', { time: duration(isoSeconds(r.empty_for), 'long') });
      break;
    case 'not_on/bright':
      s = t('rl.run_bright', { lux: quantity(r.lux ?? 0, 'lux', 0), below: quantity(r.below ?? 0, 'lux', 0) });
      break;
    case 'not_on/stays_off':
      s = t('rl.run_stays_off', { period });
      break;
    default:
      s = `${r.what} · ${r.because}`;
  }
  const failed = (r.lights ?? []).filter((l) => l.outcome === 'failed' || l.outcome === 'unknown');
  if (failed.length) s += ` · ${t('rl.run_failed', { lights: failed.map(partLabel).join(', ') })}`;
  if (r.times && r.times > 1) s += ` · ${t('rl.run_times', { count: r.times })}`;
  return s;
}

/** What a room's lighting is doing now, in one line. */
export function stateText(r: RoomLighting): string {
  if (!r.on) return t('rl.state_off');
  const st = r.state;
  const parts = [st.occupied ? t('rl.someone') : t('rl.no_one'), st.lights_on ? t('rl.lights_on') : t('rl.lights_off')];
  if (st.period) parts.push(t(`rl.period_${st.period}`));
  if (st.held_until) parts.push(t('rl.held_until', { time: time(st.held_until) }));
  else if (st.next?.what === 'turn_off') parts.push(t('rl.off_at', { time: time(st.next.at) }));
  return parts.join(' · ');
}
