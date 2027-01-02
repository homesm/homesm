// Device descriptions of one's own (docs/modules/described.md, "Describing a
// device"): the list of descriptions, and the editor with its form, its text
// view, the check as one types, trying it on a device, saving, exporting,
// importing and removing. The described-devices module does the trying,
// saving and removing through its `describe` conversation (flow.ts).
//
// Three groups, each under its own heading: "Yours" (made or imported in
// this home), "From the Marketplace" (installed by an item of the
// marketplace and not changed since, each under that item's label) and
// "Built in". Which descriptions are the marketplace's is the module's
// mark (the choice `market:<id>`), and whose item one is, is the core's
// record (`GET /marketplace`, `installed.files[].as`): nothing a
// description says of itself.
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, request } from '../api/client';
import { confirm, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Card, Empty, PageHead, Pill, Row, Segmented, Spinner } from '../kit/kit';
import { hostOf, installedLabel, ItemLabel, type Item, type Market } from '../pages/settings/MarketLabel';
import { Form, SetupFlow, type FormSchema } from '../pages/SetupFlow';
import { StepTable } from '../pages/StepParts';
import { errorText } from '../state/errors';
import { devices, modules, onSetupStep, useTopics } from '../state/live';
import { catalogue, may } from '../state/system';
import { toast } from '../state/toasts';
import { commandName } from '../text/names';
import { lang, t } from '../text/t';
import { checkText, type Problem } from './check';
import { DescriptionForm, walk, type Edit, type HexWritten } from './form';
import { ended, list, MODULE, open, shareTarget, StepError, Talk, withNames, type Entry, type Step } from './flow';
import { lazyPart } from '../kit/lazy';
import { heldHex, hexIn, parseYaml, printYaml, type JsonObject } from './yaml';
import './describe.css';

/** The largest description the module keeps (256 KiB). */
const MAX = 256 * 1024;

/** What is open in the editor. */
interface Draft {
  /** The choice that opened it, which the module saves it from: `own:`, `market:`, `file:`, `built-in:` or `new`. */
  origin: string;
  text: string;
  /** The text as saved, to tell whether there are changes. */
  saved: string;
  /** The file it is kept in, for a saved one: its heading when its maker or model cannot be read as text. */
  file?: string;
}

const NEW = `format: 1
id: maker.model
maker: Maker
model: Model
protocol: http
kind: plug
settings:
  host: {type: string, format: hostname, title: Address}
connection:
  http: {base: "http://{host}"}
polls:
  - id: state
    every: PT30S
    http: {method: GET, path: /status}
parts:
  - id: main
    capabilities:
      - capability: onoff
        values:
          "on": {http: {poll: state, pointer: /on}}
`;

const isObject = (v: unknown): v is JsonObject => !!v && typeof v === 'object' && !Array.isArray(v);

function usedBy(id: string) {
  return (devices.value ?? []).filter((d) => d.module === MODULE && d.description === id);
}

/** The descriptions that items of the marketplace installed, each with its item. */
function installedBy(market: Market | null): Map<string, Item> {
  const out = new Map<string, Item>();
  for (const i of market?.items ?? []) {
    if (i.kind !== 'device_descriptions') continue;
    for (const f of i.installed?.files ?? []) out.set(f.as, i);
  }
  return out;
}

export function DescriptionsPage() {
  useTopics('modules', 'devices');
  const mod = modules.value?.find((m) => m.id === MODULE);
  const running = mod?.enabled && (mod.state === 'running' || mod.state === 'degraded');
  const [entries, setEntries] = useState<Entry[] | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [market, setMarket] = useState<Market | null>(null);
  const reload = async () => {
    setFailed(null);
    // Whose item each description of the marketplace is, for those who may
    // ask; without it such a description is listed without a label.
    if (may('administer')) request<Market>('GET', '/marketplace').then(setMarket, () => setMarket(null));
    try {
      setEntries(await list());
    } catch (e) {
      setFailed(errorText(e));
    }
  };
  useEffect(() => {
    if (running) void reload();
  }, [running]);
  // The ids of the descriptions the module loaded.
  const loaded = useMemo(() => new Set((entries ?? []).filter((e) => e.kind !== 'file').map((e) => e.ref)), [entries]);

  if (!modules.value)
    return (
      <div class="page center-page" aria-busy="true">
        <Spinner label={t('common.loading')} />
      </div>
    );
  if (!mod || !running) return <ModuleOff on={!!mod?.enabled} />;
  if (draft)
    return (
      <Editor
        key={draft.origin + draft.saved.length}
        draft={draft}
        market={market}
        loaded={loaded}
        onClose={() => {
          setDraft(null);
          void reload();
        }}
        onSaved={(d) => {
          setDraft(d);
          void reload();
        }}
      />
    );
  return <List entries={entries} market={market} failed={failed} onRetry={reload} onOpen={setDraft} />;
}

function ModuleOff({ on }: { on: boolean }) {
  const [busy, setBusy] = useState(false);
  return (
    <div class="page">
      <PageHead title={t('describe.title')} back="/add" />
      <Empty
        icon="book"
        title={t('describe.module_off')}
        action={
          !on &&
          may('administer') && (
            <Button
              variant="primary"
              busy={busy}
              onClick={async () => {
                setBusy(true);
                try {
                  await api.patchModule(MODULE, true);
                } catch (e) {
                  toast({ tone: 'warn', text: errorText(e) });
                } finally {
                  setBusy(false);
                }
              }}
            >
              {t('add.turn_on')}
            </Button>
          )
        }
      >
        {on ? t('describe.module_starting') : t('describe.module_off_text')}
      </Empty>
    </div>
  );
}

// ---------------------------------------------------------------- the list

function List({ entries, market, failed, onRetry, onOpen }: { entries: Entry[] | null; market: Market | null; failed: string | null; onRetry: () => void; onOpen: (d: Draft) => void }) {
  const file = useRef<HTMLInputElement>(null);
  const [opening, setOpening] = useState<string | null>(null);
  const openEntry = async (e: Entry) => {
    setOpening(e.choice);
    try {
      const text = await open(e.choice);
      // A built-in one is saved as one's own copy: it counts as changed.
      onOpen({ origin: e.choice, text, saved: e.kind === 'built-in' ? '' : text, file: e.file });
    } catch (err) {
      toast({ tone: 'warn', text: t('describe.open_failed'), detail: err instanceof StepError ? err.message : errorText(err) });
    } finally {
      setOpening(null);
    }
  };
  const importFile = async (f: File | undefined) => {
    if (!f) return;
    if (f.size > MAX) return toast({ tone: 'warn', text: t('describe.too_large') });
    onOpen({ origin: 'new', text: await f.text(), saved: '' });
  };
  const items = installedBy(market);
  const host = hostOf(market);
  const own = (entries ?? []).filter((e) => e.kind === 'own' || e.kind === 'file');
  const fromMarket = (entries ?? []).filter((e) => e.kind === 'market');
  const builtIn = (entries ?? []).filter((e) => e.kind === 'built-in');
  // A description of the marketplace: its item's label first, before the
  // maker and model its author wrote.
  const marketRow = (e: Entry) => {
    const item = items.get(e.ref);
    const users = usedBy(e.ref);
    return (
      <button type="button" class="row row-link market-row" key={e.choice} onClick={() => void openEntry(e)}>
        <span class="row-icon">
          <Icon name="book" size={18} />
        </span>
        <span class="row-text">
          {/* The label the installed files came under, which the list may no longer give the item. */}
          {item && <ItemLabel item={item.installed ? installedLabel(item.installed) : item} host={host} />}
          <span class="row-title">{e.title}</span>
          <span class="row-sub">{[e.ref, users.length ? t('describe.used_by', { names: users.map((d) => d.name).join(', ') }) : ''].filter(Boolean).join(' · ')}</span>
        </span>
        {opening === e.choice ? (
          <span class="row-end">
            <Spinner />
          </span>
        ) : (
          <Icon name="right" size={16} class="row-chevron" />
        )}
      </button>
    );
  };
  const row = (e: Entry) => {
    const users = e.kind === 'file' ? [] : usedBy(e.ref);
    const sub =
      e.kind === 'file'
        ? t('describe.not_loaded', { why: (e.text ?? '').replace(/^Not loaded: /, '') })
        : [e.ref, users.length ? t('describe.used_by', { names: users.map((d) => d.name).join(', ') }) : ''].filter(Boolean).join(' · ');
    return (
      <Row
        key={e.choice}
        icon={e.kind === 'file' ? 'warn' : 'book'}
        tone={e.kind === 'file' ? 'warn' : undefined}
        title={e.kind === 'file' ? <code>{e.ref}</code> : e.title}
        sub={sub}
        end={opening === e.choice ? <Spinner /> : undefined}
        onClick={() => void openEntry(e)}
      />
    );
  };
  return (
    <div class="page">
      <PageHead
        title={t('describe.title')}
        sub={t('describe.intro')}
        back="/add"
        actions={
          <>
            <Button size="sm" icon="arrowup" onClick={() => file.current?.click()}>
              {t('describe.import')}
            </Button>
            <Button size="sm" variant="primary" icon="plus" onClick={() => onOpen({ origin: 'new', text: NEW, saved: '' })}>
              {t('describe.new')}
            </Button>
          </>
        }
      />
      <input ref={file} type="file" accept=".yaml,.yml,.json,application/yaml,text/yaml" hidden onChange={(e) => void importFile((e.target as HTMLInputElement).files?.[0])} />
      {failed && (
        <div class="notice tone-warn" role="alert">
          <Icon name="warn" />
          <div class="notice-body">
            <span>{failed}</span>
            <div>
              <Button size="sm" onClick={onRetry}>
                {t('common.try_again')}
              </Button>
            </div>
          </div>
        </div>
      )}
      {!entries && !failed && <div aria-busy="true" class="center"><Spinner label={t('common.loading')} /></div>}
      {entries && (
        <>
          <Card title={t('describe.own')}>
            {own.length ? <div class="list">{own.map(row)}</div> : <p class="muted small">{t('describe.none_own')}</p>}
          </Card>
          {fromMarket.length > 0 && (
            <Card title={t('describe.from_market')}>
              <p class="muted small">{t('describe.from_market_text')}</p>
              <div class="list">{fromMarket.map(marketRow)}</div>
            </Card>
          )}
          <Card title={t('describe.built_in')}>
            <p class="muted small">{t('describe.built_in_text')}</p>
            <div class="list">{builtIn.map(row)}</div>
          </Card>
        </>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- the editor

function Problems({ problems, title }: { problems: Problem[]; title?: string }) {
  if (!problems.length)
    return (
      <p class="desc-ok" role="status">
        <Icon name="check" size={16} /> {t('describe.fits')}
      </p>
    );
  return (
    <div class="notice tone-warn desc-problems" role="status">
      <Icon name="warn" />
      <div class="notice-body">
        <strong>{title ?? t('describe.problems', { count: problems.length })}</strong>
        <ul>
          {problems.slice(0, 50).map((p, i) => (
            <li key={i}>
              {p.at && <code>{p.at}</code>} {p.text}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

/** A step's text from the module, its own device ids shown as names. */
function ModuleText({ text }: { text: string }) {
  const lines = withNames(text, devices.value).split('\n');
  return (
    <div class="desc-report">
      {lines.map((l, i) =>
        l.startsWith('• ') ? (
          <p class="desc-report-value" key={i}>
            {l.slice(2)}
          </p>
        ) : l.startsWith('Answer: ') ? (
          <pre class="desc-report-answer" key={i}>
            {l.slice(8)}
          </pre>
        ) : (
          <p key={i}>{l}</p>
        ),
      )}
    </div>
  );
}

function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'application/yaml' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** Share, loaded when it is first opened. */
const ShareDialog = lazyPart(() => import('../pages/settings/Share').then((m) => m.ShareDialog));

function Editor({
  draft,
  market,
  loaded,
  onClose,
  onSaved,
}: {
  draft: Draft;
  market: Market | null;
  /** The ids of the descriptions the module loaded. */
  loaded: Set<string>;
  onClose: () => void;
  onSaved: (d: Draft) => void;
}) {
  const [, go] = useLocation();
  const [text, setText] = useState(draft.text);
  const [view, setView] = useState<'form' | 'text'>('form');
  const [busy, setBusy] = useState<'save' | 'remove' | null>(null);
  const [trying, setTrying] = useState(false);
  const [adding, setAdding] = useState(false);
  const [moduleSays, setModuleSays] = useState<string | null>(null);
  const [sharing, setSharing] = useState(false);
  // Checked again on every change, and when the language or the catalogue changes.
  const checked = useMemo(() => checkText(text), [text, lang.value, catalogue.value]);
  const doc = isObject(checked.doc) ? checked.doc : null;
  const id = typeof doc?.id === 'string' ? doc.id : '';
  // A saved one whose maker or model is no text stands under its file's name, never as a new one.
  const label = doc && typeof doc.maker === 'string' && typeof doc.model === 'string' ? `${doc.maker} ${doc.model}` : (draft.file ?? t('describe.new_title'));
  const dirty = text !== draft.saved;
  // One the marketplace installed, as it was opened; a saved change makes it the person's own.
  const fromMarket = draft.origin.startsWith('market:');
  const own = draft.origin.startsWith('own:') || draft.origin.startsWith('file:') || fromMarket;
  const saved = (draft.origin.startsWith('own:') || fromMarket) && !dirty;
  const from = fromMarket ? installedBy(market).get(draft.origin.slice('market:'.length)) : undefined;
  // What Share asks for: a saved one of the person's own, or a file of theirs that was not loaded.
  const shareId = useMemo(() => shareTarget(draft.origin, draft.saved, loaded, parseYaml), [draft.origin, draft.saved, loaded]);

  // A number the author wrote in hex is written in hex again; what the person types in the form's number fields, as typed.
  const typedHex = useRef(new Map<string, string | null>());
  const written: HexWritten = { hex: checked.hex, typed: (at, raw) => typedHex.current.set(at, raw) };
  const edit: Edit = (path, f) => {
    if (!doc) return;
    const next = structuredClone(doc);
    // The author's hex forms go with the mapping or the list that holds them, wherever the edit moves it.
    const held = heldHex(next, checked.hex);
    f(walk(next, path));
    const hex = hexIn(next, held);
    for (const [at, raw] of typedHex.current) {
      if (raw === null) hex.delete(at);
      else hex.set(at, raw);
    }
    typedHex.current.clear();
    setText(printYaml(next, hex));
    setModuleSays(null);
  };

  const leave = async () => {
    if (dirty && !(await confirm({ title: t('describe.discard_title'), text: t('describe.discard_text'), yes: t('describe.discard') }))) return;
    onClose();
  };

  const finishSave = (step: Step) => {
    if (step.kind === 'done') {
      toast({ tone: 'ok', text: t('describe.saved', { name: label }), detail: withNames(step.text ?? '', devices.value) });
      onSaved({ origin: `own:${id}`, text, saved: text, file: draft.file ?? `${id}.device.yaml` });
      return true;
    }
    setModuleSays(step.text ?? step.title);
    return false;
  };

  const save = async () => {
    if (new Blob([text]).size > MAX) return toast({ tone: 'warn', text: t('describe.too_large') });
    setBusy('save');
    setModuleSays(null);
    try {
      const talk = await Talk.check(draft.origin, text);
      if (!talk.has('save')) return void setModuleSays(talk.step.text ?? talk.step.title);
      let step = await talk.answer({ choice: 'save' });
      if (step.kind === 'choice' && talk.has('save')) {
        // Some devices could not run with this version: the module says which.
        const ok = await confirm({ title: t('describe.stop_title'), text: withNames(step.text ?? '', devices.value), yes: t('describe.save_anyway'), danger: true });
        if (!ok) return;
        step = await talk.answer({ choice: 'save' });
      }
      finishSave(step);
    } catch (e) {
      toast({ tone: 'warn', text: t('describe.save_failed'), detail: e instanceof StepError ? e.message : errorText(e) });
    } finally {
      setBusy(null);
    }
  };

  const remove = async () => {
    if (!(await confirm({ title: t('describe.remove_title', { name: label }), text: t('describe.remove_text'), yes: t('common.remove'), danger: true }))) return;
    setBusy('remove');
    try {
      const talk = await Talk.remove(draft.origin, text);
      let step = talk.step;
      if (step.kind === 'choice' && talk.has('remove')) {
        const ok = await confirm({ title: t('describe.stop_title'), text: withNames(step.text ?? '', devices.value), yes: t('describe.remove_anyway'), danger: true });
        if (!ok) return;
        step = await talk.answer({ choice: 'remove' });
      }
      if (step.kind !== 'done') return void setModuleSays(step.text ?? step.title);
      toast({ tone: 'ok', text: t('describe.removed', { name: label }), detail: withNames(step.text ?? '', devices.value) });
      onClose();
    } catch (e) {
      toast({ tone: 'warn', text: t('describe.remove_failed'), detail: e instanceof StepError ? e.message : errorText(e) });
    } finally {
      setBusy(null);
    }
  };

  const users = id ? usedBy(id) : [];
  return (
    <div class="page desc-editor">
      <header class="page-head">
        <button type="button" class="icon-btn page-back" aria-label={t('common.back')} title={t('common.back')} onClick={() => void leave()}>
          <Icon name="back" />
        </button>
        <div class="page-titles">
          <h1 class="page-title">{label}</h1>
          <p class="page-sub">
            {id && <code>{id}</code>} {dirty ? <Pill tone="warn">{t('describe.changed')}</Pill> : own && <Pill tone="ok">{t('describe.is_saved')}</Pill>}
            {users.length > 0 && <span class="muted small"> {t('describe.used_by', { names: users.map((d) => d.name).join(', ') })}</span>}
          </p>
        </div>
      </header>
      <div class="desc-toolbar">
        <Segmented
          label={t('describe.view')}
          value={view}
          onChange={(v) => setView(v)}
          options={[
            { value: 'form', label: t('describe.view_form'), icon: 'sliders' },
            { value: 'text', label: t('describe.view_text'), icon: 'text' },
          ]}
        />
        <span class="desc-toolbar-gap" />
        <Button icon="play" onClick={() => setTrying(true)}>
          {t('describe.try')}
        </Button>
        <Button variant="primary" icon="check" busy={busy === 'save'} disabled={!dirty && own} onClick={() => void save()}>
          {t('common.save')}
        </Button>
        <Button variant="quiet" icon="arrowdown" onClick={() => download(`${id || 'description'}.device.yaml`, text)}>
          {t('describe.export')}
        </Button>
        {/* Only what is the person's own, saved, is shared: the stored file. */}
        {shareId && may('administer') && (
          <Button variant="quiet" icon="globe" onClick={() => (dirty ? toast({ tone: 'warn', text: t('describe.share_saved_first') }) : setSharing(true))}>
            {t('describe.share')}
          </Button>
        )}
        {saved && (
          <Button variant="quiet" icon="plus" onClick={() => setAdding(true)}>
            {t('describe.add_device')}
          </Button>
        )}
        {own && (
          <Button variant="quiet" icon="trash" busy={busy === 'remove'} onClick={() => void remove()}>
            {t('common.remove')}
          </Button>
        )}
      </div>
      {fromMarket && (
        <div class="notice tone-info" role="note">
          <Icon name="info" />
          <div class="notice-body">
            {from && <ItemLabel item={from.installed ? installedLabel(from.installed) : from} host={hostOf(market)} />}
            <span>{t('describe.from_market_open')}</span>
          </div>
        </div>
      )}
      <Problems problems={checked.problems} />
      {moduleSays && (
        <div class="notice tone-warn" role="alert">
          <Icon name="warn" />
          <div class="notice-body">
            <strong>{t('describe.module_says')}</strong>
            <ModuleText text={moduleSays} />
          </div>
        </div>
      )}
      {view === 'text' ? (
        <label class="field">
          <span class="field-label">{t('describe.text_label')}</span>
          <textarea
            class="input desc-text"
            value={text}
            spellcheck={false}
            autoComplete="off"
            onInput={(e) => {
              setText((e.target as HTMLTextAreaElement).value);
              setModuleSays(null);
            }}
          />
          <span class="field-hint">{t('describe.text_hint')}</span>
        </label>
      ) : doc ? (
        <DescriptionForm doc={doc} edit={edit} written={written} />
      ) : (
        <Empty icon="text" title={t('describe.form_cannot')} action={<Button onClick={() => setView('text')}>{t('describe.view_text')}</Button>} />
      )}
      {sharing && shareId && <ShareDialog kind="device_description" id={shareId} onClose={() => setSharing(false)} />}
      {trying && <TryDialog origin={draft.origin} text={text} onClose={() => setTrying(false)} onSaved={(step) => finishSave(step) && setTrying(false)} />}
      {adding && (
        <SetupFlow
          module={MODULE}
          flow="add"
          title={t('describe.add_device')}
          pick={id}
          past
          onClose={() => {
            setAdding(false);
            go('/add/descriptions');
          }}
        />
      )}
    </div>
  );
}

// ---------------------------------------------------------------- trying

/** The name of a command in a report's choice (`cmd:<part>/<capability>/<command>`). */
function commandLabel(choice: string, fallback: string): string {
  const m = /^cmd:([^/]+)\/([^/]+)\/(.+)$/.exec(choice);
  if (!m) return fallback;
  const part = m[1] === 'main' ? '' : ` · ${m[1]}`;
  return t('describe.send', { name: commandName(m[2]!, m[3]!) + part });
}

function TryDialog({ origin, text, onClose, onSaved }: { origin: string; text: string; onClose: () => void; onSaved: (step: Step) => void }) {
  const [talk, setTalk] = useState<Talk | null>(null);
  const [step, setStep] = useState<Step | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // An error step goes back to the form it answered (the settings, a command's arguments).
  const [back, setBack] = useState(false);
  const begin = async () => {
    setBusy(true);
    setError(null);
    setStep(null);
    try {
      const tk = await Talk.check(origin, text);
      setTalk(tk);
      if (tk.has('try')) setStep(await tk.answer({ choice: 'try' }));
      else setStep(tk.step);
    } catch (e) {
      setError(e instanceof StepError ? e.message : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => void begin(), []);
  // A search of the network for what the draft's match finds: its outcome arrives on the event connection.
  useEffect(() => {
    if (!talk || step?.kind !== 'progress') return;
    return onSetupStep((d) => {
      const pushed = d as { flow_id?: string; step?: Step };
      if (pushed.flow_id !== talk.flow || !pushed.step) return;
      talk.step = pushed.step;
      setStep(pushed.step);
    });
  }, [talk, step]);
  /** Sends an answer; whether a step came back for it (the form clears its secrets only then). */
  const answer = async (input: Record<string, unknown>): Promise<boolean> => {
    if (!talk) return false;
    setBusy(true);
    setError(null);
    try {
      const from = talk.step.kind;
      const s = await talk.answer(input);
      if (input.choice === 'save' && (s.kind === 'done' || s.kind === 'error')) onSaved(s);
      setBack(s.kind === 'error' && from === 'form');
      setStep(s);
      return true;
    } catch (e) {
      if (ended(e)) {
        await begin();
        return false;
      }
      setError(errorText(e));
      return false;
    } finally {
      setBusy(false);
    }
  };
  const s = step;
  const report = s?.kind === 'choice' && s.choices?.some((c) => c.id === 'read');
  const confirmSave = s?.kind === 'choice' && !report && s.choices?.some((c) => c.id === 'save') && !s.choices.some((c) => c.id === 'try');
  const commands = report ? (s.choices ?? []).filter((c) => c.id.startsWith('cmd:')) : [];
  // What the draft's match found on the network, and "Enter an address".
  const found = s?.kind === 'choice' && !report && !confirmSave && !!s.choices?.some((c) => c.id === 'address');
  return (
    <Dialog open onClose={onClose} size="lg" title={t('describe.try_title')} description={s?.kind === 'form' ? t('describe.try_intro') : undefined}>
      {!s && !error && (
        <div class="center" aria-busy="true">
          <Spinner label={t('describe.trying')} />
        </div>
      )}
      {error && (
        <div class="notice tone-warn" role="alert">
          <Icon name="warn" />
          <div class="notice-body">{error}</div>
        </div>
      )}
      {s?.kind === 'form' && (
        <div class="stack">
          {busy && (
            <p class="cluster muted small" role="status">
              <Spinner /> {t('describe.trying')}
            </p>
          )}
          <Form form={(s.form ?? {}) as FormSchema} onSubmit={answer} busy={busy} key={JSON.stringify(s.form)} />
        </div>
      )}
      {report && (
        <div class="stack">
          <h3 class="desc-report-title">{s.title}</h3>
          <ModuleText text={s.text ?? ''} />
          {s.table && <StepTable table={s.table} />}
          <div class="cluster">
            <Button icon="refresh" busy={busy} onClick={() => void answer({ choice: 'read' })}>
              {t('describe.read_again')}
            </Button>
            <Button variant="quiet" icon="sliders" disabled={busy} onClick={() => void answer({ choice: 'settings' })}>
              {t('describe.change_settings')}
            </Button>
            <Button variant="quiet" icon="check" disabled={busy} onClick={() => void answer({ choice: 'save' })}>
              {t('common.save')}
            </Button>
          </div>
          {commands.length > 0 && (
            <div class="stack-sm">
              <span class="field-label">{t('describe.commands')}</span>
              <div class="cluster">
                {commands.map((c) => (
                  <Button size="sm" key={c.id} icon="bolt" disabled={busy} onClick={() => void answer({ choice: c.id })}>
                    {commandLabel(c.id, c.title)}
                  </Button>
                ))}
              </div>
            </div>
          )}
        </div>
      )}
      {confirmSave && (
        <div class="stack">
          <div class="notice tone-warn">
            <Icon name="warn" />
            <div class="notice-body">
              <strong>{t('describe.stop_title')}</strong>
              <ModuleText text={s.text ?? ''} />
            </div>
          </div>
          <div class="form-actions">
            <Button onClick={() => void answer({ choice: 'edit' }).then(onClose)}>{t('common.cancel')}</Button>
            <Button variant="danger" busy={busy} onClick={() => void answer({ choice: 'save' })}>
              {t('describe.save_anyway')}
            </Button>
          </div>
        </div>
      )}
      {s?.kind === 'progress' && (
        <p class="cluster muted" role="status">
          <Spinner /> {s.text ?? s.title}
        </p>
      )}
      {found && (
        <div class="stack">
          <h3 class="desc-report-title">{s.title}</h3>
          {s.text && <ModuleText text={s.text} />}
          <div class="list">
            {(s.choices ?? []).map((c) => (
              <button type="button" class="row row-link" key={c.id} disabled={busy} onClick={() => void answer({ choice: c.id })}>
                <span class="row-text">
                  <span class="row-title">{c.title}</span>
                  {c.text && <span class="row-sub">{c.text}</span>}
                </span>
                <Icon name="right" size={16} class="row-chevron" />
              </button>
            ))}
          </div>
        </div>
      )}
      {s?.kind === 'choice' && !report && !confirmSave && !found && (
        <div class="notice tone-info">
          <Icon name="info" />
          <div class="notice-body">
            <ModuleText text={s.text ?? s.title} />
          </div>
        </div>
      )}
      {(s?.kind === 'error' || s?.kind === 'done') && (
        <div class="stack">
          <div class={s.kind === 'done' ? 'notice tone-ok' : 'notice tone-warn'} role={s.kind === 'error' ? 'alert' : 'status'}>
            <Icon name={s.kind === 'done' ? 'check' : 'warn'} />
            <div class="notice-body">
              <strong>{s.title}</strong>
              <ModuleText text={s.text ?? ''} />
            </div>
          </div>
          <div class="form-actions">
            <Button onClick={onClose}>{t('common.close')}</Button>
            {s.kind === 'error' && back && (
              <Button variant="primary" icon="back" busy={busy} onClick={() => void answer({})}>
                {t('common.back')}
              </Button>
            )}
          </div>
        </div>
      )}
    </Dialog>
  );
}

