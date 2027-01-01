// Lists, from the main menu. First (/lists): Today and Mine across every
// list (lists/todo/Today.tsx), then every list the person may see, by kind
// (shopping, to-do, chores), each with how many items are to do and how
// many are due, live from the list's own values, the home's main list of a
// kind first and marked when the kind has more than one; and adding a list
// for someone who may. The kinds and which list is the main one follow the
// topic `lists` (lists/todo/store.ts), so a kind changed elsewhere shows at
// once. Second
// (/lists/<id>): one list, with its items (lists/ListPanel.tsx), and for
// someone who may configure it, its settings: its kind, whether it is the
// main list of its kind, import and export, and its name, room and removal
// on its device page; for anyone else, import and export alone; below it,
// the person's "More options" (lists/more/), for anyone who may change its
// items.
import { useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Device } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Empty, IconButton, LinkButton, PageHead, Pill } from '../kit/kit';
import { lazyPage, lazyPart } from '../kit/lazy';
import { homePlace, placeName } from '../home/model';
import { KIND_ICON, KINDS, type Kind, type List } from '../lists/api';
import { useOverview } from '../lists/todo/store';
import { TodayAndMine } from '../lists/todo/Today';
import { ListPanel } from '../lists/ListPanel';
import { MoreSwitch } from '../lists/more/marks';
import { devices, reading, useTopics } from '../state/live';
import { demo, may } from '../state/system';
import { compare } from '../text/format';
import { t } from '../text/t';
import '../styles/pages.css';

const ListDialog = lazyPage(() => import('../lists/dialogs').then((x) => x.ListDialog));
const ListSettings = lazyPage(() => import('../lists/dialogs').then((x) => x.ListSettings));
// Import and export for someone who may not change the list's settings.
const ListFilesDialog = lazyPart(() => import('../lists/out/Files').then((x) => x.ListFilesDialog));

/** The part of a list device that holds its list. */
const listPart = (d: Device) => d.parts.find((p) => p.capabilities.some((c) => c.capability === 'list'));

/** The lists the person sees, by name. */
function listsOf(all: Device[]): Device[] {
  return all.filter((d) => !d.hidden && !!listPart(d)).sort((a, b) => compare(a.name, b.name));
}

function count(d: Device, value: 'open' | 'due'): number {
  const part = listPart(d);
  const r = part ? reading(d.id, part.id, 'list', value).value : undefined;
  return typeof r?.data === 'number' ? r.data : 0;
}

function ListCard({ d, main }: { d: Device; main: boolean }) {
  const open = count(d, 'open');
  const due = count(d, 'due');
  const place = d.place ? placeName(d.place) : '';
  return (
    <Link href={`/lists/${encodeURIComponent(d.id)}`} class="card net-card">
      <div class="module-head">
        <span class="row-text">
          <span class="row-title">{d.name}</span>
          <span class="row-sub">{open ? t('list.to_do', { count: open }) : t('list.nothing')}</span>
          {place && <span class="row-sub">{place}</span>}
        </span>
        <span class="list-card-marks">
          {main && <Pill tone="accent">{t('lists.main')}</Pill>}
          {due > 0 && <Pill tone="warn">{t('list.due', { count: due })}</Pill>}
        </span>
      </div>
    </Link>
  );
}

export function ListsPage() {
  const all = devices.value;
  const shown = all ? listsOf(all) : [];
  useTopics('devices', 'places', ...shown.map((d) => `values:${d.id}`));
  const [adding, setAdding] = useState(false);
  const about: Map<string, List> = useOverview()?.lists ?? new Map();
  if (!all) return <div class="page" aria-busy="true" />;
  const configure = may('configure', { place: homePlace.value?.id });
  const add = configure && (
    <Button variant="primary" icon="plus" onClick={() => setAdding(true)}>
      {t('list.new')}
    </Button>
  );
  const kindOf = (d: Device): Kind => about.get(d.id)?.kind ?? 'todo';
  const groups = KINDS.map((k) => {
    const of = shown.filter((d) => kindOf(d) === k);
    // The main list first, the others by name.
    of.sort((a, b) => Number(!!about.get(b.id)?.default) - Number(!!about.get(a.id)?.default));
    return [k, of] as const;
  }).filter(([, of]) => of.length > 0);
  return (
    <div class="page">
      <PageHead title={t('nav.lists')} sub={shown.length ? t('lists.intro') : undefined} actions={shown.length ? add : undefined} />
      {!shown.length ? (
        <Empty icon="checklist" title={t('lists.none')} action={add || undefined}>
          {configure ? t('lists.none_text') : t('lists.none_ask')}
        </Empty>
      ) : (
        <div class="lists-kinds">
          <TodayAndMine />
          {groups.map(([k, of]) => (
            <section class="lists-kind" key={k} aria-labelledby={`lists-${k}`}>
              <h2 class="lists-kind-title" id={`lists-${k}`}>
                <Icon name={KIND_ICON[k]} size={18} />
                {t(`lists.kind.${k}`)}
                <span class="count">{of.length}</span>
              </h2>
              <div class="module-grid">
                {of.map((d) => (
                  <ListCard key={d.id} d={d} main={of.length > 1 && !!about.get(d.id)?.default} />
                ))}
              </div>
            </section>
          ))}
        </div>
      )}
      {adding && <ListDialog onClose={() => setAdding(false)} />}
    </div>
  );
}

export function ListPage({ params }: { params: { id: string } }) {
  useTopics('devices', 'places');
  const [info, setInfo] = useState<List | null>(null);
  const [settings, setSettings] = useState(false);
  const [files, setFiles] = useState(false);
  const all = devices.value;
  if (!all) return <div class="page" aria-busy="true" />;
  const d = all.find((x) => x.id === params.id && !!listPart(x));
  if (!d) {
    return (
      <div class="page">
        <PageHead title={t('nav.lists')} back="/lists" />
        <Empty icon="search" title={t('lists.gone')} action={<LinkButton href="/lists">{t('nav.lists')}</LinkButton>} />
      </div>
    );
  }
  const control = may('control', { device: d.id, place: d.place }) && !d.firmware_required;
  const configure = may('configure', { device: d.id, place: d.place });
  const sub = [info ? t(`lists.kind.${info.kind}`) : '', d.place ? placeName(d.place) : '', control ? '' : t('lists.see_only')].filter(Boolean).join(' · ');
  return (
    <div class="page">
      <PageHead
        title={d.name}
        sub={sub || undefined}
        back="/lists"
        actions={
          info &&
          (configure ? (
            <IconButton icon="sliders" label={t('list.settings')} variant="ghost" onClick={() => setSettings(true)} />
          ) : (
            // Nothing is written out in a demo told in another language (lists/out/Files.tsx), nor brought in by who only looks.
            (control || !demo.value?.translated()) && <IconButton icon="page" label={t('listout.title')} variant="ghost" onClick={() => setFiles(true)} />
          ))
        }
      />
      <div class="card">
        <ListPanel device={d} control={control} kind={info?.kind} onList={setInfo} />
      </div>
      {control && <MoreSwitch hint />}
      {files && info && <ListFilesDialog list={{ ...info, name: d.name }} control={control} onClose={() => setFiles(false)} />}
      {settings && info && <ListSettings list={{ ...info, name: d.name }} onClose={() => setSettings(false)} onDone={(l) => setInfo((cur) => (cur ? { ...cur, ...l, items: cur.items } : l))} />}
    </div>
  );
}
