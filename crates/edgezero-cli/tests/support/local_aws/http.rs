//! Bounded HTTP/1.1 exchanges over a single, already-connected loopback socket.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::str::from_utf8;
use std::time::{Duration, Instant};

const HEADER_LIMIT: usize = 16 * 1024;

struct TimedStream {
    deadline: Instant,
    stream: TcpStream,
}

impl TimedStream {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "Fixture request timeout"))
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "Provided methods must go through the deadline-checked primitive."
)]
impl Read for TimedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buf)
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "Provided methods must go through the deadline-checked primitive."
)]
impl Write for TimedStream {
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }

    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buf)
    }
}

pub(super) fn exchange(
    socket: TcpStream,
    deadline: Instant,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    limit: usize,
) -> io::Result<(u16, Vec<u8>)> {
    let peer = socket.peer_addr()?;
    let mut stream = TimedStream {
        deadline,
        stream: socket,
    };
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {peer}\r\n")?;
    for (name, value) in headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(
        stream,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    read_response(&mut BufReader::new(stream), limit)
}

fn read_response(reader: &mut impl BufRead, limit: usize) -> io::Result<(u16, Vec<u8>)> {
    let head = read_head(reader)?;
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    if response
        .parse(&head)
        .map_err(io::Error::other)?
        .is_partial()
    {
        return Err(io::Error::other("Incomplete fixture response head"));
    }
    let status = response
        .code
        .ok_or_else(|| io::Error::other("Missing fixture response status"))?;
    let mut length = None;
    let mut chunked = false;
    for header in response.headers {
        let value = from_utf8(header.value).map_err(io::Error::other)?.trim();
        if header.name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.eq_ignore_ascii_case("chunked") {
                return Err(io::Error::other("Unsupported fixture transfer encoding"));
            }
            chunked = true;
        }
        if header.name.eq_ignore_ascii_case("content-length") {
            let size = value.parse::<usize>().map_err(io::Error::other)?;
            if length
                .replace(size)
                .is_some_and(|previous| previous != size)
            {
                return Err(io::Error::other("Conflicting fixture response lengths"));
            }
        }
    }
    let body = if chunked {
        read_chunks(reader, limit)?
    } else if let Some(content_length) = length {
        if content_length > limit {
            return Err(oversized());
        }
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body)?;
        body
    } else {
        let mut body = Vec::new();
        reader
            .take(u64::try_from(limit.saturating_add(1)).map_err(io::Error::other)?)
            .read_to_end(&mut body)?;
        if body.len() > limit {
            return Err(oversized());
        }
        body
    };
    Ok((status, body))
}

fn read_head(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let remaining = HEADER_LIMIT.saturating_sub(bytes.len());
        if read_line(reader, &mut bytes, remaining)? == 2 {
            return Ok(bytes);
        }
    }
}

fn read_line(reader: &mut impl BufRead, bytes: &mut Vec<u8>, limit: usize) -> io::Result<usize> {
    let read = reader
        .take(u64::try_from(limit).map_err(io::Error::other)?)
        .read_until(b'\n', bytes)?;
    if read < 2 || !bytes.ends_with(b"\r\n") {
        return Err(io::Error::other(
            "Invalid or oversized fixture response line",
        ));
    }
    Ok(read)
}

fn read_chunks(reader: &mut impl BufRead, limit: usize) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut header = Vec::new();
    loop {
        header.clear();
        read_line(reader, &mut header, HEADER_LIMIT)?;
        let httparse::Status::Complete((_, size)) =
            httparse::parse_chunk_size(&header).map_err(|error| {
                io::Error::other(format!("Invalid fixture response chunk: {error:?}"))
            })?
        else {
            return Err(io::Error::other("Incomplete fixture response chunk"));
        };
        if size == 0 {
            read_head(reader)?; // consume the (usually empty) trailer
            return Ok(body);
        }
        let chunk_length = usize::try_from(size).map_err(io::Error::other)?;
        let start = body.len();
        let end = start
            .checked_add(chunk_length)
            .filter(|end| *end <= limit)
            .ok_or_else(oversized)?;
        body.resize(end, 0);
        let tail = body.get_mut(start..).ok_or_else(oversized)?;
        reader.read_exact(tail)?;
        let mut delimiter = [0; 2];
        reader.read_exact(&mut delimiter)?;
        if delimiter != *b"\r\n" {
            return Err(io::Error::other("Invalid fixture response chunk delimiter"));
        }
    }
}

fn oversized() -> io::Error {
    io::Error::other("Oversized fixture response")
}

#[cfg(test)]
mod tests {
    use super::read_response;

    #[test]
    fn fixture_decodes_chunked_bytes_and_trailer() {
        let mut response = &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2;fixture=x\r\n12\r\n1\r\n3\r\n0\r\nX-Fixture-Trailer: ok\r\n\r\n"[..];
        let (status, body) = read_response(&mut response, 3).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"123");
    }

    #[test]
    fn fixture_rejects_oversized_bodies_for_all_framing_modes() {
        for mut response in [
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n1234".as_slice(),
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n12\r\n2\r\n34\r\n0\r\n\r\n"
                .as_slice(),
            b"HTTP/1.1 200 OK\r\n\r\n1234".as_slice(),
        ] {
            let error = read_response(&mut response, 3).unwrap_err();
            assert_eq!(error.to_string(), "Oversized fixture response");
        }
    }
}
