//! Minimal FastCGI client (one request per connection) for the PHP-FPM container.
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const BEGIN_REQUEST: u8 = 1;
const END_REQUEST: u8 = 3;
const PARAMS: u8 = 4;
const STDIN: u8 = 5;
const STDOUT: u8 = 6;
const STDERR: u8 = 7;

/// Largest response taken from PHP, and longest wait for it.
const MAX_RESPONSE: usize = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(65);

pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn record(out: &mut Vec<u8>, kind: u8, content: &[u8]) {
    let len = (content.len() as u16).to_be_bytes();
    out.extend([1, kind, 0, 1, len[0], len[1], 0, 0]);
    out.extend_from_slice(content);
}

/// A stream (params, stdin) is a series of records closed by an empty one.
fn stream(out: &mut Vec<u8>, kind: u8, content: &[u8]) {
    for chunk in content.chunks(u16::MAX as usize) {
        record(out, kind, chunk);
    }
    record(out, kind, &[]);
}

fn length(out: &mut Vec<u8>, n: usize) {
    if n < 128 {
        out.push(n as u8);
    } else {
        out.extend((n as u32 | 0x8000_0000).to_be_bytes());
    }
}

pub async fn request(addr: &str, params: &[(String, Vec<u8>)], body: &[u8]) -> std::io::Result<Output> {
    tokio::time::timeout(TIMEOUT, exchange(addr, params, body))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "PHP did not answer in time"))?
}

async fn exchange(addr: &str, params: &[(String, Vec<u8>)], body: &[u8]) -> std::io::Result<Output> {
    let mut pairs = Vec::new();
    for (name, value) in params {
        length(&mut pairs, name.len());
        length(&mut pairs, value.len());
        pairs.extend_from_slice(name.as_bytes());
        pairs.extend_from_slice(value);
    }
    let mut msg = Vec::new();
    record(&mut msg, BEGIN_REQUEST, &[0, 1, 0, 0, 0, 0, 0, 0]); // role: responder
    stream(&mut msg, PARAMS, &pairs);
    stream(&mut msg, STDIN, body);

    let mut conn = TcpStream::connect(addr).await?;
    conn.write_all(&msg).await?;
    let mut out = Output {
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    loop {
        let mut head = [0u8; 8];
        conn.read_exact(&mut head).await?;
        let len = u16::from_be_bytes([head[4], head[5]]) as usize;
        let mut content = vec![0u8; len + head[6] as usize];
        conn.read_exact(&mut content).await?;
        content.truncate(len);
        match head[1] {
            STDOUT => out.stdout.append(&mut content),
            STDERR => out.stderr.append(&mut content),
            END_REQUEST => return Ok(out),
            _ => {}
        }
        if out.stdout.len() + out.stderr.len() > MAX_RESPONSE {
            return Err(std::io::Error::other("PHP response too large"));
        }
    }
}
