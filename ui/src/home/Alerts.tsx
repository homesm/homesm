// The alerts strip, a chunk loaded once something is wrong (Status.tsx
// decides): above the home's status line, an Alert for an alarm going off,
// water, smoke or carbon monoxide found; a Warning for a device not heard
// for 10 minutes that does not answer (with since when it was last heard),
// one that left its network (since when), low batteries, modules that
// stopped, an app the home stopped because the marketplace withdrew or
// blocks it among them, and, for someone who may configure the home, rules and routines
// that keep failing (rule health: one that no longer checks, or most of
// whose last runs, two at least, ended in an error or with problems; read
// once, and again, at most once a minute, when a run ends in an error, a
// failing one runs again or a document is saved), and the home's ready-made energy alerts active now
// that reach the person (`GET /energy/alerts`, read when the Energy device's count of them changes),
// each opening the Energy page. Each item opens what it is about: one device's page or
// a sheet of the devices, the modules, the stopped app's page in the
// marketplace, the rule's runs or the rules.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api, request } from '../api/client';
import type { EnergyAlerts, RuleHealth } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { itemPage } from '../pages/settings/MarketLabel';
import { cx } from '../kit/kit';
import { devices, onTopic, useTopics } from '../state/live';
import { may } from '../state/system';
import { list, sinceWhen } from '../text/format';
import { moduleName, partName } from '../text/names';
import { t } from '../text/t';
import { alerts, useCounted, type Counted } from './Status';

// ---- rules that keep failing (rule health), for someone who may configure the home ----

type HealthDoc = RuleHealth['documents'][number];
const health = signal<RuleHealth | null>(null);
/** Rule health is read again at most this often, when a run ends in an error. */
const HEALTH_GAP = 60_000;
let healthAt = 0;
let healthTimer: ReturnType<typeof setTimeout> | undefined;

function readHealth() {
  const wait = healthAt + HEALTH_GAP - Date.now();
  if (wait > 0) {
    healthTimer ??= setTimeout(() => {
      healthTimer = undefined;
      readHealth();
    }, wait);
    return;
  }
  healthAt = Date.now();
  api.ruleHealth().then(
    (h) => (health.value = h),
    () => undefined,
  );
}

/** A rule or routine that keeps failing: it no longer checks, or most of its last runs (two at least) ended in an error or with problems. A rule turned off is not. */
function failing(d: HealthDoc): boolean {
  if (!d.enabled) return false;
  const bad = d.issues.filter((i) => i.code === 'errors' || i.code === 'problems_in_runs');
  const count = bad.reduce((n, i) => n + (i.count ?? 0), 0);
  const of = Math.max(0, ...bad.map((i) => i.of ?? 0));
  return d.issues.some((i) => i.code === 'broken') || (count >= 2 && count * 2 >= of);
}

/** A message of the topic `rules`: a run that starts or ends, or a document saved. */
type RuleNews = { id?: string; result?: string; ended?: string; started?: string };

/** Rule health while the strip is shown: read once, and again (at most once a minute) when a run ends in an error, a failing one runs again, or a document is saved. */
function useRuleHealth(on: boolean) {
  useTopics(on && 'rules');
  useEffect(() => {
    if (!on) return;
    readHealth();
    return onTopic('rules', (m) => {
      const news = (Array.isArray(m.data) ? m.data : [m.data]) as RuleNews[];
      const known = new Set((health.peek()?.documents ?? []).filter(failing).map((d) => d.id));
      if (news.some((x) => x && !x.started && (!x.ended || x.result === 'error' || x.result === 'finished_with_problems' || known.has(x.id ?? '')))) readHealth();
    });
  }, [on]);
  return on ? (health.value?.documents ?? []).filter(failing) : [];
}

/** The energy alerts active now that reach the person, read again when the Energy device's count of them changes. */
function useEnergyAlerts(count: number): { words: string; key: string }[] {
  const [got, setGot] = useState<EnergyAlerts | null>(null);
  useEffect(() => {
    if (!count) return setGot(null);
    let live = true;
    request<EnergyAlerts>('GET', '/energy/alerts').then(
      (x) => live && setGot(Array.isArray(x?.active) ? x : null),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [count]);
  if (!count || !got) return [];
  const name = (id?: string, part?: string) => {
    const d = devices.value?.find((x) => x.id === id);
    const p = d?.parts.find((x) => x.id === part);
    return d && p ? partName(d, p) : (d?.name ?? '');
  };
  return got.active.map((x) => {
    const kind = got.alerts.find((a) => a.id === x.alert)?.kind;
    const words =
      kind === 'left_on' && x.cause.device
        ? t('glance.energy_left_on', { name: name(x.cause.device, x.cause.part) })
        : kind === 'meter_silent'
          ? t('glance.energy_meter')
          : kind === 'price_above'
            ? t('glance.energy_price')
            : kind === 'far_above_usual'
              ? t('glance.energy_far')
              : t('glance.energy_alert');
    return { words, key: `${x.alert}/${x.since}` };
  });
}

type Level = 'alert' | 'warning';
interface AlertItem {
  key: string;
  level: Level;
  icon: IconName;
  text: string;
  /** Since when, said after it. */
  since?: string;
  href?: string;
  counted?: Counted[];
}

/** One device's page, or a sheet of several. */
const toDevices = (x: Counted[]) => (x.length === 1 ? { href: `/device/${x[0]!.device.id}` } : { counted: x });

/** The alerts strip, above the home's status line: only while something is wrong, the alerts first. */
export function Alerts() {
  const c = useCounted();
  const rules = useRuleHealth(may('configure'));
  const a = alerts.value;
  const energy = useEnergyAlerts(a.energy);
  const names = (x: Counted[]) => list(x.slice(0, 3).map((y) => y.device.name));
  const since = (at: number[], one: boolean) => (at.length ? t(one ? 'glance.since' : 'glance.since_first', { when: sinceWhen(Math.min(...at)) }) : undefined);
  const items: AlertItem[] = [];
  if (a.alarm.length) items.push({ key: 'alarm', level: 'alert', icon: 'siren', text: t('glance.alarm', { names: names(a.alarm) }), ...toDevices(a.alarm) });
  if (a.water.length) items.push({ key: 'water', level: 'alert', icon: 'leak', text: t('home.leak', { names: names(a.water) }), ...toDevices(a.water) });
  if (a.smoke.length) items.push({ key: 'smoke', level: 'alert', icon: 'smoke', text: t('glance.smoke', { names: names(a.smoke) }), ...toDevices(a.smoke) });
  if (a.co.length) items.push({ key: 'co', level: 'alert', icon: 'smoke', text: t('glance.co', { names: names(a.co) }), ...toDevices(a.co) });
  if (a.offline.length) {
    const one = a.offline.length === 1;
    const at = a.offline.flatMap((x) => (a.heard.has(x.device.id) ? [a.heard.get(x.device.id)!] : []));
    items.push({
      key: 'offline',
      level: 'warning',
      icon: 'wifi',
      text: one ? t('glance.offline_one', { name: a.offline[0]!.device.name }) : t('home.offline', { count: a.offline.length }),
      since: since(at, one),
      ...toDevices(a.offline),
    });
  }
  if (a.left.length) {
    const one = a.left.length === 1;
    const at = a.left.map((x) => Date.parse(x.device.left_at ?? '')).filter((x) => !Number.isNaN(x));
    items.push({
      key: 'left',
      level: 'warning',
      icon: 'warn',
      text: one ? t('badge.left_one', { name: a.left[0]!.device.name }) : t('badge.left', { count: a.left.length }),
      since: since(at, one),
      ...toDevices(a.left),
    });
  }
  if (a.battery.length) items.push({ key: 'battery', level: 'warning', icon: 'battery', text: t('home.battery', { count: a.battery.length, names: names(a.battery) }), ...toDevices(a.battery) });
  if (a.stopped.length)
    items.push({ key: 'modules', level: 'warning', icon: 'warn', text: a.stopped.length === 1 ? t('home.module_stopped', { name: moduleName(a.stopped[0]!) }) : t('glance.modules_stopped', { count: a.stopped.length }), href: a.stopped.length === 1 && a.stopped[0]!.app?.stopped ? itemPage(a.stopped[0]!.app.item) : '/modules' });
  for (const x of energy) items.push({ key: `energy:${x.key}`, level: 'warning', icon: 'bolt', text: x.words, href: '/energy' });
  if (rules.length) {
    const r = rules[0]!;
    const kind = (x: HealthDoc) => (x.type === 'routine' ? 'routines' : 'rules');
    const broken = r.issues.some((i) => i.code === 'broken');
    items.push({
      key: 'rules',
      level: 'warning',
      icon: 'bolt',
      text: rules.length === 1 ? t('glance.rule_failing', { name: r.name }) : t('glance.rules_failing', { count: rules.length }),
      href: rules.length === 1 ? `/automation/${kind(r)}/${encodeURIComponent(r.id)}${broken ? '' : '/runs'}` : `/automation/${rules.every((x) => x.type === 'routine') ? 'routines' : 'rules'}`,
    });
  }
  if (!items.length) return null;
  return (
    <section class="alerts-strip" aria-label={t('glance.alerts')}>
      {items.map((x) => {
        const body = (
          <>
            <Icon name={x.icon} size={18} />
            <span class="visually-hidden">{t(x.level === 'alert' ? 'glance.level_alert' : 'glance.level_warning')}: </span>
            <span class="alert-text">{x.text}</span>
            {x.since && <span class="alert-since num">{x.since}</span>}
          </>
        );
        const cls = cx('alert-item', `is-${x.level}`);
        return x.href ? (
          <Link href={x.href} class={cls} key={x.key}>
            {body}
          </Link>
        ) : (
          <button type="button" class={cls} key={x.key} onClick={() => c.show(x.text, x.counted ?? [])}>
            {body}
          </button>
        );
      })}
      {c.sheet()}
    </section>
  );
}
