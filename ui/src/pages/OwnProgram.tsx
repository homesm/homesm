// The label of a program that is not HomeSM's: one of the administrator's
// own (a developer module, Module.developer), or an app from the Marketplace
// (Module.app), whose label is the one the Marketplace gave it
// (settings/MarketLabel.tsx). An element of its own, drawn before any word the
// program wrote itself, its name, a name people look for or the title of
// its set-up conversation, a network or a radio it reports, what its search
// found, what it says of its state. The words are HomeSM's, never the
// program's. Where HomeSM names the program in a sentence of its own (the
// Home screen's alert, the activity log) it says `moduleName`
// (text/names.ts): HomeSM's words with the program's id, in place of the
// name the program gave itself.
import type { Module } from '../api/types';
import { t } from '../text/t';
import { ItemLabel } from './settings/MarketLabel';
import '../styles/pages.css';

/** Whether a module is a program of somebody else's: the person's own program, or an app. Nothing but its own switch turns it on. */
export const notOurs = (m: Pick<Module, 'developer' | 'app'>): boolean => !!m.developer || !!m.app;

/** What is said of such a program that is off, where a page would use it. */
export const offText = (m: Pick<Module, 'developer' | 'app'>): string => t(m.app ? (m.app.stopped ? 'modules.app_stopped' : 'modules.app_off') : 'modules.developer_off');

/** Why a program of one's own is waited for (`Module.waiting`), in HomeSM's words and the page's language, and when HomeSM looks again (in a few seconds, or every minute once the pauses have reached a minute); the core's English `detail` only for a reason this app does not know. */
export function waitingText(m: Pick<Module, 'state' | 'waiting' | 'detail'>): string | undefined {
  const w = m.state === 'waiting' ? m.waiting : undefined;
  if (!w) return m.detail;
  const why =
    w.reason === 'no_socket'
      ? t('modules.waiting.no_socket', { path: w.path ?? '' })
      : w.reason === 'no_answer'
        ? t('modules.waiting.no_answer', { path: w.path ?? '' })
        : w.reason === 'closed'
          ? t('modules.waiting.closed')
          : undefined;
  // A pause of a minute is the one HomeSM keeps to: it is said as that, not as a time that seems to count down.
  const again = w.again_s >= 60 ? t('modules.waiting.every') : t('modules.waiting.again', { n: w.again_s });
  return why ? `${why} ${again}` : m.detail;
}

export function OwnProgram({ m }: { m?: Pick<Module, 'developer' | 'app'> }) {
  if (m?.app) return <ItemLabel item={{ label: m.app.label, author: m.app.author ? { name: m.app.author } : undefined, from: m.app.from }} />;
  return m?.developer ? <span class="pill tone-warn module-own">{t('modules.developer_label')}</span> : null;
}
