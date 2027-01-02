// Rule health (a chunk of its own, loaded when "Show" is pressed): what needs
// a look in the home's rules and routines, each issue in a sentence with a
// link to where it is fixed.
import { useEffect } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { HealthIssue, RuleHealth } from '../api/types';
import { deviceById } from '../home/model';
import { Icon } from '../kit/icons';
import { useTopics } from '../state/live';
import { deviceName } from '../text/names';
import { date, relative } from '../text/format';
import { t } from '../text/t';
import { automationNames, loadAutomationNames } from './causes';

const plural = (kind: string) => (kind === 'routine' ? 'routines' : kind === 'scene' ? 'scenes' : 'rules');

function nameOf(kind: string, id: string): string {
  return automationNames.value.get(`${plural(kind)}/${id}`) ?? id;
}

function devName(id: string | undefined, fallback?: string): string {
  const d = id ? deviceById.value.get(id) : undefined;
  return d ? deviceName(d) : (fallback ?? id ?? '');
}

/** One issue, in a sentence, with where to go for it. */
function issueLine(type: string, id: string, i: HealthIssue): { text: string; href?: string; tone: 'danger' | 'warn' | 'info' } {
  const runs = `/automation/${plural(type)}/${id}/runs`;
  switch (i.code) {
    case 'broken':
      return { text: t('health.broken'), href: `/automation/${plural(type)}/${id}`, tone: 'danger' };
    case 'errors':
      return {
        text: t('health.errors', { count: i.count ?? 1, of: i.of ?? i.count ?? 1, when: i.at ? relative(i.at) : '' }) + (i.text ? ` ${t('health.reason', { text: i.text })}` : ''),
        href: i.run ? `${runs}?run=${encodeURIComponent(i.run)}` : runs,
        tone: 'danger',
      };
    case 'problems_in_runs':
      return { text: t('health.problems_in_runs', { count: i.count ?? 1, of: i.of ?? i.count ?? 1 }), href: runs, tone: 'warn' };
    case 'often':
      return { text: t('health.often', { count: i.count ?? 0 }), href: runs, tone: 'warn' };
    case 'offline':
      return { text: t('health.offline', { name: devName(i.device, i.name) }), href: i.device ? `/device/${i.device}` : undefined, tone: 'warn' };
    case 'quiet':
      return { text: t('health.quiet', { date: i.since ? date(i.since) : '' }), href: runs, tone: 'info' };
    case 'never':
      return { text: t('health.never', { date: i.since ? date(i.since) : '' }), href: runs, tone: 'info' };
    case 'fights': {
      const other = i.with ? nameOf(i.with.type, i.with.id) : '';
      return {
        text: t('health.fights', { other, device: devName(i.device), count: i.count ?? 1, when: i.at ? relative(i.at) : '' }),
        href: i.with && i.with.type !== 'scene' ? `/automation/${plural(i.with.type)}/${i.with.id}` : undefined,
        tone: 'warn',
      };
    }
    // Chat (rules.md, "Rule health"): the document stays as it is; what to do is in the words.
    case 'chat_off':
      return { text: t('health.chat_off'), href: `/automation/${plural(type)}/${id}`, tone: 'warn' };
    case 'not_member':
      return { text: t('health.not_member'), href: `/automation/${plural(type)}/${id}`, tone: 'warn' };
    case 'limit_reached':
      return { text: t('health.limit_reached', { when: i.at ? relative(i.at) : '' }), href: i.run ? `${runs}?run=${encodeURIComponent(i.run)}` : runs, tone: 'warn' };
    case 'starts_itself':
      return { text: t('health.starts_itself', { name: devName(i.device, i.name) }), href: `/automation/${plural(type)}/${id}`, tone: 'warn' };
    case 'calendar_too_large':
      return { text: t('health.calendar_too_large', { name: devName(i.device, i.name) }), href: i.device ? `/calendar/${i.device}` : undefined, tone: 'warn' };
    case 'account_write_needed':
      return { text: t('health.account_write_needed', { name: devName(i.device, i.name) }), href: i.device ? `/calendar/${i.device}` : undefined, tone: 'danger' };
    case 'calendar_steps_stopped':
      return { text: t('health.calendar_steps_stopped'), href: `/automation/${plural(type)}/${id}`, tone: 'danger' };
    case 'calendar_untrusted':
      return { text: t('health.calendar_untrusted', { name: devName(i.device, i.name) }), href: i.device ? `/calendar/${i.device}` : undefined, tone: 'warn' };
    default:
      return { text: i.code, tone: 'info' };
  }
}

export function HealthList({ health }: { health: RuleHealth }) {
  useTopics('devices');
  useEffect(() => void loadAutomationNames(), []);
  return (
    <ul class="health-list">
      {health.documents.map((d) => (
        <li key={`${d.type}/${d.id}`} class="health-doc">
          <Link href={`/automation/${plural(d.type)}/${d.id}`} class="health-name">
            {d.name}
          </Link>
          {!d.enabled && <span class="muted small"> · {t('health.off')}</span>}
          <ul class="health-issues">
            {d.issues.map((i, n) => {
              const l = issueLine(d.type, d.id, i);
              return (
                <li key={n} class={`health-issue tone-${l.tone}`}>
                  <Icon name={l.tone === 'info' ? 'info' : 'warn'} size={14} />
                  {l.href ? <Link href={l.href}>{l.text}</Link> : <span>{l.text}</span>}
                </li>
              );
            })}
          </ul>
        </li>
      ))}
    </ul>
  );
}
