use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use wherry_testkit::proxy::FaultProxy;

#[tokio::test]
async fn cut_after_bytes_stops_forwarding_at_the_mark() {
    for _ in 0..5 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let _ = s.write_all(&vec![7u8; 3 << 20]).await;
        });
        let proxy = FaultProxy::start(addr).await;
        proxy.cut_after_bytes(1_000_000);
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port)).await.unwrap();
        let mut got = Vec::new();
        let _ = client.read_to_end(&mut got).await;
        assert!(got.len() >= 1_000_000, "the cut came early: {} bytes", got.len());
        assert!(got.len() <= 1_000_000 + 64 * 1024, "the proxy kept forwarding after the mark: {} bytes", got.len());
        server.abort();
    }
}
