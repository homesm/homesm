// The choice of a language before anyone is signed in: the first run and the
// sign-in.
import { Icon } from '../kit/icons';
import { SelectField } from '../kit/kit';
import { languageChoices } from '../text/format';
import { lang, setLanguage, t } from '../text/t';

export function LanguagePicker() {
  return (
    <SelectField
      label={
        <span class="cluster">
          <Icon name="globe" size={16} />
          {t('settings.language')}
        </span>
      }
      value={lang.value}
      onValue={(v) => void setLanguage(v, true)}
      options={languageChoices()}
    />
  );
}
