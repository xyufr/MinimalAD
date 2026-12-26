//! Command line options, shared by all commands.

use std::path::PathBuf;
use std::time::Duration;

use crate::Failure;

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub exe: Option<PathBuf>,
    pub args: String,
    pub raw_args: bool,
    pub pid: Option<u32>,
    pub seconds: u32,
    pub warmup: u32,
    pub interval: Duration,
    pub runs: u32,
    pub timeout: Duration,
    pub min_size: i32,
    pub json: Option<PathBuf>,
    pub markdown: Option<PathBuf>,
    pub append: bool,
    /// Copied into the data folder of the program before every start.
    pub data: Option<PathBuf>,
    pub name: Option<String>,
    pub label: Option<String>,
    pub files: Vec<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            exe: None,
            args: String::new(),
            raw_args: false,
            pid: None,
            seconds: 30,
            warmup: 5,
            interval: Duration::from_secs(1),
            runs: 10,
            timeout: Duration::from_secs(30),
            min_size: 100,
            json: None,
            markdown: None,
            append: false,
            data: None,
            name: None,
            label: None,
            files: Vec::new(),
        }
    }
}

impl Options {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, Failure> {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(name) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("{name} needs a value."));
            match name.as_str() {
                "--exe" => options.exe = Some(value()?.into()),
                "--args" => options.args = value()?,
                "--raw-args" => options.raw_args = true,
                "--pid" => options.pid = Some(number(&name, &value()?, 1, u32::MAX)?),
                "--seconds" => options.seconds = number(&name, &value()?, 1, 7 * 24 * 3600)?,
                "--warmup" => options.warmup = number(&name, &value()?, 0, 3600)?,
                "--interval-ms" => {
                    options.interval = Duration::from_millis(number(&name, &value()?, 100, 3_600_000)?.into());
                }
                "--runs" => options.runs = number(&name, &value()?, 1, 1000)?,
                "--timeout" => options.timeout = Duration::from_secs(number(&name, &value()?, 1, 600)?.into()),
                "--min-size" => options.min_size = number(&name, &value()?, 1, 10_000)? as i32,
                "--json" => options.json = Some(value()?.into()),
                "--markdown" => options.markdown = Some(value()?.into()),
                "--data" => options.data = Some(value()?.into()),
                "--append" => options.append = true,
                "--name" => options.name = Some(value()?),
                "--label" => options.label = Some(value()?),
                _ if name.starts_with("--") => return Err(format!("Unknown option {name}.").into()),
                _ => options.files.push(name.into()),
            }
        }
        Ok(options)
    }
}

fn number(name: &str, text: &str, min: u32, max: u32) -> Result<u32, Failure> {
    match text.parse() {
        Ok(value) if (min..=max).contains(&value) => Ok(value),
        _ => Err(format!("{name} needs a number from {min} to {max}.").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &[&str]) -> Result<Options, Failure> {
        Options::parse(text.iter().map(|t| (*t).to_owned()))
    }

    #[test]
    fn reads_options() {
        let options = parse(&["--exe", "a.exe", "--args", "--minimized -x", "--seconds", "5", "one.json"]).unwrap();
        assert_eq!(options.args, "--minimized -x");
        assert_eq!((options.seconds, options.files.len()), (5, 1));
        for bad in [&["--seconds"][..], &["--seconds", "0"], &["--runs", "x"], &["--unknown"]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
