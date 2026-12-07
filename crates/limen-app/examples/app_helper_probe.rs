#![allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::similar_names
)]

//! Drive `limen-app-helper` without a VM: stand in for Home, give it test
//! surfaces and print what it sends back. Commands on stdin:
//! `open ID KIND W H`, `show ID N`, `title ID TEXT`, `size ID W H`,
//! `attach ID PARENT [DX DY]`, `close ID`, `quit`, `exit` (Home dies).

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::io::BufRead;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use limen_app::window_ipc::{
        DISPLAY_SURFACES, Incoming, Receiver, ToHelper, ToHome, WindowKind, listen, surface_port,
    };
    use limen_xpc::PresentationSurface;

    unsafe extern "C" {
        fn IOSurfaceLock(surface: *mut std::ffi::c_void, options: u32, seed: *mut u32) -> i32;
        fn IOSurfaceUnlock(surface: *mut std::ffi::c_void, options: u32, seed: *mut u32) -> i32;
        fn IOSurfaceGetBaseAddress(surface: *mut std::ffi::c_void) -> *mut u8;
        fn IOSurfaceGetBytesPerRow(surface: *mut std::ffi::c_void) -> usize;
    }

    let mut args = std::env::args().skip(1);
    let mut helper = args
        .next()
        .expect("usage: app_helper_probe HELPER-EXECUTABLE [APPS-ROOT APP-ID NAME ICON]");
    // Optionally run a per-app copy, as Home does.
    if let (Some(root), Some(app_id), Some(name), Some(icon)) =
        (args.next(), args.next(), args.next(), args.next())
    {
        let template = std::path::Path::new(&helper)
            .ancestors()
            .nth(3)
            .expect("template");
        let icon = std::fs::read(icon).expect("icon");
        let icns = limen_app::app_bundles::render_icon(&icon)
            .map(|images| limen_app::app_bundles::icns(&images));
        std::fs::create_dir_all(&root).expect("apps root");
        let started = std::time::Instant::now();
        let executable = limen_app::app_bundles::ensure(
            std::path::Path::new(&root),
            template,
            &app_id,
            &name,
            icns.as_deref(),
        )
        .expect("bundle");
        println!("BUNDLE {} in {:?}", executable.display(), started.elapsed());
        helper = executable.to_string_lossy().into_owned();
    }
    let name = format!("dev.limen.windows.{}.probe", std::process::id());
    let service = Arc::new(Receiver::check_in(&name).expect("check in"));
    let (events, received) = mpsc::channel();
    listen(Arc::clone(&service), "probe", move |incoming| {
        events.send(incoming).is_ok()
    })
    .expect("listener");
    let mut child = std::process::Command::new(&helper)
        .args(["--host", &name, "--token", "probe-token"])
        .spawn()
        .expect("spawn helper");
    let Ok(Incoming::Message {
        body,
        reply: Some(link),
        ..
    }) = received.recv_timeout(Duration::from_secs(10))
    else {
        panic!("no hello from the helper");
    };
    let hello: ToHome = serde_json::from_slice(&body).expect("hello");
    println!("EVENT {hello:?}");
    service.watch(&link).expect("watch helper");

    let pattern = |width: u32, height: u32, colour: [u8; 4]| {
        let surface = PresentationSurface::new_bgra(width, height).expect("surface");
        unsafe {
            IOSurfaceLock(surface.as_ptr(), 0, std::ptr::null_mut());
            let base = IOSurfaceGetBaseAddress(surface.as_ptr());
            let stride = IOSurfaceGetBytesPerRow(surface.as_ptr());
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let edge =
                        x < 4 || y < 4 || x + 4 >= width as usize || y + 4 >= height as usize;
                    let pixel = if edge {
                        [255, 255, 255, colour[3]]
                    } else {
                        colour
                    };
                    std::ptr::copy_nonoverlapping(pixel.as_ptr(), base.add(y * stride + x * 4), 4);
                }
            }
            IOSurfaceUnlock(surface.as_ptr(), 0, std::ptr::null_mut());
        }
        surface
    };
    // XRGB guests leave alpha undefined; PROBE_ALPHA=0 checks it is ignored.
    let alpha = std::env::var("PROBE_ALPHA")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(255);
    let colours = [
        [40, 40, 200, alpha],
        [40, 200, 40, alpha],
        [200, 40, 40, alpha],
    ];
    let mut kept = Vec::new();
    let send = |message: &ToHelper, ports: Vec<u32>| {
        let body = serde_json::to_vec(message).expect("encode");
        if let Err(error) = link.send(&body, ports, None) {
            println!("SEND-FAILED {error}");
        }
    };

    std::thread::spawn(move || {
        while let Ok(incoming) = received.recv() {
            match incoming {
                Incoming::Message { body, .. } => match serde_json::from_slice::<ToHome>(&body) {
                    Ok(event) => println!("EVENT {event:?}"),
                    Err(error) => println!("BAD {error}"),
                },
                Incoming::PeerDied(_) => println!("HELPER-DIED"),
                Incoming::Other => {}
            }
        }
    });

    for line in std::io::stdin().lock().lines() {
        let line = line.expect("stdin");
        let words: Vec<&str> = line.split_whitespace().collect();
        let number = |index: usize| {
            words
                .get(index)
                .and_then(|word| word.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let id = number(1) as u32;
        match words.first().copied() {
            Some("open") => {
                let kind = match words.get(2).copied() {
                    Some("popup") => WindowKind::Popup,
                    Some("dialog") => WindowKind::Dialog,
                    _ => WindowKind::Window { resizable: true },
                };
                let (width, height) = (number(3), number(4));
                let mut ports = Vec::new();
                for colour in colours.iter().take(DISPLAY_SURFACES) {
                    let surface = pattern((width * 2.0) as u32, (height * 2.0) as u32, *colour);
                    ports.push(unsafe { surface_port(surface.as_ptr()) });
                    kept.push(surface);
                }
                send(
                    &ToHelper::Open {
                        id,
                        title: format!("Probe {id}"),
                        kind,
                        width,
                        height,
                        top_left: Some((300.0 + f64::from(id) * 40.0, 900.0)),
                        scale: 2.0,
                        // Never take the keyboard from whoever uses the Mac.
                        activate: false,
                    },
                    ports,
                );
            }
            Some("show") => send(
                &ToHelper::Show {
                    id,
                    surface: number(2) as u8,
                },
                Vec::new(),
            ),
            Some("title") => send(
                &ToHelper::Title {
                    id,
                    title: words[2..].join(" "),
                },
                Vec::new(),
            ),
            Some("size") => send(
                &ToHelper::Size {
                    id,
                    width: number(2),
                    height: number(3),
                },
                Vec::new(),
            ),
            Some("attach") => send(
                &ToHelper::Attach {
                    id,
                    parent: number(2) as u32,
                    offset: (words.len() > 3).then(|| (number(3), number(4))),
                },
                Vec::new(),
            ),
            Some("close") => send(&ToHelper::Close { id }, Vec::new()),
            Some("quit") => send(&ToHelper::Quit, Vec::new()),
            Some("exit") => std::process::exit(0),
            Some("wait") => std::thread::sleep(Duration::from_secs_f64(number(1))),
            Some("status") => println!("HELPER-STATUS {:?}", child.try_wait()),
            _ => {}
        }
    }
    let _ = child.wait();
}
