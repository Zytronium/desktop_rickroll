use std::borrow::Cow;
use std::error::Error;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Fullscreen, WindowBuilder};
use wry::WebViewBuilder;
use wry::http::{Request, Response, StatusCode};

const VIDEO: &[u8] = include_bytes!("../assets/rickroll.mp4");

const HTML: &str = r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <style>
    html, body {
      width: 100%;
      height: 100%;
      margin: 0;
      overflow: hidden;
      background: #000;
    }
    video {
      display: block;
      width: 100%;
      height: 100%;
      object-fit: contain;
      pointer-events: none;
    }
  </style>
</head>
<body>
  <video id="video" autoplay playsinline preload="auto" tabindex="-1"
         disablepictureinpicture disableremoteplayback>
    <source src="/rickroll.mp4" type="video/mp4">
  </video>
  <script>
    const video = document.getElementById('video');
    if (navigator.mediaSession) {
      for (const action of ['play', 'pause']) {
        try {
          navigator.mediaSession.setActionHandler(action, () => {});
        } catch {}
      }
    }
    video.addEventListener('pause', () => {
      if (!video.ended) video.play().catch(() => {});
    });
    for (const eventName of ['contextmenu', 'keydown', 'keyup', 'keypress']) {
      document.addEventListener(eventName, event => {
        event.preventDefault();
        event.stopImmediatePropagation();
      }, true);
    }
    video.addEventListener('ended', () => window.ipc.postMessage('ended'), { once: true });
  </script>
</body>
</html>"#;

#[derive(Clone, Copy)]
enum AppEvent {
    VideoEnded,
}

fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    prefer_x11_on_wayland();

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/", listener.local_addr()?);
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    thread::spawn(move || {
                        if let Err(error) = serve_connection(stream) {
                            eprintln!("HTTP request failed: {error}");
                        }
                    });
                }
                Err(error) => eprintln!("HTTP listener failed: {error}"),
            }
        }
    });

    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let event_proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Rickroll")
        .with_decorations(false)
        .with_always_on_top(true)
        .with_focused(true)
        .with_fullscreen(Some(Fullscreen::Borderless(None)))
        .build(&event_loop)?;

    let builder = WebViewBuilder::new()
        .with_url(&url)
        .with_autoplay(true)
        .with_ipc_handler(move |request| {
            if request.body() == "ended" {
                let _ = event_proxy.send_event(AppEvent::VideoEnded);
            }
        });

    #[cfg(target_os = "linux")]
    let _webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;

        let container = window
            .default_vbox()
            .ok_or("failed to get the window's GTK container")?;
        builder.build_gtk(container)?
    };

    #[cfg(not(target_os = "linux"))]
    let _webview = builder.build(&window)?;

    window.set_visible(true);
    window.set_always_on_top(true);
    window.set_focus();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(AppEvent::VideoEnded) => *control_flow = ControlFlow::Exit,
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {}
            _ => {}
        }
    });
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

fn serve_connection(mut stream: TcpStream) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }

    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing HTTP method"))?;
    let uri = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing HTTP URI"))?;
    let mut builder = Request::builder().method(method).uri(uri);

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            builder = builder.header(name.trim(), value.trim());
        }
    }

    let request = builder.body(Vec::new()).map_err(io::Error::other)?;
    let is_head = request.method() == "HEAD";
    let response = http_response(request);
    let status = response.status();
    write!(
        stream,
        "HTTP/1.1 {} {}\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("Unknown")
    )?;
    for (name, value) in response.headers() {
        let value = value.to_str().map_err(io::Error::other)?;
        write!(stream, "{name}: {value}\r\n")?;
    }
    stream.write_all(b"Connection: close\r\n\r\n")?;
    if !is_head {
        stream.write_all(response.body())?;
    }
    Ok(())
}

fn http_response(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    match request.uri().path() {
        "/" | "/index.html" => response(
            StatusCode::OK,
            "text/html; charset=utf-8",
            &[],
            Cow::Borrowed(HTML.as_bytes()),
        ),
        "/rickroll.mp4" if request.method() == "GET" || request.method() == "HEAD" => {
            video_response(&request, VIDEO)
        }
        _ => response(
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            &[],
            Cow::Borrowed(b"Not found"),
        ),
    }
}

fn video_response(
    request: &Request<Vec<u8>>,
    video: &'static [u8],
) -> Response<Cow<'static, [u8]>> {
    let length = video.len() as u64;
    let range = request
        .headers()
        .get("range")
        .and_then(|value| value.to_str().ok());

    let (status, content_range, body) = match range {
        Some(range) => match parse_range(range, length) {
            Some((start, end)) => (
                StatusCode::PARTIAL_CONTENT,
                Some(format!("bytes {start}-{end}/{length}")),
                Cow::Borrowed(&video[start as usize..=end as usize]),
            ),
            None => (
                StatusCode::RANGE_NOT_SATISFIABLE,
                Some(format!("bytes */{length}")),
                Cow::Borrowed(&b""[..]),
            ),
        },
        None => (StatusCode::OK, None, Cow::Borrowed(video)),
    };

    let mut headers = vec![("Accept-Ranges", "bytes".to_owned())];
    if let Some(content_range) = content_range {
        headers.push(("Content-Range", content_range));
    }

    response(status, "video/mp4", &headers, body)
}

fn parse_range(range: &str, length: u64) -> Option<(u64, u64)> {
    let range = range.strip_prefix("bytes=")?;
    let (start, end) = range.split_once('-')?;
    if end.contains('-') || length == 0 {
        return None;
    }

    if start.is_empty() {
        let suffix_length = end.parse::<u64>().ok()?;
        if suffix_length == 0 {
            return None;
        }
        return Some((length.saturating_sub(suffix_length), length - 1));
    }

    let start = start.parse::<u64>().ok()?;
    if start >= length {
        return None;
    }

    let end = if end.is_empty() {
        length - 1
    } else {
        end.parse::<u64>().ok()?.min(length - 1)
    };
    (start <= end).then_some((start, end))
}

fn response(
    status: StatusCode,
    content_type: &str,
    headers: &[(&str, String)],
    body: Cow<'static, [u8]>,
) -> Response<Cow<'static, [u8]>> {
    let mut builder = Response::builder()
        .status(status)
        .header("Content-Type", content_type)
        .header("Content-Length", body.len().to_string());

    for (name, value) in headers {
        builder = builder.header(*name, value);
    }

    builder.body(body).expect("response headers are valid")
}

#[cfg(test)]
mod tests {
    use super::{VIDEO, parse_range, serve_connection, video_response};
    use std::borrow::Cow;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use wry::http::{Request, StatusCode};

    #[test]
    fn parses_open_ended_and_suffix_ranges() {
        assert_eq!(parse_range("bytes=2-4", 6), Some((2, 4)));
        assert_eq!(parse_range("bytes=2-", 6), Some((2, 5)));
        assert_eq!(parse_range("bytes=-2", 6), Some((4, 5)));
    }

    #[test]
    fn streams_requested_video_range() {
        let request = Request::builder()
            .header("Range", "bytes=1-3")
            .body(Vec::new())
            .unwrap();
        let response = video_response(&request, b"abcdef");

        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()["Content-Range"], "bytes 1-3/6");
        assert_eq!(response.body(), &Cow::Borrowed(&b"bcd"[..]));
    }

    #[test]
    fn rejects_unsatisfiable_video_ranges() {
        let request = Request::builder()
            .header("Range", "bytes=6-")
            .body(Vec::new())
            .unwrap();
        let response = video_response(&request, b"abcdef");

        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(response.headers()["Content-Range"], "bytes */6");
        assert!(response.body().is_empty());
    }

    #[test]
    fn serves_video_ranges_over_loopback_http() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            serve_connection(stream).unwrap();
        });

        let mut client = TcpStream::connect(address).unwrap();
        client
            .write_all(b"GET /rickroll.mp4 HTTP/1.1\r\nHost: localhost\r\nRange: bytes=1-3\r\n\r\n")
            .unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        server.join().unwrap();

        let body_start = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let headers = String::from_utf8_lossy(&response[..body_start]).to_ascii_lowercase();
        assert!(headers.starts_with("http/1.1 206 partial content\r\n"));
        assert!(headers.contains(&format!("content-range: bytes 1-3/{}", VIDEO.len())));
        assert_eq!(&response[body_start + 4..], &VIDEO[1..=3]);
    }
}
