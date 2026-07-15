use std::{
    cell::RefCell,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{anyhow, Context, Result};
use gif::{Encoder, Frame, Repeat};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gtk::prelude::*;
use gtk4 as gtk;
use image::RgbImage;
use libadwaita as adw;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;
const FPS: u32 = 5;
const SPEED_MULTIPLIER: u32 = 2;
const GIF_ENCODING_SPEED: i32 = 25;

#[derive(Clone, Debug)]
struct Camera {
    path: PathBuf,
    label: String,
}

#[derive(Clone, Default)]
struct RecorderState {
    recording: bool,
    started_at: Option<Instant>,
    frames: Vec<RgbImage>,
    latest_frame: Option<RgbImage>,
}

struct CameraRecorder {
    pipeline: gst::Pipeline,
    state: Arc<Mutex<RecorderState>>,
}

impl CameraRecorder {
    fn new(camera: &Camera, on_frame: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("v4l2src")
            .property("device", camera.path.to_string_lossy().as_ref())
            .build()
            .context("could not create v4l2src; install gstreamer-plugin-good")?;
        let source_caps = gst::Caps::builder("video/x-raw")
            .field("format", "YUY2")
            .field("width", WIDTH as i32)
            .field("height", HEIGHT as i32)
            .build();
        let source_filter = gst::ElementFactory::make("capsfilter")
            .property("caps", &source_caps)
            .build()
            .context("could not create camera capsfilter")?;
        let convert = gst::ElementFactory::make("videoconvert")
            .build()
            .context("could not create videoconvert")?;
        let rate = gst::ElementFactory::make("videorate")
            .build()
            .context("could not create videorate; install gstreamer-plugin-base")?;
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGB")
            .field("width", WIDTH as i32)
            .field("height", HEIGHT as i32)
            .field("framerate", gst::Fraction::new(FPS as i32, 1))
            .build();
        let filter = gst::ElementFactory::make("capsfilter")
            .property("caps", &caps)
            .build()
            .context("could not create capsfilter")?;
        let sink = gst::ElementFactory::make("appsink")
            .property("max-buffers", 1u32)
            .property("drop", true)
            .property("sync", false)
            .build()
            .context("could not create appsink; install gstreamer-plugin-base")?
            .downcast::<gst_app::AppSink>()
            .map_err(|_| anyhow!("appsink has the wrong type"))?;

        pipeline.add_many([
            &source,
            &source_filter,
            &convert,
            &rate,
            &filter,
            sink.upcast_ref(),
        ])?;
        gst::Element::link_many([&source, &source_filter, &convert])?;
        gst::Element::link_many([&convert, &rate, &filter, sink.upcast_ref()])?;

        let state = Arc::new(Mutex::new(RecorderState::default()));
        let state_for_sink = Arc::clone(&state);
        let callback = Arc::new(on_frame);
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                    let bytes = map.as_slice();
                    let frame = RgbImage::from_raw(WIDTH, HEIGHT, bytes.to_vec())
                        .ok_or(gst::FlowError::Error)?;

                    let mut state = state_for_sink.lock().map_err(|_| gst::FlowError::Error)?;
                    state.latest_frame = Some(frame.clone());
                    if state.recording {
                        state.frames.push(frame);
                        callback();
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|error| anyhow!("could not start camera: {error:?}"))?;

        Ok(Self { pipeline, state })
    }

    fn start(&self) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow!("recorder lock poisoned"))?;
        if state.recording {
            return Err(anyhow!("recording is already in progress"));
        }
        state.frames.clear();
        state.started_at = Some(Instant::now());
        state.recording = true;
        Ok(())
    }

    fn stop(&self) -> Result<(Vec<RgbImage>, Duration)> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow!("recorder lock poisoned"))?;
        if !state.recording {
            return Err(anyhow!("recording is not in progress"));
        }
        state.recording = false;
        let duration = state
            .started_at
            .take()
            .map(|at| at.elapsed())
            .unwrap_or_default();
        Ok((std::mem::take(&mut state.frames), duration))
    }

    fn latest_frame(&self) -> Option<RgbImage> {
        self.state.lock().ok()?.latest_frame.clone()
    }
}

impl Drop for CameraRecorder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn cameras() -> Vec<Camera> {
    let mut result = fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            name.strip_prefix("video")?
                .parse::<u32>()
                .ok()
                .map(|index| Camera {
                    path: entry.path(),
                    label: format!("Camera {index} ({})", entry.path().display()),
                })
        })
        .collect::<Vec<_>>();
    result.sort_by(|a, b| a.path.cmp(&b.path));
    result
}

fn cache_path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .context("XDG_CACHE_HOME or HOME is not set")?;
    let directory = base.join("gifme-linux");
    fs::create_dir_all(&directory)?;
    Ok(directory.join("latest.gif"))
}

fn encode_gif(frames: &[RgbImage], output: &Path) -> Result<(usize, Duration)> {
    if frames.is_empty() {
        return Err(anyhow!(
            "no frames captured; hold the button a little longer"
        ));
    }
    let file = fs::File::create(output)?;
    let mut encoder = Encoder::new(file, WIDTH as u16, HEIGHT as u16, &[])?;
    encoder.set_repeat(Repeat::Infinite)?;
    let delay = (1000 / (FPS * SPEED_MULTIPLIER) / 10) as u16;
    for image in frames {
        let mut frame = Frame::from_rgb_speed(
            WIDTH as u16,
            HEIGHT as u16,
            image.as_raw(),
            GIF_ENCODING_SPEED,
        );
        frame.delay = delay;
        encoder.write_frame(&frame)?;
    }
    let duration = Duration::from_millis(
        (frames.len() as u64 * 1000) / (FPS as u64 * SPEED_MULTIPLIER as u64),
    );
    Ok((frames.len(), duration))
}

fn copy_to_wayland_clipboard(path: &Path) -> Result<()> {
    let uri = gtk::gio::File::for_path(path).uri();
    let data = format!("{uri}\r\n");
    let mut child = Command::new("wl-copy")
        .args(["--foreground", "--type", "text/uri-list"])
        .stdin(Stdio::piped())
        .spawn()
        .context("wl-copy is required to copy GIFs on Wayland")?;
    child
        .stdin
        .take()
        .context("could not open wl-copy stdin")?
        .write_all(data.as_bytes())?;

    // wl-copy needs a moment to become the Wayland clipboard owner. Verify
    // that it actually advertises the GIF before reporting success.
    for _ in 0..20 {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(anyhow!("wl-copy failed with status {status}"));
            }
            return Err(anyhow!("wl-copy exited before publishing the GIF"));
        }

        if let Ok(output) = Command::new("wl-paste").arg("--list-types").output() {
            let has_uri_list = String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|mime| mime.trim() == "text/uri-list");
            if has_uri_list {
                return Ok(());
            }
        }

        std::thread::sleep(Duration::from_millis(50));
    }

    Err(anyhow!(
        "wl-copy did not publish text/uri-list to the Wayland clipboard"
    ))
}

fn finish_recording(frames: Vec<RgbImage>) -> Result<(PathBuf, usize, Duration)> {
    let path = cache_path()?;
    let (count, duration) = encode_gif(&frames, &path)?;
    copy_to_wayland_clipboard(&path)?;
    Ok((path, count, duration))
}

fn texture_from_frame(frame: RgbImage) -> gtk::gdk::Texture {
    let width = frame.width() as i32;
    let height = frame.height() as i32;
    let stride = (frame.width() * 3) as usize;
    let bytes = glib::Bytes::from_owned(frame.into_raw());
    gtk::gdk::MemoryTexture::new(
        width,
        height,
        gtk::gdk::MemoryFormat::R8g8b8,
        &bytes,
        stride,
    )
    .upcast()
}

fn main() -> Result<()> {
    gst::init()?;
    adw::init()?;

    let application = adw::Application::builder()
        .application_id("dev.yacht.gifme-linux")
        .build();

    application.connect_activate(|application| {
        if let Err(error) = build_ui(application) {
            eprintln!("gifme-linux: {error:#}");
        }
    });

    application.run();
    Ok(())
}

fn build_ui(application: &adw::Application) -> Result<()> {
    let available = cameras();
    let labels = available
        .iter()
        .map(|camera| camera.label.as_str())
        .collect::<Vec<_>>();
    let camera_dropdown = gtk::DropDown::from_strings(&labels);
    camera_dropdown.set_hexpand(true);

    let status = gtk::Label::new(Some(if available.is_empty() {
        "No /dev/video* camera found"
    } else {
        "Ready"
    }));
    status.set_xalign(0.0);
    status.add_css_class("dim-label");

    let record_button = gtk::Button::with_label("Record");
    record_button.add_css_class("suggested-action");
    record_button.set_size_request(180, 48);

    let refresh_button = gtk::Button::with_label("Refresh cameras");
    let clear_button = gtk::Button::with_label("Clear GIF");
    clear_button.set_sensitive(false);
    let last_path = gtk::Label::new(Some("No GIF copied yet"));
    last_path.set_wrap(true);
    last_path.set_xalign(0.0);
    last_path.add_css_class("dim-label");

    let camera_preview = gtk::Picture::new();
    camera_preview.set_keep_aspect_ratio(true);
    camera_preview.set_size_request(320, 240);
    camera_preview.set_hexpand(true);
    camera_preview.set_vexpand(true);

    let gif_preview = gtk::Picture::new();
    gif_preview.set_keep_aspect_ratio(true);
    gif_preview.set_size_request(320, 240);
    gif_preview.set_hexpand(true);
    gif_preview.set_vexpand(true);

    let gif_animation: Rc<
        RefCell<
            Option<(
                gtk::gdk_pixbuf::PixbufAnimation,
                gtk::gdk_pixbuf::PixbufAnimationIter,
            )>,
        >,
    > = Rc::new(RefCell::new(None));

    let recorder: Arc<Mutex<Option<CameraRecorder>>> = Arc::new(Mutex::new(None));
    let current_camera = Arc::new(Mutex::new(available.first().cloned()));

    let update_camera = {
        let current_camera = Arc::clone(&current_camera);
        let recorder = Arc::clone(&recorder);
        let status = status.clone();
        move |camera: Option<Camera>| {
            *current_camera.lock().expect("camera lock") = camera.clone();
            let mut slot = recorder.lock().expect("recorder lock");
            *slot = None;
            if let Some(camera) = camera {
                match CameraRecorder::new(&camera, || {}) {
                    Ok(value) => {
                        *slot = Some(value);
                        status.set_text("Ready");
                    }
                    Err(error) => status.set_text(&format!("Camera error: {error}")),
                }
            } else {
                status.set_text("No camera selected");
            }
        }
    };
    update_camera(available.first().cloned());

    {
        let recorder = Arc::clone(&recorder);
        let camera_preview = camera_preview.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let frame = recorder
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().and_then(CameraRecorder::latest_frame));
            if let Some(frame) = frame {
                camera_preview.set_paintable(Some(&texture_from_frame(frame)));
            }
            glib::ControlFlow::Continue
        });
    }

    {
        let gif_animation = Rc::clone(&gif_animation);
        let gif_preview = gif_preview.clone();
        glib::timeout_add_local(Duration::from_millis(30), move || {
            if let Some((_, iterator)) = gif_animation.borrow().as_ref() {
                iterator.advance(SystemTime::now());
                let frame = iterator.pixbuf();
                gif_preview.set_pixbuf(Some(&frame));
            }
            glib::ControlFlow::Continue
        });
    }

    {
        let update_camera = update_camera.clone();
        let current_camera = Arc::clone(&current_camera);
        camera_dropdown.connect_selected_notify(move |dropdown| {
            let index = dropdown.selected() as usize;
            let camera = current_camera.lock().expect("camera lock").clone();
            if camera.is_some() {
                let list = cameras();
                update_camera(list.get(index).cloned());
            }
        });
    }

    {
        let camera_dropdown = camera_dropdown.clone();
        let current_camera = Arc::clone(&current_camera);
        let update_camera = update_camera.clone();
        refresh_button.connect_clicked(move |_| {
            let list = cameras();
            let labels = list
                .iter()
                .map(|camera| camera.label.as_str())
                .collect::<Vec<_>>();
            camera_dropdown.set_model(Some(&gtk::StringList::new(&labels)));
            camera_dropdown.set_selected(0);
            *current_camera.lock().expect("camera lock") = list.first().cloned();
            update_camera(list.first().cloned());
        });
    }

    {
        let recorder = Arc::clone(&recorder);
        let status = status.clone();
        let last_path = last_path.clone();
        let gif_animation = Rc::clone(&gif_animation);
        let clear_button = clear_button.clone();
        record_button.connect_clicked(move |button| {
            let slot = recorder.lock().expect("recorder lock");
            let Some(recorder) = slot.as_ref() else {
                status.set_text("Select a camera first");
                return;
            };
            if button.label().as_deref() == Some("Record") {
                match recorder.start() {
                    Ok(()) => {
                        button.set_label("Stop and copy");
                        button.remove_css_class("suggested-action");
                        button.add_css_class("destructive-action");
                        status.set_text("Recording… click again to finish");
                    }
                    Err(error) => status.set_text(&format!("Could not start: {error}")),
                }
            } else {
                let stopped = recorder.stop();
                drop(slot);

                match stopped {
                    Ok((frames, _)) => {
                        let (sender, receiver) = std::sync::mpsc::channel();
                        let gif_animation = Rc::clone(&gif_animation);
                        let clear_button = clear_button.clone();
                        button.set_sensitive(false);
                        button.set_label("Finishing…");
                        status.set_text("Encoding GIF and copying it…");

                        std::thread::spawn(move || {
                            let result = finish_recording(frames);
                            let _ = sender.send(result);
                        });

                        let button = button.clone();
                        let status = status.clone();
                        let last_path = last_path.clone();
                        glib::timeout_add_local(Duration::from_millis(50), move || match receiver
                            .try_recv()
                        {
                            Ok(Ok((path, count, duration))) => {
                                button.set_sensitive(true);
                                button.set_label("Record");
                                button.remove_css_class("destructive-action");
                                button.add_css_class("suggested-action");
                                status.set_text(&format!(
                                    "Copied {count} frames ({:.1}s)",
                                    duration.as_secs_f32()
                                ));
                                last_path.set_text(&format!("Latest GIF: {}", path.display()));
                                clear_button.set_sensitive(true);
                                if let Ok(animation) =
                                    gtk::gdk_pixbuf::PixbufAnimation::from_file(&path)
                                {
                                    let iterator = animation.iter(Some(SystemTime::now()));
                                    *gif_animation.borrow_mut() = Some((animation, iterator));
                                }
                                glib::ControlFlow::Break
                            }
                            Ok(Err(error)) => {
                                button.set_sensitive(true);
                                button.set_label("Record");
                                button.remove_css_class("destructive-action");
                                button.add_css_class("suggested-action");
                                status.set_text(&format!("Could not finish: {error}"));
                                glib::ControlFlow::Break
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => {
                                glib::ControlFlow::Continue
                            }
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                button.set_sensitive(true);
                                button.set_label("Record");
                                button.remove_css_class("destructive-action");
                                button.add_css_class("suggested-action");
                                status.set_text("Could not finish: worker stopped");
                                glib::ControlFlow::Break
                            }
                        });
                    }
                    Err(error) => {
                        button.set_label("Record");
                        button.remove_css_class("destructive-action");
                        button.add_css_class("suggested-action");
                        status.set_text(&format!("Could not finish: {error}"));
                    }
                }
            }
        });
    }

    {
        let status = status.clone();
        let last_path = last_path.clone();
        let gif_preview = gif_preview.clone();
        let gif_animation = Rc::clone(&gif_animation);
        let clear_button = clear_button.clone();
        let clear_button_for_handler = clear_button.clone();
        clear_button.connect_clicked(move |_| {
            let result = cache_path().and_then(|path| match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            });

            match result {
                Ok(()) => {
                    *gif_animation.borrow_mut() = None;
                    gif_preview.set_pixbuf(None);
                    last_path.set_text("No GIF copied yet");
                    status.set_text("GIF cleared");
                    clear_button_for_handler.set_sensitive(false);
                }
                Err(error) => status.set_text(&format!("Could not clear GIF: {error}")),
            }
        });
    }

    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    content.set_margin_top(24);
    content.set_margin_bottom(24);
    content.set_margin_start(24);
    content.set_margin_end(24);

    let title = gtk::Label::new(Some("Gifme Linux"));
    title.add_css_class("title-1");
    title.set_xalign(0.0);
    let subtitle = gtk::Label::new(Some(
        "Capture a camera clip, turn it into a looping GIF, and copy it to the Wayland clipboard.",
    ));
    subtitle.set_wrap(true);
    subtitle.set_xalign(0.0);
    subtitle.add_css_class("dim-label");
    content.append(&title);
    content.append(&subtitle);

    let camera_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    camera_row.append(&gtk::Label::new(Some("Camera")));
    camera_row.append(&camera_dropdown);
    camera_row.append(&refresh_button);
    camera_row.append(&clear_button);
    content.append(&camera_row);

    let preview_row = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    let camera_preview_column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    camera_preview_column.append(&gtk::Label::new(Some("Camera preview")));
    camera_preview_column.append(&camera_preview);
    let gif_preview_column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    gif_preview_column.append(&gtk::Label::new(Some("Latest GIF")));
    gif_preview_column.append(&gif_preview);
    preview_row.append(&camera_preview_column);
    preview_row.append(&gif_preview_column);
    content.append(&preview_row);
    content.append(&record_button);
    content.append(&status);
    content.append(&last_path);

    let note = gtk::Label::new(Some("Wayland note: global hold/double-tap shortcuts will use the XDG GlobalShortcuts portal when your compositor exposes it. This first build keeps recording available from the app window while that integration is added."));
    note.set_wrap(true);
    note.set_xalign(0.0);
    note.add_css_class("dim-label");
    content.append(&note);

    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title("Gifme Linux")
        .default_width(760)
        .default_height(360)
        .content(&content)
        .build();
    window.present();
    Ok(())
}
