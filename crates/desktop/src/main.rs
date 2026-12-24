#[cfg(target_os = "windows")]
mod app {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use gpui::{
        App, AppContext, Bounds, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
        KeyDownEvent, ParentElement, QuitMode, Render, SharedString, StatefulInteractiveElement,
        Styled, TaskExt, Window, WindowBounds, WindowOptions, div, px, rgb, rgba, size,
    };
    use gpui_platform::application;
    use kinostasis_camera::MockCamera;
    use kinostasis_core::{
        FrameEntry, FramePacket, JsonProjectStore, LatestFrameMailbox, Project, ProjectStore,
        frame_rel_path, thumb_rel_path,
    };

    const PREVIEW_W: u32 = 16;
    const PREVIEW_H: u32 = 9;
    const FPS_OPTIONS: [u16; 3] = [8, 12, 24];

    /// Compact RGBA thumbnail/preview buffer stored in memory for the mock shell.
    #[derive(Clone)]
    struct PreviewFrame {
        width: u32,
        height: u32,
        rgb_cells: Arc<[[u8; 3]]>,
    }

    impl PreviewFrame {
        fn from_packet(pkt: &FramePacket) -> Self {
            let mut cells = Vec::with_capacity((pkt.width * pkt.height) as usize);
            for y in 0..pkt.height as usize {
                for x in 0..pkt.width as usize {
                    let offset = y * pkt.stride_y + x * 4;
                    if offset + 2 < pkt.data.len() {
                        cells.push([pkt.data[offset], pkt.data[offset + 1], pkt.data[offset + 2]]);
                    } else {
                        cells.push([0, 0, 0]);
                    }
                }
            }
            Self {
                width: pkt.width,
                height: pkt.height,
                rgb_cells: Arc::from(cells),
            }
        }
    }

    fn pack_rgba(rgb_val: [u8; 3], alpha: u8) -> u32 {
        ((rgb_val[0] as u32) << 24)
            | ((rgb_val[1] as u32) << 16)
            | ((rgb_val[2] as u32) << 8)
            | (alpha as u32)
    }

    struct KinostasisDesktop {
        focus_handle: FocusHandle,
        store: Arc<JsonProjectStore>,
        project: Project,
        mailbox: Arc<LatestFrameMailbox>,
        camera: MockCamera,
        live_frame: Option<PreviewFrame>,
        captured_previews: Vec<PreviewFrame>,
        selected_index: Option<usize>,
        onion_opacity: f32,
        playing: bool,
        playhead: usize,
        status: SharedString,
    }

    impl KinostasisDesktop {
        fn new(cx: &mut Context<Self>) -> Self {
            let project_dir = PathBuf::from("kinostasis_project");
            let store = Arc::new(JsonProjectStore::new(project_dir));
            let project = store
                .load()
                .unwrap_or_else(|_| Project::new("Untitled Stop-Motion"));

            let mailbox = Arc::new(LatestFrameMailbox::new());
            let mut camera = MockCamera::new(PREVIEW_W, PREVIEW_H, Arc::clone(&mailbox));
            let _ = camera.push_next_frame();
            let live_frame = mailbox
                .take_latest()
                .ok()
                .flatten()
                .map(|p| PreviewFrame::from_packet(&p));

            Self {
                focus_handle: cx.focus_handle(),
                store,
                project,
                mailbox,
                camera,
                live_frame,
                captured_previews: Vec::new(),
                selected_index: None,
                onion_opacity: 0.4,
                playing: false,
                playhead: 0,
                status: "Ready (Space/Enter to capture)".into(),
            }
        }

        fn save_project_async(&mut self, cx: &mut Context<Self>) {
            let store = Arc::clone(&self.store);
            let snapshot = self.project.clone();
            cx.background_executor()
                .spawn(async move { store.save(&snapshot) })
                .detach();
        }

        fn capture_frame(&mut self, cx: &mut Context<Self>) {
            let Some(frame) = self.live_frame.clone() else {
                self.status = "No live frame available".into();
                cx.notify();
                return;
            };

            let added = (|| -> kinostasis_core::CoreResult<usize> {
                let take = self
                    .project
                    .active_take_mut()
                    .ok_or(kinostasis_core::CoreError::NotImplemented("no active take"))?;
                let num = take.next_frame_number();
                let id = num as u64;
                let entry = FrameEntry::new(
                    id,
                    frame_rel_path(&take.slug, num)?,
                    thumb_rel_path(&take.slug, num)?,
                );
                take.frames.push(entry);
                Ok(num as usize)
            })();

            match added {
                Ok(num) => {
                    self.captured_previews.push(frame);
                    self.selected_index = Some(self.captured_previews.len() - 1);
                    self.status = format!("Captured frame {num:06}").into();
                    self.save_project_async(cx);
                }
                Err(err) => {
                    self.status = format!("Capture error: {err}").into();
                }
            }

            // Advance the mock camera for the next live frame.
            let _ = self.camera.push_next_frame();
            if let Ok(Some(pkt)) = self.mailbox.take_latest() {
                self.live_frame = Some(PreviewFrame::from_packet(&pkt));
            }
            cx.notify();
        }

        fn toggle_delete_selected(&mut self, cx: &mut Context<Self>) {
            let Some(idx) = self.selected_index else {
                return;
            };
            if let Some(take) = self.project.active_take_mut()
                && let Some(entry) = take.frames.get_mut(idx)
            {
                entry.deleted = !entry.deleted;
                self.status = if entry.deleted {
                    format!("Marked frame {} deleted", idx + 1).into()
                } else {
                    format!("Restored frame {}", idx + 1).into()
                };
                self.save_project_async(cx);
                cx.notify();
            }
        }

        fn cycle_fps(&mut self, cx: &mut Context<Self>) {
            let pos = FPS_OPTIONS
                .iter()
                .position(|&f| f == self.project.fps)
                .unwrap_or(0);
            self.project.fps = FPS_OPTIONS[(pos + 1) % FPS_OPTIONS.len()];
            self.status = format!("FPS set to {}", self.project.fps).into();
            self.save_project_async(cx);
            cx.notify();
        }

        fn adjust_onion(&mut self, delta: f32, cx: &mut Context<Self>) {
            self.onion_opacity = (self.onion_opacity + delta).clamp(0.0, 1.0);
            self.status = format!("Onion skin: {:.0}%", self.onion_opacity * 100.0).into();
            cx.notify();
        }

        fn toggle_playback(&mut self, cx: &mut Context<Self>) {
            self.playing = !self.playing;
            if self.playing && !self.captured_previews.is_empty() {
                self.playhead = 0;
                self.schedule_playback_tick(cx);
                self.status = "Playing".into();
            } else {
                self.playing = false;
                self.status = "Paused".into();
            }
            cx.notify();
        }

        fn schedule_playback_tick(&mut self, cx: &mut Context<Self>) {
            let delay = Duration::from_secs_f64(1.0 / (self.project.fps.max(1) as f64));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |app, cx| {
                    if !app.playing || app.captured_previews.is_empty() {
                        app.playing = false;
                        return;
                    }
                    app.playhead = (app.playhead + 1) % app.captured_previews.len();
                    app.schedule_playback_tick(cx);
                    cx.notify();
                });
            })
            .detach();
        }

        fn previous_active_preview(&self) -> Option<&PreviewFrame> {
            let take = self.project.active_take()?;
            for (idx, entry) in take.frames.iter().enumerate().rev() {
                if !entry.deleted
                    && let Some(preview) = self.captured_previews.get(idx)
                {
                    return Some(preview);
                }
            }
            None
        }

        fn render_frame_grid(frame: &PreviewFrame, alpha: u8, cell_px: f32) -> impl IntoElement {
            let mut rows = Vec::with_capacity(frame.height as usize);
            for y in 0..frame.height as usize {
                let mut cols = Vec::with_capacity(frame.width as usize);
                for x in 0..frame.width as usize {
                    let c = frame.rgb_cells[y * frame.width as usize + x];
                    cols.push(
                        div()
                            .w(px(cell_px))
                            .h(px(cell_px))
                            .bg(rgba(pack_rgba(c, alpha))),
                    );
                }
                rows.push(div().flex().children(cols));
            }
            div().flex().flex_col().children(rows)
        }

        fn handle_key_down(
            &mut self,
            event: &KeyDownEvent,
            _window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            match event.keystroke.key.as_str() {
                "space" | "enter" => self.capture_frame(cx),
                "delete" | "backspace" => self.toggle_delete_selected(cx),
                _ => {}
            }
        }
    }

    impl Focusable for KinostasisDesktop {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for KinostasisDesktop {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let cell_px = 24.0;
            let base_frame = if self.playing {
                self.captured_previews
                    .get(self.playhead)
                    .or(self.live_frame.as_ref())
            } else {
                self.live_frame.as_ref()
            };
            let onion_frame = if !self.playing && self.onion_opacity > 0.0 {
                self.previous_active_preview()
            } else {
                None
            };
            let onion_alpha = (self.onion_opacity * 255.0).round() as u8;

            let mut thumbs = Vec::new();
            if let Some(take) = self.project.active_take() {
                for (idx, entry) in take.frames.iter().enumerate() {
                    let is_selected = self.selected_index == Some(idx);
                    let border_color = if entry.deleted {
                        0xaa3333
                    } else if is_selected {
                        0x4aa3ff
                    } else {
                        0x3a3a3a
                    };
                    let preview_thumb = self
                        .captured_previews
                        .get(idx)
                        .map(|f| Self::render_frame_grid(f, 0xFF, 4.0));

                    thumbs.push(
                        div()
                            .id(("thumb", idx))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1()
                            .p_1()
                            .border_1()
                            .border_color(rgb(border_color))
                            .bg(rgb(0x262626))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_index = Some(idx);
                                cx.notify();
                            }))
                            .children(preview_thumb)
                            .child(div().text_xs().child(format!("{}", idx + 1))),
                    );
                }
            }

            div()
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::handle_key_down))
                .size_full()
                .flex()
                .flex_col()
                .justify_between()
                .p_4()
                .gap_3()
                .bg(rgb(0x1e1e1e))
                .text_color(rgb(0xf0f0f0))
                // Top bar
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(div().text_lg().child("Kinostasis"))
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xb0b0b0))
                                .child(self.status.clone()),
                        ),
                )
                // Viewfinder with onion-skin overlay
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .justify_center()
                        .items_center()
                        .bg(rgb(0x121212))
                        .border_1()
                        .border_color(rgb(0x333333))
                        .child(
                            div()
                                .relative()
                                .w(px(PREVIEW_W as f32 * cell_px))
                                .h(px(PREVIEW_H as f32 * cell_px))
                                .children(
                                    base_frame.map(|f| Self::render_frame_grid(f, 0xFF, cell_px)),
                                )
                                .children(onion_frame.map(|f| {
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .child(Self::render_frame_grid(f, onion_alpha, cell_px))
                                })),
                        ),
                )
                // Controls
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("shutter-btn")
                                .px_4()
                                .py_2()
                                .bg(rgb(0xcc3b3b))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.capture_frame(cx)))
                                .child("Shutter (Space)"),
                        )
                        .child(
                            div()
                                .id("play-btn")
                                .px_3()
                                .py_2()
                                .bg(rgb(0x333333))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_playback(cx)))
                                .child(if self.playing { "Pause" } else { "Play" }),
                        )
                        .child(
                            div()
                                .id("fps-btn")
                                .px_3()
                                .py_2()
                                .bg(rgb(0x333333))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.cycle_fps(cx)))
                                .child(format!("{} FPS", self.project.fps)),
                        )
                        .child(
                            div()
                                .id("onion-down")
                                .px_2()
                                .py_2()
                                .bg(rgb(0x333333))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.adjust_onion(-0.1, cx)))
                                .child("Onion -"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .child(format!("{:.0}%", self.onion_opacity * 100.0)),
                        )
                        .child(
                            div()
                                .id("onion-up")
                                .px_2()
                                .py_2()
                                .bg(rgb(0x333333))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.adjust_onion(0.1, cx)))
                                .child("Onion +"),
                        )
                        .child(
                            div()
                                .id("del-btn")
                                .px_3()
                                .py_2()
                                .bg(rgb(0x333333))
                                .cursor_pointer()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.toggle_delete_selected(cx)),
                                )
                                .child("Del/Restore"),
                        )
                        .child(
                            div()
                                .id("export-btn")
                                .px_3()
                                .py_2()
                                .bg(rgb(0x2a4d3a))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.status = "Export stub: ffmpeg CLI not wired yet".into();
                                    cx.notify();
                                }))
                                .child("Export"),
                        ),
                )
                // Horizontal thumbnail strip
                .child(
                    div()
                        .id("thumbnail-strip")
                        .h(px(72.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .bg(rgb(0x161616))
                        .border_1()
                        .border_color(rgb(0x333333))
                        .overflow_x_scroll()
                        .children(thumbs),
                )
        }
    }

    pub fn run() {
        application()
            .with_quit_mode(QuitMode::LastWindowClosed)
            .run(|cx: &mut App| {
                let bounds = Bounds::centered(None, size(px(900.0), px(640.0)), cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |window, cx| {
                        let view = cx.new(KinostasisDesktop::new);
                        view.focus_handle(cx).focus(window, cx);
                        view
                    },
                )
                .detach_and_log_err(cx);
                cx.activate(true);
            });
    }
}

#[cfg(target_os = "windows")]
fn main() {
    app::run();
}

#[cfg(not(target_os = "windows"))]
fn main() {
    println!("Kinostasis Desktop currently only supports Windows host builds.");
}
