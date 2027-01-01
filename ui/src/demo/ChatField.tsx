// Chat's writing field in a demo (docs/development/ui.md, "A demo"): it takes
// words and links to the home's things, and says at once that they are not
// kept. Nothing is sent, waits or stays on the device.
import type { RefObject } from 'preact';
import { useId, useRef, useState } from 'preact/hooks';
import { notInDemo } from '../api/client';
import type { Part } from '../chat/api';
import { chosenLinks, Plus } from '../chat/Writer';
import { Button } from '../kit/kit';
import { t } from '../text/t';

export function ChatField({ fieldRef }: { fieldRef?: RefObject<HTMLTextAreaElement> }) {
  const id = useId();
  const own = useRef<HTMLTextAreaElement>(null);
  const field = fieldRef ?? own;
  const [text, setText] = useState('');
  const [links, setLinks] = useState<Part[]>([]);
  const some = !!text.trim() || !!links.length;
  const send = () => void (some && notInDemo());
  return (
    <div class="chat-writer">
      <p class="chat-quiet" role="status">
        {(text || some) && t('chat.demo_field')}
      </p>
      {chosenLinks(links, setLinks)}
      <div class="chat-writer-row">
        <label class="visually-hidden" for={id}>
          {t('chat.write_label')}
        </label>
        <textarea
          ref={field}
          id={id}
          class="chat-text"
          rows={1}
          maxLength={500}
          value={text}
          placeholder={t('chat.write')}
          onInput={(e) => setText(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
            e.preventDefault();
            send();
          }}
        />
        <Plus links={links} setLinks={setLinks} field={field} />
        <Button variant="primary" icon="right" aria-disabled={!some} onClick={send}>
          {t('chat.send')}
        </Button>
      </div>
    </div>
  );
}
