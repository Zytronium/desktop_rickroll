use std::error::Error;
use std::path::Path;
use std::thread;

use gstreamer as gst;
use gstreamer::MessageView;
use gstreamer::prelude::*;
use gstreamer_video as gst_video;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Fullscreen, WindowBuilder};

#[derive(Clone)]
enum AppEvent {
    VideoEnded,
    PlaybackError(String),
}

fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    prefer_x11_on_wayland();

    gst::init()?;

    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let event_proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Rickroll")
        .with_decorations(false)
        .with_always_on_top(true)
        .with_focused(true)
        .with_fullscreen(Some(Fullscreen::Borderless(None)))
        .build(&event_loop)?;

    window.set_visible(true);
    window.set_always_on_top(true);
    window.set_focus();

    let video_window_handle = native_video_window_handle(&window)?;
    let video_uri = video_uri()?;

    let player = gst::ElementFactory::make("playbin").build()?;
    let video_sink = gst::ElementFactory::make("autovideosink").build()?;
    player.set_property("uri", video_uri.as_str());
    player.set_property("video-sink", &video_sink);

    let bus = player
        .bus()
        .ok_or("failed to get the GStreamer playback bus")?;
    bus.set_sync_handler(move |_bus, message| {
        if gst_video::is_video_overlay_prepare_window_handle_message(message)
            && let Some(source) = message.src()
        {
            // SAFETY: This message is emitted by a GstVideoOverlay sink.
            unsafe {
                gst_video::ffi::gst_video_overlay_set_window_handle(
                    source.as_ptr() as *mut _,
                    video_window_handle as _,
                );
            }
            return gst::BusSyncReply::Drop;
        }
        gst::BusSyncReply::Pass
    });

    player.set_state(gst::State::Playing)?;

    thread::spawn(move || {
        if let Some(message) = bus.timed_pop_filtered(
            gst::ClockTime::NONE,
            &[gst::MessageType::Eos, gst::MessageType::Error],
        ) {
            match message.view() {
                MessageView::Eos(_) => {
                    let _ = event_proxy.send_event(AppEvent::VideoEnded);
                }
                MessageView::Error(error) => {
                    let _ =
                        event_proxy.send_event(AppEvent::PlaybackError(error.error().to_string()));
                }
                _ => {}
            }
        }
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(AppEvent::VideoEnded) => *control_flow = ControlFlow::Exit,
            Event::UserEvent(AppEvent::PlaybackError(error)) => {
                eprintln!("Video playback failed: {error}");
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {}
            _ => {}
        }
    });
}

fn native_video_window_handle(window: &tao::window::Window) -> Result<usize, Box<dyn Error>> {
    let raw_handle = window.window_handle()?.as_raw();

    #[cfg(target_os = "linux")]
    let handle = match raw_handle {
        RawWindowHandle::Xlib(handle) => handle.window as usize,
        RawWindowHandle::Xcb(handle) => handle.window.get() as usize,
        _ => return Err("GStreamer video output requires an X11 window on Linux".into()),
    };

    #[cfg(target_os = "windows")]
    let handle = match raw_handle {
        RawWindowHandle::Win32(handle) => handle.hwnd.get() as usize,
        _ => return Err("GStreamer video output requires a Win32 window".into()),
    };

    #[cfg(target_os = "macos")]
    let handle = match raw_handle {
        RawWindowHandle::AppKit(handle) => handle.ns_view.as_ptr() as usize,
        _ => return Err("GStreamer video output requires an AppKit window".into()),
    };

    if handle == 0 {
        return Err("Tao returned an empty native video window handle".into());
    }

    Ok(handle)
}

fn video_uri() -> Result<String, Box<dyn Error>> {
    let video_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/rickroll.mp4");
    Ok(gst::glib::filename_to_uri(video_path, None)?.to_string())
}

#[cfg(target_os = "linux")]
fn prefer_x11_on_wayland() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        && std::env::var_os("DISPLAY").is_some()
        && std::env::var_os("GDK_BACKEND").is_none()
    {
        // SAFETY: This runs before Tao initializes GTK/GDK in the event-loop builder.
        unsafe { std::env::set_var("GDK_BACKEND", "x11") };
    }
}

#[cfg(test)]
mod tests {
    use super::video_uri;
    use gstreamer as gst;
    use gstreamer::prelude::*;

    #[test]
    fn gstreamer_can_preroll_the_video_asset() {
        gst::init().unwrap();

        let player = gst::ElementFactory::make("playbin").build().unwrap();
        let video_sink = gst::ElementFactory::make("fakesink").build().unwrap();
        let audio_sink = gst::ElementFactory::make("fakesink").build().unwrap();
        player.set_property("uri", video_uri().unwrap());
        player.set_property("video-sink", &video_sink);
        player.set_property("audio-sink", &audio_sink);

        player.set_state(gst::State::Paused).unwrap();
        let (result, state, _) = player.state(gst::ClockTime::from_seconds(15));
        result.expect("GStreamer failed to preroll the video asset");
        assert_eq!(state, gst::State::Paused);
        player.set_state(gst::State::Null).unwrap();
    }
}
