//! Tells the log about every question to a driver or the firmware before it is asked. When one of them stops the whole
//! PC, the last line names it.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// `off` leaves out the graphics card and all temperatures, for PCs whose drivers cannot stand the questions. `stuck`
/// acts like a driver that never answers when asked for a temperature.
pub const SENSORS_VARIABLE: &str = "MINIMALAD_SENSORS";
/// Later readings are only worth a line when they are slow.
const REPORTED: u32 = 5;
const SLOW: Duration = Duration::from_millis(500);

static REPORTER: OnceLock<fn(&str)> = OnceLock::new();

/// `report` has to be done with the text when it returns. It is called on the threads that ask.
pub fn set_reporter(report: fn(&str)) {
    let _ = REPORTER.set(report);
}

pub(crate) fn report(text: &str) {
    if let Some(report) = REPORTER.get() {
        report(text);
    }
}

fn is_set_to(value: &str) -> bool {
    static SETTING: OnceLock<Option<String>> = OnceLock::new();
    let setting = SETTING.get_or_init(|| std::env::var(SENSORS_VARIABLE).ok());
    setting.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(value))
}

pub(crate) fn sensors_allowed() -> bool {
    !is_set_to("off")
}

pub(crate) fn acts_stuck() -> bool {
    is_set_to("stuck")
}

/// One kind of question.
pub(crate) struct Trace {
    name: &'static str,
    asked: u32,
}

impl Trace {
    pub const fn new(name: &'static str) -> Self {
        Self { name, asked: 0 }
    }

    pub fn ask<T>(&mut self, question: impl FnOnce() -> T) -> T {
        let Some(report) = REPORTER.get() else { return question() };
        let reported = self.asked < REPORTED;
        self.asked = self.asked.saturating_add(1);
        if reported {
            report(&format!("query {}: {}", self.asked, self.name));
        }
        let begun = Instant::now();
        let answer = question();
        let time = begun.elapsed();
        if reported || time >= SLOW {
            report(&format!("answer {}: {}, {} ms", self.asked, self.name, time.as_millis()));
        }
        answer
    }
}
