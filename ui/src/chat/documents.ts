// The home's routines, scenes and automations as a message links them: what
// each kind is called in the API and which icon it has, on its card
// (DocumentCard.tsx), above the writing field (Links.tsx) and in the sheet of
// "+" (AddLink.tsx).
import type { AutomationEntry, AutomationType } from '../api/types';
import type { Choice } from '../editor/home';
import type { IconName } from '../kit/icons';
import { compare } from '../text/format';
import type { Part } from './api';

export const DOCUMENTS = {
  routine: { path: 'routines', icon: 'play' },
  scene: { path: 'scenes', icon: 'sparkles' },
  rule: { path: 'rules', icon: 'bolt' },
} as const satisfies Record<string, { path: AutomationType; icon: IconName }>;
export type DocumentKind = keyof typeof DOCUMENTS;

export const isDocument = (to: string | undefined): to is DocumentKind => !!to && Object.hasOwn(DOCUMENTS, to);

/** Those a message may link, by name: an assistant's draft is none until a person approves it, and an archived rule is put away. */
export const documentChoices = (to: DocumentKind, list: AutomationEntry[]): Choice<Part>[] =>
  list
    .filter((e) => !e.state?.draft && !(e.document as { archived?: boolean }).archived)
    .map((e) => ({ label: e.document.name, data: { kind: 'ref', to, id: e.document.id, alt: e.document.name } as Part }))
    .sort((a, b) => compare(a.label, b.label));
