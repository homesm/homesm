// Stars and rewards on a list of chores, drawn for everyone once a list has
// them (More options set them up). The core sends each reader their own
// stars and the rewards they asked for, and every person's to someone who
// may configure the list: such a reader sees each person's stars and the
// rewards asked for, which they give or not; anyone else "Your stars" and
// their own requests, which they may take back; then the rewards, with "Ask
// for it" when the stars are there. A wall panel shows no one's stars and
// no requests, whoever it is signed in as: only the rewards, whose "Ask for
// it" asks which child asks, one picture each, none greyed out, and a
// refusal is said in words, without numbers.
import { useState } from 'preact/hooks';
import { ApiError } from '../../api/client';
import { Avatar } from '../../kit/avatar';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, cx } from '../../kit/kit';
import { panel } from '../../state/panel';
import { session } from '../../state/system';
import { toast } from '../../state/toasts';
import { num } from '../../text/format';
import { t } from '../../text/t';
import { type List, warn } from '../api';
import { personName, usePeople } from '../todo/who';
import { type Reward, more } from './api';

/** A list's head after an answer that carries its parts: the answer's rewards, stars and requests replace those held,
 *  and one the answer leaves out (the reader has none of it left, a reward given took the last request) goes, never
 *  staying on screen from before. */
export function afterAnswer(held: List | undefined, l: List): List {
  return { ...(held ?? l), ...l, rewards: l.rewards, stars: l.stars, claims: l.claims };
}

/** A person's stars, less those their rewards asked for speak for. */
function free(list: List, person: string): number {
  const has = list.stars?.[person] ?? 0;
  const held = (list.claims ?? []).filter((c) => c.person === person).reduce((n, c) => n + (list.rewards?.find((r) => r.id === c.reward)?.stars ?? 0), 0);
  return Math.max(0, has - held);
}

/** A refusal of a claim in words, never with the core's numbers: a wall panel shows no one's stars. */
function refused(e: unknown, r: Reward) {
  const code = e instanceof ApiError ? e.code : undefined;
  if (code === 'too_few_stars') toast({ tone: 'warn', text: t('lmore.too_few', { reward: r.name }) });
  else if (code === 'claim_waiting') toast({ tone: 'warn', text: t('lmore.waiting', { reward: r.name }) });
  else warn(e);
}

export function Rewards({ list, control, configure, onList }: { list: List; control: boolean; configure: boolean; onList: (l: List) => void }) {
  const people = usePeople();
  const [busy, setBusy] = useState<string | null>(null);
  const [asking, setAsking] = useState<Reward | null>(null);
  const me = session.value?.person.id;
  const onWall = !!panel.value;
  // Whose stars show: every person's to one who may configure the list, else the reader's own; none on a wall panel.
  const starred = onWall || !configure ? [] : Object.entries(list.stars ?? {}).filter(([, n]) => n > 0);
  const own = onWall || configure || !me ? 0 : (list.stars?.[me] ?? 0);
  const rewards = list.rewards ?? [];
  const claims = onWall ? [] : (list.claims ?? []);
  // On a wall panel a child asks: each child of the home the panel's person sees.
  const children = onWall ? people.filter((p) => p.child) : [];
  if (!rewards.length && !starred.length && !own && !claims.length) return null;
  const run = async (key: string, f: () => Promise<List>, said?: string, onError: (e: unknown) => void = warn) => {
    setBusy(key);
    try {
      onList(await f());
      if (said) toast({ tone: 'ok', text: said });
    } catch (e) {
      onError(e);
    } finally {
      setBusy(null);
    }
  };
  const ask = (r: Reward, who?: string) => run(r.id, () => more.claim(list.id, r.id, who), t('lmore.asked', { reward: r.name }), (e) => refused(e, r));
  const rewardOf = (id: string) => rewards.find((r) => r.id === id);
  return (
    <section class="lmore-rewards" aria-label={t('lmore.rewards')}>
      {starred.length > 0 && (
        <ul class="lmore-stars-folks" aria-label={t('lmore.stars_title')}>
          {starred.map(([p, n]) => (
            <li key={p} class="lmore-stars-folk">
              <Avatar id={p} name={personName(p)} size="sm" status={false} />
              <span class="grow">{personName(p)}</span>
              <span class="lmore-stars-count" title={t('lmore.stars_count', { count: n })}>
                <Icon name="star" size={14} />
                {num(n)}
              </span>
            </li>
          ))}
        </ul>
      )}
      {own > 0 && (
        <p class="lmore-stars-folk lmore-stars-mine">
          <span>{t('lmore.stars_yours')}</span>
          <span class="lmore-stars-count" title={t('lmore.stars_count', { count: own })}>
            <Icon name="star" size={14} />
            {num(own)}
          </span>
        </p>
      )}
      {claims.length > 0 && (
        <ul class="lmore-claims">
          {claims.map((c) => {
            const r = rewardOf(c.reward);
            const mine = c.person === me;
            return (
              <li key={c.id} class="lmore-claim" role="status">
                <Avatar id={c.person} name={personName(c.person)} size="sm" status={false} />
                <span class="grow">{mine && !configure ? t('lmore.claim_mine', { reward: r?.name ?? '' }) : t('lmore.claim_of', { who: personName(c.person), reward: r?.name ?? '', stars: r?.stars ?? 0 })}</span>
                {configure && (
                  <>
                    <Button size="sm" variant="primary" icon="check" busy={busy === c.id} onClick={() => void run(c.id, () => more.answer(list.id, c.id, true), t('lmore.given', { reward: r?.name ?? '', who: personName(c.person) }))}>
                      {t('lmore.give')}
                    </Button>
                    <Button size="sm" variant="ghost" onClick={() => void run(c.id, () => more.answer(list.id, c.id, false))}>
                      {t('lmore.not_now')}
                    </Button>
                  </>
                )}
                {mine && !configure && (
                  <Button size="sm" variant="ghost" onClick={() => void run(c.id, () => more.answer(list.id, c.id, false))}>
                    {t('lmore.take_back')}
                  </Button>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {rewards.length > 0 && (
        <ul class="lmore-reward-list">
          {rewards.map((r) => {
            const enough = !onWall && !!me && free(list, me) >= r.stars;
            return (
              <li key={r.id} class={cx('lmore-reward', enough && 'is-near')}>
                <span class="lmore-reward-icon" aria-hidden="true">
                  {r.icon ?? '🎁'}
                </span>
                <span class="grow">
                  <span class="row-title">{r.name}</span>
                  <span class="small muted">
                    <Icon name="star" size={12} />
                    {t('lmore.stars_count', { count: r.stars })}
                  </span>
                </span>
                {control && (onWall ? children.length > 0 : enough) && (
                  <Button size="sm" busy={busy === r.id} onClick={() => (onWall ? setAsking(r) : void ask(r))}>
                    {t('lmore.ask')}
                  </Button>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {asking && (
        <Dialog open onClose={() => setAsking(null)} title={t('lmore.ask_who', { reward: asking.name })}>
          <div class="todo-people" role="group" aria-label={t('lmore.ask_who', { reward: asking.name })}>
            {children.map((p) => (
              <button
                type="button"
                key={p.id}
                class="todo-pick"
                onClick={() => {
                  const r = asking;
                  setAsking(null);
                  void ask(r, p.id);
                }}
              >
                <Avatar id={p.id} name={p.name} colour={p.colour} size="md" status={false} />
                <span>{p.name}</span>
              </button>
            ))}
          </div>
        </Dialog>
      )}
    </section>
  );
}
