use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use russh::client::{Handle, Handler};
use tokio::{
    net::TcpListener,
    task::{JoinHandle, JoinSet},
};

pub const DEFAULT_HTTP_FORWARD_PORT: u16 = 18080;

pub fn http_forward_origin(domain: &str, port: u16) -> String {
    if port == 80 {
        format!("http://{domain}")
    } else {
        format!("http://{domain}:{port}")
    }
}

trait Upstream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Upstream for T {}

type Connect = dyn Fn(u16) -> Pin<Box<dyn Future<Output = anyhow::Result<Box<dyn Upstream>>> + Send>>
    + Send
    + Sync;
type Routes = Arc<Mutex<HashMap<String, Arc<Route>>>>;
type Body = UnsyncBoxBody<Bytes, hyper::Error>;

struct Route {
    host: String,
    port: u16,
    connect: Box<Connect>,
}

pub(crate) struct Registration {
    routes: Routes,
    domain: String,
    pub port: u16,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.routes.lock().unwrap().remove(&self.domain);
    }
}

struct Proxy {
    port: u16,
    routes: Routes,
    task: Option<JoinHandle<()>>,
}

pub(crate) async fn register<H: Handler<Error = anyhow::Error> + 'static>(
    ssh: Arc<Handle<H>>,
    domain: String,
    listen_port: u16,
    host: String,
    port: u16,
) -> anyhow::Result<Registration> {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    static PROXY: tokio::sync::Mutex<Option<Proxy>> = tokio::sync::Mutex::const_new(None);
    let mut proxy = PROXY.lock().await;
    anyhow::ensure!(listen_port != 0, "HTTP mapping requires a fixed local port");
    if let Some(active) = proxy.as_ref().filter(|active| active.port != listen_port) {
        anyhow::ensure!(
            active.routes.lock().unwrap().is_empty(),
            "stop all HTTP mappings before changing the listening port"
        );
        // Release the old listener before another registration can use its port.
        if let Some(old) = proxy.take() {
            old.stop().await;
        }
    }
    if proxy.is_none() {
        let runtime = RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .expect("cannot start the HTTP mapping runtime")
        });
        *proxy = Some(runtime.spawn(Proxy::listen(listen_port)).await??);
    }
    proxy
        .as_ref()
        .unwrap()
        .add(domain, host, port, move |host, port, peer| {
            let ssh = ssh.clone();
            async move {
                let channel = ssh
                    .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", u32::from(peer))
                    .await?;
                Ok(channel.into_stream())
            }
        })
}

impl Proxy {
    async fn listen(port: u16) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| format!("cannot listen on 127.0.0.1:{port}"))?;
        let port = listener.local_addr()?.port();
        let routes = Routes::default();
        let active = routes.clone();
        let task = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept(), if clients.len() < 128 => {
                        let Ok((socket, peer)) = result else { break };
                        let routes = active.clone();
                        clients.spawn(async move {
                            let service = service_fn(move |request| {
                                let routes = routes.clone();
                                        async move {
                                    Ok::<_, std::convert::Infallible>(
                                        proxy_request(request, &routes, port, peer.port()).await
                                    )
                                }
                            });
                            let mut http = hyper::server::conn::http1::Builder::new();
                            http.timer(hyper_util::rt::TokioTimer::new())
                                .header_read_timeout(Duration::from_secs(15));
                            let _ = http.serve_connection(TokioIo::new(socket), service).with_upgrades().await;
                        });
                    }
                    _ = clients.join_next(), if !clients.is_empty() => {}
                }
            }
        });
        Ok(Self {
            port,
            routes,
            task: Some(task),
        })
    }

    fn add<F, Fut, Stream>(
        &self,
        domain: String,
        host: String,
        port: u16,
        connect: F,
    ) -> anyhow::Result<Registration>
    where
        F: Fn(String, u16, u16) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<Stream>> + Send + 'static,
        Stream: Upstream + 'static,
    {
        anyhow::ensure!(
            valid_domain(&domain) && port != 0 && !host.is_empty(),
            "invalid HTTP mapping"
        );
        let mut routes = self.routes.lock().unwrap();
        anyhow::ensure!(
            !routes.contains_key(&domain),
            "HTTP domain is already in use"
        );
        let target = host.clone();
        routes.insert(
            domain.clone(),
            Arc::new(Route {
                host,
                port,
                connect: Box::new(move |peer| {
                    let stream = connect(target.clone(), port, peer);
                    Box::pin(async move { Ok(Box::new(stream.await?) as Box<dyn Upstream>) })
                }),
            }),
        );
        Ok(Registration {
            routes: self.routes.clone(),
            domain,
            port: self.port,
        })
    }
}

impl Proxy {
    async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

pub fn valid_domain(domain: &str) -> bool {
    domain.len() <= 253
        && domain.strip_suffix(".localhost").is_some_and(|prefix| {
            prefix.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
        })
}

fn request_domain<T>(request: &Request<T>, port: u16) -> Option<String> {
    if request.method() == hyper::Method::CONNECT
        || request.uri().scheme().is_some()
        || request.uri().authority().is_some()
        || request.headers().get_all(header::HOST).iter().count() != 1
    {
        return None;
    }
    let authority: hyper::http::uri::Authority = request
        .headers()
        .get(header::HOST)?
        .to_str()
        .ok()?
        .parse()
        .ok()?;
    let host = authority.host();
    let domain = host.to_ascii_lowercase();
    let request_port = if authority.as_str() == host {
        80
    } else {
        authority.port_u16()?
    };
    (request_port == port && valid_domain(&domain)).then_some(domain)
}

fn response(status: StatusCode, message: &'static str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from_static(message.as_bytes()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = status;
    response
}

async fn proxy_request(
    mut request: Request<Incoming>,
    routes: &Routes,
    port: u16,
    peer: u16,
) -> Response<Body> {
    let Some(domain) = request_domain(&request, port) else {
        return response(StatusCode::BAD_REQUEST, "Invalid local mapping address");
    };
    let origin = http_forward_origin(&domain, port);
    if request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|value| value == "cross-site")
        && (request.method() != hyper::Method::GET
            || request
                .headers()
                .get("sec-fetch-mode")
                .is_none_or(|value| value != "navigate")
            || request
                .headers()
                .get("sec-fetch-dest")
                .is_none_or(|value| value != "document"))
    {
        return response(
            StatusCode::FORBIDDEN,
            "Cross-site access to the local mapping is blocked",
        );
    }
    let target = routes.lock().unwrap().get(&domain).cloned();
    let Some(target) = target else {
        return response(
            StatusCode::NOT_FOUND,
            "HTTP mapping is stopped or unavailable",
        );
    };
    let websocket = request
        .headers()
        .get(header::UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"));
    if websocket
        && request
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|value| value != origin.as_str())
    {
        return response(
            StatusCode::FORBIDDEN,
            "WebSocket origin does not match the local mapping",
        );
    }
    let browser = websocket.then(|| hyper::upgrade::on(&mut request));
    strip_hop_headers(request.headers_mut(), websocket);
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let stream = (target.connect)(peer).await?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(connection.with_upgrades());
        Ok::<_, anyhow::Error>(sender.send_request(request).await?)
    })
    .await;
    let Ok(Ok(mut upstream)) = result else {
        return response(
            StatusCode::BAD_GATEWAY,
            "Could not reach the HTTP service through SSH",
        );
    };
    let upgraded = websocket && upstream.status() == StatusCode::SWITCHING_PROTOCOLS;
    if upgraded && let Some(browser) = browser {
        let server = hyper::upgrade::on(&mut upstream);
        let routes = routes.clone();
        let target = Arc::downgrade(&target);
        tokio::spawn(async move {
            if let (Ok(browser), Ok(server)) = tokio::join!(browser, server) {
                let mut browser = TokioIo::new(browser);
                let mut server = TokioIo::new(server);
                let transfer = tokio::io::copy_bidirectional(&mut browser, &mut server);
                tokio::pin!(transfer);
                loop {
                    tokio::select! {
                        _ = &mut transfer => break,
                        _ = tokio::time::sleep(Duration::from_millis(250)) => {
                            if !routes.lock().unwrap().get(&domain).is_some_and(|route| Arc::downgrade(route).ptr_eq(&target)) { break; }
                        }
                    }
                }
            }
        });
    }
    rewrite_redirect(upstream.headers_mut(), &target.host, target.port, &origin);
    strip_hop_headers(upstream.headers_mut(), upgraded);
    upstream.map(BodyExt::boxed_unsync)
}

fn rewrite_redirect(headers: &mut hyper::HeaderMap, host: &str, port: u16, origin: &str) {
    let Some(location) = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
    else {
        return;
    };
    let absolute = location
        .strip_prefix("//")
        .map(|rest| format!("http://{rest}"));
    let Ok(uri) = absolute
        .as_deref()
        .unwrap_or(location)
        .parse::<hyper::Uri>()
    else {
        return;
    };
    if uri.scheme_str() != Some("http") {
        return;
    }
    let Some(authority) = uri.authority() else {
        return;
    };
    if !authority
        .host()
        .trim_matches(['[', ']'])
        .eq_ignore_ascii_case(host.trim_matches(['[', ']']))
        || authority.port_u16().unwrap_or(80) != port
    {
        return;
    }
    let path = uri.path_and_query().map_or("/", |path| path.as_str());
    if let Ok(value) = header::HeaderValue::from_str(&format!("{origin}{path}")) {
        headers.insert(header::LOCATION, value);
    }
}

fn strip_hop_headers(headers: &mut hyper::HeaderMap, upgrade: bool) {
    let names: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| header::HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in names {
        if name != header::HOST && (!upgrade || name != header::UPGRADE) {
            headers.remove(name);
        }
    }
    for name in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "te",
        "trailer",
        "transfer-encoding",
        "proxy-authorization",
        "proxy-authenticate",
    ] {
        headers.remove(name);
    }
    if upgrade {
        headers.insert(
            header::CONNECTION,
            header::HeaderValue::from_static("upgrade"),
        );
    } else {
        headers.remove(header::UPGRADE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn two_local_domains_share_a_listener_and_route_independently() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpStream,
        };

        let proxy = Proxy::listen(0).await.unwrap();
        assert!(Proxy::listen(proxy.port).await.is_err());
        let mut registrations = HashMap::new();
        for (domain, body) in [("one.localhost", "one"), ("two.localhost", "two")] {
            let upstream = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let registration = proxy
                .add(
                    domain.into(),
                    "127.0.0.1".into(),
                    upstream.local_addr().unwrap().port(),
                    |host, target, _| async move {
                        assert_eq!(host, "127.0.0.1");
                        Ok(TcpStream::connect((host.as_str(), target)).await?)
                    },
                )
                .unwrap();
            assert_eq!(registration.port, proxy.port);
            registrations.insert(domain, registration);
            tokio::spawn(async move {
                let (socket, _) = upstream.accept().await.unwrap();
                let service = service_fn(move |request: Request<Incoming>| async move {
                    assert_eq!(request.uri().path(), "/login");
                    assert!(
                        request.headers()[header::HOST]
                            .to_str()
                            .unwrap()
                            .starts_with(domain)
                    );
                    Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from_static(
                        body.as_bytes(),
                    ))))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }

        let request = |domain: &'static str| async move {
            let mut socket = TcpStream::connect(("127.0.0.1", proxy.port)).await.unwrap();
            socket
                .write_all(
                    format!(
                        "GET /login HTTP/1.1\r\nHost: {domain}:{}\r\nConnection: close\r\n\r\n",
                        proxy.port
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut result = String::new();
            socket.read_to_string(&mut result).await.unwrap();
            result
        };
        assert!(request("one.localhost").await.ends_with("one"));
        assert!(request("two.localhost").await.ends_with("two"));
        registrations.remove("one.localhost");
        assert!(request("one.localhost").await.starts_with("HTTP/1.1 404"));
    }

    #[tokio::test]
    async fn fixed_port_can_be_reused_after_the_listener_stops() {
        let proxy = Proxy::listen(0).await.unwrap();
        let port = proxy.port;
        proxy.stop().await;
        assert_eq!(Proxy::listen(port).await.unwrap().port, port);
    }

    #[test]
    fn routing_requires_the_exact_local_authority() {
        let request = |host: &str, uri: &str| {
            Request::builder()
                .uri(uri)
                .header(header::HOST, host)
                .body(())
                .unwrap()
        };
        assert_eq!(
            request_domain(&request("ADMIN.localhost:18080", "/"), 18080).as_deref(),
            Some("admin.localhost")
        );
        assert_eq!(
            request_domain(&request("admin.localhost", "/"), 80).as_deref(),
            Some("admin.localhost")
        );
        assert_eq!(request_domain(&request("admin.localhost", "/"), 9090), None);
        assert_eq!(
            request_domain(&request("admin.localhost:99999", "/"), 80),
            None
        );
        assert_eq!(
            http_forward_origin("admin.localhost", 80),
            "http://admin.localhost"
        );
        assert_eq!(
            http_forward_origin("admin.localhost", 9090),
            "http://admin.localhost:9090"
        );
        assert_eq!(
            request_domain(&request("admin.localhost:80", "/"), 18080),
            None
        );
        assert_eq!(
            request_domain(&request("evil.example:18080", "/"), 18080),
            None
        );
        assert_eq!(
            request_domain(
                &request("admin.localhost:18080", "http://other.example/"),
                18080
            ),
            None
        );
    }

    #[test]
    fn redirects_for_the_ssh_target_stay_on_the_local_mapping() {
        let mut headers = hyper::HeaderMap::new();
        headers.insert(
            header::LOCATION,
            header::HeaderValue::from_static("http://127.0.0.1:8080/login?a=1"),
        );
        rewrite_redirect(
            &mut headers,
            "127.0.0.1",
            8080,
            "http://admin.localhost:18080",
        );
        assert_eq!(
            headers[header::LOCATION],
            "http://admin.localhost:18080/login?a=1"
        );
        headers.insert(
            header::LOCATION,
            header::HeaderValue::from_static("https://example.test/login"),
        );
        rewrite_redirect(
            &mut headers,
            "127.0.0.1",
            8080,
            "http://admin.localhost:18080",
        );
        assert_eq!(headers[header::LOCATION], "https://example.test/login");
    }

    #[test]
    fn mapping_domains_only_accept_localhost_subdomains() {
        for domain in ["mysql.dev.localhost", "a.localhost"] {
            assert!(valid_domain(domain));
        }
        for domain in [
            "localhost",
            "bad-.localhost",
            "example.com",
            "a.localhost.example.com",
            "a..localhost",
        ] {
            assert!(!valid_domain(domain), "{domain}");
        }
    }
}
