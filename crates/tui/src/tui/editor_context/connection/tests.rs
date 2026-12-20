use super::*;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;

#[test]
fn editor_port_is_only_an_explicit_decimal_loopback_port() {
    for bad in [
        "",
        "0",
        " 8787",
        "-1",
        "+1",
        "65536",
        "8787abc",
        "127.0.0.1:80",
        "80/example",
        "0000001",
    ] {
        assert_eq!(parse_port(bad), None);
    }
    assert_eq!(parse_port("65535"), Some(65535));
    assert_eq!(parse_port("4219"), Some(4219));
}

async fn open() -> (Option<Client>, WebSocketStream<TcpStream>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let client = Some(Client::start(listener.local_addr().unwrap().port()));
    let (socket, addr) = listener.accept().await.unwrap();
    assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
    let mut server = accept_async(socket).await.unwrap();
    let first = server.next().await.unwrap().unwrap();
    let init: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(
        init,
        json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{
            "protocolVersion":"2025-11-25","clientInfo":{"name":"truongcode","version":env!("CARGO_PKG_VERSION")},"capabilities":{}
        }})
    );
    server
        .send(Message::text(
            json!({"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"fixture"}}}).to_string(),
        ))
        .await
        .unwrap();
    let ready = server.next().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(ready.to_text().unwrap()).unwrap(),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    );
    (client, server)
}

#[tokio::test]
async fn editor_loopback_initializes_coalesces_and_clears_on_disconnect() {
    timeout(Duration::from_secs(8), async {
        let (mut client, mut server) = open().await;
        for n in 1..=12 {
            let notification = json!({"jsonrpc":"2.0","method":"at_mentioned","params":{
                "filePath":"/src/project/file.rs","lineStart":n,"lineEnd":n
            }});
            server
                .send(Message::text(notification.to_string()))
                .await
                .unwrap();
        }
        let ping = Message::Ping(vec![8, 9].into());
        server.send(ping).await.unwrap();
        assert_eq!(
            server.next().await.unwrap().unwrap(),
            Message::Pong(vec![8, 9].into())
        );
        let event = Client::next(&mut client).await.unwrap();
        assert_eq!(event.ranges[0].label(), "#12");
        server.close(None).await.unwrap();
        assert!(Client::next(&mut client).await.is_none());
        drop(client);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn oversized_editor_message_closes_and_invalidates_the_selection() {
    timeout(Duration::from_secs(8),async{
        let (mut client,mut server)=open().await;
        let notification=json!({"jsonrpc":"2.0","method":"selection_changed","params":{
            "filePath":"/src/project/file.rs","text":"private","selection":{"start":{"line":3,"character":0},"end":{"line":3,"character":0}}
        }});
        server.send(Message::text(notification.to_string())).await.unwrap();
        assert_eq!(Client::next(&mut client).await.unwrap().ranges[0].label(),"#4");
        let _=server.send(Message::text("a".repeat(MAX_BYTES+1))).await;
        assert!(Client::next(&mut client).await.is_none());
    }).await.unwrap();
}
