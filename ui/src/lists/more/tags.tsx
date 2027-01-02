// "#garden" typed into a list's add field, read as a tag while More options
// are on (lists/shop/AddField.tsx), and its chip: small, as the add field
// is also on the home screen's list card.
import { Icon } from '../../kit/icons';
import { moreOptions } from '../../state/menu';
import { t } from '../../text/t';

/** "#garden" in what is typed: the tags, and the text without them. Only while More options are on. */
export function readTags(text: string, kept: boolean): { text: string; tags: string[] } {
  if (kept || !moreOptions.value) return { text, tags: [] };
  const tags: string[] = [];
  const rest = text.replace(/(^|\s)#([^\s#]{1,32})(?=\s|$)/gu, (_, before: string, tag: string) => {
    if (!tags.some((g) => g.toLocaleLowerCase() === tag.toLocaleLowerCase())) tags.push(tag);
    return before;
  });
  const clean = rest.replace(/\s+/g, ' ').trim();
  return clean ? { text: clean, tags: tags.slice(0, 10) } : { text, tags: [] };
}

/** The tags read, as chips the person can drop (the words stay in the text). */
export function TagChips({ tags, onDrop }: { tags: string[]; onDrop: () => void }) {
  if (!tags.length) return null;
  return (
    <span class="shop-chip">
      <span class="visually-hidden">{t('lmore.tags')}</span>
      {tags.map((g) => `#${g}`).join(' ')}
      <button type="button" class="shop-chip-x" aria-label={t('lmore.tags_keep')} title={t('lmore.tags_keep')} onClick={onDrop}>
        <Icon name="x" size={14} />
      </button>
    </span>
  );
}

