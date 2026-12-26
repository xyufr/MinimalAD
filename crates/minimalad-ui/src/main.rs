#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod overlay;
mod state;
mod views;

include!(concat!(env!("OUT_DIR"), "/embedded_service.rs"));

use minimalad_core::paths::MinimalAdPaths;
use minimalad_installer::{
    InstallPlan, LaunchOptions, execute_install, execute_uninstall, is_service_installed,
    migrate_from_csharp, wait_for_pid_exit,
};
use minimalad_win32::enable_per_monitor_dpi_v2;
use minimalad_win32::process::SingleInstanceGuard;
use std::time::Instant;

fn main() {
    let startup_instant = Instant::now();
    enable_per_monitor_dpi_v2();

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let opts = LaunchOptions::parse(&raw_args);

    // 1. Non-GUI administrative/utility CLI modes
    if opts.check_service {
        println!(
            "EmbeddedServicePayload={};ServiceInstalled={}",
            EMBEDDED_SERVICE_EXE.is_some(),
            is_service_installed()
        );
        return;
    }

    if opts.uninstall {
        let dir = opts.resolved_install_dir();
        if let Err(e) = execute_uninstall(&dir, opts.purge_data, opts.silent) {
            eprintln!("Uninstall failed: {e}");
            std::process::exit(1);
        }
        return;
    }

    if opts.install_service_only || opts.update {
        if let Some(pid) = opts.wait_pid {
            wait_for_pid_exit(pid, 30_000);
        }
        let plan = InstallPlan {
            install_dir: opts.resolved_install_dir(),
            install_service: true,
            autostart: true,
            silent: opts.silent,
        };
        if let Err(e) = execute_install(&plan, EMBEDDED_SERVICE_EXE) {
            eprintln!("Install failed: {e}");
            std::process::exit(1);
        }
        if opts.update {
            let installed_exe = plan.install_dir.join("MinimalAD.exe");
            let _ = std::process::Command::new("explorer.exe")
                .arg(installed_exe)
                .spawn();
        }
        return;
    }

    // 2. Resolve installed vs portable paths
    let paths = if opts.portable {
        let base = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        MinimalAdPaths::portable(base)
    } else {
        let p = MinimalAdPaths::standard();
        let _ = migrate_from_csharp(&p);
        p
    };

    // 3. Automated visual QA screenshot exporter (exits cleanly after saving PNGs)
    if let Some(ref out_dir) = opts.capture_ui_screenshots {
        let mut st = state::AppState::new(paths, startup_instant);
        match app::capture_all_ui_screenshots(&mut st, out_dir) {
            Ok(n) => println!(
                "Captured {n} Direct2D UI screenshots to {}",
                out_dir.display()
            ),
            Err(e) => {
                eprintln!("UI screenshot capture failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // 4. Single-instance guard (unless --test-instance or --install)
    let _guard = if !opts.test_instance && !opts.install_ui {
        let g = SingleInstanceGuard::acquire(r"Global\MinimalAD.UI.SingleInstance");
        if let Some(ref guard) = g
            && guard.already_exists
        {
            return;
        }
        g
    } else {
        None
    };

    // 5. Launch native Win32 + Direct2D GUI
    let app_state = state::AppState::new(paths, startup_instant);
    if let Err(e) = app::run_gui(app_state, &opts) {
        eprintln!("MinimalAD UI error: {e}");
        std::process::exit(1);
    }
}
