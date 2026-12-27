//! Local wire checks. Use cleartext prior knowledge only in this tiny
//! HTTP/2 test peer so no public endpoint or certificate is needed.
use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const SETTINGS: u8 = 4;
const PING: u8 = 6;
const HEADERS: u8 = 1;
const DATA: u8 = 0;
const ACK: u8 = 1;
const END_STREAM: u8 = 1;
const END_HEADERS: u8 = 4;

struct Frame {
    kind: u8,
    flags: u8,
    stream: u32,
    payload: Vec<u8>,
}

async fn read(socket: &mut TcpStream) -> Frame {
    let mut head = [0; 9];
    socket.read_exact(&mut head).await.unwrap();
    let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
    assert!(len <= 16384);
    let mut payload = vec![0; len];
    socket.read_exact(&mut payload).await.unwrap();
    Frame {
        kind: head[3],
        flags: head[4],
        stream: u32::from_be_bytes(head[5..].try_into().unwrap()),
        payload,
    }
}

async fn write(socket: &mut TcpStream, kind: u8, flags: u8, stream: u32, body: &[u8]) {
    let mut data = vec![0, 0, u8::try_from(body.len()).unwrap(), kind, flags];
    data.extend_from_slice(&stream.to_be_bytes());
    data.extend_from_slice(body);
    socket.write_all(&data).await.unwrap();
}

async fn active(grace: Duration) -> (reqwest::Client, TcpStream, reqwest::Response, u32) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let client = client_builder(false, Duration::from_millis(150), grace)
        .http2_prior_knowledge()
        .no_proxy()
        .build()
        .unwrap();
    let request = client.get(url).send();
    let reply = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.set_nodelay(true).unwrap();
        let mut preface = [0; 24];
        socket.read_exact(&mut preface).await.unwrap();
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
        assert_eq!(read(&mut socket).await.kind, SETTINGS);
        write(&mut socket, SETTINGS, 0, 0, &[]).await;
        write(&mut socket, SETTINGS, ACK, 0, &[]).await;
        loop {
            let frame = read(&mut socket).await;
            if frame.kind == HEADERS {
                assert!(frame.stream > 0);
                // HPACK static table index 8 is :status 200. Leave the
                // stream open without sending any application data.
                write(&mut socket, HEADERS, END_HEADERS, frame.stream, &[0x88]).await;
                break (socket, frame.stream);
            }
        }
    };
    let (response, (socket, stream)) = tokio::join!(request, reply);
    let response = response.unwrap();
    assert_eq!(response.version(), reqwest::Version::HTTP_2);
    assert_eq!(response.status(), 200);
    (client, socket, response, stream)
}

async fn ping(socket: &mut TcpStream) -> Vec<u8> {
    loop {
        let frame = read(socket).await;
        if frame.kind == PING {
            assert_eq!(frame.flags & ACK, 0);
            assert_eq!(frame.stream, 0);
            assert_eq!(frame.payload.len(), 8);
            return frame.payload;
        }
    }
}

#[tokio::test]
async fn h2_active_stream_survives_quiet_periods_without_polling_an_idle_pool() {
    timeout(Duration::from_secs(12), async {
        let (client, mut socket, response, stream) = active(Duration::from_secs(3)).await;
        for _ in 0..2 {
            let payload = ping(&mut socket).await;
            write(&mut socket, PING, ACK, 0, &payload).await;
        }
        write(&mut socket, DATA, END_STREAM, stream, b"done").await;
        assert_eq!(response.text().await.unwrap(), "done");
        // Leave the client and pooled connection alive. No more pings
        // should arrive after the final stream has closed.
        assert!(timeout(Duration::from_millis(450), ping(&mut socket))
            .await
            .is_err());
        drop(client);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn h2_missing_ack_fails_an_active_body_without_retrying_or_faking_eof() {
    timeout(Duration::from_secs(12), async {
        let (_client, mut socket, response, _) = active(Duration::from_millis(350)).await;
        ping(&mut socket).await;
        assert!(response.bytes().await.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn regular_and_upgrade_clients_keep_http1_fallback_and_decline_redirects() {
    for upgrade in [true, false] {
        timeout(Duration::from_secs(12),async{
            let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address=listener.local_addr().unwrap();
            let client=client_builder(upgrade,Duration::from_secs(30),Duration::from_secs(10))
                .no_proxy().build().unwrap();
            let request=client.get(format!("http://{address}/start")).send();
            let serve=async{
                let (mut peer,_)=listener.accept().await.unwrap();
                let mut header=Vec::new();
                while !header.ends_with(b"\r\n\r\n"){
                    assert!(header.len()<8192);
                    header.push(peer.read_u8().await.unwrap());
                }
                assert!(header.starts_with(b"GET /start HTTP/1.1\r\n"));
                peer.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            };
            let (result,())=tokio::join!(request,serve);
            let response=result.unwrap();
            assert_eq!(response.status(),307);
            assert_eq!(response.version(),reqwest::Version::HTTP_11);
            assert_eq!(response.url().path(),"/start");
        }).await.unwrap();
    }
}
