// Where the messages are kept, in the words of the page that turns chat on:
// on "Who reads this", the first time a person opens Chat, and on
// Settings › Chat. A module of its own so that Settings › Chat reads only
// these words with its own, not those of a conversation.
import { building } from '../state/system';
import { t } from '../text/t';
import './kept.css';

/** Where the messages are kept, in the words of the page that turns chat on; in a building, its operator and no backup. */
export function KeptWords() {
  return (
    <div class="chat-kept">
      <p>{t('chat.kept.where')}</p>
      <p>{t('chat.kept.who_reads')}</p>
      <p>{t('chat.kept.admins')}</p>
      <p>{t('chat.kept.away')}</p>
      <p>{building.value ? t('chat.kept.building') : t('chat.kept.backup')}</p>
    </div>
  );
}
