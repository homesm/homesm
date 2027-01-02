// The questions a change of an event asks, and saving it where it lives
// (docs/contracts/api.md, "Where a change is saved"): for an occurrence of
// a repeating event, "this one, this and following, or all"; for an event
// of a synced calendar, "This event is stored in Amy's Google calendar. Save
// the change there too?", unless the person ticked "Don't ask again for this
// calendar" (kept with their view on the hub). A save the account has not
// allowed yet (`account_write_needed`) starts the account's permission
// conversation for the calendar's owner and saves again once it ends; for
// anyone else it says that the owner has to allow it first. An event dragged
// to another time in the tab is saved here, with the same questions.
// Removing says what was removed, with Undo, which puts the event back as it
// was: in a calendar kept in HomeSM the core's own undo (the same event, its
// UID), in a synced one the event written again.
import { signal } from '@preact/signals';
import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { SetupStep } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Button, SwitchRow } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { isSynced, type Calendar, type Event, type EventChange, type Scope, type TimeItem } from './api';
import { edit, isOperation } from './edit';
import { askHost, setView, view } from './store';
import { ownerName, ownsIt, providerOf } from './words';

const SetupFlow = lazyPart(() => import('../pages/SetupFlow').then((m) => m.SetupFlow));

type Ask =
  | { kind: 'scope'; resolve: (s: Scope | null) => void; remove: boolean }
  | { kind: 'there'; resolve: (ok: boolean) => void; calendar: Calendar }
  | { kind: 'write'; step: SetupStep; calendar: Calendar; resolve: () => void };
const asking = signal<Ask | null>(null);
// Loaded: the tab draws the questions from now on.
askHost.value = true;

/** "This one, this and following, or all", for an occurrence of a repeating event; null when the person goes back. */
export const askScope = (remove = false) => new Promise<Scope | null>((resolve) => (asking.value = { kind: 'scope', resolve, remove }));

/** Asks before a change is saved in a synced calendar's account, unless the person said not to ask again for it. */
export function askThere(c: Calendar): Promise<boolean> {
  if (!isSynced(c) || view.peek()?.settings?.save_without_asking?.includes(c.id)) return Promise.resolve(true);
  return new Promise((resolve) => (asking.value = { kind: 'there', resolve, calendar: c }));
}

/** Runs a save; one refused because the account has not allowed writing asks its owner for it, then runs again once. */
export async function saving<T>(c: Calendar, run: () => Promise<T>): Promise<T | null> {
  try {
    return await run();
  } catch (e) {
    if (!(e instanceof ApiError) || e.code !== 'account_write_needed') {
      toast({ tone: 'warn', text: e instanceof ApiError && e.code === 'meeting' ? t('cal.meeting_never') : errorText(e) });
      return null;
    }
    // The answer names the calendar it is about when it is a copy's ("/also_in/1").
    const about = c;
    if (!ownsIt(about)) {
      toast({ tone: 'warn', text: about.owner && about.owner !== 'home' ? t('cal.owner_must_allow', { who: ownerName(about), where: providerOf(about) }) : t('cal.admin_must_allow', { where: providerOf(about) }) });
      return null;
    }
    try {
      const step = await edit.allowWrite(about.id);
      await new Promise<void>((resolve) => (asking.value = { kind: 'write', step, calendar: about, resolve }));
      return await run();
    } catch (e2) {
      toast({ tone: 'warn', text: e2 instanceof ApiError && e2.code === 'account_write_needed' ? t('cal.not_allowed_yet', { where: providerOf(about) }) : errorText(e2) });
      return null;
    }
  }
}

/** "Moved: Swimming", with what the new time clashes with: "Moved: Swimming · Clashes with Piano, 16:00–17:00". */
export const movedText = (what: string, clash?: string) => t('cal.moved', { what }) + (clash ? ` · ${clash}` : '');

/** What an answer to a save says: done, or taken by the calendar's module to write into the account when it can. */
export function saidSaved(answer: unknown, c: Calendar | undefined, text: string) {
  toast({ tone: 'ok', text: isOperation(answer) ? t('cal.saved_there', { what: text, where: providerOf(c) }) : text });
}

/** Saves an event dragged to another time: for an occurrence of a series, as far as the person chooses; in a synced calendar, once they agree to save it there. "Moved" adds what the new time clashes with (`clash`). */
export async function moveTo(it: TimeItem, c: Calendar, starts: number, ends: number, clash?: string) {
  const scope = it.repeats ? await askScope() : undefined;
  if (it.repeats && !scope) return;
  if (!(await askThere(c))) return;
  const done = await saving(c, () => edit.changeEvent(it.calendar, it.event, { starts: new Date(starts).toISOString(), ends: new Date(ends).toISOString() }, it.repeats ? it.occurrence : undefined, scope ?? undefined));
  if (done !== null) saidSaved(done, c, movedText(it.title || t('cal.untitled'), clash));
}

/** The fields of an event that bring it back as it was. */
function again(e: Event, synced: boolean): EventChange {
  const out: EventChange = { title: e.title || t('cal.untitled'), starts: e.starts, ends: e.ends, all_day: e.all_day };
  const keep = ['repeat', 'except', 'notes', 'zone', 'place', 'people', 'tags', 'colour', 'status', 'busy', 'private', 'reminders'] as const;
  for (const k of keep) if (e[k] !== undefined) (out as Record<string, unknown>)[k] = e[k];
  if (!synced) {
    if (e.repeat_skip) out.repeat_skip = e.repeat_skip;
    if (e.place_zone) out.place_zone = e.place_zone;
    if (e.also_in?.length) out.also_in = e.also_in;
  }
  return out;
}

/** Removes an event, one occurrence or from one on; says so with Undo, which puts back what was there. */
export async function remove(it: TimeItem, c: Calendar, scope?: Scope): Promise<boolean> {
  const synced = isSynced(c);
  // A synced event is written again from the copy read before; a calendar
  // kept in HomeSM answers its own undo.
  let before: Event | null = null;
  if (synced) {
    try {
      before = await edit.event(it.calendar, it.event);
    } catch {
      /* removed all the same; nothing to put back */
    }
  }
  if (!(await askThere(c))) return false;
  const occ = it.repeats ? it.occurrence : undefined;
  const done = await saving(c, () => edit.removeEvent(it.calendar, it.event, occ, scope));
  if (done === null) return false;
  const name = it.title || t('cal.untitled');
  const token = done && 'undo' in done ? done.undo : undefined;
  const kept = before;
  const back = token
    ? () => edit.undo(it.calendar, token)
    : kept
      ? () =>
          occ && scope === 'this'
            ? edit.changeEvent(it.calendar, it.event, { except: kept.except ?? [] })
            : occ && scope === 'following'
              ? edit.changeEvent(it.calendar, it.event, { repeat: kept.repeat ?? null })
              : edit.addEvent(it.calendar, again(kept, synced))
      : undefined;
  toast({
    tone: 'ok',
    text: t('cal.removed', { what: name }),
    ttl: 8000,
    key: 'undo',
    actions: back
      ? [
          {
            label: t('common.undo'),
            run: async () => {
              try {
                await back();
                toast({ tone: 'ok', text: t('cal.back', { what: name }) });
              } catch (e) {
                toast({ tone: 'warn', text: errorText(e) });
              }
            },
          },
        ]
      : undefined,
  });
  return true;
}

/** Where the questions are drawn: in the tab and in its sheet. */
export function AskHost() {
  const a = asking.value;
  const [never, setNever] = useState(false);
  if (!a) return null;
  const close = () => (asking.value = null);
  if (a.kind === 'write')
    return (
      <SetupFlow
        module="calsync"
        flow="allow_writing"
        resume={a.step}
        title={t('cal.allow_title', { where: providerOf(a.calendar) })}
        next={{ label: t('cal.save_now'), run: () => undefined }}
        onClose={() => {
          close();
          a.resolve();
        }}
      />
    );
  if (a.kind === 'scope') {
    const pick = (s: Scope | null) => {
      close();
      a.resolve(s);
    };
    return (
      <Dialog open size="sm" title={a.remove ? t('cal.scope_remove') : t('cal.scope_change')} onClose={() => pick(null)}>
        <div class="stack-sm">
          <Button block onClick={() => pick('this')}>
            {t('cal.scope_this')}
          </Button>
          <Button block onClick={() => pick('following')}>
            {t('cal.scope_following')}
          </Button>
          <Button block onClick={() => pick('all')}>
            {t('cal.scope_all')}
          </Button>
        </div>
      </Dialog>
    );
  }
  const c = a.calendar;
  const answer = (ok: boolean) => {
    close();
    if (ok && never) setView((v) => ({ ...v, settings: { ...v.settings, save_without_asking: [...new Set([...(v.settings?.save_without_asking ?? []), c.id])].slice(0, 60) } }));
    setNever(false);
    a.resolve(ok);
  };
  return (
    <Dialog
      open
      size="sm"
      title={t('cal.save_there_title', { where: providerOf(c) })}
      onClose={() => answer(false)}
      footer={
        <>
          <Button onClick={() => answer(false)}>{t('common.cancel')}</Button>
          <Button variant="primary" onClick={() => answer(true)}>
            {t('cal.save_in', { where: providerOf(c) })}
          </Button>
        </>
      }
    >
      <p>{t('cal.save_there', { who: ownerName(c), where: providerOf(c) })}</p>
      <SwitchRow label={t('cal.dont_ask')} checked={never} onChange={setNever} />
    </Dialog>
  );
}
