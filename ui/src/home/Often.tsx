// "Often used now", a chunk loaded when a layer turns it on or it may be
// offered: a row after the favourites of the devices the person uses most at
// this part of the day (morning from 06:00, afternoon from 12:00, evening
// from 18:00, night from 22:00, in the home's time zone), as the core works
// them out each night with the hunches (`GET /people/{id}/often-used`, read
// once a page load). Each shows as its own card in its place; favourites
// are left out of it, never moved. Up to 4 on a phone, 6 on a wide screen.
// The row moves on to the next part of the day by a timer set to it. Off,
// and once the person has 14 days of activity, it is offered once.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { OftenUsed } from '../api/types';
import { Icon } from '../kit/icons';
import { formatPrefs } from '../text/format';
import { session } from '../state/system';
import { t } from '../text/t';
import { CardView } from './Card';
import { ownCardOf, resolve } from './cards';
import { OftenOffer } from './Offers';
import { isFavourite } from './screen';
import type { TileSpec } from './model';

/** Days of activity after which it is offered (the core counts them up to this). */
const OFFER_DAYS = 14;
/** Shown at most: 4 of them on a phone (home.css). */
const MAX = 6;
const PARTS = ['morning', 'afternoon', 'evening', 'night'] as const;
/** The hour each part of the day starts at. */
const FROM = [6, 12, 18, 22];

const used = signal<OftenUsed | null>(null);
let asked = '';

/** The hour and minute now in the home's time zone. */
function clockNow(at: number): { h: number; m: number } {
  const parts = new Intl.DateTimeFormat('en-US', { hour: 'numeric', minute: 'numeric', hourCycle: 'h23', timeZone: formatPrefs.value.timeZone || undefined }).formatToParts(new Date(at));
  const get = (k: string) => Number(parts.find((p) => p.type === k)?.value ?? 0);
  return { h: get('hour'), m: get('minute') };
}

/** The part of the day now, and how long until the next one begins. */
function partNow(at: number): { part: (typeof PARTS)[number]; until: number } {
  const { h, m } = clockNow(at);
  let part = FROM.length - 1;
  for (let i = 0; i < FROM.length; i++) if (h >= FROM[i]!) part = i;
  const next = FROM[(part + 1) % FROM.length]!;
  const minutes = ((next * 60 - (h * 60 + m) + 24 * 60) % (24 * 60)) || 24 * 60;
  return { part: PARTS[part]!, until: minutes * 60_000 };
}

export function Often({ on }: { on: boolean }) {
  const me = session.value?.person.id;
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!me || asked === me) return;
    asked = me;
    api.oftenUsed(me).then(
      (u) => (used.value = u),
      () => (asked = ''),
    );
  }, [me]);
  const { part, until } = partNow(now);
  useEffect(() => {
    const timer = setTimeout(() => setNow(Date.now()), until + 1_000);
    return () => clearTimeout(timer);
  }, [part]);
  const u = used.value;
  if (!u) return null;
  if (!on) return u.days >= OFFER_DAYS ? <OftenOffer /> : null;
  const specs: TileSpec[] = [];
  for (const x of u[part]) {
    const spec = resolve({ device: x.device, part: x.part }) ?? resolve({ device: x.device });
    if (!spec || spec.device.hidden || isFavourite(spec) || specs.some((s) => s.key === spec.key)) continue;
    specs.push(spec);
    if (specs.length >= MAX) break;
  }
  if (!specs.length) return null;
  return (
    <section class="room often" aria-labelledby="often-used">
      <header class="room-head">
        <h2 class="room-name" id="often-used">
          <Icon name="sparkles" size={18} class="inline-icon" /> {t('glance.often')}
        </h2>
      </header>
      <div class="tiles cards often-row">
        {specs.map((spec) => (
          <div class="cell c-small t-device" key={spec.key}>
            <CardView placed={{ key: `often-${spec.key}`, card: { ...ownCardOf(spec), size: 'small' }, spec }} />
          </div>
        ))}
      </div>
    </section>
  );
}
