// People and groups as faces to choose, for a new conversation (New.tsx) and
// for adding members (Who.tsx): a part of its own that both load.
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { t } from '../text/t';
import type { Contact } from './api';
import { groupName } from './names';
import './faces.css';

/** A person's or group's name; a ready-made group that nobody renamed (its name null) by its preset, in the reader's language. */
export const contactName = (c: Contact) => groupName(c) ?? t('chat.someone');

/** People and groups as faces to choose, each a button that is pressed or not. */
export function Faces({ contacts, picked, setPicked, loading }: { contacts: Contact[]; picked: string[]; setPicked: (p: string[]) => void; loading?: boolean }) {
  if (loading) return <p class="chat-quiet" role="status">{t('common.loading')}</p>;
  if (!contacts.length) return <p class="chat-quiet">{t('chat.nobody')}</p>;
  return (
    <ul class="chat-pick">
      {contacts.map((c) => {
        const on = picked.includes(c.id);
        return (
          <li key={c.id}>
            <button type="button" class="chat-pick-one" aria-pressed={on} onClick={() => setPicked(on ? picked.filter((x) => x !== c.id) : [...picked, c.id])}>
              {c.kind === 'person' ? <Avatar id={c.id} name={contactName(c)} colour={c.colour} picture={c.picture} size="md" status={false} /> : <span class="avatar avatar-md chat-group-face" aria-hidden="true"><Icon name="users" size={18} /></span>}
              <span class="chat-pick-name">{contactName(c)}</span>
              {on && <Icon name="check" size={16} class="chat-pick-mark" />}
            </button>
          </li>
        );
      })}
    </ul>
  );
}
