// The clock card, a chunk of its own loaded with the first one shown: the
// time and the date in the person's local format (24 or 12 hours as their
// region writes it, the day's and month's names in the UI language). It
// shows the home's time, or the places its options name (options.zones):
// the first large with its date, the others beside it, each with its label,
// its time, whether it is day or night there (the sun at the zone's main
// place, the home's own location for the home) and, unless turned off, how
// far ahead or behind the home it is and its day when that is not the
// home's ("tomorrow"). A timer moves it on at the next whole minute, or
// second when it shows seconds.
import { useEffect, useState } from 'preact/hooks';
import { Icon } from '../../kit/icons';
import { cx } from '../../kit/kit';
import { sunAt } from '../../plan/sun';
import { sunPlace } from '../../state/system';
import { t } from '../../text/t';
import type { CardProps } from './frame';
import { HOME, aheadText, cityOf, dateIn, dayIn, dayWord, nameOf, offsetOf, timeIn, zoneOf, type ClockPlace } from './zones';
import './glance.css';

const ONLY_HOME: ClockPlace[] = [{ zone: HOME }];

/** Where each zone's main place is, loaded with the first clock that shows another place than the home. */
let mains: Record<string, [number, number, number]> | undefined;

/** Whether it is night at a place: the sun below the horizon at the home's location, or at the zone's main place. */
function night(at: number, place: ClockPlace): boolean | undefined {
  const loc = place.zone === HOME ? sunPlace() : undefined;
  const z = zoneOf(place.zone);
  const p = loc ? [loc.latitude, loc.longitude] : (mains?.[z] ?? mains?.[nameOf(z)]);
  if (!p) return undefined;
  return sunAt(new Date(at), p[0]!, p[1]!).elevation < -0.833;
}

function useNow(seconds: boolean): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const step = seconds ? 1000 : 60_000;
    let timer: ReturnType<typeof setTimeout>;
    const next = () => {
      timer = setTimeout(
        () => {
          setNow(Date.now());
          next();
        },
        step - (Date.now() % step) + 50,
      );
    };
    next();
    return () => clearTimeout(timer);
  }, [seconds]);
  return now;
}

export function ClockCard({ card, size }: CardProps<'clock'>) {
  const o = card.options ?? {};
  const places = o.zones?.length ? o.zones : ONLY_HOME;
  const seconds = !!o.seconds;
  const offsets = o.offsets !== false;
  const now = useNow(seconds);
  const [lead, ...rest] = places as [ClockPlace, ...ClockPlace[]];
  const [, loaded] = useState(!!mains);
  useEffect(() => {
    if (rest.length && !mains)
      void import('../../map/zones').then((m) => {
        mains = m.ZONE_PLACES;
        loaded(true);
      });
  }, [rest.length]);
  const home = zoneOf(HOME);
  const homeDay = dayIn(now, home);
  const homeOffset = offsetOf(now, home);
  const name = (p: ClockPlace) => p.label ?? cityOf(zoneOf(p.zone));
  /** "tomorrow · +1 h", for a place other than the home. */
  const meta = (p: ClockPlace) => {
    const z = zoneOf(p.zone);
    if (!offsets || z === home) return '';
    return [dayWord(dayIn(now, z) - homeDay), aheadText(offsetOf(now, z) - homeOffset)].filter(Boolean).join(' · ');
  };
  const leadZone = zoneOf(lead.zone);
  // The lead's name shows when there are other places, when it is not the home, or when it has a label.
  const leadName = rest.length || lead.zone !== HOME || lead.label ? name(lead) : '';
  const leadMeta = meta(lead);
  return (
    <div class={cx('tile', 'card', 'card-clock', rest.length > 0 && 'has-places')}>
      <div class="clock-lead">
        {leadName && <span class="clock-label">{leadName}</span>}
        <time class="clock-time num" dateTime={new Date(now).toISOString()}>
          {timeIn(now, leadZone, seconds)}
        </time>
        {o.date !== false && <span class="clock-date">{dateIn(now, leadZone, size === 'small' || (size === 'wide' && rest.length > 0) ? 'short' : 'long')}</span>}
        {leadMeta && <span class="clock-meta small muted">{leadMeta}</span>}
        {card.name && <span class="clock-name small muted">{card.name}</span>}
      </div>
      {rest.length > 0 && (
        <ul class="clock-places">
          {rest.map((p, i) => {
            const dark = night(now, p);
            const m = meta(p);
            return (
              <li class="clock-place" key={`${p.zone}-${i}`}>
                <span class="clock-place-name">
                  {dark !== undefined && <Icon name={dark ? 'moon' : 'sun'} size={14} class="clock-sun" label={dark ? t('clock.night') : t('clock.day')} />}
                  <span class="clock-place-label">{name(p)}</span>
                </span>
                <span class="clock-place-time num">{timeIn(now, zoneOf(p.zone), seconds)}</span>
                {m && <span class="clock-place-meta small muted">{m}</span>}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
