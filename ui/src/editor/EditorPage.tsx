// The rule editor: rules, routines and scenes built from cards that read as
// sentences, at a simple level (when, if, then) or an advanced one (waits,
// repeats, branches, steps side by side, variables, modes), or as text. It
// checks the document with the core while it is built and shows each problem
// on its card; a dry run says what would happen now, a replay what it would
// have done on past days (its own chunk). Recipes open here with their blanks
// to fill, and drafts of AI assistants with who drafted them and why, to
// switch on (save) or delete. A rule whose triggers or conditions read the
// home's Energy device while energy is off says that it does not fire until
// energy is turned on: as the core says of the rule saved
// (`state.energy_off`), and as the rule being built says.
import type { ComponentType, JSX } from 'preact';
import { effect, signal } from '@preact/signals';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, ApiError } from '../api/client';
import { lazyPart } from '../kit/lazy';
import type { AutomationEntry, AutomationType, Trace } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Card, Empty, IconButton, PageHead, Pill, Segmented, Switch, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { devices, onOperation, useTopics } from '../state/live';
import { DependsOn } from '../home/fromHome';
import { technical } from '../state/menu';
import { answerHunch, fromHunch } from '../state/hunches';
import { energyOn, loadPeople } from '../state/system';
import { loadZones } from '../people/whereabouts';
import { toast } from '../state/toasts';
import { shown } from '../state/commands';
import { t } from '../text/t';
import { useHomeValues } from '../home/feeds';
import type { Block, BlockFormProps } from './blocks';
import { ChatUnread, Conditions, problemText, Settings, Steps, Triggers } from './cards';
import type { DraftProps } from './draft';
import { emptyDoc, emptySlots, fillIds, pointer, slug, type Doc, type Node } from './doc';
import { allParts, partChoices } from './home';
import { pick, PickHost } from './pick';
import { cardPlaces } from './say';
import { flowAlert, hasLinks, looseCount, withoutLoose } from './flowstate';
import { canRedo, canUndo, cardPointers, dirty, doc, edit, level, loadKnown, owner, problems, recipeMode, redo, replace, ruleIds, start, undo } from './state';
import type { StoryProps } from './Runs';
import { chatHeld, chatHere, chatOn, loadConvs } from './chat';
import './editor.css';

const TYPE_OF: Record<string, Doc['type']> = { rules: 'rule', routines: 'routine', scenes: 'scene', recipes: 'recipe' };

/** Whether a rule's triggers or conditions name the home's Energy device (module `energy`): while energy is off, they do not fire. */
const readsEnergy = (d: Doc) => {
  if (d.type !== 'rule') return false;
  const read = JSON.stringify([d.when, d.if]);
  return (devices.value ?? []).some((x) => x.module === 'energy' && read.includes(JSON.stringify(x.id)));
};

/** Paths inside a path, or more than three side by side: the Simple view keeps to one level of three. */
function tooManyPaths(steps: Node[] | undefined, inside: boolean): boolean {
  return (steps ?? []).some((s) => s.do === 'parallel' && (inside || (s.branches as Node[][]).length > 3 || (s.branches as Node[][]).some((b) => tooManyPaths(b, true))));
}

/** Whether a document uses what only the advanced level shows. */
function needsAdvanced(d: Node): boolean {
  const s = JSON.stringify(d);
  return (
    /"do":"(if|repeat|set|stop)"|"variables"|"enabled":false|"on_failure"|"kind":"(system|webhook)"/.test(s) ||
    tooManyPaths(d.then as Node[] | undefined, false) ||
    (!!d.mode && d.mode.kind !== 'ignore' && d.mode.kind !== 'restart' && d.mode.kind !== 'queue')
  );
}

/** The ready-made rules, loaded with the gallery only; one that asks first opens its form. `alarm`: opened for a wake-up alarm ("Wake the room too"), whose block's form opens at once. */
function Gallery({ onPick, alarm }: { onPick: (d: Doc, hints?: Record<string, string>) => void; alarm?: string }) {
  const [BLOCKS, setBlocks] = useState<Block[]>([]);
  const [Form, setForm] = useState<ComponentType<BlockFormProps> | null>(null);
  const ask = (b: Block) => void b.form?.().then((F) => setForm(() => F));
  useEffect(
    () =>
      void import('./blocks').then((m) => {
        setBlocks(m.BLOCKS);
        const wake = m.BLOCKS.find((b) => b.id === 'wake_alarm');
        if (alarm && wake) ask(wake);
      }),
    [],
  );
  return (
    <div class="stack">
      <p class="muted">{t('ed.gallery_intro')}</p>
      <div class="blocks">
        {BLOCKS.filter((b) => !b.chat || chatHere()).map((b) => (
          <button type="button" class="flow-card" key={b.id} onClick={() => (b.form ? ask(b) : onPick(b.make(), b.hints))}>
            <span class="row-icon">
              <Icon name={b.icon} />
            </span>
            <span class="row-text">
              <span class="row-title">{t(b.title)}</span>
              <span class="row-sub">{t(b.text)}</span>
            </span>
          </button>
        ))}
        <button type="button" class="flow-card" onClick={() => onPick(emptyDoc('rule', t('ed.new_rule')))}>
          <span class="row-icon">
            <Icon name="plus" />
          </span>
          <span class="row-text">
            <span class="row-title">{t('ed.empty_rule')}</span>
            <span class="row-sub">{t('ed.empty_rule_text')}</span>
          </span>
        </button>
      </div>
      {Form && (
        <Form
          alarm={alarm}
          onClose={() => setForm(null)}
          onDone={(d) => {
            setForm(null);
            onPick(d);
          }}
        />
      )}
    </div>
  );
}

/** How far in a wrapped line goes on, in letters: two further than the deepest line begins, so that it is never taken for a step. */
export const wrapIndent = (text: string) => 2 + Math.max(0, ...text.split('\n').map((l) => (l.trim() ? l.search(/\S/) : 0)));

const PLAIN = 'plaintext-only';
/** Whether this browser can make an element a field of plain text: asked of one, as the browsers that cannot refuse it or keep another value. */
const takesPlain = () => {
  const el = document.createElement('div');
  try {
    el.contentEditable = PLAIN;
  } catch {
    return false;
  }
  return el.contentEditable === PLAIN;
};
const textIn = (el: HTMLElement) => (el.firstElementChild ? el.innerText : (el.textContent ?? ''));

/**
 * The text view: the printer and the parser are loaded when it is first opened. The field is an element that is
 * edited, not a textarea: Chromium sets every line of a textarea further in, not only those that wrap. A browser that
 * cannot edit an element as plain text has the textarea, its lines wrapped without going further in.
 */
export function TextView() {
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [parse, setParse] = useState<typeof import('./parse') | null>(null);
  useEffect(() => void import('./parse').then(setParse), []);
  const last = useRef<Doc | null>(null);
  const field = useRef<HTMLElement | null>(null);
  const asElement = useMemo(takesPlain, []);
  // Written only when the rule changed elsewhere: while one types, the field keeps its text, its caret and its undo.
  useLayoutEffect(() => {
    if (asElement && field.current && textIn(field.current) !== text) field.current.textContent = text;
  }, [text]);
  useEffect(
    () =>
      parse
        ? effect(() => {
            const d = doc.value;
            if (d !== last.current) {
              last.current = d;
              setText(parse.printDoc(d));
            }
          })
        : undefined,
    [parse],
  );
  const apply = (src: string) => {
    if (!parse) return;
    const r = parse.parseDoc(src, doc.peek());
    if ('error' in r) return setError(r.error);
    setError(null);
    last.current = r.doc;
    replace(r.doc);
  };
  const shared = {
    id: 'rule-text',
    class: 'input rule-text',
    ref: (el: HTMLElement | null) => void (field.current = el),
    'aria-labelledby': 'rule-text-label',
    'aria-describedby': 'rule-text-help',
    'aria-invalid': !!error,
    'aria-busy': !parse,
    spellcheck: false,
    autoCapitalize: 'none' as const,
    onBlur: () => apply(text),
  };
  return (
    <div class="stack-sm">
      <span class="field-label" id="rule-text-label" onClick={() => field.current?.focus()}>
        {t('ed.text_label')}
      </span>
      {asElement ? (
        <div
          {...shared}
          role="textbox"
          aria-multiline="true"
          contentEditable={parse ? PLAIN : 'false'}
          aria-readonly={!parse}
          translate={false}
          style={{ '--wrap-indent': `${wrapIndent(text)}ch` }}
          onInput={(e) => setText(textIn(e.currentTarget))}
        />
      ) : (
        <textarea {...shared} value={text} readOnly={!parse} rows={Math.min(30, text.split('\n').length + 2)} onInput={(e) => setText(e.currentTarget.value)} />
      )}
      {error ? (
        <p class="field-error" role="alert" id="rule-text-help">
          <Icon name="warn" size={14} />
          {error}
        </p>
      ) : (
        <p class="field-hint" id="rule-text-help">
          {t('ed.text_hint')}
        </p>
      )}
      <div>
        <Button size="sm" onClick={() => apply(text)} disabled={!parse}>
          {t('ed.text_apply')}
        </Button>
      </div>
    </div>
  );
}


/** "Remember the current state of these devices": a scene from what they do now. */
async function rememberNow() {
  const tg = await pick<Node>({ kind: 'list', title: t('ed.remember_which'), items: partChoices(undefined, true) });
  if (!tg) return;
  const add: Node[] = [];
  for (const { device, part } of allParts((p, d) => d.id === tg.device && p.id === tg.part)) {
    const has = (c: string) => part.capabilities.some((x) => x.capability === c);
    const target = { device: device.id, part: part.id };
    const v = (c: string, val: string) => shown(device.id, part.id, c, val).data;
    if (has('onoff') && v('onoff', 'on') === false) {
      add.push({ target, capability: 'onoff', command: 'turn_off' });
      continue;
    }
    if (has('onoff') && !has('level')) add.push({ target, capability: 'onoff', command: 'turn_on' });
    if (has('level') && typeof v('level', 'level') === 'number') add.push({ target, capability: 'level', command: 'set_level', args: { level: { number: v('level', 'level'), unit: 'percent' } } });
    if (has('color_temperature') && typeof v('color_temperature', 'kelvin') === 'number')
      add.push({ target, capability: 'color_temperature', command: 'set_color_temperature', args: { kelvin: { number: v('color_temperature', 'kelvin'), unit: 'kelvin' } } });
    else if (has('color') && v('color', 'color')) add.push({ target, capability: 'color', command: 'set_color', args: { color: { color: v('color', 'color') } } });
    if (has('light_effect') && typeof v('light_effect', 'effect') === 'string') add.push({ target, capability: 'light_effect', command: 'set_effect', args: { effect: { option: v('light_effect', 'effect') } } });
  }
  if (!add.length) return toast({ tone: 'info', text: t('ed.remember_nothing') });
  const kept = ((doc.peek().settings as Node[]) ?? []).filter((s) => !(s.target?.device === tg.device && s.target?.part === tg.part));
  edit(['settings'], [...kept, ...add]);
}

export function RuleCards() {
  const d = doc.value;
  return (
    <>
      <section class="ed-part">
        <h2 class="ed-section">{t('ed.when_title')}</h2>
        <Triggers />
        {((d.when as Node[] | undefined) ?? []).some((x) => x.kind === 'calendar') && !recipeMode.value && <LazyMoments onTry={(pc: import('./try-with').TryBody['pretend_calendar']) => void dryRun('rules', d.id, { pretend_calendar: pc })} />}
      </section>
      {(d.if || !recipeMode.value) && (
        <section class="ed-part">
          <h2 class="ed-section">{t('ed.if_title')}</h2>
          <Conditions p={['if']} empty={t('ed.if_empty')} />
        </section>
      )}
      <section class="ed-part">
        <h2 class="ed-section">{t('ed.then_title')}</h2>
        <Steps p={['then']} />
      </section>
      {(level.value !== 'simple' || ((d.variables as Node[] | undefined) ?? []).length > 0) && !recipeMode.value && (
        <section class="ed-part">
          <h2 class="ed-section">{t('ed.variables_title')}</h2>
          <Variables />
        </section>
      )}
    </>
  );
}

/** Using a recipe is loaded only when a recipe is opened. */
function LazyRecipe({ recipe }: { recipe: Node }) {
  const [C, setC] = useState<null | ((p: { recipe: Node }) => JSX.Element)>(null);
  useEffect(() => void import('./recipe').then((m) => setC(() => m.RecipeUse)), []);
  return C ? <C recipe={recipe} /> : <div aria-busy="true" />;
}

/** A rule's variables, its run mode and its cooldown: loaded when first shown. */
const Variables = lazyPart(() => import('./variables').then((m) => m.Variables));
const ModeChooser = lazyPart(() => import('./rule-settings').then((m) => m.ModeChooser));
const CooldownChooser = lazyPart(() => import('./rule-settings').then((m) => m.CooldownChooser));
const QuietHoursChooser = lazyPart(() => import('./rule-settings').then((m) => m.QuietHoursChooser));
const Parameters = lazyPart(() => import('./rule-settings').then((m) => m.Parameters));
const LabelsChooser = lazyPart(() => import('./rule-settings').then((m) => m.LabelsChooser));
const RecipeUpdate = lazyPart(() => import('./rule-settings').then((m) => m.RecipeUpdate));

/** "2 to fix" and its list, loaded when there is something to fix. */
const ToFix = lazyPart(() => import('./tofix').then((m) => m.ToFix));

/** A run's story is loaded when the first one is shown. */
function LazyStory(p: StoryProps) {
  const [C, setC] = useState<null | ((p: StoryProps) => JSX.Element)>(null);
  useEffect(() => void import('./Runs').then((m) => setC(() => m.Story)), []);
  return C ? <C {...p} /> : <div aria-busy="true" />;
}

/** A draft's note is loaded only when a draft is opened. */
function LazyDraft(p: DraftProps) {
  const [C, setC] = useState<null | ((p: DraftProps) => JSX.Element)>(null);
  useEffect(() => void import('./draft').then((m) => setC(() => m.DraftNote)), []);
  return C && <C {...p} />;
}

const checkAvailable = { value: true };
/** Answers of an older check that arrive late are left out. */
let checkSeq = 0;

/** Checks the document with the core a moment after each change. */
function useCheck() {
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const [state, setState] = useState<'idle' | 'checking' | 'ok' | 'problems' | 'off'>('idle');
  useEffect(
    () =>
      effect(() => {
        const d = doc.value;
        if (recipeMode.peek() || !d.name) return;
        clearTimeout(timer.current);
        timer.current = setTimeout(async () => {
          if (!checkAvailable.value) return setState('off');
          setState('checking');
          const seq = ++checkSeq;
          try {
            const body = fillIds({ ...withoutLoose(d), id: d.id || slug(d.name, new Set()) });
            const r = await api.check(body);
            if (seq !== checkSeq) return;
            problems.value = r.problems ?? [];
            setState(r.problems?.length ? 'problems' : 'ok');
          } catch (e) {
            if (e instanceof ApiError && (e.status === 404 || e.status === 405)) checkAvailable.value = false;
            setState('off');
          }
        }, 700);
      }),
    [],
  );
  return state;
}


/** The story of the last dry run, shown above the buttons. */
const dryTrace = signal<Trace | null>(null);

/** the Flow view, loaded when first opened; its "Try it now" plays a dry run on the flow. */
const LazyFlow = lazyPart(() => import('./flow').then((m) => m.FlowView));

/** Whether a dry run is on its way. */
const dryBusy = signal(false);

/** Runs a saved document dry and shows the run's story above the buttons: as it is now, with what "Try it with…" pretends, or (a rule with a calendar trigger) as at one event's moment ("Try with this event"). */
async function dryRun(type: AutomationType, id: string, more: import('./try-with').TryBody = {}) {
  const setTrace = (x: Trace | null) => (dryTrace.value = x);
  dryBusy.value = true;
  setTrace(null);
  try {
    const op = await api.run(type, id, { dry: true, ...more });
    const fetchTrace = async () => {
      const list = await api.traces(type, id);
      setTrace(list.find((x) => x.dry) ?? list[0] ?? null);
      dryBusy.value = false;
    };
    if (op.ended) return void fetchTrace();
    const off = onOperation((o) => {
      if (o.id !== op.id || !o.ended) return;
      off();
      void fetchTrace();
    });
    setTimeout(() => {
      off();
      void fetchTrace().catch(() => (dryBusy.value = false));
    }, 4000);
  } catch (e) {
    dryBusy.value = false;
    toast({ tone: 'warn', text: errorText(e) });
  }
}

/** "When would it fire in the next 14 days" and "Try with this event", for a rule with a calendar trigger (calendar.tsx, loaded with it). */
const LazyMoments = lazyPart(() => import('./calendar').then((m) => m.MomentsCard));

function DryRun({ type, id }: { type: AutomationType; id: string }) {
  const busy = dryBusy.value;
  // "Try it with…": steps ending as the person picks, values as they type them.
  const [With, setWith] = useState<typeof import('./try-with') | null>(null);
  const [withOpen, setWithOpen] = useState(false);
  const openWith = () => {
    if (withOpen) return setWithOpen(false);
    setWithOpen(true);
    if (!With) void import('./try-with').then((m) => setWith(m));
  };
  const run = (more: import('./try-with').TryBody = {}) => dryRun(type, id, more);
  return (
    <div class="stack-sm">
      <div class="cluster">
        <Button icon="play" busy={busy} onClick={() => run()} disabled={dirty.value}>
          {t('ed.dry_run')}
        </Button>
        {type !== 'scenes' && (
          <Button variant="ghost" icon="sliders" onClick={openWith} disabled={dirty.value} aria-expanded={withOpen}>
            {t('ed.try_with')}
          </Button>
        )}
      </div>
      {dirty.value && <span class="muted small">{t('ed.dry_save_first')}</span>}
      {withOpen && !dirty.value && With && <With.TryWith d={doc.value as Node} busy={busy} onTry={(b) => void run(b)} />}
    </div>
  );
}

export function EditorPage({ params }: { params: { type: string; id?: string } }) {
  const [, go] = useLocation();
  const type = (params.type in TYPE_OF ? params.type : 'rules') as AutomationType;
  const docType = TYPE_OF[type]!;
  const isNew = !params.id;
  const [entry, setEntry] = useState<AutomationEntry | null>(null);
  const [recipe, setRecipe] = useState<Node | null>(null);
  const [phase, setPhase] = useState<'loading' | 'gallery' | 'edit' | 'error'>('loading');
  const [loadError, setLoadError] = useState('');
  const [busy, setBusy] = useState(false);
  const [Replaying, setReplaying] = useState<ComponentType<{ onClose: () => void }> | null>(null);
  const [Versions, setVersions] = useState<typeof import('./versions') | null>(null);
  const [versionsOpen, setVersionsOpen] = useState(false);
  // The hunch a new rule was made from.
  const hunchId = useRef<string | null>(null);
  useTopics('devices', 'places');
  useHomeValues();
  useEffect(() => {
    void loadPeople();
    // The home's zones, for "arrives at Work" and "Amy is at Work".
    void loadZones();
    void loadKnown();
    // The conversations a rule may name, read again each time the editor opens.
    if (chatOn()) void loadConvs(true);
    recipeMode.value = false;
    problems.value = [];
    dryTrace.value = null;
    setRecipe(null);
    if (isNew) {
      const h = docType === 'rule' ? fromHunch.peek() : null;
      if (h) {
        // A rule made from a hunch: ready to save, and the hunch answered once it is.
        fromHunch.value = null;
        hunchId.current = h.id;
        start(h.doc as unknown as Doc, false);
        level.value = technical.peek() ? 'advanced' : 'simple';
        setPhase('edit');
        // A rule from an energy alert says so itself (pages/energy/rules.ts).
        if (h.id) toast({ tone: 'ok', text: t('hunch.from') });
      } else if (docType === 'rule') setPhase('gallery');
      else {
        start(emptyDoc(docType, t(docType === 'routine' ? 'ed.new_routine' : 'ed.new_scene')), false);
        level.value = technical.peek() ? 'advanced' : 'simple';
        setPhase('edit');
      }
      return;
    }
    api.automationOne(type, params.id!).then(
      (e) => {
        const d = e.document as unknown as Doc;
        setEntry(e);
        if (d.type === 'recipe') {
          recipeMode.value = true;
          setRecipe(d);
          start(d.rule as Doc);
        } else {
          start(d);
          level.value = needsAdvanced(d) || technical.peek() ? 'advanced' : 'simple';
          if (location.hash === '#flow' && d.type === 'rule') level.value = 'flow';
        }
        setPhase('edit');
      },
      (e) => {
        setLoadError(errorText(e));
        setPhase('error');
      },
    );
    return () => {
      recipeMode.value = false;
    };
  }, [type, params.id]);

  const checkState = useCheck();
  const d = doc.value;
  // Every card's place, so each problem shows on one card.
  useMemo(() => {
    cardPointers.clear();
    for (const p of cardPlaces(d)) cardPointers.add(p);
  }, [d]);
  const loose = problems.value.filter((x) => !owner(x.at));
  const empties = emptySlots(withoutLoose(d));
  // While chat is off, a document that uses chat can only be turned on or off, archived or deleted (rules.md, "Chat").
  const held = chatHeld(d, entry?.document);

  const save = async (on?: boolean) => {
    if (!d.name.trim()) return toast({ tone: 'warn', text: t('ed.need_name') });
    // steps put on the Flow canvas and not wired yet are shown, and nothing is saved.
    const loose = looseCount(d);
    if (loose) {
      level.value = 'flow';
      flowAlert.value += 1;
      return toast({ tone: 'warn', text: t('flow.unwired', { count: loose }) });
    }
    if (hasLinks(d) && (await import('./links')).deadLinks(d).length) {
      level.value = 'flow';
      flowAlert.value += 1;
      return toast({ tone: 'warn', text: t('flow.link_dead_save') });
    }
    if (empties.length) {
      const first = empties[0]!;
      document.getElementById(`card${owner(pointer(first)).replace(/\//g, '-')}`)?.scrollIntoView({ behavior: 'smooth', block: 'center' });
      return toast({ tone: 'warn', text: t('ed.fill_first', { count: empties.length }) });
    }
    setBusy(true);
    try {
      const id = d.id || slug(d.name, ruleIds.peek());
      const body = fillIds({ ...withoutLoose(d), id, ...(on && d.type === 'rule' ? { enabled: true } : {}) });
      const e = isNew ? await api.createAutomation(type, body) : await api.saveAutomation(type, id, body);
      start(e.document as unknown as Doc);
      setEntry(e);
      problems.value = [];
      toast({ tone: 'ok', text: t('ed.saved', { name: d.name }) });
      if (isNew && hunchId.current) void answerHunch(hunchId.current, 'made').catch(() => undefined);
      hunchId.current = null;
      if (isNew) go(`/automation/${type}/${id}`, { replace: true });
    } catch (e) {
      if (e instanceof ApiError && e.problems) {
        problems.value = e.problems;
        toast({ tone: 'warn', text: t('ed.problems', { count: e.problems.length }) });
      } else toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };

  const rename = async () => {
    const v = await pick<string>({ kind: 'text', title: t('ed.rule_name'), value: d.name, test: (x) => (x.trim() ? null : t('ed.need_name')) });
    if (v) edit(['name'], v.trim());
  };

  if (phase === 'loading') return <div class="page" aria-busy="true" />;
  if (phase === 'error')
    return (
      <div class="page">
        <PageHead title={t('nav.automation')} back={`/automation/${type}`} />
        <Empty icon="warn" title={loadError} />
      </div>
    );
  if (phase === 'gallery')
    return (
      <div class="page">
        <PageHead title={t('automation.new_rules')} back="/automation/rules" />
        <Gallery
          alarm={new URLSearchParams(location.search).get('alarm') ?? undefined}
          onPick={(nd, h) => {
            start(nd, false, h);
            level.value = technical.peek() ? 'advanced' : 'simple';
            setPhase('edit');
          }}
        />
        <PickHost />
      </div>
    );

  const st = entry?.state;
  const draft = st?.draft;
  return (
    <div class="page editor">
      <PageHead
        title={
          recipe ? (
            recipe.name
          ) : (
            <button type="button" class="title-btn" onClick={rename} title={t('common.rename')}>
              {d.name || t('ed.no_name')}
              <Icon name="pencil" size={16} />
            </button>
          )
        }
        sub={recipe ? t('ed.recipe_sub') : t(`ed.sub_${d.type}` as 'ed.sub_rule')}
        back={`/automation/${type}`}
        actions={
          !recipe && (
            <>
              <IconButton icon="undo" label={t('common.undo')} onClick={undo} disabled={!canUndo.value} />
              <IconButton icon="redo" label={t('flow.redo')} onClick={redo} disabled={!canRedo.value} />
            </>
          )
        }
      />
      {draft && <LazyDraft type={type} doc={d} draft={draft} busy={busy} approve={() => save(true)} />}
      {recipe ? (
        <LazyRecipe recipe={recipe} />
      ) : (
        <>
          <div class="ed-bar">
            <Segmented
              label={t('ed.level')}
              value={level.value}
              onChange={(v) => (level.value = v)}
              options={[
                { value: 'simple', label: t('ed.level_simple'), icon: 'cards' },
                { value: 'advanced', label: t('ed.level_advanced'), icon: 'layers' },
                { value: 'text', label: t('ed.level_text'), icon: 'text' },
                ...(d.type === 'rule' ? [{ value: 'flow' as const, label: t('flow.tab'), icon: 'link' as const }] : []),
              ]}
            />
            <span class="ed-status" role="status">
              {checkState === 'checking' && <Pill tone="neutral">{t('ed.checking')}</Pill>}
              {checkState === 'ok' && !empties.length && (
                <Pill tone="ok" icon="check">
                  {t('ed.ready')}
                </Pill>
              )}
              {(checkState === 'problems' || empties.length > 0 || looseCount(d) > 0 || hasLinks(d)) && <ToFix empties={empties} />}
              {st?.needs_internet === false && <Pill tone="accent">{t('ed.offline_ok')}</Pill>}
              {st?.needs_internet && (
                <Pill tone="warn" icon="globe">
                  {t('automation.needs_internet')}
                </Pill>
              )}
              <DependsOn links={st?.depends_on} />
              {st?.protected && (
                <Pill tone="info" icon="shield">
                  {t('automation.protected')}
                </Pill>
              )}
              {st?.runs_on && <span class="muted small">{t('ed.runs_on', { where: st.runs_on })}</span>}
              {st?.recipe_update && <RecipeUpdate state={st.recipe_update} />}
            </span>
          </div>
          {!energyOn.value && (!!st?.energy_off || readsEnergy(d)) && (
            <p class="muted small" role="status">
              {t('automation.energy_off')}
            </p>
          )}
          {loose.length > 0 && (
            <ul class="card-problems" role="alert">
              {loose.map((x, i) => (
                <li key={i}>
                  <Icon name="warn" size={14} />
                  {problemText(x)} <span class="muted mono">{x.at}</span>
                </li>
              ))}
            </ul>
          )}
          <ChatUnread />
          {level.value === 'text' ? (
            <TextView />
          ) : level.value === 'flow' && d.type === 'rule' ? (
            <LazyFlow onTry={isNew ? undefined : (o) => void import('./flow').then((m) => m.tryFlow(type, d.id, o))} runs={isNew ? undefined : () => api.traces(type, d.id)} />
          ) : d.type === 'rule' ? (
            <RuleCards />
          ) : d.type === 'routine' ? (
            <>
              {level.value === 'advanced' && (
                <section class="ed-part">
                  <h2 class="ed-section">{t('ed.params_title')}</h2>
                  <Parameters />
                </section>
              )}
              <section class="ed-part">
                <h2 class="ed-section">{t('ed.steps_title')}</h2>
                <Steps p={['steps']} />
              </section>
            </>
          ) : (
            <section class="ed-part">
              <h2 class="ed-section">{t('ed.settings_title')}</h2>
              <Settings />
              <div>
                <Button icon="copy" onClick={rememberNow}>
                  {t('ed.remember_now')}
                </Button>
              </div>
            </section>
          )}
          {d.type !== 'recipe' && !recipeMode.value && (
            <section class="ed-part">
              <LabelsChooser />
            </section>
          )}
          {level.value === 'advanced' && d.type !== 'scene' && (
            <section class="ed-part">
              <h2 class="ed-section">{t('ed.more_title')}</h2>
              <ModeChooser />
              {doc.value.type === 'rule' && <CooldownChooser />}
              {doc.value.type === 'rule' && <QuietHoursChooser />}
              {d.type === 'rule' && !d.archived && (
                <div class="switch-row">
                  <span class="switch-row-label">{t('ed.enabled')}</span>
                  <Switch checked={d.enabled !== false} onChange={(v) => edit(['enabled'], v)} label={t('ed.enabled')} />
                </div>
              )}
              {d.type === 'rule' && !!d.archived && <p class="muted small">{t('ed.archived_note')}</p>}
              <TextField label={t('ed.description')} value={(d.description as string) ?? ''} onValue={(v) => edit(['description'], v || undefined)} maxLength={1000} />
            </section>
          )}
          {dryTrace.value && (
            <Card title={t('ed.dry_result')} actions={<IconButton icon="x" size="sm" label={t('common.close')} onClick={() => (dryTrace.value = null)} />}>
              <LazyStory trace={dryTrace.value} doc={doc.peek()} />
            </Card>
          )}
          {Replaying && <Replaying onClose={() => setReplaying(null)} />}
          {versionsOpen && Versions && !isNew && <Versions.VersionsCard kind={d.type} id={d.id} current={doc.value} onClose={() => setVersionsOpen(false)} />}
          <div class="ed-foot">
            <div class="ed-tries">
              {!isNew && (d.type !== 'scene' || draft) && <DryRun type={type} id={d.id} />}
              {d.type === 'rule' && !Replaying && (
                <Button icon="history" onClick={() => void import('./Replay').then((m) => setReplaying(() => m.ReplayCard))}>
                  {t('replay.button')}
                </Button>
              )}
              {!isNew && d.type !== 'recipe' && !recipeMode.value && !versionsOpen && (
                <Button icon="layers" onClick={() => (setVersionsOpen(true), Versions || void import('./versions').then((m) => setVersions(m)))}>
                  {t('versions.button')}
                </Button>
              )}
            </div>
            <div class="form-actions">
              {dirty.value && !isNew && (
                <Button variant="quiet" onClick={() => entry && start(entry.document as unknown as Doc)}>
                  {t('ed.discard')}
                </Button>
              )}
              {held ? (
                <p class="muted small" role="status">
                  {t('ed.chat_off_held')}
                </p>
              ) : (
                <Button variant="primary" icon="check" busy={busy} onClick={() => save()} disabled={!dirty.value && !isNew && !draft}>
                  {t('common.save')}
                </Button>
              )}
            </div>
          </div>
        </>
      )}
      <PickHost />
    </div>
  );
}
