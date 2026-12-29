//! Turning an `Exec` value into programs and arguments.
//!
//! No shell is involved. Besides the double quotes of the specification, the
//! parts of shell quoting that real entries rely on are understood, as GLib
//! does: single quotes, quotes inside an argument, and a backslash outside
//! quotes (Wine writes its paths that way).

use std::{ffi::OsString, path::PathBuf};

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ExecError {
    #[error("the command line is empty")]
    Empty,
    #[error("a quote in the command line is never closed")]
    UnclosedQuote,
    #[error("`%{0}` is not a known field code")]
    UnknownFieldCode(char),
    #[error("the program name contains `=` or a field code")]
    InvalidProgram,
    #[error("the application does not open files")]
    TakesNoFiles,
    #[error("the application only opens local files")]
    OnlyLocalFiles,
    #[error("the field codes stand for more than {MAX_FIELD_BYTES} bytes")]
    TooLong,
}

/// For all field codes of a command line but those for files. Linux takes no
/// argument that is longer; an entry that repeats its name could fill the
/// memory.
const MAX_FIELD_BYTES: usize = 128 * 1024;

/// Something to open with an application. File paths should be absolute: a
/// relative one that starts with `-` would be read as an option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    File(PathBuf),
    Url(String),
}

/// A program and its arguments, ready to be started without a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub program: OsString,
    pub args: Vec<OsString>,
}

/// What `%c`, `%i` and `%k` stand for.
pub(crate) struct Fields<'a> {
    pub name: &'a str,
    pub icon: Option<&'a str>,
    pub path: OsString,
}

/// The characters the specification wants quoted.
const RESERVED: &[char] = &[
    ' ', '\t', '\n', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')',
    '`',
];

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Text(String),
    Code(char),
}

/// One argument, before its field codes are expanded.
#[derive(Debug, Default, PartialEq, Eq)]
struct Argument {
    parts: Vec<Part>,
    quoted: bool,
}

impl Argument {
    fn push(&mut self, char: char) {
        match self.parts.last_mut() {
            Some(Part::Text(text)) => text.push(char),
            _ => self.parts.push(Part::Text(char.into())),
        }
    }

    /// The code, if there is nothing else in the argument.
    fn only_code(&self) -> Option<char> {
        match self.parts[..] {
            [Part::Code(code)] => Some(code),
            _ => None,
        }
    }

    /// Where a file may be put. Not into the middle of quoted text or next to
    /// characters a shell would act on: that is usually a script for `sh -c`,
    /// and a file name would become part of it.
    fn file_code(&self) -> Option<char> {
        let is_script = |part: &Part| matches!(part, Part::Text(text) if text.contains(RESERVED));
        if self.only_code().is_none() && (self.quoted || self.parts.iter().any(is_script)) {
            return None;
        }
        self.parts.iter().find_map(|part| match part {
            Part::Code(code @ ('f' | 'F' | 'u' | 'U')) => Some(*code),
            _ => None,
        })
    }
}

pub(crate) fn command_lines(
    exec: &str,
    fields: &Fields<'_>,
    targets: &[Target],
) -> Result<Vec<CommandLine>, ExecError> {
    let arguments = split(exec)?;
    // Otherwise an opened file, or the next argument, would be the program.
    if let Some(program) = arguments.first()
        && program
            .parts
            .iter()
            .any(|part| matches!(part, Part::Code(_)))
    {
        return Err(ExecError::InvalidProgram);
    }
    // Only one file code is allowed; any further one is left empty.
    let file_code = arguments
        .iter()
        .enumerate()
        .find_map(|(index, argument)| Some((index, argument.file_code()?)));
    if targets.is_empty() {
        return Ok(vec![expand(&arguments, fields, None, &[])?]);
    }
    let Some((index, code)) = file_code else {
        return Err(ExecError::TakesNoFiles);
    };
    let values = targets
        .iter()
        .map(|target| match target {
            Target::File(path) => Ok(OsString::from(path)),
            Target::Url(url) if matches!(code, 'u' | 'U') => Ok(OsString::from(url)),
            Target::Url(_) => Err(ExecError::OnlyLocalFiles),
        })
        .collect::<Result<Vec<_>, _>>()?;
    // A list can only become several arguments if it is an argument itself.
    let takes_all =
        matches!(code, 'F' | 'U') && arguments.get(index).and_then(Argument::only_code).is_some();
    let runs = if takes_all { values.len() } else { 1 };
    values
        .chunks(runs)
        .map(|values| expand(&arguments, fields, Some(index), values))
        .collect()
}

/// The first word of an `Exec` value, with the same quotes, escapes and
/// field codes understood as the rest of it. `None` when the value has no
/// word, or when the word holds a field code or `=` and so is not a program
/// that [`command_lines`] would start.
pub(crate) fn first_word(exec: &str) -> Option<String> {
    let argument = split(exec).ok()?.into_iter().next()?;
    let mut program = String::new();
    for part in &argument.parts {
        match part {
            Part::Text(text) => program.push_str(text),
            Part::Code(_) => return None,
        }
    }
    (!program.is_empty() && !program.contains('=')).then_some(program)
}

/// `files` go to the argument at `file_index`.
fn expand(
    arguments: &[Argument],
    fields: &Fields<'_>,
    file_index: Option<usize>,
    files: &[OsString],
) -> Result<CommandLine, ExecError> {
    let mut expanded = Vec::new();
    let mut room = MAX_FIELD_BYTES;
    let mut take = |length: usize| {
        room = room.checked_sub(length).ok_or(ExecError::TooLong)?;
        Ok(())
    };
    for (index, argument) in arguments.iter().enumerate() {
        let mut files = if file_index == Some(index) {
            files
        } else {
            &[]
        };
        match argument.only_code() {
            Some('i') => {
                if let Some(icon) = fields.icon {
                    take(icon.len())?;
                    expanded.extend(["--icon".into(), icon.into()]);
                }
                continue;
            }
            Some('f' | 'F' | 'u' | 'U') => {
                expanded.extend_from_slice(files);
                continue;
            }
            _ => {}
        }
        let mut value = OsString::new();
        let mut has_code = false;
        for part in &argument.parts {
            let code = match part {
                Part::Text(text) => {
                    value.push(text);
                    continue;
                }
                Part::Code(code) => code,
            };
            has_code = true;
            match code {
                'f' | 'F' | 'u' | 'U' => {
                    if let Some((file, rest)) = files.split_first() {
                        value.push(file);
                        files = rest;
                    }
                }
                'c' => {
                    take(fields.name.len())?;
                    value.push(fields.name);
                }
                'k' => {
                    take(fields.path.len())?;
                    value.push(&fields.path);
                }
                // The deprecated codes, and `%i` where it is not allowed.
                _ => {}
            }
        }
        // A written "" is a real argument; a code that gave nothing is not.
        if !(has_code && value.is_empty()) {
            expanded.push(value);
        }
    }
    let mut expanded = expanded.into_iter();
    let program = expanded
        .next()
        .filter(|program| !program.is_empty())
        .ok_or(ExecError::Empty)?;
    if program.as_encoded_bytes().contains(&b'=') {
        return Err(ExecError::InvalidProgram);
    }
    Ok(CommandLine {
        program,
        args: expanded.collect(),
    })
}

fn split(exec: &str) -> Result<Vec<Argument>, ExecError> {
    let mut arguments = Vec::new();
    let mut current: Option<Argument> = None;
    let mut quote = None;
    let mut chars = exec.chars().peekable();
    while let Some(char) = chars.next() {
        if quote.is_none() && matches!(char, ' ' | '\t' | '\n') {
            arguments.extend(current.take());
            continue;
        }
        let argument = current.get_or_insert_default();
        match (char, quote) {
            ('"' | '\'', None) => {
                quote = Some(char);
                argument.quoted = true;
            }
            (_, Some(open)) if char == open => quote = None,
            ('\\', None) => argument.push(chars.next().unwrap_or('\\')),
            // Inside double quotes only these four can be escaped.
            ('\\', Some('"')) => {
                let escaped = chars.next_if(|next| matches!(next, '"' | '`' | '$' | '\\'));
                argument.push(escaped.unwrap_or('\\'));
            }
            ('%', _) => match chars.next_if(|next| *next == '%' || next.is_ascii_alphabetic()) {
                Some(
                    code @ ('f' | 'F' | 'u' | 'U' | 'i' | 'c' | 'k' | 'd' | 'D' | 'n' | 'N' | 'v'
                    | 'm'),
                ) => argument.parts.push(Part::Code(code)),
                Some(code) if code != '%' => return Err(ExecError::UnknownFieldCode(code)),
                // `%%`, or a `%` that does not start a code, as in `%20`.
                _ => argument.push('%'),
            },
            _ => argument.push(char),
        }
    }
    if quote.is_some() {
        return Err(ExecError::UnclosedQuote);
    }
    arguments.extend(current);
    Ok(arguments)
}

#[cfg(test)]
mod tests;
