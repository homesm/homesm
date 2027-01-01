// The Energy page's registry (docs/development/ui.md, "Energy"): its tabs,
// each with a route of its own under /energy, and the Overview's cards, in
// the order they stand. A tab or a card is one entry here; the page shell
// (pages/Energy.tsx) draws the tabs that show and gives every tab and card
// one context: the answer of `GET /energy` for the period shown, the period
// and what was asked, whether it holds now, and a way to read it again. A
// tab that is large is a chunk of its own (`lazyPart`), loaded when first
// opened, and an Overview card the page's own chunk does not carry one
// through energy/quiet.tsx (`quietPart`, `cardPart`), with its texts,
// loaded when first shown; a tab with nothing to show for the answer says
// so in `shows` and
// is not listed; a tab of the power now (`now`) has no period above it and
// is given no answer of the period: it draws from the live topic alone.
import type { ComponentType } from 'preact';
import type { EnergyQuery } from '../api/client';
import type { EnergyUse } from '../api/types';
import type { IconName } from '../kit/icons';
import { lazyPart } from '../kit/lazy';
import { panel } from '../state/panel';
import { may } from '../state/system';
import type { Key } from '../text/t';
import { showsEnergy } from '../home/model';
import { devices } from '../state/live';
import { RankedCard, TotalsCard, totalsSayMore, UnmeteredCard } from './overview';
import { cardPart, quietPart } from './quiet';
import type { Period } from './periods';

/** What every tab and card is given. */
export interface EnergyContext {
  /** The answer for the period shown; while it is read again, the one before stays. */
  use: EnergyUse;
  /** The period chosen. */
  period: Period;
  /** What was asked of `GET /energy` for it. */
  query: EnergyQuery;
  /** Whether the period holds now: then it is read again as each hour begins. */
  current: boolean;
  /** Reads it again, the figures kept on screen meanwhile. */
  reload: () => void;
  /** The page is a wall panel's own, on a panel that starts on it (not one shown over another screen). */
  wall: boolean;
}

/** A tab's or a card's component. */
export type EnergyView = ComponentType<{ ctx: EnergyContext }>;

/** What a tab of the power now is given: nothing of the period, whose answer it neither waits for nor shows. */
export interface NowContext {
  /** As `EnergyContext.wall`. */
  wall: boolean;
}

interface TabOf {
  /** The last part of its route, `/energy/<id>`; the Overview's is `/energy`. */
  id: string;
  label: Key;
  icon: IconName;
  /** Whether it is listed for this answer; always when left out. */
  shows?: (use: EnergyUse) => boolean;
  /** Listed on a wall panel too: its route must be one the panel lets through (shell/Panel.tsx). */
  panel?: boolean;
}

/** A tab of the period's figures, or (`now`) one of the power now, with no period above it and no answer of the period. */
export type EnergyTab = TabOf & ({ now?: false; component: EnergyView } | { now: true; component: ComponentType<{ ctx: NowContext }> });

export interface OverviewCard {
  id: string;
  /** Where it stands among the cards, the lowest first. */
  order: number;
  /** Whether it shows; always when left out. */
  shows?: (ctx: EnergyContext) => boolean;
  component: EnergyView;
}

/** The Overview's cards, in their order: the headline (4), the questions (5), the week or month in words (6), the totals
 *  (10), where it went (12), what it cost (15), the budget (17), what costs the most (20), always on (22), tonight's plan
 *  (25), the devices with no meter (30), the alerts (35), the power-down hour (37) and the power hunt (40). */
export const CARDS: OverviewCard[] = [
  // Today against a usual day of its weekday (pages/energy/Headline.tsx), while the period shown holds today.
  { id: 'headline', order: 4, shows: (c) => c.current, component: cardPart(() => import('../pages/energy/Headline').then((m) => m.HeadlineCard), { height: 150, failed: 'app.part_failed' }) },
  { id: 'questions', order: 5, shows: () => may('configure'), component: quietPart(() => import('./QuestionsCard').then((m) => m.QuestionsCard)) },
  // The week or the month shown in words, with one's own switches for the weekly line and the monthly letter (pages/energy/Digest.tsx).
  { id: 'digest', order: 6, shows: (c) => c.period === 'week' || c.period === 'month', component: cardPart(() => import('../pages/energy/Digest').then((m) => m.DigestCard), { height: 220, failed: 'app.part_failed' }) },
  // Not where it would only say the headline's two figures again.
  { id: 'totals', order: 10, shows: totalsSayMore, component: TotalsCard },
  { id: 'where', order: 12, component: cardPart(() => import('./where').then((m) => m.WhereCard), { height: 380, wall: 0.6, failed: 'app.part_failed' }) },
  { id: 'costs', order: 15, component: cardPart(() => import('./costs').then((m) => m.CostsCard), { height: 300, failed: 'app.part_failed' }) },
  { id: 'budget', order: 17, component: quietPart(() => import('../pages/energy/Budget').then((m) => m.BudgetCard)) },
  { id: 'ranked', order: 20, component: RankedCard },
  // What the home draws all the time (pages/energy/AlwaysOn.tsx), whatever the period.
  { id: 'always_on', order: 22, shows: () => (devices.value ?? []).some(showsEnergy), component: cardPart(() => import('../pages/energy/AlwaysOn').then((m) => m.AlwaysOnCard), { height: 200, failed: 'app.part_failed' }) },
  { id: 'plan', order: 25, shows: (c) => c.current, component: cardPart(() => import('./plan/PlanCard').then((m) => m.PlanCard), { height: 160, failed: 'energy.plan_failed' }) },
  { id: 'unmetered', order: 30, shows: (c) => c.use.unmetered.length > 0, component: UnmeteredCard },
  // The ready-made alerts (pages/energy/Alerts.tsx), for whoever may see the home's Energy device.
  { id: 'alerts', order: 35, shows: () => (devices.value ?? []).some((d) => d.module === 'energy'), component: cardPart(() => import('../pages/energy/Alerts').then((m) => m.AlertsCard), { height: 200, failed: 'app.part_failed' }) },
  // The household's power-down hour, coming or running, and its last results (pages/energy/PowerDown.tsx), while the
  // period shown holds now: nothing for whoever takes no part.
  { id: 'power_down', order: 37, shows: (c) => c.current, component: quietPart(() => import('../pages/energy/PowerDown').then((m) => m.PowerDownCard)) },
  // The power hunt's parents' card: nothing for anyone who may not lead one, and nothing on a wall panel, which never leads one.
  { id: 'hunt', order: 40, shows: () => !panel.value, component: quietPart(() => import('./hunt/HuntCard').then((m) => m.HuntCard)) },
];

/** The Overview: every card that shows, in its order. */
function Overview({ ctx }: { ctx: EnergyContext }) {
  return (
    <div class="stack">
      {[...CARDS]
        .sort((a, b) => a.order - b.order)
        .filter((c) => !c.shows || c.shows(ctx))
        .map((c) => (
          <c.component key={c.id} ctx={ctx} />
        ))}
    </div>
  );
}

export const OVERVIEW = 'overview';

/** The tabs, in their order. */
export const TABS: EnergyTab[] = [
  { id: OVERVIEW, label: 'energy.tab_overview', icon: 'home', panel: true, component: Overview },
  { id: 'electricity', label: 'energy.tab_electricity', icon: 'bolt', component: lazyPart(() => import('./Electricity').then((m) => m.Electricity)) },
  { id: 'rooms', label: 'energy.tab_rooms', icon: 'room', shows: (use) => use.parts.length > 0 || use.hidden_parts > 0, component: lazyPart(() => import('../pages/energy/Rooms').then((m) => m.RoomsTab)) },
  // Each only while the home has a meter of it the person sees: the answer has it then.
  { id: 'gas', label: 'energy_flow.gas', icon: 'meter', shows: (u) => !!u.media?.gas, component: lazyPart(() => import('./Gas').then((m) => m.Gas)) },
  { id: 'water', label: 'energy_flow.water', icon: 'droplet', shows: (u) => !!u.media?.water, component: lazyPart(() => import('./Water').then((m) => m.Water)) },
  { id: 'now', label: 'energy.tab_now', icon: 'clock', panel: true, now: true, component: lazyPart(() => import('./Now').then((m) => m.Now)) },
];

/** A tab's route. */
export const routeOf = (id: string) => (id === OVERVIEW ? '/energy' : `/energy/${id}`);

/** The tab a route names: `/energy/<id>`, else the Overview (`/energy`, and `/` on a panel that starts on it). */
export const tabOf = (path: string) => /^\/energy\/([a-z0-9_]+)\/?$/.exec(path)?.[1] ?? OVERVIEW;
