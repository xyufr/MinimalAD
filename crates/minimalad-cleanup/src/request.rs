use windows::core::GUID;

use crate::cleaner::Action;
use crate::model::CleanupCategory;

/// What the elevated helper is asked to do. It takes category names only and never a path, so it cannot be used to
/// delete anything else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupRequest {
    pub action: Action,
    /// Names the pipe for the results.
    channel: u128,
    pub categories: Vec<CleanupCategory>,
}

impl CleanupRequest {
    pub const ARGUMENT: &'static str = "--system-cleanup";

    pub fn new(action: Action, categories: Vec<CleanupCategory>) -> windows::core::Result<Self> {
        Ok(Self { action, channel: GUID::new()?.to_u128(), categories })
    }

    pub fn pipe_name(&self) -> String {
        format!(r"\\.\pipe\MinimalAD.Cleanup.{:032x}", self.channel)
    }

    pub fn to_arguments(&self) -> [String; 4] {
        let action = match self.action {
            Action::Scan => "scan",
            Action::Clean => "clean",
        };
        let categories: Vec<_> = self.categories.iter().map(|c| c.id()).collect();
        [Self::ARGUMENT.into(), action.into(), format!("{:032x}", self.channel), categories.join(",")]
    }

    /// `None` for anything that [`Self::to_arguments`] would not write for categories of the whole PC.
    pub fn from_arguments<S: AsRef<str>>(args: &[S]) -> Option<Self> {
        let [argument, action, channel, names] = args else { return None };
        if argument.as_ref() != Self::ARGUMENT {
            return None;
        }
        let action = match action.as_ref() {
            "scan" => Action::Scan,
            "clean" => Action::Clean,
            _ => return None,
        };
        let channel = channel.as_ref();
        if channel.len() != 32 || !channel.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut categories = Vec::new();
        for name in names.as_ref().split(',') {
            let category = CleanupCategory::from_id(name)?;
            if !category.needs_admin() || categories.contains(&category) {
                return None;
            }
            categories.push(category);
        }
        Some(Self { action, channel: u128::from_str_radix(channel, 16).ok()?, categories })
    }
}
