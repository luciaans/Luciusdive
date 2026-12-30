#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use futures::channel::mpsc;
use gpui_kit::{
    AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, point, px, size,
};
use lucius_widget::{
    engine::{Engine, Paths},
    ui::{self, Event, Widget},
};

fn main() {
    let paths = Paths::discover(std::env::args().skip(1)).expect("find the Lucius folders");
    let (events, inbox) = mpsc::unbounded();
    let engine = Engine::new(paths, {
        let events = events.clone();
        move |progress| {
            let _ = events.unbounded_send(Event::Progress(progress));
        }
    });
    let app = engine.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::theme(cx);
            let area = cx
                .primary_display()
                .map_or_else(Bounds::default, |display| display.visible_bounds());
            // The widget cuts this down to what it shows.
            let pill = size(px(ui::WIDTH), px(ui::HEIGHT));
            let origin = point(
                area.origin.x + (area.size.width - pill.width) / 2.,
                area.origin.y + px(18.),
            );
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, pill))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Lucius".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                // Always on top.
                kind: WindowKind::PopUp,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..ui::window_defaults()
            };
            let window = gpui_kit::open_window(options, cx, move |window, cx| {
                app.start();
                cx.new(|cx| Widget::new(app, events, inbox, window, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(error) = window.await {
                    eprintln!("Lucius: {error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    // The window is gone. Stop what this widget started before the process ends.
    engine.shutdown();
}
