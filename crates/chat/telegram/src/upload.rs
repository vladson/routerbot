//! Fetch Telegram documents into a fixed-size buffer without creating local files.
use std::io::Cursor;

use routerbot_core::TorrentSource;
use teloxide::{
    net::Download,
    prelude::{Bot, Requester},
    types::Document,
};

const MAX_BYTES: u32 = 4 * 1024 * 1024;
const READ_FAILED: &str = "Could not read the torrent document. Please send it again.";

pub(super) fn is_torrent(name: Option<&str>) -> bool {
    name.is_some_and(|name| name.to_ascii_lowercase().ends_with(".torrent"))
}

fn checked_size(size: u32) -> Result<usize, &'static str> {
    if !(1..=MAX_BYTES).contains(&size) {
        return Err("Send a non-empty .torrent document up to 4 MiB.");
    }
    usize::try_from(size).map_err(|_| READ_FAILED)
}

pub(super) async fn fetch(bot: &Bot, document: &Document) -> Result<TorrentSource, &'static str> {
    let size = checked_size(document.file.size)?;
    // File download errors can contain a token-bearing URL. Never forward or log them.
    let file = bot.get_file(document.file.id.clone()).await.map_err(|_| READ_FAILED)?;
    if file.size != document.file.size {
        return Err(READ_FAILED);
    }
    let mut bytes = vec![0; size];
    let mut output = Cursor::new(bytes.as_mut_slice());
    bot.download_file(&file.path, &mut output).await.map_err(|_| READ_FAILED)?;
    if output.position() != u64::from(file.size) {
        return Err(READ_FAILED);
    }
    Ok(TorrentSource::Metainfo(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_bounded_torrent_documents() {
        assert!(is_torrent(Some("file.TORRENT")));
        assert!(!is_torrent(Some("file.torrent.txt")));
        assert!(!is_torrent(None));
        assert!(checked_size(0).is_err());
        assert!(checked_size(MAX_BYTES).is_ok());
        assert!(checked_size(MAX_BYTES + 1).is_err());
        assert!(checked_size(u32::MAX).is_err());
    }

    #[tokio::test]
    async fn fetches_exact_binary_bytes_and_rejects_size_mismatch() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            thread,
        };
        use teloxide::types::FileMeta;

        let bytes = b"d4:infod4:name3:a\xffbee";
        for size in [bytes.len(), bytes.len() + 1, bytes.len() - 1] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let source = if cfg!(target_os = "linux") { "127.0.0.2" } else { "127.0.0.1" };
            let source = source.parse::<std::net::IpAddr>().unwrap();
            let bot = crate::runtime::build_bot("test", Some(source), None)
                .unwrap()
                .set_api_url(url.parse().unwrap());
            let server = thread::spawn(move || {
                let metadata = format!(
                    r#"{{"ok":true,"result":{{"file_id":"test","file_unique_id":"unique","file_size":{size},"file_path":"documents/file.torrent"}}}}"#
                );
                for body in [metadata.as_bytes(), bytes.as_slice()] {
                    let (mut connection, peer) = listener.accept().unwrap();
                    assert_eq!(peer.ip(), source);
                    let mut request = BufReader::new(&mut connection);
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        assert_ne!(request.read_line(&mut line).unwrap(), 0);
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(value) =
                            line.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    request.read_exact(&mut vec![0; length]).unwrap();
                    write!(
                        connection,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    connection.write_all(body).unwrap();
                }
            });
            let doc = Document {
                file: FileMeta {
                    id: "test".into(),
                    unique_id: "unique".into(),
                    size: size.try_into().unwrap(),
                },
                file_name: Some("test.torrent".into()),
                mime_type: None,
                thumbnail: None,
            };
            let result = fetch(&bot, &doc).await;
            if size == bytes.len() {
                assert_eq!(result.unwrap(), TorrentSource::Metainfo(bytes.to_vec()));
            } else {
                assert_eq!(result.unwrap_err(), READ_FAILED);
            }
            server.join().unwrap();
        }
    }
}
