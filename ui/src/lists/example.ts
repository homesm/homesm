// The examples in the fields where a person is named with "@" (a chore, a typed event): with one of the home's own people.
import { people, session } from '../state/system';
import { t } from '../text/t';

/** The example with "@" and a first name in place of its `{who}`: a child's, else that of someone but the reader; without it while nobody is known. */
export function exampleFor(key: 'cal.add_hint' | 'shop.placeholder.chores'): string {
  const all = (people.value ?? []).filter((p) => !p.panel);
  const one = all.find((p) => p.child) ?? all.find((p) => p.id !== session.value?.person.id) ?? all[0];
  return t(key, { who: one ? `@${one.name.split(/\s/)[0]}` : '' }).replace(/\s+(?=[\s…])/g, '');
}
