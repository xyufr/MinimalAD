//! Lists the startup items of this PC. Only reads. `--all` includes the tasks signed by Windows.

use minimalad_core::i18n::t;

fn main() {
    let start = std::time::Instant::now();
    let report = minimalad_startup::read();
    let time = start.elapsed();
    let view = report.view(!std::env::args().any(|a| a == "--all"), false);
    for i in &view.rows {
        let item = &report.items[*i];
        let notes: Vec<_> = item.notes.text_keys().map(t).collect();
        println!("{} [{}, {}] {}", item.name, t(item.state.text_key()), t(item.source.text_key()), item.location);
        println!("    command:   {}", item.command);
        println!("    file:      {}", item.file_path.as_deref().unwrap_or("-"));
        println!("    publisher: {} ({:?})", item.publisher.as_deref().unwrap_or("-"), item.signature);
        println!("    switch:    {:?}, can switch: {}", item.switch.as_ref().map(|s| s.kind), item.can_switch());
        if !notes.is_empty() {
            println!("    notes:     {}", notes.join("; "));
        }
    }
    for error in &report.errors {
        println!("could not read {}: {} (denied: {})", error.location, error.message, error.access_denied);
    }
    println!(
        "{} items in {time:.1?}, {} shown, {} enabled, {} with notes, {} Windows tasks hidden, tasks may be hidden: {}",
        report.items.len(),
        view.rows.len(),
        view.enabled,
        view.with_notes,
        view.hidden_windows,
        report.tasks_may_be_hidden
    );
}
