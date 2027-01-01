// Automation: rules, routines, scenes and recipes, each with its state
// (on or off, running, last run and how it ended, whether it needs the
// internet). Rules are switched on and off here; routines and scenes run
// from here; a rule's runs open as stories; recipes are used from here.
// Drafts of AI assistants come first, with who drafted them and why; they
// are switched on in the editor. Labels are set from a document's row, and a
// new one is put on several at once from the row of labels above the list.
// A rule that reads the home's energy figures while energy is off says why
// it does not fire (`AutomationEntry.state.energy_off`).
import { useEffect, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { api, ApiError, request } from '../api/client';
import type { AutomationEntry, AutomationType, RuleHealth } from '../api/types';
import { confirm, Dialog } from '../kit/dialog';
import { FitRow, type FitPart } from '../kit/fit';
import { Icon, type IconName } from '../kit/icons';
import { Button, Empty, IconButton, LinkButton, PageHead, Pill, Switch, TextField, SwitchRow, type Tone } from '../kit/kit';
import { errorText } from '../state/errors';
import { onTopic, upsertOperation, useTopics } from '../state/live';
import { DependsOn } from '../home/fromHome';
import { useHunches } from '../state/hunches';
import { mayRun } from '../state/run-right';
import { energyOn, loadPeople, may, people } from '../state/system';
import { toast } from '../state/toasts';
import { compare, isoDuration, isoSeconds, relative } from '../text/format';
import { t } from '../text/t';
import { LabelsDialog, NewLabelDialog, type Labelled } from './labels';
import { RecentRuns, stopRuns, type Named } from './runsBrief';
import { lazyPart } from '../kit/lazy';

/** The Lighting tab: each room's Room Lighting (RoomLighting.tsx), loaded when shown. */
const LightingList = lazyPart(() => import('./RoomLighting').then((m) => m.LightingList));
/** Share of a recipe of the home's own, loaded when first opened (settings/Share.tsx). */
const ShareDialog = lazyPart(() => import('./settings/Share').then((m) => m.ShareDialog));

/** A rule put away in the archive. */
const isArchived = (e: AutomationEntry) => !!(e.document as unknown as Doc).archived;
import '../styles/pages.css';

const TYPES: { id: AutomationType; icon: IconName }[] = [
  { id: 'rules', icon: 'bolt' },
  { id: 'routines', icon: 'list' },
  { id: 'scenes', icon: 'grid' },
  { id: 'recipes', icon: 'book' },
];

interface Doc {
  id: string;
  name: string;
  description?: string;
  enabled?: boolean;
  parameters?: { name: string; type: string; title?: string; unit?: string; initial?: Record<string, unknown> }[];
  [k: string]: unknown;
}

const RESULT_TONE: Record<string, Tone> = { finished: 'ok', finished_with_problems: 'warn', stopped: 'neutral', error: 'danger' };

/** A routine's parameters as a small form; a value is sent as an expression of its type. */
function RunDialog({ type, doc, onClose }: { type: AutomationType; doc: Doc; onClose: () => void }) {
  const params = doc.parameters ?? [];
  const [values, setValues] = useState<Record<string, string | boolean>>(() =>
    Object.fromEntries(
      params.map((p) => {
        const i = p.initial ?? {};
        if (p.type === 'boolean') return [p.name, i.bool === true];
        if (p.type === 'duration') return [p.name, String(Math.round(isoSeconds(i.duration as string) / 60) || '')];
        return [p.name, String(i.number ?? i.text ?? i.time_of_day ?? '')];
      }),
    ),
  );
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    const args: Record<string, unknown> = {};
    for (const p of params) {
      const v = values[p.name];
      if (v === '' || v === undefined) continue;
      if (p.type === 'boolean') args[p.name] = { bool: !!v };
      else if (p.type === 'number' || p.type === 'integer') args[p.name] = { number: Number(v), ...(p.unit ? { unit: p.unit } : {}) };
      else if (p.type === 'duration') args[p.name] = { duration: isoDuration(Number(v) * 60) };
      else if (p.type === 'time_of_day') args[p.name] = { time_of_day: v };
      else args[p.name] = { text: v };
    }
    try {
      upsertOperation(await api.run(type, doc.id, { args }));
      toast({ tone: 'ok', text: t('automation.started', { name: doc.name }) });
      onClose();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={doc.name}
      onSubmit={run}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" icon="play" busy={busy}>
            {t('automation.run')}
          </Button>
        </>
      }
    >
      {params.map((p) => {
        const label = p.title ?? p.name;
        if (p.type === 'boolean') return <SwitchRow key={p.name} label={label} checked={!!values[p.name]} onChange={(v) => setValues({ ...values, [p.name]: v })} />;
        return (
          <TextField
            key={p.name}
            label={p.type === 'duration' ? `${label} (${t('automation.minutes')})` : label}
            type={p.type === 'time_of_day' ? 'time' : p.type === 'number' || p.type === 'integer' || p.type === 'duration' ? 'number' : 'text'}
            value={String(values[p.name] ?? '')}
            onValue={(v) => setValues({ ...values, [p.name]: v })}
          />
        );
      })}
    </Dialog>
  );
}

function Item({ type, entry, reload, named, onLabels, own = false }: { type: AutomationType; entry: AutomationEntry; reload: () => void; named: Named; onLabels: () => void; own?: boolean }) {
  const doc = entry.document as unknown as Doc;
  const st = entry.state ?? {};
  const archived = type === 'rules' && !!doc.archived;
  // Archived, a rule is off and stays off; out of the archive, it is off until turned on.
  const archive = async (on: boolean) => {
    const { archived: _was, ...rest } = doc;
    try {
      await api.saveAutomation(type, doc.id, on ? { ...rest, enabled: false, archived: true } : { ...rest, enabled: false });
      toast({ tone: 'ok', text: t(on ? 'automation.archived_toast' : 'automation.unarchived_toast', { name: doc.name }) });
      reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const [running, setRunning] = useState(false);
  const [runsOpen, setRunsOpen] = useState(false);
  const [sharing, setSharing] = useState(false);
  // A recipe's Export downloads the file Share gives, as the core writes it.
  const exportIt = async () => {
    try {
      const { exportRecipe } = await import('./settings/Share');
      await exportRecipe(doc.id);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const hasRuns = type === 'rules' || type === 'routines';
  const stopAll = async () => {
    if (!(await confirm({ title: t('run.stop_title', { name: doc.name }), text: t('run.stop_text', { count: st.running ?? 0 }), yes: t('run.stop'), danger: true }))) return;
    await stopRuns(type, doc.id);
  };
  const edit = may('configure');
  const href = type === 'recipes' ? `/automation/recipes/${doc.id}` : `/automation/${type}/${doc.id}`;
  const draft = st.draft;
  const toggle = async (on: boolean) => {
    try {
      await api.saveAutomation(type, doc.id, { ...doc, enabled: on });
      reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const runNow = async () => {
    if (doc.parameters?.length) return setRunning(true);
    try {
      upsertOperation(await api.run(type, doc.id));
      toast({ tone: 'ok', text: type === 'scenes' ? t('automation.applied', { name: doc.name }) : t('automation.started', { name: doc.name }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const remove = async () => {
    if (!(await confirm({ title: t('automation.delete_title', { name: doc.name }), text: st.used_by?.length ? t('automation.used_by', { names: st.used_by.join(', ') }) : undefined, yes: t('common.delete'), danger: true }))) return;
    try {
      await api.deleteAutomation(type, doc.id);
      reload();
    } catch (e) {
      toast({ tone: 'warn', text: e instanceof ApiError && e.code === 'conflict' ? t('automation.in_use') : errorText(e) });
    }
  };
  return (
    <li class="auto-item">
      <Link href={edit || type === 'recipes' ? href : `/automation/${type}/${doc.id}/runs`} class="auto-main">
        <span class="row-title">{doc.name}</span>
        {draft ? (
          <span class="row-sub">
            {t('automation.drafted', { name: draft.assistant, person: people.value?.find((x) => x.id === draft.person)?.name ?? t('cause.someone') })}: {draft.why}
          </span>
        ) : (
          doc.description && <span class="row-sub">{doc.description}</span>
        )}
        {st.energy_off && !energyOn.value && <span class="row-sub">{t('automation.energy_off')}</span>}
        <span class="auto-state">
          {draft && (
            <Pill tone="accent" icon="sparkles">
              {t('automation.draft')}
            </Pill>
          )}
          {archived && <Pill icon="archive">{t('automation.archived_one')}</Pill>}
          {/* Three things, in this order: whether it is on, whether it runs now, how it last ran. */}
          {type === 'rules' && !archived && !draft && (doc.enabled !== false ? <Pill tone="ok">{t('automation.on')}</Pill> : <Pill>{t('automation.off')}</Pill>)}
          {(type === 'rules' || type === 'routines') &&
            (st.running ? (
              <Pill tone="info" icon="play">
                {t('automation.running_now', { count: st.running })}
              </Pill>
            ) : (
              <span class="auto-idle">{t('automation.idle')}</span>
            ))}
          {st.last_run && (
            <span>
              {t('automation.last_run', { when: relative(st.last_run) })}
              {st.last_result && (
                <>
                  {' · '}
                  <Pill tone={RESULT_TONE[st.last_result] ?? 'neutral'}>{t(`result.${st.last_result}`)}</Pill>
                </>
              )}
            </span>
          )}
          {type === 'rules' && !st.last_run && <span>{t('automation.never_ran')}</span>}
          {st.needs_internet && <Pill tone="warn" icon="globe">{t('automation.needs_internet')}</Pill>}
          <DependsOn links={st.depends_on} />
          {st.protected && <Pill tone="info" icon="shield">{t('automation.protected')}</Pill>}
          {st.recipe_update && <Pill tone="accent" icon="refresh">{t('automation.recipe_changed')}</Pill>}
          {(doc.labels as string[] | undefined)?.map((l) => (
            <Pill key={l} icon="hash">
              {l}
            </Pill>
          ))}
        </span>
      </Link>
      <span class="auto-actions">
        {hasRuns && !!st.running && !archived && mayRun() && <IconButton icon="stop" size="sm" label={t('run.stop_all')} onClick={() => void stopAll()} />}
        {hasRuns && (
          <IconButton icon={runsOpen ? 'up' : 'history'} size="sm" label={t('automation.recent_runs')} onClick={() => setRunsOpen(!runsOpen)} />
        )}
        {(type === 'routines' || type === 'scenes') && !draft && mayRun() && <IconButton icon="play" size="sm" label={type === 'scenes' ? t('automation.apply') : t('automation.run')} onClick={runNow} />}
        {type !== 'recipes' && edit && !draft && <IconButton icon="hash" size="sm" label={t('automation.labels_of', { name: doc.name })} onClick={onLabels} />}
        {type === 'rules' && edit && !draft && !archived && <IconButton icon="archive" size="sm" label={t('automation.archive')} onClick={() => void archive(true)} />}
        {archived && edit && <IconButton icon="undo" size="sm" label={t('automation.unarchive')} onClick={() => void archive(false)} />}
        {edit && type !== 'recipes' && <IconButton icon="trash" size="sm" label={t('common.delete')} onClick={remove} />}
        {type === 'rules' && edit && !draft && !archived && <Switch size="sm" checked={doc.enabled !== false} onChange={toggle} label={t('automation.enabled', { name: doc.name })} />}
        {type === 'recipes' && own && <IconButton icon="arrowdown" size="sm" label={t('automation.export', { name: doc.name })} onClick={() => void exportIt()} />}
        {type === 'recipes' && own && <IconButton icon="globe" size="sm" label={t('automation.share', { name: doc.name })} onClick={() => setSharing(true)} />}
        {type === 'recipes' && (
          <LinkButton href={href} size="sm" variant="primary">
            {t('automation.use')}
          </LinkButton>
        )}
      </span>
      {runsOpen && <RecentRuns type={type} id={doc.id} when={doc.when as { id?: string; kind?: string }[] | undefined} mayStop={mayRun() && !archived} named={named} />}
      {running && <RunDialog type={type} doc={doc} onClose={() => setRunning(false)} />}
      {sharing && <ShareDialog kind="recipe" id={doc.id} onClose={() => setSharing(false)} />}
    </li>
  );
}

/** "Needs a look": shown when a rule or routine has something to look at; the list loads on "Show". */
function Health({ type }: { type: AutomationType }) {
  const [health, setHealth] = useState<RuleHealth | null>(null);
  const [List, setList] = useState<typeof import('./health') | null>(null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    let live = true;
    api.ruleHealth().then(
      (h) => live && setHealth(h),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [type]);
  const docs = (health?.documents ?? []).filter((d) => (type === 'routines' ? d.type === 'routine' : d.type === 'rule'));
  if (!health || !docs.length) return null;
  const show = () => {
    setOpen(!open);
    if (!List) void import('./health').then((m) => setList(m));
  };
  return (
    <div class="health-card" role="status">
      <div class="health-head">
        <Icon name="warn" size={18} />
        <span class="health-title">{t(type === 'routines' ? 'health.title_routines' : 'health.title', { count: docs.length })}</span>
        <Button size="sm" variant="ghost" onClick={show} aria-expanded={open}>
          {open ? t('health.hide') : t('health.show')}
        </Button>
      </div>
      {open && List && <List.HealthList health={{ ...health, documents: docs }} />}
    </div>
  );
}

/** Hunches above the rules (`home/Hunches.tsx`, a chunk of its own), for a person who may configure the home. */
function Hunches() {
  useHunches();
  const [m, setM] = useState<typeof import('../home/Hunches') | null>(null);
  useEffect(() => {
    if (!m) void import('../home/Hunches').then(setM);
  }, []);
  return m ? <m.AutomationHunches /> : null;
}

export function AutomationPage({ params }: { params: { type?: string } }) {
  const [, go] = useLocation();
  const type = (TYPES.find((x) => x.id === params.type)?.id ?? 'rules') as AutomationType;
  // Room Lighting is a tab of its own, not a kind of document.
  const lighting = params.type === 'lighting';
  const [list, setList] = useState<AutomationEntry[] | null>(null);
  const [error, setError] = useState<ApiError | null>(null);
  const [labelling, setLabelling] = useState<Labelled | 'new' | null>(null);
  // One label at a time, remembered per kind of document on this browser.
  const [label, setLabelState] = useState<string | null>(() => {
    try {
      return localStorage.getItem(`homesm.auto.label.${type}`);
    } catch {
      return null;
    }
  });
  const setLabel = (l: string | null) => {
    setLabelState(l);
    try {
      if (l) localStorage.setItem(`homesm.auto.label.${type}`, l);
      else localStorage.removeItem(`homesm.auto.label.${type}`);
    } catch {
      /* not kept */
    }
  };
  const labelsOf = (e: AutomationEntry) => ((e.document as unknown as Doc).labels as string[] | undefined) ?? [];
  const allLabels = [...new Set((list ?? []).flatMap(labelsOf))].sort(compare);
  const NONE = '\u0000';
  // Names of the documents listed, for who started or stopped a run.
  const names = new Map((list ?? []).map((e) => [(e.document as unknown as Doc).id, (e.document as unknown as Doc).name as string]));
  const kindHere = type === 'routines' ? 'routine' : 'rule';
  const named: Named = (kind, id) => (kind === kindHere ? names.get(id) : undefined);
  const shown = (list ?? []).filter((e) => !label || !allLabels.length || (label === NONE ? !labelsOf(e).length : labelsOf(e).includes(label)));
  useTopics('rules');
  // The recipes installed items put in this home, which are not the home's own to share.
  const [fromItems, setFromItems] = useState<Set<string> | null>(null);
  useEffect(() => {
    if (type !== 'recipes' || !may('administer')) return;
    request<{ items: { kind: string; installed?: { files: { as: string }[] } }[] }>('GET', '/marketplace').then(
      (m) => setFromItems(new Set(m.items.filter((i) => i.kind === 'recipe').flatMap((i) => i.installed?.files.map((f) => f.as) ?? []))),
      // Without the list, which recipes are the home's own is not known: none is offered.
      () => setFromItems(null),
    );
  }, [type]);
  const ownRecipe = (e: AutomationEntry) => type === 'recipes' && may('administer') && !!fromItems && !fromItems.has((e.document as unknown as Doc).id);
  const load = () =>
    api.automation(type).then(
      (l) => {
        setList(l.sort((a, b) => Number(!a.state?.draft) - Number(!b.state?.draft) || compare((a.document as unknown as Doc).name, (b.document as unknown as Doc).name)));
        setError(null);
      },
      (e) => {
        setList([]);
        setError(e instanceof ApiError ? e : new ApiError(0, 'internal'));
      },
    );
  useEffect(() => {
    setList(null);
    void load();
    void loadPeople();
    let timer: ReturnType<typeof setTimeout> | undefined;
    // Runs start and end on the `rules` topic; the list is read again once things settle.
    const off = onTopic('rules', (m) => {
      if (m.type !== 'changed') return;
      clearTimeout(timer);
      timer = setTimeout(load, 600);
    });
    return () => {
      off();
      clearTimeout(timer);
    };
  }, [type]);
  const edit = may('configure');
  // Those the row has no room for are behind its "More": a screen reader still hears how many there are.
  const kinds = [...TYPES.map((x) => ({ id: x.id as string, icon: x.icon, text: t(`automation.${x.id}`) })), { id: 'lighting', icon: 'light' as const, text: t('automation.lighting') }];
  const tabs = kinds.map(({ id, icon, text }, i): FitPart => {
    const on = lighting ? id === 'lighting' : id === type;
    const open = () => go(`/automation/${id}`);
    return {
      id,
      row: (
        <button type="button" role="tab" class="tab" aria-selected={on} aria-posinset={i + 1} aria-setsize={kinds.length} onClick={open}>
          <Icon name={icon} size={16} />
          {text}
        </button>
      ),
      more: [{ icon, text, run: open }],
      keep: on ? 2 : undefined,
    };
  });
  return (
    <div class="page">
      <PageHead
        title={t('nav.automation')}
        sub={lighting ? t('automation.intro_lighting') : t(`automation.intro_${type}`)}
        actions={
          edit &&
          !lighting &&
          type !== 'recipes' && (
            <LinkButton href={`/automation/${type}/new`} icon="plus" variant="primary" size="sm">
              {t(`automation.new_${type}`)}
            </LinkButton>
          )
        }
      />
      <div class="tabs auto-tabs">
        <FitRow parts={tabs} gap={4} button="tab" list={{ role: 'tablist', 'aria-label': t('nav.automation') }} />
      </div>
      {lighting ? (
        <LightingList />
      ) : list === null ? (
        <div aria-busy="true" />
      ) : error && error.status !== 0 && list.length === 0 ? (
        <Empty icon="bolt" title={error.status === 404 || error.status === 405 ? t('automation.unavailable_title') : errorText(error)}>
          {error.status === 404 || error.status === 405 ? t('automation.unavailable') : undefined}
        </Empty>
      ) : !list.length ? (
        <Empty
          icon={TYPES.find((x) => x.id === type)!.icon}
          title={t(`automation.empty_${type}`)}
          action={
            edit &&
            type !== 'recipes' && (
              <LinkButton href={`/automation/${type}/new`} icon="plus" variant="primary">
                {t(`automation.new_${type}`)}
              </LinkButton>
            )
          }
        >
          {t(`automation.empty_${type}_text`)}
        </Empty>
      ) : (
        <>
        {(type === 'rules' || type === 'routines') && <Health type={type} />}
        {type === 'rules' && edit && <Hunches />}
        {type !== 'recipes' && (allLabels.length > 0 || edit) && (
          <div class="cluster auto-labels" role="group" aria-label={t('automation.labels')}>
            {allLabels.length > 0 ? (
              <>
                <button type="button" class="chip" aria-pressed={!label} onClick={() => setLabel(null)}>
                  {t('automation.labels_all')}
                </button>
                {allLabels.map((l) => (
                  <button type="button" class="chip" key={l} aria-pressed={label === l} onClick={() => setLabel(l)}>
                    {l} <span class="muted">{list.filter((e) => labelsOf(e).includes(l)).length}</span>
                  </button>
                ))}
                <button type="button" class="chip" aria-pressed={label === NONE} onClick={() => setLabel(NONE)}>
                  {t('automation.labels_none')}
                </button>
              </>
            ) : (
              <span class="muted small">{t('automation.labels_hint_none')}</span>
            )}
            {edit && (
              <button type="button" class="chip chip-add" onClick={() => setLabelling('new')}>
                <Icon name="plus" size={14} />
                {t('automation.label_new')}
              </button>
            )}
          </div>
        )}
        <ul class="auto-list">
          {shown.filter((e) => !isArchived(e)).map((e) => (
            <Item type={type} entry={e} reload={load} named={named} onLabels={() => setLabelling(e.document as unknown as Labelled)} own={ownRecipe(e)} key={(e.document as unknown as Doc).id} />
          ))}
        </ul>
        {shown.some(isArchived) && (
          <details class="auto-archived">
            <summary>{t('automation.archived_count', { count: shown.filter(isArchived).length })}</summary>
            <p class="muted small">{t('automation.archived_text')}</p>
            <ul class="auto-list">
              {shown.filter(isArchived).map((e) => (
                <Item type={type} entry={e} reload={load} named={named} onLabels={() => setLabelling(e.document as unknown as Labelled)} key={(e.document as unknown as Doc).id} />
              ))}
            </ul>
          </details>
        )}
        </>
      )}
      {labelling === 'new' && <NewLabelDialog type={type} docs={(list ?? []).filter((e) => !e.state?.draft).map((e) => e.document as unknown as Labelled)} onClose={() => setLabelling(null)} onSaved={() => void load()} />}
      {labelling && labelling !== 'new' && <LabelsDialog type={type} doc={labelling} known={allLabels} onClose={() => setLabelling(null)} onSaved={() => void load()} />}
    </div>
  );
}
