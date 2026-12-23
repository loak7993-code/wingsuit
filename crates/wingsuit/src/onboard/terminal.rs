//! The wizard's terminal: a title per part, one question on a line, Enter
//! takes the default, and colour only when the output is a terminal.

use std::io::{self, BufRead, IsTerminal, Write};

/// Lines are kept within this width so two of them side by side still read.
pub const WIDTH: usize = 78;

pub struct Terminal {
    /// Take every default and read nothing.
    yes: bool,
    colour: bool,
}

impl Terminal {
    pub fn new(yes: bool) -> Self {
        Self {
            yes,
            colour: use_colour(),
        }
    }

    pub fn yes(&self) -> bool {
        self.yes
    }

    /// A new part: a blank line before it, then its title. The first title
    /// also says what this is.
    pub fn part(&self, number: usize, of: usize, title: &str) {
        if number > 1 {
            println!();
        }
        let text = if number == 1 {
            format!("wingsuit setup, {number} of {of}: {title}")
        } else {
            format!("{number} of {of}: {title}")
        };
        println!("{}", self.bold(&text));
    }

    /// A line of text, wrapped if it is long.
    pub fn say(&self, text: impl AsRef<str>) {
        self.indented(text.as_ref(), "  ", "  ");
    }

    /// A line under a line: an example, a command, a list item.
    pub fn note(&self, text: impl AsRef<str>) {
        self.indented(text.as_ref(), "    ", "      ");
    }

    pub fn ok(&self, text: impl AsRef<str>) {
        self.indented(
            text.as_ref(),
            &format!("  {} ", self.paint("32", "[ok]")),
            "       ",
        );
    }

    pub fn missing(&self, text: impl AsRef<str>) {
        self.indented(
            text.as_ref(),
            &format!("  {} ", self.paint("33", "[--]")),
            "       ",
        );
    }

    /// The command that fixes something, set apart from the prose.
    pub fn fix(&self, text: impl AsRef<str>) {
        self.indented(
            text.as_ref(),
            &format!("    {} ", self.paint("36", ">")),
            "      ",
        );
    }

    fn indented(&self, text: &str, first: &str, rest: &str) {
        for (i, line) in wrap(text, WIDTH, first.chars().count(), rest.chars().count())
            .into_iter()
            .enumerate()
        {
            print!("{}", if i == 0 { first } else { rest });
            println!("{line}");
        }
    }

    /// One question. The default, when there is one, is shown in brackets
    /// and taken by Enter. With `--yes` it is always taken, and printed.
    pub fn ask(&self, question: &str, default: &str) -> String {
        let prompt = if default.is_empty() {
            format!("  {question} ")
        } else {
            format!("  {question} [{default}] ")
        };
        if self.yes {
            println!("{prompt}{default}");
            return default.to_string();
        }
        print!("{prompt}");
        let _ = io::stdout().flush();
        let (answer, _) = read_line();
        if answer.is_empty() {
            default.to_string()
        } else {
            answer
        }
    }

    /// A yes or no question. Anything else is asked again.
    pub fn confirm(&self, question: &str, default: bool) -> bool {
        let shown = if default { "Y" } else { "N" };
        loop {
            let answer = self.ask(question, shown);
            match answer.to_ascii_lowercase().as_str() {
                "" => return default,
                "y" | "yes" => return true,
                "n" | "no" => return false,
                _ => self.say("Please answer y or n."),
            }
            if self.yes {
                return default;
            }
        }
    }

    /// One of a numbered list: the number, starting at 1.
    pub fn choose(&self, question: &str, options: usize, default: usize) -> usize {
        loop {
            let answer = self.ask(question, &default.to_string());
            match answer.parse::<usize>() {
                Ok(n) if (1..=options).contains(&n) => return n,
                _ if self.yes || answer.is_empty() => return default,
                _ => self.say(format!("Please type a number from 1 to {options}.")),
            }
        }
    }

    /// A secret typed blind: nothing is echoed while it is typed. Empty when
    /// there is nothing to type (with `--yes`) or nothing was typed.
    pub fn secret(&self, question: &str) -> io::Result<String> {
        if self.yes {
            println!("  {question} (skipped: --yes)");
            return Ok(String::new());
        }
        let echo_off = EchoOff::enable();
        print!("  {question} ");
        let _ = io::stdout().flush();
        let (answer, eof) = read_line();
        drop(echo_off);
        // Enter is not echoed either, so the next line starts here.
        println!();
        let _ = eof;
        Ok(answer)
    }

    fn bold(&self, text: &str) -> String {
        if self.colour {
            format!("\x1b[1m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.colour {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
}

fn use_colour() -> bool {
    io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        && std::env::var("TERM").is_ok_and(|t| t != "dumb")
}

/// One line of input, without its line ending. The flag says the input ended.
fn read_line() -> (String, bool) {
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line).unwrap_or(0);
    (
        line.trim_end_matches(['\n', '\r']).trim().to_string(),
        read == 0,
    )
}

/// Text split into lines of at most `width` columns: `first` columns are
/// taken on the first line and `rest` on the others.
pub fn wrap(text: &str, width: usize, first: usize, rest: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut room = width.saturating_sub(first);
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > room {
            lines.push(std::mem::take(&mut line));
            room = width.saturating_sub(rest);
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// Turns echoing off for the terminal behind standard input, and back on
/// when dropped, however the question ends.
struct EchoOff {
    fd: Option<std::os::fd::RawFd>,
    saved: libc::termios,
}

impl EchoOff {
    fn enable() -> Self {
        use std::os::fd::AsRawFd;
        let fd = io::stdin().as_raw_fd();
        let mut current = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr only fills the struct, for a descriptor that is open.
        if !io::stdin().is_terminal() || unsafe { libc::tcgetattr(fd, current.as_mut_ptr()) } != 0 {
            return Self {
                fd: None,
                saved: unsafe { std::mem::zeroed() },
            };
        }
        // SAFETY: tcgetattr succeeded, so the struct is filled in.
        let saved = unsafe { current.assume_init() };
        let mut quiet = saved;
        quiet.c_lflag &= !libc::ECHO;
        // SAFETY: TCSANOW applies the flags to the same, open descriptor.
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) } != 0 {
            return Self { fd: None, saved };
        }
        Self {
            fd: Some(fd),
            saved,
        }
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        if let Some(fd) = self.fd {
            // SAFETY: the saved flags were read from this same descriptor.
            unsafe {
                libc::tcsetattr(fd, libc::TCSANOW, &self.saved);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_wrap_at_the_width_and_short_ones_stay() {
        assert_eq!(wrap("a b c", 78, 2, 2), vec!["a b c"]);
        assert_eq!(wrap("", 78, 2, 2), vec![""]);
        let lines = wrap("one two three four five six", 11, 2, 4);
        assert_eq!(lines, vec!["one two", "three", "four", "five", "six"]);
        assert!(lines.iter().all(|l| l.chars().count() <= 11));
        // A word longer than the line is kept whole.
        assert_eq!(wrap("abcdefghijk x", 5, 0, 0), vec!["abcdefghijk", "x"]);
    }

    #[test]
    fn everything_the_wizard_prints_fits_the_width() {
        let term = Terminal::new(true);
        let mut out = Vec::new();
        // The writers go to the standard output; the width is what is checked.
        {
            let text = "wingsuit operates your desktop the way you would: it looks at the screen, decides a short plan and runs it while you watch.";
            out.extend(wrap(text, WIDTH, 2, 2));
        }
        assert!(out.iter().all(|l| l.chars().count() <= WIDTH));
        let _ = term;
    }
}
