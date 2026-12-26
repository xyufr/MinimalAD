//! Portable mode: nothing is installed, and all data stays in a `data` folder next to the program.

use std::io;
use std::path::{Path, PathBuf};

use minimalad_core::paths::DATA_DIR_VARIABLE;

/// An empty file with this name next to the program turns portable mode on. The portable ZIP contains it.
pub const MARKER_FILE: &str = "portable.txt";

pub fn is_portable(line: &crate::CommandLine, program: &Path) -> bool {
    line.portable || program.with_file_name(MARKER_FILE).is_file()
}

/// Creates the data folder and checks that it can be written.
fn prepare(program: &Path) -> io::Result<PathBuf> {
    let data = program.with_file_name("data");
    std::fs::create_dir_all(&data)?;
    let probe = data.join(format!(".write-test-{}", std::process::id()));
    std::fs::write(&probe, b"")?;
    std::fs::remove_file(&probe)?;
    Ok(data)
}

/// Sends all data of this process, and of those it starts, to the folder next to `program`. Call it first in `main`,
/// before anything reads a path. Fails when the folder is read-only, for example on a CD.
pub fn activate_portable(program: &Path) -> io::Result<PathBuf> {
    let data = prepare(program)?;
    // SAFETY: on Windows this is safe at any time, as its documentation says. Other systems are not supported.
    unsafe { std::env::set_var(DATA_DIR_VARIABLE, &data) };
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CommandLine;
    use crate::test_support::TestDir;

    #[test]
    fn keeps_data_next_to_the_program() {
        let dir = TestDir::new();
        let program = dir.path().join("MinimalAD.exe");
        let line = CommandLine::default();
        assert!(!is_portable(&line, &program));
        assert!(is_portable(&CommandLine { portable: true, ..line.clone() }, &program));
        std::fs::write(dir.path().join(MARKER_FILE), "").unwrap();
        assert!(is_portable(&line, &program));
        // `activate_portable` is not called: the variable would change under the other tests.
        assert_eq!(prepare(&program).unwrap(), dir.path().join("data"));
        assert_eq!(std::fs::read_dir(dir.path().join("data")).unwrap().count(), 0);
        std::fs::remove_dir(dir.path().join("data")).unwrap();
        std::fs::write(dir.path().join("data"), "a file is in the way").unwrap();
        assert!(prepare(&program).is_err());
    }
}
