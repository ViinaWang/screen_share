// Release builds are GUI-subsystem apps (no console window).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod controller;
#[cfg(target_os = "linux")]
mod linux_controller;
mod logbuf;
mod platform;
mod prefs;
mod qr;
mod theme;
#[cfg(windows)]
mod tray;
mod ui;

use gpui_kit::component::{Theme, TitleBar};
use gpui_kit::*;
use platform::Config;

fn main() {
    #[cfg(windows)]
    {
        ss_core::init_dpi_awareness();
        ss_core::init_crypto();
    }

    let logs = logbuf::LogBuffer::default();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,str0m=warn,dimpl=warn,gpui=warn,gpui_pre=warn".into()),
        )
        .with_ansi(false)
        .with_target(false)
        .with_writer(logs.clone())
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("ss-net")
        .build()
        .expect("tokio runtime");
    let (cmd_tx, ui_rx) = controller::spawn(&rt);

    let cfg_path = Config::default_path();
    let cfg = Config::load_or_default(&cfg_path);

    let prefs_path = prefs::UiPrefs::path_next_to(&cfg_path);
    let prefs = prefs::UiPrefs::load(&prefs_path);

    gpui_kit::application().with_assets(assets::AppAssets).run(move |cx| {
        gpui_kit::init(cx);
        // No hidden/background window on Linux: closing the last one terminates the
        // desktop host and its portal publisher before returning from main.
        #[cfg(target_os = "linux")]
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        // Explicit theme (dark by default); the app deliberately ignores the Windows setting.
        theme::install(cx);
        Theme::change(prefs.theme.mode(), None, cx);
        // The title bar is drawn by the app (gpui-component `TitleBar`) so it follows the chosen
        // theme; the native caption would follow the system light/dark setting instead.
        let base = TitleBar::window_options();
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("Screen Share".into()),
                ..TitleBar::title_bar_options()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1180.), px(760.)),
                cx,
            ))),
            #[cfg(target_os = "linux")]
            app_id: Some("screen-share".into()),
            window_min_size: Some(size(px(900.), px(600.))),
            ..base
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| {
                let init = ui::AppInit {
                    cfg,
                    cfg_path,
                    cmd: cmd_tx,
                    ui_rx,
                    logs,
                    prefs,
                    prefs_path,
                };
                ui::AppView::new(init, window, cx)
            })
        })
        .expect("open window");
    });
    #[cfg(target_os = "linux")]
    linux_controller::shutdown(&rt);
    drop(rt);
}
