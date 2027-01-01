// "Replace this device…": a broken device's place taken by a new one. The
// person picks the other device (the newest first, or the broken ones
// first), sees every use of the old one and whether the new one covers it,
// changes which new part takes which old part's place, and confirms. The
// toast afterwards says what keeps working, with "Undo".
import { useEffect, useMemo, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, Part, ReplaceCheck, ReplaceUse, Replaced } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { Button, Pill, Row, SelectField, Spinner, TextField } from '../kit/kit';
import { offlineText, valueDef } from '../controls/values';
import { kindIcon } from '../home/model';
import { errorText } from '../state/errors';
import { devices } from '../state/live';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { compare, list, relative } from '../text/format';
import { capName, commandName, eventName, kindName, partName, valueName } from '../text/names';
import { t } from '../text/t';

/** The core's own devices have no hardware to replace or to replace with. */
const OWN = new Set(['helpers', 'lists', 'machine', 'energy']);
/** Devices offered to pick from at most; a search finds the rest. */
const PICK = 40;
const ORDER = ['rule', 'routine', 'scene', 'screen', 'helper', 'right', 'channel', 'token', 'connection'];
const ICON: Record<string, IconName> = {
  rule: 'bolt',
  routine: 'list',
  scene: 'palette',
  screen: 'grid',
  helper: 'wand',
  right: 'key',
  channel: 'bell',
  token: 'key',
  connection: 'sparkles',
};

const product = (d: Device) => d.model || d.maker || kindName(d.kind);
const broken = (d: Device) => d.availability !== 'online' || !!d.left_at;

/** Devices that may take part in a replacement with `other`, in the order they are offered. */
function candidates(other: Device, wantOld: boolean): Device[] {
  const all = (devices.value ?? []).filter((d) => d.id !== other.id && !OWN.has(d.module) && may('configure', { device: d.id, place: d.place }));
  if (!wantOld) return all.sort((a, b) => (b.added ?? '').localeCompare(a.added ?? ''));
  // The old one: the broken ones first, then those of the same kind.
  const rank = (d: Device) => (broken(d) ? 0 : 2) + (d.kind === other.kind ? 0 : 1);
  return all.sort((a, b) => rank(a) - rank(b) || compare(a.name, b.name));
}

function Pick({ other, wantOld, onPick }: { other: Device; wantOld: boolean; onPick: (d: Device) => void }) {
  const [find, setFind] = useState('');
  const all = candidates(other, wantOld);
  const f = find.trim().toLocaleLowerCase();
  const shown = (f ? all.filter((d) => `${d.name} ${product(d)}`.toLocaleLowerCase().includes(f)) : all).slice(0, PICK);
  return (
    <div class="stack-sm">
      <p class="muted">{wantOld ? t('replace.pick_old_text', { name: other.name }) : t('replace.pick_new_text')}</p>
      {all.length > 8 && <TextField label={t('replace.find')} value={find} onValue={setFind} />}
      {shown.length ? (
        <div class="list replace-pick">
          {shown.map((d) => (
            <Row
              key={d.id}
              icon={kindIcon(d.kind, d.parts[0])}
              title={d.name}
              sub={[product(d), d.added && !wantOld ? t('replace.added', { when: relative(d.added) }) : ''].filter(Boolean).join(' · ')}
              end={
                <span class="cluster">
                  {broken(d) && <Pill tone="warn">{offlineText(d)}</Pill>}
                  {d.kind === other.kind && <Pill tone="neutral">{t('replace.same_kind')}</Pill>}
                </span>
              }
              onClick={() => onPick(d)}
            />
          ))}
        </div>
      ) : (
        <p class="muted">{wantOld ? t('replace.no_old') : t('replace.no_new')}</p>
      )}
    </div>
  );
}

const partOf = (d: Device, id: string | undefined) => (id ? d.parts.find((p) => p.id === id) : undefined);
const partLabel = (d: Device, p: Part) => `${partName(d, p)} (${p.capabilities.map((c) => capName(c.capability)).join(', ')})`;

/** Where in its document a use is: "when", "then", "a card". */
function whereText(u: ReplaceUse): string {
  const top = u.at.split('/')[1] ?? '';
  switch (u.in.kind) {
    case 'rule':
    case 'routine':
    case 'scene':
      if (top === 'when') return t('replace.at_when');
      if (top === 'if') return t('replace.at_if');
      if (top === 'then' || top === 'steps') return t('replace.at_then');
      if (top === 'settings') return t('replace.at_setting');
      return '';
    case 'screen':
      if (u.at.includes('/cards/')) return t('replace.at_card');
      if (top === 'favourites') return t('replace.at_favourite');
      return t('replace.at_tile');
    case 'helper':
      return top === 'members' ? t('replace.at_member') : t('replace.at_input');
    default:
      return '';
  }
}

/** What a use needs, in words: a value, a command, an event, a part, the device. */
function needText(u: ReplaceUse, old: Device): string {
  const cap = u.capability ?? '';
  if (u.command) return commandName(cap, u.command);
  if (u.event) return eventName(cap, u.event);
  if (u.value) return valueName(cap, u.value);
  if (cap) return capName(cap);
  const p = partOf(old, u.part);
  if (p && old.parts.length > 1) return partName(old, p);
  return u.group ? t('replace.as_kind', { kind: kindName(old.kind) }) : t('replace.whole_device');
}

const measures = (u: ReplaceUse) => !!u.value && valueDef(u.capability ?? '', u.value)?.statistics === 'measurement';

/** Why the new device does not cover a use. */
function lacksText(u: ReplaceUse, old: Device): string {
  if (u.lacks === 'part') {
    const p = partOf(old, u.part);
    return t('replace.lacks_part', { part: p ? partName(old, p) : (u.part ?? '') });
  }
  if (u.lacks === 'value') return t('replace.lacks_value');
  if (u.lacks === 'event' || (u.event && u.lacks === 'capability')) return t('replace.lacks_event');
  if (measures(u)) return t('replace.lacks_measure');
  return t('replace.lacks_capability');
}

function ownerTitle(u: ReplaceUse): string {
  const name = u.in.name ?? u.in.id;
  switch (u.in.kind) {
    case 'screen':
      return u.in.id === 'home' ? t('replace.in_home_screen') : u.in.name ? t('replace.in_person_screen', { name }) : t('replace.in_a_screen');
    case 'rule':
      return t('replace.in_rule', { name });
    case 'routine':
      return t('replace.in_routine', { name });
    case 'scene':
      return t('replace.in_scene', { name });
    case 'helper':
      return t('replace.in_helper', { name });
    case 'right':
      return t('replace.in_right', { name });
    case 'channel':
      return t('replace.in_channel', { name });
    case 'connection':
      return t('replace.in_connection', { name });
    default:
      return t('replace.in_token', { name });
  }
}

interface Group {
  key: string;
  kind: string;
  uses: ReplaceUse[];
}

function groups(uses: ReplaceUse[]): Group[] {
  const out = new Map<string, Group>();
  for (const u of uses) {
    const key = `${u.in.kind}/${u.in.id}`;
    const g = out.get(key) ?? { key, kind: u.in.kind, uses: [] };
    g.uses.push(u);
    out.set(key, g);
  }
  return [...out.values()].sort((a, b) => ORDER.indexOf(a.kind) - ORDER.indexOf(b.kind));
}

function Uses({ check, old }: { check: ReplaceCheck; old: Device }) {
  const gs = useMemo(() => groups(check.uses), [check]);
  if (!gs.length) return null;
  return (
    <ul class="replace-uses">
      {gs.map((g) => (
        <li key={g.key}>
          <span class="replace-owner">
            <Icon name={ICON[g.kind] ?? 'link'} size={16} />
            {ownerTitle(g.uses[0]!)}
          </span>
          <ul>
            {g.uses.map((u, i) => {
              const where = whereText(u);
              return (
                <li key={i} class={u.covered ? 'is-covered' : 'is-lacking'}>
                  <Icon name={u.covered ? 'check' : 'x'} size={14} class={u.covered ? 'tone-ok' : 'tone-danger'} />
                  <span>
                    {where ? `${where}: ` : ''}
                    {needText(u, old)}
                    {!u.covered && <span class="replace-why"> — {lacksText(u, old)}</span>}
                  </span>
                </li>
              );
            })}
          </ul>
        </li>
      ))}
    </ul>
  );
}

/** The kinds of use the toast counts, in its order. */
const COUNTED = ['rule', 'routine', 'scene', 'card', 'helper'];

/** The kind of use the toast counts it as: a card for anything on a home screen. */
function counted(u: ReplaceUse): string | undefined {
  if (u.in.kind === 'screen') return 'card';
  return COUNTED.includes(u.in.kind) ? u.in.kind : undefined;
}

function things(cat: string, count: number): string {
  switch (cat) {
    case 'rule':
      return t('replace.n_rules', { count });
    case 'routine':
      return t('replace.n_routines', { count });
    case 'scene':
      return t('replace.n_scenes', { count });
    case 'helper':
      return t('replace.n_helpers', { count });
    default:
      return t('replace.n_cards', { count });
  }
}

/** "5 rules, 2 scenes and 3 cards keep working. 1 rule uses power, which the new device does not measure." */
function afterwards(c: ReplaceCheck, old: Device, r: Replaced): string {
  const keep = new Map<string, number>();
  const lack = new Map<string, number>();
  const add = (m: Map<string, number>, cat: string) => m.set(cat, (m.get(cat) ?? 0) + 1);
  // Each rule, scene … once, by whether all its uses are covered; each card once.
  for (const g of groups(c.uses)) {
    const cat = counted(g.uses[0]!);
    if (!cat) continue;
    if (cat === 'card') for (const u of g.uses) add(u.covered ? keep : lack, cat);
    else add(g.uses.every((u) => u.covered) ? keep : lack, cat);
  }
  const out: string[] = [];
  const kept = [...keep.entries()].sort((a, b) => COUNTED.indexOf(a[0]) - COUNTED.indexOf(b[0]));
  const keptCount = kept.reduce((n, [, x]) => n + x, 0);
  if (kept.length) out.push(t('replace.keep', { count: keptCount, things: list(kept.map(([k, n]) => things(k, n))) }));
  const first = c.uses.find((u) => !u.covered && counted(u));
  if (first) {
    const cat = counted(first)!;
    const n = lack.get(cat) ?? 1;
    const what = needText(first, old);
    const key = first.lacks === 'part' ? 'replace.lack_part' : measures(first) ? 'replace.lack_measure' : 'replace.lack_have';
    out.push(t(key as 'replace.lack_have', { count: n, things: things(cat, n), what }));
  }
  if (r.carried_over.state === 'failed') out.push(t('replace.carry_failed'));
  if (r.removal.state === 'failed') out.push(t('replace.removal_failed'));
  if (r.removal.state === 'not_running') out.push(t('replace.removal_off'));
  return out.join(' ');
}

const encode = (old: Device, map: Record<string, string>) => old.parts.map((p) => `${p.id}:${map[p.id] ?? ''}`).join(',');

/** The check of a pair of devices, asked again whenever the mapping changes; the proposal first. */
function useCheck(old: Device | null, fresh: Device | null) {
  const pair = old && fresh && old.id !== fresh.id ? `${old.id}>${fresh.id}` : '';
  const [mapped, setMapped] = useState<{ pair: string; map: Record<string, string> } | null>(null);
  const [check, setCheck] = useState<{ pair: string; check: ReplaceCheck } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const map = mapped?.pair === pair ? mapped.map : null;
  const asked = old && map ? encode(old, map) : '';
  useEffect(() => {
    if (!old || !fresh || !pair) return;
    let gone = false;
    setError(null);
    api.replaceCheck(old.id, fresh.id, map ? asked : undefined).then(
      (c) => {
        if (gone) return;
        setCheck({ pair, check: c });
        if (!map) setMapped({ pair, map: { ...c.parts } });
      },
      (e) => !gone && setError(errorText(e)),
    );
    return () => {
      gone = true;
    };
  }, [pair, asked]);
  return {
    map,
    setMap: (m: Record<string, string>) => setMapped({ pair, map: m }),
    check: check?.pair === pair ? check.check : null,
    error,
    setError,
  };
}

function CheckBody({ old, fresh, c, onChange }: { old: Device; fresh: Device; c: ReturnType<typeof useCheck>; onChange: () => void }) {
  const { map, check, error } = c;
  const showMap = old.parts.length > 1 || fresh.parts.length > 1 || (check && !Object.keys(check.parts).length);
  const used = new Set(Object.values(map ?? {}).filter(Boolean));
  const warnings = (check?.warnings ?? []).filter((w) => w.code !== 'no_successor');
  return (
    <div class="stack">
      <Row
        icon={kindIcon(fresh.kind, fresh.parts[0])}
        title={t('replace.with', { name: fresh.name })}
        sub={[product(fresh), fresh.added ? t('replace.added', { when: relative(fresh.added) }) : ''].filter(Boolean).join(' · ')}
        end={
          <Button size="sm" variant="quiet" onClick={onChange}>
            {t('replace.change')}
          </Button>
        }
      />
      {warnings.map((w) => (
        <div class="notice tone-warn" role="status" key={w.code}>
          <Icon name="warn" />
          <div class="notice-body">
            <span>
              {w.code === 'kind'
                ? t('replace.warn_kind', { name: old.name, old: kindName(w.old), new: kindName(w.new) })
                : w.code === 'module'
                  ? t('replace.warn_module')
                  : t('replace.warn_not_new', { when: relative(w.added ?? fresh.added ?? '') })}
            </span>
          </div>
        </div>
      ))}
      {showMap && map && (
        <fieldset class="stack-sm replace-map">
          <legend class="control-title">{t('replace.parts')}</legend>
          {old.parts.map((p) => (
            <SelectField
              key={p.id}
              label={t('replace.part_by', { part: partLabel(old, p) })}
              value={map[p.id] ?? ''}
              onValue={(v) => c.setMap({ ...map, [p.id]: v })}
              options={[
                ...fresh.parts.filter((np) => np.id === map[p.id] || !used.has(np.id)).map((np) => ({ value: np.id, label: partLabel(fresh, np) })),
                { value: '', label: t('replace.no_part') },
              ]}
            />
          ))}
        </fieldset>
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
      {!check ? (
        !error && <Spinner label={t('replace.checking')} />
      ) : (
        <>
          {check.in_use.length > 0 && (
            <div class="notice tone-danger" role="alert">
              <Icon name="warn" />
              <div class="notice-body">
                <strong>{t('replace.in_use', { name: fresh.name })}</strong>
                <span>{list([...new Set(check.in_use.map(ownerTitle))])}</span>
              </div>
            </div>
          )}
          <p class={check.missing ? 'replace-sum tone-warn' : 'replace-sum tone-ok'}>
            <Icon name={check.missing ? 'warn' : 'check'} size={16} />
            {check.uses.length === 0
              ? t('replace.no_uses')
              : check.missing
                ? t('replace.some_missing', { count: check.missing, total: check.uses.length })
                : t('replace.all_covered', { count: check.uses.length })}
          </p>
          <Uses check={check} old={old} />
          {check.more && <p class="muted small">{t('replace.more', { count: check.more })}</p>}
        </>
      )}
    </div>
  );
}

/**
 * Replacing `old` with a device to pick, or finding the device that `with`
 * replaces: the same dialog either way, from a device's page or from a new
 * device's arrival card.
 */
export function ReplaceDialog({ old, with: fresh, onClose, onDone }: { old?: Device; with?: Device; onClose: () => void; onDone?: (d: Device) => void }) {
  const [picked, setPicked] = useState<Device | null>(null);
  const [busy, setBusy] = useState(false);
  const o = old ?? picked;
  const n = fresh ?? picked;
  const c = useCheck(o, n);
  const other = old ?? fresh;
  if (!other) return null;
  const ready = o && n && o.id !== n.id ? ([o, n] as const) : null;
  const replace = async () => {
    if (!ready || !c.check) return;
    const [od, nd] = ready;
    setBusy(true);
    c.setError(null);
    try {
      const r = await api.replaceDevice(od.id, { with: nd.id, parts: Object.fromEntries(od.parts.map((p) => [p.id, c.map?.[p.id] ?? ''])) });
      devices.value = (devices.peek() ?? []).filter((d) => d.id !== nd.id).map((d) => (d.id === r.device.id ? r.device : d));
      toast({ tone: 'ok', text: t('replace.done', { name: od.name }), detail: afterwards(r.check, od, r) || undefined });
      onDone?.(r.device);
      onClose();
    } catch (e) {
      c.setError(errorText(e));
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      size="md"
      onClose={onClose}
      title={o ? t('replace.title', { name: o.name }) : t('replace.title_which')}
      description={ready ? undefined : t('replace.text')}
      footer={
        ready ? (
          <>
            <Button onClick={() => setPicked(null)}>{t('common.back')}</Button>
            <Button variant="primary" icon="refresh" busy={busy} disabled={!c.check || c.check.in_use.length > 0} onClick={() => void replace()}>
              {t('replace.confirm')}
            </Button>
          </>
        ) : (
          <Button onClick={onClose}>{t('common.cancel')}</Button>
        )
      }
    >
      {ready ? <CheckBody old={ready[0]} fresh={ready[1]} c={c} onChange={() => setPicked(null)} /> : <Pick other={other} wantOld={!old} onPick={setPicked} />}
    </Dialog>
  );
}
