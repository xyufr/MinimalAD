//! Startup program inventory and switches.
//!
//! [`read`] lists what Windows starts at sign-in or boot and changes nothing. Files on other computers are not
//! opened, and signatures are checked without going online. [`set_enabled`] turns one item on or off the way Task
//! Manager and Task Scheduler do; the item itself is never removed.

mod autostart;
mod command;
mod files;
mod inventory;
mod model;
mod shortcut;
mod signature;
mod switch;
mod tasks;
mod xml;

pub use autostart::{Autostart, disable_for_all_users};
pub use command::{StartupCommand, StartupTarget, is_network_path};
pub use inventory::{is_in_temp_folder, parse_approval, read};
pub use model::{
    SignatureState, StartupItem, StartupNotes, StartupReadError, StartupReport, StartupSource, StartupState,
    StartupView,
};
pub use shortcut::{OpenLocation, open_location};
pub use signature::check as check_signature;
pub use switch::{StartupSwitch, StartupSwitchKind, StartupSwitchResult, run_helper, set_enabled};

#[cfg(test)]
mod tests;
