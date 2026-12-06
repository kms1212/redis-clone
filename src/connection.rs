use std::{future, io};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    select,
};

use crate::{
    client::Client,
    db::Db,
    error::Error,
    resp::{Limits, read_array_len, read_bulk},
};

/// Enough for almost every command; larger arrays just grow as usual.
const MAX_PREALLOCATED_ARGS: usize = 16;

// Accepts any readable and writable stream, not just TcpStream, so tests can pass tokio::io::duplex.
pub(crate) async fn handle_connection<S>(stream: S, limits: Limits, db: Db) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(stream);
    let mut client = Client::connect(&db).await?;
    let result = serve(&mut reader, limits, &db, &mut client).await;
    // However the connection ended, the store must not keep its watched keys.
    client.disconnect(&db).await?;
    if let Err(Error::Protocol(error)) = &result {
        // Like real Redis: tell the client what was wrong, then close the connection.
        reader.get_mut().write_all(&error.reply().encode()).await?;
    }
    result
}

/// Reads and answers commands until the client disconnects or sends something malformed.
async fn serve<S>(
    reader: &mut BufReader<S>,
    limits: Limits,
    db: &Db,
    client: &mut Client,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    while let Some(count) = read_array_len(reader, limits).await? {
        // Real Redis sends no reply to an empty array (`*0\r\n`) either.
        if count == 0 {
            continue;
        }
        let name = read_bulk(reader, limits).await?;

        // Capped: trusting count alone would let a single `*999999999` line reserve a lot of memory.
        let mut args = Vec::with_capacity((count - 1).min(MAX_PREALLOCATED_ARGS));
        for _ in 1..count {
            args.push(read_bulk(reader, limits).await?);
        }

        let reply = select! {
            // Checked first when both are ready: a reply that has arrived is sent.
            biased;
            reply = client.handle(db, &name, args) => reply?,
            // Leaving here drops the wait for the reply. A blocked client (BLPOP) that
            // disconnects is then never handed an element: the store sees the reply
            // channel closed and keeps the element for the next client.
            gone = client_gone(reader) => {
                gone?;
                return Ok(());
            }
        };
        reader.get_mut().write_all(&reply.encode()).await?;
    }
    Ok(())
}

/// Finishes when the client closes the connection. Data the client sends meanwhile (the
/// next commands) stays in the buffer for later and does not count.
async fn client_gone<S>(reader: &mut BufReader<S>) -> io::Result<()>
where
    S: AsyncRead + Unpin,
{
    // `fill_buf` reads more only if the buffer is empty, and consumes nothing, so the next
    // command is still there to read. Zero bytes means the client closed its side.
    if reader.fill_buf().await?.is_empty() {
        return Ok(());
    }
    future::pending().await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
        time::timeout,
    };

    use super::*;

    /// Attaches a server with its own empty store to an in-memory fake socket and returns
    /// the client end.
    fn connect() -> DuplexStream {
        connect_to(Db::start())
    }

    /// Like `connect`, but the server uses `db`, so several connections can share it.
    fn connect_to(db: Db) -> DuplexStream {
        let (client, server) = duplex(4096);
        tokio::spawn(handle_connection(
            server,
            Limits {
                message_bytes: 1024,
                header_bytes: 64,
            },
            db,
        ));
        client
    }

    /// Fails after 1 second so a missing reply does not hang the test forever.
    async fn read_reply(client: &mut DuplexStream, len: usize) -> Vec<u8> {
        let mut reply = vec![0; len];
        timeout(Duration::from_secs(1), client.read_exact(&mut reply))
            .await
            .expect("reply should arrive within 1 second")
            .unwrap();
        reply
    }

    #[tokio::test]
    async fn replies_to_complete_commands_before_the_rest_arrives() {
        let mut client = connect();
        client
            .write_all(b"*1\r\n$4\r\nPING\r\n*2\r\n$4\r\nPING\r\n$2\r\nhi\r\n*2\r\n$4\r\nPING\r\n$5\r\nwor")
            .await
            .unwrap();
        assert_eq!(read_reply(&mut client, 15).await, b"+PONG\r\n$2\r\nhi\r\n");

        client.write_all(b"ld\r\n").await.unwrap();
        assert_eq!(read_reply(&mut client, 11).await, b"$5\r\nworld\r\n");
    }

    #[tokio::test]
    async fn empty_array_gets_no_reply() {
        let mut client = connect();
        client
            .write_all(b"*0\r\n*1\r\n$4\r\nPING\r\n")
            .await
            .unwrap();
        // If `*0` had produced a reply, it would arrive before PONG.
        assert_eq!(read_reply(&mut client, 7).await, b"+PONG\r\n");
    }

    #[tokio::test]
    async fn protocol_error_is_reported_then_connection_closes() {
        let mut client = connect();
        client
            .write_all(b"*1\r\n$4\r\nPING\r\n*1\r\n+PING\r\n*1\r\n$4\r\nPING\r\n")
            .await
            .unwrap();

        // Reading to the end only finishes if the server closes the connection.
        let mut replies = Vec::new();
        timeout(Duration::from_secs(1), client.read_to_end(&mut replies))
            .await
            .expect("server should close the connection")
            .unwrap();
        // The command before the error is answered; the one after it is not.
        assert_eq!(
            replies,
            b"+PONG\r\n-ERR Protocol error: expected '$', got '+'\r\n"
        );
    }

    #[tokio::test]
    async fn connections_share_one_store() {
        let db = Db::start();
        let mut writer = connect_to(db.clone());
        let mut reader = connect_to(db);

        writer
            .write_all(b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n")
            .await
            .unwrap();
        assert_eq!(read_reply(&mut writer, 5).await, b"+OK\r\n");

        reader
            .write_all(b"*2\r\n$3\r\nGET\r\n$1\r\nk\r\n")
            .await
            .unwrap();
        assert_eq!(read_reply(&mut reader, 7).await, b"$1\r\nv\r\n");
    }

    #[tokio::test]
    async fn blocked_client_gets_an_element_pushed_later() {
        let db = Db::start();
        let mut waiter = connect_to(db.clone());
        let mut pusher = connect_to(db);

        waiter
            .write_all(b"*3\r\n$5\r\nBLPOP\r\n$1\r\nq\r\n$1\r\n0\r\n")
            .await
            .unwrap();
        pusher
            .write_all(b"*3\r\n$5\r\nRPUSH\r\n$1\r\nq\r\n$1\r\nx\r\n")
            .await
            .unwrap();
        assert_eq!(read_reply(&mut pusher, 4).await, b":1\r\n");
        assert_eq!(
            read_reply(&mut waiter, 18).await,
            b"*2\r\n$1\r\nq\r\n$1\r\nx\r\n"
        );
    }

    #[tokio::test]
    async fn blocked_client_times_out_with_a_null_array() {
        let mut client = connect();
        client
            .write_all(b"*3\r\n$5\r\nBRPOP\r\n$1\r\nq\r\n$4\r\n0.05\r\n")
            .await
            .unwrap();
        assert_eq!(read_reply(&mut client, 5).await, b"*-1\r\n");
    }

    /// Sends `command` (space-separated words) and checks the reply's exact bytes.
    async fn round_trip(client: &mut DuplexStream, command: &str, expected: &[u8]) {
        let words: Vec<&str> = command.split(' ').collect();
        let mut frame = format!("*{}\r\n", words.len()).into_bytes();
        for word in words {
            frame.extend(format!("${}\r\n{word}\r\n", word.len()).into_bytes());
        }
        client.write_all(&frame).await.unwrap();
        assert_eq!(
            read_reply(client, expected.len()).await,
            expected,
            "{command}"
        );
    }

    #[tokio::test]
    async fn exec_is_refused_when_another_connection_wrote_a_watched_key() {
        let db = Db::start();
        let mut watcher = connect_to(db.clone());
        let mut writer = connect_to(db);

        round_trip(&mut watcher, "SET k 1", b"+OK\r\n").await;
        round_trip(&mut watcher, "WATCH k", b"+OK\r\n").await;
        round_trip(&mut writer, "SET k 2", b"+OK\r\n").await;
        round_trip(&mut watcher, "MULTI", b"+OK\r\n").await;
        round_trip(&mut watcher, "SET k 3", b"+QUEUED\r\n").await;
        round_trip(&mut watcher, "EXEC", b"*-1\r\n").await;
        round_trip(&mut watcher, "GET k", b"$1\r\n2\r\n").await;

        // EXEC forgot the watch, so the same transaction now runs.
        round_trip(&mut watcher, "WATCH k", b"+OK\r\n").await;
        round_trip(&mut watcher, "MULTI", b"+OK\r\n").await;
        round_trip(&mut watcher, "SET k 3", b"+QUEUED\r\n").await;
        round_trip(&mut watcher, "EXEC", b"*1\r\n+OK\r\n").await;
    }

    #[tokio::test]
    async fn a_client_blocked_elsewhere_is_served_after_the_whole_transaction() {
        let db = Db::start();
        let mut waiter = connect_to(db.clone());
        let mut client = connect_to(db);

        waiter
            .write_all(b"*3\r\n$5\r\nBLPOP\r\n$1\r\nq\r\n$1\r\n0\r\n")
            .await
            .unwrap();
        // Nothing outside the server shows when the BLPOP has started waiting. If EXEC
        // came first, BLPOP would not wait and the test would check nothing.
        tokio::time::sleep(Duration::from_millis(50)).await;

        round_trip(&mut client, "MULTI", b"+OK\r\n").await;
        round_trip(&mut client, "RPUSH q 1 2", b"+QUEUED\r\n").await;
        round_trip(&mut client, "LLEN q", b"+QUEUED\r\n").await;
        // LLEN still sees both elements: the waiter took one only after EXEC was done.
        round_trip(&mut client, "EXEC", b"*2\r\n:2\r\n:2\r\n").await;
        assert_eq!(
            read_reply(&mut waiter, 18).await,
            b"*2\r\n$1\r\nq\r\n$1\r\n1\r\n"
        );
    }

    #[tokio::test]
    async fn client_that_disconnects_while_blocked_takes_nothing() {
        let db = Db::start();
        let mut waiter = connect_to(db.clone());
        let mut pusher = connect_to(db);

        waiter
            .write_all(b"*3\r\n$5\r\nBLPOP\r\n$1\r\nq\r\n$1\r\n0\r\n")
            .await
            .unwrap();
        drop(waiter);
        // Nothing outside the server shows when it has noticed the closed connection, so
        // give it a moment. Too short only makes the test pass without checking anything.
        tokio::time::sleep(Duration::from_millis(50)).await;

        pusher
            .write_all(b"*3\r\n$5\r\nRPUSH\r\n$1\r\nq\r\n$1\r\nx\r\n")
            .await
            .unwrap();
        assert_eq!(read_reply(&mut pusher, 4).await, b":1\r\n");
        pusher
            .write_all(b"*2\r\n$4\r\nLLEN\r\n$1\r\nq\r\n")
            .await
            .unwrap();
        assert_eq!(read_reply(&mut pusher, 4).await, b":1\r\n");
    }
}
