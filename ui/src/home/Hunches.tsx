// Hunches (docs/contracts/api.md, "Hunches"): rules HomeSM suggests from the
// home's habits, each as a card that says what it noticed and how often, with
// "Turn it off" for a light left on, "Make it a rule" (the rule editor opens
// with the rule ready to save), "Not now" and "Never for this one". The home
// screen shows the first two and the way to the rest; the Automations list
// shows them all above the rules. A chunk of its own, loaded once there is one.
import { useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import type { Hunch } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, cx } from '../kit/kit';
import { command } from '../state/commands';
import { errorText } from '../state/errors';
import { answerHunch, fromHunch, hunches } from '../state/hunches';
import { devices, useTopics } from '../state/live';
import { people } from '../state/system';
import { toast } from '../state/toasts';
import { timeOfDay } from '../text/format';
import { commandName } from '../text/names';
import { t } from '../text/t';

const nameOf = (id: string) => devices.value?.find((d) => d.id === id)?.name ?? id;
const personOf = (id: string | undefined) => people.value?.find((p) => p.id === id)?.name ?? t('presence.someone');

/** What the card says it noticed, and how often. */
function words(h: Hunch): { title: string; text: string } {
  const name = nameOf(h.device);
  const what = `${name}: ${commandName(h.capability, h.command)}`;
  switch (h.kind) {
    case 'left_on':
      return { title: t('hunch.left_on_title', { name }), text: t('hunch.left_on_text', { time: timeOfDay(h.at), seen: h.seen, count: h.of }) };
    case 'after_arrival':
      return { title: what, text: t(h.after_dark ? 'hunch.arrival_dark_text' : 'hunch.arrival_text', { name: personOf(h.person), seen: h.seen, count: h.of }) };
    default:
      return { title: what, text: t(h.days?.length ? 'hunch.weekdays_text' : 'hunch.daily_text', { time: timeOfDay(h.at), seen: h.seen, count: h.of }) };
  }
}

/** The rule's name in the person's language. */
function ruleName(h: Hunch): string {
  const name = nameOf(h.device);
  if (h.kind === 'left_on') return t('hunch.rule_left_on', { name, time: timeOfDay(h.check_at) });
  if (h.kind === 'after_arrival') return t('hunch.rule_arrival', { name, command: commandName(h.capability, h.command), person: personOf(h.person) });
  return t('hunch.rule_daily', { name, command: commandName(h.capability, h.command), time: timeOfDay(h.at) });
}

export function HunchCard({ h }: { h: Hunch }) {
  const [, go] = useLocation();
  const [busy, setBusy] = useState(false);
  const w = words(h);
  const reply = async (a: 'not_now' | 'never') => {
    setBusy(true);
    try {
      await answerHunch(h.id, a);
      if (a === 'never') toast({ tone: 'ok', text: t('hunch.never_done') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const rule = () => {
    fromHunch.value = { id: h.id, doc: { ...(h.rule as Record<string, unknown>), id: '', name: ruleName(h) } };
    go('/automation/rules/new');
  };
  const off = () => void command({ id: h.device, name: nameOf(h.device) }, h.part, h.capability, h.command, undefined, [{ part: h.part, capability: 'onoff', value: 'on', data: false }]);
  return (
    <article class={cx('card', 'hunch', h.kind === 'left_on' && 'is-now')}>
      <div class="hunch-head">
        <Icon name={h.kind === 'left_on' ? 'light' : 'sparkles'} size={18} />
        <div class="hunch-words">
          <b>{w.title}</b>
          <span class="small muted">{w.text}</span>
        </div>
      </div>
      <div class="cluster">
        {h.kind === 'left_on' && (
          <Button size="sm" variant="primary" icon="power" onClick={off}>
            {t('hunch.do_now')}
          </Button>
        )}
        <Button size="sm" variant={h.kind === 'left_on' ? 'secondary' : 'primary'} icon="bolt" onClick={rule}>
          {t('hunch.make_rule')}
        </Button>
        <Button size="sm" variant="quiet" busy={busy} onClick={() => void reply('not_now')}>
          {t('hunch.not_now')}
        </Button>
        <Button size="sm" variant="quiet" disabled={busy} onClick={() => void reply('never')}>
          {t('hunch.never')}
        </Button>
      </div>
    </article>
  );
}

/** The home screen's hunches: the first two, and the way to the rest. */
export function HomeHunches({ list }: { list: Hunch[] }) {
  const more = list.length - 2;
  return (
    <section class="hunches" aria-label={t('hunch.title')}>
      {list.slice(0, 2).map((h) => (
        <HunchCard h={h} key={h.id} />
      ))}
      {more > 0 && (
        <a class="small" href="/automation">
          {t('hunch.more', { count: more })}
        </a>
      )}
    </section>
  );
}

/** The Automations list's hunches: all of them, "Look now", and turning them on or off. */
export function AutomationHunches() {
  // The devices' names, which the Automations list does not otherwise read.
  useTopics('devices');
  const h = hunches.value;
  const [busy, setBusy] = useState(false);
  if (!h) return null;
  const look = async () => {
    setBusy(true);
    try {
      hunches.value = await api.lookForHunches();
      if (!hunches.peek()?.hunches.length) toast({ tone: 'ok', text: t('hunch.none_found') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const turn = async (on: boolean) => {
    try {
      hunches.value = await api.setHunches(on);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <section class="hunches stack-sm" aria-label={t('hunch.title')}>
      <div class="hunches-head">
        <h2 class="control-title">{t('hunch.title')}</h2>
        {h.on ? (
          <span class="cluster">
            <Button size="sm" variant="quiet" icon="refresh" busy={busy} onClick={() => void look()}>
              {t('hunch.look_now')}
            </Button>
            <Button size="sm" variant="quiet" onClick={() => void turn(false)}>
              {t('hunch.turn_off')}
            </Button>
          </span>
        ) : (
          <Button size="sm" variant="quiet" onClick={() => void turn(true)}>
            {t('hunch.turn_on')}
          </Button>
        )}
      </div>
      <p class="small muted">{h.on ? t('hunch.intro') : t('hunch.off')}</p>
      {h.on && h.hunches.map((x) => <HunchCard h={x} key={x.id} />)}
    </section>
  );
}
