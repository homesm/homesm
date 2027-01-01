// "Add a card": suggestions for the room's devices first ("Lights in the
// living room", "Temperature graph"), each shown as it will look, at the
// size it is added at, then every type of card with what it is for. A type
// that needs something to show asks for it (a device, a value, a routine);
// the card is then added at the end and its sheet opens. With "More options"
// on, the gallery has the filter card too (its choices are in more.tsx).
// A Chat card is offered only while chat shows for the person, only in the
// layer this browser edits for itself (their own, or on a wall panel the
// panel's own), and on a wall panel only while the hub knows it with a PIN;
// its conversation is chosen from the person's own,
// Family first (chat/Card.tsx, loaded with chat's part). A web page asks for
// its address, a picture for the photo; the cards people made are those that
// are here (home/made.ts), each shown as it will look.
import { useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Device } from '../../api/types';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, cx } from '../../kit/kit';
import { deviceName, valueName, kindName } from '../../text/names';
import { t } from '../../text/t';
import { CardView } from '../Card';
import { cardsOf, OWN, resolve, sectionDevices, sizeOf, type Card, type CardType, type Placed, type Where } from '../cards';
import { gallery, sheet } from '../editing';
import { has, homePlace, partKind, placeById, rooms, switchGroups, tilesOf } from '../model';
import { isFavourite, pageOf } from '../screen';
import { useAutomations } from '../cards/more';
import { addCard, setCard, toggleHidden, toggleStar } from './ops';
import { measuresEnergy } from './options-glance';
import { cameraParts } from '../../camera/parts';
import { CHAT_TYPE, MORE_TYPES, TYPES } from './types';
import { graphable, numeric, partFitting, shownDevices, valueLabel } from './values';
import { floorTabs, usePlans } from '../../plan/floors';
import { lazyPart } from '../../kit/lazy';
import { away } from '../../api/client';
import { energyOn, may, session } from '../../state/system';
import { moreOptions } from '../../state/menu';
import { more } from './moreLoad';
import { madeCards, useMadeCards } from '../made';
import { PictureButton } from '../PictureButton';
import { newMade, WebField } from './options-made';
import { chatShown } from '../../state/chat';
import { panel } from '../../state/panel';
import { panelHasPin } from '../../state/panel-hub';
import { editingFor } from '../screen';

/** The conversations a Chat card may show: chat's own part. */
const ChatPick = lazyPart(() => import('../../chat/Pages').then((m) => m.ChatPick));

/** Whether a Chat card may be added here: chat shows for the person, the layer is the one this browser edits for itself, and a wall panel has a PIN. */
export const chatOffered = () => chatShown.value && !editingFor.value && (!panel.value || panelHasPin());

/** "Your other homes" (Multihome), loaded only for a person who has it on. */
const OtherHomes = lazyPart(() => import('../../pages/OtherHomes').then((m) => m.OtherHomes));
const DEVICE_TYPES = new Set<CardType>(['device', 'graph', 'gauge', 'forecast', 'media', 'thermostat', 'list']);

interface Choice {
  key: string;
  title: string;
  sub?: string;
  card: Card;
}

/** Graphs worth suggesting first, in this order. */
const GRAPHS: [string, string][] = [
  ['temperature_measurement', 'temperature'],
  ['humidity_measurement', 'humidity'],
  ['co2_measurement', 'co2'],
  ['power_measurement', 'power'],
];

/** The floors that are drawn: the card that follows the one looked at last when there are several, then each. */
function floorChoices(drawn: string[]): Choice[] {
  const floors = floorTabs.value.filter((x) => drawn.includes(x.id));
  if (floors.length < 2) return floors.map((x) => ({ key: 'plan', title: x.name, card: { type: 'plan' } }));
  return [{ key: 'plan', title: t('edit.floor_last'), card: { type: 'plan' } }, ...floors.map((x) => ({ key: `plan-${x.id}`, title: x.name, card: { type: 'plan', place: x.id } as Card }))];
}

function suggestions(where: Where, routines: { id: string; name: string; type: 'routine' | 'scene' }[], drawn: string[]): Choice[] {
  const out: Choice[] = [];
  const shown = cardsOf(where).map((p) => p.card);
  const place = where.place ? placeById.value.get(where.place) : undefined;
  const list = where.place ? sectionDevices(where.place) : shownDevices();
  if (place) {
    for (const g of switchGroups(list))
      if (!shown.some((c) => c.type === 'group' && c.options.kind === g.kind))
        out.push({ key: `group-${g.kind}`, title: t('cards.group_name', { kind: kindName(g.kind, true), place: place.name }), card: { type: 'group', options: { kind: g.kind } } });
    if (!shown.some((c) => c.type === 'room')) out.push({ key: 'room', title: t('edit.suggest_room', { place: place.name }), card: { type: 'room' } });
  } else {
    for (const r of rooms.value.slice(0, 2)) if (!shown.some((c) => c.type === 'room' && c.place === r.id)) out.push({ key: `room-${r.id}`, title: t('edit.suggest_room', { place: r.name }), card: { type: 'room', place: r.id } });
  }
  for (const [cap, value] of GRAPHS.slice(0, where.place ? 4 : 2)) {
    const d = list.find((x) => x.parts.some((p) => has(p, cap)));
    const p = d?.parts.find((x) => has(x, cap));
    if (d && p && !shown.some((c) => c.type === 'graph' && c.device === d.id && c.options.capability === cap))
      out.push({ key: `graph-${cap}`, title: t('edit.suggest_graph', { value: valueName(cap, value) }), sub: deviceName(d), card: { type: 'graph', device: d.id, part: p.id, options: { capability: cap, value } } });
  }
  for (const d of shownDevices()) {
    const p = partFitting('forecast', d);
    if (p && !shown.some((c) => c.type === 'forecast' && c.device === d.id))
      out.push({ key: `forecast-${d.id}`, title: deviceName(d), sub: typeName('forecast'), card: { type: 'forecast', device: d.id, ...(has(p, 'weather') ? { options: { view: 'days' } } : {}) } as Card });
  }
  for (const d of shownDevices()) {
    const p = partFitting('list', d);
    if (p && !shown.some((c) => (c.type === 'list' || c.type === 'device') && c.device === d.id)) out.push({ key: `list-${d.id}`, title: deviceName(d), sub: typeName('list'), card: { type: 'list', device: d.id, size: 'large' } });
  }
  // A camera's picture, in its place or off a room.
  for (const d of list) {
    if (partFitting('camera', d) && !shown.some((c) => c.type === 'camera' && c.device === d.id)) out.push({ key: `camera-${d.id}`, title: deviceName(d), sub: typeName('camera'), card: { type: 'camera', device: d.id } });
  }
  // A floor's plan, off a room, or that floor's own.
  if ((!place || drawn.includes(place.id)) && place?.type !== 'room' && drawn.length && !shown.some((c) => c.type === 'plan'))
    out.push(place ? { key: 'plan', title: place.name, sub: typeName('plan'), card: { type: 'plan', place: place.id } } : { ...floorChoices(drawn)[0]!, sub: typeName('plan') });
  // The home's energy, off a room, when something measures it and energy is on.
  if (!where.place && energyOn.value && !shown.some((c) => c.type === 'energy') && shownDevices().some(measuresEnergy)) out.push({ key: 'energy', title: t('edit.type_energy'), sub: t('home.whole_home'), card: { type: 'energy' } });
  for (const r of routines.slice(0, 3))
    if (!shown.some((c) => c.type === 'button' && (c.options.routine === r.id || c.options.scene === r.id)))
      out.push({ key: `run-${r.id}`, title: r.name, sub: t(r.type === 'routine' ? 'cards.routine' : 'cards.scene'), card: { type: 'button', options: r.type === 'routine' ? { routine: r.id } : { scene: r.id } } });
  return out.slice(0, 10);
}

const typeName = (type: CardType) => t(`edit.type_${type}`);

/** What a type can show here: a choice per device, value or routine; of `list` (another home's devices) when given. */
function choicesFor(type: CardType, where: Where, routines: { id: string; name: string; type: 'routine' | 'scene' }[], drawn: string[], list?: Device[]): Choice[] {
  const place = where.place ? placeById.value.get(where.place) : undefined;
  const here = where.place && !list ? sectionDevices(where.place) : [];
  const all = list ?? shownDevices();
  const first = (list: Device[]) => [...here, ...list.filter((d) => !here.includes(d))];
  switch (type) {
    case 'device': {
      if (where.place && !list) {
        // In a place every device has its card already: the hidden ones come back.
        return cardsOf(where)
          .filter((p) => p.hidden && p.spec)
          .map((p) => ({ key: p.key, title: p.spec!.device.name, sub: t('edit.show_again'), card: p.card }));
      }
      const on = new Set(cardsOf(where).flatMap((p) => (p.spec ? [p.spec.key] : [])));
      return all.flatMap((d) => tilesOf(d).filter((s) => !on.has(s.key)).map((s) => ({ key: s.key, title: tilesOf(d).length > 1 ? `${deviceName(d)} · ${s.part.name ?? s.part.id}` : deviceName(d), sub: d.place ? placeById.value.get(d.place)?.name : undefined, card: { type: 'device', device: d.id, ...(tilesOf(d).length > 1 ? { part: s.part.id } : {}) } as Card })));
    }
    case 'room':
      return (place ? [place, ...rooms.value.filter((r) => r.id !== place.id)] : rooms.value).map((r) => ({ key: r.id, title: r.name, card: r.id === place?.id ? { type: 'room' } : { type: 'room', place: r.id } }));
    case 'group': {
      const out: Choice[] = [];
      for (const r of place ? [place] : rooms.value) {
        const kinds = new Set(sectionDevices(r.id).flatMap((d) => d.parts.filter((p) => has(p, 'onoff')).map((p) => partKind(d, p))));
        for (const k of kinds) out.push({ key: `${r.id}-${k}`, title: t('cards.group_name', { kind: kindName(k, true), place: r.name }), card: r.id === place?.id ? { type: 'group', options: { kind: k } } : { type: 'group', place: r.id, options: { kind: k } } });
      }
      return out;
    }
    case 'graph':
    case 'gauge': {
      const pick = type === 'graph' ? graphable : numeric;
      return first(all).flatMap((d) =>
        pick(d).map((v) => ({ key: `${d.id}.${v.part}.${v.capability}.${v.value}`, title: `${deviceName(d)} · ${valueLabel(d, v)}`, card: { type, device: d.id, part: v.part, options: { capability: v.capability, value: v.value } } as Card })),
      );
    }
    case 'forecast':
    case 'media':
    case 'thermostat':
    case 'list':
    case 'camera':
      return first(all).flatMap((d) => {
        const p = partFitting(type, d);
        if (!p) return [];
        return [{ key: d.id, title: deviceName(d), sub: d.place ? placeById.value.get(d.place)?.name : undefined, card: { type, device: d.id, ...(type === 'forecast' || type === 'list' || (type === 'camera' && cameraParts(d).length === 1) ? {} : { part: p.id }) } as Card }];
      });
    case 'button':
      return routines.map((r) => ({ key: r.id, title: r.name, sub: t(r.type === 'routine' ? 'cards.routine' : 'cards.scene'), card: { type: 'button', options: r.type === 'routine' ? { routine: r.id } : { scene: r.id } } }));
    case 'text':
      return [
        { key: 'heading', title: t('edit.style_heading'), card: { type: 'text', options: { text: place?.name ?? t('edit.new_heading'), style: 'heading' } } },
        { key: 'note', title: t('edit.style_note'), card: { type: 'text', options: { text: t('edit.new_note') } } },
      ];
    case 'energy':
      return [
        ...(all.some(measuresEnergy) ? [{ key: 'home', title: t('home.whole_home'), card: { type: 'energy' } as Card }] : []),
        ...first(all)
          .filter(measuresEnergy)
          .map((d) => ({ key: d.id, title: deviceName(d), sub: d.place ? placeById.value.get(d.place)?.name : undefined, card: { type: 'energy', device: d.id } as Card })),
      ];
    case 'clock':
      return [{ key: 'clock', title: t('edit.type_clock'), card: { type: 'clock' } }];
    case 'radar':
      return [{ key: 'radar', title: t('edit.type_radar'), card: { type: 'radar' } }];
    case 'map':
      return [{ key: 'map', title: t('edit.type_map'), card: { type: 'map' } }];
    case 'activity': {
      // In a room: that room's first; elsewhere the whole home's.
      const home = homePlace.value;
      return [
        ...(place ? [{ key: place.id, title: place.name, card: { type: 'activity' } as Card }] : []),
        ...(home ? [{ key: 'home', title: t('home.whole_home'), card: (place ? { type: 'activity', place: home.id } : { type: 'activity' }) as Card }] : []),
        ...rooms.value.filter((r) => r.id !== place?.id).map((r) => ({ key: r.id, title: r.name, card: { type: 'activity', place: r.id } as Card })),
      ];
    }
    case 'filter':
      return more.value?.filterChoices(where) ?? [];
    case 'today':
      return [{ key: 'today', title: t('edit.type_today'), card: { type: 'today' } }];
    case 'plan':
      return floorChoices(drawn);
    case 'agenda':
      return [{ key: 'agenda', title: t('edit.type_agenda'), card: { type: 'agenda' } }];
    case 'chores':
      return first(all).flatMap((d) => (partFitting('list', d) ? [{ key: d.id, title: deviceName(d), sub: d.place ? placeById.value.get(d.place)?.name : undefined, card: { type: 'chores', device: d.id } as Card }] : []));
    case 'marketplace':
      return (madeCards.value ?? []).map((c) => ({ key: c.item, title: c.document.name, sub: c.document.summary, card: newMade(c) }));
    default:
      return [];
  }
}

/** The address of a web page, then the card. */
function WebAsk({ onAdd }: { onAdd: (url: string) => void }) {
  const [url, setUrl] = useState('');
  return (
    <form
      class="stack"
      onSubmit={(e) => {
        e.preventDefault();
        if (url) onAdd(url);
      }}
    >
      <WebField value="" onSet={setUrl} autoFocus />
      <p class="small muted">{t('web.about')}</p>
      <div class="cluster">
        <Button type="submit" variant="primary" disabled={!url}>
          {t('web.add')}
        </Button>
      </div>
    </form>
  );
}

/** With no card made by others here: where they come from. */
function NoneMade({ onGo }: { onGo: () => void }) {
  return (
    <p class="muted">
      {t('made.none_here')}{' '}
      {may('administer') && !away && (
        <Link href="/settings/marketplace" onClick={onGo}>
          {t('made.to_marketplace')}
        </Link>
      )}
    </p>
  );
}

/** A choice shown as the card it adds, at the size it is added at. */
function Preview({ choice, where, onPick }: { choice: Choice; where: Where; onPick: () => void }) {
  const r = choice.card.device ? resolve({ device: choice.card.device, ...(choice.card.part ? { part: choice.card.part } : {}) }) : undefined;
  const placed: Placed = { key: choice.key, card: choice.card, spec: r };
  const size = sizeOf(choice.card);
  return (
    <div class={cx('gallery-item', `g-${size}`)}>
      <span class="gallery-preview" aria-hidden="true" inert>
        <span class={cx('cell', `c-${size}`, `t-${choice.card.type}`)}>
          <CardView placed={placed} where={where} />
        </span>
      </span>
      <span class="gallery-text">
        <span class="gallery-title">{choice.title}</span>
        {choice.sub && <span class="small muted">{choice.sub}</span>}
      </span>
      <Icon name="plus" size={18} />
      <button type="button" class="gallery-pick" aria-label={choice.sub ? `${choice.title}, ${choice.sub}` : choice.title} onClick={onPick} />
    </div>
  );
}

export function Gallery() {
  const where = gallery.value;
  if (!where) return null;
  return <GalleryFor where={where} key={JSON.stringify(where)} />;
}

function GalleryFor({ where }: { where: Where }) {
  const [type, setType] = useState<CardType | null>(null);
  const r = useAutomations('routines');
  const s = useAutomations('scenes');
  const routines = [...(r ?? []).map((x) => ({ id: x.document.id, name: x.document.name, type: 'routine' as const })), ...(s ?? []).map((x) => ({ id: x.document.id, name: x.document.name, type: 'scene' as const }))];
  const place = where.place ? placeById.value.get(where.place) : undefined;
  const page = pageOf(where.page);
  const name = place?.name ?? page?.name ?? '';
  const close = () => (gallery.value = null);
  const add = (c: Choice) => {
    // A device among the favourites is starred: shown as it is in its place.
    if (where.favourites && c.card.type === 'device' && c.card.device) {
      const spec = resolve({ device: c.card.device, ...(c.card.part ? { part: c.card.part } : {}) });
      if (spec) {
        if (!isFavourite(spec)) toggleStar(spec);
        close();
        sheet.value = { where, key: `fav-${spec.key}` };
        return;
      }
    }
    // A hidden device comes back where it was (one of another home's is added).
    if (type === 'device' && where.place && c.key !== 'other-home') {
      const p = cardsOf(where).find((x) => x.key === c.key);
      if (p?.spec) toggleHidden(where.place, p.spec);
      close();
      sheet.value = { where, key: c.key };
      return;
    }
    // A device of this place already has its card: it changes to the new look rather than show twice.
    const own = where.place && c.card.device && OWN.has(c.card.type) ? cardsOf(where).find((p) => p.spec && OWN.has(p.card.type) && p.spec.device.id === c.card.device && (!c.card.part || p.spec.part.id === c.card.part)) : undefined;
    if (own) {
      const { part: _, ...rest } = c.card;
      void _;
      const next = { ...rest, ...(own.card.part ? { part: own.card.part } : {}), ...(own.card.name ? { name: own.card.name } : {}) } as Card;
      const key = setCard(where, own.key, next);
      close();
      sheet.value = { where, key: key ?? own.key };
      return;
    }
    const key = addCard(where, c.card);
    close();
    if (key) sheet.value = { where, key };
  };
  const plans = usePlans();
  const made = useMadeCards();
  const drawn = plans ? [...plans.drawn.keys()] : [];
  const choices = type ? choicesFor(type, where, routines, drawn) : [];
  const suggested = type ? [] : suggestions(where, routines, drawn);
  return (
    <Dialog
      open
      onClose={close}
      title={type ? typeName(type) : where.favourites ? t('edit.gallery_favourites') : t('edit.gallery_title', { name })}
      footer={
        type ? (
          <Button icon="back" onClick={() => setType(null)}>
            {t('common.back')}
          </Button>
        ) : (
          <Button onClick={close}>{t('common.cancel')}</Button>
        )
      }
    >
      {type === 'chat' ? (
        <ChatPick onPick={(cv) => add({ key: cv, title: '', card: { type: 'chat', options: { conversation: cv } } })} />
      ) : type === 'web' ? (
        <WebAsk onAdd={(url) => add({ key: url, title: '', card: { type: 'web', options: { url } } })} />
      ) : type === 'picture' ? (
        <div class="stack">
          <p class="muted">{t('pic.about')}</p>
          <div class="cluster">
            <PictureButton primary label={t('look.choose_picture')} onPicked={(picture) => add({ key: picture, title: '', card: { type: 'picture', options: { picture, items: [] } } })} />
          </div>
        </div>
      ) : type === 'marketplace' && !choices.length ? (
        made ? <NoneMade onGo={close} /> : <p class="muted">{t('common.loading')}</p>
      ) : type ? (
        choices.length ? (
          <div class="gallery-list">
            {choices.slice(0, 60).map((c) => (
              <Preview choice={c} where={where} onPick={() => add(c)} key={c.key} />
            ))}
          </div>
        ) : (
          type === 'plan' && plans && !plans.failed ? (
            <p class="muted">
              {t('floor.none_ask')}{' '}
              {may('configure') && (
                <Link href="/plan" onClick={close}>
                  {t('floor.draw')}
                </Link>
              )}
            </p>
          ) : (
            <p class="muted">{type === 'plan' ? t(plans ? 'floor.unread' : 'common.loading') : type === 'device' && where.place ? t('edit.none_hidden') : t('edit.none_fit')}</p>
          )
        )
      ) : null}
      {/* Multihome: the same cards made of another home's devices, folded below. */}
      {type && DEVICE_TYPES.has(type) && session.value?.multihome && !away && (
        <OtherHomes
          build={(l) => choicesFor(type, where, routines, [], l).map((c) => ({ label: c.title, sub: c.sub, data: c.card }))}
          onPick={(card) => add({ key: 'other-home', title: '', card: card as Card })}
        />
      )}
      {!type && (
        <>
          {suggested.length > 0 && (
            <section class="sheet-section">
              <h3 class="control-title">{t('edit.suggested')}</h3>
              <div class="gallery-list">
                {suggested.map((c) => (
                  <Preview choice={c} where={where} onPick={() => add(c)} key={c.key} />
                ))}
              </div>
            </section>
          )}
          <section class="sheet-section">
            <h3 class="control-title">{t('edit.all_cards')}</h3>
            <div class="gallery-types">
              {[...TYPES, ...(chatOffered() ? CHAT_TYPE : []), ...(moreOptions.value && more.value ? MORE_TYPES : [])].map((x) => (
                <button type="button" class="gallery-type" key={x.type} onClick={() => setType(x.type)}>
                  <span class="tile-icon">
                    <Icon name={x.icon} size={20} />
                  </span>
                  <span class="gallery-text">
                    <span class="gallery-title">{typeName(x.type)}</span>
                    <span class="small muted">{t(`edit.about_${x.type}`)}</span>
                  </span>
                </button>
              ))}
            </div>
          </section>
        </>
      )}
    </Dialog>
  );
}
