//! The words of the icon's menu and of its messages, in HomeSM's languages
//! (`crates/homesm-words/words`), by the language Windows shows.

homesm_words::words! {
    pub struct Words: "tray." {
        open,
        autostart,
        close,
        /// Asked once, at the first start.
        ask,
        not_started,
        ended,
        /// Before the log's path.
        log,
    }
}

/// The words for the language Windows shows this person: the one they chose, else the one
/// Windows was installed in.
#[cfg(windows)]
pub fn of_windows() -> Words {
    use winsafe::{HKEY, RegistryValue, co};
    let first = |key: &str, name: &str| match HKEY::CURRENT_USER.RegGetValue(
        Some(key),
        Some(name),
        co::RRF::RT_ANY,
    ) {
        Ok(RegistryValue::MultiSz(all)) => all.into_iter().find(|l| !l.is_empty()),
        _ => None,
    };
    let language = first(r"Control Panel\Desktop", "PreferredUILanguages")
        .or_else(|| first(r"Control Panel\Desktop\MuiCached", "MachinePreferredUILanguages"));
    Words::of(&language.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_windows_shows() {
        assert_eq!(Words::of("de-AT").close, "HomeSM beenden");
        assert_eq!(Words::of("fr-FR").open, "Ouvrir HomeSM");
        assert_eq!(Words::of("nb-NO").open, "Åpne HomeSM");
        assert_eq!(Words::of("zh-CN").open, "打开 HomeSM");
        assert_eq!(Words::of("is-IS").open, "Open HomeSM");
        assert_eq!(Words::of("").open, "Open HomeSM");
    }

    /// A menu's entry is one line, and Windows would underline the letter after an "&"; the
    /// question also says why one would want it, and where it is changed later.
    #[test]
    fn every_language_has_every_text() {
        let english = Words::of("en");
        for l in homesm_words::LANGUAGES {
            let w = Words::of(l);
            assert!(l == "en" || w.ask != english.ask, "{l}");
            for entry in [w.open, w.autostart, w.close] {
                assert!(!entry.is_empty() && !entry.contains(['\n', '&']), "{l}: {entry}");
            }
            assert_eq!(w.ask.split("\n\n").count(), 3, "{l}: {}", w.ask);
            for said in [w.open, w.close, w.ask, w.not_started, w.ended] {
                assert!(said.contains("HomeSM"), "{l}: {said}");
            }
            assert!(w.log.ends_with([':', '：']), "{l}: {}", w.log);
        }
    }
}
