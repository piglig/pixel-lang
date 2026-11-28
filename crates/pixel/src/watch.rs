//! `pixel play --watch`: a tiny local server that rebuilds the project on every change
//! and tells the open player to reload.
//!
//! Only 127.0.0.1 is bound, and requests must name it in their Host header, so other
//! web pages cannot reach the project through DNS rebinding. Standard library only:
//! files are polled, and the player listens with Server-Sent Events.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

/// The latest build and a counter that moves whenever it changes.
struct Build {
    version: u64,
    cart: Result<Vec<u8>, String>,
}

type Shared = Arc<(Mutex<Build>, Condvar)>;

const POLL: Duration = Duration::from_millis(250);
const HEARTBEAT: Duration = Duration::from_secs(15);

/// Size and modification time of every file the cartridge is built from.
fn fingerprint(project: &Path) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
    let mut out = Vec::new();
    let mut stack = vec![project.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" {
                continue;
            }
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(path),
                Ok(m) => out.push((path, m.len(), m.modified().ok())),
                Err(_) => {}
            }
        }
    }
    out.sort();
    out
}

/// Checks and packs the project with a plain cover: fast, and tolerant of a replay
/// that no longer matches code being edited.
pub fn build(project: &Path) -> Result<Vec<u8>, String> {
    let cart = crate::load_project(project).map_err(crate::failure_text)?;
    pxweb::host::build(&cart)?;
    let cover = pxc::Cover::Solid(cart.manifest.cover.rgb().map_err(|e| e.to_string())?);
    pxc::pack(&cart, &cover).map_err(|e| e.to_string())
}

fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn handle(
    mut stream: TcpStream,
    shared: Shared,
    page: Arc<String>,
    port: u16,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut host = String::new();
    for _ in 0..100 {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("host") {
                host = v.trim().to_string();
            }
        }
    }
    let allowed = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if !allowed.contains(&host) {
        return respond(
            &mut stream,
            "403 Forbidden",
            "text/plain",
            b"only reachable as 127.0.0.1",
        );
    }
    let mut parts = request.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if method != "GET" {
        return respond(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain",
            b"GET only",
        );
    }
    match path {
        "/" => respond(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            page.as_bytes(),
        ),
        "/cart" => {
            let build = shared.0.lock().expect("build lock");
            match &build.cart {
                Ok(bytes) => respond(&mut stream, "200 OK", "image/png", bytes),
                Err(e) => respond(
                    &mut stream,
                    "422 Unprocessable Content",
                    "text/plain; charset=utf-8",
                    e.as_bytes(),
                ),
            }
        }
        "/events" => {
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: keep-alive\r\n\r\n")?;
            stream.flush()?;
            let (lock, changed) = &*shared;
            let mut seen = lock.lock().expect("build lock").version;
            loop {
                let guard = lock.lock().expect("build lock");
                let (guard, _) = changed
                    .wait_timeout_while(guard, HEARTBEAT, |b| b.version == seen)
                    .expect("build lock");
                let version = guard.version;
                drop(guard);
                if version != seen {
                    seen = version;
                    write!(stream, "data: {version}\n\n")?;
                } else {
                    // A comment keeps proxies quiet and notices closed tabs.
                    write!(stream, ": alive\n\n")?;
                }
                stream.flush()?;
            }
        }
        _ => respond(&mut stream, "404 Not Found", "text/plain", b"not found"),
    }
}

/// Serves the player for `project` until interrupted. `page` is the player HTML.
pub fn serve(
    project: PathBuf,
    page: impl Fn(u16) -> String,
    open: impl Fn(&str),
) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let page = Arc::new(page(port));
    let first = build(&project);
    report(&first);
    let shared: Shared = Arc::new((
        Mutex::new(Build {
            version: 1,
            cart: first,
        }),
        Condvar::new(),
    ));

    let watched = shared.clone();
    let dir = project.clone();
    std::thread::spawn(move || {
        let mut last = fingerprint(&dir);
        loop {
            std::thread::sleep(POLL);
            let now = fingerprint(&dir);
            if now == last {
                continue;
            }
            last = now;
            let cart = build(&dir);
            report(&cart);
            let (lock, changed) = &*watched;
            let mut b = lock.lock().expect("build lock");
            b.version += 1;
            b.cart = cart;
            changed.notify_all();
        }
    });

    let url = format!("http://127.0.0.1:{port}/");
    println!("watching {} at {url} (Ctrl+C to stop)", project.display());
    open(&url);
    for stream in listener.incoming().flatten() {
        let (shared, page) = (shared.clone(), page.clone());
        std::thread::spawn(move || {
            let _ = handle(stream, shared, page, port);
        });
    }
    Ok(())
}

fn report(build: &Result<Vec<u8>, String>) {
    let time = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() % 86_400);
    let stamp = format!(
        "{:02}:{:02}:{:02} UTC",
        time / 3600,
        time / 60 % 60,
        time % 60
    );
    match build {
        Ok(_) => println!("{stamp}  built"),
        Err(e) => println!("{stamp}  build failed:\n{e}"),
    }
}
