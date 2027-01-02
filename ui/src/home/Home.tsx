// The home screen. It builds itself from rooms (grouped by floor) and the
// devices in them, each room a grid of cards that flows (cards.ts); new
// devices wait at the top with the room their module suggests; the alerts
// strip says what is wrong while something is, and the home's status line
// and badges say what is on and who is home; each room has a status line of
// its own (Status.tsx). Favourites come first, then "Often used now" when it
// is on; a large home can show its rooms as cards (Glance.tsx). A room
// and a floor have a chip for each kind of switch and of cover there, two or
// more of a kind: a floor's acts on its rooms too. Values arrive over
// the event connection and only what changed is drawn. "Edit" loads the
// edit chunk and makes every card a button that opens its sheet (here and on
// a room's own page); rooms and floors then move up and down. What is in no
// room is in the whole home: a section of its own after the rooms, or, in a
// home without rooms, the home screen itself without a heading.
import type { ComponentChildren } from 'preact';
import { useEffect } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Device, Place } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Empty, LinkButton, cx } from '../kit/kit';
import { lazyPage, useChunk } from '../kit/lazy';
import { Favourites, PageTabs, PageView } from './Arrange';
import { Backdrop } from './Backdrop';
import { AddCell, Cells } from './Card';
import { placeCards, sectionDevices } from './cards';
import { edit, startEditing } from './editing';
import { arrangeFloors, arrangeRooms, arranging, ensureScreen, layers, pageDrafts } from './screen';
import { placeLast } from './layers';
import { holds } from './when';
import { groupCommand, shown } from '../state/commands';
import { devices, places, useTopics } from '../state/live';
import { homeScreenHides } from '../state/menu';
import { may, system } from '../state/system';
import { kindName, kindWord } from '../text/names';
import { t } from '../text/t';
import { useHomeValues, useLastEvents } from './feeds';
import { AlertsStrip, Badges, StatusLine } from './Status';
import { HomeOften, RoomCards, RoomsOffer, roomCards } from './Glance';
import { coverGroups, devicesByPlace, floorGroups, has, homePlace, switchGroups, toSort, within, type KindGroup } from './model';
import { NewDevices, SortSheet, sorting } from './NewDevices';
import { useHunches } from '../state/hunches';
import { OtherHomeSections } from './OtherHomeSections';

/** A kind's switches in a place: how many are on; a tap turns them all off, or on when none is. */
function GroupToggle({ place, group, inner }: { place: Place; group: KindGroup; inner?: boolean }) {
  const on = group.targets.filter((x) => shown(x.device, x.part, 'onoff', 'on').data === true).length;
  const any = on > 0;
  const label = t('home.group', { kind: kindName(group.kind, true), on, count: group.targets.length });
  return (
    <button
      type="button"
      class={cx('chip', 'group-chip', any && 'is-on')}
      aria-pressed={any}
      title={any ? t('home.group_turn_off', { kind: kindWord(group.kind) }) : t('home.group_turn_on', { kind: kindWord(group.kind) })}
      onClick={() => groupCommand(place, group.kind, 'onoff', any ? 'turn_off' : 'turn_on', group.targets, { value: 'on', data: !any }, undefined, inner)}
    >
      <Icon name="power" size={16} />
      {label}
    </button>
  );
}

/** A kind's covers in a place: how many are open; a tap closes them all, or opens them when none is. */
function CoverToggle({ place, group, inner }: { place: Place; group: KindGroup; inner?: boolean }) {
  const open = group.targets.filter((x) => {
    const pos = shown(x.device, x.part, 'window_covering', 'position').data;
    return typeof pos === 'number' && pos > 0;
  }).length;
  const any = open > 0;
  return (
    <button
      type="button"
      class={cx('chip', 'group-chip', any && 'is-on')}
      aria-pressed={any}
      title={any ? t('home.cover_close', { kind: kindWord(group.kind) }) : t('home.cover_open', { kind: kindWord(group.kind) })}
      onClick={() => groupCommand(place, group.kind, 'window_covering', any ? 'close' : 'open', group.targets, { value: 'position', data: any ? 0 : 100 }, undefined, inner)}
    >
      <Icon name={any ? 'down' : 'up'} size={16} />
      {t('home.cover_group', { kind: kindName(group.kind, true), open, count: group.targets.length })}
    </button>
  );
}

/** The chips of a place's switches and covers by kind; `inner` for a floor's, which act on its rooms too. */
function Groups({ place, list, inner }: { place: Place; list: Device[]; inner?: boolean }) {
  const switches = switchGroups(list);
  const covers = coverGroups(list);
  if (!may('control', { place: place.id }) || !(switches.length + covers.length)) return null;
  return (
    <div class="room-groups">
      {switches.map((g) => (
        <GroupToggle place={place} group={g} inner={inner} key={`s-${g.kind}`} />
      ))}
      {covers.map((g) => (
        <CoverToggle place={place} group={g} inner={inner} key={`c-${g.kind}`} />
      ))}
    </div>
  );
}

/** A room's section: its heading, status and cards. `bare` leaves the heading
 * out (the whole home of a home without rooms is the home screen itself, and
 * a room's own page has the room's name and status at its top; `chips` then
 * keeps its switches and covers); `tools` goes beside the heading; `rooms`
 * (the rooms shown with it, and `order`, their order without layers) moves it
 * up and down while editing. */
export function RoomSection({ place, devices: list, link = true, rooms, order, index = 0, hidden = false, bare = false, chips = false, tools }: { place: Place; devices: Device[]; link?: boolean; rooms?: Place[]; order?: string[]; index?: number; hidden?: boolean; bare?: boolean; chips?: boolean; tools?: ComponentChildren }) {
  // Shown while its condition holds; while arranging it is there, marked.
  const unmet = !holds(placeLast(layers.value, place.id, 'when'));
  if (unmet && !arranging.value) return null;
  const where = { place: place.id };
  const cards = placeCards(place.id, list);
  const E = edit.value;
  return (
    <section class={cx('room', !arranging.value && 'is-lazy', hidden && 'is-hidden', unmet && 'is-unmet')} {...(bare ? { 'aria-label': place.name } : { 'aria-labelledby': `room-${place.id}` })}>
      {!bare && (
        <header class="room-head">
          <h2 class="room-name" id={`room-${place.id}`}>
            {link ? <Link href={`/room/${place.id}`}>{place.name}</Link> : place.name}
          </h2>
          {arranging.value && E && <E.RoomTools place={place.id} rooms={rooms} order={order} i={index} hidden={hidden} />}
          <StatusLine list={list} place={place} />
          <Groups place={place} list={list} />
          {tools}
        </header>
      )}
      {bare && chips && <Groups place={place} list={list} />}
      {cards.length || arranging.value ? (
        <div class="tiles cards" data-zone={`place:${place.id}`}>
          <Cells cards={cards} where={where} />
          <AddCell where={where} />
        </div>
      ) : (
        <p class="muted small room-empty">{t('home.room_empty')}</p>
      )}
    </section>
  );
}

export function useHomeFeeds() {
  // Who is home: the badge, and cards shown while someone is home or nobody is. `screens`: a page drafted for the person.
  useTopics('devices', 'places', 'modules', 'presence', 'screens');
  useHomeValues();
  const buttons = (devices.value ?? []).filter((d) => d.place && !d.hidden && d.parts.some((p) => has(p, 'button')) && !d.parts.some((p) => has(p, 'onoff'))).map((d) => d.id);
  useLastEvents(buttons);
}

/** A page of one's own, with the home's header. */
export function OwnPage({ params }: { params: { id: string } }) {
  useHomeFeeds();
  useEffect(() => {
    ensureScreen();
  }, []);
  return (
    <PageView
      params={params}
      header={
        <header class="home-head">
          <h1 class="home-title">{system.value?.name || t('app.name')}</h1>
          {!arranging.value && !homeScreenHides('edit') && (
            <Button size="sm" variant="quiet" icon="pencil" onClick={startEditing}>
              {t('edit.start')}
            </Button>
          )}
        </header>
      }
    />
  );
}

export function Home() {
  useHomeFeeds();
  useEffect(() => ensureScreen(), []);
  const s = system.value;
  const loaded = devices.value !== undefined && places.value !== undefined;
  const byPlace = devicesByPlace.value;
  const groups = arrangeFloors(floorGroups.value);
  const floors = groups.filter((g) => g.floor).map((g) => g.floor!);
  const floorOrder = floorGroups.value.filter((g) => g.floor).map((g) => g.floor!.id);
  const home = homePlace.value;
  const anyDevice = (devices.value ?? []).length > 0;
  const anyRoom = groups.some((g) => g.rooms.length);
  const canConfigure = may('configure');
  const roomsShown = (rooms: Place[]) => arrangeRooms(rooms).filter(({ room }) => !anyDevice || [...within(room.id)].some((id) => byPlace.get(id)?.length));
  const filled = (g: (typeof groups)[number]) => !!(byPlace.get(g.floor?.id ?? '')?.length || roomsShown(g.rooms).length);
  // Without another section, the whole home is the home screen itself.
  const otherSections = groups.some(filled);
  const wholeHome = home ? byPlace.get(home.id) ?? [] : [];
  return (
    <div class="page home">
      <Backdrop />
      <header class="home-head">
        <div>
          <h1 class="home-title">{s?.name || t('app.name')}</h1>
        </div>
        <div class="cluster">
          {anyDevice && !arranging.value && !homeScreenHides('edit') && (
            <Button size="sm" variant="quiet" icon="pencil" onClick={startEditing}>
              {t('edit.start')}
            </Button>
          )}
          {canConfigure && !arranging.value && (
            <LinkButton href="/add" icon="plus" variant={anyDevice ? 'secondary' : 'primary'} size="sm">
              {t('home.add_devices')}
            </LinkButton>
          )}
        </div>
      </header>
      {!loaded ? (
        <div class="tiles" aria-busy="true">
          {[0, 1, 2, 3].map((i) => (
            <div class="tile tile-skeleton" key={i} />
          ))}
        </div>
      ) : (
        <>
          {arranging.value && edit.value && <edit.value.EditBar />}
          <PageTabs />
          {!arranging.value && <AlertsStrip />}
          {!arranging.value && home && <StatusLine list={(devices.value ?? []).filter((d) => d.place)} place={home} class="home-status" />}
          {!arranging.value && <Badges />}
          {arranging.value && edit.value && <edit.value.TopTools />}
          {!arranging.value && <NewDevices />}
          {!arranging.value && <HomeDrafts />}
          <Favourites />
          <HomeOften />
          {!arranging.value && <HomeHunches />}
          <RoomsOffer count={groups.reduce((n, g) => n + roomsShown(g.rooms).length, 0)} />
          {!anyDevice && (
            <div class="card hero">
              <Empty
                icon="plus"
                title={t('home.empty_title')}
                action={
                  canConfigure && (
                    <>
                      <LinkButton href="/add" icon="plus" variant="primary" size="lg">
                        {t('home.add_devices')}
                      </LinkButton>
                      {!anyRoom && (
                        <LinkButton href="/places" icon="room">
                          {t('home.add_rooms')}
                        </LinkButton>
                      )}
                    </>
                  )
                }
              >
                {t('home.empty_text')}
              </Empty>
            </div>
          )}
          {/* A floor with nothing in its rooms has no heading either; while arranging, every floor is there to move. */}
          {groups.filter((g) => arranging.value || !g.floor || filled(g)).map((g) => (
            <div class="floor" key={g.floor?.id ?? 'home'}>
              {g.floor && groups.length > 1 && (
                <header class="floor-head">
                  <h2 class="floor-name">{g.floor.name}</h2>
                  {arranging.value && edit.value && <edit.value.FloorTools floors={floors} order={floorOrder} i={floors.indexOf(g.floor)} />}
                  {!arranging.value && <Groups place={g.floor} list={[...within(g.floor.id)].flatMap((id) => byPlace.get(id) ?? [])} inner />}
                </header>
              )}
              {g.floor && !!byPlace.get(g.floor.id)?.length && <RoomSection place={g.floor} devices={sectionDevices(g.floor.id)} link={false} />}
              {(() => {
                const shown = roomsShown(g.rooms);
                const order = shown.map((x) => x.room);
                const ids = g.rooms.map((r) => r.id);
                // As cards, each room is a card that opens its page.
                if (roomCards()) return <RoomCards rooms={shown} order={ids} />;
                return shown.map(({ room, hidden }, i) => (
                  <RoomSection place={room} devices={sectionDevices(room.id)} key={room.id} rooms={order} order={ids} index={i} hidden={hidden} />
                ));
              })()}
            </div>
          ))}
          {home && wholeHome.length > 0 && (
            <RoomSection
              place={{ ...home, name: t('home.whole_home') }}
              devices={sectionDevices(home.id)}
              link={false}
              bare={!otherSections}
              tools={
                anyRoom &&
                canConfigure &&
                !arranging.value &&
                toSort.value.length > 0 && (
                  <Button size="sm" variant="quiet" icon="room" onClick={() => (sorting.value = true)}>
                    {t('new.sort')}
                  </Button>
                )
              }
            />
          )}
          {sorting.value && <SortSheet onClose={() => (sorting.value = false)} />}
          <OtherHomeSections />
          {anyDevice && !anyRoom && canConfigure && (
            <p class="muted center">
              <Link href="/places">{t('home.add_rooms')}</Link>
            </p>
          )}
        </>
      )}
    </div>
  );
}

/** Hunches (`Hunches.tsx`): the first two, for a person who may configure the home. */
function HomeHunches() {
  const list = useHunches();
  const m = useChunk(list.length > 0, () => import('./Hunches'));
  return m && <m.HomeHunches list={list} />;
}

const drafts = () => import('./Drafts');
/** The pages an AI assistant drafted for the person (`Drafts.tsx`), while one waits. */
function HomeDrafts() {
  const m = useChunk(pageDrafts.value, drafts);
  return m && <m.HomeDrafts />;
}
/** One of them on a page of its own. */
export const DraftPage = lazyPage(() => drafts().then((m) => m.DraftPage));

/** A room's moods (`moods.tsx`), loaded when the room has lights. */
function RoomMoods({ place, devices: list }: { place: Place; devices: Device[] }) {
  const lit = list.some((d) => d.parts.some((p) => (p.kind || d.kind) === 'light' && (has(p, 'onoff') || has(p, 'level'))));
  const m = useChunk(lit, () => import('./moods'));
  return m && <m.Moods place={place} devices={list} />;
}

/** A room's lighting (`roomLighting.tsx`): whether its lights follow the sun's colour; loaded when it has lights. */
function RoomLightingCard({ place, devices: list }: { place: Place; devices: Device[] }) {
  const lit = list.some((d) => d.parts.some((p) => (p.kind || d.kind) === 'light'));
  const m = useChunk(lit, () => import('./roomLighting'));
  return m && <m.RoomLighting place={place} devices={list} />;
}

/** One room on its own page. */
export function RoomPage({ params }: { params: { id: string } }) {
  useHomeFeeds();
  useEffect(() => ensureScreen(), []);
  const p = (places.value ?? []).find((x) => x.id === params.id);
  if (places.value && !p)
    return (
      <div class="page">
        <Empty icon="room" title={t('page.not_found')} action={<LinkButton href="/">{t('nav.home')}</LinkButton>} />
      </div>
    );
  if (!p) return <div class="page" aria-busy="true" />;
  const inRoom = sectionDevices(p.id);
  return (
    <div class="page">
      <Backdrop />
      <header class="page-head has-actions">
        <Link href="/" class="icon-btn page-back" aria-label={t('common.back')}>
          <Icon name="back" />
        </Link>
        <div class="page-titles">
          <h1 class="page-title">{p.name}</h1>
          {!arranging.value && <StatusLine list={inRoom} place={p} class="page-sub" />}
        </div>
        <div class="page-actions">
          {!arranging.value && inRoom.length > 0 && !homeScreenHides('edit') && (
            <Button size="sm" variant="quiet" icon="pencil" onClick={startEditing}>
              {t('edit.start')}
            </Button>
          )}
          {may('configure') && !arranging.value && (
            <LinkButton href="/places" size="sm" icon="room">
              {t('rooms.title')}
            </LinkButton>
          )}
        </div>
      </header>
      {arranging.value && edit.value && <edit.value.EditBar />}
      {!arranging.value && <RoomMoods place={p} devices={inRoom} />}
      {!arranging.value && <RoomLightingCard place={p} devices={inRoom} />}
      <RoomSection place={p} devices={inRoom} link={false} bare={!arranging.value} chips />
    </div>
  );
}
