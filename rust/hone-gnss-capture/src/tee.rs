use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tracing::{info, warn};

pub type TeeSender = broadcast::Sender<Vec<u8>>;

/// Read-only fan-out of the RTCM3 frames the HyFix sends, to any TCP reader.
/// Nothing here touches the forward path: send() is skipped when no reader is
/// connected, and a slow reader lags (drops frames) instead of stalling capture.
/// An empty bind address disables the tee.
pub fn spawn(bind: String) -> TeeSender {
    let (tx, _) = broadcast::channel::<Vec<u8>>(256);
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
            while let Ok((mut sock, addr)) = listener.accept().await {
                info!("RTCM3 tee reader connected: {addr}");
                let mut rx = fanout.subscribe();
                tokio::spawn(async move {
                    loop {
                        match rx.recv().await {
                            Ok(frame) => {
                                if sock.write_all(&frame).await.is_err() { break; }
                            }
                            Err(broadcast::error::RecvError::Lagged(n)) => {
                                warn!("RTCM3 tee reader {addr} lagged, skipped {n} frames");
                            }
                            Err(_) => break,
                        }
                    }
                    info!("RTCM3 tee reader gone: {addr}");
                });
            }
        }
    });
    tx
}
