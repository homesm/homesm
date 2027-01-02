// Chat in the rights of a group of people and of a person (`Rights.chat`;
// docs/contracts/api.md, "Groups of people"), shown
// only while chat is on in the home:
// - its level: full (starts conversations and is added to them), invited
//   (takes part where someone added them, and starts none but a direct one
//   with an administrator of the home) or none. Left out, a ready-made group
//   has what the core assumes for it (shown as such); any other group and a
//   person's own rights then set nothing, and an empty object sets nothing on
//   a ready-made group too. Among a person's groups and their own the widest
//   counts, so a person's chat is stopped by taking them out of the groups
//   that give it, or by setting those to none.
// - "May write with": the groups whose people they may be in a conversation
//   with. A limit that any setter imposes, the lists added together; empty,
//   only the home's administrators; a removed group in it is shown as such.
//   Everyone who has chat may start a direct conversation with an
//   administrator of the home, whatever it says. The page says it in words
//   ("Children may write with Hosts, Inner circle and Young ones, and with the
//   home's administrators").
// Not in chat's own part: it is read with the rights editor.
import type { Group, Rights } from '../api/types';
import { Button, SelectField, SwitchRow } from '../kit/kit';
import { system } from '../state/system';
import { list } from '../text/format';
import { t } from '../text/t';
import { groupName, groups } from './groups';

type ChatRights = NonNullable<Rights['chat']>;
type Level = NonNullable<ChatRights['level']>;
type Preset = NonNullable<Group['preset']>;
export const LEVELS: Level[] = ['full', 'invited', 'none'];
/** The groups a `with` names at most, as the contract holds it. */
export const WITH_MAX = 32;

/** What the core assumes for a ready-made group while nothing is written; `with` by the groups' presets. */
export const PRESET_CHAT: Record<Preset, { level: Level; with?: Preset[] }> = {
  hosts: { level: 'full' },
  inner_circle: { level: 'full' },
  young_ones: { level: 'full', with: ['hosts', 'inner_circle', 'young_ones'] },
  guests: { level: 'invited' },
};

/** A group's or a person's chat rights as they hold: their own, or a ready-made group's default when left out. */
export function chatOf(rights: Rights | undefined, preset?: Preset, known: Group[] = groups.value ?? []): ChatRights | undefined {
  if (rights?.chat) return rights.chat;
  const d = preset ? PRESET_CHAT[preset] : undefined;
  if (!d) return undefined;
  return { level: d.level, ...(d.with ? { with: d.with.flatMap((p) => known.find((g) => g.preset === p)?.id ?? []) } : {}) };
}

/** The level's name. */
export const levelName = (l: Level) => t(`rights.chat.level_${l}`);

/** Whom the people of a `with` may write with, in words; a removed group is said as such. */
export function withWords(withs: string[], who: string, known: Group[] = groups.value ?? []): string {
  const names = withs.map((id) => {
    const g = known.find((x) => x.id === id);
    return g ? groupName(g) : t('rights.chat.removed_group');
  });
  return names.length ? t('rights.chat.with_words', { who, groups: list(names) }) : t('rights.chat.with_admins_only', { who });
}

/** The chat row of the rights editor: the level and "May write with". `preset`: a ready-made group's. */
export function ChatRightsRow({ rights, onChange, group, preset, name }: { rights: Rights; onChange: (r: Rights) => void; group?: boolean; preset?: Preset; name?: string }) {
  if (!system.value?.chat) return null;
  const own = rights.chat;
  const held = chatOf(rights, preset);
  const all = groups.value ?? [];
  // '' : left out (a ready-made group's default, or nothing set); 'unset': a ready-made group that sets nothing.
  const value = own === undefined ? '' : (own.level ?? (preset ? 'unset' : ''));
  const put = (next: ChatRights | undefined) => {
    const r: Rights = { ...rights };
    // An object with nothing in it sets nothing; only on a ready-made group does it differ from leaving it out.
    if (next && (Object.keys(next).length || preset)) r.chat = next;
    else delete r.chat;
    onChange(r);
  };
  const setLevel = (v: string) => {
    if (v === '') return put(preset ? undefined : own?.with !== undefined ? { with: own.with } : undefined);
    // From a ready-made group's default a level keeps the default's list; "Sets nothing" sets nothing more than what was its own.
    const { level: _, ...rest } = own ?? (preset && v !== 'unset' ? (held ?? {}) : {});
    void _;
    put(v === 'unset' ? rest : { ...rest, level: v as Level });
  };
  const withs = (own ?? (preset ? held : undefined))?.with;
  const setWith = (w: string[] | undefined) => {
    const base: ChatRights = own ?? (preset && held ? { ...(held.level ? { level: held.level } : {}) } : {});
    const { with: _, ...rest } = base;
    void _;
    put(w === undefined ? rest : { ...rest, with: w.slice(0, WITH_MAX) });
  };
  const who = preset === 'young_ones' ? t('rights.chat.children') : group ? t('rights.chat.people_of', { group: name ?? '' }) : (name ?? t('rights.chat.this_person'));
  const removed = (withs ?? []).filter((id) => !all.some((g) => g.id === id));
  const options = [
    { value: '', label: preset && PRESET_CHAT[preset] ? t('rights.chat.ready', { level: levelName(PRESET_CHAT[preset].level) }) : t('rights.chat.sets_nothing') },
    ...(preset ? [{ value: 'unset', label: t('rights.chat.sets_nothing') }] : []),
    ...LEVELS.map((l) => ({ value: l, label: levelName(l) })),
  ];
  return (
    <fieldset class="stack-sm">
      <legend>{t('rights.chat.title')}</legend>
      <SelectField label={t('rights.chat.level')} hint={held?.level ? t(`rights.chat.level_${held.level}.hint`) : t('rights.chat.sets_nothing_hint')} value={value} onValue={setLevel} options={options} />
      <p class="small muted">{t('rights.chat.stop_hint')}</p>
      <SwitchRow label={t('rights.chat.with_limit')} hint={t('rights.chat.with_hint')} checked={withs !== undefined} onChange={(v) => setWith(v ? (withs ?? []) : undefined)} />
      {withs !== undefined && (
        <div class="stack-sm">
          {all.map((g) => (
            <SwitchRow
              key={g.id}
              label={t('rights.chat.with_group', { group: groupName(g) })}
              checked={withs.includes(g.id)}
              disabled={!withs.includes(g.id) && withs.length >= WITH_MAX}
              onChange={(v) => setWith(v ? [...withs, g.id] : withs.filter((x) => x !== g.id))}
            />
          ))}
          {removed.map((id) => (
            <div class="row" key={id}>
              <span class="row-text">
                <span class="row-title attention">{t('rights.chat.removed_group')}</span>
              </span>
              <Button size="sm" onClick={() => setWith(withs.filter((x) => x !== id))}>
                {t('common.remove')}
              </Button>
            </div>
          ))}
          <p class="small" role="status">
            {withWords(withs, who, all)}
          </p>
        </div>
      )}
    </fieldset>
  );
}
