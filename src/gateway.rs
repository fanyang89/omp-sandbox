//! Per-launch Unix socket to the host OMP gateway.

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::sync::Semaphore;

const ENDPOINT: &str = "/v1/chat/completions";

const CAPACITY: usize = 6;
const MAX_REQUEST: usize = 8 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(300);

const BODY_KEYS: [&str; 13] = [
    "messages",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "stream",
    "stream_options",
    "temperature",
    "max_tokens",
    "max_completion_tokens",
    "reasoning_effort",
    "top_p",
    "stop",
    "response_format",
];

fn request_body(mut data: Value) -> Result<Value> {
    let object = data.as_object_mut().context("invalid request")?;
    let target = match object.get("model").and_then(Value::as_str) {
        Some("astra") => {
            object
                .entry("reasoning_effort")
                .or_insert_with(|| "medium".into());
            "openai-codex/gpt-6.3-astra"
        }
        Some("flash") => "opencode-go/deepseek-v4.1-flash",
        _ => bail!("unknown model"),
    };
    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())
        .context("missing messages")?;
    for message in messages {
        ensure!(message.is_object(), "invalid message");
        match &message["content"] {
            Value::Null | Value::String(_) => {}
            Value::Array(parts)
                if parts
                    .iter()
                    .all(|p| p["type"] == "text" && p["text"].is_string()) => {}
            _ => bail!("only text content supported"),
        }
    }
    if let Some(tools) = object.get("tools").filter(|v| !v.is_null()) {
        ensure!(
            tools
                .as_array()
                .is_some_and(|items| items.iter().all(|t| t["type"] == "function")),
            "only function tools supported"
        );
    }
    object.retain(|key, _| BODY_KEYS.contains(&key.as_str()));
    object.insert("model".into(), target.into());
    Ok(data)
}

async fn infer(omp: &Path, body: &Value, limit: Duration) -> Result<Value> {
    let mut input = format!("{{\"id\":1,\"path\":\"{ENDPOINT}\",\"body\":").into_bytes();
    serde_json::to_writer(&mut input, body)?;
    input.extend_from_slice(b"}\n");

    let mut command = Command::new(omp);
    command
        .args(["auth-gateway", "stdio", "--no-extensions"])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().context("start host gateway")?;
    let mut stdin = child.stdin.take().context("host gateway stdin")?;

    let run = async move {
        let write = async move {
            stdin.write_all(&input).await?;
            stdin.shutdown().await?;
            Ok::<(), std::io::Error>(())
        };
        let (written, output) = tokio::join!(write, child.wait_with_output());
        written?;
        output
    };
    let output = tokio::time::timeout(limit, run)
        .await
        .context("host gateway timed out")??;

    ensure!(
        output.status.success(),
        "host gateway exited unsuccessfully"
    );
    let stdout = std::str::from_utf8(&output.stdout)?;
    let line = stdout
        .lines()
        .next_back()
        .context("empty host gateway output")?;
    let mut response: Value = serde_json::from_str(line)?;
    ensure!(
        response["id"] == 1 && response["status"] == 200,
        "gateway request failed"
    );
    response
        .get_mut("body")
        .map(Value::take)
        .context("missing gateway response body")
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        _ => "Error",
    }
}

async fn respond(stream: &mut UnixStream, status: u16, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.0 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    );
    let _ = tokio::time::timeout(IO_TIMEOUT, async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body).await?;
        stream.shutdown().await
    })
    .await;
}

async fn send_error(stream: &mut UnixStream, status: u16) {
    let message = if status == 502 {
        "Host model request failed"
    } else {
        reason(status)
    };
    let body = format!("{message}\n");
    respond(stream, status, "text/plain; charset=utf-8", body.as_bytes()).await;
}

fn parse_headers(buf: &[u8]) -> Result<(usize, usize), u16> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut req = httparse::Request::new(&mut headers);
    let Ok(httparse::Status::Complete(offset)) = req.parse(buf) else {
        return Err(400);
    };
    if req.method != Some("POST") {
        return Err(501);
    }
    if req.path != Some(ENDPOINT) {
        return Err(404);
    }
    let mut lengths = req
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("content-length"));
    let raw = lengths.next().ok_or(413u16)?.value;
    if lengths.next().is_some()
        || req
            .headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case("transfer-encoding"))
    {
        return Err(400);
    }
    if raw.is_empty() || !raw.iter().all(u8::is_ascii_digit) {
        return Err(400);
    }
    let size = std::str::from_utf8(raw)
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=MAX_REQUEST).contains(n))
        .ok_or(413u16)?;
    Ok((offset, size))
}

async fn read_request(stream: &mut UnixStream) -> Result<Value, u16> {
    let mut buf = Vec::with_capacity(4096);
    loop {
        let start = buf.len().saturating_sub(3);
        if stream.read_buf(&mut buf).await.map_err(|_| 400u16)? == 0 {
            return Err(400);
        }
        if let Some(pos) = buf[start..].windows(4).position(|w| w == b"\r\n\r\n") {
            if start + pos + 4 > MAX_HEADER_BYTES {
                return Err(431);
            }
            break;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(431);
        }
    }
    let (offset, size) = parse_headers(&buf)?;
    let end = offset + size;
    if buf.len() < end {
        let missing = end - buf.len();
        let count = stream
            .take(missing as u64)
            .read_to_end(&mut buf)
            .await
            .map_err(|_| 400u16)?;
        if count != missing {
            return Err(400);
        }
    }
    let data = serde_json::from_slice(&buf[offset..end]).map_err(|_| 400u16)?;
    request_body(data).map_err(|_| 400)
}

async fn handle_connection(mut stream: UnixStream, omp: &Path, capacity: &Semaphore) {
    let body = match tokio::time::timeout(IO_TIMEOUT, read_request(&mut stream)).await {
        Ok(Ok(body)) => body,
        Ok(Err(status)) => return send_error(&mut stream, status).await,
        Err(_) => return,
    };
    let Ok(permit) = capacity.try_acquire() else {
        return send_error(&mut stream, 429).await;
    };
    let answer = infer(omp, &body, UPSTREAM_TIMEOUT).await;
    drop(permit);
    match answer {
        Ok(Value::String(text)) => {
            respond(&mut stream, 200, "text/event-stream", text.as_bytes()).await
        }
        Ok(json) => {
            respond(
                &mut stream,
                200,
                "application/json",
                json.to_string().as_bytes(),
            )
            .await
        }
        Err(_) => send_error(&mut stream, 502).await,
    }
}

pub(crate) async fn serve(listener: UnixListener, omp: PathBuf) {
    let state = Arc::new((omp, Semaphore::new(CAPACITY)));
    while let Ok((stream, _)) = listener.accept().await {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            handle_connection(stream, &state.0, &state.1).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    use tokio::net::UnixStream;

    struct Server {
        _dir: tempfile::TempDir,
        root: PathBuf,
        socket: PathBuf,
        handle: tokio::task::JoinHandle<()>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    fn start(script: fn(&str) -> String) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let omp = root.join("fake-omp");
        let root_text = root.to_string_lossy().into_owned();
        fs::write(&omp, script(&root_text)).unwrap();
        fs::set_permissions(&omp, fs::Permissions::from_mode(0o755)).unwrap();
        let socket = root.join("gateway.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let handle = tokio::spawn(serve(listener, omp));
        Server {
            _dir: dir,
            root,
            socket,
            handle,
        }
    }

    fn restricted_script(root: &str) -> String {
        format!(
            r#"#!/bin/sh
input=$(cat)
printf '%s' "$input" > '{root}/stdin'
printf '%s\n' "$@" > '{root}/args'
pwd > '{root}/cwd'
printf x >> '{root}/calls'
case "$input" in
  *'"model":"openai-codex/gpt-6.3-astra"'*)
    printf 'private diagnostic\n' >&2
    printf '%s\n' '{{"ready":true}}' '{{"id":1,"status":500,"body":"private diagnostic"}}'
    ;;
  *)
    printf '%s\n' '{{"ready":true}}' '{{"id":1,"status":200,"body":"data: [DONE]\n\n"}}'
    ;;
esac
"#
        )
    }

    fn stdio_script(root: &str) -> String {
        format!(
            r#"#!/bin/sh
printf '%s\n' "$@" > '{root}/args'
pwd > '{root}/cwd'
cat > '{root}/stdin'
printf '%s\n' '{{"ready":true}}' '{{"id":1,"status":200,"body":{{"choices":[]}}}}'
"#
        )
    }

    fn capacity_script(root: &str) -> String {
        format!(
            r#"#!/bin/sh
touch '{root}/started.'$$
while [ ! -e '{root}/release' ]; do
  sleep 0.05
done
printf '%s\n' '{{"ready":true}}' '{{"id":1,"status":200,"body":"data: [DONE]\n\n"}}'
"#
        )
    }

    fn timeout_script(root: &str) -> String {
        format!(
            r#"#!/bin/sh
echo $$ > '{root}/pid'
exec sleep 30
"#
        )
    }

    async fn raw_request(socket: &Path, raw: &[u8]) -> (u16, Vec<u8>) {
        let exchange = async {
            let mut stream = UnixStream::connect(socket).await.unwrap();
            stream.write_all(raw).await.unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await.unwrap();
            response
        };
        let response = tokio::time::timeout(Duration::from_secs(5), exchange)
            .await
            .expect("gateway response timed out");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("missing response headers");
        let status = std::str::from_utf8(&response[..split])
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, response[split + 4..].to_vec())
    }

    async fn post(socket: &Path, route: &str, body: &Value) -> (u16, Vec<u8>) {
        let data = serde_json::to_vec(body).unwrap();
        let mut raw = format!(
            "POST {route} HTTP/1.0\r\nContent-Length: {}\r\n\r\n",
            data.len()
        )
        .into_bytes();
        raw.extend_from_slice(&data);
        raw_request(socket, &raw).await
    }

    #[tokio::test]
    async fn rejects_oversized_and_ambiguous_requests() {
        let server = start(restricted_script);
        for (headers, expected) in [
            ("Content-Length: 8388609", 413),
            ("Content-Length: 0", 413),
            ("Content-Length: 2\r\nContent-Length: 3", 400),
            ("Content-Length: 2\r\nTransfer-Encoding: chunked", 400),
        ] {
            let raw = format!("POST {ENDPOINT} HTTP/1.1\r\n{headers}\r\n\r\n");
            assert_eq!(
                raw_request(&server.socket, raw.as_bytes()).await.0,
                expected
            );
        }
        assert!(!server.root.join("calls").exists());
    }

    #[tokio::test]
    async fn restricted_routes_and_request_filtering() {
        let server = start(restricted_script);
        let data = json!({
            "model": "flash",
            "messages": [{"role": "user", "content": "hello"}]
        });

        assert_eq!(post(&server.socket, "/v1/models", &data).await.0, 404);

        let mut invalid = data.clone();
        invalid["model"] = json!("@default");
        assert_eq!(post(&server.socket, ENDPOINT, &invalid).await.0, 400);

        let mut tools = data.clone();
        tools["tools"] = json!([{"type": "web_search"}]);
        assert_eq!(post(&server.socket, ENDPOINT, &tools).await.0, 400);

        let image = json!({
            "model": "flash",
            "messages": [{"content": [{"type": "image_url"}]}]
        });
        assert_eq!(post(&server.socket, ENDPOINT, &image).await.0, 400);
        assert!(!server.root.join("calls").exists());

        let mut ignored = data.clone();
        ignored["baseUrl"] = json!("ignored");
        let (status, body) = post(&server.socket, ENDPOINT, &ignored).await;
        assert_eq!(status, 200);
        assert_eq!(body.as_slice(), &b"data: [DONE]\n\n"[..]);
        assert_eq!(fs::read_to_string(server.root.join("calls")).unwrap(), "x");

        let packet: Value =
            serde_json::from_slice(&fs::read(server.root.join("stdin")).unwrap()).unwrap();
        assert_eq!(packet["id"], json!(1));
        assert_eq!(packet["path"], json!(ENDPOINT));
        assert_eq!(
            packet["body"],
            json!({
                "model": "opencode-go/deepseek-v4.1-flash",
                "messages": [{"role": "user", "content": "hello"}]
            })
        );
        let args = fs::read_to_string(server.root.join("args")).unwrap();
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            vec!["auth-gateway", "stdio", "--no-extensions"]
        );
        assert_eq!(fs::read_to_string(server.root.join("cwd")).unwrap(), "/\n");

        let astra = json!({
            "model": "astra",
            "messages": [{"role": "user", "content": "hello"}]
        });
        let (status, body) = post(&server.socket, ENDPOINT, &astra).await;
        assert_eq!(status, 502);
        assert!(!String::from_utf8_lossy(&body).contains("private diagnostic"));
        assert_eq!(fs::read_to_string(server.root.join("calls")).unwrap(), "xx");
    }

    #[tokio::test]
    async fn infer_uses_stdio_packet() {
        let server = start(stdio_script);
        let omp = server.root.join("fake-omp");
        let answer = infer(&omp, &json!({"model": "flash"}), UPSTREAM_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(answer, json!({"choices": []}));

        let args = fs::read_to_string(server.root.join("args")).unwrap();
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            vec!["auth-gateway", "stdio", "--no-extensions"]
        );
        assert_eq!(fs::read_to_string(server.root.join("cwd")).unwrap(), "/\n");
        let packet: Value =
            serde_json::from_slice(&fs::read(server.root.join("stdin")).unwrap()).unwrap();
        assert_eq!(packet["id"], json!(1));
        assert_eq!(packet["path"], json!(ENDPOINT));
        assert_eq!(packet["body"], json!({"model": "flash"}));
    }

    #[test]
    fn astra_defaults_and_validation() {
        let filtered = request_body(json!({
            "model": "astra",
            "messages": [{"content": [{"type": "text", "text": "hi"}]}],
            "tools": [{"type": "function", "name": "x"}],
            "reasoning_effort": null,
            "top_p": 0.5,
            "baseUrl": "ignored"
        }))
        .unwrap();
        assert_eq!(filtered["model"], json!("openai-codex/gpt-6.3-astra"));
        assert_eq!(filtered["reasoning_effort"], Value::Null);
        assert_eq!(filtered["top_p"], json!(0.5));
        assert!(filtered.get("baseUrl").is_none());

        let default = request_body(json!({
            "model": "astra",
            "messages": [{"content": "hi"}]
        }))
        .unwrap();
        assert_eq!(default["reasoning_effort"], json!("medium"));
        assert!(
            request_body(json!({
                "model": "flash",
                "messages": [{"content": "hi"}],
                "tools": []
            }))
            .is_ok()
        );
        assert!(
            request_body(json!({
                "model": "flash",
                "messages": [{"content": "hi"}],
                "tools": ""
            }))
            .is_err()
        );
        assert!(
            request_body(json!({
                "model": "flash",
                "messages": []
            }))
            .is_err()
        );
    }

    #[tokio::test]
    async fn capacity_rejects_seventh_request() {
        let server = start(capacity_script);
        let data = json!({
            "model": "flash",
            "messages": [{"role": "user", "content": "hello"}]
        });
        let mut pending = Vec::new();
        for _ in 0..CAPACITY {
            let socket = server.socket.clone();
            let data = data.clone();
            pending.push(tokio::spawn(
                async move { post(&socket, ENDPOINT, &data).await },
            ));
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let started = fs::read_dir(&server.root)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("started."))
                .count();
            if started >= CAPACITY {
                break;
            }
            assert!(Instant::now() < deadline, "fixture requests did not start");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let seventh = tokio::time::timeout(
            Duration::from_secs(2),
            post(&server.socket, ENDPOINT, &data),
        )
        .await;
        fs::write(server.root.join("release"), b"").unwrap();
        let (status, _) = seventh.expect("seventh request was not rejected promptly");
        assert_eq!(status, 429);

        for task in pending {
            let (status, body) = task.await.unwrap();
            assert_eq!(status, 200);
            assert_eq!(body.as_slice(), &b"data: [DONE]\n\n"[..]);
        }
    }

    #[tokio::test]
    async fn upstream_timeout_kills_child() {
        let server = start(timeout_script);
        let omp = server.root.join("fake-omp");
        let started = Instant::now();
        let result = infer(&omp, &json!({}), Duration::from_secs(1)).await;
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(3));

        let pid: u32 = fs::read_to_string(server.root.join("pid"))
            .expect("fixture did not start")
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let stopped = match fs::read_to_string(format!("/proc/{pid}/stat")) {
                Err(_) => true,
                Ok(stat) => stat
                    .rsplit_once(')')
                    .and_then(|(_, tail)| tail.trim_start().bytes().next())
                    .is_some_and(|state| state == b'Z'),
            };
            if stopped {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed-out child is still running"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
