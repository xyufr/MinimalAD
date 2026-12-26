//! Shows what cleaning would free on this PC. Only reads, and does not ask for administrator rights.

use std::sync::atomic::AtomicBool;

use minimalad_cleanup::{Action, CleanupCategory, describe_kept, format_size, places, run};

fn main() {
    let start = std::time::Instant::now();
    let results = run(Action::Scan, false, &CleanupCategory::ALL, &mut |_| {}, &AtomicBool::new(false));
    for result in results {
        println!("{}: {}, {} files", result.category.name(), format_size(result.bytes), result.files);
        println!("    {}", places(result.category).replace('\n', "\n    "));
        println!("    {:?}. {}", result.status, describe_kept(&result));
    }
    println!("{:.1?}", start.elapsed());
}
