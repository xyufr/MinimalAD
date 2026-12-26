//! Measures MinimalAD from outside, so that the C# and the native version are measured in the same way.
//!
//! The JSON format is described in `benchmarks/README.md`.

mod check;
mod compare;
mod cycle;
mod gpu;
mod launch;
mod machine;
mod options;
mod painted;
mod process;
mod report;
mod sample;
mod startup;
mod window;

use std::process::ExitCode;

type Failure = Box<dyn std::error::Error>;

struct Command {
    name: &'static str,
    help: &'static str,
    run: fn(&options::Options) -> Result<(), Failure>,
}

const COMMANDS: [Command; 9] = [
    Command {
        name: "process",
        help: "--exe <path> [--args \"...\"] [--seconds 30] [--warmup 5] [--interval-ms 1000]\n\
               or --pid <id>       Memory, CPU, GPU, handles and more over time. --pid only watches.",
        run: process::run,
    },
    Command {
        name: "startup",
        help: "--exe <path> [--args \"...\"] [--runs 10] [--timeout 30] [--min-size 100]\n\
               Time until the first visible window and until the program is idle.",
        run: startup::run,
    },
    Command {
        name: "open-close",
        help: "--exe <path> --args \"--minimized\" [--runs 100] [--min-size 400] [--warmup 5] [--interval-ms 300]\n\
               Opens and closes the main window from the tray icon.",
        run: cycle::open_close,
    },
    Command {
        name: "overlay",
        help: "The same options. Presses F1 for a screenshot and Escape. Nothing is saved.",
        run: cycle::overlay,
    },
    Command {
        name: "compare",
        help: "<a.json> <b.json> [--json <file>] [--markdown <file>]\n\
               Compares two reports with the same scenarios.",
        run: compare::run,
    },
    Command {
        name: "machine",
        help: "[--json <file>]     Hardware, Windows version, screens and power plan.",
        run: machine::run,
    },
    Command {
        name: "audit",
        help: "[--json <file>]     State of Windows Security Center and Microsoft Defender. Only reads.",
        run: check::audit,
    },
    Command {
        name: "eicar-test",
        help: "Scans the EICAR test file in memory. Nothing is written to the disk.",
        run: check::eicar,
    },
    Command { name: "test-window", help: "", run: window::run },
];

fn print_help() {
    println!("minimalad-benchmark {}\n", minimalad_core::VERSION);
    for command in COMMANDS.iter().filter(|c| !c.help.is_empty()) {
        println!("  {:<10} {}", command.name, command.help.replace('\n', "\n             "));
    }
    println!(
        "\nFor the measurements:\n  \
         --json <file>     Write the report.\n  \
         --append          Add the scenario to an existing report of the same program.\n  \
         --name <text>     Name of the scenario. The default is the name of the command.\n  \
         --label <text>    Name of the measured version, for example csharp or rust.\n  \
         --data <folder>   Start with a copy of this data folder instead of an empty one.\n  \
         --raw-args        Do not add --test-instance --no-auto-install.\n\n\
         A started program gets a temporary data folder (MINIMALAD_DATA_DIR) and is closed at the end.\n\
         Nothing else is ever closed."
    );
}

fn main() -> ExitCode {
    machine::use_physical_pixels();
    let mut args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    let name = args.next().unwrap_or_default();
    let Some(command) = COMMANDS.iter().find(|c| c.name == name) else {
        print_help();
        return if matches!(name.as_str(), "" | "help" | "--help" | "-h") {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(2)
        };
    };
    match options::Options::parse(args).and_then(|options| (command.run)(&options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
