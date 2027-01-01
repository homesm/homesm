// The described-devices module's `describe` conversation
// (docs/modules/described.md, "Describing a device"), as the description
// editor speaks it: the list, a description opened as text, and a
// conversation brought to its checked step to try, save or remove one.
import { api, ApiError } from '../api/client';
import type { Device, SetupStep } from '../api/types';

export const MODULE = 'described';
export type Step = SetupStep['step'];

/** One entry of the module's list. */
export interface Entry {
  /** The choice that opens it: `own:<id>`, `market:<id>`, `built-in:<id>`, `file:<name>`. */
  choice: string;
  /** `market`: one the marketplace installed and nobody changed since. */
  kind: 'own' | 'market' | 'built-in' | 'file';
  /** The description's id, or the file's name. */
  ref: string;
  title: string;
  /** The module's words about it (why a file was not loaded). */
  text?: string;
  /** The file it is kept in, when it is kept in one: as the module names it in its words, or the file itself. */
  file?: string;
}

// The module keeps at most 8 conversations open, the oldest dropped first:
// the one the list was read from waits here to open a description, and the
// one a description was opened in waits to check it.
let spare: { flow: string; origin?: string } | null = null;

/** A conversation at its document form for `origin`: the spare one, or a new one. */
async function at(origin: string): Promise<SetupStep> {
  const s = spare;
  spare = null;
  try {
    if (s?.origin === origin) return { flow_id: s.flow, step: { kind: 'form', title: '' } };
    if (s && !s.origin) return await chosen(s.flow, origin);
  } catch (e) {
    if (!ended(e)) throw e;
  }
  const n = await api.startSetup(MODULE, 'describe');
  return chosen(n.flow_id, origin);
}

async function chosen(flow: string, origin: string): Promise<SetupStep> {
  const f = await api.setupStep(flow, { choice: origin });
  if (f.step.kind !== 'form') throw new StepError(f.step);
  return f;
}

export async function list(): Promise<Entry[]> {
  const s = await api.startSetup(MODULE, 'describe');
  spare = { flow: s.flow_id };
  const out: Entry[] = [];
  for (const c of s.step.choices ?? []) {
    const m = /^(own|market|built-in|file):(.+)$/.exec(c.id);
    if (!m) continue;
    const kind = m[1] as Entry['kind'];
    // The module says where it keeps one after the author's title: "Your own, in <file>.", "From the
    // marketplace, in <file>.". A title could hold the same words, so the last one is taken.
    const file = kind === 'file' ? m[2] : [...(c.text ?? '').matchAll(/ in (\S+\.device\.yaml)\./g)].at(-1)?.[1];
    out.push({ choice: c.id, kind, ref: m[2]!, title: c.title, text: c.text, file });
  }
  return out;
}

/** The text of the description a choice opens. */
export async function open(choice: string): Promise<string> {
  if (spare?.origin) spare = null;
  const f = await at(choice);
  const doc = (f.step.form as { properties?: { document?: { default?: unknown } } } | undefined)?.properties?.document?.default;
  if (typeof doc !== 'string') throw new StepError(f.step);
  spare = { flow: f.flow_id, origin: choice };
  return doc;
}

/** A step that was not the one expected: the module's words say why. */
export class StepError extends Error {
  constructor(readonly step: Step) {
    super(step.text ?? step.title);
  }
}

/** One conversation, from a description's text to its checked step and on. */
export class Talk {
  private constructor(
    readonly flow: string,
    public step: Step,
  ) {}

  /** Starts it from `origin` (where the text came from) and answers the text. */
  static async check(origin: string, text: string): Promise<Talk> {
    return Talk.answered(origin, { document: text });
  }

  private static async answered(origin: string, input: Record<string, unknown>): Promise<Talk> {
    for (let attempt = 0; ; attempt++) {
      const f = await at(origin);
      try {
        const c = await api.setupStep(f.flow_id, input);
        return new Talk(c.flow_id, c.step);
      } catch (e) {
        // The spare conversation ended meanwhile: once more in a new one.
        if (attempt || !ended(e)) throw e;
      }
    }
  }

  /** Starts it from `origin` and asks to remove its file. */
  static async remove(origin: string, text: string): Promise<Talk> {
    return Talk.answered(origin, { document: text, remove: true });
  }

  async answer(input: Record<string, unknown>): Promise<Step> {
    const s = await api.setupStep(this.flow, input);
    this.step = s.step;
    return s.step;
  }

  /** Whether the step offers a choice. */
  has(choice: string): boolean {
    return !!this.step.choices?.some((c) => c.id === choice);
  }
}

/**
 * A conversation that ended by itself (left alone for 10 minutes). A body that stopped arriving
 * (`body_stopped`) is not one: it is said, and the conversation goes on.
 */
export function ended(e: unknown): boolean {
  return e instanceof ApiError && (e.code === 'bad_request' || e.code === 'not_found' || e.code === 'invalid');
}

/** The module's own device ids in a text, as the devices' names. */
export function withNames(text: string, devices: Device[] | undefined): string {
  return text.replace(/\bdev_[A-Za-z0-9]{10}\b/g, (id) => devices?.find((d) => d.module === MODULE && d.module_device === id)?.name ?? id);
}

/**
 * The id Share asks for (`POST /marketplace/share`) from the editor, or none: a saved description of the
 * person's own (`own:<id>`), or a file of theirs that was not loaded (`file:<name>`) when its saved text names
 * an id that no loaded description has (`loaded`, the ids of the list's other entries). The module gives such
 * a file the verdict the editor and its own check give it; a file held to the marketplace's rules is refused
 * there as not the person's own.
 */
export function shareTarget(origin: string, saved: string, loaded: ReadonlySet<string>, parse: (text: string) => unknown): string | null {
  if (origin.startsWith('own:')) return origin.slice('own:'.length);
  if (!origin.startsWith('file:')) return null;
  let doc: unknown;
  try {
    doc = parse(saved);
  } catch {
    return null;
  }
  const id = doc && typeof doc === 'object' && !Array.isArray(doc) ? (doc as { id?: unknown }).id : undefined;
  return typeof id === 'string' && id && !loaded.has(id) ? id : null;
}
