// Groups inside groups, for the people's pages: the home's groups as a tree
// (each group under the one it sits inside, opened and closed, all at once
// too) or from A to Z, with a search that keeps the path to what it finds;
// the path of groups around one ("Guests › Weekend guests"); a person's
// groups as a tree of check boxes, where the groups around one of theirs
// are ticked "through" it; and the groups inside one group.
import { Fragment } from 'preact';
import { useMemo, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import type { Group } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, Card, Segmented, cx } from '../kit/kit';
import { people } from '../state/system';
import { compare } from '../text/format';
import { t } from '../text/t';
import { NewGroupDialog } from './dialogs';
import { addsText, chainOf, childrenOf, depthOf, groupName, groups, insideOf, loadGroups, peopleIn, rightsSummary, useGroups } from './groups';

/** A level's colour class, so that the depth reads at a glance. */
export const levelClass = (depth: number) => `gtree-level-${Math.min(depth, 3)}`;

/** The groups around a group and the group, outermost first: "Guests › Weekend guests". */
export function Crumbs({ id, linkLast }: { id: string; linkLast?: boolean }) {
  const c = chainOf(id);
  return (
    <span class="gtree-crumbs">
      {c.map((g, i) => (
        <Fragment key={g.id}>
          {i > 0 && <Icon name="right" size={12} />}
          {i < c.length - 1 || linkLast ? <Link href={`/people/groups/${g.id}`}>{groupName(g)}</Link> : <span>{groupName(g)}</span>}
        </Fragment>
      ))}
    </span>
  );
}

/** A text with the part that matches a search marked. */
function marked(text: string, q: string) {
  const i = q ? text.toLocaleLowerCase().indexOf(q.toLocaleLowerCase()) : -1;
  if (i < 0) return text;
  return (
    <>
      {text.slice(0, i)}
      <mark>{text.slice(i, i + q.length)}</mark>
      {text.slice(i + q.length)}
    </>
  );
}

/** Everyone in a group, directly or through one inside, as avatars: four, then "+n". */
function Faces({ g }: { g: Group }) {
  const { direct, through } = peopleIn(g);
  const ids = [...direct, ...through.map((x) => x.id)];
  const list = ids.map((id) => (people.value ?? []).find((p) => p.id === id)).filter((p) => !!p);
  return (
    <span class="gtree-faces" aria-hidden="true">
      {list.slice(0, 4).map((p) => (
        <Avatar key={p.id} id={p.id} name={p.name} colour={p.colour} size="sm" status={false} />
      ))}
      {list.length > 4 && <span class="avatar avatar-sm avatar-more">+{list.length - 4}</span>}
    </span>
  );
}

/** What a group's row says: who is in it, the groups inside, what it adds. */
function rowSub(g: Group): string {
  const { direct, through } = peopleIn(g);
  const n = direct.length + through.length;
  const inner = insideOf(g.id).length;
  return [
    n ? t('groups.people_count', { count: n }) : t('groups.nobody'),
    inner ? t('groups.inside_count', { count: inner }) : null,
    g.parent ? addsText(g.rights) : rightsSummary(g.rights),
  ]
    .filter(Boolean)
    .join(' · ');
}

function TreeRow({ g, open, toggle, hit, q }: { g: Group; open: Set<string>; toggle: (id: string) => void; hit: (g: Group) => boolean; q: string }) {
  const kids = childrenOf(g.id).filter(hit);
  const shown = !!q || open.has(g.id);
  const depth = depthOf(g.id);
  const name = groupName(g);
  return (
    <li class="gtree-node">
      <div class={cx('gtree-row', depth === 0 && 'is-top')}>
        {kids.length ? (
          <button type="button" class={cx('gtree-toggle', shown && 'is-open')} aria-expanded={shown} aria-label={shown ? t('groups.close_group', { group: name }) : t('groups.open', { group: name })} onClick={() => toggle(g.id)}>
            <Icon name="right" size={14} />
          </button>
        ) : (
          <span class="gtree-toggle is-leaf" aria-hidden="true" />
        )}
        <Link href={`/people/groups/${g.id}`} class="gtree-link">
          <span class={cx('row-icon', levelClass(depth))}>
            <Icon name="users" size={16} />
          </span>
          <span class="row-text">
            <span class="row-title">
              <span>{marked(name, q)}</span>
              {g.rights.valid?.weekly?.length ? <Icon name="clock" size={12} /> : null}
            </span>
            <span class="row-sub">{rowSub(g)}</span>
          </span>
          <Faces g={g} />
        </Link>
      </div>
      {kids.length > 0 && shown && (
        <ul class="gtree" role="group">
          {kids.map((c) => (
            <TreeRow key={c.id} g={c} open={open} toggle={toggle} hit={hit} q={q} />
          ))}
        </ul>
      )}
    </li>
  );
}

/** The home's groups, for administrators, on the People page: a tree or A–Z, with a search; a new group is made here. */
export function GroupsCard() {
  useGroups();
  const [, go] = useLocation();
  const [making, setMaking] = useState(false);
  const [view, setView] = useState<'tree' | 'list'>('tree');
  const [q, setQ] = useState('');
  const list = groups.value ?? [];
  // The groups at the top open at first: their inner groups show.
  const [open, setOpen] = useState<Set<string> | null>(null);
  const opened = open ?? new Set(list.filter((g) => !g.parent).map((g) => g.id));
  const toggle = (id: string) => setOpen(opened.has(id) ? new Set([...opened].filter((x) => x !== id)) : new Set([...opened, id]));
  const wanted = q.trim();
  // A search keeps a group when it or a group inside it matches, so that the path shows.
  const hit = useMemo(() => {
    const w = wanted.toLocaleLowerCase();
    if (!w) return () => true;
    const own = (g: Group) => groupName(g).toLocaleLowerCase().includes(w);
    return (g: Group) => own(g) || insideOf(g.id, list).some(own);
  }, [wanted, list]);
  const top = childrenOf(undefined).filter(hit);
  const flat = list.filter((g) => !wanted || groupName(g).toLocaleLowerCase().includes(wanted.toLocaleLowerCase())).sort((a, b) => compare(groupName(a), groupName(b)));
  const nested = list.some((g) => g.parent);
  return (
    <Card
      title={t('groups.title')}
      actions={
        <Button size="sm" icon="plus" onClick={() => setMaking(true)}>
          {t('groups.add')}
        </Button>
      }
    >
      <p class="muted small">{t('groups.intro')}</p>
      {list.length > 4 && (
        <div class="gtree-tools">
          <label class="gtree-search">
            <Icon name="search" size={16} />
            <input type="search" placeholder={t('groups.search')} aria-label={t('groups.search')} value={q} onInput={(e) => setQ((e.target as HTMLInputElement).value)} />
          </label>
          {view === 'tree' && !wanted && nested && (
            <div class="gtree-buttons">
              <Button size="sm" variant="ghost" onClick={() => setOpen(new Set(list.map((g) => g.id)))}>
                {t('groups.open_all')}
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setOpen(new Set())}>
                {t('groups.close_all')}
              </Button>
            </div>
          )}
          <Segmented
            label={t('groups.show_as')}
            value={view}
            onChange={setView}
            options={[
              { value: 'tree', label: t('groups.as_tree'), icon: 'layers' },
              { value: 'list', label: t('groups.a_z'), icon: 'list' },
            ]}
          />
        </div>
      )}
      {view === 'tree' ? (
        <ul class="gtree is-root" aria-label={t('groups.title')}>
          {top.map((g) => (
            <TreeRow key={g.id} g={g} open={opened} toggle={toggle} hit={hit} q={wanted} />
          ))}
        </ul>
      ) : (
        <div class="list">
          {flat.map((g) => (
            <Link key={g.id} href={`/people/groups/${g.id}`} class="row row-link">
              <span class={cx('row-icon', levelClass(depthOf(g.id)))}>
                <Icon name="users" size={16} />
              </span>
              <span class="row-text">
                <span class="row-title">{marked(groupName(g), wanted)}</span>
                <span class="row-sub">
                  {g.parent ? chainOf(g.parent).map(groupName).join(' › ') : t('groups.at_top')} · {rowSub(g)}
                </span>
              </span>
              <Icon name="right" size={16} class="row-chevron" />
            </Link>
          ))}
        </div>
      )}
      {wanted && (view === 'tree' ? top : flat).length === 0 && <p class="muted">{t('groups.no_match', { q: wanted })}</p>}
      {making && <NewGroupDialog onClose={() => setMaking(false)} onMade={(g) => (setMaking(false), void loadGroups(true), go(`/people/groups/${g.id}`))} />}
    </Card>
  );
}

/** The groups inside one group, as a small tree of links. */
export function InsideTree({ id, inner }: { id: string; inner?: boolean }) {
  const kids = childrenOf(id);
  if (!kids.length) return null;
  return (
    <ul class={cx('gtree', !inner && 'is-root')}>
      {kids.map((k) => (
        <li key={k.id} class="gtree-node">
          <div class="gtree-row">
            <span class="gtree-toggle is-leaf" aria-hidden="true" />
            <Link href={`/people/groups/${k.id}`} class="gtree-link">
              <span class={cx('row-icon', levelClass(depthOf(k.id)))}>
                <Icon name="users" size={16} />
              </span>
              <span class="row-text">
                <span class="row-title">{groupName(k)}</span>
                <span class="row-sub">{rowSub(k)}</span>
              </span>
            </Link>
          </div>
          <InsideTree id={k.id} inner />
        </li>
      ))}
    </ul>
  );
}

/** A person's groups as a tree of check boxes: theirs ticked, those around one of theirs ticked "through" it and not to be changed here. */
export function GroupChecks({ mine, via, set, busy }: { mine: string[]; via: Map<string, Group>; set: (g: Group, on: boolean) => void; busy?: boolean }) {
  return (
    <ul class="gtree is-root gtree-checks">
      {childrenOf(undefined).map((g) => (
        <CheckRow key={g.id} g={g} mine={mine} via={via} set={set} busy={busy} />
      ))}
    </ul>
  );
}

function CheckRow({ g, mine, via, set, busy }: { g: Group; mine: string[]; via: Map<string, Group>; set: (g: Group, on: boolean) => void; busy?: boolean }) {
  const kids = childrenOf(g.id);
  const on = mine.includes(g.id);
  const through = via.get(g.id);
  const [open, setOpen] = useState(() => on || !!through || insideOf(g.id).some((x) => mine.includes(x.id)));
  const name = groupName(g);
  return (
    <li class="gtree-node">
      <div class={cx('gtree-row', on && 'is-on', through && !on && 'is-through')}>
        {kids.length ? (
          <button type="button" class={cx('gtree-toggle', open && 'is-open')} aria-expanded={open} aria-label={open ? t('groups.close_group', { group: name }) : t('groups.open', { group: name })} onClick={() => setOpen(!open)}>
            <Icon name="right" size={14} />
          </button>
        ) : (
          <span class="gtree-toggle is-leaf" aria-hidden="true" />
        )}
        <label class="gtree-check">
          <input type="checkbox" checked={on || !!through} disabled={busy || (!!through && !on)} onChange={(e) => set(g, (e.target as HTMLInputElement).checked)} />
          <span class="row-text">
            <span class="row-title">{name}</span>
            <span class="row-sub">{through && !on ? t('groups.through', { group: groupName(through) }) : g.parent ? addsText(g.rights) : rightsSummary(g.rights)}</span>
          </span>
        </label>
        <Link class="gtree-open" href={`/people/groups/${g.id}`} aria-label={t('groups.open', { group: name })} title={t('groups.open', { group: name })}>
          <Icon name="right" size={16} />
        </Link>
      </div>
      {kids.length > 0 && open && (
        <ul class="gtree" role="group">
          {kids.map((k) => (
            <CheckRow key={k.id} g={k} mine={mine} via={via} set={set} busy={busy} />
          ))}
        </ul>
      )}
    </li>
  );
}
