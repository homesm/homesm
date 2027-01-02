// Screens for others and for panels, in the home screen's editor with more
// options, for an administrator (a chunk of its own, loaded with them):
// "Edit the screen for…" another person, a group, a wall panel or everyone
// (the home's); "Copy from…" another's layout into the one edited, one step
// of Undo; "Use its own layout here", a layout of the edited layer for this
// kind of screen alone (a phone, a wide screen, a wall panel), the same as
// the others until chosen; and ready-made pages built from filter cards: a
// floor, security, energy, batteries. Whose screen it is changes nothing in
// what is offered for it.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../../api/client';
import { panels as panelApi } from '../../api/panels';
import type { Panel, Screen } from '../../api/types';
import { confirm, Dialog } from '../../kit/dialog';
import { Icon, type IconName } from '../../kit/icons';
import { Button, cx } from '../../kit/kit';
import { groupName, groups, loadGroups } from '../../people/groups';
import { errorText } from '../../state/errors';
import { loadPeople, people, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { compare } from '../../text/format';
import { kindName } from '../../text/names';
import { t } from '../../text/t';
import type { Card } from '../cards';
import { devicesByPlace, floorGroups, homePlace, partKind, tilesOf, within } from '../model';
import { asShown, editFor, editingFor, ownLayout, useOwnLayout, viewKind, type Whose } from '../screen';
import { forget, pageAdd, replaceMine } from './ops';
import './reach.css';

/** The home's wall panels, read once the editor asks. */
let panelList: Promise<Panel[]> | null = null;
const loadPanels = (fresh = false) => {
  if (fresh || !panelList) panelList = panelApi.list().catch(() => []);
  return panelList;
};

/** Every screen an administrator may edit for, the edited one marked. */
function useOwners(): { whose: Whose | null; label: string; icon: IconName }[] {
  const [panels, setPanels] = useState<Panel[]>([]);
  useEffect(() => {
    void loadPeople();
    void loadGroups();
    void loadPanels(true).then(setPanels);
  }, []);
  const me = session.value?.person.id;
  return [
    { whose: null, label: t('reach.mine'), icon: 'user' },
    { whose: { kind: 'home' }, label: t('reach.everyone'), icon: 'home' },
    ...[...(people.value ?? [])]
      .filter((p) => p.id !== me)
      .sort((a, b) => compare(a.name, b.name))
      .map((p) => ({ whose: { kind: 'person', id: p.id, name: p.name } as Whose, label: p.name, icon: 'user' as IconName })),
    ...(groups.value ?? []).map((g) => ({ whose: { kind: 'group', id: g.id, name: groupName(g) } as Whose, label: groupName(g), icon: 'users' as IconName })),
    ...panels.map((p) => ({ whose: { kind: 'panel', id: p.id, name: p.name } as Whose, label: p.name, icon: 'monitor' as IconName })),
  ];
}

const same = (a: Whose | null, b: Whose | null) => (a?.kind ?? null) === (b?.kind ?? null) && a?.id === b?.id;

/** Whose screen this is, in a few words: "Bo", "Young ones", "the hallway panel". */
export function whoseName(w: Whose | null): string {
  if (!w) return t('reach.mine');
  if (w.kind === 'home') return t('reach.everyone');
  return w.name ?? w.id;
}

/** A list of screens to choose from, by kind: one's own and everyone's, people, groups, panels. */
function OwnerList({ skip, onPick }: { skip?: Whose | null; onPick: (w: Whose | null) => void }) {
  const owners = useOwners().filter((o) => skip === undefined || !same(o.whose, skip));
  const now = editingFor.value;
  const of = (k: string) => owners.filter((o) => (o.whose?.kind ?? 'mine') === k || (k === 'mine' && o.whose?.kind === 'home'));
  const section = (title: string, list: typeof owners) =>
    list.length > 0 && (
      <section class="reach-section">
        <h3 class="control-title">{title}</h3>
        <div class="reach-list">
          {list.map((o) => (
            <button type="button" class={cx('reach-owner', same(o.whose, now) && 'is-current')} aria-current={same(o.whose, now) ? 'true' : undefined} key={`${o.whose?.kind}:${o.whose?.id ?? ''}`} onClick={() => onPick(o.whose)}>
              <Icon name={o.icon} size={18} />
              <span class="grow">{o.label}</span>
              {same(o.whose, now) && <span class="small muted">{t('reach.now')}</span>}
            </button>
          ))}
        </div>
      </section>
    );
  return (
    <div class="stack">
      {section(t('reach.section_home'), of('mine'))}
      {section(t('reach.section_people'), of('person'))}
      {section(t('reach.section_groups'), of('group'))}
      {section(t('reach.section_panels'), of('panel'))}
      {!owners.some((o) => o.whose?.kind === 'panel') && <p class="small muted">{t('reach.no_panels')}</p>}
    </div>
  );
}

/** Another's layer as it is kept, for "Copy from…". */
async function layerOf(w: Whose | null): Promise<Screen> {
  const me = session.peek()?.person.id ?? '';
  if (!w) return (await api.personScreen(me)).screen;
  if (w.kind === 'home') return api.homeScreen();
  if (w.kind === 'person') return (await api.personScreen(w.id)).screen;
  if (w.kind === 'group') return (await api.groupScreen(w.id)).screen;
  return (await api.panelScreen(w.id)).screen;
}

/** The kind of screen's own layout, named: "Its own layout on phones". */
const kindWords = () => t(`reach.own_${viewKind.value}`);

/** The editor bar's tools for others' screens and this kind of screen's own layout. */
export function ReachTools() {
  const [ask, setAsk] = useState<'for' | 'copy' | null>(null);
  const w = editingFor.value;
  const own = ownLayout.value;
  const close = () => setAsk(null);
  return (
    <div class="reach-row cluster">
      <Button size="sm" variant="quiet" icon="users" onClick={() => setAsk('for')} aria-haspopup="dialog">
        {t('reach.for', { name: whoseName(w) })}
      </Button>
      <Button size="sm" variant="quiet" icon="copy" onClick={() => setAsk('copy')} aria-haspopup="dialog">
        {t('reach.copy')}
      </Button>
      <button
        type="button"
        class="chip"
        aria-pressed={own}
        title={t('reach.own_hint')}
        onClick={async () => {
          if (own && !(await confirm({ title: t('reach.same_title'), text: t('reach.same_text'), yes: t('reach.same_yes') }))) return;
          forget();
          useOwnLayout(!own);
          if (!own) toast({ tone: 'ok', text: t('reach.own_done') });
        }}
      >
        <Icon name={own ? 'check' : 'x'} size={14} />
        {kindWords()}
      </button>
      {ask === 'for' && (
        <Dialog open size="sm" title={t('reach.for_title')} description={t('reach.for_text')} onClose={close}>
          <OwnerList
            onPick={(x) => {
              close();
              forget();
              void editFor(x);
            }}
          />
        </Dialog>
      )}
      {ask === 'copy' && (
        <Dialog open size="sm" title={t('reach.copy_title')} description={t('reach.copy_text', { name: whoseName(w) })} onClose={close}>
          <OwnerList
            skip={w}
            onPick={async (x) => {
              close();
              try {
                const src = await layerOf(x);
                replaceMine(asShown(src, viewKind.peek()));
                toast({ tone: 'ok', text: t('reach.copied', { name: whoseName(x) }) });
              } catch (e) {
                toast({ tone: 'warn', text: errorText(e) });
              }
            }}
          />
        </Dialog>
      )}
    </div>
  );
}

// ---- ready-made pages ----

const filter = (options: Record<string, unknown>, place?: string): Card => ({ type: 'filter', ...(place ? { place } : {}), options }) as Card;

/** The kinds of device there are in a place now, in the order of their names. */
function kindsIn(place: string): string[] {
  const here = [...within(place)].flatMap((id) => devicesByPlace.value.get(id) ?? []);
  return [...new Set(here.flatMap((d) => tilesOf(d).map((s) => partKind(d, s.part))))].sort((a, b) => compare(kindName(a, true), kindName(b, true)));
}

/**
 * What the home has of these kinds, a filter card each, in this order. No
 * headings between them: the grid fills gaps with smaller cards, so a
 * heading would not stay above its tiles; each tile says what it is.
 */
function byKind(kinds: string[]): Card[] {
  const home = homePlace.value?.id;
  const have = new Set(home ? kindsIn(home) : []);
  return kinds.filter((k) => have.has(k)).map((k) => filter({ kind: k }));
}

interface Ready {
  key: string;
  name: string;
  icon: string;
  says: string;
  cards: () => Card[];
}

function readyPages(): Ready[] {
  const floors = floorGroups.value.filter((g) => g.floor).map((g) => g.floor!);
  return [
    ...floors.map((f) => ({
      key: `floor:${f.id}`,
      name: f.name,
      icon: 'layers',
      says: t('ready.floor_says'),
      cards: () => {
        const kinds = kindsIn(f.id);
        return kinds.length ? kinds.map((k) => filter({ kind: k }, f.id)) : [filter({ state: 'any' }, f.id)];
      },
    })),
    {
      key: 'security',
      name: t('ready.security'),
      icon: 'shield',
      says: t('ready.security_says'),
      cards: () => [filter({ state: 'open' }), ...byKind(['lock', 'alarm', 'siren', 'smoke_sensor', 'leak_sensor', 'camera', 'doorbell', 'garage_door', 'gate'])],
    },
    {
      key: 'energy',
      name: t('ready.energy'),
      icon: 'bolt',
      says: t('ready.energy_says'),
      cards: () => [{ type: 'energy', size: 'full' } as Card, filter({ kind: 'plug', state: 'on' }), ...byKind(['power_meter', 'ev_charger', 'power_grid', 'ups'])],
    },
    {
      key: 'batteries',
      name: t('ready.batteries'),
      icon: 'battery',
      says: t('ready.batteries_says'),
      cards: () => [filter({ state: 'battery' }), filter({ state: 'offline' })],
    },
  ];
}

/** "A ready-made page…" beside "New page": a floor, security, energy, batteries, each built from filter cards that fill themselves. */
export function ReadyPageChip() {
  const [, go] = useLocation();
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" class="chip" onClick={() => setOpen(true)} aria-haspopup="dialog">
        <Icon name="sparkles" size={16} />
        {t('ready.chip')}
      </button>
      {open && (
        <Dialog open size="sm" title={t('ready.title')} description={t('ready.text')} onClose={() => setOpen(false)}>
          <div class="reach-list">
            {readyPages().map((r) => (
              <button
                type="button"
                class="reach-owner"
                key={r.key}
                onClick={() => {
                  setOpen(false);
                  const id = pageAdd(r.name, { icon: r.icon, cards: r.cards() });
                  if (id) go(`/page/${id}`);
                }}
              >
                <Icon name={r.icon as IconName} size={18} />
                <span class="grow">
                  {r.name}
                  <span class="small muted reach-says">{r.says}</span>
                </span>
              </button>
            ))}
          </div>
        </Dialog>
      )}
    </>
  );
}

export { loadPanels };
