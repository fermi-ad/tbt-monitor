//! Use Redis' command encoder and RESP decoder on a size- and deadline-limited
//! socket. redis-rs 0.27's synchronous connection setup can block reading its
//! handshake before a caller can set the socket timeout.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use redis::{Cmd, Parser};

use super::ReadError::{InvalidEntry, Temporary};
use super::{ReadResult, Source, StreamEntry};
use crate::tune::redis_io::StreamEntries;

const IO_TIMEOUT: Duration = Duration::from_millis(500);
const ARCHIVE_BUDGET: Duration = Duration::from_secs(15);
// A qualified raw payload contains at most 250,000 f32 samples. Allow another
// MiB for metadata from the original entry and bound malformed replies on wire.
const MAX_REPLY_BYTES: u64 = 2 * 1024 * 1024;

pub(super) struct Boards {
    deadline: Instant,
    sockets: BTreeMap<String, Option<Board>>,
}

impl Boards {
    pub(super) fn new() -> Self {
        Self {
            deadline: Instant::now() + ARCHIVE_BUDGET,
            sockets: BTreeMap::new(),
        }
    }

    pub(super) fn exact(&mut self, source: &Source, id: &str) -> ReadResult<Option<StreamEntry>> {
        let now = Instant::now();
        if now >= self.deadline {
            return Err(Temporary("read_deadline"));
        }
        let until = self.deadline.min(now + IO_TIMEOUT);
        let endpoint = source.url();
        let socket = self
            .sockets
            .entry(endpoint.clone())
            .or_insert_with(|| Board::connect(source, until));
        let board = socket.as_mut().ok_or(Temporary("redis_unavailable"))?;
        board.until = until;
        let mut cmd = redis::cmd("XRANGE");
        cmd.arg(&source.intensity_key)
            .arg(id)
            .arg(id)
            .arg("COUNT")
            .arg(1);
        let value = match board.command(&cmd, MAX_REPLY_BYTES) {
            Ok(value) => value,
            Err(error @ InvalidEntry(_)) => {
                // A single oversized row leaves unread bytes. Reconnect for
                // the next BPM on this endpoint instead of discarding its proof.
                self.sockets.remove(&endpoint);
                return Err(error);
            }
            Err(error) => {
                *socket = None;
                return Err(error);
            }
        };
        one_entry(value)
    }
}

fn one_entry(reply: redis::Value) -> ReadResult<Option<StreamEntry>> {
    let value = reply.extract_error().map_err(|err| {
        if err.code() == Some("WRONGTYPE") {
            InvalidEntry("wrong_stream_type")
        } else {
            Temporary("redis_read_failed")
        }
    })?;
    // An exact XRANGE miss is an empty array. Other shapes, including a
    // null response, must not be recorded as evidence that an ID is absent.
    let redis::Value::Array(rows) = &value else {
        return Err(InvalidEntry("invalid_redis_reply"));
    };
    if rows.len() > 1 {
        return Err(InvalidEntry("invalid_redis_reply"));
    }
    let mut rows: StreamEntries =
        redis::from_owned_redis_value(value).map_err(|_| InvalidEntry("invalid_redis_reply"))?;
    Ok(rows.pop())
}

struct Board {
    socket: TcpStream,
    until: Instant,
}

fn remaining(until: Instant) -> io::Result<Duration> {
    until
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

impl Board {
    fn connect(source: &Source, until: Instant) -> Option<Self> {
        let socket = addresses(&source.host, source.port, until)?
            .into_iter()
            .find_map(|addr| TcpStream::connect_timeout(&addr, remaining(until).ok()?).ok())?;
        let mut board = Self { socket, until };
        if source.db != 0 {
            let selected = board
                .command(redis::cmd("SELECT").arg(source.db), 1024)
                .ok()?;
            if selected != redis::Value::Okay {
                return None;
            }
        }
        Some(board)
    }

    fn command(&mut self, cmd: &Cmd, max_bytes: u64) -> ReadResult<redis::Value> {
        self.socket
            .set_write_timeout(Some(
                remaining(self.until).map_err(|_| Temporary("read_deadline"))?,
            ))
            .and_then(|_| self.socket.write_all(&cmd.get_packed_command()))
            .map_err(|_| Temporary("redis_read_failed"))?;
        read_reply(self, max_bytes)
    }
}

fn read_reply(reader: impl Read, max_bytes: u64) -> ReadResult<redis::Value> {
    let mut limited = reader.take(max_bytes);
    Parser::new().parse_value(&mut limited).map_err(|_| {
        if limited.limit() == 0 {
            InvalidEntry("redis_reply_exceeds_byte_limit")
        } else {
            Temporary("redis_read_failed")
        }
    })
}

impl Read for Board {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(remaining(self.until)?))?;
        self.socket.read(buf)
    }
}

type Lookup = (String, u16, Instant, mpsc::SyncSender<Vec<SocketAddr>>);

fn addresses(host: &str, port: u16, until: Instant) -> Option<Vec<SocketAddr>> {
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(vec![SocketAddr::new(ip, port)]);
    }
    // OS name resolution can outlive a socket deadline. One process-wide
    // resolver bounds outstanding calls even if the host's DNS service stalls.
    static RESOLVER: OnceLock<mpsc::SyncSender<Lookup>> = OnceLock::new();
    let resolver = RESOLVER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Lookup>(1);
        let _ = std::thread::Builder::new()
            .name("exact-intensity-dns".into())
            .spawn(move || {
                for (host, port, due, reply) in rx {
                    if Instant::now() < due {
                        let resolved = (host.as_str(), port)
                            .to_socket_addrs()
                            .map(|addresses| addresses.collect())
                            .unwrap_or_default();
                        let _ = reply.send(resolved);
                    }
                }
            });
        tx
    });
    let (tx, rx) = mpsc::sync_channel(1);
    resolver.try_send((host.into(), port, until, tx)).ok()?;
    rx.recv_timeout(remaining(until).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_xrange_replies_distinguish_missing_malformed_and_oversized_data() {
        let packet = b"*1\r\n*2\r\n$4\r\n17-1\r\n*2\r\n$1\r\n_\r\n$4\r\n\x00\x00\x48\x43\r\n";
        let entry = one_entry(read_reply(&packet[..], 64).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(entry.0, "17-1");
        assert_eq!(
            entry.1,
            vec![(b"_".to_vec(), 200f32.to_le_bytes().to_vec())]
        );
        assert!(
            one_entry(read_reply(&b"*0\r\n"[..], 64).unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(
            one_entry(read_reply(&b"$-1\r\n"[..], 64).unwrap()).unwrap_err(),
            InvalidEntry("invalid_redis_reply")
        );
        assert_eq!(
            read_reply(&packet[..], 16).unwrap_err(),
            InvalidEntry("redis_reply_exceeds_byte_limit")
        );
        assert_eq!(
            one_entry(read_reply(&b"-ERR unavailable\r\n"[..], 64).unwrap()).unwrap_err(),
            Temporary("redis_read_failed")
        );
        assert_eq!(
            one_entry(read_reply(&b"-WRONGTYPE key was replaced\r\n"[..], 64).unwrap())
                .unwrap_err(),
            InvalidEntry("wrong_stream_type")
        );
    }
}
