mod audio;
mod project;
mod ui;

use gpui::{
    App, AppContext, Application, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions,
    px, size,
};

use ui::studio::*;

fn main() {
    // TEMPDBG allow eu-stack sampling
    unsafe extern "C" { fn prctl(op: i32, a: u64, b: u64, c: u64, d: u64) -> i32; }
    unsafe { prctl(0x59616d61, u64::MAX, 0, 0, 0); }
    Application::new().run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("space", TogglePlay, None),
            KeyBinding::new("ctrl-space", StopPlayback, None),
            KeyBinding::new("l", ToggleMode, None),
            KeyBinding::new("f5", ShowPlaylist, None),
            KeyBinding::new("f6", ShowChannelRack, None),
            KeyBinding::new("f7", ShowPianoRoll, None),
            KeyBinding::new("f8", ToggleBrowser, None),
            KeyBinding::new("f9", ToggleMixer, None),
            KeyBinding::new("f10", ToggleInspector, None),
            KeyBinding::new("ctrl-z", Undo, None),
            KeyBinding::new("ctrl-y", Redo, None),
            KeyBinding::new("ctrl-shift-z", Redo, None),
            KeyBinding::new("ctrl-n", NewProject, None),
            KeyBinding::new("ctrl-o", OpenProject, None),
            KeyBinding::new("ctrl-s", SaveProject, None),
            KeyBinding::new("ctrl-shift-s", SaveProjectAs, None),
            KeyBinding::new("ctrl-e", ExportWav, None),
            KeyBinding::new("ctrl-r", ToggleRecord, None),
            KeyBinding::new("ctrl-m", ToggleMetronome, None),
            KeyBinding::new("ctrl-t", ToggleTypingKeyboard, None),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());

        let bounds = Bounds::centered(None, size(px(1500.0), px(920.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Oxide Studio".into()),
                    ..Default::default()
                }),
                app_id: Some("oxide-studio".into()),
                window_min_size: Some(size(px(900.0), px(560.0))),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Studio::new(window, cx)),
        )
        .expect("failed to open window");
        cx.activate(true);
    });
}
