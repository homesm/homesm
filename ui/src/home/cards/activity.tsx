// The activity card, a chunk of its own loaded with the first one shown:
// the last entries of what happened (`GET /history/activity`), newest first,
// as many as its size shows and more where it has room for them (rows.tsx),
// in its place and the places inside it, or in the whole home, each with
// its time and who or what did it, and the way to its device; it follows the
// topic `activity` while shown, so a new entry comes on top. Rule runs are
// left out (what a rule did is there as its commands, with the rule as
// why), and so are sign-ins and values that come and go by themselves
// (motion, what a camera sees, a phone's presence); more are read so that
// enough are left.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../../api/client';
import type { Activity } from '../../api/types';
import { onTopic, useTopics } from '../../state/live';
import { sinceWhen } from '../../text/format';
import { t } from '../../text/t';
import { activityText, assistantOf, causeText, loadAutomationNames, whoCaused } from '../../pages/causes';
import { ACTIVITY_FIT } from '../cards';
import { deviceById, homePlace, placeById, within } from '../model';
import { Frame, Gone, Rows, type CardProps } from './frame';
import './glance.css';

/** Entries read, and kept while shown. */
const READ = 100;
const KEEP = 30;

/** Values that come and go by themselves, many times an hour: motion, what a camera sees, a phone's or a tag's presence. */
const CHATTER = new Set(['occupancy', 'camera', 'presence']);
/** What the card shows: not rule runs (their commands are there), sign-ins, or chatter. */
const shownHere = (a: Activity) => a.what !== 'rule_run' && !(a.what === 'person' && !a.data) && !(a.what === 'change' && CHATTER.has(a.capability ?? ''));

export function ActivityCard({ card, size, where }: CardProps<'activity'>) {
  const [, go] = useLocation();
  // Its place, else the place it is in; off a place, or the home's own, the whole home.
  const chosen = card.place ?? where?.place;
  const placeId = chosen && chosen !== homePlace.value?.id ? chosen : undefined;
  const place = placeId ? placeById.value.get(placeId) : undefined;
  const fit = Math.min(card.options?.items ?? ACTIVITY_FIT[size], ACTIVITY_FIT[size]);
  const [list, setList] = useState<Activity[] | null>(null);
  useTopics('activity');
  useEffect(() => {
    if (placeId && !placeById.value.has(placeId)) return;
    loadAutomationNames();
    let live = true;
    setList(null);
    api.activity({ ...(placeId ? { place: placeId } : {}), limit: READ }).then(
      (p) => live && setList(p.entries.filter(shownHere).slice(0, KEEP)),
      () => live && setList([]),
    );
    const inside = placeId ? within(placeId) : null;
    const here = (a: Activity) => {
      if (!inside) return true;
      const d = a.device ? deviceById.value.get(a.device) : undefined;
      return !!d?.place && inside.has(d.place);
    };
    const off = onTopic('activity', (m) => {
      if (m.type !== 'changed') return;
      const add = ((Array.isArray(m.data) ? m.data : [m.data]) as Activity[]).filter((a) => a && shownHere(a) && here(a));
      if (add.length) setList((l) => [...add.filter((a) => !(l ?? []).some((x) => x.id === a.id)).reverse(), ...(l ?? [])].slice(0, KEEP));
    });
    return () => {
      live = false;
      off();
    };
  }, [placeId ?? '']);
  if (placeId && !place) return <Gone name={card.name} />;
  const name = card.name || (place ? t('cards.activity_in', { place: place.name }) : t('edit.type_activity'));
  return (
    <Frame icon="history" name={name} state={list && !list.length ? t('cards.activity_none') : undefined} class="card-activity">
      {!!list?.length && (
        <Rows
          class="activity-list"
          items={list ?? []}
          base={fit}
          most={card.options?.items}
          only={size === 'small'}
          draw={(a) => {
            const who = causeText(whoCaused(a), assistantOf(a))?.text;
            // What failed, or got no answer, says so: the words before it are what was asked.
            const text = [activityText(a, true), a.outcome === 'failed' || a.outcome === 'unknown' ? t(`outcome.${a.outcome}`) : ''].filter(Boolean).join(' · ');
            return (
              <li key={a.id}>
                <button type="button" class="activity-row" disabled={!a.device} onClick={() => a.device && go(`/device/${a.device}`)}>
                  <span class="activity-row-time num">{sinceWhen(a.at)}</span>
                  <span class="activity-row-what">{text}</span>
                  {who && size !== 'small' && <span class="activity-row-who small muted">{who}</span>}
                </button>
              </li>
            );
          }}
        />
      )}
    </Frame>
  );
}
