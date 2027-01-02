// What could not be read, said in the place of what it is. A setting whose
// read failed is not an empty one: shown as empty, the next change would save
// that emptiness over what the hub keeps.
import { useEffect, useRef, useState } from 'preact/hooks';
import { errorText } from '../state/errors';
import { t } from '../text/t';
import { Button } from './kit';

/**
 * Reads something when shown, and anew whenever `of` changes (another person, another country): what was
 * read, or why it could not be. An answer to what was asked before is passed over, however late it comes.
 * Without `read` there is nothing to read; `set` shows what a change made of it.
 */
export function useRead<T>(read: (() => Promise<T>) | undefined, of: unknown[]) {
  const [now, setNow] = useState<{ data?: T; why?: string }>({});
  const turn = useRef(0);
  const again = async () => {
    const mine = ++turn.current;
    if (!read) return;
    const next = await read().then(
      (data) => ({ data }),
      (e: unknown) => ({ why: errorText(e) }),
    );
    if (mine === turn.current) setNow(next);
  };
  useEffect(() => {
    setNow({});
    void again();
    return () => void turn.current++;
  }, of);
  return { ...now, again, set: (data: T) => setNow({ data }) };
}

/**
 * A read that failed, said with why, and Try again, which reads it again.
 * When `again` gives the read's promise, Try again is busy while that read
 * runs, so a second press sends no second read.
 */
export function Unread({ text, again }: { text: string; again: () => Promise<unknown> | void }) {
  const [reading, setReading] = useState(false);
  const tryAgain = () => {
    const read = again();
    if (!read) return;
    setReading(true);
    void read.finally(() => setReading(false));
  };
  return (
    <>
      <p class="attention" role="status">
        {text}
      </p>
      <div class="form-actions">
        <Button busy={reading} onClick={tryAgain}>{t('common.try_again')}</Button>
      </div>
    </>
  );
}
