// How an error is said: the UI's own text for the API's error code; people
// who asked for technical detail also see the core's message.
import { ApiError } from '../api/client';
import { when } from '../text/format';
import { t, tx } from '../text/t';
import { technical } from './menu';

/** `upload`: the request sent a file, so that a body that stopped arriving is said as an upload that stopped. */
export function errorText(e: unknown, upload = false): string {
  if (!(e instanceof ApiError)) return t('error.internal');
  if (e.code === 'body_stopped' && upload) return t('error.body_stopped_upload');
  if (e.code === 'too_many_attempts' && e.retryAfter) return t('error.too_many_attempts_wait', { seconds: e.retryAfter });
  if (e.code === 'outside_hours' && e.opens) return t('error.outside_hours_opens', { when: when(e.opens) });
  if (e.code === 'limit_reached' && e.limit) return tx(`error.limit.${e.limit}`, t('error.limit_reached'));
  const text = tx(`error.${e.code}`, t('error.internal'));
  return technical.peek() && e.detail && e.code !== 'network' ? `${text} (${e.detail})` : text;
}
