use crate::state::{
    AntivirusSubTab, AppState, DiskViewMode, HitTarget, NavTab, ProcessSortTab, UiAction,
};
use minimalad_antivirus::ScanVerdict;
use minimalad_capture::AnnotationTool;
use minimalad_cleanup::{CleanupCategory, CleanupStatus};
use minimalad_core::APP_VERSION;
use minimalad_core::config::PerfMetricKind;
use minimalad_core::format::{format_bytes, format_int_commas, format_rate};
use minimalad_core::i18n::Language;
use minimalad_core::theme::{AppTheme, ColorRgba, MetricColorRules, ThemePalette};
use minimalad_disk::{DiskSort, TreemapRect, compute_treemap};
use minimalad_performance::HistoryRange;
use minimalad_renderer::icons::IconKind;
use minimalad_renderer::layout::{
    RADIUS_LG, RADIUS_MD, RADIUS_SM, Rect, SPACE_2, SPACE_3, SPACE_4,
};
use minimalad_renderer::painter::{FontWeight, Painter, TextAlign};
use minimalad_startup::{SignatureStatus, StartupState};

const SIDEBAR_W: f32 = 216.0;
const TOPBAR_H: f32 = 58.0;
const FOOTER_H: f32 = 30.0;

const TREEMAP_PALETTE: [ColorRgba; 10] = [
    ColorRgba::rgb(0x3B, 0x82, 0xF6),
    ColorRgba::rgb(0x10, 0xB9, 0x81),
    ColorRgba::rgb(0xF5, 0x9E, 0x0B),
    ColorRgba::rgb(0x8B, 0x5C, 0xF6),
    ColorRgba::rgb(0xEC, 0x48, 0x99),
    ColorRgba::rgb(0x06, 0xB6, 0xD4),
    ColorRgba::rgb(0xEF, 0x44, 0x44),
    ColorRgba::rgb(0x63, 0x66, 0xF1),
    ColorRgba::rgb(0x14, 0xB8, 0xA6),
    ColorRgba::rgb(0xD9, 0x77, 0x06),
];

/// Renders the entire MinimalAD Rust Native Main Dashboard window.
pub fn render_main_window(p: &mut Painter<'_>, state: &mut AppState, width: f32, height: f32) {
    state.hit_targets.clear();
    let pal = state.prefs.theme.palette();
    p.clear(pal.bg_primary);

    // 1. Left Navigation Sidebar
    let sidebar = Rect::new(0.0, 0.0, SIDEBAR_W, height);
    p.fill_rect(sidebar, pal.bg_sidebar);
    p.draw_line(SIDEBAR_W, 0.0, SIDEBAR_W, height, 1.0, pal.border_subtle);
    render_sidebar(p, state, pal, sidebar);

    // 2. Top Header Bar
    let topbar = Rect::new(SIDEBAR_W, 0.0, (width - SIDEBAR_W).max(0.0), TOPBAR_H);
    p.fill_rect(topbar, pal.bg_primary);
    p.draw_line(SIDEBAR_W, TOPBAR_H, width, TOPBAR_H, 1.0, pal.border_subtle);
    render_topbar(p, state, pal, topbar);

    // 3. Footer Status Bar
    let footer = Rect::new(
        SIDEBAR_W,
        (height - FOOTER_H).max(TOPBAR_H),
        (width - SIDEBAR_W).max(0.0),
        FOOTER_H,
    );
    p.fill_rect(footer, pal.bg_sidebar);
    p.draw_line(SIDEBAR_W, footer.y, width, footer.y, 1.0, pal.border_subtle);
    p.draw_text(
        &state.status_footer,
        Rect::new(footer.x + SPACE_4, footer.y, footer.w - 220.0, footer.h),
        11.5,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Left,
    );
    let right_meta = format!("Rust Native • {:.1} MB RAM", state.cached_self_ram_mb);
    p.draw_text(
        &right_meta,
        Rect::new(footer.right() - 210.0, footer.y, 194.0, footer.h),
        11.0,
        FontWeight::Regular,
        pal.text_muted,
        TextAlign::Right,
    );

    // 4. Main Content Area
    let content = Rect::new(
        SIDEBAR_W + SPACE_4,
        TOPBAR_H + SPACE_4,
        (width - SIDEBAR_W - SPACE_4 * 2.0).max(100.0),
        (height - TOPBAR_H - FOOTER_H - SPACE_4 * 2.0).max(100.0),
    );
    p.push_clip(Rect::new(
        SIDEBAR_W,
        TOPBAR_H,
        (width - SIDEBAR_W).max(0.0),
        (height - TOPBAR_H - FOOTER_H).max(0.0),
    ));

    match state.active_tab {
        NavTab::Overview => render_overview(p, state, pal, content),
        NavTab::Performance => render_performance(p, state, pal, content),
        NavTab::Antivirus => render_antivirus(p, state, pal, content),
        NavTab::DiskUsage => render_disk_usage(p, state, pal, content),
        NavTab::Cleanup => render_cleanup(p, state, pal, content),
        NavTab::Startup => render_startup(p, state, pal, content),
        NavTab::Screenshot => render_screenshot(p, state, pal, content),
        NavTab::Recording => render_recording(p, state, pal, content),
        NavTab::Settings => render_settings(p, state, pal, content),
        NavTab::About => render_about(p, state, pal, content),
    }

    p.pop_clip();
}

fn render_sidebar(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    // Brand Header
    let logo_rect = Rect::new(area.x + SPACE_4, area.y + 14.0, 34.0, 34.0);
    p.fill_gradient_rounded_rect(
        logo_rect,
        9.0,
        pal.accent_primary,
        pal.accent_primary,
        pal.accent_teal,
    );
    p.draw_icon(IconKind::ShieldCheck, logo_rect.inset(6.0), pal.on_accent);

    p.draw_text(
        "MinimalAD",
        Rect::new(logo_rect.right() + 10.0, area.y + 12.0, 140.0, 20.0),
        16.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Left,
    );
    p.draw_text(
        &format!("v{APP_VERSION} Rust Native"),
        Rect::new(logo_rect.right() + 10.0, area.y + 32.0, 140.0, 16.0),
        10.5,
        FontWeight::Regular,
        pal.text_muted,
        TextAlign::Left,
    );

    // Navigation items
    let nav_top = area.y + 66.0;
    let item_h = 38.0;
    let item_step = 42.0;

    // Animated left accent pill
    let indicator_y = nav_top + state.nav_indicator_y.value();
    p.fill_rounded_rect(
        Rect::new(area.x + 8.0, indicator_y + 9.0, 3.5, 20.0),
        2.0,
        pal.accent_primary,
    );

    for (idx, tab) in NavTab::ALL.iter().enumerate() {
        let y = nav_top + idx as f32 * item_step;
        let item_rect = Rect::new(area.x + 12.0, y, area.w - 24.0, item_h);
        let active = state.active_tab == *tab;
        let hovered = item_rect.contains(state.mouse_x, state.mouse_y);

        if active {
            p.fill_rounded_rect(item_rect, RADIUS_SM, pal.selected_bg);
        } else if hovered {
            p.fill_rounded_rect(item_rect, RADIUS_SM, pal.tab_hover_bg);
        }

        let fg = if active {
            pal.selected_fg
        } else {
            pal.text_secondary
        };
        p.draw_icon(
            tab.icon(),
            Rect::new(item_rect.x + 12.0, item_rect.y + 10.0, 18.0, 18.0),
            fg,
        );
        let label = state.language.get(tab.i18n_key()).to_string();
        p.draw_text(
            &label,
            Rect::new(
                item_rect.x + 38.0,
                item_rect.y,
                item_rect.w - 44.0,
                item_rect.h,
            ),
            13.0,
            if active {
                FontWeight::SemiBold
            } else {
                FontWeight::Regular
            },
            if active {
                pal.selected_fg
            } else {
                pal.text_primary
            },
            TextAlign::Left,
        );
        state.hit_targets.push(HitTarget {
            rect: item_rect,
            action: UiAction::SelectNav(*tab),
            label,
        });
    }

    // Bottom quick Dev Overlay button in sidebar
    let dev_btn = Rect::new(area.x + 12.0, area.bottom() - 48.0, area.w - 24.0, 34.0);
    draw_button(
        p,
        state,
        pal,
        dev_btn,
        if state.dev_overlay_open {
            "Dev HUD: ON"
        } else {
            "Dev HUD: OFF"
        },
        Some(IconKind::Performance),
        state.dev_overlay_open,
        UiAction::ToggleDevOverlay,
    );
}

fn render_topbar(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    let title = state.language.get(state.active_tab.i18n_key()).to_string();
    p.draw_text(
        &title,
        Rect::new(area.x + SPACE_4, area.y, 240.0, area.h),
        18.0,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );

    // Right-aligned controls (fixed widths, zero overlap across EN/FR/ZH)
    let mut rx = area.right() - SPACE_4;

    // Language cycle button
    let lang_w = 88.0;
    rx -= lang_w;
    draw_button(
        p,
        state,
        pal,
        Rect::new(rx, area.y + 12.0, lang_w, 34.0),
        match state.language {
            Language::EnUs => "EN",
            Language::FrFr => "FR",
            Language::ZhCn => "中文",
        },
        Some(IconKind::Globe),
        false,
        UiAction::CycleLanguage,
    );

    // Theme cycle button
    rx -= SPACE_2;
    let theme_w = 96.0;
    rx -= theme_w;
    draw_button(
        p,
        state,
        pal,
        Rect::new(rx, area.y + 12.0, theme_w, 34.0),
        state.prefs.theme.as_str(),
        Some(IconKind::Palette),
        false,
        UiAction::CycleTheme,
    );

    // Refresh button
    rx -= SPACE_2;
    let ref_w = 38.0;
    rx -= ref_w;
    draw_button(
        p,
        state,
        pal,
        Rect::new(rx, area.y + 12.0, ref_w, 34.0),
        "",
        Some(IconKind::Refresh),
        false,
        UiAction::RefreshAll,
    );

    // Quick Screenshot button (wide enough for French "Capture d'écran")
    rx -= SPACE_2;
    let shot_w = if state.language == Language::FrFr {
        138.0
    } else {
        116.0
    };
    rx -= shot_w;
    let shot_lbl = state.language.get("BtnScreenshot").to_string();
    draw_button(
        p,
        state,
        pal,
        Rect::new(rx, area.y + 12.0, shot_w, 34.0),
        &shot_lbl,
        Some(IconKind::Screenshot),
        false,
        UiAction::TakeScreenshot,
    );

    // Update pill
    rx -= SPACE_2;
    let upd_w = if state.language == Language::FrFr {
        148.0
    } else {
        130.0
    };
    rx -= upd_w;
    let upd_text = state.update_status.clone();
    draw_button(
        p,
        state,
        pal,
        Rect::new(rx, area.y + 12.0, upd_w, 34.0),
        &upd_text,
        None,
        state.available_release.is_some(),
        UiAction::CheckUpdates,
    );

    // Protection status badge (wide enough so English "Standalone · Service not installed" never clips)
    rx -= SPACE_3;
    let badge_w = if state.language == Language::EnUs {
        222.0
    } else {
        188.0
    };
    rx -= badge_w;
    if rx > area.x + 120.0 {
        let (bg, fg, txt) = if state.telemetry.service_connected {
            (
                pal.badge_ok_bg,
                pal.badge_ok_fg,
                state.language.get("ServiceConnected"),
            )
        } else {
            (
                pal.badge_info_bg,
                pal.badge_info_fg,
                state.language.get("ServiceStandalone"),
            )
        };
        let brc = Rect::new(rx, area.y + 15.0, badge_w, 28.0);
        p.fill_rounded_rect(brc, 14.0, bg);
        p.fill_circle(brc.x + 14.0, brc.y + 14.0, 4.0, fg);
        p.draw_text(
            txt,
            Rect::new(brc.x + 24.0, brc.y, brc.w - 30.0, brc.h),
            11.5,
            FontWeight::SemiBold,
            fg,
            TextAlign::Left,
        );
    }
}

fn render_overview(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    // 1. Defender CPU Optimization Hero Banner
    let hero = Rect::new(area.x, area.y, area.w, 126.0);
    p.fill_gradient_rounded_rect(
        hero,
        RADIUS_LG,
        pal.hero_grad_start,
        pal.hero_grad_mid,
        pal.hero_grad_end,
    );
    p.draw_icon(
        IconKind::ShieldCheck,
        Rect::new(hero.x + 20.0, hero.y + 20.0, 28.0, 28.0),
        pal.hero_icon,
    );
    let hero_title = state.language.get("DefCardTitle").to_string();
    p.draw_text(
        &hero_title,
        Rect::new(hero.x + 56.0, hero.y + 16.0, hero.w - 220.0, 24.0),
        16.0,
        FontWeight::Bold,
        pal.hero_title,
        TextAlign::Left,
    );
    let def_summary = format!(
        "Defender Mode: {} • Scan CPU Cap: {}% • Live MsMpEng: {:.1}% ({:.0} MB)",
        state.perf.defender_mode.as_str(),
        state.defender_opt.scan_avg_cpu_load_factor,
        state.perf.defender_cpu_percent,
        state.perf.defender_memory_mb
    );
    p.draw_text(
        &def_summary,
        Rect::new(hero.x + 56.0, hero.y + 42.0, hero.w - 80.0, 20.0),
        12.5,
        FontWeight::Regular,
        pal.hero_text,
        TextAlign::Left,
    );

    // Hero action buttons
    let by = hero.y + 76.0;
    let b1 = Rect::new(hero.x + 20.0, by, 210.0, 34.0);
    draw_custom_button(
        p,
        state,
        b1,
        "Cap Defender 5% + Dev Excl",
        pal.hero_primary_bg,
        pal.hero_primary_fg,
        UiAction::ApplyDefenderCap5,
    );
    let b2 = Rect::new(b1.right() + 10.0, by, 150.0, 34.0);
    draw_custom_button(
        p,
        state,
        b2,
        "Restore Defaults",
        pal.hero_secondary_bg,
        pal.hero_secondary_fg,
        UiAction::RestoreDefenderDefaults,
    );
    let b3 = Rect::new(b2.right() + 10.0, by, 180.0, 34.0);
    draw_custom_button(
        p,
        state,
        b3,
        "Windows Security ↗",
        pal.hero_tertiary_bg,
        pal.hero_tertiary_fg,
        UiAction::OpenDefenderSettings,
    );

    // 2. Four Live KPI Cards with Circular Progress Rings
    let kpi_y = hero.bottom() + SPACE_4;
    let kpi_h = 112.0;
    let col_w = (area.w - SPACE_3 * 3.0) / 4.0;
    let c_low = ColorRgba::parse_hex(&state.config.performance_monitor.color_low)
        .unwrap_or(ColorRgba::rgb(0x10, 0xB9, 0x81));

    // KPI 1: CPU
    let k1 = Rect::new(area.x, kpi_y, col_w, kpi_h);
    p.draw_card(k1, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);
    let cpu_col = metric_color(
        state.perf.cpu_percent,
        false,
        &state.config.performance_monitor,
    );
    p.draw_ring_progress(
        k1.x + 38.0,
        k1.y + 56.0,
        24.0,
        5.0,
        (state.perf.cpu_percent / 100.0) as f32,
        pal.fly_track,
        cpu_col,
    );
    p.draw_text(
        &format!("{:.0}%", state.perf.cpu_percent),
        Rect::new(k1.x + 12.0, k1.y + 44.0, 52.0, 24.0),
        12.5,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Center,
    );
    p.draw_text(
        "CPU",
        Rect::new(k1.x + 76.0, k1.y + 20.0, k1.w - 86.0, 20.0),
        12.0,
        FontWeight::SemiBold,
        pal.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &format!("{:.2} GHz", state.perf.cpu_frequency_mhz / 1000.0),
        Rect::new(k1.x + 76.0, k1.y + 44.0, k1.w - 86.0, 24.0),
        16.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Left,
    );
    p.draw_text(
        &state
            .perf
            .cpu_temperature_c
            .map(|t| format!("{t:.0}°C"))
            .unwrap_or_else(|| "Temp N/A".to_string()),
        Rect::new(k1.x + 76.0, k1.y + 72.0, k1.w - 86.0, 18.0),
        11.0,
        FontWeight::Regular,
        pal.text_muted,
        TextAlign::Left,
    );

    // KPI 2: RAM
    let k2 = Rect::new(k1.right() + SPACE_3, kpi_y, col_w, kpi_h);
    p.draw_card(k2, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);
    let ram_col = metric_color(
        state.perf.ram_percent,
        false,
        &state.config.performance_monitor,
    );
    p.draw_ring_progress(
        k2.x + 38.0,
        k2.y + 56.0,
        24.0,
        5.0,
        (state.perf.ram_percent / 100.0) as f32,
        pal.fly_track,
        ram_col,
    );
    p.draw_text(
        &format!("{:.0}%", state.perf.ram_percent),
        Rect::new(k2.x + 12.0, k2.y + 44.0, 52.0, 24.0),
        12.5,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Center,
    );
    p.draw_text(
        "RAM",
        Rect::new(k2.x + 76.0, k2.y + 20.0, k2.w - 86.0, 20.0),
        12.0,
        FontWeight::SemiBold,
        pal.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &format!("{:.1} GB", state.perf.ram_used_gb),
        Rect::new(k2.x + 76.0, k2.y + 44.0, k2.w - 86.0, 24.0),
        16.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Left,
    );
    p.draw_text(
        &format!("of {:.1} GB", state.perf.ram_total_gb),
        Rect::new(k2.x + 76.0, k2.y + 72.0, k2.w - 86.0, 18.0),
        11.0,
        FontWeight::Regular,
        pal.text_muted,
        TextAlign::Left,
    );

    // KPI 3: GPU & Storage
    let k3 = Rect::new(k2.right() + SPACE_3, kpi_y, col_w, kpi_h);
    p.draw_card(k3, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);
    let gpu_pct = state.perf.gpu_percent.unwrap_or(0.0);
    let gpu_col = metric_color(gpu_pct, false, &state.config.performance_monitor);
    p.draw_ring_progress(
        k3.x + 38.0,
        k3.y + 56.0,
        24.0,
        5.0,
        (gpu_pct / 100.0) as f32,
        pal.fly_track,
        gpu_col,
    );
    p.draw_text(
        &state
            .perf
            .gpu_percent
            .map(|v| format!("{v:.0}%"))
            .unwrap_or_else(|| "N/A".into()),
        Rect::new(k3.x + 12.0, k3.y + 44.0, 52.0, 24.0),
        12.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Center,
    );
    p.draw_text(
        "GPU",
        Rect::new(k3.x + 76.0, k3.y + 20.0, k3.w - 86.0, 20.0),
        12.0,
        FontWeight::SemiBold,
        pal.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &state
            .perf
            .gpu_temperature_c
            .map(|t| format!("{t:.0}°C"))
            .unwrap_or_else(|| "N/A".into()),
        Rect::new(k3.x + 76.0, k3.y + 44.0, k3.w - 86.0, 24.0),
        16.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Left,
    );
    let vram_str = match (state.perf.gpu_vram_used_mb, state.perf.gpu_vram_total_mb) {
        (Some(u), Some(t)) => format!("{u:.0}/{t:.0} MB"),
        _ => "VRAM N/A".to_string(),
    };
    p.draw_text(
        &vram_str,
        Rect::new(k3.x + 76.0, k3.y + 72.0, k3.w - 86.0, 18.0),
        11.0,
        FontWeight::Regular,
        pal.text_muted,
        TextAlign::Left,
    );

    // KPI 4: Antivirus Signatures & Cache
    let k4 = Rect::new(k3.right() + SPACE_3, kpi_y, col_w, kpi_h);
    p.draw_card(k4, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);
    p.draw_text(
        state.language.get("KpiEngineTitle"),
        Rect::new(k4.x + 16.0, k4.y + 16.0, k4.w - 32.0, 20.0),
        12.0,
        FontWeight::SemiBold,
        pal.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &format!("v{}", state.telemetry.database_info.database_version),
        Rect::new(k4.x + 16.0, k4.y + 40.0, k4.w - 32.0, 24.0),
        15.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Left,
    );
    p.draw_text(
        &format!(
            "{} sigs • {} cached",
            state.telemetry.database_info.total_signatures, state.telemetry.scan_cache_count
        ),
        Rect::new(k4.x + 16.0, k4.y + 72.0, k4.w - 32.0, 20.0),
        11.5,
        FontWeight::Regular,
        pal.text_muted,
        TextAlign::Left,
    );

    // 3. Live Telemetry Chart Card (left) + Quick Actions Card (right)
    let row3_y = kpi_y + kpi_h + SPACE_4;
    let row3_h = (area.bottom() - row3_y).max(160.0);
    let left_w = (area.w - SPACE_4) * 0.62;
    let right_w = area.w - left_w - SPACE_4;

    let chart_card = Rect::new(area.x, row3_y, left_w, row3_h);
    p.draw_card(
        chart_card,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );
    p.draw_text(
        "Live System Telemetry (CPU & Defender)",
        Rect::new(
            chart_card.x + 16.0,
            chart_card.y + 14.0,
            chart_card.w - 140.0,
            22.0,
        ),
        13.5,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );
    draw_button(
        p,
        state,
        pal,
        Rect::new(chart_card.right() - 124.0, chart_card.y + 10.0, 110.0, 28.0),
        "Detail Flyout",
        None,
        false,
        UiAction::ToggleFlyout,
    );

    let pts = state.history.query(HistoryRange::Seconds60);
    let cpu_series: Vec<f32> = pts.iter().map(|pt| pt.cpu_percent).collect();
    let def_series: Vec<f32> = pts.iter().map(|pt| pt.defender_cpu_percent).collect();
    let graph_rc = Rect::new(
        chart_card.x + 16.0,
        chart_card.y + 46.0,
        chart_card.w - 32.0,
        (chart_card.h - 92.0).max(50.0),
    );
    p.draw_area_chart(graph_rc, &cpu_series, 100.0, c_low, pal.grid_line);
    p.draw_area_chart(
        graph_rc,
        &def_series,
        100.0,
        ColorRgba::rgb(0xF9, 0x73, 0x16),
        ColorRgba::rgba(0, 0, 0, 0),
    );

    let io_line = format!(
        "SSD R {} / W {}   •   NET ↓ {} / ↑ {}",
        format_rate(state.perf.disk_read_bytes_per_sec),
        format_rate(state.perf.disk_write_bytes_per_sec),
        format_rate(state.perf.net_download_bytes_per_sec),
        format_rate(state.perf.net_upload_bytes_per_sec)
    );
    p.draw_text(
        &io_line,
        Rect::new(
            chart_card.x + 16.0,
            chart_card.bottom() - 32.0,
            chart_card.w - 32.0,
            20.0,
        ),
        11.5,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Left,
    );

    // Quick Actions Card
    let qa = Rect::new(chart_card.right() + SPACE_4, row3_y, right_w, row3_h);
    p.draw_card(qa, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);
    p.draw_text(
        "Quick Actions",
        Rect::new(qa.x + 16.0, qa.y + 14.0, qa.w - 32.0, 22.0),
        13.5,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );
    let btn_w = qa.w - 32.0;
    let mut cy = qa.y + 46.0;
    let actions = [
        (
            state.language.get("TrayQuickScan").to_string(),
            IconKind::Search,
            true,
            UiAction::QuickScanDownloads,
        ),
        (
            state.language.get("BtnUpdateSig").to_string(),
            IconKind::Refresh,
            false,
            UiAction::UpdateSignatures,
        ),
        (
            if state.config.real_time_protection_enabled {
                "Real-Time Protection: ON".to_string()
            } else {
                "Real-Time Protection: PAUSED".to_string()
            },
            IconKind::ShieldCheck,
            false,
            UiAction::ToggleRealTime,
        ),
        (
            "Analyze Disk Usage".to_string(),
            IconKind::DiskUsage,
            false,
            UiAction::SelectNav(NavTab::DiskUsage),
        ),
        (
            "Start Screen Recording".to_string(),
            IconKind::Recording,
            false,
            UiAction::SelectNav(NavTab::Recording),
        ),
    ];
    for (lbl, icon, primary, act) in actions {
        if cy + 34.0 > qa.bottom() - 8.0 {
            break;
        }
        draw_button(
            p,
            state,
            pal,
            Rect::new(qa.x + 16.0, cy, btn_w, 34.0),
            &lbl,
            Some(icon),
            primary,
            act,
        );
        cy += 42.0;
    }
}

fn render_performance(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    // Top Taskbar Settings Strip (zero overlap — time-range pills moved to chart header)
    let strip = Rect::new(area.x, area.y, area.w, 56.0);
    p.draw_card(
        strip,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );

    let mut bx = strip.x + 12.0;
    let by = strip.y + 11.0;
    let tb_lbl = if state.config.performance_monitor.enabled {
        "Taskbar: ON"
    } else {
        "Taskbar: OFF"
    };
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 108.0, 34.0),
        tb_lbl,
        None,
        state.config.performance_monitor.enabled,
        UiAction::ToggleTaskbarEnabled,
    );
    bx += 116.0;
    let mode_lbl = format!("Mode: {:?}", state.config.performance_monitor.display_mode);
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 132.0, 34.0),
        &mode_lbl,
        None,
        false,
        UiAction::CycleTaskbarMode,
    );
    bx += 140.0;
    let place_lbl = format!("{:?}", state.config.performance_monitor.placement_mode);
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 144.0, 34.0),
        &place_lbl,
        None,
        false,
        UiAction::CycleTaskbarPlacement,
    );
    bx += 152.0;
    let rate_lbl = format!(
        "{} ms",
        state.config.performance_monitor.refresh_interval_ms
    );
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 84.0, 34.0),
        &rate_lbl,
        None,
        false,
        UiAction::CycleRefreshInterval,
    );
    bx += 92.0;
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 114.0, 34.0),
        "Detail Flyout",
        None,
        false,
        UiAction::ToggleFlyout,
    );

    // Export CSV right-aligned cleanly
    draw_button(
        p,
        state,
        pal,
        Rect::new(strip.right() - 116.0, by, 104.0, 34.0),
        "Export CSV",
        None,
        false,
        UiAction::ExportPerfCsv,
    );

    // Charts & Per-Core CPU (left) + Top 10 Processes & Defender Spikes (right)
    let body_y = strip.bottom() + SPACE_4;
    let body_h = (area.bottom() - body_y).max(200.0);
    let left_w = (area.w - SPACE_4) * 0.56;
    let right_w = area.w - left_w - SPACE_4;

    let left_card = Rect::new(area.x, body_y, left_w, body_h);
    p.draw_card(
        left_card,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );

    let pts = state.history.query(state.history_range);
    let cpu_s: Vec<f32> = pts.iter().map(|x| x.cpu_percent).collect();
    let ram_s: Vec<f32> = pts.iter().map(|x| x.ram_percent).collect();

    p.draw_text(
        &format!(
            "CPU {:.1}% • {:.2} GHz",
            state.perf.cpu_percent,
            state.perf.cpu_frequency_mhz / 1000.0,
        ),
        Rect::new(
            left_card.x + 16.0,
            left_card.y + 12.0,
            left_card.w - 208.0,
            24.0,
        ),
        13.5,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );
    // Clean time range pills in chart header
    let ranges = [
        (HistoryRange::Seconds60, "60s"),
        (HistoryRange::Minutes5, "5m"),
        (HistoryRange::Minutes30, "30m"),
        (HistoryRange::Hours24, "24h"),
    ];
    let mut rx = left_card.right() - 12.0;
    for &(r, lbl) in ranges.iter().rev() {
        rx -= 40.0;
        draw_button(
            p,
            state,
            pal,
            Rect::new(rx, left_card.y + 10.0, 38.0, 26.0),
            lbl,
            None,
            state.history_range == r,
            UiAction::SelectHistoryRange(r),
        );
        rx -= 4.0;
    }

    let cpu_col = metric_color(
        state.perf.cpu_percent,
        false,
        &state.config.performance_monitor,
    );
    p.draw_area_chart(
        Rect::new(
            left_card.x + 16.0,
            left_card.y + 44.0,
            left_card.w - 32.0,
            118.0,
        ),
        &cpu_s,
        100.0,
        cpu_col,
        pal.grid_line,
    );

    // Per-Core bars
    let cores_y = left_card.y + 172.0;
    let cores = &state.perf.per_core_cpu;
    let ram_y = if !cores.is_empty() {
        let cols = cores.len().min(8);
        let cw = (left_card.w - 32.0 - (cols as f32 - 1.0) * 8.0) / cols as f32;
        for (i, &val) in cores.iter().take(8).enumerate() {
            let cx = left_card.x + 16.0 + i as f32 * (cw + 8.0);
            p.draw_text(
                &format!("C{i} {:.0}%", val),
                Rect::new(cx, cores_y, cw, 16.0),
                10.5,
                FontWeight::SemiBold,
                pal.text_secondary,
                TextAlign::Left,
            );
            let col = metric_color(val as f64, false, &state.config.performance_monitor);
            p.draw_linear_progress(
                Rect::new(cx, cores_y + 18.0, cw, 7.0),
                val / 100.0,
                pal.fly_track,
                col,
            );
        }
        cores_y + 42.0
    } else {
        cores_y + 8.0
    };

    // RAM chart
    p.draw_text(
        &format!(
            "RAM {:.1}% ({:.1} / {:.1} GB)  •  GPU {}  •  DEF 24h Peak {:.1}%",
            state.perf.ram_percent,
            state.perf.ram_used_gb,
            state.perf.ram_total_gb,
            state
                .perf
                .gpu_percent
                .map(|g| format!("{g:.0}%"))
                .unwrap_or_else(|| "N/A".into()),
            state.perf.defender_24h_peak_cpu
        ),
        Rect::new(left_card.x + 16.0, ram_y, left_card.w - 32.0, 20.0),
        12.0,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );
    let ram_h = (left_card.bottom() - ram_y - 76.0).clamp(64.0, 128.0);
    p.draw_area_chart(
        Rect::new(left_card.x + 16.0, ram_y + 28.0, left_card.w - 32.0, ram_h),
        &ram_s,
        100.0,
        pal.accent_primary,
        pal.grid_line,
    );
    // Live SSD & Network summary strip at bottom of Performance left card
    let io_strip_y = left_card.bottom() - 36.0;
    p.draw_line(
        left_card.x + 16.0,
        io_strip_y - 6.0,
        left_card.right() - 16.0,
        io_strip_y - 6.0,
        1.0,
        pal.border_subtle,
    );
    p.draw_text(
        &format!(
            "SSD R {} / W {}   •   NET ↓ {} / ↑ {}   •   Temp {}",
            format_rate(state.perf.disk_read_bytes_per_sec),
            format_rate(state.perf.disk_write_bytes_per_sec),
            format_rate(state.perf.net_download_bytes_per_sec),
            format_rate(state.perf.net_upload_bytes_per_sec),
            state
                .perf
                .ssd_temperature_c
                .map(|t| format!("{t:.0}°C"))
                .unwrap_or_else(|| "N/A".into())
        ),
        Rect::new(left_card.x + 16.0, io_strip_y, left_card.w - 32.0, 24.0),
        11.5,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Left,
    );

    // Right: Top 10 Processes
    let right_card = Rect::new(left_card.right() + SPACE_4, body_y, right_w, body_h);
    p.draw_card(
        right_card,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );
    p.draw_text(
        "Top 10 Processes",
        Rect::new(right_card.x + 16.0, right_card.y + 12.0, 140.0, 24.0),
        13.5,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );
    let sorts = [
        (ProcessSortTab::Cpu, "CPU"),
        (ProcessSortTab::Ram, "RAM"),
        (ProcessSortTab::Disk, "Disk I/O"),
    ];
    let mut sx = right_card.right() - 16.0;
    for &(s, lbl) in sorts.iter().rev() {
        let w = 64.0;
        sx -= w;
        draw_button(
            p,
            state,
            pal,
            Rect::new(sx, right_card.y + 10.0, w, 26.0),
            lbl,
            None,
            state.proc_sort == s,
            UiAction::SelectProcessSort(s),
        );
        sx -= 6.0;
    }

    let procs = match state.proc_sort {
        ProcessSortTab::Cpu => &state.perf.top_cpu_processes,
        ProcessSortTab::Ram => &state.perf.top_memory_processes,
        ProcessSortTab::Disk => &state.perf.top_disk_processes,
    };
    let mut py = right_card.y + 48.0;
    for (i, proc) in procs.iter().take(10).enumerate() {
        if py + 26.0 > right_card.bottom() - 44.0 {
            break;
        }
        if i % 2 == 1 {
            p.fill_rounded_rect(
                Rect::new(right_card.x + 10.0, py, right_card.w - 20.0, 26.0),
                6.0,
                pal.row_alt_bg,
            );
        }
        let name = if proc.is_dev_tool {
            format!("{} [DEV]", proc.name)
        } else {
            proc.name.clone()
        };
        let fg = if proc.is_defender {
            metric_color(proc.cpu_percent, true, &state.config.performance_monitor)
        } else {
            pal.text_primary
        };
        p.draw_text(
            &name,
            Rect::new(right_card.x + 16.0, py, right_card.w - 170.0, 26.0),
            12.0,
            if proc.is_defender {
                FontWeight::SemiBold
            } else {
                FontWeight::Regular
            },
            fg,
            TextAlign::Left,
        );
        let metric_txt = format!("{:.1}%  •  {:.0} MB", proc.cpu_percent, proc.working_set_mb);
        p.draw_text(
            &metric_txt,
            Rect::new(right_card.right() - 154.0, py, 138.0, 26.0),
            11.5,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Right,
        );
        py += 28.0;
    }

    draw_button(
        p,
        state,
        pal,
        Rect::new(right_card.x + 16.0, right_card.bottom() - 40.0, 150.0, 30.0),
        "Open Task Manager",
        None,
        false,
        UiAction::OpenTaskManager,
    );
}

fn render_antivirus(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    // Sub-tab bar
    let subs = [
        (AntivirusSubTab::Scan, "Manual Scan"),
        (AntivirusSubTab::DevTools, "Dev Tools"),
        (AntivirusSubTab::Engine, "Engine & Signatures"),
        (AntivirusSubTab::Quarantine, "Quarantine"),
        (AntivirusSubTab::WscAudit, "WSC Compliance"),
    ];
    let mut sx = area.x;
    for &(sub, lbl) in &subs {
        let w = 148.0;
        draw_button(
            p,
            state,
            pal,
            Rect::new(sx, area.y, w, 34.0),
            lbl,
            None,
            state.av_subtab == sub,
            UiAction::SelectAvSub(sub),
        );
        sx += w + SPACE_2;
    }

    let card = Rect::new(area.x, area.y + 46.0, area.w, (area.h - 46.0).max(160.0));
    p.draw_card(card, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    match state.av_subtab {
        AntivirusSubTab::Scan => {
            draw_button(
                p,
                state,
                pal,
                Rect::new(card.x + 16.0, card.y + 16.0, 190.0, 34.0),
                "Quick Scan Downloads",
                Some(IconKind::Search),
                true,
                UiAction::QuickScanDownloads,
            );
            draw_button(
                p,
                state,
                pal,
                Rect::new(card.x + 216.0, card.y + 16.0, 160.0, 34.0),
                "Clear Scan Cache",
                None,
                false,
                UiAction::ClearScanCache,
            );
            let mut ry = card.y + 64.0;
            if state.manual_scan_results.is_empty() {
                p.draw_text(
                    "No scan results yet. Click Quick Scan Downloads to verify ClamAV-format scanning + cache acceleration.",
                    Rect::new(card.x + 16.0, ry, card.w - 32.0, 26.0),
                    13.0,
                    FontWeight::Regular,
                    pal.text_muted,
                    TextAlign::Left,
                );
            } else {
                for res in state.manual_scan_results.iter().take(12) {
                    if ry + 26.0 > card.bottom() - 12.0 {
                        break;
                    }
                    let col = match res.verdict {
                        ScanVerdict::Clean => pal.badge_ok_fg,
                        ScanVerdict::MalwareDetected => ColorRgba::rgb(0xEF, 0x44, 0x44),
                        _ => pal.text_muted,
                    };
                    p.draw_text(
                        &format!("{:?}", res.verdict),
                        Rect::new(card.x + 16.0, ry, 110.0, 24.0),
                        12.0,
                        FontWeight::SemiBold,
                        col,
                        TextAlign::Left,
                    );
                    p.draw_text(
                        &res.file_path,
                        Rect::new(card.x + 132.0, ry, card.w - 280.0, 24.0),
                        12.0,
                        FontWeight::Regular,
                        pal.text_primary,
                        TextAlign::Left,
                    );
                    p.draw_text(
                        if res.from_cache { "Cache" } else { "Scanned" },
                        Rect::new(card.right() - 130.0, ry, 114.0, 24.0),
                        11.5,
                        FontWeight::Regular,
                        pal.text_secondary,
                        TextAlign::Right,
                    );
                    ry += 26.0;
                }
            }
        }
        AntivirusSubTab::DevTools => {
            p.draw_text(
                &format!("Developer Policy: {:?}  (Skips bin/, obj/, target/, .pdb, .nupkg in trusted directories)", state.config.dev_policy),
                Rect::new(card.x + 16.0, card.y + 16.0, card.w - 32.0, 24.0),
                13.5,
                FontWeight::SemiBold,
                pal.text_primary,
                TextAlign::Left,
            );
            let mut ry = card.y + 52.0;
            for dir in state.config.trusted_dev_directories.iter().take(12) {
                p.draw_text(
                    dir,
                    Rect::new(card.x + 20.0, ry, card.w - 40.0, 22.0),
                    12.5,
                    FontWeight::Regular,
                    pal.text_secondary,
                    TextAlign::Left,
                );
                ry += 24.0;
            }
        }
        AntivirusSubTab::Engine => {
            p.draw_text(
                &format!(
                    "Active Engine: {}  •  ClamAV External: {}",
                    state.telemetry.active_engine,
                    if state.telemetry.external_clam_av_available {
                        "Detected"
                    } else {
                        "Optional (not installed)"
                    }
                ),
                Rect::new(card.x + 16.0, card.y + 16.0, card.w - 32.0, 24.0),
                13.5,
                FontWeight::SemiBold,
                pal.text_primary,
                TextAlign::Left,
            );
            draw_button(
                p,
                state,
                pal,
                Rect::new(card.x + 16.0, card.y + 50.0, 170.0, 34.0),
                "Update Signatures",
                Some(IconKind::Refresh),
                true,
                UiAction::UpdateSignatures,
            );
            let mut ry = card.y + 98.0;
            for f in &state.telemetry.database_info.loaded_files {
                p.draw_text(
                    &format!("• {f}"),
                    Rect::new(card.x + 20.0, ry, card.w - 40.0, 22.0),
                    12.5,
                    FontWeight::Regular,
                    pal.text_secondary,
                    TextAlign::Left,
                );
                ry += 24.0;
            }
        }
        AntivirusSubTab::Quarantine => {
            p.draw_text(
                &format!(
                    "Quarantined Items: {} (0x5A XOR isolated vault)",
                    state.quarantine_items.len()
                ),
                Rect::new(card.x + 16.0, card.y + 16.0, card.w - 32.0, 24.0),
                13.5,
                FontWeight::SemiBold,
                pal.text_primary,
                TextAlign::Left,
            );
            if state.quarantine_items.is_empty() {
                p.draw_text(
                    "Quarantine vault is clean — no threats isolated.",
                    Rect::new(card.x + 16.0, card.y + 54.0, card.w - 32.0, 24.0),
                    13.0,
                    FontWeight::Regular,
                    pal.text_muted,
                    TextAlign::Left,
                );
            }
        }
        AntivirusSubTab::WscAudit => {
            let rep = &state.wsc_report;
            p.draw_text(
                &format!(
                    "WSC Health: {}  •  Defender: {}  •  Process Protection: {}  •  Legal WSC Registration: {}",
                    rep.wsc_antivirus_health,
                    rep.defender_status.running_mode,
                    rep.current_protection_level,
                    if rep.can_legally_register_with_wsc { "Yes" } else { "No (MVI/ELAM/AM-PPL required)" }
                ),
                Rect::new(card.x + 16.0, card.y + 16.0, card.w - 32.0, 24.0),
                12.5,
                FontWeight::SemiBold,
                pal.text_primary,
                TextAlign::Left,
            );
            let mut ry = card.y + 52.0;
            for blk in &rep.blockers {
                let (bg, fg, tag) = if blk.is_met {
                    (pal.badge_ok_bg, pal.badge_ok_fg, "MET")
                } else {
                    (pal.badge_warn_bg, pal.badge_warn_fg, "BLOCKER")
                };
                p.fill_rounded_rect(Rect::new(card.x + 16.0, ry + 2.0, 72.0, 22.0), 6.0, bg);
                p.draw_text(
                    tag,
                    Rect::new(card.x + 16.0, ry + 2.0, 72.0, 22.0),
                    10.5,
                    FontWeight::Bold,
                    fg,
                    TextAlign::Center,
                );
                p.draw_text(
                    &blk.requirement,
                    Rect::new(card.x + 98.0, ry, card.w - 114.0, 22.0),
                    12.5,
                    FontWeight::SemiBold,
                    pal.text_primary,
                    TextAlign::Left,
                );
                p.draw_text(
                    &blk.detail,
                    Rect::new(card.x + 98.0, ry + 20.0, card.w - 114.0, 20.0),
                    11.5,
                    FontWeight::Regular,
                    pal.text_secondary,
                    TextAlign::Left,
                );
                ry += 48.0;
            }
        }
    }
}

fn render_disk_usage(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    // 1. Volume Drive Cards Strip (dynamically sized so 4 drives + Scan button never overlap)
    let vol_h = 56.0;
    let mut vx = area.x;
    let max_vols = state.volumes.len().min(4);
    let scan_btn_w = 148.0;
    let avail_vols_w = (area.w - scan_btn_w - SPACE_3).max(160.0);
    let vol_w = if max_vols > 0 {
        ((avail_vols_w - (max_vols as f32 - 1.0) * SPACE_2) / max_vols as f32).min(196.0)
    } else {
        180.0
    };
    for i in 0..max_vols {
        let vol = state.volumes[i].clone();
        let vrc = Rect::new(vx, area.y, vol_w, vol_h);
        let hovered = vrc.contains(state.mouse_x, state.mouse_y);
        p.draw_card(
            vrc,
            RADIUS_SM,
            if hovered { pal.hover_bg } else { pal.bg_card },
            pal.border_subtle,
            pal.is_dark,
        );
        let title = if vol.label.is_empty() {
            format!("Local Disk ({})", vol.root_path.trim_end_matches('\\'))
        } else {
            format!("{} ({})", vol.label, vol.root_path.trim_end_matches('\\'))
        };
        p.draw_text(
            &title,
            Rect::new(vrc.x + 10.0, vrc.y + 6.0, vrc.w - 20.0, 18.0),
            12.0,
            FontWeight::SemiBold,
            pal.text_primary,
            TextAlign::Left,
        );
        p.draw_text(
            &format!("{} free", format_bytes(vol.free_bytes)),
            Rect::new(vrc.x + 10.0, vrc.y + 24.0, vrc.w - 20.0, 14.0),
            10.5,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Left,
        );
        let bar_col = if vol.used_percent >= 90.0 {
            ColorRgba::rgb(0xEF, 0x44, 0x44)
        } else if vol.used_percent >= 75.0 {
            ColorRgba::rgb(0xF5, 0x9E, 0x0B)
        } else {
            pal.accent_primary
        };
        p.draw_linear_progress(
            Rect::new(vrc.x + 10.0, vrc.bottom() - 10.0, vrc.w - 20.0, 5.0),
            (vol.used_percent / 100.0) as f32,
            pal.fly_track,
            bar_col,
        );
        state.hit_targets.push(HitTarget {
            rect: vrc,
            action: UiAction::ScanDiskVolume(vol.root_path),
            label: title,
        });
        vx += vol_w + SPACE_2;
    }

    // View mode & Scan User Folder button on right
    draw_button(
        p,
        state,
        pal,
        Rect::new(area.right() - scan_btn_w, area.y + 11.0, scan_btn_w, 34.0),
        "Scan User Folder",
        Some(IconKind::Search),
        true,
        UiAction::ScanDiskVolume(String::new()),
    );

    // 2. View Switcher Bar
    let bar_y = area.y + vol_h + SPACE_3;
    let views = [
        (
            DiskViewMode::Treemap,
            state.language.get("DiskViewTreemap").to_string(),
        ),
        (
            DiskViewMode::Folders,
            state.language.get("DiskViewFolders").to_string(),
        ),
        (
            DiskViewMode::LargeFiles,
            state.language.get("DiskViewLargeFiles").to_string(),
        ),
    ];
    let mut bx = area.x;
    for (mode, lbl) in views {
        let w = 112.0;
        draw_button(
            p,
            state,
            pal,
            Rect::new(bx, bar_y, w, 30.0),
            &lbl,
            None,
            state.disk_view == mode,
            UiAction::SelectDiskView(mode),
        );
        bx += w + SPACE_2;
    }
    if state.disk_tree.is_some() && state.disk_current_folder != 0 {
        draw_button(
            p,
            state,
            pal,
            Rect::new(bx + 8.0, bar_y, 84.0, 30.0),
            "↑ Parent",
            None,
            false,
            UiAction::DiskFolderUp,
        );
    }

    // 3. Split Main Area: Treemap/Folders/LargeFiles (68%) + File Types Breakdown (32%)
    let main_y = bar_y + 40.0;
    let main_h = (area.bottom() - main_y).max(160.0);
    let left_w = (area.w - SPACE_3) * 0.68;
    let right_w = area.w - left_w - SPACE_3;

    let left_card = Rect::new(area.x, main_y, left_w, main_h);
    p.draw_card(
        left_card,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );

    let right_card = Rect::new(left_card.right() + SPACE_3, main_y, right_w, main_h);
    p.draw_card(
        right_card,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );
    p.draw_text(
        "File Types",
        Rect::new(
            right_card.x + 14.0,
            right_card.y + 12.0,
            right_card.w - 28.0,
            22.0,
        ),
        13.0,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );

    if state.disk_scanning {
        let msg = format!(
            "Scanning in background... {} files ({})",
            format_int_commas(state.disk_scan_files),
            format_bytes(state.disk_scan_bytes)
        );
        p.draw_text(
            &msg,
            Rect::new(
                left_card.x + 24.0,
                left_card.y + left_card.h * 0.36,
                left_card.w - 48.0,
                28.0,
            ),
            14.0,
            FontWeight::SemiBold,
            pal.text_primary,
            TextAlign::Center,
        );
        draw_button(
            p,
            state,
            pal,
            Rect::new(
                left_card.x + (left_card.w - 130.0) * 0.5,
                left_card.y + left_card.h * 0.36 + 44.0,
                130.0,
                34.0,
            ),
            "Cancel Scan",
            None,
            false,
            UiAction::CancelDiskScan,
        );
        return;
    }

    if state.disk_tree.is_none() {
        p.draw_text(
            "Click any drive above or 'Scan User Folder' to analyze disk usage with interactive Treemap visualization.",
            Rect::new(left_card.x + 24.0, left_card.y + left_card.h * 0.42, left_card.w - 48.0, 44.0),
            13.5,
            FontWeight::Regular,
            pal.text_muted,
            TextAlign::Center,
        );
        return;
    }

    let cur_folder = state.disk_current_folder;
    let (cur_path, cur_alloc, cur_files, tiles, children, largest) = {
        let tree = state.disk_tree.as_ref().unwrap();
        let n = tree.nodes[cur_folder as usize];
        let tm_bounds = TreemapRect {
            x: left_card.x + 12.0,
            y: left_card.y + 42.0,
            w: (left_card.w - 24.0).max(10.0),
            h: (left_card.h - 54.0).max(10.0),
        };
        let tiles = if state.disk_view == DiskViewMode::Treemap {
            compute_treemap(tree, cur_folder, tm_bounds, 36)
        } else {
            Vec::new()
        };
        let children: Vec<(u32, String, u64, u32, bool)> = tree
            .children_sorted(cur_folder, DiskSort::Allocated, false)
            .into_iter()
            .take(14)
            .map(|id| {
                let cn = tree.nodes[id as usize];
                (
                    id,
                    tree.name_of(id).to_string(),
                    cn.allocated,
                    cn.files,
                    cn.is_folder(),
                )
            })
            .collect();
        let largest: Vec<(String, u64)> = tree
            .largest_files(cur_folder, 14, None, None)
            .into_iter()
            .map(|id| {
                (
                    tree.name_of(id).to_string(),
                    tree.nodes[id as usize].allocated,
                )
            })
            .collect();
        (
            tree.path_of(cur_folder),
            n.allocated,
            n.files,
            tiles,
            children,
            largest,
        )
    };

    p.draw_text(
        &format!(
            "{cur_path}  •  {} on disk  •  {} files",
            format_bytes(cur_alloc),
            format_int_commas(cur_files as u64)
        ),
        Rect::new(
            left_card.x + 14.0,
            left_card.y + 12.0,
            left_card.w - 28.0,
            22.0,
        ),
        12.5,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );

    match state.disk_view {
        DiskViewMode::Treemap => {
            for tile in tiles {
                let rc = Rect::new(
                    tile.rect.x + 1.5,
                    tile.rect.y + 1.5,
                    (tile.rect.w - 3.0).max(1.0),
                    (tile.rect.h - 3.0).max(1.0),
                );
                let base_col = TREEMAP_PALETTE[tile.color_index % TREEMAP_PALETTE.len()];
                let hovered = rc.contains(state.mouse_x, state.mouse_y);
                let fill = if hovered {
                    base_col.lerp(ColorRgba::rgb(255, 255, 255), 0.16)
                } else {
                    base_col.with_alpha(if pal.is_dark { 210 } else { 228 })
                };
                p.fill_rounded_rect(rc, 6.0, fill);
                if rc.w > 54.0 && rc.h > 28.0 {
                    p.draw_text(
                        &tile.name,
                        Rect::new(rc.x + 6.0, rc.y + 4.0, rc.w - 12.0, 18.0),
                        11.5,
                        FontWeight::SemiBold,
                        ColorRgba::rgb(255, 255, 255),
                        TextAlign::Left,
                    );
                    if rc.h > 44.0 {
                        p.draw_text(
                            &format!(
                                "{} ({:.1}%)",
                                format_bytes(tile.allocated),
                                tile.share_percent
                            ),
                            Rect::new(rc.x + 6.0, rc.y + 22.0, rc.w - 12.0, 16.0),
                            10.5,
                            FontWeight::Regular,
                            ColorRgba::rgba(255, 255, 255, 220),
                            TextAlign::Left,
                        );
                    }
                }
                if tile.is_folder {
                    state.hit_targets.push(HitTarget {
                        rect: rc,
                        action: UiAction::NavigateDiskFolder(tile.node_id),
                        label: tile.name,
                    });
                }
            }
        }
        DiskViewMode::Folders => {
            let mut ry = left_card.y + 42.0;
            for (i, (id, name, alloc, files, is_dir)) in children.into_iter().enumerate() {
                if ry + 26.0 > left_card.bottom() - 8.0 {
                    break;
                }
                let row = Rect::new(left_card.x + 10.0, ry, left_card.w - 20.0, 26.0);
                if i % 2 == 1 {
                    p.fill_rounded_rect(row, 5.0, pal.row_alt_bg);
                }
                let frac = (alloc as f32 / cur_alloc.max(1) as f32).clamp(0.0, 1.0);
                p.draw_text(
                    &name,
                    Rect::new(row.x + 8.0, row.y, row.w - 240.0, row.h),
                    12.0,
                    if is_dir {
                        FontWeight::SemiBold
                    } else {
                        FontWeight::Regular
                    },
                    pal.text_primary,
                    TextAlign::Left,
                );
                p.draw_linear_progress(
                    Rect::new(row.right() - 220.0, row.y + 9.0, 90.0, 8.0),
                    frac,
                    pal.fly_track,
                    pal.accent_primary,
                );
                p.draw_text(
                    &format!(
                        "{} ({})",
                        format_bytes(alloc),
                        format_int_commas(files as u64)
                    ),
                    Rect::new(row.right() - 122.0, row.y, 114.0, row.h),
                    11.5,
                    FontWeight::Regular,
                    pal.text_secondary,
                    TextAlign::Right,
                );
                if is_dir {
                    state.hit_targets.push(HitTarget {
                        rect: row,
                        action: UiAction::NavigateDiskFolder(id),
                        label: name,
                    });
                }
                ry += 28.0;
            }
        }
        DiskViewMode::LargeFiles => {
            let mut ry = left_card.y + 42.0;
            for (i, (name, alloc)) in largest.into_iter().enumerate() {
                if ry + 26.0 > left_card.bottom() - 8.0 {
                    break;
                }
                let row = Rect::new(left_card.x + 10.0, ry, left_card.w - 20.0, 26.0);
                if i % 2 == 1 {
                    p.fill_rounded_rect(row, 5.0, pal.row_alt_bg);
                }
                p.draw_text(
                    &name,
                    Rect::new(row.x + 8.0, row.y, row.w - 110.0, row.h),
                    12.0,
                    FontWeight::Regular,
                    pal.text_primary,
                    TextAlign::Left,
                );
                p.draw_text(
                    &format_bytes(alloc),
                    Rect::new(row.right() - 96.0, row.y, 88.0, row.h),
                    12.0,
                    FontWeight::SemiBold,
                    pal.accent_text,
                    TextAlign::Right,
                );
                ry += 28.0;
            }
        }
    }

    // Right File Types list
    let mut ty = right_card.y + 42.0;
    for (idx, ft) in state.disk_file_types.iter().take(12).enumerate() {
        if ty + 26.0 > right_card.bottom() - 8.0 {
            break;
        }
        let col = TREEMAP_PALETTE[idx % TREEMAP_PALETTE.len()];
        p.fill_rounded_rect(
            Rect::new(right_card.x + 14.0, ty + 7.0, 10.0, 10.0),
            3.0,
            col,
        );
        let ext_lbl = if ft.extension.is_empty() {
            "(none)"
        } else {
            &ft.extension
        };
        p.draw_text(
            ext_lbl,
            Rect::new(right_card.x + 30.0, ty, 72.0, 24.0),
            12.0,
            FontWeight::SemiBold,
            pal.text_primary,
            TextAlign::Left,
        );
        p.draw_linear_progress(
            Rect::new(
                right_card.x + 104.0,
                ty + 9.0,
                (right_card.w - 196.0).max(20.0),
                6.0,
            ),
            (ft.share_percent / 100.0) as f32,
            pal.fly_track,
            col,
        );
        p.draw_text(
            &format_bytes(ft.allocated),
            Rect::new(right_card.right() - 86.0, ty, 74.0, 24.0),
            11.5,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Right,
        );
        ty += 28.0;
    }
}

fn render_cleanup(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    draw_button(
        p,
        state,
        pal,
        Rect::new(area.x, area.y, 130.0, 34.0),
        "Scan Again",
        Some(IconKind::Refresh),
        false,
        UiAction::ScanCleanup,
    );
    draw_button(
        p,
        state,
        pal,
        Rect::new(area.x + 140.0, area.y, 150.0, 34.0),
        "Clean Selected",
        Some(IconKind::Trash),
        true,
        UiAction::RunCleanup,
    );

    let card = Rect::new(area.x, area.y + 46.0, area.w, (area.h - 46.0).max(160.0));
    p.draw_card(card, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    let mut ry = card.y + 16.0;
    for cat in CleanupCategory::ALL {
        let checked = state.cleanup_selected.contains(&cat);
        let res = state.cleanup_results.iter().find(|r| r.category == cat);
        let row = Rect::new(card.x + 16.0, ry, card.w - 32.0, 48.0);
        if row.contains(state.mouse_x, state.mouse_y) {
            p.fill_rounded_rect(row, RADIUS_SM, pal.hover_bg);
        }

        // Checkbox
        let cb = Rect::new(row.x + 8.0, row.y + 15.0, 18.0, 18.0);
        if checked {
            p.fill_rounded_rect(cb, 4.0, pal.accent_primary);
            p.draw_icon(IconKind::Check, cb.inset(2.0), pal.on_accent);
        } else {
            p.fill_rounded_rect(cb, 4.0, pal.input_bg);
            p.stroke_rounded_rect(cb, 4.0, 1.5, pal.input_border);
        }

        p.draw_text(
            cat.name(),
            Rect::new(row.x + 36.0, row.y + 4.0, 220.0, 22.0),
            13.0,
            FontWeight::SemiBold,
            pal.text_primary,
            TextAlign::Left,
        );
        if cat.needs_admin() {
            let adm = Rect::new(row.x + 260.0, row.y + 6.0, 62.0, 20.0);
            p.fill_rounded_rect(adm, 6.0, pal.badge_warn_bg);
            p.draw_text(
                "Admin",
                adm,
                10.5,
                FontWeight::SemiBold,
                pal.badge_warn_fg,
                TextAlign::Center,
            );
        }
        let info_str = match res {
            Some(r) if r.status == CleanupStatus::NeedsAdmin => {
                "Administrator scan required".to_string()
            }
            Some(r) if r.status == CleanupStatus::WaitingForRestart => {
                "Waiting for Windows restart".to_string()
            }
            Some(r) => format!(
                "{} • {} files (kept: {} recent, {} in-use, {} links)",
                format_bytes(r.bytes),
                format_int_commas(r.files),
                r.recent,
                r.in_use,
                r.links
            ),
            None => "Not scanned yet".to_string(),
        };
        p.draw_text(
            &info_str,
            Rect::new(row.x + 36.0, row.y + 25.0, row.w - 50.0, 18.0),
            11.5,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Left,
        );

        state.hit_targets.push(HitTarget {
            rect: row,
            action: UiAction::ToggleCleanupCat(cat),
            label: cat.name().to_string(),
        });
        ry += 54.0;
    }
}

fn render_startup(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    draw_button(
        p,
        state,
        pal,
        Rect::new(area.x, area.y, 110.0, 34.0),
        "Refresh",
        Some(IconKind::Refresh),
        false,
        UiAction::RefreshStartup,
    );
    draw_button(
        p,
        state,
        pal,
        Rect::new(area.x + 120.0, area.y, 146.0, 34.0),
        if state.startup_enabled_only {
            "Enabled Only: ON"
        } else {
            "Enabled Only: OFF"
        },
        None,
        state.startup_enabled_only,
        UiAction::ToggleStartupFilterEnabled,
    );
    draw_button(
        p,
        state,
        pal,
        Rect::new(area.x + 276.0, area.y, 190.0, 34.0),
        if state.startup_hide_windows_tasks {
            "Hide Win Tasks: ON"
        } else {
            "Hide Win Tasks: OFF"
        },
        None,
        state.startup_hide_windows_tasks,
        UiAction::ToggleStartupFilterWinTasks,
    );

    let card = Rect::new(area.x, area.y + 46.0, area.w, (area.h - 46.0).max(160.0));
    p.draw_card(card, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    let mut ry = card.y + 14.0;
    let visible: Vec<(usize, &minimalad_startup::StartupItem)> = state
        .startup_items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            (!state.startup_enabled_only || it.state == StartupState::Enabled)
                && (!state.startup_hide_windows_tasks || !it.is_windows_task)
        })
        .collect();

    if visible.is_empty() {
        p.draw_text(
            "No startup items match current filters.",
            Rect::new(card.x + 20.0, ry + 20.0, card.w - 40.0, 24.0),
            13.0,
            FontWeight::Regular,
            pal.text_muted,
            TextAlign::Left,
        );
        return;
    }

    let mut toggle_hits = Vec::new();
    for (row_idx, (orig_idx, item)) in visible.into_iter().take(12).enumerate() {
        if ry + 34.0 > card.bottom() - 10.0 {
            break;
        }
        let row = Rect::new(card.x + 12.0, ry, card.w - 24.0, 32.0);
        if row_idx % 2 == 1 {
            p.fill_rounded_rect(row, 6.0, pal.row_alt_bg);
        }
        p.draw_text(
            &item.name,
            Rect::new(row.x + 8.0, row.y, 180.0, row.h),
            12.5,
            FontWeight::SemiBold,
            pal.text_primary,
            TextAlign::Left,
        );
        let (sbg, sfg, stxt) = match item.signature {
            SignatureStatus::Valid => (pal.badge_ok_bg, pal.badge_ok_fg, "Signed"),
            SignatureStatus::NotSigned => (pal.badge_warn_bg, pal.badge_warn_fg, "Unsigned"),
            SignatureStatus::Invalid => (
                pal.badge_warn_bg,
                ColorRgba::rgb(0xEF, 0x44, 0x44),
                "Invalid",
            ),
            SignatureStatus::NotChecked => {
                (pal.badge_neutral_bg, pal.badge_neutral_fg, "Unchecked")
            }
        };
        let s_rc = Rect::new(row.x + 196.0, row.y + 5.0, 78.0, 22.0);
        p.fill_rounded_rect(s_rc, 6.0, sbg);
        p.draw_text(
            stxt,
            s_rc,
            10.5,
            FontWeight::SemiBold,
            sfg,
            TextAlign::Center,
        );

        p.draw_text(
            &format!("{:?}", item.source),
            Rect::new(row.x + 284.0, row.y, 140.0, row.h),
            11.5,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Left,
        );
        let cmd_preview = item.target_file.as_deref().unwrap_or(&item.command);
        p.draw_text(
            cmd_preview,
            Rect::new(row.x + 430.0, row.y, (row.w - 530.0).max(40.0), row.h),
            11.0,
            FontWeight::Regular,
            pal.text_muted,
            TextAlign::Left,
        );

        let btn_rc = Rect::new(row.right() - 88.0, row.y + 3.0, 80.0, 26.0);
        let lbl = if item.state == StartupState::Enabled {
            "Disable"
        } else {
            "Enable"
        };
        let can = item.can_switch();
        p.fill_rounded_rect(
            btn_rc,
            6.0,
            if can {
                pal.secondary_button_bg
            } else {
                pal.badge_neutral_bg
            },
        );
        p.draw_text(
            lbl,
            btn_rc,
            11.5,
            FontWeight::SemiBold,
            if can {
                pal.secondary_button_fg
            } else {
                pal.text_muted
            },
            TextAlign::Center,
        );
        if can {
            toggle_hits.push((btn_rc, orig_idx, lbl.to_string()));
        }
        ry += 36.0;
    }
    for (rc, orig_idx, lbl) in toggle_hits {
        state.hit_targets.push(HitTarget {
            rect: rc,
            action: UiAction::ToggleStartupItem(orig_idx),
            label: lbl,
        });
    }
}

fn render_screenshot(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    // Capture & Export Action Toolbar
    let bar = Rect::new(area.x, area.y, area.w, 56.0);
    p.draw_card(bar, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    let mut bx = bar.x + 12.0;
    let by = bar.y + 11.0;
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 152.0, 34.0),
        "Capture Screen (F1)",
        Some(IconKind::Screenshot),
        true,
        UiAction::TakeScreenshot,
    );
    bx += 160.0;
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 182.0, 34.0),
        "Recognize Text (OCR)",
        Some(IconKind::Search),
        false,
        UiAction::RunOcrOnLastCapture,
    );
    bx += 190.0;
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 86.0, 34.0),
        "Copy",
        None,
        false,
        UiAction::CopyLastCapture,
    );
    bx += 94.0;
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 96.0, 34.0),
        "Save PNG",
        None,
        false,
        UiAction::SaveLastCapturePng,
    );
    bx += 104.0;
    draw_button(
        p,
        state,
        pal,
        Rect::new(bx, by, 96.0, 34.0),
        "Save PDF",
        None,
        false,
        UiAction::SaveLastCapturePdf,
    );

    // Annotation Tool Palette Row
    let tools_y = bar.bottom() + SPACE_3;
    let tools = [
        (AnnotationTool::Shape, "Shape"),
        (AnnotationTool::Line, "Arrow"),
        (AnnotationTool::Pencil, "Pencil"),
        (AnnotationTool::Highlighter, "Highlight"),
        (AnnotationTool::Mosaic, "Mosaic/Blur"),
        (AnnotationTool::Text, "Text"),
        (AnnotationTool::Eraser, "Eraser"),
        (AnnotationTool::ColorPicker, "Picker"),
    ];
    let mut tx = area.x;
    for &(tool, lbl) in &tools {
        let w = 88.0;
        draw_button(
            p,
            state,
            pal,
            Rect::new(tx, tools_y, w, 30.0),
            lbl,
            None,
            state.active_tool == tool,
            UiAction::SelectAnnotationTool(tool),
        );
        tx += w + 6.0;
    }

    // Preview + Offline WinRT OCR Result
    let body_y = tools_y + 40.0;
    let body_h = (area.bottom() - body_y).max(160.0);
    let left_w = (area.w - SPACE_3) * 0.58;
    let right_w = area.w - left_w - SPACE_3;

    let preview = Rect::new(area.x, body_y, left_w, body_h);
    p.draw_card(
        preview,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );
    let info = match &state.last_capture {
        Some(f) => format!(
            "Captured {} × {} physical pixels  •  Tool: {:?}  •  SIMD: {:?}",
            f.width,
            f.height,
            state.active_tool,
            minimalad_capture::detect_simd_capability()
        ),
        None => {
            "Press F1 or click Capture Screen to start region/window/scrolling capture.".to_string()
        }
    };
    p.draw_text(
        &info,
        Rect::new(preview.x + 16.0, preview.y + 14.0, preview.w - 32.0, 24.0),
        12.5,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );
    if let Some(frame) = &state.last_capture {
        let img_dst = Rect::new(
            preview.x + 14.0,
            preview.y + 44.0,
            preview.w - 28.0,
            (preview.h - 58.0).max(80.0),
        );
        p.fill_rounded_rect(img_dst, 6.0, pal.bg_sidebar);
        p.draw_bgra_image(&frame.data, frame.width, frame.height, img_dst.inset(4.0));
    } else {
        p.draw_text_ex(
            "Supports Rectangle, Ellipse, Arrow, Polyline, Pencil, Highlighter, SIMD Mosaic/Blur/Blackout, Text, Eraser, Undo/Redo, Color Picker, Pinned Image, Scrolling Capture (50M-px PDF safety), PNG/JPEG/BMP/A4 PDF.",
            Rect::new(preview.x + 16.0, preview.y + 48.0, preview.w - 32.0, 96.0),
            12.5,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Left,
            true,
            false,
        );
    }

    let ocr_card = Rect::new(preview.right() + SPACE_3, body_y, right_w, body_h);
    p.draw_card(
        ocr_card,
        RADIUS_MD,
        pal.bg_card,
        pal.border_subtle,
        pal.is_dark,
    );
    let lang_list: String = if state.ocr_languages.is_empty() {
        "Offline WinRT OCR (lazy init)".to_string()
    } else {
        let tags: Vec<&str> = state.ocr_languages.iter().map(|l| l.tag.as_str()).collect();
        format!("Offline WinRT OCR: {}", tags.join(", "))
    };
    p.draw_text(
        &lang_list,
        Rect::new(
            ocr_card.x + 14.0,
            ocr_card.y + 14.0,
            ocr_card.w - 28.0,
            22.0,
        ),
        12.5,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );
    p.draw_text_ex(
        if state.ocr_result_text.is_empty() {
            "Capture a screenshot and click Recognize Text (OCR) to extract offline text in English, French, or Simplified Chinese."
        } else {
            &state.ocr_result_text
        },
        Rect::new(ocr_card.x + 14.0, ocr_card.y + 44.0, ocr_card.w - 28.0, ocr_card.h - 56.0),
        12.0,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Left,
        true,
        false,
    );
}

fn render_recording(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    let card = Rect::new(area.x, area.y, area.w, 260.0);
    p.draw_card(card, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    p.draw_icon(
        IconKind::Recording,
        Rect::new(card.x + 20.0, card.y + 20.0, 26.0, 26.0),
        if state.recording_active {
            ColorRgba::rgb(0xEF, 0x44, 0x44)
        } else {
            pal.accent_primary
        },
    );
    p.draw_text(
        "GPU-Accelerated Screen Recording (Media Foundation H.264 + WASAPI Loopback AAC)",
        Rect::new(card.x + 56.0, card.y + 20.0, card.w - 76.0, 26.0),
        15.0,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );

    let elapsed = state
        .recording_started
        .map(|t| {
            let s = t.elapsed().as_secs();
            format!("{:02}:{:02}", s / 60, s % 60)
        })
        .unwrap_or_else(|| "00:00".to_string());

    // Floating-style dark recording bar preview right inside the panel
    let bar = Rect::new(
        card.x + 20.0,
        card.y + 68.0,
        (card.w - 40.0).min(640.0),
        54.0,
    );
    p.fill_rounded_rect(bar, RADIUS_MD, ColorRgba::rgb(0x1A, 0x22, 0x33));
    p.fill_circle(
        bar.x + 24.0,
        bar.y + 27.0,
        6.0,
        if state.recording_active {
            ColorRgba::rgb(0xEF, 0x44, 0x44)
        } else {
            ColorRgba::rgb(0x94, 0xA3, 0xB8)
        },
    );
    p.draw_text(
        &elapsed,
        Rect::new(bar.x + 40.0, bar.y, 70.0, bar.h),
        15.0,
        FontWeight::Bold,
        ColorRgba::rgb(255, 255, 255),
        TextAlign::Left,
    );

    draw_custom_button(
        p,
        state,
        Rect::new(bar.x + 124.0, bar.y + 10.0, 120.0, 34.0),
        if state.recording_active {
            "Stop (Ctrl+F1)"
        } else {
            "Start (Ctrl+F1)"
        },
        if state.recording_active {
            ColorRgba::rgb(0xEF, 0x44, 0x44)
        } else {
            ColorRgba::rgb(0x10, 0xB9, 0x81)
        },
        ColorRgba::rgb(255, 255, 255),
        UiAction::ToggleRecording,
    );
    draw_custom_button(
        p,
        state,
        Rect::new(bar.x + 254.0, bar.y + 10.0, 88.0, 34.0),
        &format!("{} FPS", state.recording_fps),
        ColorRgba::rgb(0x2D, 0x37, 0x48),
        ColorRgba::rgb(255, 255, 255),
        UiAction::ToggleRecordingFps,
    );
    draw_custom_button(
        p,
        state,
        Rect::new(bar.x + 352.0, bar.y + 10.0, 118.0, 34.0),
        if state.recording_audio_enabled {
            "Audio: System"
        } else {
            "Audio: Muted"
        },
        ColorRgba::rgb(0x2D, 0x37, 0x48),
        ColorRgba::rgb(255, 255, 255),
        UiAction::ToggleRecordingAudio,
    );
    draw_custom_button(
        p,
        state,
        Rect::new(bar.x + 480.0, bar.y + 10.0, 144.0, 34.0),
        &format!("Pointer: {}", state.recording_mouse_effect.as_str()),
        ColorRgba::rgb(0x2D, 0x37, 0x48),
        ColorRgba::rgb(255, 255, 255),
        UiAction::CycleMouseEffect,
    );

    p.draw_text_ex(
        "Prioritizes hardware H.264 encoders (Intel Quick Sync / NVIDIA NVENC / AMD VCE) with automatic software fallback. Canceled recordings move safely to Recycle Bin.",
        Rect::new(card.x + 20.0, card.y + 144.0, card.w - 40.0, 64.0),
        12.5,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Left,
        true,
        false,
    );
}

fn render_settings(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    let card = Rect::new(area.x, area.y, area.w, area.h.min(520.0));
    p.draw_card(card, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    p.draw_text(
        state.language.get("SettingsTitle"),
        Rect::new(card.x + 20.0, card.y + 16.0, 360.0, 26.0),
        16.0,
        FontWeight::SemiBold,
        pal.text_primary,
        TextAlign::Left,
    );

    // Theme Picker Cards
    p.draw_text(
        "Theme",
        Rect::new(card.x + 20.0, card.y + 56.0, 120.0, 22.0),
        13.0,
        FontWeight::SemiBold,
        pal.text_secondary,
        TextAlign::Left,
    );
    let mut tx = card.x + 20.0;
    for t in AppTheme::ALL {
        let rc = Rect::new(tx, card.y + 84.0, 140.0, 52.0);
        let tp = t.palette();
        p.fill_rounded_rect(rc, RADIUS_SM, tp.bg_primary);
        p.stroke_rounded_rect(
            rc,
            RADIUS_SM,
            if state.prefs.theme == t { 2.5 } else { 1.0 },
            if state.prefs.theme == t {
                pal.accent_primary
            } else {
                tp.border_subtle
            },
        );
        p.fill_circle(rc.x + 22.0, rc.y + 26.0, 8.0, tp.accent_primary);
        p.draw_text(
            t.as_str(),
            Rect::new(rc.x + 40.0, rc.y, 90.0, rc.h),
            13.0,
            FontWeight::SemiBold,
            tp.text_primary,
            TextAlign::Left,
        );
        state.hit_targets.push(HitTarget {
            rect: rc,
            action: UiAction::SetTheme(t),
            label: t.as_str().to_string(),
        });
        tx += 152.0;
    }

    // Language Picker
    p.draw_text(
        "Language",
        Rect::new(card.x + 20.0, card.y + 154.0, 120.0, 22.0),
        13.0,
        FontWeight::SemiBold,
        pal.text_secondary,
        TextAlign::Left,
    );
    let mut lx = card.x + 20.0;
    for lang in Language::ALL {
        draw_button(
            p,
            state,
            pal,
            Rect::new(lx, card.y + 182.0, 130.0, 34.0),
            lang.display_name(),
            None,
            state.language == lang,
            UiAction::SetLanguage(lang),
        );
        lx += 142.0;
    }

    // Toggles
    let toggles = [
        (
            state.language.get("SettingsMicaToggle").to_string(),
            state.prefs.use_mica,
            UiAction::ToggleMica,
        ),
        (
            state.language.get("SettingsLowPowerToggle").to_string(),
            state.prefs.low_power_opaque,
            UiAction::ToggleLowPower,
        ),
        (
            state.language.get("SettingsReducedMotion").to_string(),
            state.prefs.reduced_motion,
            UiAction::ToggleReducedMotion,
        ),
        (
            state.language.get("DevOverlayToggle").to_string(),
            state.dev_overlay_open,
            UiAction::ToggleDevOverlay,
        ),
        (
            state.language.get("SettingsRecording60Fps").to_string(),
            state.recording_fps == 60,
            UiAction::ToggleRecordingFps,
        ),
    ];
    let mut ty = card.y + 240.0;
    for (lbl, on, act) in toggles {
        let row = Rect::new(card.x + 20.0, ty, card.w - 40.0, 40.0);
        p.draw_text(
            &lbl,
            Rect::new(row.x, row.y, row.w - 70.0, row.h),
            13.0,
            FontWeight::Regular,
            pal.text_primary,
            TextAlign::Left,
        );
        let sw = Rect::new(row.right() - 48.0, row.y + 9.0, 44.0, 22.0);
        p.fill_rounded_rect(
            sw,
            11.0,
            if on {
                pal.accent_primary
            } else {
                pal.fly_track
            },
        );
        p.fill_circle(
            if on { sw.right() - 11.0 } else { sw.x + 11.0 },
            sw.y + 11.0,
            8.0,
            pal.on_accent,
        );
        state.hit_targets.push(HitTarget {
            rect: row,
            action: act,
            label: lbl,
        });
        ty += 46.0;
    }
}

fn render_about(p: &mut Painter<'_>, state: &mut AppState, pal: &ThemePalette, area: Rect) {
    let card = Rect::new(area.x, area.y, area.w, 340.0);
    p.draw_card(card, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    let logo = Rect::new(card.x + 24.0, card.y + 24.0, 56.0, 56.0);
    p.fill_gradient_rounded_rect(
        logo,
        14.0,
        pal.accent_primary,
        pal.accent_primary,
        pal.accent_teal,
    );
    p.draw_icon(IconKind::ShieldCheck, logo.inset(10.0), pal.on_accent);

    p.draw_text(
        &format!("MinimalAD Rust Native v{APP_VERSION}"),
        Rect::new(logo.right() + 16.0, card.y + 24.0, card.w - 120.0, 28.0),
        20.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Left,
    );
    p.draw_text_ex(
        state.language.get("AboutSubtitle"),
        Rect::new(logo.right() + 16.0, card.y + 54.0, card.w - 120.0, 44.0),
        13.0,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Left,
        true,
        false,
    );

    let specs = [
        "Architecture: Rust Edition 2024 • Win32 • Direct3D 11 + DXGI Flip Model + Direct2D + DirectWrite".to_string(),
        "Zero Additional Runtime: Static CRT (+crt-static) • No .NET • No WebView2 • No Electron".to_string(),
        format!(
            "SIMD Capability: {:?} • Languages: English, Français, 简体中文 • Themes: Light, Sunny, Dark",
            minimalad_capture::detect_simd_capability()
        ),
        format!(
            "Startup Time: {:.1} ms • Security: Read-only WSC compliance (never disables Microsoft Defender)",
            state.startup_time_ms
        ),
    ];
    let mut sy = card.y + 116.0;
    for line in specs {
        p.draw_text(
            &line,
            Rect::new(card.x + 24.0, sy, card.w - 48.0, 24.0),
            12.5,
            FontWeight::Regular,
            pal.text_secondary,
            TextAlign::Left,
        );
        sy += 30.0;
    }

    draw_button(
        p,
        state,
        pal,
        Rect::new(card.x + 24.0, card.bottom() - 56.0, 170.0, 36.0),
        "Check GitHub Updates",
        Some(IconKind::Refresh),
        true,
        UiAction::CheckUpdates,
    );
}

/// Renders the macOS-Stats-style floating Performance Detail Panel (464 × 680 DIP).
pub fn render_performance_flyout(
    p: &mut Painter<'_>,
    state: &mut AppState,
    width: f32,
    height: f32,
) {
    state.flyout_hit_targets.clear();
    let pal = state.prefs.theme.palette();
    p.clear(pal.fly_bg);
    p.stroke_rounded_rect(
        Rect::new(0.0, 0.0, width, height),
        RADIUS_MD,
        1.0,
        pal.fly_border,
    );

    // Header with time range pills + pin + close button
    p.draw_text(
        "System Performance Monitor",
        Rect::new(16.0, 12.0, 195.0, 22.0),
        14.5,
        FontWeight::Bold,
        pal.fly_text,
        TextAlign::Left,
    );
    p.draw_text(
        &format!(
            "{} ms • Native Win32/NT/DXGI",
            state.config.performance_monitor.refresh_interval_ms
        ),
        Rect::new(16.0, 34.0, 195.0, 16.0),
        11.0,
        FontWeight::Regular,
        pal.fly_sub_text,
        TextAlign::Left,
    );
    let close_rc = Rect::new(width - 36.0, 14.0, 24.0, 24.0);
    p.fill_rounded_rect(close_rc, 6.0, pal.fly_pill_bg);
    p.draw_text(
        "×",
        close_rc,
        14.0,
        FontWeight::Bold,
        pal.fly_sub_text,
        TextAlign::Center,
    );
    state.flyout_hit_targets.push(HitTarget {
        rect: close_rc,
        action: UiAction::FlyoutClose,
        label: "Close Flyout".to_string(),
    });

    let pin_rc = Rect::new(width - 64.0, 14.0, 24.0, 24.0);
    p.fill_rounded_rect(
        pin_rc,
        6.0,
        if state.flyout_pinned {
            pal.accent_primary
        } else {
            pal.fly_pill_bg
        },
    );
    p.draw_icon(
        IconKind::Pin,
        pin_rc.inset(4.0),
        if state.flyout_pinned {
            pal.on_accent
        } else {
            pal.fly_sub_text
        },
    );
    state.flyout_hit_targets.push(HitTarget {
        rect: pin_rc,
        action: UiAction::FlyoutTogglePin,
        label: "Pin Flyout".to_string(),
    });

    let fly_ranges = [
        (HistoryRange::Seconds60, "60s"),
        (HistoryRange::Minutes5, "5m"),
        (HistoryRange::Minutes30, "30m"),
        (HistoryRange::Hours24, "24h"),
    ];
    let mut frx = pin_rc.x - 4.0;
    for &(r, lbl) in fly_ranges.iter().rev() {
        frx -= 36.0;
        let rc = Rect::new(frx, 14.0, 34.0, 24.0);
        let active = state.history_range == r;
        p.fill_rounded_rect(
            rc,
            6.0,
            if active {
                pal.accent_primary
            } else {
                pal.fly_pill_bg
            },
        );
        p.draw_text(
            lbl,
            rc,
            10.5,
            FontWeight::SemiBold,
            if active {
                pal.on_accent
            } else {
                pal.fly_sub_text
            },
            TextAlign::Center,
        );
        state.flyout_hit_targets.push(HitTarget {
            rect: rc,
            action: UiAction::SelectHistoryRange(r),
            label: lbl.to_string(),
        });
        frx -= 3.0;
    }

    let pts = state.history.query(state.history_range);
    let cpu_s: Vec<f32> = pts.iter().map(|x| x.cpu_percent).collect();
    let ram_s: Vec<f32> = pts.iter().map(|x| x.ram_percent).collect();
    let def_s: Vec<f32> = pts.iter().map(|x| x.defender_cpu_percent).collect();

    // CPU Card
    let c1 = Rect::new(14.0, 58.0, width - 28.0, 134.0);
    p.draw_card(c1, RADIUS_MD, pal.fly_card, pal.fly_border, pal.is_dark);
    p.draw_text(
        &format!("CPU  {:.2} GHz", state.perf.cpu_frequency_mhz / 1000.0),
        Rect::new(c1.x + 12.0, c1.y + 8.0, 200.0, 20.0),
        12.5,
        FontWeight::SemiBold,
        pal.fly_text,
        TextAlign::Left,
    );
    let cpu_col = metric_color(
        state.perf.cpu_percent,
        false,
        &state.config.performance_monitor,
    );
    p.draw_text(
        &format!("{:.1}%", state.perf.cpu_percent),
        Rect::new(c1.right() - 80.0, c1.y + 8.0, 68.0, 20.0),
        14.0,
        FontWeight::Bold,
        cpu_col,
        TextAlign::Right,
    );
    p.draw_area_chart(
        Rect::new(c1.x + 12.0, c1.y + 34.0, c1.w - 24.0, 54.0),
        &cpu_s,
        100.0,
        cpu_col,
        pal.grid_line,
    );
    let cores = &state.perf.per_core_cpu;
    if !cores.is_empty() {
        let cols = cores.len().min(4);
        let cw = (c1.w - 24.0 - (cols as f32 - 1.0) * 8.0) / cols as f32;
        for (i, &val) in cores.iter().take(4).enumerate() {
            let cx = c1.x + 12.0 + i as f32 * (cw + 8.0);
            p.draw_text(
                &format!("C{i} {:.0}%", val),
                Rect::new(cx, c1.y + 94.0, cw, 14.0),
                10.0,
                FontWeight::Regular,
                pal.fly_sub_text,
                TextAlign::Left,
            );
            p.draw_linear_progress(
                Rect::new(cx, c1.y + 112.0, cw, 5.0),
                val / 100.0,
                pal.fly_track,
                cpu_col,
            );
        }
    }

    // RAM + GPU Row
    let c2_y = c1.bottom() + 10.0;
    let half_w = (width - 38.0) * 0.5;
    let ram_c = Rect::new(14.0, c2_y, half_w, 108.0);
    p.draw_card(ram_c, RADIUS_MD, pal.fly_card, pal.fly_border, pal.is_dark);
    let ram_col = metric_color(
        state.perf.ram_percent,
        false,
        &state.config.performance_monitor,
    );
    p.draw_text(
        "RAM",
        Rect::new(ram_c.x + 12.0, ram_c.y + 8.0, 60.0, 18.0),
        12.5,
        FontWeight::SemiBold,
        pal.fly_text,
        TextAlign::Left,
    );
    p.draw_text(
        &format!("{:.1}%", state.perf.ram_percent),
        Rect::new(ram_c.right() - 72.0, ram_c.y + 8.0, 60.0, 18.0),
        13.5,
        FontWeight::Bold,
        ram_col,
        TextAlign::Right,
    );
    p.draw_text(
        &format!(
            "{:.1} / {:.1} GB",
            state.perf.ram_used_gb, state.perf.ram_total_gb
        ),
        Rect::new(ram_c.x + 12.0, ram_c.y + 28.0, ram_c.w - 24.0, 16.0),
        11.0,
        FontWeight::Regular,
        pal.fly_sub_text,
        TextAlign::Left,
    );
    p.draw_area_chart(
        Rect::new(ram_c.x + 12.0, ram_c.y + 52.0, ram_c.w - 24.0, 44.0),
        &ram_s,
        100.0,
        ram_col,
        pal.grid_line,
    );

    let gpu_c = Rect::new(ram_c.right() + 10.0, c2_y, half_w, 108.0);
    p.draw_card(gpu_c, RADIUS_MD, pal.fly_card, pal.fly_border, pal.is_dark);
    let gpu_pct = state.perf.gpu_percent.unwrap_or(0.0);
    let gpu_col = metric_color(gpu_pct, false, &state.config.performance_monitor);
    p.draw_text(
        "GPU",
        Rect::new(gpu_c.x + 12.0, gpu_c.y + 8.0, 60.0, 18.0),
        12.5,
        FontWeight::SemiBold,
        pal.fly_text,
        TextAlign::Left,
    );
    p.draw_text(
        &state
            .perf
            .gpu_percent
            .map(|g| format!("{g:.1}%"))
            .unwrap_or_else(|| "N/A".into()),
        Rect::new(gpu_c.right() - 72.0, gpu_c.y + 8.0, 60.0, 18.0),
        13.5,
        FontWeight::Bold,
        gpu_col,
        TextAlign::Right,
    );
    let vram_line = match (
        state.perf.gpu_vram_used_mb,
        state.perf.gpu_vram_total_mb,
        state.perf.gpu_temperature_c,
    ) {
        (Some(u), Some(t), Some(c)) => format!("{u:.0}/{t:.0} MB • {c:.0}°C"),
        (Some(u), Some(t), None) => format!("{u:.0}/{t:.0} MB"),
        _ => "VRAM N/A".into(),
    };
    p.draw_text(
        &vram_line,
        Rect::new(gpu_c.x + 12.0, gpu_c.y + 28.0, gpu_c.w - 24.0, 16.0),
        10.5,
        FontWeight::Regular,
        pal.fly_sub_text,
        TextAlign::Left,
    );
    p.draw_linear_progress(
        Rect::new(gpu_c.x + 12.0, gpu_c.y + 68.0, gpu_c.w - 24.0, 8.0),
        (state.perf.gpu_vram_percent.unwrap_or(0.0) / 100.0) as f32,
        pal.fly_track,
        gpu_col,
    );

    // SSD + Network Strip
    let io_c = Rect::new(14.0, ram_c.bottom() + 10.0, width - 28.0, 56.0);
    p.draw_card(io_c, RADIUS_MD, pal.fly_card, pal.fly_border, pal.is_dark);
    p.draw_text(
        "SSD / Disk",
        Rect::new(io_c.x + 12.0, io_c.y + 8.0, 160.0, 18.0),
        11.5,
        FontWeight::SemiBold,
        pal.fly_text,
        TextAlign::Left,
    );
    p.draw_text(
        &format!(
            "R {} W {}",
            format_rate(state.perf.disk_read_bytes_per_sec),
            format_rate(state.perf.disk_write_bytes_per_sec)
        ),
        Rect::new(io_c.x + 12.0, io_c.y + 28.0, 210.0, 18.0),
        11.0,
        FontWeight::Regular,
        pal.fly_sub_text,
        TextAlign::Left,
    );
    p.draw_text(
        "Network",
        Rect::new(io_c.x + 230.0, io_c.y + 8.0, 160.0, 18.0),
        11.5,
        FontWeight::SemiBold,
        pal.fly_text,
        TextAlign::Left,
    );
    p.draw_text(
        &format!(
            "↓ {} ↑ {}",
            format_rate(state.perf.net_download_bytes_per_sec),
            format_rate(state.perf.net_upload_bytes_per_sec)
        ),
        Rect::new(io_c.x + 230.0, io_c.y + 28.0, 200.0, 18.0),
        11.0,
        FontWeight::Regular,
        pal.fly_sub_text,
        TextAlign::Left,
    );

    // Microsoft Defender Dedicated Card
    let def_c = Rect::new(14.0, io_c.bottom() + 10.0, width - 28.0, 128.0);
    p.draw_card(def_c, RADIUS_MD, pal.fly_card, pal.fly_border, pal.is_dark);
    p.draw_text(
        "Microsoft Defender",
        Rect::new(def_c.x + 12.0, def_c.y + 10.0, 200.0, 20.0),
        12.5,
        FontWeight::SemiBold,
        pal.fly_text,
        TextAlign::Left,
    );
    let badge_rc = Rect::new(def_c.right() - 108.0, def_c.y + 8.0, 96.0, 22.0);
    p.fill_rounded_rect(badge_rc, 6.0, pal.badge_ok_bg);
    p.draw_text(
        &format!("{} • RTP", state.perf.defender_mode.as_str()),
        badge_rc,
        10.5,
        FontWeight::SemiBold,
        pal.badge_ok_fg,
        TextAlign::Center,
    );
    p.draw_text(
        &format!(
            "CPU {:.1}% • RAM {:.0} MB • 24h Avg {:.2}% / Peak {:.1}%",
            state.perf.defender_cpu_percent,
            state.perf.defender_memory_mb,
            state.perf.defender_24h_avg_cpu,
            state.perf.defender_24h_peak_cpu
        ),
        Rect::new(def_c.x + 12.0, def_c.y + 34.0, def_c.w - 24.0, 18.0),
        11.0,
        FontWeight::Regular,
        pal.fly_sub_text,
        TextAlign::Left,
    );
    let def_col = metric_color(
        state.perf.defender_cpu_percent,
        true,
        &state.config.performance_monitor,
    );
    p.draw_area_chart(
        Rect::new(def_c.x + 12.0, def_c.y + 56.0, def_c.w - 24.0, 58.0),
        &def_s,
        50.0,
        def_col,
        pal.grid_line,
    );

    // MinimalAD Self + Top Processes summary
    let top_c = Rect::new(
        14.0,
        def_c.bottom() + 10.0,
        width - 28.0,
        (height - def_c.bottom() - 24.0).max(120.0),
    );
    p.draw_card(top_c, RADIUS_MD, pal.fly_card, pal.fly_border, pal.is_dark);
    p.draw_text(
        &format!(
            "MinimalAD Self: {:.2}% CPU / {:.1} MB   •   Top Processes",
            state.perf.minimalad_cpu_percent, state.perf.minimalad_memory_mb
        ),
        Rect::new(top_c.x + 12.0, top_c.y + 10.0, top_c.w - 24.0, 18.0),
        11.5,
        FontWeight::SemiBold,
        pal.fly_text,
        TextAlign::Left,
    );
    let mut py = top_c.y + 34.0;
    for proc in state.perf.top_cpu_processes.iter().take(5) {
        if py + 22.0 > top_c.bottom() - 8.0 {
            break;
        }
        p.draw_text(
            &proc.name,
            Rect::new(top_c.x + 12.0, py, 220.0, 20.0),
            11.5,
            FontWeight::Regular,
            pal.fly_text,
            TextAlign::Left,
        );
        p.draw_text(
            &format!("{:.1}%  •  {:.0} MB", proc.cpu_percent, proc.working_set_mb),
            Rect::new(top_c.right() - 150.0, py, 138.0, 20.0),
            11.0,
            FontWeight::Regular,
            pal.fly_sub_text,
            TextAlign::Right,
        );
        py += 22.0;
    }
}

/// Renders the optional Developer Performance Overlay HUD (Section 9).
pub fn render_dev_overlay(p: &mut Painter<'_>, state: &mut AppState, width: f32, height: f32) {
    state.dev_hit_targets.clear();
    let m = &state.dev_metrics;
    let mb = 1024.0 * 1024.0;
    p.clear(ColorRgba::rgba(14, 18, 26, 240));
    p.stroke_rounded_rect(
        Rect::new(0.0, 0.0, width, height),
        10.0,
        1.5,
        ColorRgba::rgb(0x3B, 0x6F, 0xE0),
    );

    p.draw_text(
        "MinimalAD Developer Perf HUD",
        Rect::new(12.0, 10.0, width - 44.0, 20.0),
        12.5,
        FontWeight::Bold,
        ColorRgba::rgb(0x74, 0xE5, 0xD2),
        TextAlign::Left,
    );
    let close_rc = Rect::new(width - 30.0, 8.0, 22.0, 22.0);
    p.fill_rounded_rect(close_rc, 5.0, ColorRgba::rgba(255, 255, 255, 24));
    p.draw_text(
        "×",
        close_rc,
        13.0,
        FontWeight::Bold,
        ColorRgba::rgb(0xE8, 0xED, 0xF5),
        TextAlign::Center,
    );
    state.dev_hit_targets.push(HitTarget {
        rect: close_rc,
        action: UiAction::DevOverlayClose,
        label: "Close Dev HUD".to_string(),
    });
    let rows = [
        ("Process CPU", format!("{:.2}%", m.process_cpu_percent)),
        (
            "Private Bytes",
            format!("{:.2} MB", m.private_bytes as f64 / mb),
        ),
        (
            "Working Set",
            format!("{:.2} MB", m.working_set_bytes as f64 / mb),
        ),
        (
            "Private WS",
            format!("{:.2} MB", m.private_working_set_bytes as f64 / mb),
        ),
        (
            "Peak Memory",
            format!("{:.2} MB", m.peak_memory_bytes as f64 / mb),
        ),
        (
            "Threads / Handles",
            format!("{} / {}", m.thread_count, m.handle_count),
        ),
        (
            "GDI / USER Objs",
            format!("{} / {}", m.gdi_objects, m.user_objects),
        ),
        (
            "FPS / Frame / Render",
            format!(
                "{:.0} / {:.2}ms / {:.2}ms",
                m.fps, m.frame_time_ms, m.render_time_ms
            ),
        ),
        (
            "Sampling / IPC",
            format!(
                "{:.2}ms / {:.2}ms",
                m.cpu_sampling_time_ms, m.ipc_latency_ms
            ),
        ),
        (
            "Startup / Workers",
            format!("{:.0}ms / {}", m.startup_time_ms, m.active_workers),
        ),
    ];
    let mut y = 38.0;
    for (k, v) in rows {
        p.draw_text(
            k,
            Rect::new(12.0, y, 130.0, 18.0),
            11.0,
            FontWeight::Regular,
            ColorRgba::rgb(0xA9, 0xB5, 0xC7),
            TextAlign::Left,
        );
        p.draw_text(
            &v,
            Rect::new(142.0, y, width - 154.0, 18.0),
            11.0,
            FontWeight::SemiBold,
            ColorRgba::rgb(0xE8, 0xED, 0xF5),
            TextAlign::Right,
        );
        y += 20.0;
    }
    if height > y + 40.0 {
        p.draw_area_chart(
            Rect::new(12.0, y + 6.0, width - 24.0, (height - y - 18.0).max(24.0)),
            &state.dev_metrics_history,
            80.0,
            ColorRgba::rgb(0x10, 0xB9, 0x81),
            ColorRgba::rgba(255, 255, 255, 28),
        );
    }
}

/// Renders the Native Single-EXE Graphical Installer UI (Section 20).
pub fn render_installer_window(p: &mut Painter<'_>, state: &mut AppState, width: f32, height: f32) {
    state.hit_targets.clear();
    let pal = state.prefs.theme.palette();
    p.clear(pal.bg_primary);

    // Brand hero header
    let hdr = Rect::new(20.0, 20.0, width - 40.0, 96.0);
    p.fill_gradient_rounded_rect(
        hdr,
        RADIUS_LG,
        pal.hero_grad_start,
        pal.hero_grad_mid,
        pal.hero_grad_end,
    );
    let logo = Rect::new(hdr.x + 20.0, hdr.y + 20.0, 56.0, 56.0);
    p.fill_rounded_rect(logo, 14.0, pal.hero_primary_bg);
    p.draw_icon(IconKind::ShieldCheck, logo.inset(10.0), pal.hero_primary_fg);
    p.draw_text(
        state.language.get("InstallerTitle"),
        Rect::new(logo.right() + 16.0, hdr.y + 22.0, hdr.w - 110.0, 28.0),
        19.0,
        FontWeight::Bold,
        pal.hero_title,
        TextAlign::Left,
    );
    p.draw_text(
        &format!("Version v{APP_VERSION} • Single EXE • Zero .NET • Zero WebView2"),
        Rect::new(logo.right() + 16.0, hdr.y + 54.0, hdr.w - 110.0, 20.0),
        12.5,
        FontWeight::Regular,
        pal.hero_text,
        TextAlign::Left,
    );

    let card = Rect::new(
        20.0,
        hdr.bottom() + 16.0,
        width - 40.0,
        height - hdr.bottom() - 36.0,
    );
    p.draw_card(card, RADIUS_MD, pal.bg_card, pal.border_subtle, pal.is_dark);

    p.draw_text(
        state.language.get("InstallerPathLabel"),
        Rect::new(card.x + 20.0, card.y + 18.0, 240.0, 20.0),
        12.5,
        FontWeight::SemiBold,
        pal.text_secondary,
        TextAlign::Left,
    );
    let path_box = Rect::new(card.x + 20.0, card.y + 42.0, card.w - 40.0, 36.0);
    p.fill_rounded_rect(path_box, RADIUS_SM, pal.input_bg);
    p.stroke_rounded_rect(path_box, RADIUS_SM, 1.0, pal.input_border);
    p.draw_text(
        &state.installer_path,
        Rect::new(path_box.x + 12.0, path_box.y, path_box.w - 24.0, path_box.h),
        13.0,
        FontWeight::Regular,
        pal.text_primary,
        TextAlign::Left,
    );

    // Options
    let c1 = Rect::new(card.x + 20.0, path_box.bottom() + 18.0, card.w - 40.0, 30.0);
    draw_checkbox_row(
        p,
        state,
        pal,
        c1,
        state.language.get("InstallerServiceCheck"),
        state.installer_service,
        UiAction::InstallerToggleService,
    );
    let c2 = Rect::new(card.x + 20.0, c1.bottom() + 8.0, card.w - 40.0, 30.0);
    draw_checkbox_row(
        p,
        state,
        pal,
        c2,
        state.language.get("InstallerAutostartCheck"),
        state.installer_autostart,
        UiAction::InstallerToggleAutostart,
    );

    // Progress bar & feedback
    let prog_rc = Rect::new(card.x + 20.0, c2.bottom() + 22.0, card.w - 40.0, 8.0);
    p.draw_linear_progress(
        prog_rc,
        state.installer_progress,
        pal.fly_track,
        pal.accent_primary,
    );
    p.draw_text(
        &state.installer_status,
        Rect::new(card.x + 20.0, prog_rc.bottom() + 8.0, card.w - 40.0, 20.0),
        12.0,
        FontWeight::Regular,
        pal.text_secondary,
        TextAlign::Left,
    );

    // Buttons
    let by = card.bottom() - 56.0;
    let inst_lbl = state.language.get("InstallerInstallBtn").to_string();
    let port_lbl = state.language.get("InstallerPortableBtn").to_string();
    draw_button(
        p,
        state,
        pal,
        Rect::new(card.right() - 160.0, by, 140.0, 38.0),
        &inst_lbl,
        Some(IconKind::Check),
        true,
        UiAction::InstallerStartInstall,
    );
    draw_button(
        p,
        state,
        pal,
        Rect::new(card.right() - 316.0, by, 144.0, 38.0),
        &port_lbl,
        Some(IconKind::Folder),
        false,
        UiAction::InstallerRunPortable,
    );
}

/// Renders a crisp Direct2D preview of all 3 Taskbar Monitor modes (Compact / Standard / Graph)
/// for live Settings preview & automated visual QA verification.
pub fn render_taskbar_modes_preview(
    p: &mut Painter<'_>,
    state: &AppState,
    width: f32,
    _height: f32,
) {
    let pal = state.prefs.theme.palette();
    p.clear(pal.bg_primary);
    p.draw_text(
        "Windows 11 Taskbar Monitor — Compact / Standard / Graph Modes",
        Rect::new(20.0, 16.0, width - 40.0, 24.0),
        15.0,
        FontWeight::Bold,
        pal.text_primary,
        TextAlign::Left,
    );

    let pts = state.history.query(HistoryRange::Seconds60);
    let cpu_s: Vec<f32> = pts.iter().map(|x| x.cpu_percent).collect();
    let ram_s: Vec<f32> = pts.iter().map(|x| x.ram_percent).collect();
    let def_s: Vec<f32> = pts.iter().map(|x| x.defender_cpu_percent).collect();
    let cfg = &state.config.performance_monitor;

    let metrics = [
        (
            PerfMetricKind::Cpu,
            format!("{:.0}%", state.perf.cpu_percent),
            (state.perf.cpu_percent / 100.0) as f32,
            metric_color(state.perf.cpu_percent, false, cfg),
            &cpu_s,
        ),
        (
            PerfMetricKind::Ram,
            format!("{:.0}%", state.perf.ram_percent),
            (state.perf.ram_percent / 100.0) as f32,
            metric_color(state.perf.ram_percent, false, cfg),
            &ram_s,
        ),
        (
            PerfMetricKind::Def,
            format!("{:.1}%", state.perf.defender_cpu_percent),
            ((state.perf.defender_cpu_percent * 2.5) / 100.0) as f32,
            metric_color(state.perf.defender_cpu_percent, true, cfg),
            &def_s,
        ),
    ];

    let strip_bg = ColorRgba::rgb(0x18, 0x1C, 0x24);
    let labels = ["Compact Mode", "Standard Mode", "Graph Mode"];
    for (row, title) in labels.iter().enumerate() {
        let y = 56.0 + row as f32 * 76.0;
        p.draw_text(
            title,
            Rect::new(20.0, y, 130.0, 48.0),
            13.0,
            FontWeight::SemiBold,
            pal.text_secondary,
            TextAlign::Left,
        );
        let tb = Rect::new(160.0, y, (width - 180.0).min(420.0), 48.0);
        p.fill_rounded_rect(tb, 10.0, strip_bg);
        let slot_w = (tb.w - 24.0) / 3.0;
        for (i, (kind, val, frac, col, series)) in metrics.iter().enumerate() {
            let sx = tb.x + 12.0 + i as f32 * slot_w;
            match row {
                0 => {
                    p.draw_text(
                        &format!("{} {val}", kind.short_label()),
                        Rect::new(sx, tb.y, slot_w - 8.0, tb.h),
                        12.5,
                        FontWeight::Bold,
                        *col,
                        TextAlign::Center,
                    );
                }
                1 => {
                    p.draw_text(
                        kind.short_label(),
                        Rect::new(sx, tb.y + 6.0, slot_w * 0.5, 18.0),
                        11.0,
                        FontWeight::Regular,
                        ColorRgba::rgb(185, 198, 218),
                        TextAlign::Left,
                    );
                    p.draw_text(
                        val,
                        Rect::new(sx + slot_w * 0.4, tb.y + 6.0, slot_w * 0.52, 18.0),
                        12.0,
                        FontWeight::Bold,
                        *col,
                        TextAlign::Right,
                    );
                    p.draw_linear_progress(
                        Rect::new(sx, tb.y + 30.0, slot_w - 10.0, 6.0),
                        *frac,
                        ColorRgba::rgba(255, 255, 255, 45),
                        *col,
                    );
                }
                _ => {
                    p.draw_text(
                        kind.short_label(),
                        Rect::new(sx, tb.y + 6.0, 46.0, 16.0),
                        10.5,
                        FontWeight::Regular,
                        ColorRgba::rgb(185, 198, 218),
                        TextAlign::Left,
                    );
                    p.draw_text(
                        val,
                        Rect::new(sx, tb.y + 22.0, 48.0, 18.0),
                        12.0,
                        FontWeight::Bold,
                        *col,
                        TextAlign::Left,
                    );
                    p.draw_area_chart(
                        Rect::new(sx + 48.0, tb.y + 8.0, slot_w - 58.0, 32.0),
                        series,
                        100.0,
                        *col,
                        ColorRgba::rgba(255, 255, 255, 24),
                    );
                }
            }
        }
    }
}

fn draw_checkbox_row(
    p: &mut Painter<'_>,
    state: &mut AppState,
    pal: &ThemePalette,
    rect: Rect,
    label: &str,
    checked: bool,
    action: UiAction,
) {
    let cb = Rect::new(rect.x, rect.y + 6.0, 18.0, 18.0);
    if checked {
        p.fill_rounded_rect(cb, 4.0, pal.accent_primary);
        p.draw_icon(IconKind::Check, cb.inset(2.0), pal.on_accent);
    } else {
        p.fill_rounded_rect(cb, 4.0, pal.input_bg);
        p.stroke_rounded_rect(cb, 4.0, 1.5, pal.input_border);
    }
    p.draw_text(
        label,
        Rect::new(cb.right() + 10.0, rect.y, rect.w - 32.0, rect.h),
        13.0,
        FontWeight::Regular,
        pal.text_primary,
        TextAlign::Left,
    );
    state.hit_targets.push(HitTarget {
        rect,
        action,
        label: label.to_string(),
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_button(
    p: &mut Painter<'_>,
    state: &mut AppState,
    pal: &ThemePalette,
    rect: Rect,
    label: &str,
    icon: Option<IconKind>,
    primary: bool,
    action: UiAction,
) {
    let hovered = rect.contains(state.mouse_x, state.mouse_y);
    let pressed = hovered && state.mouse_down;
    let (base_bg, fg) = if primary {
        (pal.accent_primary, pal.on_accent)
    } else {
        (pal.secondary_button_bg, pal.secondary_button_fg)
    };
    p.fill_rounded_rect(rect, RADIUS_SM, base_bg);
    if pressed {
        p.fill_rounded_rect(rect, RADIUS_SM, pal.button_pressed_overlay);
    } else if hovered {
        p.fill_rounded_rect(rect, RADIUS_SM, pal.button_hover_overlay);
    }

    if let Some(ic) = icon {
        if label.is_empty() {
            p.draw_icon(
                ic,
                Rect::new(
                    rect.x + (rect.w - 16.0) * 0.5,
                    rect.y + (rect.h - 16.0) * 0.5,
                    16.0,
                    16.0,
                ),
                fg,
            );
        } else {
            p.draw_icon(
                ic,
                Rect::new(rect.x + 10.0, rect.y + (rect.h - 15.0) * 0.5, 15.0, 15.0),
                fg,
            );
            p.draw_text(
                label,
                Rect::new(rect.x + 30.0, rect.y, rect.w - 36.0, rect.h),
                12.0,
                FontWeight::SemiBold,
                fg,
                TextAlign::Left,
            );
        }
    } else {
        p.draw_text(
            label,
            rect.inset_xy(6.0, 0.0),
            12.0,
            FontWeight::SemiBold,
            fg,
            TextAlign::Center,
        );
    }

    state.hit_targets.push(HitTarget {
        rect,
        action,
        label: label.to_string(),
    });
}

fn draw_custom_button(
    p: &mut Painter<'_>,
    state: &mut AppState,
    rect: Rect,
    label: &str,
    bg: ColorRgba,
    fg: ColorRgba,
    action: UiAction,
) {
    let hovered = rect.contains(state.mouse_x, state.mouse_y);
    p.fill_rounded_rect(
        rect,
        RADIUS_SM,
        if hovered { bg.lerp(fg, 0.10) } else { bg },
    );
    p.draw_text(
        label,
        rect.inset_xy(8.0, 0.0),
        12.0,
        FontWeight::SemiBold,
        fg,
        TextAlign::Center,
    );
    state.hit_targets.push(HitTarget {
        rect,
        action,
        label: label.to_string(),
    });
}

fn metric_color(
    val: f64,
    is_defender: bool,
    cfg: &minimalad_core::config::PerformanceMonitorConfig,
) -> ColorRgba {
    let hex = if is_defender {
        MetricColorRules::defender_color_hex(
            val,
            &cfg.color_low,
            &cfg.color_medium,
            &cfg.color_high,
            &cfg.color_critical,
        )
    } else {
        MetricColorRules::general_color_hex(
            val,
            &cfg.color_low,
            &cfg.color_medium,
            &cfg.color_high,
            &cfg.color_critical,
        )
    };
    ColorRgba::parse_hex(hex).unwrap_or(ColorRgba::rgb(0x10, 0xB9, 0x81))
}
