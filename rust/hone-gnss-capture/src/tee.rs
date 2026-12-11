use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tracing::{info, warn};

pub type TeeSender = broadcast::Sender<Vec<u8>>;

/// Read-only fan-out of the bytes the HyFix sends (after the NTRIP header, before any
/// parsing or filtering), to any TCP reader. Nothing here touches the forward path:
/// callers skip send() when no reader is connected, and a slow reader lags (drops
/// chunks) instead of stalling capture. An empty bind address disables the tee.
pub fn spawn(bind: String) -> TeeSender {
    let (tx, _) = broadcast::channel::<Vec<u8>>(1024);
    if bind.is_empty() { return tx; }
    let fanout = tx.clone();
    tokio::spawn(async move {
        loop {
            let listener = match TcpListener::bind(&bind).await {
                Ok(l) => l,
                Err(e) => {
                    warn!("RTCM3 tee: cannot bind {bind}: {e} — retry in 30s");
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
            };
            info!("RTCM3 tee listening on {bind}");
            serve(listener, fanout.clone()).await;
        }
    });
    tx
}

async fn serve(listener: TcpListener, fanout: TeeSender) {
    while let Ok((sock, addr)) = listener.accept().await {
        info!("RTCM3 tee reader connected: {addr}");
        let rx = fanout.subscribe();
        tokio::spawn(async move {
            reader(sock, rx).await;
            info!("RTCM3 tee reader gone: {addr}");
        });
    }
}

/// Write chunks to one reader; also watch the socket so a reader that hangs up is
/// dropped at once, not only when the next chunk arrives (no CLOSE-WAIT pile-up while
/// the source is silent).
async fn reader(mut sock: TcpStream, mut rx: broadcast::Receiver<Vec<u8>>) {
    let mut sink = [0u8; 64];
    loop {
        tokio::select! {
            r = rx.recv() => match r {
                Ok(chunk) => if sock.write_all(&chunk).await.is_err() { return; },
                Err(broadcast::error::RecvError::Lagged(n)) => warn!("RTCM3 tee reader lagged, skipped {n} chunks"),
                Err(_) => return,
            },
            r = sock.read(&mut sink) => if !matches!(r, Ok(n) if n > 0) { return; },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reader_gets_exact_bytes_and_hangup_is_noticed() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (tx, _) = broadcast::channel::<Vec<u8>>(16);
        tokio::spawn(serve(l, tx.clone()));
        let mut c = TcpStream::connect(addr).await.unwrap();
        while tx.receiver_count() == 0 { tokio::time::sleep(Duration::from_millis(10)).await; }
        // arbitrary bytes, including a split frame and junk: must arrive untouched
        let sent: Vec<u8> = vec![0xD3, 0x00, 0x13, 0x3E, 0xD7, 0xFF, 0x00, 0x42];
        tx.send(sent[..3].to_vec()).unwrap();
        tx.send(sent[3..].to_vec()).unwrap();
        let mut got = vec![0u8; sent.len()];
        c.read_exact(&mut got).await.unwrap();
        assert_eq!(got, sent);
        drop(c);
        for _ in 0..100 {
            if tx.receiver_count() == 0 { return; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("hung-up reader was not dropped while the source was silent");
    }
}
