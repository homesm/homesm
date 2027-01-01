//! Running one program: never through a shell, the program by its absolute
//! path and each argument as it is, a value put into an argument only where
//! the command says (`{input}`); no standard input, an environment of a
//! known path and language, within a time limit (the program is killed
//! when it passes) and an output limit (what comes after it is read and
//! dropped).

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// The longest a command may run, and the most output kept.
pub const MAX_TIME_S: u64 = 300;
pub const MAX_OUTPUT: usize = 64 * 1024;
/// What is kept of the error output, for why a run failed.
const MAX_ERRORS: usize = 2 * 1024;
/// The longest a program's path and an argument, and how many arguments.
pub const MAX_PATH: usize = 512;
pub const MAX_ARG: usize = 1024;
pub const MAX_ARGS: usize = 32;
/// The longest input a rule gives.
pub const MAX_INPUT: usize = 1000;

/// A program with its arguments, as the admin wrote them.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Line {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// What a run gave.
#[derive(Debug, Clone, PartialEq)]
pub struct Ran {
    /// The exit code; none when it was killed or ended by a signal.
    pub code: Option<i32>,
    pub output: String,
    /// Its error output, shortened, for why it failed.
    pub errors: String,
    /// Output past the limit was dropped.
    pub cut: bool,
    pub timed_out: bool,
    pub millis: u64,
}

impl Ran {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }
}

/// Reads a program line as the admin writes it: the program and its
/// arguments separated by spaces, an argument with spaces in double
/// quotes (`"a b"`, `\"` for a quote inside). Nothing else is special:
/// no variables, no globs, no pipes, as nothing goes through a shell.
pub fn parse_line(s: &str) -> Result<Line, String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    let mut it = s.trim().chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted && it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c if c.is_control() => return Err("a line break or a control character".into()),
            c => cur.push(c),
        }
    }
    if quoted {
        return Err("a quote is not closed".into());
    }
    if any || !cur.is_empty() {
        words.push(cur);
    }
    let mut w = words.into_iter();
    let program = w.next().ok_or("the program is missing")?;
    let line = Line {
        program,
        args: w.collect(),
    };
    check(&line)?;
    Ok(line)
}

/// A line written back as `parse_line` reads it.
pub fn line_text(l: &Line) -> String {
    std::iter::once(&l.program)
        .chain(l.args.iter())
        .map(|a| {
            if a.is_empty() || a.contains([' ', '"', '\t']) {
                format!("\"{}\"", a.replace('"', "\\\""))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn check(l: &Line) -> Result<(), String> {
    if !Path::new(&l.program).is_absolute() {
        return Err("the program by its full path, such as /usr/bin/wakeonlan".into());
    }
    if l.program.len() > MAX_PATH || l.args.len() > MAX_ARGS || l.args.iter().any(|a| a.len() > MAX_ARG) {
        return Err(format!(
            "at most {MAX_ARGS} arguments of {MAX_ARG} characters, a program's path of {MAX_PATH}"
        ));
    }
    Ok(())
}

/// The arguments with `{input}` put in, where the line has it.
pub fn with_input(l: &Line, input: &str) -> Vec<String> {
    l.args.iter().map(|a| a.replace("{input}", input)).collect()
}

/// Whether a line takes an input.
pub fn takes_input(l: &Line) -> bool {
    l.args.iter().any(|a| a.contains("{input}"))
}

async fn read_some(mut r: impl AsyncRead + Unpin, max: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let mut cut = false;
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = max.saturating_sub(out.len());
                out.extend_from_slice(&buf[..n.min(room)]);
                cut |= n > room;
            }
        }
    }
    (out, cut)
}

/// Runs a line with its arguments in `dir`, at most `time` long, keeping
/// at most `max_output` bytes of what it writes.
pub async fn run(
    l: &Line,
    args: &[String],
    dir: &Path,
    time: Duration,
    max_output: usize,
) -> Result<Ran, String> {
    check(l)?;
    let started = std::time::Instant::now();
    let mut cmd = Command::new(&l.program);
    cmd.args(args)
        .current_dir(dir)
        .env_clear()
        .env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        )
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{} cannot be started: {e}", l.program))?;
    let out = child.stdout.take();
    let err = child.stderr.take();
    let reading = async {
        let o = async {
            match out {
                Some(o) => read_some(o, max_output).await,
                None => (Vec::new(), false),
            }
        };
        let e = async {
            match err {
                Some(e) => read_some(e, MAX_ERRORS).await,
                None => (Vec::new(), false),
            }
        };
        let ((o, cut), (e, _)) = tokio::join!(o, e);
        let status = child.wait().await;
        (o, cut, e, status)
    };
    let ran = tokio::time::timeout(time, reading).await;
    let millis = started.elapsed().as_millis() as u64;
    match ran {
        Ok((o, cut, e, status)) => Ok(Ran {
            code: status.ok().and_then(|s| s.code()),
            output: String::from_utf8_lossy(&o).into_owned(),
            errors: String::from_utf8_lossy(&e).trim().to_owned(),
            cut,
            timed_out: false,
            millis,
        }),
        // Dropping the child kills it (kill_on_drop).
        Err(_) => Ok(Ran {
            code: None,
            output: String::new(),
            errors: String::new(),
            cut: false,
            timed_out: true,
            millis,
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn lines_are_read_without_a_shell() {
        let l = parse_line(r#"/usr/bin/wakeonlan -i 192.168.1.255 "aa bb" "say \"hi\"" {input}"#).unwrap();
        assert_eq!(l.program, "/usr/bin/wakeonlan");
        assert_eq!(l.args, ["-i", "192.168.1.255", "aa bb", "say \"hi\"", "{input}"]);
        assert_eq!(parse_line(&line_text(&l)).unwrap(), l);
        // Nothing a shell would do: $HOME, ; and | are text.
        let l = parse_line("/bin/echo $HOME; rm -rf / | x").unwrap();
        assert_eq!(l.args, ["$HOME;", "rm", "-rf", "/", "|", "x"]);
        assert!(parse_line("echo hi").is_err());
        assert!(parse_line("/bin/echo \"open").is_err());
        assert!(parse_line("").is_err());
        assert_eq!(
            with_input(&parse_line("/bin/echo a{input}b").unwrap(), "; ls"),
            ["a; lsb"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_is_bounded() {
        let dir = std::env::temp_dir();
        let echo = parse_line("/bin/echo").unwrap();
        let r = run(
            &echo,
            &["one two".into(), "$PATH".into()],
            &dir,
            Duration::from_secs(5),
            100,
        )
        .await
        .unwrap();
        assert!(r.ok());
        assert_eq!(r.output, "one two $PATH\n");
        // Output past its limit is dropped.
        let r = run(&echo, &["x".repeat(500)], &dir, Duration::from_secs(5), 10)
            .await
            .unwrap();
        assert_eq!(r.output.len(), 10);
        assert!(r.cut);
        // Past its time it is killed.
        let sleep = parse_line("/bin/sleep 5").unwrap();
        let r = run(&sleep, &sleep.args, &dir, Duration::from_millis(200), 100)
            .await
            .unwrap();
        assert!(r.timed_out && !r.ok());
        assert!(r.millis < 2000);
        // A failure says so with its code.
        let f = parse_line("/bin/false").unwrap();
        let r = run(&f, &[], &dir, Duration::from_secs(5), 100).await.unwrap();
        assert_eq!(r.code, Some(1));
        assert!(
            run(
                &parse_line("/no/such/program").unwrap(),
                &[],
                &dir,
                Duration::from_secs(1),
                10
            )
            .await
            .is_err()
        );
    }
}
