// Settings › Menu (A46), for everyone: whether their menu starts folded to
// the side or open; their menu for every screen and, when they give one its
// own, for computers, tablets and phones: the items in their order (a grip
// to drag, pressed and held on touch, with the arrow keys on it; Move up and
// Move down), a switch for each, the items administrators leave out after
// them with why; and whether technical details show, kept with the menu so
// that it follows the person to every browser. For administrators, "Who sees
// what": what everyone's menu leaves out, administrators' too, and what is
// turned on or off for one person, the most specific winning; and the home's
// menu presets: each hides main menu items, Settings sections and home screen
// tools for the groups and people it is given to, everyone in the groups
// inside those too; made, changed and removed in a dialog. What these two
// cards read and could not, the home's people and groups too, is said in the
// card with Try again, never taken for none. None of it is a right: rights
// decide what anyone may do, and a page left out opens from its address.
// Loaded when the section is shown.
import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { Menu, MenuEveryone, MenuForPerson, MenuPreset, MenuScreen, Person } from '../../api/types';
import { confirm, Dialog } from '../../kit/dialog';
import { Icon, type IconName } from '../../kit/icons';
import { Button, Card, IconButton, Row, Segmented, SelectField, Switch, SwitchRow, TextField, cx } from '../../kit/kit';
import { press } from '../../kit/press';
import { Unread } from '../../kit/unread';
import { chainOf, groupName, groups, groupsOfPerson, groupsUnread, loadGroups, useGroups } from '../../people/groups';
import { errorText } from '../../state/errors';
import { type MenuItem, type ScreenKind, inOrder, menu, menuItems, screenKind, setChoice, setOwnMenu, technical } from '../../state/menu';
import { BAR } from '../../shell/bar';
import { isAdmin, loadPeople, people, peopleUnread } from '../../state/system';
import { toast } from '../../state/toasts';
import { compare, list } from '../../text/format';
import { t } from '../../text/t';
import '../../styles/menu.css';

/** A Settings section as the page lists it. */
export type SectionItem = { id: string; icon: IconName };

/** The item that is always shown, so that everyone finds their menu. */
const ALWAYS_MENU = 'settings';
const ALWAYS_SECTION = 'menu';
/** The kinds of screen a person may give a menu of their own, as "Menu for" lists them after Every screen. */
const KINDS: ScreenKind[] = ['desktop', 'tablet', 'phone'];

const warn = (e: unknown) => toast({ tone: 'warn', text: errorText(e) });

function ItemLabel({ n }: { n: MenuItem }) {
  return (
    <span class="menu-item-label">
      <Icon name={n.icon} size={18} />
      {n.label()}
    </span>
  );
}

/** Why administrators leave an item out of the person's menu, in words. */
function outWhy(m: Menu, id: string): string | undefined {
  const x = m.left_out.find((o) => o.id === id);
  if (!x) return undefined;
  if (x.by === 'person') return t('menu.out_person');
  if (x.by === 'everyone') return t('menu.out_everyone');
  return t('menu.by_preset', { preset: m.presets.find((p) => p.id === x.preset)?.name ?? x.preset ?? '' });
}

/** A row being dragged: which, its name, where the pointer is and where among the other rows it would land. */
interface Drag {
  id: string;
  label: string;
  x: number;
  y: number;
  to: number;
}

/**
 * One menu's items, in its order: the items the person may use with a grip, Move up
 * and Move down and a switch; those administrators leave out after them, off and not
 * movable, each with why. For a phone, where More begins.
 */
function OrderList({ m, shown, phone, save }: { m: Menu; shown: MenuScreen; phone: boolean; save: (c: Partial<MenuScreen>) => void }) {
  const ul = useRef<HTMLUListElement>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  // Where the row moved last is now, for a screen reader.
  const [said, setSaid] = useState('');
  const items = menuItems.value;
  // The whole order, every item of the menu in it, as a move sends it.
  const whole = inOrder(
    items.map((n) => n.id),
    shown.order,
  );
  const usable = whole.map((id) => items.find((n) => n.id === id)!).filter((n) => n.shown());
  const isOut = (n: MenuItem) => n.id !== ALWAYS_MENU && m.left_out.some((o) => o.id === n.id);
  const rows = usable.filter((n) => !isOut(n));
  const out = usable.filter(isOut);
  const ids = rows.map((n) => n.id);
  const on = (id: string) => id === ALWAYS_MENU || !shown.hidden.includes(id);

  /**
   * Puts a row at a place among the others and sends the whole order: an item
   * not listed here (not for the person now, or left out) goes with the row
   * before it, those before every row stay first. Says where the row is now.
   */
  const place = (id: string, to: number) => {
    const next = ids.filter((x) => x !== id);
    next.splice(to, 0, id);
    if (next.join() === ids.join()) return;
    const lead: string[] = [];
    const after = new Map<string, string[]>();
    let at: string[] = lead;
    for (const x of whole) {
      if (ids.includes(x)) after.set(x, (at = []));
      else at.push(x);
    }
    save({ order: [...lead, ...next.flatMap((x) => [x, ...after.get(x)!])] });
    setSaid(t('menu.placed', { item: items.find((n) => n.id === id)!.label(), place: to + 1, count: ids.length }));
  };
  /** Focuses a control of a moved row once it is drawn in its new place: moving the row's element takes the focus away. */
  const focusOn = (sel: string) => requestAnimationFrame(() => ul.current?.querySelector<HTMLElement>(sel)?.focus());
  /** Move up (-1) or Move down (1); the focus stays on the button pressed, or goes to the other where the row reached an end and it turned off. */
  const step = (id: string, i: number, d: -1 | 1) => {
    const to = i + d;
    place(id, to);
    const way = (d < 0 ? to === 0 : to === ids.length - 1) ? -d : d;
    focusOn(`[data-move="${way < 0 ? 'up' : 'down'}-${id}"]`);
  };

  /** Where among the other rows a pointer at `y` would put a row: before the first whose middle is below it. */
  const landing = (id: string, y: number) => {
    const others = [...(ul.current?.querySelectorAll<HTMLElement>('[data-row]') ?? [])].filter((el) => el.dataset.row !== id);
    const i = others.findIndex((el) => {
      const r = el.getBoundingClientRect();
      return y < r.top + r.height / 2;
    });
    return i < 0 ? others.length : i;
  };
  const grab = (e: PointerEvent, n: MenuItem) => {
    let d: Drag | null = null;
    press(e, {
      lift: (x, y) => setDrag((d = { id: n.id, label: n.label(), x, y, to: landing(n.id, y) })),
      move: (x, y) => d && setDrag((d = { ...d, x, y, to: landing(n.id, y) })),
      end: (drop) => {
        setDrag(null);
        if (drop && d) place(n.id, d.to);
      },
    });
  };
  const keyMove = (e: KeyboardEvent, id: string) => {
    const i = ids.indexOf(id);
    const to = e.key === 'ArrowUp' ? i - 1 : e.key === 'ArrowDown' ? i + 1 : e.key === 'Home' ? 0 : e.key === 'End' ? ids.length - 1 : -1;
    if (to < 0 || to >= ids.length || to === i) return;
    e.preventDefault();
    place(id, to);
    focusOn(`[data-grip="${id}"]`);
  };
  const toggle = (id: string, v: boolean) => save({ hidden: v ? shown.hidden.filter((x) => x !== id) : [...shown.hidden, id] });

  // A phone's bar holds the first four in an order of the person's when more than five show (shell/bar.ts).
  const showing = rows.filter((n) => on(n.id));
  const more = phone && showing.length > BAR;
  const lastOnBar = more && shown.order.length ? showing[BAR - 2]!.id : null;

  const row = (n: MenuItem, i: number) => {
    const label = n.label();
    return (
      <li key={n.id} class={cx('menu-row', drag?.id === n.id && 'is-dragged')} data-row={n.id}>
        <button type="button" class="menu-grip" data-grip={n.id} aria-label={t('menu.move', { item: label })} onPointerDown={(e) => grab(e, n)} onKeyDown={(e) => keyMove(e, n.id)}>
          <Icon name="grip" size={16} />
        </button>
        <span class="menu-row-text" id={`menu-row-${n.id}`}>
          <ItemLabel n={n} />
        </span>
        <IconButton icon="up" label={t('menu.move_up', { item: label })} disabled={i === 0} data-move={`up-${n.id}`} onClick={() => step(n.id, i, -1)} />
        <IconButton icon="down" label={t('menu.move_down', { item: label })} disabled={i === rows.length - 1} data-move={`down-${n.id}`} onClick={() => step(n.id, i, 1)} />
        <Switch checked={on(n.id)} disabled={n.id === ALWAYS_MENU} labelledBy={`menu-row-${n.id}`} onChange={(v) => toggle(n.id, v)} />
      </li>
    );
  };
  const line = <li key="drop-line" class="menu-drop-line" aria-hidden="true" />;
  const listed = [];
  let k = 0;
  for (const [i, n] of rows.entries()) {
    const dragged = drag?.id === n.id;
    if (drag && !dragged && k === drag.to) listed.push(line);
    listed.push(row(n, i));
    if (!dragged) k++;
    if (n.id === lastOnBar)
      listed.push(
        <li key="under-more" class="menu-under-more">
          {t('menu.under_more')}
        </li>,
      );
  }
  if (drag && drag.to >= k) listed.push(line);

  return (
    <>
      <ul class={cx('menu-order', drag && 'is-dragging')} ref={ul} aria-label={t('menu.order_label')}>
        {listed}
        {out.map((n) => (
          <li key={n.id} class="menu-row is-out">
            <span class="menu-grip-space" aria-hidden="true" />
            <span class="menu-row-text" id={`menu-row-${n.id}`}>
              <ItemLabel n={n} />
              <span class="small muted">{outWhy(m, n.id)}</span>
            </span>
            <Switch checked={false} disabled labelledBy={`menu-row-${n.id}`} onChange={() => undefined} />
          </li>
        ))}
      </ul>
      <p class="visually-hidden" role="status">
        {said}
      </p>
      {more && !shown.order.length && <p class="small muted">{t('menu.under_more_rights')}</p>}
      {shown.order.length > 0 && (
        <div class="cluster">
          <Button size="sm" variant="ghost" icon="undo" onClick={() => save({ order: [] })}>
            {t('menu.standard_order')}
          </Button>
        </div>
      )}
      {drag && (
        <div class="menu-ghost" style={{ left: `${drag.x + 14}px`, top: `${drag.y + 10}px` }} aria-hidden="true">
          <Icon name="grip" size={16} />
          {drag.label}
        </div>
      )}
    </>
  );
}

function OwnCard() {
  const m = menu.value;
  // It opens on Every screen.
  const [kind, setKind] = useState<'all' | ScreenKind>('all');
  if (!m) return null;
  const here = screenKind.value;
  const k = kind === 'all' ? null : kind;
  const own = k ? m.screens[k] : undefined;
  const shown: MenuScreen = own ?? { hidden: m.hidden, order: m.order };
  // Only what changes is sent: every screen's lists, or the kind's own (MenuScreenChoice).
  const save = (c: Partial<MenuScreen>) => void setOwnMenu(k && own ? { screens: { [k]: c } } : c).catch(warn);
  const give = (kind: ScreenKind) => void setOwnMenu({ screens: { [kind]: {} } }).catch(warn);
  const drop = async (kind: ScreenKind) => {
    if (!(await confirm({ title: t(`menu.drop_title_${kind}`), text: t('menu.drop_text'), yes: t('menu.drop_yes') }))) return;
    await setOwnMenu({ screens: { [kind]: null } }).catch(warn);
  };
  const name = (x: 'all' | ScreenKind) => t(`menu.kind_${x}`);
  return (
    <Card title={t('menu.own_title')}>
      <p class="muted small">{t('menu.own_hint')}</p>
      <Segmented
        label={t('menu.starts')}
        value={m.folded ? 'folded' : 'open'}
        onChange={(v) => void setOwnMenu({ folded: v === 'folded' }).catch(warn)}
        options={[
          { value: 'open', label: t('menu.open'), icon: 'list' },
          { value: 'folded', label: t('menu.folded'), icon: 'grid' },
        ]}
      />
      <p class="small muted">{t('menu.starts_hint')}</p>
      <h3 class="menu-sub">{t('menu.for')}</h3>
      <Segmented label={t('menu.for')} value={kind} onChange={setKind} options={(['all', ...KINDS] as const).map((x) => ({ value: x, label: x === here ? t('menu.kind_here', { kind: name(x) }) : name(x) }))} />
      <p class="small muted">{t('menu.for_hint')}</p>
      {k && !own && (
        <div class="menu-kind-none">
          <p>{t(`menu.uses_all_${k}`)}</p>
          <p class="small muted">{t('menu.uses_all_hint')}</p>
          <div class="cluster">
            <Button size="sm" icon="plus" onClick={() => give(k)}>
              {t(`menu.give_${k}`)}
            </Button>
          </div>
        </div>
      )}
      <OrderList m={m} shown={shown} phone={kind === 'phone'} save={save} />
      {k && own && (
        <div class="cluster">
          <Button size="sm" variant="ghost" icon="grid" onClick={() => void drop(k)}>
            {t('menu.drop_kind')}
          </Button>
        </div>
      )}
    </Card>
  );
}

/** The picker's first choice, before each person of the home. */
const EVERYONE = 'everyone';

/** Whether a preset holds for a person: given to them, or to a group they are in, directly or through one inside it; right only while the groups are known. */
const holdsFor = (p: MenuPreset, who: Person) => p.people.includes(who.id) || groupsOfPerson(who).some((g) => chainOf(g.id).some((c) => p.groups.includes(c.id)));

/** The home's groups that could not be read, with Try again. */
const GroupsUnread = ({ why }: { why: unknown }) => <Unread text={t('menu.groups_unread', { why: errorText(why) })} again={() => loadGroups(true)} />;
/** The home's people that could not be read, with Try again. */
const PeopleUnread = ({ why }: { why: unknown }) => <Unread text={t('menu.people_unread', { why: errorText(why) })} again={() => loadPeople(true)} />;

/**
 * Administrators: what everyone's menu leaves out, and what is turned on or
 * off for one person, for the items this home can have, by the home alone and
 * never the administrator's own session: Chat only while chat is on in the
 * home, Building only in a building, every other item always (Homes and
 * Notifications too). A person's switch is on when the item is in their menu;
 * a change that makes it as everyone's setting and their presets give it takes
 * it out of both of their lists, any other puts it in `shown` or `hidden`.
 * A person's switches are drawn only while the settings held are theirs, so
 * none changes the one picked before. Everyone's settings, the person's, the
 * presets and the groups (which tell which presets hold for a person: a
 * person's switches need both, everyone's neither) and the people (whom the
 * picker lists): one that could not be read is said here with why and Try
 * again, which reads that one again, and is never taken for none. The list is
 * busy while what it needs is on its way, and a Try again is busy while the
 * read it started runs. A change that fails is a toast, the switch as it was.
 * One picked who leaves the home gives way to Everyone.
 */
function WhoCard({ presets, presetsWhy, readPresets }: { presets: MenuPreset[] | null; presetsWhy?: string; readPresets: () => Promise<unknown> }) {
  const [who, setWho] = useState(EVERYONE);
  const [everyone, setEveryone] = useState<MenuEveryone | null>(null);
  const [everyoneWhy, setEveryoneWhy] = useState<string>();
  const [person, setPerson] = useState<MenuForPerson | null>(null);
  /** Why a person's settings could not be read, with whose they are: shown only while that person is picked. */
  const [personWhy, setPersonWhy] = useState<{ person: string; why: string } | null>(null);
  /** Each Try again for a person's settings, which reads them again. */
  const [again, setAgain] = useState(0);
  const [busy, setBusy] = useState(false);
  // Who is picked now, for answers that come after another was picked.
  const picked = useRef(who);
  picked.current = who;
  const all = people.value ?? [];
  const p = all.find((x) => x.id === who);
  // One picked who is no longer of the home: nothing of theirs is left to show.
  useEffect(() => {
    if (who !== EVERYONE && people.value && !p) setWho(EVERYONE);
  }, [people.value, who]);
  const readEveryone = () => {
    setEveryoneWhy(undefined);
    return api.menuEveryone().then(setEveryone, (e) => setEveryoneWhy(errorText(e)));
  };
  useEffect(() => void readEveryone(), []);
  /** Shows a person's settings as a change answers them, unless another has been picked since. */
  const changed = (x: MenuForPerson) => x.person === picked.current && setPerson(x);
  // A person's settings, read again when the presets change and on Try again; an answer for one picked before is not shown.
  useEffect(() => {
    let current = true;
    setPerson(null);
    setPersonWhy(null);
    if (who !== EVERYONE)
      api.menuPerson(who).then(
        (x) => current && setPerson(x),
        (e) => current && setPersonWhy({ person: who, why: errorText(e) }),
      );
    return () => {
      current = false;
    };
  }, [who, presets, again]);
  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    try {
      await f();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };
  // Why the picked person's settings could not be read: never of one picked before, nor once a change answered theirs.
  const personFailed = personWhy?.person === who && person?.person !== who ? personWhy.why : undefined;
  const peopleWhy = peopleUnread.value;
  const groupsWhy = groupsUnread.value;
  const groupsKnown = groups.value !== null && !groupsWhy;
  // The list waits while what it needs is on its way: everyone's settings; for a person, theirs (settings held of
  // another are not theirs), the presets and the groups.
  const waiting = (!everyone && !everyoneWhy) || (who !== EVERYONE && ((person?.person !== who && !personFailed) || (!presets && !presetsWhy) || (!groupsKnown && !groupsWhy)));
  // Only the items this home can have, for everyone and for a person alike: neither the session of
  // the administrator looking nor anyone's rights narrow it, as an administrator decides for each
  // person whatever their rights.
  const items = menuItems.value.filter((n) => n.here());
  const rows = () => {
    if (!everyone) return null;
    if (who === EVERYONE)
      return items.map((n) => (
        <SwitchRow
          key={n.id}
          label={<ItemLabel n={n} />}
          checked={n.id === ALWAYS_MENU || !everyone.hidden.includes(n.id)}
          disabled={busy || n.id === ALWAYS_MENU}
          onChange={(v) => void run(async () => setEveryone(await api.putMenuEveryone({ hidden: v ? everyone.hidden.filter((x) => x !== n.id) : [...everyone.hidden, n.id] })))}
        />
      ));
    // Settings held of the one picked before are not drawn under this one's name; without the presets
    // and the groups, which presets hold for them is not known.
    if (!person || person.person !== who || !p || !presets || !groupsKnown) return null;
    const name = p.name;
    const held = presets.filter((x) => holdsFor(x, p));
    /** Whether everyone's setting and the person's presets give them the item. */
    const given = (id: string) => !everyone.hidden.includes(id) && !held.some((x) => x.menu.includes(id));
    const set = (id: string, v: boolean) => {
      const shown = person.shown.filter((x) => x !== id);
      const hidden = person.hidden.filter((x) => x !== id);
      if (v !== given(id)) (v ? shown : hidden).push(id);
      void run(async () => void changed(await api.putMenuPerson(person.person, { shown, hidden })));
    };
    const from = (id: string) => {
      if (person.hidden.includes(id)) return t('menu.src_off', { name });
      if (person.shown.includes(id)) return t('menu.src_on', { name });
      const x = person.left_out.find((o) => o.id === id);
      return x?.by === 'preset' ? t('menu.by_preset', { preset: presets.find((y) => y.id === x.preset)?.name ?? x.preset ?? '' }) : t('menu.src_everyone');
    };
    return (
      <>
        {items.map((n) => (
          <SwitchRow
            key={n.id}
            label={<ItemLabel n={n} />}
            hint={n.id === ALWAYS_MENU ? undefined : from(n.id)}
            checked={n.id === ALWAYS_MENU || !person.left_out.some((o) => o.id === n.id)}
            disabled={busy || n.id === ALWAYS_MENU}
            onChange={(v) => set(n.id, v)}
          />
        ))}
        {(person.shown.length > 0 || person.hidden.length > 0) && (
          <div class="cluster menu-who-back">
            <Button size="sm" variant="ghost" icon="undo" busy={busy} onClick={() => void run(async () => void changed(await api.putMenuPerson(person.person, { shown: [], hidden: [] })))}>
              {t('menu.who_back')}
            </Button>
          </div>
        )}
      </>
    );
  };
  return (
    <Card title={t('menu.who_title')}>
      <p class="muted small">{t('menu.who_intro')}</p>
      <SelectField
        label={t('menu.who_pick')}
        value={who}
        onValue={setWho}
        options={[{ value: EVERYONE, label: t('menu.who_everyone') }, ...[...all].sort((a, b) => compare(a.name, b.name)).map((x) => ({ value: x.id, label: x.name }))]}
      />
      {(who === EVERYONE || p) && <p class="small muted">{p ? t('menu.who_person_hint', { name: p.name }) : t('menu.who_everyone_hint')}</p>}
      {everyoneWhy && <Unread text={t('menu.who_everyone_unread', { why: everyoneWhy })} again={readEveryone} />}
      {peopleWhy && <PeopleUnread why={peopleWhy} />}
      {p && presetsWhy && <Unread text={t('menu.who_presets_unread', { name: p.name, why: presetsWhy })} again={readPresets} />}
      {p && groupsWhy && <Unread text={t('menu.who_groups_unread', { name: p.name, why: errorText(groupsWhy) })} again={() => loadGroups(true)} />}
      {p && personFailed && <Unread text={t('menu.who_person_unread', { name: p.name, why: personFailed })} again={() => setAgain((n) => n + 1)} />}
      <div class="list" aria-busy={waiting}>
        {rows()}
      </div>
    </Card>
  );
}

/** A box for each of a list's items: those ticked are in `on`. */
function Checks({ items, on, set }: { items: { id: string; label: string; icon?: IconName; sub?: string }[]; on: string[]; set: (next: string[]) => void }) {
  return (
    <div class="menu-checks">
      {items.map((x) => (
        <label key={x.id} class="menu-check">
          <input type="checkbox" checked={on.includes(x.id)} onChange={(e) => set((e.target as HTMLInputElement).checked ? [...on, x.id] : on.filter((y) => y !== x.id))} />
          {x.icon && <Icon name={x.icon} size={16} />}
          <span class="row-text">
            <span>{x.label}</span>
            {x.sub && <span class="small muted">{x.sub}</span>}
          </span>
        </label>
      ))}
    </div>
  );
}

function PresetDialog({ preset, sections, onClose }: { preset?: MenuPreset; sections: SectionItem[]; onClose: (changed: boolean) => void }) {
  const [name, setName] = useState(preset?.name ?? '');
  const [hideMenu, setHideMenu] = useState<string[]>(preset?.menu ?? []);
  const [hideSettings, setHideSettings] = useState<string[]>(preset?.settings ?? []);
  const [hideTools, setHideTools] = useState<string[]>(preset?.home_screen ?? []);
  const [inGroups, setInGroups] = useState<string[]>(preset?.groups ?? []);
  const [inPeople, setInPeople] = useState<string[]>(preset?.people ?? []);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const body = { name: name.trim(), menu: hideMenu, settings: hideSettings, home_screen: hideTools as ('edit' | 'more_options')[], groups: inGroups, people: inPeople };
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      if (preset) await api.patchMenuPreset(preset.id, body);
      else await api.addMenuPreset(body);
      onClose(true);
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };
  const remove = async () => {
    if (!preset) return;
    if (!(await confirm({ title: t('menu.remove_title', { preset: preset.name }), text: t('menu.remove_text'), yes: t('common.remove'), danger: true }))) return;
    try {
      await api.removeMenuPreset(preset.id);
      onClose(true);
    } catch (e) {
      setError(errorText(e));
    }
  };
  return (
    <Dialog
      open
      onClose={() => onClose(false)}
      title={preset ? t('menu.preset_title') : t('menu.preset_title_new')}
      onSubmit={() => body.name && void save()}
      footer={
        <>
          {preset && (
            <Button variant="quiet" icon="trash" onClick={() => void remove()}>
              {t('menu.remove')}
            </Button>
          )}
          <Button onClick={() => onClose(false)}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!body.name}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField label={t('people.name')} hint={t('menu.preset_name_hint')} value={name} onValue={setName} maxLength={40} required autoFocus={!preset} />
      <h3 class="menu-sub">{t('menu.hide_menu')}</h3>
      <Checks items={menuItems.value.filter((n) => n.id !== ALWAYS_MENU).map((n) => ({ id: n.id, label: n.label(), icon: n.icon }))} on={hideMenu} set={setHideMenu} />
      <h3 class="menu-sub">{t('menu.hide_settings')}</h3>
      <Checks items={sections.filter((s) => s.id !== ALWAYS_SECTION).map((s) => ({ id: s.id, label: t(`settings.${s.id}` as 'settings.about'), icon: s.icon }))} on={hideSettings} set={setHideSettings} />
      <h3 class="menu-sub">{t('menu.home_screen')}</h3>
      <p class="small muted">{t('menu.home_screen_hint')}</p>
      <Checks
        items={[
          { id: 'edit', label: t('menu.tool_edit'), icon: 'pencil' },
          { id: 'more_options', label: t('menu.tool_more_options'), icon: 'layers' },
        ]}
        on={hideTools}
        set={setHideTools}
      />
      <h3 class="menu-sub">{t('menu.given_to')}</h3>
      <p class="small muted">{t('menu.given_hint')}</p>
      <h4 class="menu-sub-2">{t('menu.given_groups')}</h4>
      {groupsUnread.value ? (
        <GroupsUnread why={groupsUnread.value} />
      ) : (
        <Checks items={(groups.value ?? []).map((g) => ({ id: g.id, label: groupName(g), sub: g.parent ? chainOf(g.id).slice(0, -1).map(groupName).join(' › ') : undefined }))} on={inGroups} set={setInGroups} />
      )}
      <h4 class="menu-sub-2">{t('menu.given_people')}</h4>
      {peopleUnread.value ? (
        <PeopleUnread why={peopleUnread.value} />
      ) : (
        <Checks items={[...(people.value ?? [])].sort((a, b) => compare(a.name, b.name)).map((p) => ({ id: p.id, label: p.name }))} on={inPeople} set={setInPeople} />
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/**
 * The home's menu presets; ones that could not be read are said with Try
 * again, never as none, and New preset stays. To whom each is given is said
 * once the names of its groups and people are known: groups or people that
 * could not be read are said with Try again, never as nobody.
 */
function PresetsCard({ sections, presets, why, reload }: { sections: SectionItem[]; presets: MenuPreset[] | null; why?: string; reload: () => Promise<unknown> }) {
  const [editing, setEditing] = useState<MenuPreset | 'new' | null>(null);
  const groupsWhy = groupsUnread.value;
  const peopleWhy = peopleUnread.value;
  const who = (p: MenuPreset) => {
    if (!p.groups.length && !p.people.length) return t('menu.sum_nobody');
    if ((p.groups.length && (!groups.value || groupsWhy)) || (p.people.length && (!people.value || peopleWhy))) return null;
    const names = [...p.groups.map((g) => groupName((groups.value ?? []).find((x) => x.id === g))), ...p.people.map((id) => (people.value ?? []).find((x) => x.id === id)?.name ?? '')].filter(Boolean);
    return names.length ? t('menu.sum_given', { who: list(names) }) : t('menu.sum_nobody');
  };
  const sum = (p: MenuPreset) =>
    [
      p.menu.length ? t('menu.sum_menu', { count: p.menu.length }) : null,
      p.settings.length ? t('menu.sum_settings', { count: p.settings.length }) : null,
      p.home_screen.length ? p.home_screen.map((x) => t(`menu.tool_${x}`)).join(', ') : null,
      !p.menu.length && !p.settings.length && !p.home_screen.length ? t('menu.sum_nothing') : null,
      who(p),
    ]
      .filter(Boolean)
      .join(' · ');
  return (
    <Card
      title={t('menu.presets_title')}
      actions={
        <Button size="sm" icon="plus" onClick={() => setEditing('new')}>
          {t('menu.preset_add')}
        </Button>
      }
    >
      <p class="muted small">{t('menu.presets_intro')}</p>
      {why && <Unread text={t('menu.presets_unread', { why })} again={reload} />}
      {groupsWhy && <GroupsUnread why={groupsWhy} />}
      {peopleWhy && <PeopleUnread why={peopleWhy} />}
      {presets && !presets.length && <p class="muted">{t('menu.presets_none')}</p>}
      {presets && presets.length > 0 && (
        <div class="list">
          {presets.map((p) => (
            <Row key={p.id} icon="eyeoff" title={p.name} sub={sum(p)} onClick={() => setEditing(p)} />
          ))}
        </div>
      )}
      {editing && (
        <PresetDialog
          preset={editing === 'new' ? undefined : editing}
          sections={sections}
          onClose={(changed) => {
            setEditing(null);
            if (changed) void reload();
          }}
        />
      )}
    </Card>
  );
}

/** Administrators' cards: who sees what, then the presets, which both read. */
function AdminCards({ sections }: { sections: SectionItem[] }) {
  useGroups();
  // Unknown (null) until read; while they cannot be read, why, and they stay unknown, never none.
  const [presets, setPresets] = useState<MenuPreset[] | null>(null);
  const [presetsWhy, setPresetsWhy] = useState<string>();
  // Each read of the presets: only the newest one's answer counts, as one sent before may answer after it.
  const reads = useRef(0);
  const reload = () => {
    const n = ++reads.current;
    setPresetsWhy(undefined);
    return api.menuPresets().then(
      (x) => n === reads.current && setPresets(x),
      (e) => {
        if (n !== reads.current) return;
        setPresets(null);
        setPresetsWhy(errorText(e));
      },
    );
  };
  useEffect(() => {
    void reload();
    void loadGroups();
    void loadPeople();
  }, []);
  return (
    <>
      <WhoCard presets={presets} presetsWhy={presetsWhy} readPresets={reload} />
      <PresetsCard sections={sections} presets={presets} why={presetsWhy} reload={reload} />
    </>
  );
}

/** Technical details, for the person in every browser. */
function ChoicesCard() {
  if (!menu.value) return null;
  return (
    <Card title={t('menu.choices_title')}>
      <SwitchRow label={t('settings.advanced')} hint={t('settings.advanced_hint')} checked={technical.value} onChange={(v) => void setChoice({ technical: v }).catch(warn)} />
    </Card>
  );
}

export function MenuSection({ sections }: { sections: SectionItem[] }) {
  return (
    <>
      <OwnCard />
      <ChoicesCard />
      {isAdmin.value && <AdminCards sections={sections} />}
    </>
  );
}
