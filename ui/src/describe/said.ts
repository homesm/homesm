// The sentences of the rule of how a value is written
// (docs/contracts/device-descriptions.md, "How a value is written"), in the
// person's language: the editor says them of its own check, Share and Install
// of a place the core names with `sentence` (MarketSharePlace, Error.refusal).
// The field is the place's JSON pointer without its first /, as the module
// writes it.
import { t, type Key } from '../text/t';
import type { Sentence } from './written';

/** The rule's sentences, by what is said. */
export const SENTENCE: Record<Sentence, Key> = {
  quotes: 'describe.written.quotes',
  digits: 'describe.written.digits',
  property: 'describe.written.property',
  text: 'describe.written.text',
};

/** The rule's sentence of the value at `at` (a field, or a JSON pointer), or '' for a sentence this app does not know or no field. */
export function writtenSaid(sentence: string | undefined, at: string | undefined): string {
  const field = (at ?? '').replace(/^\//, '');
  if (!field || !sentence || !(sentence in SENTENCE)) return '';
  return t(SENTENCE[sentence as Sentence], { field });
}
