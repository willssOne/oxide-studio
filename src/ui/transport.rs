//! Top toolbar: menus, transport, tempo/swing, song position, pattern selector,
//! toggles, oscilloscope, CPU and master meter.

use gpui::{AnyElement, ClickEvent, Context, Window, div, point, prelude::*, px};

use crate::ui::live::Changed;

use super::{theme, widgets};
use crate::project::PlayMode;
use crate::ui::studio::{MenuItem, Param, Studio, Tab};

impl Studio {
    fn file_menu(&self) -> Vec<MenuItem> {
        vec![
            MenuItem::new("New project", |this, _, cx| this.new_project(cx)).shortcut("Ctrl+N"),
            MenuItem::new("Open…", |this, _, cx| this.open_dialog(cx)).shortcut("Ctrl+O"),
            MenuItem::separator(),
            MenuItem::new("Save", |this, _, cx| this.save(cx)).shortcut("Ctrl+S"),
            MenuItem::new("Save as…", |this, _, cx| this.save_as(cx)).shortcut("Ctrl+Shift+S"),
            MenuItem::separator(),
            MenuItem::new("Export song to WAV…", |this, _, cx| this.export_wav(cx))
                .shortcut("Ctrl+E"),
            MenuItem::separator(),
            MenuItem::new("Quit", |_, _, cx| cx.quit()).shortcut("Ctrl+Q"),
        ]
    }

    fn edit_menu(&self) -> Vec<MenuItem> {
        let mut undo = MenuItem::new("Undo", |this, _, cx| this.undo(cx)).shortcut("Ctrl+Z");
        if !self.can_undo() {
            undo.action = None;
        }
        let mut redo = MenuItem::new("Redo", |this, _, cx| this.redo(cx)).shortcut("Ctrl+Y");
        if !self.can_redo() {
            redo.action = None;
        }
        vec![
            undo,
            redo,
            MenuItem::separator(),
            MenuItem::new("New pattern", |this, _, cx| this.new_pattern(cx)),
            MenuItem::new("Clone pattern", |this, _, cx| {
                if let Some(i) = this.project.clone_pattern(this.selected_pattern) {
                    this.commit(cx);
                    this.select_pattern(i, cx);
                }
            }),
            MenuItem::new("Delete pattern", |this, _, cx| {
                this.project.remove_pattern(this.selected_pattern);
                this.selected_pattern = this.selected_pattern.saturating_sub(1);
                this.engine.set_pattern(this.selected_pattern);
                this.commit(cx);
            })
            .danger(),
        ]
    }

    fn view_menu(&self) -> Vec<MenuItem> {
        vec![
            MenuItem::new("Playlist", |this, _, cx| {
                this.tab = Tab::Playlist;
                cx.changed();
            })
            .shortcut("F5")
            .checked(self.tab == Tab::Playlist),
            MenuItem::new("Channel rack", |this, _, cx| {
                this.tab = Tab::ChannelRack;
                cx.changed();
            })
            .shortcut("F6")
            .checked(self.tab == Tab::ChannelRack),
            MenuItem::new("Piano roll", |this, _, cx| {
                this.tab = Tab::PianoRoll;
                cx.changed();
            })
            .shortcut("F7")
            .checked(self.tab == Tab::PianoRoll),
            MenuItem::separator(),
            MenuItem::new("Browser", |this, _, cx| {
                this.show_browser = !this.show_browser;
                cx.changed();
            })
            .shortcut("F8")
            .checked(self.show_browser),
            MenuItem::new("Mixer", |this, _, cx| {
                this.show_mixer = !this.show_mixer;
                cx.changed();
            })
            .shortcut("F9")
            .checked(self.show_mixer),
            MenuItem::new("Channel settings", |this, _, cx| {
                this.show_inspector = !this.show_inspector;
                cx.changed();
            })
            .shortcut("F10")
            .checked(self.show_inspector),
        ]
    }

    fn help_menu(&self) -> Vec<MenuItem> {
        let tip = |t: &'static str| MenuItem::new(t, move |this, _, cx| this.set_hint(t, cx));
        vec![
            tip("Space: play / stop  ·  L: pattern / song"),
            tip("Typing keyboard: Z–M and Q–P play notes, -/= octave"),
            tip("Ctrl+R: record typed notes while playing"),
            tip("Knobs: drag, wheel (Shift = fine), double-click resets"),
            tip("Right-click almost anything for more options"),
        ]
    }

    fn menu_button(
        &self,
        id: &'static str,
        label: &'static str,
        items: fn(&Studio) -> Vec<MenuItem>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px_2()
            .h(px(24.0))
            .flex()
            .items_center()
            .rounded(px(4.0))
            .text_size(px(theme::TEXT_SM))
            .text_color(theme::text_dim())
            .cursor_pointer()
            .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
            .child(label)
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                let pos = ev.position();
                let items = items(this);
                this.open_context_menu(point(pos.x - px(8.0), px(44.0)), items, cx);
            }))
    }

    pub fn render_transport(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let live = &self.live;
        let playing = live.playing;
        let pos = if playing { live.position } else { 0.0 };
        let (bar, beat, step) = if self.mode == PlayMode::Song || playing {
            (
                (pos / 16.0).floor() as u32 + 1,
                ((pos % 16.0) / 4.0).floor() as u32 + 1,
                (pos % 4.0).floor() as u32 + 1,
            )
        } else {
            (1, 1, 1)
        };
        // 1.0 at each beat, fading toward the next one
        let beat_pulse = if playing {
            1.0 - ((pos % 4.0) / 4.0) as f32
        } else {
            0.0
        };
        let current_beat = ((pos % 16.0) / 4.0).floor() as usize;
        let rec_on = self.recording;
        let pattern_name = self
            .project
            .patterns
            .get(self.selected_pattern)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let pattern_color = self
            .project
            .patterns
            .get(self.selected_pattern)
            .map_or(theme::accent(), |p| theme::color(p.color));
        let n_patterns = self.project.patterns.len();
        let (master_lv, master_hold) = self.meter_levels(0);
        let scope = live.scope.clone();
        let cpu = live.cpu;

        let well = || {
            div()
                .flex()
                .items_center()
                .gap_1()
                .h(px(34.0))
                .px_2()
                .rounded(px(6.0))
                .bg(theme::well())
                .border_1()
                .border_color(theme::border())
        };

        // ---- transport buttons
        let play_col = theme::green();
        let play = div()
            .id("play")
            .flex()
            .items_center()
            .justify_center()
            .size(px(26.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .border_1()
            .text_size(px(12.0))
            .when(playing, |d| {
                d.border_color(play_col)
                    .bg(theme::with_alpha(play_col, 0.12 + 0.25 * beat_pulse))
                    .text_color(play_col)
                    .child("❚❚")
            })
            .when(!playing, |d| {
                d.border_color(theme::border_strong())
                    .bg(theme::raised_gradient(theme::raised()))
                    .text_color(theme::text())
                    .hover(|s| s.border_color(play_col).text_color(play_col))
                    .child("▶")
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx)));
        let play = widgets::hint(play, "Play / pause (Space)", cx);
        let stop = widgets::hint(
            widgets::icon_button("stop", "■", false, theme::text())
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            "Stop and rewind",
            cx,
        );
        let rec_glow = if rec_on && playing {
            0.25 + 0.4 * beat_pulse
        } else {
            0.22
        };
        let rec = div()
            .id("rec")
            .flex()
            .items_center()
            .justify_center()
            .size(px(24.0))
            .rounded_full()
            .cursor_pointer()
            .border_1()
            .text_size(px(11.0))
            .when(rec_on, |d| {
                d.border_color(theme::red())
                    .bg(theme::with_alpha(theme::red(), rec_glow))
                    .text_color(theme::red())
            })
            .when(!rec_on, |d| {
                d.border_color(theme::border_strong())
                    .text_color(theme::text_faint())
                    .hover(|s| s.text_color(theme::red()))
            })
            .child("●")
            .on_click(cx.listener(|this, _, _, cx| {
                this.recording = !this.recording;
                let msg = if this.recording {
                    "Recording armed: play notes on the typing keyboard while playing"
                } else {
                    "Recording off"
                };
                this.toast(msg, cx);
            }));
        let rec = widgets::hint(
            rec,
            "Record typing-keyboard notes into the pattern (Ctrl+R)",
            cx,
        );

        let mode_btn =
            |id: &'static str, label: &'static str, m: PlayMode, cx: &mut Context<Self>| {
                let active = self.mode == m;
                div()
                    .id(id)
                    .px(px(7.0))
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::BOLD)
                    .cursor_pointer()
                    .when(active, |d| d.bg(theme::accent()).text_color(theme::well()))
                    .when(!active, |d| {
                        d.text_color(theme::text_faint())
                            .hover(|s| s.text_color(theme::text()))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_mode(m, cx)))
            };

        // ---- tempo
        let tempo = div()
            .id("bpm")
            .flex()
            .flex_col()
            .items_end()
            .cursor_ns_resize()
            .child(
                div()
                    .text_size(px(17.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme::accent())
                    .child(format!("{:.0}", self.project.bpm)),
            )
            .child(
                div()
                    .text_size(px(8.5))
                    .text_color(theme::text_faint())
                    .mt(px(-3.0))
                    .child("BPM"),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                    if ev.click_count >= 2 {
                        this.set_param(Param::Bpm, 128.0, cx);
                    } else {
                        this.begin_drag(Param::Bpm, ev.position.y.into(), cx)
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(|this, ev: &gpui::ScrollWheelEvent, _, cx| {
                let d = widgets::scroll_lines(&ev.delta).signum();
                let bpm = this.project.bpm + d;
                this.set_param(Param::Bpm, bpm, cx);
                this.show_param_hint(Param::Bpm, cx);
            }));
        let tempo = widgets::hint(tempo, "Tempo: drag or scroll, double-click resets", cx);

        // ---- song position with beat dots
        let dots = div().flex().gap(px(3.0)).children((0..4).map(|b| {
            let lit = playing && b == current_beat;
            div().size(px(5.0)).rounded_full().bg(if lit {
                theme::mix(
                    theme::beat_line(),
                    theme::playhead(),
                    0.4 + 0.6 * beat_pulse,
                )
            } else {
                theme::beat_line()
            })
        }));
        let position = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme::playhead())
                    .child(format!("{bar:>3}:{beat}:{step:02}")),
            )
            .child(dots);

        // ---- pattern selector
        let pattern_sel = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                widgets::icon_button("pat-prev", "‹", false, theme::accent()).on_click(
                    cx.listener(|this, _, _, cx| {
                        let p = this.selected_pattern.saturating_sub(1);
                        this.select_pattern(p, cx);
                    }),
                ),
            )
            .child(
                div()
                    .id("pat-name")
                    .flex()
                    .items_center()
                    .gap_2()
                    .w(px(128.0))
                    .h(px(24.0))
                    .px_2()
                    .rounded(px(4.0))
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::border())
                    .text_size(px(theme::TEXT_XS))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme::border_strong()))
                    .child(
                        div()
                            .size(px(8.0))
                            .flex_none()
                            .rounded(px(2.0))
                            .bg(pattern_color),
                    )
                    .child(div().truncate().child(pattern_name))
                    .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                        let items: Vec<MenuItem> = this
                            .project
                            .patterns
                            .iter()
                            .enumerate()
                            .map(|(i, p)| {
                                MenuItem::new(p.name.clone(), move |this, _, cx| {
                                    this.select_pattern(i, cx)
                                })
                                .checked(i == this.selected_pattern)
                            })
                            .chain([
                                MenuItem::separator(),
                                MenuItem::new("New pattern", |this, _, cx| this.new_pattern(cx)),
                            ])
                            .collect();
                        let p = ev.position();
                        this.open_context_menu(point(p.x - px(60.0), px(44.0)), items, cx);
                    })),
            )
            .child(
                widgets::icon_button("pat-next", "›", false, theme::accent()).on_click(
                    cx.listener(move |this, _, _, cx| {
                        let p = (this.selected_pattern + 1).min(n_patterns - 1);
                        this.select_pattern(p, cx);
                    }),
                ),
            )
            .child(widgets::hint(
                widgets::icon_button("pat-new", "+", false, theme::accent())
                    .on_click(cx.listener(|this, _, _, cx| this.new_pattern(cx))),
                "New pattern",
                cx,
            ));

        // ---- toggles
        let metro = widgets::hint(
            widgets::icon_button("metro", "♩", self.metronome, theme::yellow()).on_click(
                cx.listener(|this, _, _, cx| {
                    this.metronome = !this.metronome;
                    this.engine.set_metronome(this.metronome);
                    cx.changed();
                }),
            ),
            "Metronome (Ctrl+M)",
            cx,
        );
        let typing = widgets::hint(
            widgets::icon_button("typing", "⌨", self.typing_keyboard, theme::blue()).on_click(
                cx.listener(|this, _, _, cx| {
                    this.typing_keyboard = !this.typing_keyboard;
                    cx.changed();
                }),
            ),
            "Typing keyboard to piano (Ctrl+T)",
            cx,
        );
        let undo_btn = widgets::hint(
            widgets::icon_button("undo", "↶", false, theme::text())
                .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            "Undo (Ctrl+Z)",
            cx,
        );
        let redo_btn = widgets::hint(
            widgets::icon_button("redo", "↷", false, theme::text())
                .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
            "Redo (Ctrl+Y)",
            cx,
        );

        let cpu_bar = div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .w(px(46.0))
            .child(widgets::caption(format!("CPU {:.0}%", cpu * 100.0)))
            .child(
                div()
                    .h(px(4.0))
                    .w_full()
                    .rounded(px(2.0))
                    .bg(theme::well())
                    .child(
                        div()
                            .h_full()
                            .w(px(46.0 * cpu.clamp(0.0, 1.0)))
                            .rounded(px(2.0))
                            .bg(if cpu > 0.8 {
                                theme::red()
                            } else {
                                theme::blue()
                            }),
                    ),
            );

        let swing_knob = widgets::knob(self, "swing", Param::Swing, 26.0, theme::blue(), cx);

        div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(48.0))
            .px_2()
            .bg(theme::header_gradient())
            .border_b_1()
            .border_color(theme::border_strong())
            // logo
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(3.0))
                    .px_1()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::EXTRA_BOLD)
                            .text_color(theme::accent())
                            .child("OXIDE"),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme::text_dim())
                            .child("STUDIO"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .child(self.menu_button("menu-file", "File", Studio::file_menu, cx))
                    .child(self.menu_button("menu-edit", "Edit", Studio::edit_menu, cx))
                    .child(self.menu_button("menu-view", "View", Studio::view_menu, cx))
                    .child(self.menu_button("menu-help", "Help", Studio::help_menu, cx)),
            )
            .child(div().flex().gap_1().child(undo_btn).child(redo_btn))
            .child(
                well().gap_2().child(rec).child(play).child(stop).child(
                    div()
                        .flex()
                        .p(px(2.0))
                        .gap(px(2.0))
                        .rounded(px(5.0))
                        .bg(theme::panel())
                        .child(mode_btn("mode-pat", "PAT", PlayMode::Pattern, cx))
                        .child(mode_btn("mode-song", "SONG", PlayMode::Song, cx)),
                ),
            )
            .child(
                well().gap_3().child(tempo).child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(swing_knob)
                        .child(widgets::caption("SWING")),
                ),
            )
            .child(well().px_3().child(position))
            .child(pattern_sel)
            .child(div().flex().gap_1().child(metro).child(typing))
            .child(div().flex_1())
            .children(self.engine.error.as_ref().map(|e| {
                div()
                    .text_size(px(theme::TEXT_XS))
                    .text_color(theme::red())
                    .child(format!("audio off: {e}"))
            }))
            .child(widgets::scope(scope, 150.0, 34.0, theme::accent()))
            .child(cpu_bar)
            .child(widgets::meter(master_lv, master_hold, 11.0, 34.0))
            .into_any_element()
    }
}
