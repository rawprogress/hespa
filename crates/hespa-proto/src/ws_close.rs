//! WebSocket close handshake shared by daemon clients and the daemon (feature `ws`).
//!
//! Dropping a WebSocket right after the last write loses frames. When the socket still holds
//! unread data from the other side (a `hello_ack`, a reply, a push), closing it makes the kernel
//! reset the connection instead of sending a FIN, and the reset discards whatever was not
//! transmitted yet — for example the last frame, held back by Nagle until an earlier frame was
//! acknowledged. Closing with a handshake avoids that: send `Close`, then read and discard until
//! the other side's `Close` reply or EOF. The peer only replies after it read every frame sent
//! before our `Close`, so a completed handshake also means everything was delivered.
//!
//! The helpers are generic over `futures` sinks and streams, so they work with
//! `tokio-tungstenite` and `axum` sockets alike, whole or split.

use std::time::Duration;

use futures_util::{Sink, SinkExt, Stream, StreamExt};

/// How long a closing side waits for the other side to answer the close handshake.
pub const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// Reads and discards incoming messages until the stream ends or fails, at most `wait`.
///
/// Call it after sending `Close` on a socket that cannot be split (for example after
/// `WebSocketStream::close`).
pub async fn drain_until_closed<Rx, T, E>(rx: &mut Rx, wait: Duration)
where
    Rx: Stream<Item = Result<T, E>> + Unpin,
{
    let _ = tokio::time::timeout(wait, async { while let Some(Ok(_)) = rx.next().await {} }).await;
}

/// Sends `close` (the socket's `Close` message) on `tx`, then drains `rx` until the other side
/// answered the handshake or closed, at most `wait`.
pub async fn close_handshake<Tx, Rx, M, T, E>(tx: &mut Tx, rx: &mut Rx, close: M, wait: Duration)
where
    Tx: Sink<M> + Unpin,
    Rx: Stream<Item = Result<T, E>> + Unpin,
{
    if tx.send(close).await.is_err() {
        return;
    }
    drain_until_closed(rx, wait).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{sink, stream};

    #[tokio::test]
    async fn close_handshake_sends_close_and_reads_until_the_peer_closed() {
        let sent = std::cell::RefCell::new(Vec::new());
        let mut tx = Box::pin(sink::unfold(&sent, |sent, msg: &str| async move {
            sent.borrow_mut().push(msg);
            Ok::<_, ()>(sent)
        }));
        let mut rx = stream::iter([Ok::<_, ()>("reply"), Ok("close")]);
        close_handshake(&mut tx, &mut rx, "close", CLOSE_WAIT).await;
        assert_eq!(*sent.borrow(), ["close"]);
        assert!(rx.next().await.is_none(), "every pending message was read");
    }

    #[tokio::test]
    async fn draining_stops_at_an_error_or_after_the_wait() {
        let mut failing = stream::iter([Ok(1), Err(()), Ok(2)]);
        drain_until_closed(&mut failing, CLOSE_WAIT).await;
        assert_eq!(failing.next().await, Some(Ok(2)));

        let mut silent = stream::pending::<Result<(), ()>>();
        let started = tokio::time::Instant::now();
        drain_until_closed(&mut silent, Duration::from_millis(50)).await;
        assert!(started.elapsed() < CLOSE_WAIT);
    }

    #[tokio::test]
    async fn a_closed_sink_skips_the_wait() {
        let mut tx = Box::pin(sink::unfold((), |(), _: &str| async { Err::<(), ()>(()) }));
        let started = tokio::time::Instant::now();
        close_handshake(
            &mut tx,
            &mut stream::pending::<Result<(), ()>>(),
            "close",
            CLOSE_WAIT,
        )
        .await;
        assert!(started.elapsed() < CLOSE_WAIT);
    }
}
