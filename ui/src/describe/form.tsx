// The description editor's form: the common parts of a description
// (identity and kind, the settings a person enters, the connection, the
// polls, the parts with their capabilities, values, commands and events)
// edited on the document itself. Everything else is in the text view; the
// form keeps what it does not show.
import { createContext, type ComponentChildren } from 'preact';
import { useContext, useState } from 'preact/hooks';
import type { Capability } from '../api/types';
import { Icon } from '../kit/icons';
import { Button, Card, IconButton, SelectField, Switch, TextField, type Option } from '../kit/kit';
import { capabilities, kinds } from '../state/system';
import { compare } from '../text/format';
import { capName, commandName, eventName, kindName, valueName } from '../text/names';
import { t, type Key } from '../text/t';
import { HEX } from './written';
import { inHex, type Hex, type Json, type JsonObject } from './yaml';

const isObject = (v: unknown): v is JsonObject => !!v && typeof v === 'object' && !Array.isArray(v);
const obj = (v: Json | undefined): JsonObject => (isObject(v) ? v : {});
const arr = (v: Json | undefined): Json[] => (Array.isArray(v) ? v : []);
const str = (v: Json | undefined): string => (v === undefined || v === null ? '' : typeof v === 'string' ? v : JSON.stringify(v));

type Path = (string | number)[];
export type Edit = (path: Path, f: (o: JsonObject) => void) => void;

/** Sets a member, or leaves it out when it is empty. */
function put(o: JsonObject, k: string, v: Json | undefined) {
  if (v === undefined || v === '') delete o[k];
  else o[k] = v;
}

/** Walks to the object at `path`, making what is missing. */
export function walk(root: JsonObject, path: Path): JsonObject {
  let at: Json = root;
  for (const [i, k] of path.entries()) {
    const next = path[i + 1];
    const holder = at as JsonObject & Json[];
    let child = holder[k as never] as Json | undefined;
    if (typeof next === 'number' ? !Array.isArray(child) : !isObject(child)) {
      child = typeof next === 'number' ? [] : {};
      holder[k as never] = child as never;
    }
    at = child!;
  }
  return at as JsonObject;
}

// ---------------------------------------------------------------- fields

function Str({ label, value, onChange, hint, mono, placeholder }: { label: string; value: Json | undefined; onChange: (v: string | undefined) => void; hint?: string; mono?: boolean; placeholder?: string }) {
  return <TextField label={label} hint={hint} value={str(value)} onValue={(v) => onChange(v === '' ? undefined : v)} class={mono ? 'desc-mono' : undefined} placeholder={placeholder} spellcheck={false} autoComplete="off" />;
}

/**
 * How the description's numbers are written in hex (yaml.ts, Hex), and what a person types in hex or no longer
 * in hex at a place (`null`), which the editor writes so with the next change.
 */
export interface HexWritten {
  hex: Hex;
  typed: (at: string, raw: string | null) => void;
}

const HexContext = createContext<HexWritten>({ hex: new Map(), typed: () => {} });

/**
 * A number; what is being typed is kept as typed until the field is left. `at`: its place, as the check names
 * places; a whole number the author wrote in hex there is shown as written.
 */
function Num({ label, value, onChange, hint, at }: { label: string; value: Json | undefined; onChange: (v: Json | undefined) => void; hint?: string; at?: string }) {
  const [typing, setTyping] = useState<string | null>(null);
  const written = useContext(HexContext);
  const shown = typeof value === 'number' && at !== undefined ? inHex(value, written.hex.get(at)) : null;
  return (
    <TextField
      label={label}
      hint={hint}
      inputMode="decimal"
      class="desc-mono"
      value={typing ?? shown ?? str(value)}
      onValue={(v) => {
        setTyping(v);
        const s = v.trim();
        if (at !== undefined) written.typed(at, HEX.test(s) ? s : null);
        if (!s) return onChange(undefined);
        const n = /^0x[0-9a-f]+$/i.test(s) ? Number.parseInt(s.slice(2), 16) : Number(s);
        onChange(Number.isFinite(n) ? n : s);
      }}
      onBlur={() => setTyping(null)}
    />
  );
}

/**
 * A value written as JSON, or as text when it is not JSON (a payload, a template). `at`: its place, where a number
 * may be written in hex (a Modbus port or unit): a whole number in hex is shown as written there, and one typed in
 * hex is that number, kept in hex.
 */
function Template({ label, value, onChange, hint, at }: { label: string; value: Json | undefined; onChange: (v: Json | undefined) => void; hint?: string; at?: string }) {
  const [typing, setTyping] = useState<string | null>(null);
  const written = useContext(HexContext);
  const shown = typeof value === 'number' && at !== undefined ? inHex(value, written.hex.get(at)) : null;
  return (
    <TextField
      label={label}
      hint={hint}
      class="desc-mono"
      spellcheck={false}
      value={typing ?? shown ?? (typeof value === 'string' ? value : value === undefined ? '' : JSON.stringify(value))}
      onValue={(v) => {
        setTyping(v);
        if (at !== undefined) {
          const s = v.trim();
          written.typed(at, HEX.test(s) ? s : null);
          if (HEX.test(s)) return onChange(Number.parseInt(s.slice(2), 16));
        }
        if (!v) return onChange(undefined);
        if (/^[[{"]|^-?\d|^(true|false|null)$/.test(v.trim())) {
          try {
            return onChange(JSON.parse(v) as Json);
          } catch {
            /* not JSON yet: kept as text */
          }
        }
        onChange(v);
      }}
      onBlur={() => setTyping(null)}
    />
  );
}

function Pick({ label, value, options, onChange, none }: { label: string; value: Json | undefined; options: Option[]; onChange: (v: string | undefined) => void; none?: string }) {
  const v = str(value);
  const all = none !== undefined ? [{ value: '', label: none }, ...options] : options;
  if (v && !all.some((o) => o.value === v)) all.push({ value: v, label: v });
  return <SelectField label={label} value={v} options={all} onValue={(x) => onChange(x || undefined)} />;
}

function Flag({ label, value, onChange }: { label: string; value: Json | undefined; onChange: (v: boolean | undefined) => void }) {
  return (
    <label class="desc-flag">
      <Switch checked={value === true} onChange={(v) => onChange(v || undefined)} size="sm" />
      <span>{label}</span>
    </label>
  );
}

function Remove({ onClick }: { onClick: () => void }) {
  return <IconButton icon="trash" size="sm" label={t('common.remove')} onClick={onClick} />;
}

function Group({ title, children, actions }: { title: ComponentChildren; children: ComponentChildren; actions?: ComponentChildren }) {
  return (
    <div class="desc-group">
      <div class="desc-group-head">
        <span class="desc-group-title">{title}</span>
        {actions}
      </div>
      <div class="desc-grid">{children}</div>
    </div>
  );
}

const opts = (values: string[], label: (v: string) => string = (v) => v): Option[] => values.map((value) => ({ value, label: label(value) }));

// ---------------------------------------------------------------- the parts of a description

function Identity({ doc, edit }: { doc: JsonObject; edit: Edit }) {
  const kindOptions = [...kinds.value.keys()].map((k) => ({ value: k, label: kindName(k) })).sort((a, b) => compare(a.label, b.label));
  const set = (k: string) => (v: Json | undefined) => edit([], (d) => put(d, k, v));
  return (
    <Card title={t('describe.form.device')}>
      <div class="desc-grid">
        <Str label={t('describe.form.id')} hint={t('describe.form.id_hint')} value={doc.id} onChange={set('id')} mono />
        <Str label={t('describe.form.maker')} value={doc.maker} onChange={set('maker')} />
        <Str label={t('describe.form.model')} value={doc.model} onChange={set('model')} />
        <Str label={t('describe.form.title')} value={doc.title} onChange={set('title')} />
        <Pick label={t('describe.form.protocol')} value={doc.protocol} options={opts(['http', 'mqtt', 'modbus'], (p) => t(`describe.protocol.${p}` as Key))} onChange={set('protocol')} />
        <Pick label={t('describe.form.kind')} value={doc.kind} options={kindOptions} onChange={set('kind')} />
      </div>
      <label class="field">
        <span class="field-label">{t('describe.form.notes')}</span>
        <textarea class="input desc-notes" value={str(doc.notes)} onInput={(e) => set('notes')((e.target as HTMLTextAreaElement).value || undefined)} />
      </label>
    </Card>
  );
}

const SETTING_TYPES = ['string', 'integer', 'number', 'boolean'];

function Settings({ doc, edit }: { doc: JsonObject; edit: Edit }) {
  const settings = Object.entries(obj(doc.settings));
  const rename = (from: string, to: string) =>
    edit([], (d) => {
      const s = obj(d.settings);
      if (!to || to in s) return;
      d.settings = Object.fromEntries(Object.entries(s).map(([k, v]) => [k === from ? to : k, v]));
    });
  return (
    <Card
      title={t('describe.form.settings')}
      actions={
        <Button
          size="sm"
          icon="plus"
          onClick={() =>
            edit(['settings'], (s) => {
              let n = 1;
              while (`setting_${n}` in s) n++;
              s[`setting_${n}`] = { type: 'string', title: t('describe.form.new_setting') };
            })
          }
        >
          {t('describe.form.add_setting')}
        </Button>
      }
    >
      {settings.map(([name, raw]) => {
        const s = obj(raw);
        const set = (k: string) => (v: Json | undefined) => edit(['settings', name], (o) => put(o, k, v));
        const numeric = s.type === 'integer' || s.type === 'number';
        return (
          <Group key={name} title={<code>{`{${name}}`}</code>} actions={<Remove onClick={() => edit(['settings'], (o) => delete o[name])} />}>
            <Str label={t('describe.form.name')} value={name} onChange={(v) => v && rename(name, v)} mono />
            <Pick label={t('describe.form.type')} value={s.type} options={opts(SETTING_TYPES, (x) => t(`describe.setting.${x}` as Key))} onChange={set('type')} />
            <Str label={t('describe.form.label')} value={s.title} onChange={set('title')} />
            <Str label={t('describe.form.help')} value={s.description} onChange={set('description')} />
            {s.type === 'string' && <Pick label={t('describe.form.format')} value={s.format} none={t('common.none')} options={opts(['password', 'hostname'], (x) => t(`describe.format.${x}` as Key))} onChange={set('format')} />}
            {s.type === 'string' && <Str label={t('describe.form.pattern')} value={s.pattern} onChange={set('pattern')} mono />}
            {numeric && <Num label={t('describe.form.minimum')} value={s.minimum} onChange={set('minimum')} at={`settings/${name}/minimum`} />}
            {numeric && <Num label={t('describe.form.maximum')} value={s.maximum} onChange={set('maximum')} at={`settings/${name}/maximum`} />}
            {numeric ? <Num label={t('describe.form.default')} value={s.default} onChange={set('default')} at={`settings/${name}/default`} /> : s.type === 'boolean' ? <Pick label={t('describe.form.default')} value={s.default === undefined ? '' : String(s.default)} none={t('common.none')} options={[{ value: 'true', label: t('common.yes') }, { value: 'false', label: t('common.no') }]} onChange={(v) => set('default')(v === undefined ? undefined : v === 'true')} /> : <Str label={t('describe.form.default')} value={s.default} onChange={set('default')} />}
          </Group>
        );
      })}
    </Card>
  );
}

function Connection({ doc, edit }: { doc: JsonObject; edit: Edit }) {
  const protocol = String(doc.protocol ?? '');
  const c = obj(obj(doc.connection)[protocol]);
  const set = (k: string) => (v: Json | undefined) => edit(['connection', protocol], (o) => put(o, k, v));
  if (!['http', 'mqtt', 'modbus'].includes(protocol)) return null;
  return (
    <Card title={t('describe.form.connection')}>
      <div class="desc-grid">
        {protocol === 'http' && (
          <>
            <Str label={t('describe.form.base')} hint={t('describe.form.base_hint')} value={c.base} onChange={set('base')} mono />
            <Pick label={t('describe.form.auth')} value={c.auth ?? 'none'} options={opts(['none', 'basic', 'bearer', 'header'], (x) => t(`describe.auth.${x}` as Key))} onChange={(v) => set('auth')(v === 'none' ? undefined : v)} />
            {c.auth === 'basic' && <Str label={t('describe.form.user')} value={c.user} onChange={set('user')} mono />}
            {c.auth === 'basic' && <Str label={t('describe.form.password')} value={c.password} onChange={set('password')} mono placeholder="{password}" />}
            {c.auth === 'bearer' && <Str label={t('describe.form.token')} value={c.token} onChange={set('token')} mono />}
            {c.auth === 'header' && <Str label={t('describe.form.header')} hint={t('describe.form.header_hint')} value={c.header} onChange={set('header')} mono placeholder="X-Api-Key" />}
            {c.auth === 'header' && <Str label={t('describe.form.key')} hint={t('describe.form.key_hint')} value={c.key} onChange={set('key')} mono placeholder="{api_key}" />}
            <Str label={t('describe.form.timeout')} hint={t('describe.form.duration_hint')} value={c.timeout} onChange={set('timeout')} mono />
          </>
        )}
        {protocol === 'mqtt' && (
          <>
            <Str label={t('describe.form.base_topic')} hint={t('describe.form.base_topic_hint')} value={c.base_topic} onChange={set('base_topic')} mono />
            <Str label={t('describe.form.availability')} hint={t('describe.form.availability_hint')} value={obj(c.availability).topic} onChange={(v) => edit(['connection', 'mqtt'], (o) => (v ? (o.availability = { ...obj(o.availability), topic: v, map: arr(obj(o.availability).map).length ? arr(obj(o.availability).map) : [{ device: 'Online', value: true }, { device: 'Offline', value: false }] }) : delete o.availability))} mono />
          </>
        )}
        {protocol === 'modbus' && (
          <>
            <Str label={t('describe.form.host')} value={c.host} onChange={set('host')} mono placeholder="{host}" />
            <Template label={t('describe.form.port')} value={c.port} onChange={set('port')} hint="502" at="connection/modbus/port" />
            <Template label={t('describe.form.unit')} value={c.unit} onChange={set('unit')} at="connection/modbus/unit" />
            <Pick label={t('describe.form.word_order')} value={c.word_order ?? 'big'} options={opts(['big', 'little'], (x) => t(`describe.order.${x}` as Key))} onChange={(v) => set('word_order')(v === 'big' ? undefined : v)} />
            <Pick label={t('describe.form.baud')} value={c.baud === undefined ? '' : String(c.baud)} none={t('common.none')} options={opts(['1200', '2400', '4800', '9600', '19200', '38400', '57600', '115200'])} onChange={(v) => set('baud')(v ? Number(v) : undefined)} />
            <Pick label={t('describe.form.parity')} value={c.parity} none={t('common.none')} options={opts(['none', 'even', 'odd'], (x) => t(`describe.parity.${x}` as Key))} onChange={set('parity')} />
          </>
        )}
      </div>
    </Card>
  );
}

function Polls({ doc, edit }: { doc: JsonObject; edit: Edit }) {
  if (doc.protocol !== 'http') return null;
  const polls = arr(doc.polls);
  return (
    <Card
      title={t('describe.form.polls')}
      actions={
        <Button size="sm" icon="plus" onClick={() => edit([], (d) => (d.polls = [...arr(d.polls), { id: `poll_${arr(d.polls).length + 1}`, every: 'PT30S', http: { method: 'GET', path: '/' } }]))}>
          {t('describe.form.add_poll')}
        </Button>
      }
    >
      {polls.map((raw, i) => {
        const p = obj(raw);
        const h = obj(p.http);
        const setH = (k: string) => (v: Json | undefined) => edit(['polls', i, 'http'], (o) => put(o, k, v));
        return (
          <Group key={i} title={<code>{str(p.id)}</code>} actions={<Remove onClick={() => edit([], (d) => (d.polls = arr(d.polls).filter((_, k) => k !== i)))} />}>
            <Str label={t('describe.form.name')} value={p.id} onChange={(v) => edit(['polls', i], (o) => put(o, 'id', v))} mono />
            <Str label={t('describe.form.every')} hint={t('describe.form.duration_hint')} value={p.every} onChange={(v) => edit(['polls', i], (o) => put(o, 'every', v))} mono />
            <Pick label={t('describe.form.method')} value={h.method} options={opts(['GET', 'POST', 'PUT'])} onChange={setH('method')} />
            <Str label={t('describe.form.path')} value={h.path} onChange={setH('path')} mono />
            <Template label={t('describe.form.body')} value={h.body} onChange={setH('body')} />
          </Group>
        );
      })}
    </Card>
  );
}

// ---------------------------------------------------------------- bindings

const TABLES = ['coil', 'discrete_input', 'input_register', 'holding_register'];
const TYPES = ['bool', 'u16', 'i16', 'u32', 'i32', 'f32', 'u64', 'f64'];

/** A `map`: what the device sends, and the catalogue's value for it. */
function MapRows({ value, onChange, kind }: { value: Json | undefined; onChange: (v: Json | undefined) => void; kind?: string }) {
  const rows = arr(value).map(obj);
  const set = (next: JsonObject[]) => onChange(next.length ? next : undefined);
  const scalar = (s: string): Json => (s === 'true' ? true : s === 'false' ? false : s !== '' && Number.isFinite(Number(s)) ? Number(s) : s);
  return (
    <div class="desc-map">
      <span class="field-label">{t('describe.form.map')}</span>
      {rows.map((r, i) => (
        <div class="desc-map-row" key={i}>
          <input class="input desc-mono" aria-label={t('describe.form.device_sends')} placeholder={t('describe.form.device_sends')} value={str(r.device)} onInput={(e) => set(rows.map((x, k) => (k === i ? { ...x, device: scalar((e.target as HTMLInputElement).value) } : x)))} />
          <Icon name="right" size={16} />
          <input class="input desc-mono" aria-label={t('describe.form.means')} placeholder={t('describe.form.means')} value={str(r.value)} onInput={(e) => set(rows.map((x, k) => (k === i ? { ...x, value: kind === 'enum' || kind === 'text' ? (e.target as HTMLInputElement).value : scalar((e.target as HTMLInputElement).value) } : x)))} />
          <Remove onClick={() => set(rows.filter((_, k) => k !== i))} />
        </div>
      ))}
      <div>
        <Button size="sm" variant="quiet" icon="plus" onClick={() => set([...rows, { device: '', value: kind === 'boolean' ? true : '' }])}>
          {t('describe.form.add_map')}
        </Button>
      </div>
    </div>
  );
}

/** How one value is read, in the description's protocol. */
function ReadBinding({ protocol, b, polls, set, kind, at }: { protocol: string; b: JsonObject; polls: string[]; set: (k: string, v: Json | undefined) => void; kind?: string; at: string }) {
  return (
    <>
      <div class="desc-grid">
        {protocol === 'http' && <Pick label={t('describe.form.poll')} value={b.poll} options={opts(polls)} onChange={(v) => set('poll', v)} />}
        {protocol === 'http' && <Str label={t('describe.form.pointer')} hint={t('describe.form.pointer_hint')} value={b.pointer} onChange={(v) => set('pointer', v ?? '')} mono />}
        {protocol === 'mqtt' && <Str label={t('describe.form.topic')} value={b.topic} onChange={(v) => set('topic', v)} mono />}
        {protocol === 'mqtt' && <Str label={t('describe.form.pointer')} hint={t('describe.form.pointer_hint')} value={b.pointer} onChange={(v) => set('pointer', v)} mono />}
        {protocol === 'modbus' && <Pick label={t('describe.form.table')} value={b.table} options={opts(TABLES, (x) => t(`describe.table.${x}` as Key))} onChange={(v) => set('table', v)} />}
        {protocol === 'modbus' && <Num label={t('describe.form.address')} value={b.address} onChange={(v) => set('address', v)} at={`${at}/address`} />}
        {protocol === 'modbus' && <Pick label={t('describe.form.register_type')} value={b.type} options={opts(TYPES)} onChange={(v) => set('type', v)} />}
        {protocol === 'modbus' && <Str label={t('describe.form.every')} hint={t('describe.form.duration_hint')} value={b.every} onChange={(v) => set('every', v)} mono />}
        <Num label={t('describe.form.scale')} value={b.scale} onChange={(v) => set('scale', v)} at={`${at}/scale`} />
        <Num label={t('describe.form.offset')} value={b.offset} onChange={(v) => set('offset', v)} at={`${at}/offset`} />
        <Num label={t('describe.form.bit')} value={b.bit} onChange={(v) => set('bit', v)} at={`${at}/bit`} />
        <Flag label={t('describe.form.mireds')} value={b.mireds} onChange={(v) => set('mireds', v)} />
      </div>
      <MapRows value={b.map} onChange={(v) => set('map', v)} kind={kind} />
    </>
  );
}

/** How one command is sent. */
function WriteBinding({ protocol, b, set, at }: { protocol: string; b: JsonObject; set: (k: string, v: Json | undefined) => void; at: string }) {
  return (
    <div class="desc-grid">
      {protocol === 'http' && <Pick label={t('describe.form.method')} value={b.method} options={opts(['GET', 'POST', 'PUT'])} onChange={(v) => set('method', v)} />}
      {protocol === 'http' && <Str label={t('describe.form.path')} value={b.path} onChange={(v) => set('path', v)} mono />}
      {protocol === 'http' && <Template label={t('describe.form.body')} hint={t('describe.form.template_hint')} value={b.body} onChange={(v) => set('body', v)} />}
      {protocol === 'mqtt' && <Str label={t('describe.form.topic')} value={b.topic} onChange={(v) => set('topic', v)} mono />}
      {protocol === 'mqtt' && <Template label={t('describe.form.payload')} hint={t('describe.form.template_hint')} value={b.payload} onChange={(v) => set('payload', v ?? '')} />}
      {protocol === 'mqtt' && <Flag label={t('describe.form.retain')} value={b.retain} onChange={(v) => set('retain', v)} />}
      {protocol === 'modbus' && <Pick label={t('describe.form.table')} value={b.table} options={opts(['coil', 'holding_register'], (x) => t(`describe.table.${x}` as Key))} onChange={(v) => set('table', v)} />}
      {protocol === 'modbus' && <Num label={t('describe.form.address')} value={b.address} onChange={(v) => set('address', v)} at={`${at}/address`} />}
      {protocol === 'modbus' && <Pick label={t('describe.form.register_type')} value={b.type} options={opts(TYPES.slice(0, 6))} onChange={(v) => set('type', v)} />}
      {protocol === 'modbus' && <Template label={t('describe.form.value')} hint={t('describe.form.template_hint')} value={b.value} onChange={(v) => set('value', v)} />}
    </div>
  );
}

function first(protocol: string, read: boolean): JsonObject {
  if (protocol === 'http') return read ? { poll: '', pointer: '/' } : { method: 'GET', path: '/' };
  if (protocol === 'mqtt') return read ? { topic: '' } : { topic: '', payload: '' };
  return read ? { table: 'holding_register', address: 0, type: 'u16', every: 'PT30S' } : { table: 'holding_register', address: 0, type: 'u16', value: { $arg: '' } };
}

function CapabilityUse({ protocol, use, cap, polls, path, edit, onRemove }: { protocol: string; use: JsonObject; cap: Capability | undefined; polls: string[]; path: Path; edit: Edit; onRemove: () => void }) {
  const id = String(use.capability ?? '');
  const capOptions = [...capabilities.value.values()].map((c) => ({ value: c.id, label: capName(c.id) })).sort((a, b) => compare(a.label, b.label));
  const values = obj(use.values);
  const commands = obj(use.commands);
  const events = obj(use.events);
  const features = arr(use.features).map(String);
  return (
    <div class="desc-cap">
      <div class="desc-group-head">
        <span class="desc-group-title">{cap ? capName(id) : <code>{id}</code>}</span>
        <Remove onClick={onRemove} />
      </div>
      <div class="desc-grid">
        <Pick label={t('describe.form.capability')} value={id} options={capOptions} onChange={(v) => edit(path, (o) => (o.capability = v ?? ''))} />
        <Str label={t('describe.form.reports_every')} hint={t('describe.form.reports_every_hint')} value={use.reports_every} onChange={(v) => edit(path, (o) => put(o, 'reports_every', v))} mono />
      </div>
      {!!cap?.features?.length && (
        <div class="desc-checks">
          <span class="field-label">{t('describe.form.features')}</span>
          {cap.features.map((f) => (
            <label key={f.id} class="desc-check">
              <input type="checkbox" checked={features.includes(f.id)} onChange={(e) => edit(path, (o) => put(o, 'features', ((e.target as HTMLInputElement).checked ? [...features, f.id] : features.filter((x) => x !== f.id)) as Json[]))} />
              {f.title}
            </label>
          ))}
        </div>
      )}
      {(cap?.values ?? []).map((v) => {
        const read = obj(values[v.id]);
        const on = v.id in values;
        const b = obj(read[protocol]);
        return (
          <div class={on ? 'desc-binding is-on' : 'desc-binding'} key={`v-${v.id}`}>
            <label class="desc-flag">
              <Switch checked={on} size="sm" onChange={(x) => edit(path, (o) => (x ? (walk(o, ['values'])[v.id] = { [protocol]: first(protocol, true) }) : delete walk(o, ['values'])[v.id]))} />
              <span>{t('describe.form.read', { name: valueName(id, v.id) })}</span>
            </label>
            {on && <ReadBinding protocol={protocol} b={b} polls={polls} kind={v.type} at={[...path, 'values', v.id, protocol].join('/')} set={(k, x) => edit([...path, 'values', v.id, protocol], (o) => put(o, k, x))} />}
            {on && (v.type === 'number' || v.type === 'integer') && (
              <div class="desc-grid">
                <Num label={t('describe.form.min')} value={obj(obj(use.limits)[v.id]).min} onChange={(x) => edit([...path, 'limits', v.id], (o) => put(o, 'min', x))} at={[...path, 'limits', v.id, 'min'].join('/')} />
                <Num label={t('describe.form.max')} value={obj(obj(use.limits)[v.id]).max} onChange={(x) => edit([...path, 'limits', v.id], (o) => put(o, 'max', x))} at={[...path, 'limits', v.id, 'max'].join('/')} />
              </div>
            )}
          </div>
        );
      })}
      {(cap?.commands ?? []).map((c) => {
        const on = c.id in commands;
        const b = obj(obj(commands[c.id])[protocol]);
        const args = (c.args ?? []).map((a) => a.id);
        return (
          <div class={on ? 'desc-binding is-on' : 'desc-binding'} key={`c-${c.id}`}>
            <label class="desc-flag">
              <Switch checked={on} size="sm" onChange={(x) => edit(path, (o) => (x ? (walk(o, ['commands'])[c.id] = { [protocol]: first(protocol, false) }) : delete walk(o, ['commands'])[c.id]))} />
              <span>{t('describe.form.send', { name: commandName(id, c.id) })}</span>
            </label>
            {on && args.length > 0 && <p class="muted small">{t('describe.form.args', { names: args.join(', ') })}</p>}
            {on && <WriteBinding protocol={protocol} b={b} at={[...path, 'commands', c.id, protocol].join('/')} set={(k, x) => edit([...path, 'commands', c.id, protocol], (o) => put(o, k, x))} />}
          </div>
        );
      })}
      {protocol === 'mqtt' &&
        (cap?.events ?? []).map((e) => {
          const on = e.id in events;
          const b = obj(obj(events[e.id]).mqtt);
          const set = (k: string, x: Json | undefined) => edit([...path, 'events', e.id, 'mqtt'], (o) => put(o, k, x));
          return (
            <div class={on ? 'desc-binding is-on' : 'desc-binding'} key={`e-${e.id}`}>
              <label class="desc-flag">
                <Switch checked={on} size="sm" onChange={(x) => edit(path, (o) => (x ? (walk(o, ['events'])[e.id] = { mqtt: { topic: '' } }) : delete walk(o, ['events'])[e.id]))} />
                <span>{t('describe.form.hear', { name: eventName(id, e.id) })}</span>
              </label>
              {on && (
                <div class="desc-grid">
                  <Str label={t('describe.form.topic')} value={b.topic} onChange={(v) => set('topic', v)} mono />
                  <Str label={t('describe.form.pointer')} value={b.pointer} onChange={(v) => set('pointer', v)} mono />
                  <Template label={t('describe.form.equals')} value={b.equals} onChange={(v) => set('equals', v)} />
                </div>
              )}
            </div>
          );
        })}
    </div>
  );
}

function Parts({ doc, edit }: { doc: JsonObject; edit: Edit }) {
  const protocol = String(doc.protocol ?? '');
  const polls = arr(doc.polls).map((p) => str(obj(p).id));
  const parts = arr(doc.parts);
  const kindOptions = [...kinds.value.keys()].map((k) => ({ value: k, label: kindName(k) })).sort((a, b) => compare(a.label, b.label));
  return (
    <Card
      title={t('describe.form.parts')}
      actions={
        <Button size="sm" icon="plus" onClick={() => edit([], (d) => (d.parts = [...arr(d.parts), { id: arr(d.parts).length ? `part_${arr(d.parts).length + 1}` : 'main', capabilities: [] }]))}>
          {t('describe.form.add_part')}
        </Button>
      }
    >
      {parts.map((raw, i) => {
        const p = obj(raw);
        const uses = arr(p.capabilities);
        return (
          <div class="desc-part" key={i}>
            <Group title={<code>{str(p.id)}</code>} actions={<Remove onClick={() => edit([], (d) => (d.parts = arr(d.parts).filter((_, k) => k !== i)))} />}>
              <Str label={t('describe.form.name')} value={p.id} onChange={(v) => edit(['parts', i], (o) => put(o, 'id', v))} mono />
              <Str label={t('describe.form.label')} value={p.title} onChange={(v) => edit(['parts', i], (o) => put(o, 'title', v))} />
              <Pick label={t('describe.form.kind')} value={p.kind} none={t('describe.form.same_kind')} options={kindOptions} onChange={(v) => edit(['parts', i], (o) => put(o, 'kind', v))} />
            </Group>
            {uses.map((u, j) => {
              const use = obj(u);
              return <CapabilityUse key={j} protocol={protocol} use={use} cap={capabilities.value.get(String(use.capability ?? ''))} polls={polls} path={['parts', i, 'capabilities', j]} edit={edit} onRemove={() => edit(['parts', i], (o) => (o.capabilities = arr(o.capabilities).filter((_, k) => k !== j)))} />;
            })}
            <div>
              <Button size="sm" variant="quiet" icon="plus" onClick={() => edit(['parts', i], (o) => (o.capabilities = [...arr(o.capabilities), { capability: 'onoff' }]))}>
                {t('describe.form.add_capability')}
              </Button>
            </div>
          </div>
        );
      })}
    </Card>
  );
}

/**
 * The whole form. `edit` changes the document at a path. `written`: where the author wrote a whole number in
 * hex, shown so, and what is typed in hex.
 */
export function DescriptionForm({ doc, edit, written }: { doc: JsonObject; edit: Edit; written?: HexWritten }) {
  return (
    <HexContext.Provider value={written ?? { hex: new Map(), typed: () => {} }}>
      <div class="stack">
        <Identity doc={doc} edit={edit} />
        <Settings doc={doc} edit={edit} />
        <Connection doc={doc} edit={edit} />
        <Polls doc={doc} edit={edit} />
        <Parts doc={doc} edit={edit} />
      </div>
    </HexContext.Provider>
  );
}
