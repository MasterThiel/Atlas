//! Direct, bounded loopback readiness. Launch on connection refusal only.
use std::{
    fs,
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::{Duration, Instant},
};

pub const HOME: &str = "http://127.0.0.1:47833/";
const TIMEOUT: Duration = Duration::from_secs(2);
const CAP: usize = 1024 * 1024;
// Windows loopback refusal on the target machine took 2.03 s. A two-second
// connect timeout would mask WSAECONNREFUSED and prevent cold startup.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);

pub fn board(uri: &str) -> bool {
    uri.strip_prefix(HOME)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with(['?', '#']))
}
pub fn allowed(uri: &str) -> bool {
    uri.starts_with(HOME)
        || uri.starts_with("data:")
        || uri
            .strip_prefix("blob:")
            .is_some_and(|s| s.starts_with(HOME))
}

pub fn profile() -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::other("LOCALAPPDATA is unavailable"))?;
    Ok(PathBuf::from(base).join("Atlas Portable").join("WebView"))
}
pub fn pinned(profile: &Path, arg: Option<&str>) -> bool {
    match arg {
        Some("--pinned") => true,
        Some("--unpinned") => false,
        _ => fs::read(profile.join("pinned.txt")).is_ok_and(|v| v == b"1"),
    }
}
pub(crate) fn root() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.ancestors()
        .find(|p| {
            p.join("rust-desktop/Cargo.toml").is_file()
                && p.join("serve.py").is_file()
                && p.join("ui/index.html").is_file()
        })
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("Launch Atlas from its roadmap folder"))
}

fn matches_page(response: &[u8], expected: &[u8]) -> bool {
    let Some(i) = response.windows(4).position(|s| s == b"\r\n\r\n") else {
        return false;
    };
    let Ok(header) = std::str::from_utf8(&response[..i]) else {
        return false;
    };
    let mut lines = header.lines();
    let Some(status) = lines.next() else {
        return false;
    };
    (status.starts_with("HTTP/1.0 200 ") || status.starts_with("HTTP/1.1 200 "))
        && lines.any(|l| {
            l.to_ascii_lowercase()
                .starts_with("content-type: text/html")
        })
        && !expected.is_empty()
        && response[i + 4..] == *expected
}

fn ready(page: &[u8]) -> io::Result<bool> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 47833));
    probe(addr, page)
}

fn probe(addr: SocketAddr, page: &[u8]) -> io::Result<bool> {
    let mut sock = match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => return Ok(false),
        Err(e) => return Err(e),
    };
    sock.set_write_timeout(Some(TIMEOUT))?;
    sock.write_all(b"GET / HTTP/1.0\r\nHost: 127.0.0.1:47833\r\nConnection: close\r\n\r\n")?;
    let deadline = Instant::now() + TIMEOUT;
    let mut response = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(ErrorKind::TimedOut)?;
        sock.set_read_timeout(Some(remaining))?;
        let n = sock.read(&mut buf)?;
        if n == 0 {
            break;
        }
        response.extend_from_slice(&buf[..n]);
        if response.len() > CAP {
            return Err(io::Error::other("Roadmap response too large"));
        }
    }
    if matches_page(&response, page) {
        Ok(true)
    } else {
        Err(io::Error::other(
            "Unexpected service on port 47833. Check the local roadmap server.",
        ))
    }
}

fn start(dir: &Path) -> io::Result<Child> {
    let python = std::env::var_os("ATLAS_PYTHON")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|base| PathBuf::from(base).join(r"Microsoft\WindowsApps\python.exe"))
        })
        .filter(|p| p.is_absolute() && p.exists())
        .ok_or_else(|| io::Error::other("Run Start Atlas.cmd to locate Python."))?;
    Command::new(python)
        .current_dir(dir)
        .arg("-B")
        .arg(dir.join("atlas.py"))
        .arg("--desktop-service")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn() // CREATE_NO_WINDOW
}

fn connect(child: &mut Option<Child>) -> io::Result<()> {
    let root = root()?;
    let page = fs::read(root.join("ui/index.html"))?;
    if ready(&page)? {
        return Ok(());
    }
    let running = match child {
        Some(p) => p.try_wait()?.is_none(),
        None => false,
    };
    if !running {
        *child = Some(start(&root)?);
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(200));
        if ready(&page)? {
            return Ok(());
        }
        if let Some(p) = child
            && p.try_wait()?.is_some()
        {
            break;
        }
    }
    Err(io::Error::other("Local roadmap server did not start"))
}

/// Serial worker never blocks the window's STA or starts a second child on timeout.
/// Keep the child stdin pipe open for this window. Existing servers are borrowed.
pub fn worker() -> (Sender<()>, Receiver<io::Result<()>>) {
    let (run, requests) = channel();
    let (results, receive) = channel();
    thread::spawn(move || {
        let mut child = None;
        while requests.recv().is_ok() {
            if results.send(connect(&mut child)).is_err() {
                break;
            }
        }
    });
    (run, receive)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires Python and a free portable Atlas port"]
    fn desktop_server_lifetime() {
        let dir = root().unwrap();
        let page = fs::read(dir.join("ui/index.html")).unwrap();
        assert!(!ready(&page).unwrap(), "close the portable server first");
        let mut child = None;
        connect(&mut child).unwrap();
        assert!(ready(&page).unwrap());
        let mut process = child.unwrap();
        drop(process.stdin.take());
        for _ in 0..60 {
            if let Some(status) = process.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        process.kill().unwrap();
        panic!("child failed to exit after the native window disconnected");
    }

    #[test]
    fn loopback_probe_and_refusal() {
        let socket = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = socket.local_addr().unwrap();
        let responder = thread::spawn(move || {
            for _ in 0..2 {
                let (mut request, _) = socket.accept().unwrap();
                let mut bytes = [0; 16];
                request.read_exact(&mut bytes).unwrap();
                assert_eq!(&bytes, b"GET / HTTP/1.0\r\n");
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    request.read_exact(&mut bytes[..1]).unwrap();
                    header.push(bytes[0]);
                }
                request
                    .write_all(
                        b"HTTP/1.0 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\nfixture",
                    )
                    .unwrap();
            }
        });
        assert!(probe(addr, b"fixture").unwrap());
        assert!(probe(addr, b"wrong").is_err());
        responder.join().unwrap();
        assert!(!probe(addr, b"fixture").unwrap());
    }
    #[test]
    fn confines_navigation_and_bridge() {
        assert!(board(HOME));
        assert!(board(&format!("{HOME}?project=demo#task")));
        assert!(allowed(&format!("{HOME}main.js")));
        assert!(allowed(&format!("blob:{HOME}asset")));
        assert!(allowed("data:image/png;base64,AA"));
        assert!(!board(&format!("{HOME}data")));
        for url in [
            "https://127.0.0.1:47833/",
            "http://127.0.0.1:47833.evil/",
            "http://127.0.0.1:47833@other/",
            "http://127.0.0.1:478331/",
            "http://user@127.0.0.1:47833/",
            "file:///C:/",
            "blob:https://example.org/",
        ] {
            assert!(!allowed(url) && !board(url));
        }
    }
    #[test]
    fn rejects_redirect_and_wrong_page() {
        let page = b"<div id=\"root\">Portable</div>";
        let reply = |status| {
            [
                format!(
                    "HTTP/1.0 {status} Status\r\nContent-Type: text/html; charset=utf-8\r\n\r\n"
                )
                .as_bytes(),
                page,
            ]
            .concat()
        };
        assert!(matches_page(&reply(200), page));
        assert!(!matches_page(&reply(302), page));
        assert!(!matches_page(&reply(200), b"Portable"));
        assert!(!matches_page(b"", page));
    }
    #[test]
    fn pin_interoperates_with_csharp() {
        let path = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("fixture-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let pin = path.join("pinned.txt");
        assert!(!pinned(&path, None));
        assert!(pinned(&path, Some("--pinned")));
        fs::write(&pin, b"1").unwrap();
        assert!(pinned(&path, None));
        assert!(!pinned(&path, Some("--unpinned")));
        fs::remove_file(pin).unwrap();
        fs::remove_dir(path).unwrap();
    }
}
