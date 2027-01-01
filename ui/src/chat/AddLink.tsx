// What "+" beside the writing field opens (docs/development/ui.md, "Chat"): a
// sheet with a picture or photo first, where a message may take one now, then
// each kind of the home's own things the person has any of. A kind opens the
// app's own picker of such things (editor/pick.tsx), and what is chosen
// there is linked by the message. A part of its own, loaded when "+" is first
// pressed.
import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device } from '../api/types';
import { pick, PickHost } from '../editor/pick';
import { Dialog } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { type Choice, partChoice } from '../editor/home';
import { floorGroups, has, tilesOf } from '../home/model';
import { errorText } from '../state/errors';
import { devices, places, useTopics } from '../state/live';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { compare } from '../text/format';
import { t } from '../text/t';
import type { Part } from './api';
import { documentChoices, type DocumentKind, DOCUMENTS } from './documents';

/** Links to the home's own things in one message at most, as the core takes them. */
export const LINKS_MAX = 5;

/** The camera, as the kit's icons are drawn: this sheet's own, so the first load does not carry it. */
const CAMERA = 'M3 8a2 2 0 0 1 2-2h2.5L9 4h6l1.5 2H19a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM12 10a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z';

/** One row of the sheet: what may be added. */
function Offer({ icon, title, onClick }: { icon: ComponentChildren; title: string; onClick: () => void }) {
  return (
    <button type="button" class="row row-link" onClick={onClick}>
      <span class="row-icon">{icon}</span>
      <span class="row-text">
        <span class="row-title">{title}</span>
      </span>
      <Icon name="right" size={16} class="row-chevron" />
    </button>
  );
}

const isList = (d: Device) => d.module === 'lists';
const isCalendar = (d: Device) => d.parts.some((p) => has(p, 'calendar'));

/** The lists the person sees, by name, less the hidden ones, as the Lists page leaves them out. */
const listChoices = (): Choice<Part>[] =>
  (devices.value ?? [])
    .filter((d) => isList(d) && !d.hidden)
    .sort((a, b) => compare(a.name, b.name))
    .map((d) => ({ label: d.name, data: { kind: 'ref', to: 'list', id: d.id, alt: d.name } }));

/** The devices the person sees, in their rooms: one with several switches by each of them, as the Home page draws them. */
const deviceChoices = (): Choice<Part>[] =>
  (devices.value ?? [])
    .filter((d) => !isList(d) && !isCalendar(d) && !d.hidden)
    .flatMap((d) => {
      const all = tilesOf(d);
      return all.map(({ part }) => {
        const one = partChoice(d, part);
        const data: Part = { kind: 'ref', to: 'device', id: d.id, ...(all.length > 1 ? { part: part.id } : {}), alt: all.length > 1 ? one.label : d.name };
        return { ...one, data };
      });
    });

/** The home's rooms by floor, as the home screen has them. */
const roomChoices = (): Choice<Part>[] =>
  floorGroups.value.flatMap((g) => g.rooms.map((r) => ({ label: r.name, group: g.floor?.name, data: { kind: 'ref', to: 'place', id: r.id, alt: r.name } as Part })));

/** What each is called on the page. */
const TITLES = { routine: 'cards.routine', scene: 'cards.scene', rule: 'nav.automation' } as const;
type Documents = Record<DocumentKind, Choice<Part>[]>;
/** The home's routines, scenes and, for who sees rules, automations, as they were read last. */
let known: Partial<Documents> | undefined;

/** They are read each time the sheet opens, since only the kinds there are any of are offered; until then those known before. */
function useDocuments(): Partial<Documents> | undefined {
  const [all, setAll] = useState(known);
  useEffect(() => {
    let here = true;
    const kinds = (Object.keys(DOCUMENTS) as DocumentKind[]).filter((to) => to !== 'rule' || may('configure'));
    const read = (to: DocumentKind) =>
      api
        .automation(DOCUMENTS[to].path)
        .then((l) => documentChoices(to, l))
        .catch(() => known?.[to]);
    void Promise.all(kinds.map(read)).then((lists) => {
      known = Object.fromEntries(kinds.map((to, i) => [to, lists[i]]));
      if (here) setAll(known);
    });
    return () => void (here = false);
  }, []);
  return all && !may('configure') ? { ...all, rule: undefined } : all;
}

/** The sheet opens once it is known what the home has, so that no row comes in under a finger, and after this long at the latest. */
const WAIT_MS = 300;

/** Whether two links lead to the same thing. */
const same = (a: Part, b: Part) => a.to === b.to && a.id === b.id && a.part === b.part && a.calendar === b.calendar && a.occurrence === b.occurrence;

/** `picture` opens the device's own chooser, in the press itself; `taken` is what the message links already; `done` is called once the sheet has done its work, with what was chosen. */
export function AddSheet({ picture, taken, done }: { picture?: () => void; taken: Part[]; done: (p?: Part) => void }) {
  const [picking, setPicking] = useState(false);
  // The rooms the picker sorts the devices by: chat has no other use for them.
  useTopics('places');
  const documents = useDocuments();
  const [waited, setWaited] = useState(false);
  useEffect(() => {
    const id = setTimeout(() => setWaited(true), WAIT_MS);
    return () => clearTimeout(id);
  }, []);
  const ready = waited || (!!places.value && !!documents);
  const link = async (title: string, choices: () => Choice<Part>[] | Promise<Choice<Part>[]>) => {
    if (taken.length >= LINKS_MAX) {
      toast({ tone: 'warn', text: t('chat.thing.most') });
      done();
      return;
    }
    try {
      const items = await choices();
      setPicking(true);
      const p = await pick<Part>({ kind: 'list', title, items });
      done(p && !taken.some((x) => same(x, p)) ? p : undefined);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
      done();
    }
  };
  const seen = (devices.value ?? []).filter((d) => !d.hidden);
  /** A kind of the home's own things, where the person has any of it. */
  const kind = (any: unknown, icon: IconName, title: string, choices: () => Choice<Part>[] | Promise<Choice<Part>[]>) =>
    any ? <Offer icon={<Icon name={icon} size={18} />} title={title} onClick={() => void link(title, choices)} /> : null;
  return (
    <>
      <Dialog open={ready && !picking} onClose={() => !picking && done()} title={t('chat.thing.add')} size="sm">
        <div class="list">
          {picture && (
            <Offer
              icon={
                <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" aria-hidden="true" focusable="false">
                  <path d={CAMERA} />
                </svg>
              }
              title={t('chat.thing.picture')}
              onClick={() => {
                picture();
                done();
              }}
            />
          )}
          {kind(seen.some(isList), 'checklist', t('kind.list'), listChoices)}
          {kind(seen.some((d) => !isList(d) && !isCalendar(d)), 'chip', t('edit.device'), deviceChoices)}
          {kind((devices.value ?? []).some(isCalendar), 'calendar', t('cal.untitled'), () => import('./events').then((m) => m.eventChoices()))}
          {kind(floorGroups.value.length, 'room', t('device.room'), roomChoices)}
          {(['routine', 'scene', 'rule'] as const).map((to) => kind(documents?.[to]?.length, DOCUMENTS[to].icon, t(TITLES[to]), () => documents?.[to] ?? []))}
        </div>
      </Dialog>
      <PickHost />
    </>
  );
}
