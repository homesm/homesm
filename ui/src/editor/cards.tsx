// Cards: a trigger, a condition or a step, each a sentence with blanks and a
// menu (move, copy, switch off, remove, more options). Cards inside cards
// carry the advanced level: branches, repeats, steps side by side. Adding is
// by tapping "+", never by dragging.
import { Fragment, type ComponentChildren } from 'preact';
import { Icon } from '../kit/icons';
import { Button, cx } from '../kit/kit';
import { t, tx, type Key } from '../text/t';
import { EMPTY, get, insertAt, moveIn, newId, pointer, removeAt, set, type Node, type Path } from './doc';
import { groupChoices, partChoices, valueChoices } from './home';
import { pick } from './pick';
import { isoText } from '../text/format';
import {
  COND_KINDS,
  condKind,
  condParts,
  newCondition,
  paths,
  pathsPart,
  Sentence,
  settleCompare,
  settleValueTrigger,
  stepParts,
  triggerParts,
  askExpr,
  argsOf,
  askArg,
  askCommand,
  askAi,
  calPart,
  hasAi,
  more,
  webReq,
  chatSteps,
} from './say';
import { chatHere, chatProblem, convsFailed, loadConvs, usesChat } from './chat';
import { doc, edit, level, problemsAt, recipeMode, replace } from './state';
import { technical } from '../state/menu';

/** The conversations could not be read: what the document names is kept, their names unknown, until they are read again from here. */
export function ChatUnread() {
  if (!convsFailed.value || !usesChat(doc.value)) return null;
  return (
    <p class="attention" role="status">
      {t('ed.chat_unread')}{' '}
      <Button size="sm" onClick={() => void loadConvs(true)}>
        {t('ed.chat_read_again')}
      </Button>
    </p>
  );
}

/** A problem in the person's words: the core's code, or, on a presence trigger's people, that someone who cannot confirm an unlock would have to. */
export const problemText = (x: { at: string; code: string; message: string }) =>
  x.code === 'wrong_type' && /^\/when\/\d+\/who/.test(x.at) ? t('problem.confirm_no_sign_in') : (chatProblem(x.code, x.at) ?? tx(`problem.${x.code}`, x.message));

function Problems({ p }: { p: Path }) {
  const list = problemsAt(p);
  if (!list.length) return null;
  return (
    <ul class="card-problems" role="alert">
      {list.map((x, i) => (
        <li key={i}>
          <Icon name="warn" size={14} />
          {problemText(x)}
          {x.message && technical.value && tx(`problem.${x.code}`, '') && <span class="muted"> · {x.message}</span>}
        </li>
      ))}
    </ul>
  );
}

export interface MenuItem {
  label: Key;
  run: () => void | Promise<void>;
}

export async function openMenu(title: string, items: MenuItem[]) {
  const v = await pick<number>({ kind: 'list', title, items: items.map((x, i) => ({ label: t(x.label), data: i })) });
  if (v !== undefined) await items[v]!.run();
}

/** One card: its sentence, its menu and what is inside it. */
function Card({ p, kind, icon, off, children, menu, sentence }: { p: Path; kind: string; icon: Parameters<typeof Icon>[0]['name']; off?: boolean; children?: ComponentChildren; menu: MenuItem[]; sentence: ComponentChildren }) {
  const ro = recipeMode.value;
  const has = problemsAt(p).length > 0;
  return (
    <div class={cx('ecard', `ecard-${kind}`, off && 'is-off', has && 'has-problem')} id={`card${pointer(p).replace(/\//g, '-')}`}>
      <div class="ecard-row">
        <span class="ecard-icon">
          <Icon name={icon} size={16} />
        </span>
        <div class="ecard-text">{sentence}</div>
        {!ro && (
          <button type="button" class="icon-btn icon-btn-sm" aria-label={t('ed.card_menu')} title={t('ed.card_menu')} onClick={() => openMenu(t('ed.card_menu'), menu)}>
            <Icon name="more" size={16} />
          </button>
        )}
      </div>
      <Problems p={p} />
      {children}
    </div>
  );
}

function listMenu(listPath: Path, i: number, extra: MenuItem[] = []): MenuItem[] {
  const len = (get(doc.peek(), listPath) as unknown[])?.length ?? 0;
  const items: MenuItem[] = [...extra];
  if (i > 0) items.push({ label: 'common.move_up', run: () => replace(moveIn(doc.peek(), listPath, i, i - 1)) });
  if (i < len - 1) items.push({ label: 'common.move_down', run: () => replace(moveIn(doc.peek(), listPath, i, i + 1)) });
  items.push({ label: 'common.remove', run: () => replace(removeAt(doc.peek(), listPath, i)) });
  return items;
}

/** A "+" that offers what can be added here. */
function AddButton({ label, onClick }: { label: string; onClick: () => void }) {
  if (recipeMode.value) return null;
  return (
    <button type="button" class="add-card" onClick={onClick}>
      <Icon name="plus" size={16} />
      {label}
    </button>
  );
}

// ---- triggers ----

/** Asks what starts the rule and adds it after the others; on to its device or value at once. */
export async function addTrigger() {
  const { TRIGGER_KINDS, newTrigger } = await import('./kinds');
  const kinds = TRIGGER_KINDS.filter((k) => (!k.advanced || level.value !== 'simple') && (!k.chat || chatHere()));
  const v = await pick<string>({ kind: 'list', title: t('ed.add_trigger'), items: kinds.map((k) => ({ label: t(k.label), data: k.kind })) });
  if (!v) return;
  const i = ((doc.peek().when as Node[]) ?? []).length;
  replace(insertAt(doc.peek(), ['when'], i, newTrigger(v)));
  const p = ['when', i];
  if (v === 'value') {
    // Straight on to the value, then to how it changes.
    const items = valueChoices(() => true);
    const ref = await pick({ kind: 'list', title: t('ed.which_value'), items, others: (l) => valueChoices(() => true, l) });
    if (ref) {
      edit([...p, 'value'], ref);
      await settleValueTrigger(p);
    }
  } else if (v === 'calendar') await (await import('./calendar')).askMoment(p);
  else if (v === 'group_value') await (await import('./more-steps')).askGroupValue(p);
  else if (v === 'best_hours') await (await import('./more-steps')).askBestHours(p);
  else if (v === 'becomes_true') await askExpr([...p, 'expr'], t('ed.condition'));
  else if (v === 'message') await (await chatSteps()).settleTrigger(p);
}

export function Triggers() {
  const list = (doc.value.when as Node[]) ?? [];
  const add = addTrigger;
  return (
    <div class="ecards">
      {list.map((tr, i) => {
        const p = ['when', i];
        const extra: MenuItem[] = [];
        if (tr.kind === 'message') extra.push({ label: 'ed.menu_msg_picture', run: async () => (await chatSteps()).askWithPicture(p) });
        if (tr.kind === 'value_changes' || tr.kind === 'becomes_true')
          extra.push(
            tr.for
              ? { label: 'ed.menu_no_for', run: () => edit([...p, 'for'], undefined) }
              : { label: 'ed.menu_for', run: async () => {
                  const d = await pick<string>({ kind: 'duration', title: t('ed.for_at_least'), value: 'PT5M' });
                  if (d) edit([...p, 'for'], d);
                } },
          );
        // A calendar trigger's filters are cards inside its own, added from its menu.
        const C = tr.kind === 'calendar' ? calPart() : null;
        if (C) for (const f of C.filterChoices(tr)) extra.push({ label: f.label, run: () => C.askFilter(p, f.key) });
        return (
          <div key={tr.id ?? i}>
            {i > 0 && <p class="ecard-join">{t('ed.or_when')}</p>}
            <Card p={p} kind="trigger" icon={tr.kind === 'calendar' ? 'calendar' : 'bolt'} menu={listMenu(['when'], i, extra)} sentence={<Sentence parts={triggerParts(tr, p)} />}>
              {C && <C.Filters tr={tr} p={p} />}
            </Card>
          </div>
        );
      })}
      <AddButton label={list.length ? t('ed.add_trigger_or') : t('ed.add_trigger')} onClick={add} />
    </div>
  );
}

// ---- conditions ----

export async function askNewCondition(): Promise<{ expr: Node; kind: string } | undefined> {
  const kinds = COND_KINDS.filter((k) => !k.advanced || level.value !== 'simple');
  const v = await pick<string>({ kind: 'list', title: t('ed.add_condition'), items: kinds.map((k) => ({ label: t(k.label), data: k.kind })) });
  return v ? { expr: newCondition(v) as Node, kind: v } : undefined;
}

export async function afterNewCondition(p: Path, kind: string) {
  if (kind === 'compare') {
    const ref = await pick({ kind: 'list', title: t('ed.which_value'), items: valueChoices(() => true), others: (l) => valueChoices(() => true, l) });
    if (ref) {
      edit([...p, 'args', 0, 'value'], ref);
      await settleCompare(p);
    }
  } else if (kind === 'unchanged') {
    const ref = await pick({ kind: 'list', title: t('ed.which_value'), items: valueChoices(() => true), others: (l) => valueChoices(() => true, l) });
    if (ref) edit([...p, 'args', 0, 'of'], ref);
  } else if (kind === 'expr') await askExpr(p, t('ed.condition'));
}

/** A condition that may be a list: "all of these" or "any of these". */
export function Conditions({ p, empty }: { p: Path; empty: string }) {
  const e = get(doc.value, p) as Node | undefined;
  const isList = e && (e.op === 'and' || e.op === 'or');
  const items: Node[] = !e ? [] : isList ? (e.args as Node[]) : [e];
  const add = async () => {
    const n = await askNewCondition();
    if (!n) return;
    let at: Path;
    if (!e) {
      edit(p, n.expr);
      at = p;
    } else if (isList) {
      at = [...p, 'args', items.length];
      edit(at, n.expr);
    } else {
      edit(p, { op: 'and', args: [e, n.expr] });
      at = [...p, 'args', 1];
    }
    await afterNewCondition(at, n.kind);
  };
  const remove = (i: number) => {
    if (!isList) return edit(p, undefined);
    const rest = items.filter((_, j) => j !== i);
    edit(p, rest.length === 1 ? rest[0] : rest.length ? { ...e, args: rest } : undefined);
  };
  return (
    <div class="ecards">
      {isList && items.length > 1 && (
        <button type="button" class="blank join-mode" onClick={() => edit([...p, 'op'], e!.op === 'and' ? 'or' : 'and')} disabled={recipeMode.value}>
          {t(e!.op === 'and' ? 'ed.all_of' : 'ed.any_of')}
        </button>
      )}
      {items.map((c, i) => {
        const cp = isList ? [...p, 'args', i] : p;
        return <Condition key={i} e={c} p={cp} onRemove={() => remove(i)} />;
      })}
      {!items.length && <p class="muted small">{empty}</p>}
      <AddButton label={items.length ? t('ed.add_condition_and') : t('ed.add_condition')} onClick={add} />
    </div>
  );
}

function Condition({ e, p, onRemove }: { e: Node; p: Path; onRemove: () => void }) {
  const kind = condKind(e);
  const menu: MenuItem[] = [{ label: 'common.remove', run: onRemove }];
  if (level.value !== 'simple' && kind !== 'group') menu.unshift({ label: 'ed.menu_as_text', run: () => askExpr(p, t('ed.condition')) });
  if (kind === 'group')
    return (
      <Card p={p} kind="cond" icon="filter" menu={menu} sentence={<span class="sentence">{t('ed.group')}</span>}>
        <div class="ecard-inner">
          <Conditions p={p} empty={t('ed.group_empty')} />
        </div>
      </Card>
    );
  return <Card p={p} kind="cond" icon="filter" menu={menu} sentence={<Sentence parts={condParts(e, p)} />} />;
}

// ---- steps ----

/** Whether a list of steps is one of a parallel step's paths, at any depth. */
function inPath(listPath: Path): boolean {
  for (let k = 1; k < listPath.length; k++) if ((get(doc.peek(), listPath.slice(0, k)) as Node | undefined)?.do === 'parallel') return true;
  return false;
}

export async function addSteps(listPath: Path, i: number, chosen?: string) {
  const { STEP_KINDS, newSteps } = await import('./kinds');
  const simple = level.value === 'simple';
  // Asking an AI model is offered at every level once the home has one.
  const kinds = STEP_KINDS.filter((k) => (!k.advanced || !simple || (k.kind === 'ask_ai' && hasAi())) && !(simple && k.kind === 'parallel' && inPath(listPath)) && (!k.chat || chatHere()));
  const v = chosen ?? (await pick<string>({ kind: 'list', title: t('ed.add_step'), items: kinds.map((k) => ({ label: t(k.label), data: k.kind })) }));
  if (!v) return;
  let d = doc.peek();
  const fresh = v === 'race' || v === 'say' ? (await more()).moreSteps(v) : v === 'ask_ai' ? (await askAi()).newAskAi() : v === 'web_request' ? (await webReq()).newWebRequest() : newSteps(v);
  if (v === 'put_back') {
    // Remember before what follows, put back at the end.
    d = insertAt(d, listPath, i, fresh[0]);
    d = insertAt(d, listPath, ((get(d, listPath) as unknown[]) ?? []).length, fresh[1]);
  } else d = insertAt(d, listPath, i, fresh[0]);
  replace(d);
  const p = [...listPath, i];
  const s = get(doc.peek(), p) as Node;
  if (v === 'add_event' || v === 'change_event' || v === 'remove_event') await (await import('./calendar')).settleEventStep(p);
  else if (s.do === 'command') {
    const tg = await pick({ kind: 'list', title: t('ed.which_device'), items: [...partChoices(undefined, true), ...groupChoices()], others: (l) => partChoices(undefined, true, l) });
    if (tg) {
      edit([...p, 'target'], tg);
      await askCommand(p);
    }
  } else if (s.do === 'wait_until') {
    await afterNewCondition([...p, 'expr'], 'compare');
  } else if (s.do === 'web_request') await (await webReq()).settleWebRequest(p);
  else if (s.do === 'ask_ai') await (await askAi()).settleAskAi(p);
  else if (v === 'say') await (await more()).askSay(p);
  else if (s.do === 'send_message') await (await chatSteps()).settleStep(p);
  else if (v === 'wait_message') await (await chatSteps()).settleTrigger([...p, 'trigger']);
  else if (s.do === 'if') {
    const n = await askNewCondition();
    if (n) {
      edit([...p, 'branches', 0, 'when'], n.expr);
      await afterNewCondition([...p, 'branches', 0, 'when'], n.kind);
    }
  }
}

export function Steps({ p, label }: { p: Path; label?: string }) {
  const list = (get(doc.value, p) as Node[]) ?? [];
  // After paths, a line says when the run goes on.
  const P = paths.value;
  return (
    <div class="ecards">
      {list.map((s, i) => {
        const after = P?.afterPaths(list[i - 1], 'line');
        return (
          <Fragment key={s.id ?? i}>
            {after && <p class="after-paths">{after}</p>}
            <Step s={s} p={[...p, i]} list={p} i={i} />
          </Fragment>
        );
      })}
      <AddButton label={label ?? P?.afterPaths(list.at(-1), 'add') ?? (list.length ? t('ed.add_step_then') : t('ed.add_step'))} onClick={() => addSteps(p, list.length)} />
    </div>
  );
}

const STEP_ICON: Record<string, Parameters<typeof Icon>[0]['name']> = {
  command: 'power',
  delay: 'clock',
  wait_until: 'clock',
  wait_for: 'clock',
  if: 'filter',
  repeat: 'refresh',
  parallel: 'cards',
  set: 'pencil',
  run_routine: 'list',
  apply_scene: 'grid',
  notify: 'bell',
  send_message: 'chat',
  say: 'volume',
  stop: 'stop',
  snapshot: 'copy',
  restore: 'history',
  ask_ai: 'sparkles',
  web_request: 'globe',
};

/**
 * A send_message's options, in its card's menu and in the Flow view's panel:
 * mention, reply to, a camera's picture, buttons, the wait with what it
 * keeps, whose answer counts, and quiet.
 */
export function messageMenu(s: Node, p: Path): MenuItem[] {
  const cs = chatSteps;
  const out: MenuItem[] = [
    { label: 'ed.menu_msg_mention', run: async () => (await cs()).askWho(p, 'mention') },
    { label: 'ed.menu_msg_reply_to', run: async () => (await cs()).askReplyTo(p) },
    { label: s.picture ? 'ed.menu_no_picture' : 'ed.menu_picture', run: async () => (await more()).askPicture(p, !s.picture) },
    { label: (s.actions as Node[] | undefined)?.length ? 'ed.menu_msg_buttons' : 'ed.menu_msg_button', run: async () => (await cs()).askButtons(p) },
    s.wait ? { label: 'ed.menu_msg_no_wait', run: async () => (await cs()).dropWait(p) } : { label: 'ed.menu_msg_wait', run: async () => (await cs()).askWait(p) },
    { label: 'ed.menu_msg_answer_into', run: async () => (await cs()).askInto(p, 'answer_into') },
    { label: 'ed.menu_msg_by_into', run: async () => (await cs()).askInto(p, 'answered_by_into') },
    { label: 'ed.menu_msg_reply_into', run: async () => (await cs()).askInto(p, 'reply_into') },
    { label: 'ed.menu_msg_answer_from', run: async () => (await cs()).askWho(p, 'answer_from') },
    { label: s.quiet ? 'ed.menu_msg_not_quiet' : 'ed.menu_msg_quiet', run: () => edit([...p, 'quiet'], s.quiet ? undefined : true) },
  ];
  return out;
}

function Step({ s, p, list, i }: { s: Node; p: Path; list: Path; i: number }) {
  const adv = level.value !== 'simple';
  const extra: MenuItem[] = [];
  if (adv) {
    extra.push({ label: s.note ? 'ed.menu_edit_note' : 'ed.menu_note', run: async () => {
      const v = await pick<string>({ kind: 'text', title: t('ed.note_title'), value: (s.note as string | undefined) ?? '', multiline: true });
      if (v !== undefined) edit([...p, 'note'], v.trim() ? v.trim().slice(0, 500) : undefined);
    } });
    extra.push({ label: s.enabled === false ? 'ed.menu_on' : 'ed.menu_off', run: () => edit([...p, 'enabled'], s.enabled === false ? undefined : false) });
    extra.push({ label: 'ed.menu_copy', run: () => replace(insertAt(doc.peek(), list, i + 1, { ...structuredClone(s), id: newId(doc.peek(), s.do) })) });
  }
  if (s.do === 'command') {
    if (adv) extra.push({ label: s.on_failure === 'stop' ? 'ed.menu_failure_continue' : 'ed.menu_failure_stop', run: () => edit([...p, 'on_failure'], s.on_failure === 'stop' ? undefined : 'stop') });
    if (s.wait_for_outcome !== false) {
      extra.push(
        s.retry
          ? { label: 'ed.menu_no_retry', run: () => edit([...p, 'retry'], undefined) }
          : { label: 'ed.menu_retry', run: async () => {
              const n = await pick<Node>({ kind: 'number', title: t('ed.retry_times'), value: 2, min: 1, max: 5, integer: true });
              if (!n) return;
              const gap = await pick<string>({ kind: 'duration', title: t('ed.retry_gap'), value: 'PT30S' });
              if (gap) edit([...p, 'retry'], { times: n.number, gap });
            } },
      );
      if (!(s.failed as Node[] | undefined)?.length)
        extra.push(s.failed ? { label: 'ed.menu_no_failed', run: () => edit([...p, 'failed'], undefined) } : { label: 'ed.menu_failed', run: () => edit([...p, 'failed'], []) });
    }
    const C = s.capability === 'calendar' ? calPart() : null;
    if (C?.isEventStep(s)) extra.unshift(...C.stepMenu(s, p));
    else
      for (const a of argsOf(s.capability, s.command))
        if (!a.required && s.args?.[a.id] === undefined)
          extra.unshift({ label: a.id === 'transition' ? 'ed.menu_fade' : 'ed.menu_arg', run: async () => void (await askArg(p, a.id)) });
  }
  if (s.do === 'ask_ai') {
    extra.unshift({ label: s.max_words ? 'ed.menu_ai_no_words' : 'ed.menu_ai_words', run: async () => (await askAi()).askWords(p, !s.max_words) });
    extra.unshift({ label: 'ed.menu_ai_wait', run: async () => (await askAi()).askTimeout(p) });
    extra.unshift({ label: 'ed.menu_ai_tools', run: async () => (await askAi()).askTools(p) });
    if (adv) extra.push({ label: s.on_failure === 'stop' ? 'ed.menu_ai_failure_continue' : 'ed.menu_ai_failure_stop', run: () => edit([...p, 'on_failure'], s.on_failure === 'stop' ? undefined : 'stop') });
    if (!(s.failed as Node[] | undefined)?.length)
      extra.push(s.failed ? { label: 'ed.menu_no_failed', run: () => edit([...p, 'failed'], undefined) } : { label: 'ed.menu_ai_failed', run: () => edit([...p, 'failed'], []) });
  }
  if (s.do === 'web_request') {
    extra.unshift({ label: 'ed.menu_web_header', run: async () => (await webReq()).askHeader(p) });
    if ((s.headers as Node[] | undefined)?.length) extra.push({ label: 'ed.menu_web_no_headers', run: async () => (await webReq()).dropHeaders(p) });
    if (s.method !== 'GET' && s.method !== 'DELETE') extra.push({ label: 'ed.menu_web_type', run: async () => (await webReq()).askType(p) });
    extra.push({ label: s.into ? 'ed.menu_web_no_answer' : 'ed.menu_web_answer', run: async () => (await webReq()).askName(p, !s.into) });
    extra.push({ label: 'ed.menu_web_wait', run: async () => (await webReq()).askTimeout(p) });
    if (adv) extra.push({ label: s.on_failure === 'stop' ? 'ed.menu_web_failure_continue' : 'ed.menu_web_failure_stop', run: () => edit([...p, 'on_failure'], s.on_failure === 'stop' ? undefined : 'stop') });
    if (!(s.failed as Node[] | undefined)?.length)
      extra.push(s.failed ? { label: 'ed.menu_no_failed', run: () => edit([...p, 'failed'], undefined) } : { label: 'ed.menu_web_failed', run: () => edit([...p, 'failed'], []) });
  }
  if (s.do === 'wait_until') extra.unshift(s.for ? { label: 'ed.menu_no_for', run: () => edit([...p, 'for'], undefined) } : { label: 'ed.menu_for', run: async () => {
    const d = await pick<string>({ kind: 'duration', title: t('ed.for_at_least'), value: 'PT5M' });
    if (d) edit([...p, 'for'], d);
  } });
  if (s.do === 'wait_until' || s.do === 'wait_for') extra.push({ label: s.on_timeout === 'stop' ? 'ed.menu_timeout_continue' : 'ed.menu_timeout_stop', run: () => edit([...p, 'on_timeout'], s.on_timeout === 'stop' ? undefined : 'stop') });
  if ((s.do === 'wait_until' || s.do === 'wait_for') && !(s.timed_out as Node[] | undefined)?.length)
    extra.push(s.timed_out ? { label: 'ed.menu_no_timed_out', run: () => edit([...p, 'timed_out'], undefined) } : { label: 'ed.menu_timed_out', run: () => edit([...p, 'timed_out'], []) });
  if (s.do === 'apply_scene' && !s.transition) extra.unshift({ label: 'ed.menu_fade', run: () => edit([...p, 'transition'], 'PT2S') });
  if (s.do === 'run_routine') extra.push({ label: s.wait === false ? 'ed.menu_wait' : 'ed.menu_no_wait', run: () => edit([...p, 'wait'], s.wait === false ? undefined : false) });
  if (s.do === 'notify') {
    extra.unshift({ label: s.picture ? 'ed.menu_no_picture' : 'ed.menu_picture', run: async () => (await more()).askPicture(p, !s.picture) });
    extra.unshift({ label: s.importance === 'high' ? 'ed.menu_normal' : 'ed.menu_important', run: () => edit([...p, 'importance'], s.importance === 'high' ? undefined : 'high') });
    extra.unshift({ label: 'ed.menu_ask', run: async () => {
      const yes = await pick<string>({ kind: 'text', title: t('ed.button_label'), value: t('common.yes') });
      if (!yes) return;
      const no = await pick<string>({ kind: 'text', title: t('ed.button_label'), value: t('common.no') });
      const actions = [{ label: yes.slice(0, 30), answer: 'yes' }, ...(no ? [{ label: no.slice(0, 30), answer: 'no' }] : [])];
      const into = newId(doc.peek(), 'answer');
      replace(set(doc.peek(), p, { ...s, actions, wait: 'PT10M', answer_into: into }));
      // What happens with the answer: a branch on it, right after.
      replace(insertAt(doc.peek(), list, i + 1, { id: newId(doc.peek(), 'check'), do: 'if', branches: [{ when: { op: 'eq', args: [{ var: into }, { text: 'yes' }] }, then: [] }] }));
    } });
  }
  if (s.do === 'send_message') {
    extra.unshift(...messageMenu(s, p));
    if (adv) extra.push({ label: s.on_failure === 'stop' ? 'ed.menu_failure_continue' : 'ed.menu_failure_stop', run: () => edit([...p, 'on_failure'], s.on_failure === 'stop' ? undefined : 'stop') });
    if (!(s.failed as Node[] | undefined)?.length)
      extra.push(s.failed ? { label: 'ed.menu_no_failed', run: () => edit([...p, 'failed'], undefined) } : { label: 'ed.menu_msg_failed', run: () => edit([...p, 'failed'], []) });
  }
  if (s.do === 'say') {
    const on = (s.on as Node[] | undefined) ?? [];
    if (on.length < 8) extra.unshift({ label: 'ed.menu_say_also', run: async () => void (await more()).askPlayer(p, on.length) });
    extra.unshift({ label: typeof s.volume === 'number' ? 'ed.menu_say_no_volume' : 'ed.menu_say_volume', run: async () => (await more()).askSayVolume(p, typeof s.volume !== 'number') });
    extra.unshift(s.voice_name ? { label: 'ed.menu_say_own_voice', run: () => edit([...p, 'voice_name'], undefined) } : { label: 'ed.menu_say_voice', run: async () => (await more()).askVoiceName(p) });
    if (adv) extra.push({ label: s.on_failure === 'stop' ? 'ed.menu_failure_continue' : 'ed.menu_failure_stop', run: () => edit([...p, 'on_failure'], s.on_failure === 'stop' ? undefined : 'stop') });
    extra.push(
      s.retry
        ? { label: 'ed.menu_no_retry', run: () => edit([...p, 'retry'], undefined) }
        : { label: 'ed.menu_retry', run: async () => {
            const n = await pick<Node>({ kind: 'number', title: t('ed.retry_times'), value: 1, min: 1, max: 5, integer: true });
            if (!n) return;
            const gap = await pick<string>({ kind: 'duration', title: t('ed.retry_gap'), value: 'PT10S' });
            if (gap) edit([...p, 'retry'], { times: n.number, gap });
          } },
    );
    if (!(s.failed as Node[] | undefined)?.length)
      extra.push(s.failed ? { label: 'ed.menu_no_failed', run: () => edit([...p, 'failed'], undefined) } : { label: 'ed.menu_failed', run: () => edit([...p, 'failed'], []) });
  }
  if (s.do === 'if') extra.unshift({ label: 'ed.menu_else_if', run: () => edit([...p, 'branches', (s.branches as Node[]).length], { when: EMPTY, then: [] }) });
  if (s.do === 'if' && !s.else) extra.unshift({ label: 'ed.menu_else', run: () => edit([...p, 'else'], []) });
  if (s.do === 'parallel' && (s.branches as Node[]).length < 10) extra.unshift({ label: adv ? 'ed.menu_path' : 'ed.menu_branch', run: () => edit([...p, 'branches', (s.branches as Node[]).length], []) });
  if (s.do === 'stop') extra.unshift({ label: s.error ? 'ed.menu_not_error' : 'ed.menu_error', run: () => edit([...p, 'error'], s.error ? undefined : true) });
  if ((s.do === 'wait_until' || s.do === 'wait_for') && !(s.reminder as Node | undefined)?.steps?.length)
    extra.push(
      s.reminder
        ? { label: 'ed.menu_no_reminder', run: () => edit([...p, 'reminder'], undefined) }
        : { label: 'ed.menu_reminder', run: async () => {
            const v = await pick<string>({ kind: 'duration', title: t('ed.reminder_after'), value: 'PT10M' });
            if (v) edit([...p, 'reminder'], { after: v, steps: [] });
          } },
    );
  if (s.do === 'repeat') {
    if (!s.timeout)
      extra.push({ label: 'ed.menu_repeat_limit', run: async () => {
        const v = await pick<string>({ kind: 'duration', title: t('ed.repeat_limit_title'), value: 'PT1H' });
        if (v) edit([...p, 'timeout'], v);
      } });
    else {
      extra.push({ label: s.on_timeout === 'stop' ? 'ed.menu_timeout_continue' : 'ed.menu_timeout_stop', run: () => edit([...p, 'on_timeout'], s.on_timeout === 'stop' ? undefined : 'stop') });
      extra.push({ label: 'ed.menu_no_repeat_limit', run: () => replace(set(set(doc.peek(), [...p, 'timeout'], undefined), [...p, 'on_timeout'], undefined)) });
    }
  }
  const menu = listMenu(list, i, extra);
  let inner: ComponentChildren = null;
  if (s.do === 'if')
    inner = (
      <div class="ecard-inner">
        {(s.branches as Node[]).map((_, j) => (
          <div class="branch" key={j}>
            {j > 0 && <p class="ecard-join">{t('ed.else_if')}</p>}
            <Conditions p={[...p, 'branches', j, 'when']} empty={t('ed.choose')} />
            <p class="ecard-join">{t('ed.then')}</p>
            <Steps p={[...p, 'branches', j, 'then']} />
          </div>
        ))}
        {s.else && (
          <div class="branch">
            <p class="ecard-join">{t('ed.otherwise')}</p>
            <Steps p={[...p, 'else']} />
          </div>
        )}
      </div>
    );
  else if ((s.do === 'command' || s.do === 'ask_ai' || s.do === 'web_request' || s.do === 'say' || s.do === 'send_message') && s.failed)
    inner = (
      <div class="ecard-inner">
        <div class="branch">
          <p class="ecard-join">{t(s.do === 'ask_ai' ? 'ed.ai_failed' : s.do === 'web_request' ? 'ed.web_failed' : s.do === 'send_message' ? 'ed.msg_failed' : 'ed.failed')}</p>
          <Steps p={[...p, 'failed']} />
        </div>
      </div>
    );
  else if ((s.do === 'wait_until' || s.do === 'wait_for') && (s.timed_out || s.reminder))
    inner = (
      <div class="ecard-inner">
        {s.reminder && (
          <div class="branch">
            <p class="ecard-join">{t('ed.reminder', { after: isoText((s.reminder as Node).after as string, 'long') })}</p>
            <Steps p={[...p, 'reminder', 'steps']} />
          </div>
        )}
        {s.timed_out && (
          <div class="branch">
            <p class="ecard-join">{t('ed.timed_out', { limit: isoText(s.timeout as string, 'long') })}</p>
            <Steps p={[...p, 'timed_out']} />
          </div>
        )}
      </div>
    );
  else if (s.do === 'repeat')
    inner = (
      <div class="ecard-inner">
        {s.while && <Conditions p={[...p, 'while']} empty={t('ed.choose')} />}
        {s.until && <Conditions p={[...p, 'until']} empty={t('ed.choose')} />}
        <Steps p={[...p, 'steps']} />
      </div>
    );
  else if (s.do === 'parallel') {
    const P = pathsPart();
    inner = P && <P.Lanes s={s} p={p} Steps={Steps} />;
  }
  return (
    <Card p={p} kind="step" icon={s.capability === 'calendar' ? 'calendar' : (STEP_ICON[s.do] ?? 'dot')} off={s.enabled === false} menu={menu} sentence={<Sentence parts={stepParts(s, p)} />}>
      {s.note && <p class="ecard-note muted small">{s.note as string}</p>}
      {inner}
    </Card>
  );
}


// ---- scene settings ----

export function Settings() {
  const list = (doc.value.settings as Node[]) ?? [];
  const add = async () => {
    const tg = await pick({ kind: 'list', title: t('ed.which_device'), items: [...partChoices(undefined, true), ...groupChoices()], others: (l) => partChoices(undefined, true, l) });
    if (!tg) return;
    const i = list.length;
    replace(insertAt(doc.peek(), ['settings'], i, { target: tg, capability: '', command: '' }));
    await askCommand(['settings', i]);
  };
  return (
    <div class="ecards">
      {list.map((s, i) => {
        const p = ['settings', i];
        return <Card key={i} p={p} kind="step" icon="power" menu={listMenu(['settings'], i)} sentence={<Sentence parts={stepParts({ ...s, do: 'command' }, p)} />} />;
      })}
      <AddButton label={t('ed.add_setting')} onClick={add} />
    </div>
  );
}

