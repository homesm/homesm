//! Whether HomeSM starts when this person signs in to Windows: one value under the person's own
//! `Run` key, which needs no administrator and which Windows lists in its settings and in the
//! Task Manager under "Startup apps".

use std::path::Path;

/// The command that starts this HomeSM at sign-in: this program, with the options it was started
/// with, and no browser. A file or folder named from where it was started is named in full,
/// since Windows starts it somewhere else.
pub fn command(program: &Path, args: &[String]) -> String {
    let mut line = quoted(&program.display().to_string());
    for arg in ["core", super::TRAY] {
        line.push(' ');
        line.push_str(arg);
    }
    for arg in args {
        let path = Path::new(arg);
        let whole = (path.is_relative() && path.exists())
            .then(|| std::path::absolute(path).ok())
            .flatten();
        line.push(' ');
        line.push_str(&quoted(
            &whole.map_or_else(|| arg.clone(), |p| p.display().to_string()),
        ));
    }
    line
}

/// One word of a Windows command line as the program it starts reads it back: in quotes where it
/// has a space or is empty, a quote in it and the backslashes before one escaped.
fn quoted(word: &str) -> String {
    if !word.is_empty() && !word.contains([' ', '\t', '"']) {
        return word.to_owned();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in word.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

/// Whether Windows' own switch for a startup app is on. Its value is 12 bytes, and the first is
/// odd when the person turned the app off there; without a value it is on.
fn allowed(switch: Option<&[u8]>) -> bool {
    switch
        .and_then(|bytes| bytes.first())
        .is_none_or(|first| first % 2 == 0)
}

#[cfg(windows)]
pub use windows::Autostart;

#[cfg(windows)]
mod windows {
    use std::path::Path;

    use winsafe::{HKEY, RegistryValue, SysResult, co};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const SWITCHES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const NAME: &str = "HomeSM";

    /// The start of this HomeSM at sign-in.
    #[derive(Debug, Clone)]
    pub struct Autostart {
        command: String,
    }

    impl Autostart {
        pub fn new(program: &Path, args: &[String]) -> Self {
            Self {
                command: super::command(program, args),
            }
        }

        /// Whether Windows starts this HomeSM at sign-in: another copy of it, in another folder,
        /// does not count.
        pub fn is_on(&self) -> bool {
            let ours = matches!(value(RUN), Some(RegistryValue::Sz(command)) if command == self.command);
            let switch = match value(SWITCHES) {
                Some(RegistryValue::Binary(bytes)) => Some(bytes),
                _ => None,
            };
            ours && super::allowed(switch.as_deref())
        }

        /// Turns it on or off. On also undoes Windows' own switch, else nothing would start.
        pub fn set(&self, on: bool) -> SysResult<()> {
            if on {
                let command = RegistryValue::Sz(self.command.clone());
                HKEY::CURRENT_USER.RegSetKeyValue(Some(RUN), Some(NAME), command)?;
            } else {
                forget(RUN)?;
            }
            forget(SWITCHES)
        }
    }

    fn value(key: &str) -> Option<RegistryValue> {
        HKEY::CURRENT_USER
            .RegGetValue(Some(key), Some(NAME), co::RRF::RT_ANY)
            .ok()
    }

    fn forget(key: &str) -> SysResult<()> {
        let gone = HKEY::CURRENT_USER
            .RegOpenKeyEx(Some(key), co::REG_OPTION::default(), co::KEY::SET_VALUE)
            .and_then(|key| key.RegDeleteValue(Some(NAME)));
        match gone {
            Err(co::ERROR::FILE_NOT_FOUND) => Ok(()),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_of_the_command_line() {
        for (word, written) in [
            (r"C:\HomeSM\homesm.exe", r"C:\HomeSM\homesm.exe"),
            (r"C:\My home\homesm.exe", r#""C:\My home\homesm.exe""#),
            (r"D:\my home\", r#""D:\my home\\""#),
            (r#"a "b" c"#, r#""a \"b\" c""#),
            (r#"a\"b"#, r#""a\\\"b""#),
            ("", r#""""#),
        ] {
            assert_eq!(quoted(word), written);
        }
    }

    #[test]
    fn the_command_keeps_the_options() {
        let args = ["--listen", "0.0.0.0:8080"].map(str::to_owned);
        assert_eq!(
            command(Path::new("/opt/home sm/homesm.exe"), &args),
            r#""/opt/home sm/homesm.exe" core --tray --listen 0.0.0.0:8080"#
        );
        // A folder that is there is named in full (`src`, in this crate's folder).
        let args = ["--data", "src"].map(str::to_owned);
        let line = command(Path::new("homesm.exe"), &args);
        let whole = std::path::absolute("src").unwrap().display().to_string();
        assert!(line.contains(&whole), "{line}");
    }

    #[test]
    fn windows_own_switch() {
        assert!(allowed(None));
        assert!(allowed(Some(&[2, 0, 0, 0])));
        assert!(!allowed(Some(&[3, 0, 0, 0])));
    }
}
