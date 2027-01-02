// Settings › Energy's meters and roles (docs/contracts/api.md, "Roles and
// the device tree"): every part that counts something, by its role, with
// where the role came from; for each a role from those that fit it only,
// what it is counted inside (a part of the same role, or for a charger a
// consumer part too: a cycle the core refuses is said at the field),
// whether it counts the other way, and leaving it out; a part counted by a
// net register is labelled so, a meter's phases are named under it with no
// role of their own, and a meter replaced says so. An energy-from-power
// helper and the part it counts are one meter: listed once, by the helper,
// and set on the part. The parts found and not used, each with "Use as …"
// and "Leave it out", and those left out apart; replacing a meter; and whether several grid
// parts count their phases apart.
import { useState } from 'preact/hooks';
import type { PartRef } from '../../../api/types';
import { deviceById } from '../../../home/model';
import { Icon } from '../../../kit/icons';
import { Button, Card, Pill, Row, SelectField, SwitchRow } from '../../../kit/kit';
import { errorText } from '../../../state/errors';
import { toast } from '../../../state/toasts';
import { date, list } from '../../../text/format';
import { partOwnName } from '../../../text/names';
import { t } from '../../../text/t';
import { energySetup, refusal, setPartEnergy, type EnergyRole, type EnergyRoles, type PartEnergy, type RolePart } from './api';
import { ROLES, refName, roleName, same } from './names';

/** A part as a choice's value. */
const refKey = (p: PartRef) => JSON.stringify([p.device, p.part]);
const refOf = (v: string): PartRef => {
  const [device, part] = JSON.parse(v) as [string, string];
  return { device, part };
};
/** A part counted by its role: one with a role, not left out, not waiting for its question, not a meter's phase. */
const counted = (p: RolePart) => !!p.role && !p.excluded && p.source !== 'asked' && p.source !== 'phase';
/** Whether `x` may be above a part of role `r`: the same role, or for a charger a consumer too. */
const mayHold = (x: RolePart, r: EnergyRole) => counted(x) && (x.role === r || (r === 'charger' && x.role === 'consumer'));
/** Where a part's settings are set: a helper's on the part it counts (the same meter), any other part's on itself. */
const settingsOf = (p: RolePart): PartRef => p.counts ?? p;
/** The parts listed as rows: a part a helper counts is the helper's row, and a meter's phase is named under its meter. */
const listed = (r: EnergyRoles) => r.parts.filter((p) => p.source !== 'phase' && !r.parts.some((x) => x.counts && same(x.counts, p)));

/** Where a part's role came from: chosen (or a yes), by its kind, answered ("Not this one" leaves it a consumer), or waiting for its question. */
function sourceText(p: RolePart): string {
  if (p.source === 'asked') return t('esetup.source_asked');
  if (p.declined?.length && p.role === 'consumer') return t('esetup.source_answered');
  return t(p.source === 'set' ? 'esetup.source_set' : 'esetup.source_default');
}

type Field = 'role' | 'parent' | 'invert' | 'excluded';

/** Changing a part's energy settings, one at a time; what the core refuses is said at the field changed. */
function useChange(onRoles: (r: EnergyRoles) => void) {
  const [busy, setBusy] = useState<string | null>(null);
  const [fault, setFault] = useState<{ part: string; field: Field; text: string } | null>(null);
  const change = async (p: PartRef, field: Field, energy: PartEnergy) => {
    const d = deviceById.value.get(p.device);
    // Its device not read yet (the devices list still coming): said at the field, nothing sent.
    if (!d) return setFault({ part: refKey(p), field, text: t('esetup.device_not_loaded') });
    setBusy(`${refKey(p)}${field}`);
    setFault(null);
    try {
      await setPartEnergy(d, p.part, energy);
    } catch (e) {
      setFault({ part: refKey(p), field, text: refusal(e) });
      return;
    } finally {
      setBusy(null);
    }
    energySetup.roles().then(onRoles, (e) => toast({ tone: 'warn', text: errorText(e) }));
  };
  const faultAt = (p: PartRef, field: Field) => (fault && fault.part === refKey(p) && fault.field === field ? fault.text : null);
  return { busy, change, faultAt };
}
type Change = ReturnType<typeof useChange>;

function PartRow({ p, roles, ch }: { p: RolePart; roles: EnergyRoles; ch: Change }) {
  const role = p.role!;
  const at = settingsOf(p);
  const parents = listed(roles)
    .filter((x) => !same(settingsOf(x), at) && mayHold(x, role))
    .map((x) => ({ ref: settingsOf(x), name: refName(x) }));
  // A parent the list would not offer now is still shown as it is.
  if (p.parent && !parents.some((x) => same(x.ref, p.parent!))) parents.push({ ref: p.parent, name: refName(p.parent) });
  const meter = deviceById.value.get(at.device);
  const phases = roles.parts
    .filter((x) => x.source === 'phase' && x.phase_of && (same(x.phase_of, at) || same(x.phase_of, p)))
    .map((x) => {
      const part = meter?.parts.find((y) => y.id === x.part);
      return (meter && part && x.device === meter.id && partOwnName(meter, part)) || refName(x);
    });
  const sub = [
    sourceText(p),
    p.parent ? t('esetup.inside', { name: refName(p.parent) }) : null,
    p.counts ? t('esetup.counts', { name: refName(p.counts) }) : null,
    p.replaces ? t('esetup.replaces', { name: refName(p.replaces), day: date(p.replaces.at) }) : null,
    p.until ? t('esetup.until', { day: date(p.until) }) : null,
  ]
    .filter(Boolean)
    .join(' · ');
  const off = !!ch.busy;
  const setRole = (r: EnergyRole) => {
    // A parent that cannot hold the part in its new role goes with the change.
    const keep = !p.parent || roles.parts.some((x) => same(settingsOf(x), p.parent!) && mayHold(x, r));
    void ch.change(at, 'role', keep ? { role: r } : { role: r, parent: null });
  };
  const faultLine = (f: Field) =>
    ch.faultAt(at, f) && (
      <p class="field-error" role="alert">
        {ch.faultAt(at, f)}
      </p>
    );
  return (
    <details class="energy-part">
      <summary class="row">
        <span class="row-text">
          <span class="row-title">{refName(p)}</span>
          <span class="row-sub">{sub}</span>
          {phases.length > 0 && <span class="row-sub">{t('esetup.phases', { names: list(phases) })}</span>}
        </span>
        <span class="row-end">
          {p.net && <Pill>{t('esetup.net')}</Pill>}
          {p.invert && <Pill>{t('esetup.inverted')}</Pill>}
          <Icon name="down" size={16} class="row-chevron" />
        </span>
      </summary>
      <div class="stack-sm energy-part-body">
        <SelectField label={t('esetup.role')} value={role} onValue={(r) => setRole(r as EnergyRole)} options={p.fits.map((r) => ({ value: r, label: roleName(r) }))} disabled={off || p.fits.length < 2} error={ch.faultAt(at, 'role')} />
        <SelectField
          label={t('esetup.parent')}
          hint={t('esetup.parent_hint')}
          value={p.parent ? refKey(p.parent) : ''}
          onValue={(v) => void ch.change(at, 'parent', { parent: v ? refOf(v) : null })}
          options={[{ value: '', label: t('esetup.parent_none') }, ...parents.map((x) => ({ value: refKey(x.ref), label: x.name }))]}
          disabled={off}
          error={ch.faultAt(at, 'parent')}
        />
        <SwitchRow label={t('esetup.invert')} hint={t('esetup.invert_hint')} checked={p.invert} disabled={off} onChange={(invert) => void ch.change(at, 'invert', { invert })} />
        {faultLine('invert')}
        <SwitchRow label={t('esetup.excluded')} hint={t('esetup.excluded_hint')} checked={p.excluded} disabled={off} onChange={(excluded) => void ch.change(at, 'excluded', { excluded })} />
        {faultLine('excluded')}
      </div>
    </details>
  );
}

/** Several grid parts: whether their phases are counted apart. */
function Phases({ roles, onRoles }: { roles: EnergyRoles; onRoles: (r: EnergyRoles) => void }) {
  const [busy, setBusy] = useState(false);
  const set = async (v: boolean) => {
    setBusy(true);
    try {
      onRoles(await energySetup.settings(v));
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return <SwitchRow label={t('esetup.phases_apart')} hint={t('esetup.phases_apart_hint')} checked={roles.settings.phases_apart} disabled={busy} onChange={(v) => void set(v)} />;
}

/** Every part counted, by its role. */
export function RolesCard({ roles, onRoles }: { roles: EnergyRoles; onRoles: (r: EnergyRoles) => void }) {
  const ch = useChange(onRoles);
  const groups = ROLES.map((r) => ({ r, parts: listed(roles).filter((p) => counted(p) && p.role === r) })).filter((g) => g.parts.length);
  return (
    <Card title={t('esetup.meters')}>
      <div class="stack">
        <p class="muted small">{t('esetup.meters_intro')}</p>
        {!groups.length && <p class="muted">{t('esetup.no_parts')}</p>}
        {groups.map((g) => (
          <section class="stack-sm" key={g.r} aria-labelledby={`esetup-role-${g.r}`}>
            <h3 class="control-title" id={`esetup-role-${g.r}`}>
              {t(`esetup.group_${g.r}`)}
            </h3>
            <div class="list">
              {g.parts.map((p) => (
                <PartRow key={refKey(p)} p={p} roles={roles} ch={ch} />
              ))}
            </div>
            {g.r === 'grid' && (g.parts.length > 1 || roles.settings.phases_apart) && <Phases roles={roles} onRoles={onRoles} />}
          </section>
        ))}
      </div>
    </Card>
  );
}

/** Why a part found waits: its question, or a second grid or home meter beside the home's own. */
const WAITS = { question: 'esetup.source_asked', second_grid: 'esetup.second_grid', second_home: 'esetup.second_home' } as const;

/** The parts found and not used: those waiting for their question or for a role (a second grid or home meter), each with "Use as …" the roles it fits, and those left out. */
export function FoundCard({ roles, onRoles }: { roles: EnergyRoles; onRoles: (r: EnergyRoles) => void }) {
  const ch = useChange(onRoles);
  const waiting = roles.unassigned.filter((u) => u.why !== 'excluded');
  const out = roles.unassigned.filter((u) => u.why === 'excluded');
  if (!waiting.length && !out.length) return null;
  /** The part listed, and where its settings are set. */
  const of = (u: PartRef) => {
    const p = roles.parts.find((x) => same(x, u));
    return { p, at: p ? settingsOf(p) : u };
  };
  return (
    <Card title={t('esetup.found')}>
      <div class="stack">
        {waiting.length > 0 && (
          <div class="stack-sm">
            <p class="muted small">{t('esetup.found_intro')}</p>
            <div class="list">
              {waiting.map((u) => {
                const { p, at } = of(u);
                return (
                  <div class="stack-sm" key={refKey(u)}>
                    <Row title={refName(u)} sub={t(WAITS[u.why as keyof typeof WAITS] ?? 'esetup.source_asked')} />
                    <div class="cluster">
                      {(p?.fits ?? []).map((r) => (
                        <Button size="sm" key={r} busy={ch.busy === `${refKey(at)}role`} disabled={!!ch.busy} onClick={() => void ch.change(at, 'role', { role: r })}>
                          {t('esetup.use_as', { role: roleName(r) })}
                        </Button>
                      ))}
                      {/* Counted nowhere by choice: a second grid meter's expected answer. */}
                      <Button size="sm" variant="quiet" busy={ch.busy === `${refKey(at)}excluded`} disabled={!!ch.busy} onClick={() => void ch.change(at, 'excluded', { excluded: true })}>
                        {t('esetup.excluded')}
                      </Button>
                    </div>
                    {(['role', 'excluded'] as const).map(
                      (f) =>
                        ch.faultAt(at, f) && (
                          <p class="field-error" role="alert" key={f}>
                            {ch.faultAt(at, f)}
                          </p>
                        ),
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        )}
        {out.length > 0 && (
          <div class="stack-sm">
            <h3 class="control-title">{t('esetup.left_out')}</h3>
            <div class="list">
              {out.map((u) => {
                const { at } = of(u);
                return (
                  <div key={refKey(u)}>
                    <Row
                      title={refName(u)}
                      end={
                        <Button size="sm" busy={ch.busy === `${refKey(at)}excluded`} disabled={!!ch.busy} onClick={() => void ch.change(at, 'excluded', { excluded: false })}>
                          {t('esetup.count_again')}
                        </Button>
                      }
                    />
                    {ch.faultAt(at, 'excluded') && (
                      <p class="field-error" role="alert">
                        {ch.faultAt(at, 'excluded')}
                      </p>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </div>
    </Card>
  );
}

/** Replacing a meter: the old part and the new one, what moves to the new one, and that the old one's history stays. */
export function ReplaceCard({ roles, onRoles }: { roles: EnergyRoles; onRoles: (r: EnergyRoles) => void }) {
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A meter replaced already counts no more hours: it is not offered again.
  const meters = listed(roles).filter((p) => counted(p) && !p.until);
  const old = meters.find((p) => refKey(p) === from);
  const candidates = old ? listed(roles).filter((p) => !same(settingsOf(p), settingsOf(old)) && p.fits.includes(old.role!)) : [];
  const next = candidates.find((p) => refKey(p) === to);
  if (!meters.length || listed(roles).length < 2) return null;
  const go = async () => {
    if (!old || !next) return;
    setBusy(true);
    setError(null);
    try {
      const a = settingsOf(old);
      const b = settingsOf(next);
      onRoles(await energySetup.replace({ device: a.device, part: a.part }, { device: b.device, part: b.part }));
      toast({ tone: 'ok', text: t('esetup.replaced', { old: refName(old), new: refName(next) }) });
      setFrom('');
      setTo('');
    } catch (e) {
      setError(refusal(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('esetup.replace')}>
      <div class="stack-sm">
        <p class="muted small">{t('esetup.replace_intro')}</p>
        <div class="form-row">
          <SelectField
            label={t('esetup.replace_old')}
            value={from}
            placeholder={t('esetup.choose')}
            onValue={(v) => (setFrom(v), setTo(''), setError(null))}
            options={meters.map((p) => ({ value: refKey(p), label: `${refName(p)} (${roleName(p.role!)})` }))}
          />
          <SelectField label={t('esetup.replace_new')} value={to} placeholder={t('esetup.choose')} disabled={!old} onValue={(v) => (setTo(v), setError(null))} options={candidates.map((p) => ({ value: refKey(p), label: refName(p) }))} />
        </div>
        {old && next && <p class="small">{t('esetup.replace_moves', { old: refName(old), new: refName(next), role: roleName(old.role!) })}</p>}
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
        <div class="form-actions">
          <Button variant="primary" busy={busy} disabled={!old || !next} onClick={() => void go()}>
            {t('esetup.replace_do')}
          </Button>
        </div>
      </div>
    </Card>
  );
}
