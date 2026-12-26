//! What the windows of this crate have in common: frame, headings, lists and translated errors.

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_installer::{PathProblem, SetupError, Step};
use minimalad_toolkit::widgets::{BODY, SMALL, TITLE};
use minimalad_toolkit::window::{Kind, TITLE_BAR, WindowOptions};
use minimalad_toolkit::{Color, Rect, Size, TextStyle, Ui, icons, rect};

pub const MARGIN: f32 = 24.0;
pub const BUTTONS: f32 = 32.0;

pub fn window_options(title: &str, height: f32) -> WindowOptions {
    let size = Size { w: 640.0, h: height };
    WindowOptions {
        title: title.into(),
        kind: Kind::App,
        size,
        min_size: size,
        resizable: false,
        backdrop: true,
        ..WindowOptions::default()
    }
}

/// Draws the title bar. Returns the space for the content and the one for the buttons at the bottom.
pub fn frame(ui: &mut Ui<'_>, title: &str) -> (Rect, Rect) {
    let c = ui.colors;
    let mut area = ui.bounds();
    let mut bar = area.cut_top(TITLE_BAR);
    ui.drag_area(bar);
    let names = [t("ShellMinimize"), t("ShellMaximize"), t("ShellClose")];
    let buttons = ui.caption_buttons(rect(bar.x, bar.y, bar.w, 34.0), names, false);
    bar.cut_right(buttons + 8.0);
    bar.cut_left(MARGIN);
    let logo = bar.cut_left(24.0).centered(24.0, 24.0);
    ui.logo(logo);
    bar.cut_left(10.0);
    ui.label(bar, title, TextStyle::size(14.0).weight(600), c.text);
    let mut area = area.inset_xy(MARGIN, 0.0);
    area.cut_top(8.0);
    area.cut_bottom(MARGIN);
    let buttons = area.cut_bottom(BUTTONS);
    area.cut_bottom(16.0);
    (area, buttons)
}

#[derive(Clone, Copy)]
pub enum Tone {
    Good,
    Bad,
    Neutral,
}

/// Round icon with a title and a text next to it. Cuts its room from `area`.
pub fn heading(ui: &mut Ui<'_>, area: &mut Rect, tone: Tone, icon: &'static str, title: &str, text: &str) {
    let c = ui.colors;
    let (fill, color) = match tone {
        Tone::Good => (c.ok, c.ok_text),
        Tone::Bad => (c.danger.fade(0.15), c.danger_text),
        Tone::Neutral => (c.selected, c.selected_text),
    };
    let style = TextStyle::size(20.0).weight(600).wrapped();
    let width = area.w - 64.0;
    let title_height = ui.measure(title, &style, width).h;
    let text_height = if text.is_empty() { 0.0 } else { ui.measure(text, &BODY.wrapped(), width).h + 4.0 };
    let mut place = area.cut_top((title_height + text_height).max(48.0));
    let circle = place.cut_left(64.0);
    let circle = rect(circle.x, circle.y, 48.0, 48.0);
    ui.scene.ellipse(circle, fill, None);
    ui.icon(circle, icon, 22.0, color);
    if text.is_empty() {
        place = place.centered(place.w, title_height);
    }
    ui.paragraph(place.cut_top(title_height), title, style, c.text);
    place.cut_top(4.0);
    ui.paragraph(place, text, BODY, c.text_secondary);
}

/// The result in the middle of the window, for pages that have nothing else to say.
pub fn success(ui: &mut Ui<'_>, area: Rect, title: &str, text: &str) {
    let c = ui.colors;
    let width = area.w - 48.0;
    let height = ui.measure(text, &BODY.wrapped(), width).h;
    let mut place = area.centered(width, 64.0 + 18.0 + 30.0 + 6.0 + height);
    let circle = place.cut_top(64.0).centered(64.0, 64.0);
    ui.scene.ellipse(circle, c.ok, None);
    ui.icon(circle, icons::COMPLETED, 30.0, c.ok_text);
    place.cut_top(18.0);
    ui.label(place.cut_top(30.0), title, TextStyle::size(20.0).weight(600).center(), c.text);
    place.cut_top(6.0);
    ui.paragraph(place, text, BODY.center(), c.text_secondary);
}

/// A card with a title and one line per item, scrolling when there are many.
pub fn list(ui: &mut Ui<'_>, area: Rect, title: &str, items: &[String]) {
    let c = ui.colors;
    // As high as its lines, at most the whole area.
    let width = area.w - 2.0 * 16.0 - 24.0;
    let lines: f32 = items.iter().map(|item| ui.measure(item, &BODY.wrapped(), width).h.max(18.0) + 6.0).sum();
    let area = Rect { h: (2.0 * 16.0 + 20.0 + 8.0 + lines + 2.0).min(area.h), ..area };
    let mut inside = ui.card(area, 16.0);
    ui.label(inside.cut_top(20.0), title, TITLE, c.text);
    inside.cut_top(8.0);
    ui.scroll("list", inside, |ui, place| {
        let mut y = place.y;
        for item in items {
            ui.icon(rect(place.x, y, 16.0, 18.0), icons::WARNING, 12.0, c.warn_text);
            y += ui.paragraph(rect(place.x + 24.0, y, place.w - 24.0, 0.0), item, BODY, c.text_secondary) + 6.0;
        }
        y - place.y
    });
}

/// Icon and text in one color, for the state of something. Returns the height.
pub fn status_line(ui: &mut Ui<'_>, area: Rect, icon: &'static str, text: &str, color: Color) -> f32 {
    ui.icon(rect(area.x, area.y, 16.0, 17.0), icon, 13.0, color);
    ui.paragraph(rect(area.x + 22.0, area.y, area.w - 22.0, 0.0), text, SMALL, color).max(17.0)
}

pub fn size_text(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1_048_576.0;
    if megabytes >= 1024.0 { tf!("SetupGigabytesFmt", megabytes / 1024.0) } else { tf!("SetupMegabytesFmt", megabytes) }
}

pub fn step_text(step: Step) -> &'static str {
    t(match step {
        Step::Check => "SetupStepCheck",
        Step::StopService => "SetupStepStopService",
        Step::CopyFiles => "SetupStepCopyFiles",
        Step::MigrateSettings => "SetupStepMigrate",
        Step::Signatures => "SetupStepSignatures",
        Step::RegisterService => "SetupStepRegisterService",
        Step::StartService => "SetupStepStartService",
        Step::Register => "SetupStepRegister",
        Step::CleanUp => "SetupStepCleanUp",
    })
}

pub fn problem_text(problem: PathProblem) -> &'static str {
    t(match problem {
        PathProblem::NotAbsolute => "SetupPathNotAbsolute",
        PathProblem::InvalidName => "SetupPathInvalidName",
        PathProblem::TooLong => "SetupPathTooLong",
        PathProblem::DriveRoot => "SetupPathDriveRoot",
        PathProblem::SystemFolder => "SetupPathSystemFolder",
        PathProblem::NotFixedDrive => "SetupPathNotFixedDrive",
        PathProblem::Link => "SetupPathLink",
        PathProblem::NotEmpty => "SetupPathNotEmpty",
        PathProblem::UserWritable => "SetupPathUserWritable",
        PathProblem::Unreadable => "SetupPathUnreadable",
    })
}

/// What went wrong, in the language of the user. Only messages of Windows and of the installer stay as they are.
pub fn error_text(error: &SetupError) -> String {
    match error {
        SetupError::NotElevated => t("SetupErrRights").into(),
        SetupError::Declined => t("ShellAdminDeclined").into(),
        SetupError::Cancelled => t("SetupErrCancelled").into(),
        SetupError::InvalidFolder(problem) => problem_text(*problem).into(),
        SetupError::NewerInstalled(version) => tf!("SetupErrNewerFmt", version),
        SetupError::Failed { step: Step::Check, message, .. } => message.clone(),
        SetupError::Failed { step, message, .. } => tf!("SetupErrStepFmt", step_text(*step), message),
    }
}

/// Error page of setup and uninstall: what went wrong, and what was not put back.
pub fn error_page(ui: &mut Ui<'_>, mut area: Rect, title: &str, error: &SetupError) {
    heading(ui, &mut area, Tone::Bad, icons::ERROR, title, &error_text(error));
    area.cut_top(16.0);
    if let SetupError::Failed { left_behind, step, .. } = error {
        if left_behind.is_empty() {
            if *step != Step::Check {
                let c = ui.colors;
                ui.notice(area, icons::UNDO, t("SetupRestored"), c.info, c.info_text);
            }
        } else {
            list(ui, area, t("SetupLeftBehind"), left_behind);
        }
    }
}
