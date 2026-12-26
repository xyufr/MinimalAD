//! What Windows Security Center says, and why MinimalAD cannot register there. The texts of the audit itself come in
//! English from `minimalad_antivirus::wsc`, like in the C# version.

use minimalad_antivirus::wsc::WscComplianceReport;
use minimalad_core::i18n::t;
use minimalad_toolkit::table::ROW_HEIGHT;
use minimalad_toolkit::widgets::{BODY, RowButton, SMALL, TITLE};
use minimalad_toolkit::{Column, Rect, TableState, Task, Ui, icons};

use crate::Antivirus;
use crate::page::{GAP, Stack, text_height};
use crate::scan::yes_no;

#[derive(Default)]
pub(crate) struct Audit {
    report: Option<WscComplianceReport>,
    /// Asks WMI, so it only runs when somebody looks at this section.
    work: Task<WscComplianceReport>,
    providers: TableState,
}

impl Audit {
    pub fn release(&mut self) {
        self.report = None;
        self.work.abandon();
    }

    fn start(&mut self, ui: &Ui<'_>, antivirus: &Antivirus) {
        let client = antivirus.host.client();
        self.work.start(ui.waker(), move || client.inspect_wsc());
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>, area: Rect, antivirus: &Antivirus) {
        if let Some(report) = self.work.poll() {
            self.report = Some(report);
        }
        if self.report.is_none() && !self.work.is_running() {
            self.start(ui, antivirus);
        }
        let Some(report) = &self.report else {
            let inside = ui.card(area.inset_xy(2.0, 2.0), 16.0);
            ui.loading(inside, t("SecWscLoading"));
            return;
        };
        let (busy, providers) = (self.work.is_running(), &mut self.providers);
        let mut again = false;
        ui.scroll("security-audit", area, |ui, place| {
            let mut stack = Stack::new(place);
            again = summary_card(ui, &mut stack, report, busy);
            tiles(ui, &mut stack, report);
            provider_card(ui, &mut stack, report, providers);
            blocker_card(ui, &mut stack, report);
            stack.used(place)
        });
        if again {
            self.start(ui, antivirus);
        }
    }
}

fn summary_card(ui: &mut Ui<'_>, stack: &mut Stack, report: &WscComplianceReport, busy: bool) -> bool {
    let c = ui.colors;
    let inner = stack.width() - 32.0;
    let mut button = RowButton::new("audit-again", t("BtnReinspectWsc"));
    button.icon = Some(icons::REFRESH);
    button.enabled = !busy;
    let width = ui.button_width(button.text, button.icon);
    let title = text_height(ui, t("WscTitle"), TITLE, inner - width - GAP).max(32.0);
    let notice = text_height(ui, &report.summary_conclusion, BODY, inner - 48.0).max(18.0) + 20.0;
    let mut inside = ui.card(stack.next(32.0 + title + 12.0 + notice), 16.0);
    let mut head = inside.cut_top(title);
    let clicked = ui.button_row(head.cut_right(width), &[button]).0.is_some();
    head.cut_right(GAP);
    let height = text_height(ui, t("WscTitle"), TITLE, head.w);
    ui.paragraph(head.centered(head.w, height), t("WscTitle"), TITLE, c.text);
    inside.cut_top(12.0);
    let (icon, fill, color) = if report.can_legally_register_with_wsc {
        (icons::COMPLETED, c.ok, c.ok_text)
    } else {
        (icons::INFO, c.warn, c.warn_text)
    };
    ui.notice(inside, icon, &report.summary_conclusion, fill, color);
    clicked
}

fn tiles(ui: &mut Ui<'_>, stack: &mut Stack, report: &WscComplianceReport) {
    let c = ui.colors;
    let defender = &report.defender_status;
    let mode = if defender.query_succeeded {
        let on = if defender.real_time_protection_enabled { "On" } else { "Off" };
        format!("{} (RTP={on})", defender.running_mode)
    } else {
        format!("Restricted ({})", defender.error_message.as_deref().unwrap_or(""))
    };
    let tiles = [
        ("WscHealthLabel", report.wsc_antivirus_health.as_str()),
        ("WscDefenderModeLabel", mode.as_str()),
        ("WscPplLabel", report.current_protection_level.as_str()),
    ];
    let inner = (stack.width() - 2.0 * GAP) / 3.0 - 32.0;
    let value = BODY.weight(600);
    let tallest = tiles.iter().map(|(_, text)| text_height(ui, text, value, inner)).fold(0.0, f32::max);
    let row = stack.next(32.0 + 22.0 + tallest);
    for (place, (label, text)) in row.columns(3, GAP).zip(tiles) {
        let mut inside = ui.card(place, 16.0);
        ui.label(inside.cut_top(18.0), t(label), SMALL, c.text_secondary);
        inside.cut_top(4.0);
        ui.paragraph(inside, text, value, c.text);
    }
}

fn provider_card(ui: &mut Ui<'_>, stack: &mut Stack, report: &WscComplianceReport, state: &mut TableState) {
    let c = ui.colors;
    let rows = &report.registered_providers;
    let columns = [
        Column::share(t("ColProviderName"), 1.0).min(140.0),
        Column::fixed(t("ColStateHex"), 100.0).min(80.0),
        Column::fixed(t("ColRtOn"), 120.0).min(80.0),
        Column::fixed(t("ColUpToDate"), 100.0).min(70.0),
        Column::share(t("ColSignedExe"), 1.6).min(140.0),
    ];
    let height = 44.0 + 34.0 + ROW_HEIGHT * rows.len().max(1) as f32 + 2.0;
    ui.card_filled(stack.next(height), |ui, inside| {
        let mut body = inside;
        ui.label(body.cut_top(44.0).inset_xy(15.0, 0.0), t("WscProvidersTitle"), TITLE, c.text);
        ui.table(
            "audit-providers",
            body,
            t("WscProvidersTitle"),
            &columns,
            rows.len(),
            state,
            |ui, row, column, place| {
                let p = &rows[row];
                match column {
                    0 => ui.label(place, &p.display_name, BODY, c.text),
                    1 => ui.label(place, &p.product_state_hex, BODY, c.text_secondary),
                    2 => ui.label(place, yes_no(p.real_time_enabled), BODY, c.text),
                    3 => ui.label(place, yes_no(p.signatures_up_to_date), BODY, c.text),
                    _ => ui.label(place, &p.signed_executable_path, BODY, c.text_secondary),
                }
            },
        );
    });
}

fn blocker_card(ui: &mut Ui<'_>, stack: &mut Stack, report: &WscComplianceReport) {
    const MARK: f32 = 30.0;
    let c = ui.colors;
    let inner = stack.width() - 32.0 - MARK;
    let status = |text: &str| format!("{}: {text}", t("ColCurrentStatus"));
    let heights: Vec<[f32; 3]> = report
        .technical_blockers
        .iter()
        .map(|b| {
            [
                text_height(ui, &b.requirement, BODY.weight(600), inner),
                text_height(ui, &status(&b.current_status), BODY, inner),
                text_height(ui, &b.official_microsoft_detail, SMALL, inner),
            ]
        })
        .collect();
    let rows: f32 = heights.iter().map(|h| h.iter().sum::<f32>() + 8.0 + 24.0).sum();
    let title = text_height(ui, t("WscBlockersTitle"), TITLE, inner + MARK);
    let mut inside = ui.card(stack.next(28.0 + title + rows), 16.0);
    ui.paragraph(inside.cut_top(title), t("WscBlockersTitle"), TITLE, c.text);
    for (index, (blocker, [name, state, detail])) in report.technical_blockers.iter().zip(heights).enumerate() {
        let mut row = inside.cut_top(name + state + detail + 8.0 + 24.0);
        if index > 0 {
            ui.separator(row);
        }
        row.cut_top(12.0);
        let mark = row.cut_left(MARK);
        let (icon, color, met) = if blocker.is_met {
            (icons::COMPLETED, c.ok_text, "ShellYes")
        } else {
            (icons::ERROR, c.warn_text, "ShellNo")
        };
        let place = Rect { h: 20.0, w: 18.0, ..mark };
        ui.icon(place, icon, 15.0, color);
        ui.tooltip(blocker.requirement.as_str(), place, format!("{}: {}", t("ColIsMet"), t(met)));
        ui.paragraph(row.cut_top(name), &blocker.requirement, BODY.weight(600), c.text);
        row.cut_top(4.0);
        ui.paragraph(row.cut_top(state), &status(&blocker.current_status), BODY, color);
        row.cut_top(4.0);
        ui.paragraph(row, &blocker.official_microsoft_detail, SMALL, c.text_muted);
    }
}
