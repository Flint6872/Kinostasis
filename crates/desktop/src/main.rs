#[cfg(target_os = "windows")]
mod app {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use gpui::{
        App, AppContext, Bounds, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
        KeyDownEvent, ObjectFit, ParentElement, QuitMode, Render, RenderImage, SharedString,
        StatefulInteractiveElement, Styled, StyledImage, TaskExt, Window, WindowBounds,
        WindowOptions, div, img, px, rgb, size,
    };
    use gpui_platform::application;
    use kinostasis_camera::{MockCamera, WindowsCamera, list_cameras};
    use kinostasis_core::{
        ColorAdjustments, EncodePermits, FrameEntry, FramePacket, JsonProjectStore,
        LatestFrameMailbox, MemoryBudget, Project, ProjectStore, decode_packet_to_bgra_resized_adj,
        frame_rel_path, save_frame_assets, thumb_rel_path,
    };

    const PREVIEW_MAX_W: u32 = 640;
    const FPS_OPTIONS: [u16; 3] = [8, 12, 24];

    fn render_image_from_packet(
        pkt: &FramePacket,
        max_width: u32,
        adj: &ColorAdjustments,
    ) -> Option<Arc<RenderImage>> {
        let (w, h, bgra) = decode_packet_to_bgra_resized_adj(pkt, max_width, adj).ok()?;
        let buf = image::RgbaImage::from_raw(w, h, bgra)?;
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
    }

    fn load_image_from_disk(path: &PathBuf) -> Option<Arc<RenderImage>> {
        let bytes = fs::read(path).ok()?;
        let dyn_img = image::load_from_memory(&bytes).ok()?;
        let bgra = dyn_img.to_rgba8();
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(bgra)])))
    }

    enum CameraSource {
        Live(WindowsCamera),
        Mock(MockCamera),
    }

    struct KinostasisDesktop {
        focus_handle: FocusHandle,
        store: Arc<JsonProjectStore>,
        encode_permits: Arc<EncodePermits>,
        project: Project,
        mailbox: Arc<LatestFrameMailbox>,
        camera: CameraSource,
        live_packet: Option<FramePacket>,
        live_image: Option<Arc<RenderImage>>,
        captured_images: Vec<Arc<RenderImage>>,
        stale_live_image: Option<Arc<RenderImage>>,
        selected_index: Option<usize>,
        onion_opacity: f32,
        playing: bool,
        playhead: usize,
        status: SharedString,
        color_adj: ColorAdjustments,
    }

    impl KinostasisDesktop {
        fn new(cx: &mut Context<Self>) -> Self {
            let project_dir = PathBuf::from("kinostasis_project");
            let store = Arc::new(JsonProjectStore::new(&project_dir));
            let project = store
                .load()
                .unwrap_or_else(|_| Project::new("Untitled Stop-Motion"));

            let mailbox = Arc::new(LatestFrameMailbox::new());
            let (mut camera, status_msg): (CameraSource, SharedString) = match list_cameras() {
                Ok(devices) if !devices.is_empty() => {
                    let name = devices[0].name.clone();
                    match WindowsCamera::start(devices[0].index, Arc::clone(&mailbox)) {
                        Ok(win_cam) => {
                            let fmt = win_cam.format();
                            let msg = format!(
                                "Live: {name} ({:?} {}x{})",
                                fmt.format, fmt.width, fmt.height
                            )
                            .into();
                            (CameraSource::Live(win_cam), msg)
                        }
                        Err(err) => (
                            CameraSource::Mock(MockCamera::new(640, 360, Arc::clone(&mailbox))),
                            format!("Camera failed ({err}); using MockCamera").into(),
                        ),
                    }
                }
                _ => (
                    CameraSource::Mock(MockCamera::new(640, 360, Arc::clone(&mailbox))),
                    "No webcam found; using MockCamera".into(),
                ),
            };

            if let CameraSource::Mock(mock) = &mut camera {
                let _ = mock.push_next_frame();
            }
            let color_adj = ColorAdjustments {
                gain: 1.25,
                brightness: 10.0,
                contrast: 1.0,
            };
            let live_packet = mailbox.take_latest().ok().flatten();
            let live_image = live_packet
                .as_ref()
                .and_then(|pkt| render_image_from_packet(pkt, PREVIEW_MAX_W, &color_adj));

            // Reload existing captured frame thumbnails from disk on startup
            let mut captured_images = Vec::new();
            if let Some(take) = project.active_take() {
                for entry in &take.frames {
                    let thumb_path = project_dir.join(&entry.thumb_path);
                    if let Some(img) = load_image_from_disk(&thumb_path) {
                        captured_images.push(img);
                    }
                }
            }

            let encode_permits = Arc::new(EncodePermits::new(
                MemoryBudget::baseline_8gb().max_background_encode_jobs,
            ));

            let mut app = Self {
                focus_handle: cx.focus_handle(),
                store,
                encode_permits,
                project,
                mailbox,
                camera,
                live_packet,
                live_image,
                captured_images,
                stale_live_image: None,
                selected_index: None,
                onion_opacity: 0.4,
                playing: false,
                playhead: 0,
                status: status_msg,
                color_adj,
            };

            if matches!(app.camera, CameraSource::Live(_)) {
                app.start_live_poll(cx);
            }
            app
        }

        fn start_live_poll(&mut self, cx: &mut Context<Self>) {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(33))
                        .await;
                    let keep_going = this
                        .update(cx, |app, cx| {
                            if !matches!(app.camera, CameraSource::Live(_)) {
                                return false;
                            }
                            if let Ok(Some(pkt)) = app.mailbox.take_latest() {
                                let next =
                                    render_image_from_packet(&pkt, PREVIEW_MAX_W, &app.color_adj);
                                app.stale_live_image = app.live_image.take();
                                app.live_image = next;
                                app.live_packet = Some(pkt);
                                cx.notify();
                            }
                            true
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }
            })
            .detach();
        }

        fn save_project_async(&mut self, cx: &mut Context<Self>) {
            let store = Arc::clone(&self.store);
            let snapshot = self.project.clone();
            cx.background_executor()
                .spawn(async move { store.save(&snapshot) })
                .detach();
        }

        fn refresh_live_preview(&mut self) {
            if let Some(pkt) = &self.live_packet {
                self.stale_live_image = self.live_image.take();
                self.live_image = render_image_from_packet(pkt, PREVIEW_MAX_W, &self.color_adj);
            }
        }

        fn capture_frame(&mut self, cx: &mut Context<Self>) {
            let Some(frame_img) = self.live_image.clone() else {
                self.status = "No live frame available".into();
                cx.notify();
                return;
            };

            let added = (|| -> kinostasis_core::CoreResult<(usize, String, String)> {
                let take = self
                    .project
                    .active_take_mut()
                    .ok_or(kinostasis_core::CoreError::NotImplemented("no active take"))?;
                let num = take.next_frame_number();
                let img_rel = frame_rel_path(&take.slug, num)?;
                let thumb_rel = thumb_rel_path(&take.slug, num)?;
                let entry = FrameEntry::new(num as u64, img_rel.clone(), thumb_rel.clone());
                take.frames.push(entry);
                Ok((num as usize, img_rel, thumb_rel))
            })();

            match added {
                Ok((num, img_rel, thumb_rel)) => {
                    self.captured_images.push(frame_img);
                    self.selected_index = Some(self.captured_images.len() - 1);
                    self.status = format!("Captured frame {num:06}").into();

                    if let Some(packet) = self.live_packet.clone() {
                        let store = Arc::clone(&self.store);
                        let permits = Arc::clone(&self.encode_permits);
                        let snapshot = self.project.clone();
                        cx.background_executor()
                            .spawn(async move {
                                let _permit = permits.acquire()?;
                                save_frame_assets(store.root_dir(), &packet, &img_rel, &thumb_rel)?;
                                store.save(&snapshot)
                            })
                            .detach();
                    } else {
                        self.save_project_async(cx);
                    }
                }
                Err(err) => {
                    self.status = format!("Capture error: {err}").into();
                }
            }

            if let CameraSource::Mock(mock) = &mut self.camera {
                let _ = mock.push_next_frame();
                if let Ok(Some(pkt)) = self.mailbox.take_latest() {
                    self.live_image =
                        render_image_from_packet(&pkt, PREVIEW_MAX_W, &self.color_adj);
                    self.live_packet = Some(pkt);
                }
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
            if self.playing && !self.captured_images.is_empty() {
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
                    if !app.playing || app.captured_images.is_empty() {
                        app.playing = false;
                        return;
                    }
                    app.playhead = (app.playhead + 1) % app.captured_images.len();
                    app.schedule_playback_tick(cx);
                    cx.notify();
                });
            })
            .detach();
        }

        fn previous_active_image(&self) -> Option<&Arc<RenderImage>> {
            let take = self.project.active_take()?;
            for (idx, entry) in take.frames.iter().enumerate().rev() {
                if !entry.deleted
                    && let Some(img) = self.captured_images.get(idx)
                {
                    return Some(img);
                }
            }
            None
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
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if let Some(old) = self.stale_live_image.take() {
                let _ = window.drop_image(old);
            }

            let base_image = if self.playing {
                self.captured_images
                    .get(self.playhead)
                    .or(self.live_image.as_ref())
            } else {
                self.live_image.as_ref()
            };
            let onion_image = if !self.playing && self.onion_opacity > 0.0 {
                self.previous_active_image()
            } else {
                None
            };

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

                    let thumb_img = self.captured_images.get(idx).map(|src| {
                        img(Arc::clone(src))
                            .w(px(64.0))
                            .h(px(36.0))
                            .object_fit(ObjectFit::Contain)
                    });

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
                            .children(thumb_img)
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
                .child(
                    div()
                        .flex_1()
                        .relative()
                        .flex()
                        .justify_center()
                        .items_center()
                        .bg(rgb(0x121212))
                        .border_1()
                        .border_color(rgb(0x333333))
                        .overflow_hidden()
                        .children(base_image.map(|src| {
                            img(Arc::clone(src))
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                        }))
                        .children(onion_image.map(|src| {
                            img(Arc::clone(src))
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .opacity(self.onion_opacity)
                        })),
                )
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
                                .id("gain-down")
                                .px_2()
                                .py_2()
                                .bg(rgb(0x333333))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.color_adj.gain = (this.color_adj.gain - 0.15).max(0.5);
                                    this.status =
                                        format!("Exposure Gain: {:.2}x", this.color_adj.gain)
                                            .into();
                                    this.refresh_live_preview();
                                    cx.notify();
                                }))
                                .child("Gain -"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .child(format!("{:.1}x", self.color_adj.gain)),
                        )
                        .child(
                            div()
                                .id("gain-up")
                                .px_2()
                                .py_2()
                                .bg(rgb(0x333333))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.color_adj.gain = (this.color_adj.gain + 0.15).min(3.0);
                                    this.status =
                                        format!("Exposure Gain: {:.2}x", this.color_adj.gain)
                                            .into();
                                    this.refresh_live_preview();
                                    cx.notify();
                                }))
                                .child("Gain +"),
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
                .child(
                    div()
                        .id("thumb-strip")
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
                let bounds = Bounds::centered(None, size(px(960.0), px(680.0)), cx);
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
