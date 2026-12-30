use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use keylight_core::device::ProbeErrorKind;
use keylightd::elgato::{get_lights, probe};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

async fn spawn_mock_http<F, Fut>(handler: F) -> u16
where
    F: Fn(Request<hyper::body::Incoming>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |req| {
                    let h = Arc::clone(&h);
                    async move { Ok::<_, std::convert::Infallible>(h(req).await) }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });
    port
}

#[tokio::test]
async fn probe_parses_accessory_info_and_fallback_names() {
    let port = spawn_mock_http(|req| async move {
        match req.uri().path() {
            "/elgato/accessory-info" => Response::new(Full::new(Bytes::from(
                r#"{
                    "productName": "Elgato Key Light",
                    "hardwareBoardType": 53,
                    "firmwareVersion": "1.0.3",
                    "macAddress": "aa:bb:cc:11:22:33",
                    "displayName": ""
                }"#,
            ))),
            _ => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        }
    })
    .await;

    let info = probe("127.0.0.1", port, 2.0).await.unwrap();
    assert_eq!(info.id, "AABBCC112233");
    assert_eq!(info.product_name, "Elgato Key Light");
    assert_eq!(info.display_name, "Elgato Key Light 2233");
    assert_eq!(info.firmware_version.as_deref(), Some("1.0.3"));
    assert_eq!(info.hardware_board_type, Some(53));

    // Also verify serialNumber fallback + explicit displayName.
    let port2 = spawn_mock_http(|_req| async move {
        Response::new(Full::new(Bytes::from(
            r#"{
                "productName": "Elgato Key Light Air",
                "serialNumber": "CN-1234-ABCD",
                "displayName": "Rim Light"
            }"#,
        )))
    })
    .await;

    let info2 = probe("127.0.0.1", port2, 2.0).await.unwrap();
    assert_eq!(info2.id, "CN1234ABCD");
    assert_eq!(info2.display_name, "Rim Light");
}

#[tokio::test]
async fn probe_classifies_tcp_reset_as_light_refused() {
    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
    sock.set_reuse_address(true).unwrap();
    sock.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).into())
        .unwrap();
    sock.listen(16).unwrap();
    let port = sock.local_addr().unwrap().as_socket_ipv4().unwrap().port();
    sock.set_nonblocking(true).unwrap();
    let std_listener: std::net::TcpListener = sock.into();
    let listener = TcpListener::from_std(std_listener).unwrap();

    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let std_stream = stream.into_std().unwrap();
            let s2 = Socket::from(std_stream);
            let _ = s2.set_linger(Some(Duration::ZERO));
            drop(s2);
        }
    });

    let err = probe("127.0.0.1", port, 2.0).await.unwrap_err();
    assert_eq!(err.kind(), ProbeErrorKind::LightRefused);
}

#[tokio::test]
async fn probe_classifies_bad_payloads_as_not_a_light() {
    // 1. HTTP 500
    let p_500 = spawn_mock_http(|_| async {
        Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Full::new(Bytes::from("error")))
            .unwrap()
    })
    .await;
    assert_eq!(
        probe("127.0.0.1", p_500, 2.0).await.unwrap_err().kind(),
        ProbeErrorKind::NotALight
    );

    // 2. Non-JSON
    let p_txt = spawn_mock_http(|_| async { Response::new(Full::new(Bytes::from("<html>nope</html>"))) }).await;
    assert_eq!(
        probe("127.0.0.1", p_txt, 2.0).await.unwrap_err().kind(),
        ProbeErrorKind::NotALight
    );

    // 3. JSON array instead of object
    let p_arr = spawn_mock_http(|_| async { Response::new(Full::new(Bytes::from("[1,2,3]"))) }).await;
    assert_eq!(
        probe("127.0.0.1", p_arr, 2.0).await.unwrap_err().kind(),
        ProbeErrorKind::NotALight
    );

    // 4. Missing productName
    let p_missing = spawn_mock_http(|_| async {
        Response::new(Full::new(Bytes::from(r#"{"macAddress":"aa:bb:cc:dd:ee:ff"}"#)))
    })
    .await;
    assert_eq!(
        probe("127.0.0.1", p_missing, 2.0).await.unwrap_err().kind(),
        ProbeErrorKind::NotALight
    );
}

#[tokio::test]
async fn probe_classifies_unbound_port_as_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let err = probe("127.0.0.1", port, 2.0).await.unwrap_err();
    assert_eq!(err.kind(), ProbeErrorKind::Unreachable);
}

#[tokio::test]
async fn read_only_refresh_never_sends_put() {
    let put_count = Arc::new(AtomicUsize::new(0));
    let get_count = Arc::new(AtomicUsize::new(0));
    let put_c = Arc::clone(&put_count);
    let get_c = Arc::clone(&get_count);

    let port = spawn_mock_http(move |req| {
        let put_c = Arc::clone(&put_c);
        let get_c = Arc::clone(&get_c);
        async move {
            if req.method() == Method::PUT {
                put_c.fetch_add(1, Ordering::SeqCst);
            } else if req.method() == Method::GET {
                get_c.fetch_add(1, Ordering::SeqCst);
            }
            let _ = req.into_body().collect().await;
            Response::new(Full::new(Bytes::from(
                r#"{
                    "productName": "Elgato Key Light",
                    "macAddress": "11:22:33:44:55:66",
                    "numberOfLights": 1,
                    "lights": [{"on": 1, "brightness": 45, "temperature": 220}]
                }"#,
            )))
        }
    })
    .await;

    let info = probe("127.0.0.1", port, 2.0).await.unwrap();
    assert_eq!(info.id, "112233445566");
    let st = get_lights("127.0.0.1", port, 2.0).await.unwrap();
    assert!(st.on);
    assert_eq!(st.brightness, 45);
    assert_eq!(st.temperature, 220);

    assert_eq!(get_count.load(Ordering::SeqCst), 2);
    assert_eq!(put_count.load(Ordering::SeqCst), 0);
}
