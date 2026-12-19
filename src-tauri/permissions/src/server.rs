//! One read-only fixture per local worker. No process, workspace mount or outbound client.
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{interval, sleep, timeout},
};

pub const MAX_SECONDS: u64 = 300;
pub const MAX_BYTES: usize = 256 * 1024;
pub struct Server {
    pub url: String,
    task: JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort()
    }
}
impl Server {
    pub fn running(&self) -> bool {
        !self.task.is_finished()
    }
    pub async fn start(
        html: String,
        seconds: u64,
        allowed: impl Fn() -> bool + Send + Sync + 'static,
    ) -> io::Result<Self> {
        if !(1..=MAX_SECONDS).contains(&seconds) || html.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !allowed() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let path = format!("/{}", uuid::Uuid::new_v4().simple());
        let url = format!("http://{addr}{path}");
        let task = tokio::spawn(async move {
            let mut check = interval(Duration::from_millis(100));
            let deadline = sleep(Duration::from_secs(seconds));
            tokio::pin!(deadline);
            let serve = async {
                while let Ok((socket, peer)) = listener.accept().await {
                    if !peer.ip().is_loopback() || !allowed() {
                        break;
                    }
                    let _ = timeout(
                        Duration::from_secs(1),
                        reply(socket, addr, &path, &html, &allowed),
                    )
                    .await;
                }
            };
            tokio::pin!(serve);
            loop {
                tokio::select! {
                    biased;
                    _=&mut deadline=>break,
                    _=check.tick()=>if !allowed(){break},
                    _=&mut serve=>break,
                }
            }
        });
        Ok(Self { url, task })
    }
}

async fn reply(
    mut socket: TcpStream,
    addr: SocketAddr,
    path: &str,
    body: &str,
    allowed: &impl Fn() -> bool,
) -> io::Result<()> {
    let mut buf = [0; 8192];
    let mut used = 0;
    while !buf[..used].windows(4).any(|w| w == b"\r\n\r\n") {
        let n = socket.read(&mut buf[used..]).await?;
        if n == 0 {
            return Ok(());
        }
        used += n;
    }
    let request = std::str::from_utf8(&buf[..used]).unwrap_or_default();
    let mut lines = request.split("\r\n");
    let method = lines.next().unwrap_or_default();
    let hosts: Vec<_> = lines
        .take_while(|s| !s.is_empty())
        .filter_map(|s| s.split_once(':'))
        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.trim())
        .collect();
    let head = method == format!("HEAD {path} HTTP/1.1");
    if (!head && method != format!("GET {path} HTTP/1.1"))
        || hosts != [addr.to_string()]
        || !allowed()
    {
        return socket
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
    }
    let headers=format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\r\n",body.len());
    socket.write_all(headers.as_bytes()).await?;
    if !head {
        socket.write_all(body.as_bytes()).await?
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    async fn fetch(addr: &str, method: &str, path: &str, host: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("{method} /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut r = String::new();
        timeout(Duration::from_secs(2), s.read_to_string(&mut r))
            .await
            .unwrap()
            .unwrap();
        r
    }
    #[tokio::test]
    async fn private_fixture_and_revoke() {
        let live = Arc::new(AtomicBool::new(true));
        let flag = live.clone();
        let server = Server::start("fixture".into(), 5, move || flag.load(Ordering::SeqCst))
            .await
            .unwrap();
        let (addr, path) = server
            .url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        assert!(addr.starts_with("127.0.0.1:"));
        let response = fetch(addr, "GET", path, addr).await;
        assert!(
            response.contains("Content-Security-Policy: sandbox") && response.ends_with("fixture")
        );
        for (method, target, host) in [
            ("GET", path, "wrong.test"),
            ("GET", "../Cargo.toml", addr),
            ("POST", path, addr),
        ] {
            assert!(fetch(addr, method, target, host)
                .await
                .starts_with("HTTP/1.1 404"));
        }
        live.store(false, Ordering::SeqCst);
        timeout(Duration::from_secs(2), async {
            while server.running() {
                sleep(Duration::from_millis(10)).await
            }
        })
        .await
        .unwrap();
        assert!(TcpStream::connect(addr).await.is_err());
    }
    #[tokio::test]
    async fn bounds_expiry_and_drop() {
        assert!(Server::start(String::new(), 1, || false).await.is_err());
        assert!(Server::start("x".repeat(MAX_BYTES + 1), 2, || true)
            .await
            .is_err());
        for seconds in [0, MAX_SECONDS + 1] {
            assert!(Server::start(String::new(), seconds, || true)
                .await
                .is_err());
        }
        for stop in [true, false] {
            let server = Server::start("test".into(), 1, || true).await.unwrap();
            let addr = server.url[7..].split('/').next().unwrap().to_owned();
            let _slow_client = TcpStream::connect(&addr).await.unwrap();
            if stop {
                drop(server)
            } else {
                sleep(Duration::from_millis(1200)).await;
                assert!(!server.running())
            }
            tokio::task::yield_now().await;
            assert!(TcpStream::connect(addr).await.is_err());
        }
    }
}
