//! Reads the parts of a Task Scheduler definition that matter at startup. The definitions come from Windows, which
//! always writes plain XML, so a small reader is enough.

use minimalad_core::time::{Calendar, Ticks};
use windows::Win32::Foundation::SYSTEMTIME;

windows::core::link!("kernel32.dll" "system" fn TzSpecificLocalTimeToSystemTime(zone: *const core::ffi::c_void, local: *const SYSTEMTIME, universal: *mut SYSTEMTIME) -> i32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TaskAction {
    Program {
        path: String,
        arguments: String,
    },
    /// A COM class instead of a program.
    Class(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StartupTask {
    pub at_boot: bool,
    /// Whether at least one logon or boot trigger is on; the task itself has its own switch.
    pub enabled: bool,
    pub actions: Vec<TaskAction>,
}

/// `Ok(None)` when the task does not start at logon or boot.
pub(crate) fn parse_task(xml: &str, now: Ticks) -> Result<Option<StartupTask>, &'static str> {
    let root = Element::parse(xml)?;
    let triggers: Vec<&Element> = root
        .child("Triggers")
        .iter()
        .flat_map(|t| &t.children)
        .filter(|t| matches!(t.name.as_str(), "LogonTrigger" | "BootTrigger"))
        .collect();
    if triggers.is_empty() {
        return Ok(None);
    }
    let active: Vec<&Element> = triggers.iter().copied().filter(|t| is_active(t, now)).collect();
    // A task with both kinds is listed under boot, because that comes first.
    let at_boot = if active.is_empty() { &triggers } else { &active }.iter().any(|t| t.name == "BootTrigger");
    let actions = root.child("Actions").into_iter().flat_map(|a| &a.children).filter_map(|action| {
        let text = |name| action.child(name).map(|e| e.text.trim().to_owned()).unwrap_or_default();
        match action.name.as_str() {
            "Exec" => Some(TaskAction::Program { path: text("Command"), arguments: text("Arguments") }),
            "ComHandler" => Some(TaskAction::Class(text("ClassId"))),
            _ => None,
        }
    });
    Ok(Some(StartupTask { at_boot, enabled: !active.is_empty(), actions: actions.collect() }))
}

fn is_active(trigger: &Element, now: Ticks) -> bool {
    let text = |name| trigger.child(name).map(|e| e.text.trim());
    if matches!(text("Enabled"), Some("false" | "0")) {
        return false;
    }
    text("EndBoundary").and_then(parse_local_time).is_none_or(|end| end > now)
}

/// ISO 8601. Without an offset, it is the time of this PC.
fn parse_local_time(text: &str) -> Option<Ticks> {
    let text = if text.len() == 10 { format!("{text}T00:00:00") } else { text.to_owned() };
    let time = Ticks::parse_iso(&text)?;
    if text.get(19..)?.contains(['Z', 'z', '+', '-']) {
        return Some(time);
    }
    let c = time.calendar();
    let local = SYSTEMTIME {
        wYear: c.year as u16,
        wMonth: c.month as u16,
        wDay: c.day as u16,
        wHour: c.hour as u16,
        wMinute: c.minute as u16,
        wSecond: c.second as u16,
        ..Default::default()
    };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: without a zone, this means the one of this PC. Both times live until the call returns.
    if unsafe { TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut utc) } == 0 {
        // Out of the range that Windows can convert, where a few hours do not matter.
        return Some(time);
    }
    Some(Ticks::from_calendar(Calendar {
        year: utc.wYear.into(),
        month: utc.wMonth.into(),
        day: utc.wDay.into(),
        hour: utc.wHour.into(),
        minute: utc.wMinute.into(),
        second: utc.wSecond.into(),
        fraction: c.fraction,
    }))
}

#[derive(Debug, Default)]
struct Element {
    /// Without a prefix.
    name: String,
    text: String,
    children: Vec<Element>,
}

impl Element {
    fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    fn parse(xml: &str) -> Result<Element, &'static str> {
        const ENDS_EARLY: &str = "The definition of the task ends early.";
        let mut open = vec![Element::default()];
        let mut rest = xml;
        while let Some(at) = rest.find('<') {
            let current = open.last_mut().ok_or(ENDS_EARLY)?;
            push_text(&mut current.text, &rest[..at]);
            rest = &rest[at..];
            let mut skip = |start: &str, end: &str| {
                let inner = rest.strip_prefix(start)?;
                let (inner, after) = inner.split_once(end)?;
                rest = after;
                Some(inner)
            };
            if skip("<!--", "-->").is_some() || skip("<?", "?>").is_some() {
                continue;
            }
            if let Some(text) = skip("<![CDATA[", "]]>") {
                current.text.push_str(text);
                continue;
            }
            if skip("<!", ">").is_some() {
                continue;
            }
            if let Some(name) = skip("</", ">") {
                let element = open.pop().ok_or(ENDS_EARLY)?;
                if element.name != local_name(name.trim()) {
                    return Err("The definition of the task has mixed up elements.");
                }
                open.last_mut().ok_or(ENDS_EARLY)?.children.push(element);
                continue;
            }
            let end = tag_end(rest).ok_or(ENDS_EARLY)?;
            let tag = &rest[1..end];
            rest = &rest[end + 1..];
            let (tag, is_empty) = tag.strip_suffix('/').map_or((tag, false), |t| (t, true));
            let name = tag.split(char::is_whitespace).next().unwrap_or_default();
            let element = Element { name: local_name(name).to_owned(), ..Default::default() };
            if is_empty { current.children.push(element) } else { open.push(element) }
        }
        match <[Element; 1]>::try_from(open) {
            Ok([mut document]) if document.children.len() == 1 => Ok(document.children.remove(0)),
            _ => Err(ENDS_EARLY),
        }
    }
}

fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

/// The end of a tag. Values in quotes may contain the same character.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    tag.char_indices().find_map(|(i, c)| {
        match (quote, c) {
            (None, '>') => return Some(i),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            _ => {}
        }
        None
    })
}

/// Adds text with `&lt;` and the like replaced.
fn push_text(target: &mut String, text: &str) {
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        target.push_str(before);
        let decoded = after.split_once(';').and_then(|(name, after)| {
            let c = match name {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let hex = number.strip_prefix('x').map(|n| u32::from_str_radix(n, 16));
                    char::from_u32(hex.unwrap_or_else(|| number.parse()).ok()?)?
                }
            };
            Some((c, after))
        });
        match decoded {
            Some((c, after)) => {
                target.push(c);
                rest = after;
            }
            None => {
                target.push('&');
                rest = after;
            }
        }
    }
    target.push_str(rest);
}
