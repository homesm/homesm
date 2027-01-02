// The shell: it finds out what this installation is (first run, signed in or
// not), then shows the pages with the navigation around them: a sidebar on a
// desktop, folded to icons or open as the person left it, and a bar at the
// bottom on a phone, each with the menu of this kind of screen, in the
// person's order and without the items it leaves out (state/menu.ts). Every
// page except the home screen is loaded when it is first opened.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { Link, Redirect, Route, Switch, useLocation } from 'wouter-preact';
import { api, ApiError, away, here, isRefusal, openHome, whenRefused, whenUnauthorized } from './api/client';
import type { Session } from './api/types';
import { Avatar } from './kit/avatar';
import { ConfirmHost, Dialog } from './kit/dialog';
import { Icon, type IconName } from './kit/icons';
import { Button, Empty, IconButton, LinkButton, Spinner, cx } from './kit/kit';
import { lazyPage, useChunk } from './kit/lazy';
import { Logo } from './kit/logo';
import { DraftPage, Home, OwnPage, RoomPage } from './home/Home';
import { showsEnergy } from './home/model';
import { ensureScreen } from './home/screen';
import { HomeBar, multihome } from './shell/HomeBar';
import { phoneBar as phoneBarOf } from './shell/bar';
import { DeveloperMark } from './shell/DeveloperMark';
import { SignIn, signInNotice } from './shell/SignIn';
import { Toasts } from './shell/Toasts';
import { connection, devices, onConnectFailed, onEnded, startEvents, stopEvents, update, useTopics } from './state/live';
import { chatBadge, chatShown } from './state/chat';
import { loadNotifications, openCount } from './state/notifications';
import { building, catalogue, demo, loadCatalogue, may, openSystem, readSystem, runs, session, system, told } from './state/system';
import { useActiveFollowed } from './state/presence';
import { panel } from './state/panel';
import { inOrder, loadMenu, menu, menuHides, menuItems, menuOf, screenKind, setOwnMenu } from './state/menu';
import { takeRegion } from './state/region';
import { t } from './text/t';
import { errorText } from './state/errors';
import { toast } from './state/toasts';

type Stage = 'loading' | 'unreachable' | 'setup' | 'signin' | 'app' | 'away_failed';
const stage = signal<Stage>('loading');
/** A restore was started, or a demo starts anew: the core restarts, and the page loads again when it answers. */
export const restarting = signal<false | 'restart' | 'demo'>(false);

/** Waits for the core to go and come back, asking /health once a second, then loads the page again. `anew`: a demo that starts itself anew, and is away already. */
export async function waitForRestart(anew = false) {
  if (restarting.peek()) return;
  restarting.value = anew ? 'demo' : 'restart';
  stopEvents();
  const started = Date.now();
  let wentAway = anew;
  for (;;) {
    await new Promise((r) => setTimeout(r, 1000));
    try {
      await api.health();
      if (wentAway || Date.now() - started > 8000) break;
    } catch {
      wentAway = true;
    }
  }
  const again = demo.peek()?.again;
  if (again) again();
  else location.reload();
}

function Restarting() {
  const anew = restarting.value === 'demo';
  return (
    <div class="center-page center" role="status">
      <Spinner />
      <h1 class="setup-title">{t(anew ? 'start.demo_anew' : 'backup.restarting_title')}</h1>
      {!anew && <p class="muted">{t('backup.restarting')}</p>}
    </div>
  );
}

/** After the first run: the "what next" screen. */
export const justSetUp = signal(false);

/** This machine's own page in the menu, loaded where one is set. */
const useOwnPage = () => useChunk(!!system.value?.own_page, () => import('./shell/OwnPage'));

const DevicePage = lazyPage(() => import('./pages/Device').then((m) => m.DevicePage));
const PlacesPage = lazyPage(() => import('./pages/Places').then((m) => m.PlacesPage));
const RoomLightingPage = lazyPage(() => import('./pages/RoomLighting').then((m) => m.RoomLightingPage));
const ModulesPage = lazyPage(() => import('./pages/Modules').then((m) => m.ModulesPage));
const AddPage = lazyPage(() => import('./pages/add/AddDevice').then((m) => m.AddPage));
const AddHowPage = lazyPage(() => import('./pages/add/AddDevice').then((m) => m.AddHowPage));
const DevicesPage = lazyPage(() => import('./pages/DevicesList').then((m) => m.DevicesPage));
const ListsPage = lazyPage(() => import('./pages/Lists').then((m) => m.ListsPage));
const ListPage = lazyPage(() => import('./pages/Lists').then((m) => m.ListPage));
/** The Calendar tab and one calendar's page (calendar/CalendarTab.tsx). */
const CalendarPage = lazyPage(() => import('./calendar/CalendarTab').then((m) => m.CalendarPage));
const NetworkPage = lazyPage(() => import('./pages/Networks').then((m) => m.NetworkPage));
const KindPage = lazyPage(() => import('./pages/Networks').then((m) => m.KindPage));
const ConnectionPage = lazyPage(() => import('./pages/Connections').then((m) => m.ConnectionPage));
const AutomationPage = lazyPage(() => import('./pages/Automation').then((m) => m.AutomationPage));
const EditorPage = lazyPage(() => import('./editor/rules-editor').then((m) => m.EditorPage));
const RunsPage = lazyPage(() => import('./editor/Runs').then((m) => m.RunsPage));
/** Chat's pages, its own part: the list at /chat, a conversation at /chat/<cv> (chat/Pages.tsx). */
const ChatPage = lazyPage(() => import('./chat/Pages').then((m) => m.ChatPage));
const NotificationsPage = lazyPage(() => import('./pages/Notifications').then((m) => m.NotificationsPage));
const EnergyPage = lazyPage(() => import('./pages/Energy').then((m) => m.EnergyPage));
const RadarPage = lazyPage(() => import('./radar/RadarPage').then((m) => m.RadarPage));
const SettingsPage = lazyPage(() => import('./pages/Settings').then((m) => m.SettingsPage));
const MarketItemPage = lazyPage(() => import('./pages/settings/Marketplace').then((m) => m.MarketItemPage));
const FirstRun = lazyPage(() => import('./shell/FirstRun').then((m) => m.FirstRun));
const WhatNext = lazyPage(() => import('./shell/WhatNext').then((m) => m.WhatNext));
const HomesPage = lazyPage(() => import('./pages/Homes').then((m) => m.HomesPage));
const BuildingPage = lazyPage(() => import('./pages/Building').then((m) => m.BuildingPage));
const DescriptionsPage = lazyPage(() => import('./describe/DescriptionsPage').then((m) => m.DescriptionsPage));
const PanelPage = lazyPage(() => import('./shell/Panel').then((m) => m.Panel));
/** The page that asks what an AI assistant from away may do (`/oauth/authorize?…`). */
const AssistantConsent = lazyPage(() => import('./pages/AssistantConsent').then((m) => m.AssistantConsent));
/** Moving into a flat with an invitation's code (`/move-in?code=…`). */
const MoveInPage = lazyPage(() => import('./shell/MoveIn').then((m) => m.MoveIn));
const PeoplePage = lazyPage(() => import('./people/PeoplePage').then((m) => m.PeoplePage));
const PlanPage = lazyPage(() => import('./plan/PlanPage').then((m) => m.PlanPage));
const PersonPage = lazyPage(() => import('./people/PersonPage').then((m) => m.PersonPage));
const CalendarAppsPage = lazyPage(() => import('./people/CalendarApps').then((m) => m.CalendarAppsPage));
const MapPage = lazyPage(() => import('./people/MapPage').then((m) => m.MapPage));
const GroupPage = lazyPage(() => import('./people/GroupPage').then((m) => m.GroupPage));

let retry: ReturnType<typeof setTimeout> | undefined;
let attempt = 0;

/** Why another home could not be opened. */
const awayError = signal('');

/** What the start needs, asked for at once as the page opens and not one after another. */
interface Asked {
  system: ReturnType<typeof api.system>;
  session: ReturnType<typeof api.session>;
  menu: ReturnType<typeof api.menu>;
}
let asked: Asked | undefined;

/**
 * Asks for what the start needs while the texts are read (main.tsx): the system, the session, the catalogue and the
 * menu, for the first `boot` alone. An answer the start has no use for (no home yet, nobody signed in, a refused
 * person) is dropped in silence. Another home shown here asks for its own after this home's session, in `boot`.
 */
export function askAhead() {
  if (here || away) return;
  asked = { system: api.system(), session: api.session(), menu: api.menu(true) };
  for (const x of [...Object.values(asked), loadCatalogue()]) (x as Promise<unknown>).catch(() => undefined);
}

export async function boot() {
  clearTimeout(retry);
  const ahead = asked;
  asked = undefined;
  if (here) {
    // Another home of this installation: one the person may no longer open
    // (it was removed, or their rights changed) gives way to their own.
    try {
      await api.session();
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) return openHome(null, '/');
    }
  }
  if (away) {
    // Another home is shown through this core: this home's own session first.
    let mine: Session;
    try {
      mine = await api.ownSession();
    } catch {
      openHome(null);
      return;
    }
    try {
      await openSystem(await api.system());
      session.value = await api.session();
      await enter(undefined, mine);
    } catch (e) {
      awayError.value = errorText(e);
      stage.value = 'away_failed';
    }
    return;
  }
  try {
    const s = await (ahead?.system ?? api.system());
    await openSystem(s);
    attempt = 0;
    if (s.setup_needed) {
      stage.value = 'setup';
      return;
    }
    try {
      // What is asked for only now passes a demo's door, which tells it.
      session.value = ahead ? told(await ahead.session) : await api.session();
      await enter(ahead?.menu.then(told));
    } catch (e) {
      if (isRefusal(e)) {
        // Outside the person's hours, or away from home: the sign-in page
        // says why; the session is kept for when they may come in again.
        signInNotice.value = errorText(e);
        stage.value = 'signin';
      } else if (e instanceof ApiError && (e.status === 401 || e.code === 'unauthorized')) stage.value = 'signin';
      else throw e;
    }
  } catch (e) {
    // Only a demo that is being made anew answers so here.
    if (e instanceof ApiError && e.code === 'service_unavailable') return void waitForRestart(true);
    stage.value = 'unreachable';
    retry = setTimeout(boot, Math.min(15000, 1000 * 2 ** attempt++));
  }
}

/** Whose the page is: their screen, menu and lists are kept in its memory. */
let reader: string | undefined;

/** Loads the page again when another person than the one it is has signed in, so that they meet nothing of the other's and save nothing over their own; answers whether it does. */
export function anotherPerson(): boolean {
  const who = session.peek()?.person.id;
  if (reader && reader !== who) {
    stage.value = 'loading';
    location.reload();
    return true;
  }
  reader = who;
  return false;
}

/** Signed in: read the catalogue and the menu while the event connection opens, then show the home. `mine`: the person's session in this home, where another is shown. */
export async function enter(menuAsked?: Asked['menu'], mine = session.peek()) {
  if (anotherPerson()) return;
  const from = stage.peek();
  startEvents();
  // The menu with the catalogue, so that the first screen shows it as the person left it.
  const menuRead = loadMenu(menuAsked);
  // Their language and their way of writing times and numbers too.
  const regionRead = mine && takeRegion(mine);
  try {
    await loadCatalogue();
  } catch {
    /* names fall back to ids; the catalogue is read again on the next start */
  }
  await menuRead;
  await regionRead;
  // The connection said meanwhile that their session ended, or that they may not come in now: that page shows.
  if (!session.peek() || stage.peek() !== from) return;
  // A person who lets their own phone say where they are: this browser sends
  // its place while the page is open, once it was allowed (docs/maps.md).
  // Never in a demo, where the person is one of the story's.
  if (session.value?.own_location && !demo.value) void import('./state/own-location').then((m) => m.follow());
  void loadNotifications();
  stage.value = 'app';
  // The home screen's layers say how the whole app looks, whatever page opens first (state/look.ts).
  if (!panel.peek()?.id) ensureScreen();
}

export async function signOut() {
  // Nobody signs in to a demo, so nobody signs out of it.
  if (demo.peek()) return;
  try {
    await api.signOut();
  } catch {
    /* signed out locally either way */
  }
  stopEvents();
  session.value = null;
  stage.value = 'signin';
}

whenUnauthorized(() => {
  // While another home is shown, a 401 is this home's own session ending: sign in here again.
  if (away) return openHome(null);
  if (stage.peek() !== 'app') return;
  stopEvents();
  session.value = null;
  stage.value = 'signin';
});

/** Whether someone is in the home, or on their way in (`enter`). */
const inside = () => stage.peek() === 'app' || !!session.peek();

/** The person may not use the home now (their hours ended, or they are away): the sign-in page says why. */
function refusedNow(e: ApiError) {
  if (!inside()) return;
  stopEvents();
  session.value = null;
  signInNotice.value = errorText(e);
  stage.value = 'signin';
}
whenRefused(refusedNow);
onEnded((error) => {
  const code = error?.code;
  if (code === 'outside_hours' || code === 'home_network_only') refusedNow(new ApiError(403, code, undefined, error?.message, undefined, undefined, error?.opens));
  else if (inside()) {
    stopEvents();
    session.value = null;
    stage.value = 'signin';
  }
});

onConnectFailed(async () => {
  // The socket would not open: check whether the session ended.
  try {
    await api.session();
  } catch (e) {
    if (e instanceof ApiError && e.status === 401) {
      stopEvents();
      session.value = null;
      stage.value = 'signin';
    } else if (away && e instanceof ApiError && (e.code === 'link_withdrawn' || e.code === 'home_unreachable' || e.code === 'multihome_off')) {
      // The other home went away, or withdrew the link.
      stopEvents();
      awayError.value = errorText(e);
      stage.value = 'away_failed';
    } else if (demo.peek() && e instanceof ApiError && e.status > 501) void waitForRestart(true);
  }
});

interface NavItem {
  /** Shown only when this holds: it may read the person's own session (their Multihome, their chat, their rights). */
  when?: () => boolean;
  /**
   * Listed in Settings › Menu's "Who sees what" only when this holds: what the home can have, never
   * anyone's session or rights, so that an administrator sees every item someone's menu may have.
   */
  inHome?: () => boolean;
  href: string;
  icon: IconName;
  label: () => string;
  short?: () => string;
  badge?: () => number;
  match: (path: string) => boolean;
  need?: 'configure' | 'administer';
}

/** The main menu in the standard order: a person's order puts an item it does not name right after the one before it here. */
const NAV: NavItem[] = [
  { href: '/homes', icon: 'grid', label: () => t('nav.homes'), match: (p) => p.startsWith('/homes'), when: multihome },
  { href: '/', icon: 'home', label: () => t('nav.home'), match: (p) => p === '/' || p.startsWith('/room') || p.startsWith('/device/') || p.startsWith('/page') },
  { href: '/lists', icon: 'checklist', label: () => t('nav.lists'), match: (p) => p.startsWith('/lists') },
  { href: '/calendar', icon: 'calendar', label: () => t('nav.calendar'), match: (p) => p.startsWith('/calendar') },
  { href: '/plan', icon: 'plan', label: () => t('nav.plan'), match: (p) => p.startsWith('/plan') },
  // For whoever sees a device with an energy figure: one that counts energy, measures power or could be estimated.
  { href: '/energy', icon: 'meter', label: () => t('nav.energy'), match: (p) => p.startsWith('/energy'), when: () => !!devices.value?.some(showsEnergy) },
  { href: '/places', icon: 'room', label: () => t('nav.rooms'), match: (p) => p.startsWith('/places'), need: 'configure' },
  { href: '/automation', icon: 'bolt', label: () => t('nav.automation'), short: () => t('nav.automation_short'), match: (p) => p.startsWith('/automation') },
  { href: '/devices', icon: 'plug', label: () => t('nav.devices'), match: (p) => p.startsWith('/devices') || p.startsWith('/add'), need: 'configure' },
  // For a person who has chat, Chat stands in the place of Notifications, there and on the phone's bar; their notifications are its row Home.
  { href: '/notifications', icon: 'bell', label: () => t('nav.notifications'), short: () => t('nav.notifications_short'), badge: () => openCount.value, match: (p) => p.startsWith('/notifications'), when: () => !chatShown.value },
  { href: '/chat', icon: 'chat', label: () => t('nav.chat'), badge: () => chatBadge.value, match: (p) => p.startsWith('/chat'), when: () => chatShown.value, inHome: () => !!system.value?.chat },
  { href: '/people', icon: 'users', label: () => t('nav.people'), match: (p) => p.startsWith('/people') },
  { href: '/building', icon: 'grid', label: () => t('nav.building'), match: (p) => p.startsWith('/building'), when: () => building.value && runs('see'), inHome: () => building.value },
  { href: '/settings', icon: 'sliders', label: () => t('nav.settings'), match: (p) => p.startsWith('/settings') },
];

/** A menu item's id, as the person's menu and presets name it: `home`, `plan`, `settings`, `chat`. */
export const navId = (n: NavItem) => n.href.slice(1) || 'home';
/** Always in the menu, so that everyone finds their menu. */
const ALWAYS = 'settings';
/** Whether this person may use the item here: their rights and its condition. */
const mayShow = (n: NavItem) => (!n.need || may(n.need)) && (!n.when || n.when());
/** Whether this home can have the item, whoever looks: Chat only with chat on in the home, Building only in a building, every other always. */
const inHome = (n: NavItem) => !n.inHome || n.inHome();
menuItems.value = NAV.map((n) => ({ id: navId(n), icon: n.icon, label: n.label, shown: () => mayShow(n), here: () => inHome(n) }));

/**
 * The main menu's items as they show now, in this screen's menu's order
 * (state/menu.ts): what the person may use, without what administrators
 * leave out or the person hides here.
 */
export function navShown() {
  const at = inOrder(NAV.map(navId), menuOf(screenKind.value)?.order);
  return NAV.filter((n) => mayShow(n) && (navId(n) === ALWAYS || !menuHides(navId(n)))).sort((a, b) => at.indexOf(navId(a)) - at.indexOf(navId(b)));
}

/** A phone's bar (shell/bar.ts): the first four in the person's order for this screen when they have one, else four by their rights. */
export const phoneBar = (items: NavItem[]) => phoneBarOf(items.map((n) => ({ ...n, id: navId(n) })), may('configure'), !!menuOf(screenKind.value)?.order?.length);

/** Folds the sidebar to icons or opens it, and keeps it so for the next start. */
async function fold() {
  const m = menu.peek();
  if (!m) return;
  try {
    await setOwnMenu({ folded: !m.folded });
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}

export function Nav() {
  const [path] = useLocation();
  useTopics('menu', !away && 'region');
  const items = navShown();
  const own = useOwnPage();
  const folded = !!menu.value?.folded;
  const s = system.value;
  return (
    <>
      <nav class="sidebar" aria-label={t('nav.label')}>
        <Link href="/" class="brand">
          <Logo />
          {path.startsWith('/homes') ? (
            // The Homes page is above every home: the person's homes, not one of them.
            <span class="brand-text">
              <span class="brand-name">{t('homes.yours')}</span>
              <span class="brand-sub">{session.value?.person.name}</span>
            </span>
          ) : (
            <span class="brand-text">
              <span class="brand-name">{s?.name || t('app.name')}</span>
              <span class="brand-sub">{t('app.name')}</span>
            </span>
          )}
        </Link>
        <ul class="nav-list">
          {items.map((n) => (
            <li key={n.href}>
              <Link href={n.href} class={cx('nav-link', n.match(path) && 'is-on')} aria-current={n.match(path) ? 'page' : undefined} title={folded ? n.label() : undefined} aria-label={folded ? n.label() : undefined}>
                <Icon name={n.icon} />
                <span class="nav-label">{n.label()}</span>
                {n.badge && n.badge() > 0 && <span class="nav-badge num">{n.badge()}</span>}
              </Link>
            </li>
          ))}
          {own && <own.OwnPage folded={folded} />}
        </ul>
        <div class="sidebar-foot">
          {session.value && (
            <Link href={`/people/${session.value.person.id}`} class={cx('sidebar-me', path === `/people/${session.value.person.id}` && 'is-on')} title={folded ? session.value.person.name : t('nav.me')}>
              <Avatar id={session.value.person.id} name={session.value.person.name} colour={session.value.person.colour} size="sm" />
              <span class="sidebar-me-name">{session.value.person.name}</span>
            </Link>
          )}
          {menu.value && (
            <button type="button" class="sidebar-fold" onClick={() => void fold()} aria-expanded={!folded} title={folded ? t('menu.unfold') : t('menu.fold')}>
              <Icon name={folded ? 'right' : 'left'} />
              <span class="nav-label">{folded ? t('menu.unfold') : t('menu.fold')}</span>
            </button>
          )}
        </div>
      </nav>
      <BottomNav items={items} path={path} />
    </>
  );
}

export function BottomNav({ items, path }: { items: NavItem[]; path: string }) {
  const [open, setOpen] = useState(false);
  const { bar, more } = phoneBar(items);
  const own = useOwnPage();
  const moreOn = more.some((n) => n.match(path));
  const moreBadge = more.reduce((a, n) => a + (n.badge?.() ?? 0), 0);
  return (
    <nav class="bottom-nav" aria-label={t('nav.label')}>
      {bar.map((n) => (
        <Link href={n.href} key={n.href} class={cx('bottom-link', n.match(path) && 'is-on')} aria-current={n.match(path) ? 'page' : undefined}>
          <span class="bottom-icon">
            <Icon name={n.icon} size={22} />
            {n.badge && n.badge() > 0 && <span class="nav-badge num">{n.badge()}</span>}
          </span>
          <span class="bottom-label">{(n.short ?? n.label)()}</span>
        </Link>
      ))}
      {more.length > 0 && (
        <button type="button" class={cx('bottom-link', moreOn && 'is-on')} aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(true)}>
          <span class="bottom-icon">
            <Icon name="more" size={22} />
            {moreBadge > 0 && <span class="nav-badge num">{moreBadge}</span>}
          </span>
          <span class="bottom-label">{t('nav.more')}</span>
        </button>
      )}
      <Dialog open={open} onClose={() => setOpen(false)} title={t('nav.more')}>
        <div class="more-nav">
          {more.map((n) => (
            <Link key={n.href} href={n.href} class={cx('row', 'row-link', n.match(path) && 'is-on')} aria-current={n.match(path) ? 'page' : undefined} onClick={() => setOpen(false)}>
              <span class="row-icon">
                <Icon name={n.icon} size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{n.label()}</span>
              </span>
              {n.badge && n.badge() > 0 && <span class="nav-badge num">{n.badge()}</span>}
              <Icon name="right" size={16} class="row-chevron" />
            </Link>
          ))}
          {own && <own.OwnPage onClick={() => setOpen(false)} />}
        </div>
      </Dialog>
    </nav>
  );
}

/** The build of HomeSM an administrator put off in this browser ("Later"): its notice stays away until another build is offered. */
const LATER_KEY = 'homesm.update.later';
const updateLater = signal<string | null>(null);
try {
  updateLater.value = localStorage.getItem(LATER_KEY);
} catch {
  /* storage may be off */
}

/** The failed update (its `last.at`) that this browser has shown: on Settings › Updates, or in its notice, which was then closed. */
const SEEN_KEY = 'homesm.update.seen';
const updateSeen = signal<string | null>(null);
try {
  updateSeen.value = localStorage.getItem(SEEN_KEY);
} catch {
  /* storage may be off */
}

/**
 * HomeSM's own update on every page, for an administrator of the installation; Settings › Updates says the rest.
 * An update that failed is said until that page showed it or the notice is closed; otherwise "Version X of HomeSM
 * is available", until it is installed or put off.
 */
function UpdateBanner() {
  const [path] = useLocation();
  const u = update.value;
  const there = path === '/settings/updates';
  const failed = u?.last?.outcome === 'failed' && !u.install ? u.last : undefined;
  const keep = (key: string, to: typeof updateSeen, value: string) => {
    to.value = value;
    try {
      localStorage.setItem(key, value);
    } catch {
      /* storage may be off */
    }
  };
  const failedAt = failed?.at;
  useEffect(() => {
    if (there && failedAt) keep(SEEN_KEY, updateSeen, failedAt);
  }, [there, failedAt]);
  if (!u || !runs('administer') || there) return null;
  const named = (r: { version: string; build: string }) => (r.version === u.installed.version ? `${r.version} (${r.build.slice(0, 7)})` : r.version);
  if (failed && updateSeen.value !== failed.at)
    return (
      <div class="banner tone-warn" role="status">
        <Icon name="info" size={18} />
        <span>{t('banner.update_failed', { version: named(failed) })}</span>
        <LinkButton size="sm" href="/settings/updates">
          {t('banner.update_see')}
        </LinkButton>
        <IconButton icon="x" size="sm" label={t('common.close')} onClick={() => keep(SEEN_KEY, updateSeen, failed.at)} />
      </div>
    );
  const a = u.available;
  if (!a || u.install || updateLater.value === a.build) return null;
  return (
    <div class="banner tone-info" role="status">
      <Icon name="arrowup" size={18} />
      <span>{t('banner.update', { version: named(a) })}</span>
      <LinkButton size="sm" href="/settings/updates">
        {t('banner.update_see')}
      </LinkButton>
      <IconButton icon="x" size="sm" label={t('banner.update_later')} onClick={() => keep(LATER_KEY, updateLater, a.build)} />
    </div>
  );
}

function Banners() {
  const s = system.value;
  const c = connection.value;
  return (
    <>
      {demo.value && <demo.value.Banner />}
      {s?.safe_mode && (
        <div class="banner tone-warn" role="status">
          <Icon name="shield" size={18} />
          <span>{t('banner.safe_mode')}</span>
          {may('administer') && (
            <Button
              size="sm"
              onClick={async () => {
                try {
                  await api.safeMode(false);
                  toast({ tone: 'info', text: t('settings.safe_mode_leaving') });
                } catch (e) {
                  toast({ tone: 'warn', text: errorText(e) });
                }
              }}
            >
              {t('banner.leave_safe_mode')}
            </Button>
          )}
        </div>
      )}
      <DeveloperMark />
      <UpdateBanner />
      {(c === 'closed' || c === 'connecting') && <ReconnectBanner />}
    </>
  );
}

const showReconnect = signal(false);
let reconnectTimer: ReturnType<typeof setTimeout> | undefined;
function ReconnectBanner() {
  useEffect(() => {
    reconnectTimer = setTimeout(() => (showReconnect.value = true), 2500);
    return () => {
      clearTimeout(reconnectTimer);
      showReconnect.value = false;
    };
  }, []);
  if (!showReconnect.value) return null;
  return (
    <div class="banner tone-neutral" role="status">
      <Spinner />
      <span>{t('banner.reconnecting')}</span>
    </div>
  );
}

/** `/notifications`: for a person who has chat, their notifications are the row Home (also a browser notification's click and old links). */
export function NotificationsRoute() {
  return chatShown.value ? <Redirect to="/chat/notifications" replace /> : <NotificationsPage />;
}

function NotFound() {
  return (
    <div class="page">
      <Empty icon="search" title={t('page.not_found')} action={<LinkButton href="/">{t('nav.home')}</LinkButton>} />
    </div>
  );
}

/** A page's tablist shows another tab's route (pages/Energy.tsx): set just before it moves, so that the shell leaves the focus on the tab and the page where it is, that once. */
export const tabMove = { now: false };

export function Shell() {
  // The devices, which the menu reads (Energy for whoever sees a device with an energy figure), on every page.
  // With devices shown from other homes, the modules say those homes' names and whether they answer.
  // An administrator of the installation also hears of HomeSM's own update, for the notice.
  useTopics('system', 'operations', 'devices', (devices.value ?? []).some((d) => d.module === 'homes') && 'modules', runs('administer') && 'update');
  useActiveFollowed();
  const [path] = useLocation();
  useEffect(() => {
    if (tabMove.now) return void (tabMove.now = false);
    document.getElementById('main')?.focus({ preventScroll: true });
    window.scrollTo(0, 0);
  }, [path]);
  return (
    <div class={cx('shell', menu.value?.folded && 'is-folded')}>
      <a href="#main" class="skip-link">
        {t('app.skip')}
      </a>
      <Nav />
      <main id="main" class="main" tabIndex={-1}>
        <HomeBar />
        <Banners />
        <Switch>
          <Route path="/homes" component={HomesPage} />
          <Route path="/building" component={BuildingPage} />
          <Route path="/move-in">{() => <MoveInPage />}</Route>
          <Route path="/" component={Home} />
          <Route path="/room/:id" component={RoomPage} />
          <Route path="/room/:id/lighting" component={RoomLightingPage} />
          <Route path="/page/:id" component={OwnPage} />
          <Route path="/page-draft/:id" component={DraftPage} />
          <Route path="/device/:id" component={DevicePage} />
          <Route path="/places" component={PlacesPage} />
          <Route path="/add" component={AddPage} />
          <Route path="/add/descriptions" component={DescriptionsPage} />
          <Route path="/add/:how" component={AddHowPage} />
          <Route path="/devices" component={DevicesPage} />
          <Route path="/lists" component={ListsPage} />
          <Route path="/lists/:id" component={ListPage} />
          <Route path="/calendar" component={CalendarPage} />
          <Route path="/calendar/:id" component={CalendarPage} />
          {/* Networks are in Settings › Networks; this machine's connections in Settings › Connection. */}
          <Route path="/networks">
            <Redirect to="/settings/networks" replace />
          </Route>
          <Route path="/networks/machine">
            <Redirect to="/settings/connection" replace />
          </Route>
          <Route path="/networks/machine/:name">{(p: { name: string }) => <Redirect to={`/settings/connection/${p.name}`} replace />}</Route>
          <Route path="/networks/:kind">{(p: { kind: string }) => <Redirect to={`/settings/networks/${p.kind}`} replace />}</Route>
          <Route path="/networks/:module/:id">{(p: { module: string; id: string }) => <Redirect to={`/settings/networks/${p.module}/${p.id}`} replace />}</Route>
          <Route path="/settings/networks/:kind" component={KindPage} />
          <Route path="/settings/networks/:module/:id" component={NetworkPage} />
          <Route path="/modules" component={ModulesPage} />
          <Route path="/automation" component={AutomationPage} />
          <Route path="/automation/:type" component={AutomationPage} />
          <Route path="/automation/:type/new" component={EditorPage} />
          <Route path="/automation/:type/:id/runs" component={RunsPage} />
          <Route path="/automation/:type/:id" component={EditorPage} />
          <Route path="/notifications" component={NotificationsRoute} />
          <Route path="/chat" component={ChatPage} />
          <Route path="/chat/notifications" component={ChatPage} />
          <Route path="/chat/:cv" component={ChatPage} />
          <Route path="/energy" component={EnergyPage} />
          <Route path="/energy/:tab" component={EnergyPage} />
          <Route path="/radar" component={RadarPage} />
          <Route path="/plan" component={PlanPage} />
          <Route path="/people" component={PeoplePage} />
          <Route path="/people/map" component={MapPage} />
          <Route path="/people/groups/:id" component={GroupPage} />
          <Route path="/people/:id" component={PersonPage} />
          <Route path="/people/:id/calendar-apps" component={CalendarAppsPage} />
          <Route path="/settings" component={SettingsPage} />
          <Route path="/settings/connection/:name" component={ConnectionPage} />
          <Route path="/settings/marketplace/:publisher/:name" component={MarketItemPage} />
          <Route path="/settings/:section" component={SettingsPage} />
          <Route component={NotFound} />
        </Switch>
      </main>
      {demo.value && <demo.value.TourHere />}
      <Toasts />
      <ConfirmHost />
    </div>
  );
}

/** Another home could not be opened: why, and the way back. */
function AwayFailed() {
  return (
    <div class="center-page">
      <Empty icon="wifi" title={t('homes.open_failed', { name: away?.name ?? '' })} action={<Button onClick={() => openHome(null)}>{t('homes.back_home')}</Button>}>
        {awayError.value}
      </Empty>
    </div>
  );
}

function Unreachable() {
  return (
    <div class="center-page">
      <Empty icon="wifi" title={t('start.unreachable_title')} action={<Button onClick={boot}>{t('common.try_again')}</Button>}>
        {t('start.unreachable')}
      </Empty>
    </div>
  );
}

export function App() {
  useEffect(() => void boot(), []);
  const s = stage.value;
  void catalogue.value;
  if (restarting.value) return <Restarting />;
  if (s === 'loading')
    return (
      <div class="center-page" aria-busy="true">
        <Logo />
        <p class="muted">{t('start.loading')}</p>
      </div>
    );
  if (s === 'unreachable') return <Unreachable />;
  if (s === 'away_failed') return <AwayFailed />;
  if (s === 'setup') return <FirstRun onDone={async () => { justSetUp.value = true; await readSystem(); await enter(); }} />;
  // An assistant that connects from away sent the browser here: the page signs the person in and asks them.
  if (location.pathname === '/oauth/authorize' && (s === 'signin' || s === 'app')) return <AssistantConsent />;
  if (s === 'signin') return location.pathname === '/move-in' ? <MoveInPage onDone={enter} /> : <SignIn onDone={enter} />;
  if (justSetUp.value) return <WhatNext onDone={() => (justSetUp.value = false)} />;
  if (panel.value) return <PanelPage />;
  return <Shell />;
}
