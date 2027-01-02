// The text view's printing of a whole document (docs/contracts/rules.md, "The
// text view"): triggers and steps one line each, nested steps indented under
// a line that ends with ":". Loaded with the parser (parse.ts), when the text
// view is first opened.
import { type Doc, type Expr, type Node } from './doc';
import { routines, rules, scenes } from './state';
import { br, calendarText, convText, deviceText, durationText, personText, placeText, printExpr, printRef, printTarget, q, unitText, whoText } from './text';
import { convOf } from './chat';

/** A message trigger's words as the text view writes how they match. */
export const WORDS_TEXT: Record<string, string> = { contains: 'has the word', starts_with: 'starts with', equals: 'is exactly' };

function printArgs(args: Record<string, Expr> | undefined): string {
  const e = Object.entries(args ?? {});
  return e.length ? `(${e.map(([k, v]) => `${k}: ${printExpr(v)}`).join(', ')})` : '';
}

function printTrigger(tr: Node): string {
  let s: string;
  switch (tr.kind) {
    case 'value_changes':
      s = `${printRef(tr.value)} changes${tr.from ? ` from ${printExpr(tr.from)}` : ''}${tr.to ? ` to ${printExpr(tr.to)}` : ''}`;
      break;
    case 'becomes_true':
      s = printExpr(tr.expr);
      break;
    case 'event':
      s = `event ${printTarget(tr.target)}.${tr.capability}.${tr.event}${printArgs(tr.data)}`;
      break;
    case 'time':
      s = `at ${typeof tr.at === 'string' ? tr.at : printRef(tr.at)}${tr.days?.length ? ` on ${tr.days.join(', ')}` : ''}`;
      break;
    case 'sun': {
      const off = tr.offset as string | undefined;
      s = `${tr.event}${off ? ` ${durationText(off)} ${off.startsWith('-') ? 'before' : 'after'}` : ''}`;
      break;
    }
    case 'presence': {
      const who = Array.isArray(tr.who) ? tr.who.map(personText).join(', ') : String(tr.who);
      const change = String(tr.change ?? 'arrives').replace('_', ' ');
      const which = tr.which === 'first' || tr.which === 'last' ? `the ${tr.which} ${tr.who === 'anyone' ? 'person' : `of ${who}`}` : who;
      s = `${which} ${change} ${placeText(tr.place)}`;
      break;
    }
    case 'system':
      s = `system ${tr.event}${tr.module ? ` ${tr.module}` : ''}${tr.device ? ` ${deviceText(tr.device)}` : ''}`;
      break;
    case 'best_hours':
      s = `${tr.pick} ${tr.hours} hours${tr.in_a_row ? ' in a row' : ''} of ${deviceText(tr.device)}.${tr.capability}.${tr.value}${tr.from ? ` from ${tr.from}` : ''} until ${tr.until}`;
      break;
    case 'webhook':
      s = `webhook ${tr.webhook}`;
      break;
    case 'home_mode':
      s = `home mode changes${tr.from ? ` from ${tr.from}` : ''}${tr.to ? ` to ${tr.to}` : ''}`;
      break;
    case 'message': {
      // [Amy], [Hosts] writes [has the word "good night", "night"] to Home in [Family] [with a picture]; "to Home" left out where the home hears everything.
      const who = (tr.from as string[] | undefined)?.length ? (tr.from as string[]).map(whoText).join(', ') : 'someone';
      const k = tr.words ? Object.keys(WORDS_TEXT).find((x) => Array.isArray(tr.words[x])) : undefined;
      const words = k ? ` ${WORDS_TEXT[k]} ${(tr.words[k] as string[]).map(q).join(', ')}` : '';
      const home = convOf(tr.in)?.hears === 'everything' ? '' : ' to Home';
      const pic = tr.with_picture === true ? ' with a picture' : tr.with_picture === false ? ' without a picture' : '';
      s = `${who} writes${words}${home} in ${convText(tr.in)}${pic}`;
      break;
    }
    case 'calendar':
      s = printCalendar(tr);
      break;
    default:
      s = '?';
  }
  if (tr.for) s += ` for ${typeof tr.for === 'string' ? durationText(tr.for) : printExpr(tr.for)}`;
  return `${s}  #${tr.id}`;
}

/** A calendar trigger's line (rules.md, "The text view"): its calendars, its moment, then its filters. */
function printCalendar(tr: Node): string {
  const strs = (l: string[]) => `(${l.map(q).join(', ')})`;
  const cals = ((tr.calendars as string[] | undefined) ?? []).map(calendarText).join(', ');
  const off = tr.offset as string | undefined;
  const who = tr.person ? ` ${personText(tr.person)}` : '';
  let m: string;
  switch (tr.moment) {
    case 'starts':
    case 'ends':
      m = `${tr.moment}${off ? ` ${durationText(off)} ${off.startsWith('-') ? 'before' : 'after'}` : ''}`;
      break;
    case 'day':
      m = `day ${tr.day ?? 0}${tr.of === 'ends' ? ' of ends' : ''} at ${tr.at}`;
      break;
    case 'changed':
      m = `changed${(tr.fields as string[] | undefined)?.length ? ` (${(tr.fields as string[]).join(', ')})` : ''}`;
      break;
    case 'busy':
    case 'free':
      m = `${tr.moment}${who}${tr.gap ? ` gap ${durationText(tr.gap)}` : ''}`;
      break;
    case 'day_type':
      m = `day type${who}${tr.to ? ` to ${tr.to}` : ''}`;
      break;
    default:
      m = String(tr.moment);
  }
  const f: string[] = [];
  if ((tr.people as string[] | undefined)?.length) f.push(`for (${(tr.people as string[]).map(personText).join(', ')})`);
  if ((tr.tags as string[] | undefined)?.length) f.push(`tags ${strs(tr.tags)}`);
  if (tr.place) f.push(`place ${q(tr.place)}`);
  if (tr.all_day !== undefined) f.push(tr.all_day ? 'all day' : 'timed');
  if (tr.busy !== undefined) f.push(tr.busy ? 'busy only' : 'free only');
  if ((tr.status as string[] | undefined)?.length) f.push(`status (${(tr.status as string[]).join(', ')})`);
  if (tr.words) f.push(`words ${tr.words.match} ${strs(tr.words.words)}`);
  if (tr.skip === 'any_rule') f.push('skip any rule');
  if (tr.skip === 'none') f.push('skip none');
  if (tr.catch_up) f.push(tr.catch_up.policy === 'skip' ? 'catch up skip' : `catch up late${tr.catch_up.within ? ` ${durationText(tr.catch_up.within)}` : ''}`);
  if ((tr.events as string[] | undefined)?.length) f.push(`events ${strs(tr.events)}`);
  return ['calendar', ...(cals ? [cals] : []), m].join(' ') + f.map((x) => `, ${x}`).join('');
}

function textOf(parts: Node[] | undefined): string {
  return q((parts ?? []).map((p) => (p.text !== undefined ? p.text.replace(/[{}]/g, (c: string) => c + c) : `{${printExpr(p.expr)}}`)).join(''));
}

const autoName = (list: Node[], id: string) => br(list.find((x) => x.id === id)?.name ?? id);

/** Buttons as notify and send_message write them: ("Label" -> answer, "Label" -> routine [Name]). */
const buttonsText = (acts: Node[]) => (acts.length ? ` buttons (${acts.map((a) => `${q(a.label)} -> ${a.answer ?? `routine ${autoName(routines.value, a.routine)}`}`).join(', ')})` : '');

/** A step's lines, its note first. */
function printStep(s: Node, ind: string): string[] {
  return [...(s.note ? [`${ind}note ${q(s.note)}`] : []), ...printStepBody(s, ind)];
}

function printStepBody(s: Node, ind: string): string[] {
  const pre = ind + (s.enabled === false ? 'skip ' : '');
  const more = ind + '  ';
  const tail = (x: Node) => `${x.on_timeout === 'stop' ? ', then stop' : ''}`;
  // The steps for when the limit runs out.
  const late = (x: Node) => [
    ...(x.reminder ? [`${ind}reminder after ${durationText(x.reminder.after)}:`, ...block(x.reminder.steps, more)] : []),
    ...(x.timed_out ? [`${ind}timed out:`, ...block(x.timed_out, more)] : []),
  ];
  switch (s.do) {
    case 'command':
      return [
        `${pre}command ${printTarget(s.target)}: ${s.capability}.${s.command}${printArgs(s.args)}${s.wait_for_outcome === false ? ', without waiting' : ''}${s.timeout ? `, at most ${durationText(s.timeout)}` : ''}${s.retry ? `, retry ${s.retry.times} ${s.retry.times === 1 ? 'time' : 'times'} every ${durationText(s.retry.gap)}` : ''}${s.on_failure === 'stop' ? ', stop on failure' : ''}`,
        ...(s.failed ? [`${ind}failed:`, ...block(s.failed, more)] : []),
      ];
    case 'delay':
      return [`${pre}delay ${printExpr(s.for)}`];
    case 'wait_until':
      return [`${pre}wait until ${printExpr(s.expr)}${s.for ? ` for ${durationText(s.for)}` : ''}, at most ${durationText(s.timeout)}${tail(s)}`, ...late(s)];
    case 'wait_for':
      return [`${pre}wait for ${printTrigger(s.trigger).replace(/ {2}#\S+$/, '')}, at most ${durationText(s.timeout)}${tail(s)}`, ...late(s)];
    case 'if': {
      const out: string[] = [];
      (s.branches as Node[]).forEach((b, i) => {
        out.push(`${i ? ind + 'else if' : pre + 'if'} ${printExpr(b.when)}:`);
        out.push(...block(b.then, more));
      });
      if (s.else) out.push(`${ind}else:`, ...block(s.else, more));
      return out;
    }
    case 'repeat': {
      const max = s.max ? `, at most ${s.max}` : '';
      const head = s.count
        ? `repeat ${printExpr(s.count)} times`
        : s.while
          ? `repeat while ${printExpr(s.while)}`
          : s.until
            ? `repeat until ${printExpr(s.until)}`
            : `repeat for each $${s.for_each.as} in ${printExpr(s.for_each.items)}`;
      const all = s.timeout ? `, at most ${durationText(s.timeout)} in all${tail(s)}` : '';
      return [`${pre}${head}${max}${all}:`, ...block(s.steps, more)];
    }
    case 'parallel': {
      const after = s.continue_after ? `, continue after ${s.continue_after}` : '';
      const others = s.others === 'stop' ? ', stop the others' : s.others === 'finish' ? ', let the others finish' : '';
      return [`${pre}parallel${after}${others}:`, ...(s.branches as Node[][]).flatMap((b) => [`${more}branch:`, ...block(b, more + '  ')])];
    }
    case 'set':
      return [`${pre}set $${s.variable} = ${printExpr(s.value)}`];
    case 'run_routine':
      return [`${pre}run routine ${autoName(routines.value, s.routine)}${printArgs(s.args)}${s.wait === false ? ', without waiting' : ''}`];
    case 'apply_scene':
      return [`${pre}apply scene ${autoName(scenes.value, s.scene)}${s.transition ? ` over ${durationText(s.transition)}` : ''}`];
    case 'snapshot':
      return [`${pre}snapshot ${(s.targets as Node[]).map(printTarget).join(', ')} (${(s.capabilities as string[]).join(', ')}) as $${s.into}`];
    case 'restore':
      return [`${pre}restore $${s.from}${s.transition ? ` over ${durationText(s.transition)}` : ''}`];
    case 'notify': {
      const to = Array.isArray(s.to) ? s.to.map(whoText).join(', ') : s.to;
      const acts = (s.actions as Node[]) ?? [];
      return [
        `${pre}notify ${to} ${textOf(s.message)}${s.title ? ` title ${textOf(s.title)}` : ''}${s.importance && s.importance !== 'normal' ? ` ${s.importance === 'high' ? 'important' : 'quiet'}` : ''}${s.picture ? ` picture ${printTarget(s.picture)}` : ''}${buttonsText(acts)}${s.wait ? ` wait ${durationText(s.wait)}` : ''}${s.answer_into ? ` into $${s.answer_into}` : ''}`,
      ];
    }
    case 'send_message': {
      // write in [Family]|reply "text {expr}" [mention …] [reply to trigger|#step] [picture …] [buttons (…)] [quiet] [wait <d>] [into $x] [by into $who] [reply into $words] [answer from …]
      const head = s.to === 'reply' ? 'reply' : `write in ${convText(s.to)}`;
      const mention = s.mention === 'everyone' ? ' mention everyone' : Array.isArray(s.mention) ? ` mention ${(s.mention as string[]).map(whoText).join(', ')}` : '';
      const replyTo = s.reply_to === 'trigger' ? ' reply to trigger' : s.reply_to?.step ? ` reply to #${s.reply_to.step}` : '';
      const from = (s.answer_from as string[] | undefined)?.length ? ` answer from ${(s.answer_from as string[]).map(whoText).join(', ')}` : '';
      return [
        `${pre}${head} ${textOf(s.text)}${mention}${replyTo}${s.picture ? ` picture ${printTarget(s.picture)}` : ''}${buttonsText((s.actions as Node[]) ?? [])}${s.quiet ? ' quiet' : ''}${s.wait ? ` wait ${durationText(s.wait)}` : ''}${s.answer_into ? ` into $${s.answer_into}` : ''}${s.answered_by_into ? ` by into $${s.answered_by_into}` : ''}${s.reply_into ? ` reply into $${s.reply_into}` : ''}${from}${s.on_failure === 'stop' ? ', stop on failure' : ''}`,
        ...(s.failed ? [`${ind}failed:`, ...block(s.failed, more)] : []),
      ];
    }
    case 'say':
      return [
        `${pre}say ${((s.on as Node[]) ?? []).map(printTarget).join(', ')}: ${textOf(s.text)} with ${printTarget(s.voice)}${s.voice_name ? `, voice ${q(s.voice_name)}` : ''}${typeof s.volume === 'number' ? `, volume ${s.volume}` : ''}${s.retry ? `, retry ${s.retry.times} ${s.retry.times === 1 ? 'time' : 'times'} every ${durationText(s.retry.gap)}` : ''}${s.on_failure === 'stop' ? ', stop on failure' : ''}`,
        ...(s.failed ? [`${ind}failed:`, ...block(s.failed, more)] : []),
      ];
    case 'presence':
      return [`${pre}mark ${s.person === 'everyone_home' ? 'everyone at home' : personText(s.person)} ${s.set}`];
    case 'switch_rule':
      return [`${pre}turn rule ${autoName(rules.value, s.rule)} ${s.on ? 'on' : 'off'}`];
    case 'set_home_mode':
      return [`${pre}set home mode ${s.mode}`];
    case 'stop_runs':
      return [`${pre}stop runs of ${s.routine && !s.rule ? `routine ${autoName(routines.value, s.routine)}` : `rule ${autoName(rules.value, s.rule)}`}`];
    case 'ask_ai':
      return [
        `${pre}ask ${printTarget(s.ai)} ${textOf(s.prompt)}${s.max_words ? ` words ${s.max_words}` : ''}${(s.tools as string[] | undefined)?.length ? ` with tools ${(s.tools as string[]).map((d) => deviceText(d)).join(' and ')}` : ''} into $${s.into}${s.timeout ? `, at most ${durationText(s.timeout)}` : ''}${s.on_failure === 'stop' ? ', stop on failure' : ''}`,
        ...(s.failed ? [`${ind}failed:`, ...block(s.failed, more)] : []),
      ];
    case 'web_request': {
      const headers = ((s.headers as Node[] | undefined) ?? []).map((h) => ` header ${q(h.name)} ${textOf(h.value)}`).join('');
      return [
        `${pre}request ${printTarget(s.service)} ${s.method}${s.path ? ` ${textOf(s.path)}` : ''}${headers}${s.body ? ` body ${textOf(s.body)}` : ''}${s.content_type ? ` as ${q(s.content_type)}` : ''}${s.into ? ` into $${s.into}` : ''}${s.timeout ? `, at most ${durationText(s.timeout)}` : ''}${s.on_failure === 'stop' ? ', stop on failure' : ''}`,
        ...(s.failed ? [`${ind}failed:`, ...block(s.failed, more)] : []),
      ];
    }
    case 'stop':
      return [`${pre}stop${s.reason ? ` ${q(s.reason)}` : ''}${s.error ? ' as error' : ''}`];
    default:
      return [`${pre}${s.do}`];
  }
}

function block(steps: Node[] | undefined, ind: string): string[] {
  return (steps ?? []).flatMap((s) => printStep(s, ind));
}

function section(word: string, lines: string[]): string[] {
  const pad = word.padEnd(6);
  return lines.map((l, i) => (i ? '      ' : pad) + l.replace(/^ {6}/, ''));
}

function printVar(word: string, v: Node): string {
  return `${word} $${v.name}: ${v.type}${v.unit ? ` ${unitText(v.unit)}` : ''}${v.initial ? ` = ${printExpr(v.initial)}` : ''}${v.title ? ` ${q(v.title)}` : ''}`;
}

export function printDoc(d: Doc): string {
  const out: string[] = [];
  const mode = d.mode as Node | undefined;
  const modeText = mode && (d.type !== 'rule' || mode.kind !== 'ignore') ? `  mode ${mode.kind}${mode.max ? ` ${mode.max}` : ''}` : '';
  if (d.type === 'recipe') return printDoc(d.rule as Doc);
  out.push(`${d.type} ${q(d.name)}${modeText}${d.cooldown ? `  once every ${durationText(d.cooldown)}` : ''}${d.quiet_hours === 'ignore' ? '  not quiet' : ''}${d.enabled === false ? '  off' : ''}`);
  if (d.description) out.push(`about ${q(d.description as string)}`);
  for (const v of (d.parameters as Node[]) ?? []) out.push(printVar('param', v));
  for (const v of (d.variables as Node[]) ?? []) out.push(printVar('var', v));
  if (d.type === 'rule') {
    out.push(...section('when', ((d.when as Node[]) ?? []).map(printTrigger)));
    if (d.if) out.push(...section('if', [printExpr(d.if)]));
    out.push(...section('then', block(d.then, '      ')));
  } else if (d.type === 'routine') out.push(...section('steps', block(d.steps, '      ')));
  else if (d.type === 'scene') out.push(...section('set', ((d.settings as Node[]) ?? []).map((x) => `${printTarget(x.target)}: ${x.capability}.${x.command}${printArgs(x.args)}`)));
  return out.join('\n') + '\n';
}
