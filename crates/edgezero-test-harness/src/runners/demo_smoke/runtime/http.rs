use super::*;

const MAX_REPLY: usize = 1024 * 1024;

pub(in super::super) struct Reply {
    pub(in super::super) status: u16,
    pub(in super::super) body: String,
}

pub(in super::super) fn request(
    port: u16,
    method: &str,
    target: &str,
    body: &str,
    timeout: Duration,
) -> Result<Reply> {
    check_cancelled(&CANCELLED)?;
    let deadline = Instant::now() + timeout;
    let mut stream = TcpStream::connect_timeout(&address(port), timeout)?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut response = Vec::new();
    let mut buf = [0; 8192];
    loop {
        check_cancelled(&CANCELLED)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "app-demo HTTP response timed out",
            )
            .into());
        }
        stream.set_read_timeout(Some(remaining.min(Duration::from_millis(250))))?;
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(count) => {
                require(
                    response.len() + count <= MAX_REPLY,
                    "app-demo HTTP response exceeded size limit",
                )?;
                response.extend_from_slice(&buf[..count]);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    decode(&response)
}

fn decode(response: &[u8]) -> Result<Reply> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut reply = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(offset) = reply.parse(response)? else {
        return Err("incomplete app-demo HTTP response".into());
    };
    let status = reply.code.ok_or("missing app-demo HTTP status")?;
    let mut body = &response[offset..];
    let field = |name: &str| {
        reply
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value)
    };
    let body = if let Some(encoding) = field("Transfer-Encoding") {
        require(
            encoding.eq_ignore_ascii_case(b"chunked") && field("Content-Length").is_none(),
            "invalid app-demo HTTP response framing",
        )?;
        let mut decoded = Vec::new();
        loop {
            let line = line(&mut body)?;
            let size = line.split(';').next().ok_or("missing HTTP chunk size")?;
            let size = usize::from_str_radix(size, 16)?;
            if size == 0 {
                while !self::line(&mut body)?.is_empty() {}
                require(body.is_empty(), "extra data after final HTTP chunk")?;
                break;
            }
            let (chunk, rest) = body.split_at_checked(size).ok_or("truncated HTTP chunk")?;
            decoded.extend_from_slice(chunk);
            body = rest
                .strip_prefix(b"\r\n")
                .ok_or("missing HTTP chunk delimiter")?;
        }
        decoded
    } else {
        if let Some(length) = field("Content-Length") {
            require(
                std::str::from_utf8(length)?.parse::<usize>()? == body.len(),
                "incomplete app-demo HTTP body",
            )?;
        }
        body.to_vec()
    };
    Ok(Reply {
        status,
        body: String::from_utf8(body)?,
    })
}

fn line<'a>(remaining: &mut &'a [u8]) -> Result<&'a str> {
    let end = remaining
        .windows(2)
        .position(|pair| pair == b"\r\n")
        .ok_or("truncated HTTP chunk framing")?;
    let line = std::str::from_utf8(&remaining[..end])?;
    *remaining = &remaining[end + 2..];
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_framed_http_and_rejects_incomplete_replies() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(decode(chunked).unwrap().body, "abcde");
        assert!(decode(&chunked[..chunked.len() - 2]).is_err());
        assert!(decode(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\na").is_err());
    }
}
