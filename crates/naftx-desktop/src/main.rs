//! `naftx-desktop`: the native renderer for a local `naftxd`.

// No console window behind the app in Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod backend;
mod state;
mod theme;
mod views;

use anyhow::{Context as _, Result, bail};
use gpui_kit::{AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use naftx_protocol::discovery;

const USAGE: &str = "usage: naftx-desktop [--thread <id>]";

/// The thread to select on launch, if one was requested.
fn parse_args(args: &[String]) -> Result<Option<String>> {
    match args {
        [] => Ok(None),
        [flag, id] if flag == "--thread" => Ok(Some(id.clone())),
        _ => bail!(USAGE),
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let initial_thread = parse_args(&args)?;
    let home = discovery::home_dir().context("no home directory; set NAFTX_HOME")?;
    // Connects to naftxd, starting it if necessary, without blocking the UI.
    let (updates, daemon) = backend::spawn(home);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::apply(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.on_app_quit(move |_| {
                // Done here, not in the returned future, which has a deadline.
                daemon.close();
                async {}
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1200.), px(760.)),
                    cx,
                ))),
                window_min_size: Some(size(px(820.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("NAFTX Code".into()),
                    ..TitlebarOptions::default()
                }),
                ..WindowOptions::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| app::Shell::new(updates, initial_thread, window, cx))
            });
            match opened {
                Ok(_) => cx.activate(true),
                Err(err) => {
                    eprintln!("naftx-desktop: could not open a window: {err:#}");
                    cx.quit();
                }
            }
        });
    Ok(())
}
