//! Works out which file a startup command runs.

use minimalad_win32::shell::expand_environment;

use crate::files::{file_name, full_path, has_extension, is_fully_qualified};

const SCRIPTS: [&str; 8] = ["bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf"];
const SCRIPT_HOSTS: [&str; 6] = ["cmd.exe", "powershell.exe", "pwsh.exe", "wscript.exe", "cscript.exe", "mshta.exe"];
const LIBRARY_HOSTS: [&str; 2] = ["rundll32.exe", "regsvr32.exe"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupTarget {
    /// Full path, whether or not the file exists; `None` when the command does not name one.
    pub file_path: Option<String>,
    /// The command line itself holds the code or names it in a way that is not understood.
    pub runs_command: bool,
}

impl StartupTarget {
    pub fn file(path: Option<String>) -> Self {
        Self { file_path: path, runs_command: false }
    }

    fn command(path: String) -> Self {
        Self { file_path: Some(path), runs_command: true }
    }
}

pub struct StartupCommand<'a> {
    /// Whether a full path is an existing file.
    pub file_exists: &'a dyn Fn(&str) -> bool,
    /// Finds a program given by name only, as Windows would; `None` when there is none.
    pub find_on_path: &'a dyn Fn(&str) -> Option<String>,
}

impl StartupCommand<'_> {
    /// Resolves a command line as stored in a Run key.
    pub fn resolve(&self, command: &str) -> StartupTarget {
        let command = expand_environment(command);
        let (program, arguments) = self.split(&command);
        self.resolve_parts(program, arguments)
    }

    /// Resolves a program whose arguments are stored separately, as in shortcuts and tasks.
    pub fn resolve_parts(&self, program: &str, arguments: &str) -> StartupTarget {
        let program = expand_environment(program);
        let Some(path) = self.locate(program.trim().trim_matches('"')) else { return StartupTarget::file(None) };
        let name = file_name(&path);
        let arguments = expand_environment(arguments);
        let is_one_of = |names: &[&str]| names.iter().any(|n| n.eq_ignore_ascii_case(name));
        if is_one_of(&SCRIPT_HOSTS) {
            // Only a script given by its full path is certain; anything else is left for the user to read.
            return StartupTarget::command(match scripts(&arguments)[..] {
                [script] if is_fully_qualified(script) => match normalize(script) {
                    Some(script) => script,
                    None => return StartupTarget { file_path: None, runs_command: true },
                },
                _ => path,
            });
        }
        if is_one_of(&LIBRARY_HOSTS) {
            return match self.find_library(&arguments) {
                Some(library) => StartupTarget::file(Some(library)),
                None => StartupTarget::command(path),
            };
        }
        StartupTarget::file(Some(path))
    }

    /// Separates the program from its arguments. An unquoted path with spaces is ambiguous, so like Windows this takes
    /// the shortest part that is an existing file.
    pub fn split<'t>(&self, command: &'t str) -> (&'t str, &'t str) {
        let command = command.trim();
        if let Some(rest) = command.strip_prefix('"') {
            return rest.split_once('"').map_or((rest, ""), |(program, arguments)| (program, arguments.trim()));
        }
        let ends = command.match_indices(' ').map(|(i, _)| i).chain([command.len()]);
        for end in ends {
            let candidate = &command[..end];
            if is_fully_qualified(candidate)
                && !is_network_path(candidate)
                && ((self.file_exists)(candidate)
                    || !has_extension(candidate) && (self.file_exists)(&format!("{candidate}.exe")))
            {
                return (candidate, command[end..].trim());
            }
        }
        // Nothing exists: go by the file extension, so a missing program still shows its path.
        let end = program_end(command).or_else(|| command.find(' ')).unwrap_or(command.len());
        (&command[..end], command[end..].trim())
    }

    fn locate(&self, program: &str) -> Option<String> {
        if program.is_empty() {
            return None;
        }
        if is_network_path(program) {
            return Some(program.into());
        }
        if is_fully_qualified(program) {
            let path = normalize(program)?;
            let with_extension = format!("{path}.exe");
            let is_short = !has_extension(&path) && !(self.file_exists)(&path) && (self.file_exists)(&with_extension);
            return Some(if is_short { with_extension } else { path });
        }
        // A relative path depends on a working folder that is not known here.
        if program.contains(['\\', '/', ':']) { None } else { (self.find_on_path)(program) }
    }

    /// The library in "rundll32 library,function" or "regsvr32 /s library".
    fn find_library(&self, arguments: &str) -> Option<String> {
        let mut arguments = arguments.trim();
        while arguments.starts_with(['/', '-']) {
            arguments = arguments[arguments.find(' ')?..].trim_start();
        }
        let library = if let Some(rest) = arguments.strip_prefix('"') {
            let quoted = rest.split_once('"').map_or(rest, |(quoted, _)| quoted);
            // The quotes may include the function name.
            quoted.rsplit_once(',').map_or(quoted, |(library, _)| library)
        } else {
            let end = arguments.find(',').or_else(|| arguments.find(' ')).unwrap_or(arguments.len());
            &arguments[..end]
        }
        .trim();
        // Rejects tricks such as "javascript:...", which are code and not a file.
        if library.is_empty() || library.contains(':') && !is_fully_qualified(library) {
            return None;
        }
        if has_extension(library) { self.locate(library) } else { self.locate(&format!("{library}.dll")) }
    }
}

/// Whether a text begins with one of the extensions, and how long that is. The text starts after the dot.
fn extension_end(text: &str, extensions: impl IntoIterator<Item = &'static str>) -> Option<usize> {
    let mut extensions = extensions.into_iter();
    extensions.find_map(|e| {
        let found = text.get(..e.len())?.eq_ignore_ascii_case(e);
        (found && text[e.len()..].chars().next().is_none_or(char::is_whitespace)).then_some(e.len())
    })
}

/// The end of the first word that ends like a program.
fn program_end(command: &str) -> Option<usize> {
    let programs = ["exe", "com", "scr", "pif", "hta", "msc", "lnk"].into_iter().chain(SCRIPTS);
    let mut dots = command.match_indices('.').map(|(i, _)| i).filter(|i| *i > 0);
    dots.find_map(|dot| extension_end(&command[dot + 1..], programs.clone()).map(|length| dot + 1 + length))
}

/// All scripts that a command line names, with or without quotes.
fn scripts(arguments: &str) -> Vec<&str> {
    let is_script = |word: &str| {
        word.rsplit_once('.').is_some_and(|(name, extension)| {
            !name.is_empty() && SCRIPTS.into_iter().chain(["hta"]).any(|e| e.eq_ignore_ascii_case(extension))
        })
    };
    let mut found = Vec::new();
    let mut rest = arguments;
    while let Some(first) = rest.chars().next() {
        if first == '"' {
            let quoted = rest[1..].split_once('"').map(|(quoted, _)| quoted).filter(|q| is_script(q));
            found.extend(quoted);
            // Without a script in the quotes, there may still be one among the words.
            rest = &rest[1 + quoted.map_or(0, |q| q.len() + 1)..];
        } else if first.is_whitespace() {
            rest = &rest[first.len_utf8()..];
        } else {
            let word = &rest[..rest.find(|c: char| c == '"' || c.is_whitespace()).unwrap_or(rest.len())];
            found.extend(Some(word).filter(|w| is_script(w)));
            rest = &rest[word.len()..];
        }
    }
    found
}

/// True for a path on another computer. Opening one could stall the scan and would sign in to that computer.
pub fn is_network_path(path: &str) -> bool {
    let path = path.replace('/', "\\");
    if path.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\UNC\")) {
        return true;
    }
    path.starts_with(r"\\") && !path.starts_with(r"\\?\") && !path.starts_with(r"\\.\")
}

fn normalize(path: &str) -> Option<String> {
    if is_network_path(path) { Some(path.into()) } else { full_path(path) }
}
