use super::*;
use tokio::net::TcpListener;

/// A fake daemon that records the `type` of every client frame and `close` for a close frame,
/// until the connection ends.
async fn recording_daemon() -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let mut seen = Vec::new();
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Text(txt) => {
                    let value: serde_json::Value = serde_json::from_str(txt.as_str()).unwrap();
                    seen.push(value["type"].as_str().unwrap_or_default().to_owned());
                }
                Message::Close(_) => seen.push("close".to_owned()),
                _ => {}
            }
        }
        seen
    });
    (url, task)
}

#[tokio::test]
async fn quitting_sends_the_queued_frames_and_closes_with_a_handshake() {
    let (url, daemon) = recording_daemon().await;
    let (out_tx, out_rx) = mpsc::channel(16);
    let (ev_tx, mut ev_rx) = mpsc::channel(256);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let supervisor = spawn_ws_supervisor(url, out_rx, ev_tx, shutdown_rx);
    let wait = Duration::from_secs(5);
    loop {
        match tokio::time::timeout(wait, ev_rx.recv()).await.unwrap() {
            Some(WsEvent::Connected) => break,
            Some(_) => {}
            None => panic!("supervisor stopped before connecting"),
        }
    }

    // The user's last action, then quitting right away.
    let session_id = uuid::Uuid::new_v4();
    out_tx
        .send(ClientFrame::Interrupt { session_id })
        .await
        .unwrap();
    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(wait, supervisor)
        .await
        .unwrap()
        .unwrap();

    let seen = tokio::time::timeout(wait, daemon).await.unwrap().unwrap();
    assert_eq!(seen.first().map(String::as_str), Some("hello"));
    assert_eq!(
        seen.iter()
            .rev()
            .take(2)
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["close", "interrupt"]
    );
}
