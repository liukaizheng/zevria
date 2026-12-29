use crate::{
    actions,
    cli::Cli,
    controller::SessionController,
    engine::{EngineRuntime, LOG_FILE, LogGuard},
    ui::{assets::AppAssets, theme, window::DesktopWindow},
};
use gpui_kit::{AppContext as _, *};
use std::{cell::Cell, rc::Rc};

#[cfg(windows)]
fn application() -> anyhow::Result<Application> {
    use anyhow::Context as _;
    // Kit's convenience wrapper panics on backend initialization failure.
    // Surface the same backend's error to the launcher instead.
    let platform = gpui_windows::WindowsPlatform::new(false)
        .context("Could not initialize the Windows desktop backend")?;
    Ok(Application::with_platform(Rc::new(platform)))
}

#[cfg(target_os = "macos")]
fn application() -> anyhow::Result<Application> {
    Ok(gpui_kit::application())
}

#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AnyThread as _, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let mtm = MainThreadMarker::new().expect("GPUI starts on the AppKit main thread");
    // AppKit scales the whole canvas; the macOS export already has the Dock
    // footprint and continuous corners baked in.
    let data = NSData::with_bytes(include_bytes!("../assets/app-icon-macos.png"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) {
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: AppKit runs on the main thread and receives a non-null image.
        unsafe { app.setApplicationIconImage(Some(&icon)) };
    } else {
        tracing::warn!("Could not load the embedded Zevria Dock icon");
    }
}

pub fn run(cli: Cli) -> anyhow::Result<()> {
    #[cfg(windows)]
    zevria_foundation::windows_process::enable_desktop_capture();

    let workspace = cli.workspace()?;
    let mut config = zevria_host::Config::load().map_err(|e| format!("{e:#}"));
    let mut guard = None;
    let mut tokens = theme::Selection::System;
    if let Ok(loaded) = &config {
        match zevria_foundation::logging::init_named(loaded.log(), LOG_FILE).and_then(|log| {
            guard = Some(log);
            theme::prepare(loaded)
        }) {
            Ok(theme) => tokens = theme,
            Err(error) => config = Err(format!("{error:#}")),
        }
    }
    let runtime = EngineRuntime::new()?;
    let launch_error = Rc::new(Cell::new(None));
    let window_error = launch_error.clone();
    application()?
        .with_assets(AppAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            #[cfg(target_os = "macos")]
            set_dock_icon();
            gpui_kit::init(cx);
            theme::select(tokens, cx);
            actions::install(cx);
            cx.set_global(runtime);
            if let Some(guard) = guard {
                cx.set_global(LogGuard(Some(guard)));
            }
            let controller = cx.new(|cx| SessionController::new(config, workspace, cx));
            let initial_title =
                zevria_presentation::paths::window_title(controller.read(cx).workspace());
            let weak = controller.downgrade();
            cx.on_action(move |_: &actions::Quit, cx| {
                let _ = weak.update(cx, |this, cx| this.request_quit(cx));
            });
            // GPUI logical pixels; the minimum still fits two narrow panes.
            let initial_size = size(px(1240.), px(840.));
            let minimum_size = size(px(720.), px(520.));
            let traffic_light_position = cfg!(target_os = "macos").then(|| point(px(16.), px(13.)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    initial_size,
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some(initial_title.into()),
                    traffic_light_position,
                    ..gpui_kit::component::TitleBar::title_bar_options()
                }),
                window_min_size: Some(minimum_size),
                ..gpui_kit::component::TitleBar::window_options()
            };
            let open = gpui_kit::open_window(options, cx, {
                let controller = controller.clone();
                move |window, cx| cx.new(|cx| DesktopWindow::new(controller, window, cx))
            });
            let continue_session = cli.continue_session;
            cx.spawn(async move |cx| {
                let result = open.await;
                cx.update(|cx| match result {
                    Ok(_) => {
                        controller.update(cx, |this, cx| this.start_initial(continue_session, cx));
                        cx.activate(true);
                    }
                    Err(error) => {
                        tracing::error!("Could not open desktop window: {error:#}");
                        window_error.set(Some(error.context("Could not open desktop window")));
                        if cx.has_global::<LogGuard>() {
                            cx.global_mut::<LogGuard>().0.take();
                        }
                        cx.quit();
                    }
                });
            })
            .detach();
        });
    launch_error.take().map_or(Ok(()), Err)
}
