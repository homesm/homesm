// Adding a person, with a sign-in or without, in a group or not; making a
// group; changing a name and colour; giving a person without a sign-in one;
// a new password. For the People page and a person's page.
import { useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Colour, Group, Person, PresenceRole, Rights } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Dialog } from '../kit/dialog';
import { Button, PasswordField, Segmented, SelectField, SwitchRow, TextField } from '../kit/kit';
import { RightsEditor } from '../pages/settings/Rights';
import { userFromName } from './user-name';
import { errorText } from '../state/errors';
import { COLOURS, colourOf } from '../state/presence';
import { loadPeople } from '../state/system';
import { t } from '../text/t';
import { chainOf, groupName, groups, roleOfGroups } from './groups';

const USER = /^[a-z0-9._-]{2,32}$/;

/** Whether hours, when asked for, say something and run forwards. */
export function hoursOk(r: Rights): boolean {
  const v = r.valid;
  if (!v) return true;
  if (!v.from && !v.until && !(v.weekly ?? []).length) return false;
  return !(v.from && v.until && v.until < v.from);
}

/** The twelve colours of avatars, with the person's initials in each. */
export function ColourPick({ name, value, onValue }: { name: string; value: Colour; onValue: (c: Colour) => void }) {
  return (
    <fieldset class="stack-sm">
      <legend>{t('people.colour')}</legend>
      <div class="colours" role="radiogroup" aria-label={t('people.colour')}>
        {COLOURS.map((c) => (
          <button type="button" key={c} class="colour-pick" role="radio" aria-checked={c === value} aria-label={t(`colour.${c}`)} title={t(`colour.${c}`)} onClick={() => onValue(c)}>
            <Avatar id="" name={name || '?'} colour={c} />
          </button>
        ))}
      </div>
    </fieldset>
  );
}

function SignInFields({ name, user, setUser, password, setPassword }: { name: string; user: string | null; setUser: (u: string) => void; password: string; setPassword: (p: string) => void }) {
  const shown = user ?? userFromName(name);
  return (
    <>
      <TextField label={t('people.user')} hint={t('people.user_hint')} value={shown} onValue={(v) => setUser(v.toLowerCase())} autoCapitalize="none" spellcheck={false} maxLength={32} error={shown && !USER.test(shown) ? t('people.user_invalid') : null} />
      <PasswordField
        label={t('people.password')}
        hint={t('people.password_hint')}
        value={password}
        onValue={setPassword}
        autoComplete="new-password"
        error={password && password.length < 10 ? t('people.password_short', { count: 10 - password.length }) : null}
      />
    </>
  );
}

/** Adds a person: a name and a colour, and a sign-in with rights or none (a child, a grandparent). */
export function AddPersonDialog({ onClose, onAdded }: { onClose: () => void; onAdded?: (p: Person) => void }) {
  const [name, setName] = useState('');
  const [colour, setColour] = useState<Colour | null>(null);
  const [signs, setSigns] = useState(true);
  const [user, setUser] = useState<string | null>(null);
  const [password, setPassword] = useState('');
  const [rights, setRights] = useState<Rights>({ home: 'control', protected_kinds: false });
  const [group, setGroup] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const shownUser = user ?? userFromName(name);
  const shownColour = colour ?? colourOf({ id: `u_${name}` });
  const valid = !!name.trim() && (!signs || (USER.test(shownUser) && password.length >= 10 && hoursOk(rights)));
  // In a group they may do what it may: nothing more unless given.
  const pick = (g: string) => {
    setGroup(g);
    setRights(g ? { home: 'none', protected_kinds: false } : { home: 'control', protected_kinds: false });
  };
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const into = group ? { groups: [group] } : {};
      const p = await api.addPerson(signs ? { name: name.trim(), user: shownUser, password, rights, colour: shownColour, ...into } : { name: name.trim(), colour: shownColour, ...into });
      await loadPeople(true);
      onAdded?.(p);
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('people.add')}
      onSubmit={() => valid && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!valid}>
            {t('people.add')}
          </Button>
        </>
      }
    >
      <TextField label={t('people.name')} value={name} onValue={setName} maxLength={60} required autoFocus />
      <ColourPick name={name} value={shownColour} onValue={setColour} />
      <SwitchRow label={t('people.signs_in')} hint={signs ? t('people.signs_in_hint') : t('people.no_sign_in_hint')} checked={signs} onChange={setSigns} />
      {(groups.value ?? []).length > 0 && (
        <SelectField
          label={t('groups.start_in')}
          hint={group ? t('groups.start_in_hint') : undefined}
          value={group}
          onValue={pick}
          options={[{ value: '', label: t('groups.none') }, ...(groups.value ?? []).map((g) => ({ value: g.id, label: groupName(g) }))]}
        />
      )}
      {signs && (
        <>
          <SignInFields name={name} user={user} setUser={setUser} password={password} setPassword={setPassword} />
          <RightsEditor rights={rights} onChange={setRights} />
          {rights.valid && !group && <p class="small muted">{t('people.visitor_by_hours')}</p>}
        </>
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** Makes a group: its name and whether its people live here; what it may do is set on its page next. */
/** A new group: at the top, or inside `parent`, where it starts with the hours and the home network only that hold there, and counting its people as they count there. */
export function NewGroupDialog({ onClose, onMade, parent }: { onClose: () => void; onMade: (g: Group) => void; parent?: Group }) {
  const [name, setName] = useState('');
  const [role, setRole] = useState<PresenceRole>(() => (parent ? (roleOfGroups(chainOf(parent.id)) ?? 'visitor') : 'visitor'));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      onMade(await api.addGroup(parent ? { name: name.trim(), role, parent: parent.id } : { name: name.trim(), role, rights: { home: 'none', protected_kinds: false } }));
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={parent ? t('groups.add_inside_title', { group: groupName(parent) }) : t('groups.add')}
      description={parent ? t('groups.new_inside_hint', { group: groupName(parent) }) : t('groups.new_hint')}
      onSubmit={() => name.trim() && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('groups.add')}
          </Button>
        </>
      }
    >
      <TextField label={t('people.name')} value={name} onValue={setName} maxLength={40} required autoFocus />
      <Segmented
        label={t('presence.counts_as')}
        value={role}
        onChange={setRole}
        options={[
          { value: 'resident', label: t('presence.lives_here') },
          { value: 'visitor', label: t('presence.visits') },
        ]}
      />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** A person's name and colour, by themselves or an administrator. */
export function NameDialog({ person, onClose }: { person: Person; onClose: () => void }) {
  const [name, setName] = useState(person.name);
  const [colour, setColour] = useState<Colour>(colourOf(person));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.patchPerson(person.id, { name: name.trim(), colour });
      await loadPeople(true);
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={t('people.name_and_colour')}
      onSubmit={() => name.trim() && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField label={t('people.name')} value={name} onValue={setName} maxLength={60} required autoFocus />
      <ColourPick name={name} value={colour} onValue={setColour} />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** Gives a person without a sign-in a user name and a password, by an administrator. */
export function GiveSignInDialog({ person, onClose }: { person: Person; onClose: () => void }) {
  const [user, setUser] = useState<string | null>(null);
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const shownUser = user ?? userFromName(person.name);
  const valid = USER.test(shownUser) && password.length >= 10;
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.patchPerson(person.id, { user: shownUser, password });
      await loadPeople(true);
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={t('people.give_sign_in', { name: person.name })}
      description={t('people.give_sign_in_text')}
      onSubmit={() => valid && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!valid}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <SignInFields name={person.name} user={user} setUser={setUser} password={password} setPassword={setPassword} />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** A new password: one's own with the current one, or someone's by an administrator. */
export function PasswordDialog({ person, own, onClose }: { person: Person; own: boolean; onClose: () => void }) {
  const [current, setCurrent] = useState('');
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const valid = password.length >= 10 && (!own || current.length > 0);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.patchPerson(person.id, { password, ...(own ? { current_password: current } : {}) });
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={t('people.change_password')}
      onSubmit={() => valid && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!valid}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <p class="small muted">{own ? t('people.password_ends_own') : t('people.password_ends', { name: person.name })}</p>
      {own && <PasswordField label={t('people.current_password')} value={current} onValue={setCurrent} autoComplete="current-password" />}
      <PasswordField
        label={t('people.new_password')}
        hint={t('people.password_hint')}
        value={password}
        onValue={setPassword}
        autoComplete="new-password"
        error={password && password.length < 10 ? t('people.password_short', { count: 10 - password.length }) : null}
      />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}
