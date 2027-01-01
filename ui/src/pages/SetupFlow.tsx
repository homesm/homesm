// A set-up conversation a module offers, drawn step by step: a form (from the
// JSON Schema subset of the module protocol), a choice, progress, done or an
// error, each with the QR code or table the step may carry; a device found
// whose firmware is too old is shown and cannot be chosen, and an error step
// about one says it in the UI's words (StepParts.tsx). This is how
// devices are added (a demo home, WLED lights, described devices, a Zigbee
// network) and how a device that does not answer is brought back
// (`reconnect`): its end says whether it is back, or which device answered
// instead.
import { useEffect, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, ApiError } from '../api/client';
import type { Device, SetupStep } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Meter, PasswordField, SelectField, Spinner, SwitchRow, TextAreaField, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { devices, modules, onSetupStep } from '../state/live';
import { lazyPart } from '../kit/lazy';
import { num } from '../text/format';
import { t } from '../text/t';
import { OwnProgram } from './OwnProgram';
import { StepParts, TooOld, TooOldEntry } from './StepParts';

const Arrivals = lazyPart(() => import('./add/Arrivals').then((m) => m.Arrivals));

interface FieldSchema {
  type?: 'string' | 'integer' | 'number' | 'boolean';
  title?: string;
  description?: string;
  default?: unknown;
  enum?: unknown[];
  minLength?: number;
  maxLength?: number;
  pattern?: string;
  format?: string;
  minimum?: number;
  maximum?: number;
}
export interface FormSchema {
  type?: 'object';
  required?: string[];
  properties?: Record<string, FieldSchema>;
  /** The order the fields are shown in (property names); others follow as listed. */
  order?: string[];
}

/** The form's fields in the order of its `order` list, then the ones it does not name. */
function fields(form: FormSchema): [string, FieldSchema][] {
  const order = form.order ?? [];
  const rank = (k: string) => {
    const i = order.indexOf(k);
    return i < 0 ? order.length : i;
  };
  // A stable sort: the fields the list does not name keep the order they came in.
  return Object.entries(form.properties ?? {}).sort(([a], [b]) => rank(a) - rank(b));
}

function initial(form: FormSchema): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [k, f] of Object.entries(form.properties ?? {})) {
    if (f.default !== undefined) out[k] = f.default;
    else if (f.type === 'boolean') out[k] = false;
    else if (f.enum?.length && form.required?.includes(k)) out[k] = f.enum[0];
  }
  return out;
}

/** A text's length in Unicode characters (code points), as the module protocol counts `minLength` and `maxLength`: never UTF-16 units, so that an emoji or a character beyond the first plane counts once. */
export const characters = (s: string) => [...s].length;

/** A limit as the person's region writes numbers ("4,096" in English, "4.096" in German), as a module's own hint writes it. */
const limit = (n: number) => num(n, 10);

/** What is wrong with a field's value, in the UI's words: the browser's own checks are off (the form is `noValidate`), so a
 * number's minimum and maximum are said here as a text's length is. */
function fieldError(f: FieldSchema, v: unknown, required: boolean): string | null {
  const empty = v === undefined || v === '' || v === null;
  if (empty) return required ? t('flow.required') : null;
  if (f.type === 'integer' || f.type === 'number') {
    const n = Number(v);
    if (Number.isNaN(n) || (f.type === 'integer' && !Number.isInteger(n))) return t('flow.not_number');
    if (f.minimum !== undefined && n < f.minimum) return t('flow.at_least', { min: limit(f.minimum) });
    if (f.maximum !== undefined && n > f.maximum) return t('flow.at_most', { max: limit(f.maximum) });
  }
  if (f.type === 'string' || !f.type) {
    const s = String(v);
    const n = characters(s);
    if (f.minLength && n < f.minLength) return t('flow.min_length', { count: f.minLength, n: limit(f.minLength) });
    if (f.maxLength && n > f.maxLength) return t('flow.max_length', { count: f.maxLength, n: limit(f.maxLength) });
    if (f.pattern) {
      try {
        if (!new RegExp(`^(?:${f.pattern})$`, 'u').test(s)) return t('flow.pattern');
      } catch {
        /* a pattern the browser does not know: the module checks it */
      }
    }
  }
  return null;
}

/** A field whose value is never shown again once the module has it: a text of several lines (a configuration with its keys) and a secret. */
const forgotten = (f: FieldSchema) => f.format === 'multiline' || f.format === 'password';

/** A step's form. `onSubmit` answers whether the module took the answer (a step came back): only then are the values of `forgotten` fields cleared, so that a request that failed (no connection, the core refused it) leaves what was typed in place to send again. */
export function Form({ form, onSubmit, busy }: { form: FormSchema; onSubmit: (v: Record<string, unknown>) => void | Promise<boolean>; busy: boolean }) {
  const [values, setValues] = useState<Record<string, unknown>>(() => initial(form));
  const [tried, setTried] = useState(false);
  const props = fields(form);
  const req = new Set(form.required ?? []);
  const errors = Object.fromEntries(props.map(([k, f]) => [k, fieldError(f, values[k], req.has(k))]));
  const ok = Object.values(errors).every((e) => !e);
  const set = (k: string, v: unknown) => setValues({ ...values, [k]: v });
  const out = () => {
    const r: Record<string, unknown> = {};
    for (const [k, f] of props) {
      const v = values[k];
      if (v === undefined || v === '') continue;
      r[k] = f.type === 'integer' || f.type === 'number' ? Number(v) : v;
    }
    return r;
  };
  return (
    <form
      class="form"
      id="flow-form"
      // The UI says what is wrong in its own words (fieldError), never with the browser's message for a number's limit.
      noValidate
      onSubmit={async (e) => {
        e.preventDefault();
        setTried(true);
        if (!ok) return;
        if ((await onSubmit(out())) === false) return;
        // A text of several lines and a secret are never shown again once the module has them: not when it
        // answers with this form again (a password field could show its value), nor after an error step.
        // They are kept nowhere else.
        const gone = props.filter(([, f]) => forgotten(f)).map(([k]) => k);
        if (gone.length) {
          setValues((v) => Object.fromEntries(Object.entries(v).filter(([k]) => !gone.includes(k))));
          setTried(false);
        }
      }}
    >
      {props.map(([k, f]) => {
        // "(optional)" once: a module's own title, in English, may say it already ("Auth key (optional)").
        const mark = ` (${t('common.optional')})`;
        const title = f.title ?? k;
        const said = [mark, ' (optional)'].some((x) => title.toLocaleLowerCase().endsWith(x.toLocaleLowerCase()));
        const label = req.has(k) || said ? title : title + mark;
        const err = tried ? errors[k] : null;
        if (f.type === 'boolean') return <SwitchRow key={k} label={f.title ?? k} hint={f.description} checked={!!values[k]} onChange={(v) => set(k, v)} />;
        if (f.enum)
          return (
            <SelectField
              key={k}
              label={label}
              hint={f.description}
              value={String(values[k] ?? '')}
              onValue={(v) => set(k, f.enum!.find((x) => String(x) === v))}
              options={f.enum.map((x) => ({ value: String(x), label: String(x) }))}
              placeholder={req.has(k) ? undefined : '—'}
              error={err}
            />
          );
        if (f.format === 'multiline') return <TextAreaField key={k} label={label} hint={f.description} value={String(values[k] ?? '')} onValue={(v) => set(k, v)} error={err} />;
        if (f.format === 'password') return <PasswordField key={k} label={label} hint={f.description} value={String(values[k] ?? '')} onValue={(v) => set(k, v)} error={err} autoComplete="off" />;
        const numeric = f.type === 'integer' || f.type === 'number';
        return (
          <TextField
            key={k}
            label={label}
            hint={f.description}
            value={String(values[k] ?? '')}
            onValue={(v) => set(k, v)}
            error={err}
            type={numeric ? 'number' : 'text'}
            inputMode={numeric ? (f.type === 'integer' ? 'numeric' : 'decimal') : undefined}
            min={f.minimum}
            max={f.maximum}
            step={f.type === 'number' ? 'any' : undefined}
          />
        );
      })}
      <div class="form-actions">
        <Button type="submit" variant="primary" busy={busy} icon="right">
          {t('common.next')}
        </Button>
      </div>
    </form>
  );
}

/** A search's choice that does not offer the pick: one that offers "Enter an address" beside what it found. */
const passesFor = (pick: string | undefined) => (s: SetupStep) =>
  s.step.kind === 'choice' && !!s.step.choices?.some((c) => c.id === 'address') && !s.step.choices?.some((c) => c.id === pick);

/** Runs one conversation in a dialog, from its first step to done. */
export function SetupFlow({
  module,
  flow,
  network,
  title,
  onClose,
  pick,
  past,
  resume,
  arrivals,
  next,
  stay,
  reconnect,
  onUnsupported,
  onOther,
}: {
  module: string;
  flow: string;
  /** The module's network the conversation is for: one its network lists in `setup`. */
  network?: string;
  title: string;
  onClose: () => void;
  /** Answered by itself when the first choice offers it: the device the conversation is started from, or one found by a search. */
  pick?: string;
  /** The pick stands past a search: when the search's choice does not offer it as an entry, the pick is answered there, and the module opens its form, with the address the search found for it when it found one. */
  past?: boolean;
  /** A conversation already started (a search), to go on with instead of starting one. */
  resume?: SetupStep;
  /** At the end: the devices it added, each to name, put in a room and show on the home screen or not. */
  arrivals?: boolean;
  /** At the end, the next thing to do (setting up a network, then adding a device on it). */
  next?: { label: string; run: () => void };
  /** At the end the person stays on the page that started it (Settings › Connection): the main button closes the dialog. */
  stay?: boolean;
  /** The device a reconnect conversation brings back: started for it (`POST /devices/{id}/reconnect`). */
  reconnect?: Device;
  /** Its module refuses to reconnect this device: the caller shows its checklist. */
  onUnsupported?: () => void;
  /** A different device answered: the caller offers to put it in the old one's place. */
  onOther?: (d: Device) => void;
}) {
  const [, go] = useLocation();
  const [step, setStep] = useState<SetupStep | null>(null);
  const known = useRef<ReadonlySet<string>>(new Set((devices.peek() ?? []).map((d) => d.id)));
  const picked = useRef(false);
  const resumed = useRef(false);
  const passes = passesFor(pick);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const asking = useRef<ReturnType<typeof setTimeout>>();
  const start = async () => {
    setBusy(true);
    setError(null);
    setStep(null);
    try {
      let s = resume && !resumed.current ? resume : reconnect ? await api.reconnect(reconnect.id) : await api.startSetup(module, flow, network);
      resumed.current = true;
      if (pick && !picked.current && past && passes(s)) {
        picked.current = true;
        s = await api.setupStep(s.flow_id, { choice: pick });
      }
      if (pick && !picked.current && s.step.kind === 'choice' && s.step.choices?.some((c) => c.id === pick && !c.firmware_required)) {
        picked.current = true;
        s = await api.setupStep(s.flow_id, { choice: pick });
      }
      setStep(s);
    } catch (e) {
      if (reconnect && onUnsupported && e instanceof ApiError && e.code === 'unsupported_command') {
        onUnsupported();
        return;
      }
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    void start();
    return () => clearTimeout(asking.current);
  }, [module, flow, network]);

  /** Sends an answer; whether a step came back for it (false when the request failed: the error is shown, the step stays). */
  const answer = async (input: Record<string, unknown>): Promise<boolean> => {
    if (!step) return false;
    setBusy(true);
    setError(null);
    try {
      const sent = Date.now();
      let next = await api.setupStep(step.flow_id, input);
      // Going back from a step that arrived on the event connection: the core
      // may first answer with that same step, which it kept for anyone asking.
      const same = (a: SetupStep, b: SetupStep) =>
        a.step.kind === b.step.kind && a.step.title === b.step.title && a.step.text === b.step.text;
      if (Object.keys(input).length === 0 && step.step.kind !== 'progress' && same(next, step)) {
        next = await api.setupStep(step.flow_id, {});
      }
      // A step pushed while this answer was on its way is newer than a progress step.
      if (!(next.step.kind === 'progress' && pushedAt.current > sent)) setStep(next);
      return true;
    } catch (e) {
      setError(errorText(e));
      return false;
    } finally {
      setBusy(false);
    }
  };
  const pushedAt = useRef(0);

  // Progress: the next step arrives on the event connection when the module
  // moves on (a press was seen, the check ended). If nothing has come after a
  // minute, the person may ask for it.
  const [stuck, setStuck] = useState(false);
  useEffect(() => {
    if (!step) return;
    const flowId = step.flow_id;
    const off = onSetupStep((d) => {
      const s = d as SetupStep;
      if (s?.flow_id === flowId && s.step) {
        pushedAt.current = Date.now();
        setStep(s);
        // A search that ended: the device it was started for is chosen by itself, or a description picked
        // in "Add a device" past it.
        if (pick && !picked.current && s.step.kind === 'choice' && s.step.choices?.some((c) => c.id === pick && !c.firmware_required)) {
          picked.current = true;
          void answer({ choice: pick });
        } else if (pick && !picked.current && past && passes(s)) {
          picked.current = true;
          void api.setupStep(s.flow_id, { choice: pick }).then(setStep, (e) => setError(errorText(e)));
        }
      }
    });
    setStuck(false);
    if (step.step.kind === 'progress') asking.current = setTimeout(() => setStuck(true), 60_000);
    return () => {
      off();
      clearTimeout(asking.current);
    };
  }, [step]);

  const s = step?.step;
  // A reconnect conversation's end: the device back, another one instead, or none.
  const answered = reconnect && s?.kind === 'done' ? s.device : undefined;
  const back = !!reconnect && answered === reconnect.module_device;
  const other = reconnect && answered && !back ? (devices.value ?? []).find((d) => d.module === reconnect.module && d.module_device === answered) : undefined;
  // An error step for a device too old for its module: the UI's words in place of the module's.
  const tooOld = s?.kind === 'error' ? s.firmware_required : undefined;
  return (
    <Dialog
      open
      onClose={onClose}
      // Every word of the conversation is its module's: whose module it is stands above them all.
      mark={<OwnProgram m={(modules.value ?? []).find((m) => m.id === module)} />}
      title={other ? t('reach.other_title') : back && reconnect ? t('reach.back_title', { name: reconnect.name }) : tooOld ? t('firmware.too_old') : s?.title || title}
      description={s?.kind !== 'form' && s?.kind !== 'choice' ? undefined : s?.text}
    >
      {!step && !error && (
        <div class="center" aria-busy="true">
          <Spinner label={t('common.loading')} />
        </div>
      )}
      {error && (
        <div class="notice tone-warn" role="alert">
          <Icon name="warn" />
          <div class="notice-body">
            <span>{error}</span>
            <div>
              <Button size="sm" onClick={step ? () => setError(null) : start}>
                {t('common.try_again')}
              </Button>
            </div>
          </div>
        </div>
      )}
      {s && <StepParts step={s} />}
      {/* Whose user the Commands module's programs run as: HomeSM's words, in the person's language, above the module's form. */}
      {s?.kind === 'form' && module === 'commands' && (
        <div class="notice tone-warn" role="note">
          <Icon name="info" />
          <div class="notice-body">{t('commands.runs_as')}</div>
        </div>
      )}
      {s?.kind === 'form' && <Form form={(s.form ?? {}) as FormSchema} onSubmit={answer} busy={busy} key={JSON.stringify(s.form)} />}
      {s?.kind === 'choice' && (
        <div class="choice-list">
          {(s.choices ?? []).map((c) =>
            c.firmware_required ? (
              <TooOldEntry entry={c} key={c.id} />
            ) : (
              <button type="button" class="choice" key={c.id} disabled={busy} onClick={() => answer({ choice: c.id })}>
                <span class="choice-title">{c.title}</span>
                {c.text && <span class="choice-text">{c.text}</span>}
              </button>
            ),
          )}
        </div>
      )}
      {s?.kind === 'progress' && (
        <div class="stack-sm" role="status">
          {s.text && <p>{s.text}</p>}
          {s.progress !== undefined ? (
            <>
              <Meter value={s.progress} max={100} label={s.title} />
              <p class="muted small">{t('flow.progress', { percent: Math.round(s.progress) })}</p>
            </>
          ) : (
            <p class="cluster muted small">
              <Spinner /> {reconnect ? t('reach.waiting') : t('flow.working')}
            </p>
          )}
          {stuck && (
            <div>
              <Button size="sm" onClick={() => answer({})}>
                {t('flow.ask_again')}
              </Button>
            </div>
          )}
        </div>
      )}
      {s?.kind === 'done' && reconnect && (
        <div class="stack">
          <div class={back || other ? 'notice tone-ok' : 'notice tone-warn'} role="status">
            <Icon name={back || other ? 'check' : 'warn'} />
            <div class="notice-body">
              {other ? t('reach.other_text', { other: other.name, name: reconnect.name }) : back ? t('reach.back') : s.text || t('reach.not_back')}
            </div>
          </div>
          <div class="form-actions">
            <Button variant={other && onOther ? 'secondary' : 'primary'} onClick={onClose}>
              {t('common.close')}
            </Button>
            {other && onOther && (
              <Button variant="primary" icon="refresh" onClick={() => onOther(other)}>
                {t('reach.put_in_place')}
              </Button>
            )}
          </div>
        </div>
      )}
      {s?.kind === 'done' && !reconnect && (
        <div class="stack">
          <div class="notice tone-ok">
            <Icon name="check" />
            <div class="notice-body step-text">{s.text || t('flow.done')}</div>
          </div>
          {arrivals && <Arrivals module={module} known={known.current} />}
          <div class="form-actions">
            <Button variant={stay ? 'primary' : 'secondary'} onClick={onClose}>
              {t('common.close')}
            </Button>
            {stay ? null : next ? (
              <Button
                variant="primary"
                icon="right"
                onClick={() => {
                  onClose();
                  next.run();
                }}
              >
                {next.label}
              </Button>
            ) : (
              <Button
                variant="primary"
                icon="home"
                onClick={() => {
                  onClose();
                  go('/');
                }}
              >
                {t('flow.see_devices')}
              </Button>
            )}
          </div>
        </div>
      )}
      {s?.kind === 'error' && (
        <div class="stack">
          <div class="notice tone-warn" role="alert">
            <Icon name="warn" />
            <div class="notice-body">{tooOld ? <TooOld need={tooOld} on="step" /> : s.text || t('flow.failed')}</div>
          </div>
          <div class="form-actions">
            <Button onClick={onClose}>{t('common.close')}</Button>
            <Button icon="refresh" onClick={start}>
              {t('flow.start_again')}
            </Button>
            <Button variant="primary" icon="back" busy={busy} onClick={() => answer({})}>
              {t('common.back')}
            </Button>
          </div>
        </div>
      )}
    </Dialog>
  );
}
