// Who is home, at the top of the home screen (the badge `people`): a pill
// with the avatars of the residents at home and what the household is
// ("Amy and Bo are home", "Nobody is home", "Everyone is asleep", the home
// being confirmed empty, a holiday), visitors outlined after them; the
// person's own chip ("I'm home", "I'm away", "Asleep"); and, once in a
// session, "Are you home?" for a person marked away who uses HomeSM from the
// home network. It follows the topic `presence`. A tap on the pill loads
// the sheet "Who is home" (people/WhoSheet.tsx, a chunk of its own).
import type { ComponentType } from 'preact';
import { useState } from 'preact/hooks';
import type { HouseholdPerson } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, cx } from '../kit/kit';
import { errorText } from '../state/errors';
import { askedHome, household, me, seesHousehold, setAskedHome, setPresence, usePresence } from '../state/presence';
import { session, system } from '../state/system';
import { toast } from '../state/toasts';
import { dayAhead, list, time } from '../text/format';
import { t } from '../text/t';

const MAX_AVATARS = 4;

let Sheet: ComponentType<{ onClose: () => void }> | null = null;
const loadSheet = () => (Sheet ? Promise.resolve() : import('../people/WhoSheet').then((m) => void (Sheet = m.WhoSheet)));

const homeNow = (p: HouseholdPerson) => p.presence?.state === 'home';

/** What the household is, in words. */
export function householdText(): string {
  const h = household.value;
  if (!h?.occupancy) return '';
  if (h.holiday) return t('presence.holiday_until', { day: dayAhead(h.holiday.until) });
  if (h.emptying) return t('presence.emptying', { time: time(h.emptying.at) });
  if (h.occupancy === 'nobody_home') return t('presence.nobody_home');
  if (h.occupancy === 'everyone_asleep') return t('presence.everyone_asleep');
  const named = h.people.filter((p) => p.role === 'resident' && homeNow(p)).map((p) => p.name);
  const total = h.residents_home ?? named.length;
  const hidden = Math.max(0, total - named.length);
  if (!named.length) return t('presence.people_home', { count: total });
  const names = hidden ? [...named, t('presence.others', { count: hidden })] : named;
  return t('presence.are_home', { names: list(names), count: total });
}

function Pill({ onOpen }: { onOpen: () => void }) {
  const h = household.value!;
  const here = h.people.filter((p) => p.role === 'resident' && homeNow(p));
  const visitors = h.people.filter((p) => p.role === 'visitor' && homeNow(p));
  const shown = here.slice(0, MAX_AVATARS);
  const more = Math.max(0, (h.residents_home ?? here.length) - shown.length);
  const text = householdText();
  return (
    <button type="button" class={cx('pill', 'badge', 'people-pill', h.occupancy === 'nobody_home' ? 'tone-neutral' : 'tone-accent')} onClick={onOpen} aria-haspopup="dialog" title={t('presence.who_home')}>
      {shown.length || visitors.length ? (
        <span class="avatars">
          {shown.map((p) => (
            <Avatar key={p.id} id={p.id} name={p.name} colour={p.colour} size="sm" />
          ))}
          {visitors.slice(0, 2).map((p) => (
            <Avatar key={p.id} id={p.id} name={p.name} colour={p.colour} size="sm" outline />
          ))}
          {more > 0 && <span class="avatar-more num">+{more}</span>}
        </span>
      ) : (
        <Icon name={h.occupancy === 'nobody_home' ? 'home' : 'users'} size={14} />
      )}
      <span class="badge-words">{text}</span>
    </button>
  );
}

/** "I'm home" / "I'm away" for the signed-in person, or "Asleep" with a tap for "I'm up". */
function MeChip() {
  const m = me.value;
  if (!m) return null;
  const asleep = !!m.presence?.asleep;
  const home = m.presence?.state === 'home';
  const flip = async () => {
    try {
      await setPresence(m.id, asleep ? { asleep: false } : { home: !home });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <button type="button" class={cx('chip', 'me-chip', (home || asleep) && 'is-on')} aria-pressed={home} onClick={flip} title={asleep ? t('home.me_up_hint') : t('home.me_hint')}>
      <Icon name={asleep ? 'moon' : home ? 'home' : 'logout'} size={16} />
      {asleep ? t('home.me_asleep') : home ? t('home.me_home') : t('home.me_away')}
    </button>
  );
}

/** "You're marked away. Are you home?", once in a session, from the home network only; never in a demo, whose visitor is not at its home. */
function AskHome() {
  const m = me.value;
  if (askedHome.value || !m || system.value?.demo || !session.value?.home_network || m.presence?.state !== 'away') return null;
  const done = setAskedHome;
  return (
    <div class="ask-home" role="status">
      <Icon name="home" size={16} />
      <span>{t('presence.ask')}</span>
      <span class="cluster">
        <Button
          size="sm"
          variant="primary"
          onClick={async () => {
            done();
            try {
              await setPresence(m.id, { home: true });
            } catch (e) {
              toast({ tone: 'warn', text: errorText(e) });
            }
          }}
        >
          {t('presence.ask_yes')}
        </Button>
        <Button size="sm" variant="quiet" onClick={done}>
          {t('presence.ask_no')}
        </Button>
      </span>
    </div>
  );
}

/** The badge: the pill, the chip and the question, as items of the summary's row. */
export function PeopleBadge() {
  usePresence();
  const [open, setOpen] = useState(false);
  const show = () => void loadSheet().then(() => setOpen(true));
  if (!household.value) return null;
  return (
    <>
      {seesHousehold.value && <Pill onOpen={show} />}
      <MeChip />
      <AskHome />
      {open && Sheet && <Sheet onClose={() => setOpen(false)} />}
    </>
  );
}
