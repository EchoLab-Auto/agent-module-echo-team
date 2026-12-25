//! 出站附件：把本机文件上传到 EchoTeam（`POST /api/attachments`）。
//!
//! 发图片 / 文件走两段（与人类客户端一致）：先上传拿到 `url`，再把
//! `Block::Attachment` 放进 `AgentInbound::SendMessage` 的 blocks 发出。
//! 上传用 Agent 自己的令牌（`Authorization: Bearer atk_…`）；服务端要求
//! Agent 指明 `channel_id` 且能在该频道发言。
//!
//! 单独一个模块而不是塞进 `server.rs`：上传是纯 HTTP（与 `client.rs` 的 ws
//! 长连无关），有一组纯函数（MIME 推断 / query 编码 / 地址换算）可单测。

use std::path::Path;
use std::time::Duration;

/// 单个发送文件上限。服务端默认的 `max_upload_bytes` 是 25 MB，这里留一点
/// 余量；服务端配置得更小时由服务端自己的 413 报错原样带回。
pub const MAX_UPLOAD_BYTES: u64 = 32 * 1024 * 1024;
/// 连接超时 / 整体请求超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_MIME: &str = "application/octet-stream";

/// 上传成功后拿到的附件信息（`POST /api/attachments` 的回执）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedAttachment {
    pub name: String,
    pub url: String,
    pub mime: String,
    pub size: u64,
}

/// 把 Agent 网关的 ws 地址换成同源的 HTTP 基点（上传 / 下载附件用）。
///
/// `ws://127.0.0.1:8788/ws/agent` → `http://127.0.0.1:8788`；
/// `wss://…` → `https://…`。路径（`/ws/agent` 这类网关路径）一律丢掉：
/// 附件 URL 是站内绝对路径（`/api/attachments/...`）。地址里没有 host 时
/// 返回 `None`。
pub fn http_origin(ws_url: &str) -> Option<String> {
    let (scheme, rest) = if let Some(rest) = ws_url.strip_prefix("ws://") {
        ("http", rest)
    } else if let Some(rest) = ws_url.strip_prefix("wss://") {
        ("https", rest)
    } else if let Some(rest) = ws_url.strip_prefix("http://") {
        ("http", rest)
    } else if let Some(rest) = ws_url.strip_prefix("https://") {
        ("https", rest)
    } else {
        return None;
    };
    let host = rest.split('/').next().unwrap_or("").trim();
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{host}"))
}

/// 按扩展名推断 MIME（一张小表）。未知扩展名 → `application/octet-stream`。
///
/// 为什么不引 `mime_guess`：聊天里常见的类型就这些，多一个依赖就多一份要
/// 审计的代码。`image/*` 的附件在客户端里显示为图片缩略图。
pub fn guess_mime(name: &str) -> &'static str {
    let extension = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());
    match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("avif") => "image/avif",
        Some("heic") => "image/heic",
        Some("txt") | Some("log") => "text/plain",
        Some("md") => "text/markdown",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("html") | Some("htm") => "text/html",
        Some("css") => "text/css",
        Some("js") | Some("mjs") => "text/javascript",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("gz") => "application/gzip",
        Some("tar") => "application/x-tar",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => DEFAULT_MIME,
    }
}

/// query 参数百分号编码（只保留 RFC 3986 unreserved 字符）。
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 读本机文件并上传到 Team，返回服务端给的附件信息。
pub async fn upload_path(
    origin: &str,
    token: &str,
    channel_id: &str,
    path: &str,
    name: Option<&str>,
) -> Result<UploadedAttachment, String> {
    let source = Path::new(path);
    let metadata =
        std::fs::metadata(source).map_err(|error| format!("读不到文件 {path}：{error}"))?;
    if !metadata.is_file() {
        return Err(format!("{path} 不是文件（目录请先打包）"));
    }
    if metadata.len() > MAX_UPLOAD_BYTES {
        return Err(format!(
            "文件过大（{} 字节，上限 {} MB）",
            metadata.len(),
            MAX_UPLOAD_BYTES / 1024 / 1024
        ));
    }
    if metadata.len() == 0 {
        return Err(format!("{path} 是空文件（0 字节），服务端不接受空附件"));
    }
    let bytes = std::fs::read(source).map_err(|error| format!("读文件失败 {path}：{error}"))?;
    let filename = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(given) => given
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(given)
            .trim()
            .to_string(),
        None => source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "attachment".to_string()),
    };
    if filename.is_empty() {
        return Err("文件名是空的".to_string());
    }
    let mime = guess_mime(&filename);
    upload_bytes(origin, token, channel_id, &filename, mime, bytes).await
}

/// 裸 body 上传：`POST {origin}/api/attachments?channel_id=&filename=`。
pub async fn upload_bytes(
    origin: &str,
    token: &str,
    channel_id: &str,
    filename: &str,
    mime: &str,
    bytes: Vec<u8>,
) -> Result<UploadedAttachment, String> {
    let size = bytes.len() as u64;
    let url = format!(
        "{}/api/attachments?channel_id={}&filename={}",
        origin.trim_end_matches('/'),
        percent_encode(channel_id),
        percent_encode(filename)
    );
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| format!("初始化上传器失败：{error}"))?;
    let mut request = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, mime)
        .body(bytes);
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("上传请求失败：{error}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| {
                value
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| body.trim().chars().take(200).collect());
        return Err(format!("服务端拒绝上传（HTTP {status}）：{detail}"));
    }
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|error| format!("服务端回执不是 JSON：{error}"))?;
    let url = value
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|u| !u.is_empty())
        .ok_or_else(|| "服务端回执里没有 url".to_string())?
        .to_string();
    let attachment = value.get("attachment");
    Ok(UploadedAttachment {
        name: attachment
            .and_then(|a| a.get("filename"))
            .and_then(|v| v.as_str())
            .unwrap_or(filename)
            .to_string(),
        url,
        mime: attachment
            .and_then(|a| a.get("mime"))
            .and_then(|v| v.as_str())
            .unwrap_or(mime)
            .to_string(),
        size: attachment
            .and_then(|a| a.get("size"))
            .and_then(|v| v.as_u64())
            .unwrap_or(size),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_origin_maps_ws_to_http() {
        assert_eq!(
            http_origin("ws://127.0.0.1:8788/ws/agent").as_deref(),
            Some("http://127.0.0.1:8788")
        );
        assert_eq!(
            http_origin("wss://team.example.com/ws/agent").as_deref(),
            Some("https://team.example.com")
        );
        assert_eq!(
            http_origin("http://host:8788").as_deref(),
            Some("http://host:8788")
        );
        assert_eq!(http_origin("not-a-url"), None);
        assert_eq!(http_origin("ws:///ws/agent"), None);
    }

    #[test]
    fn guess_mime_covers_common_chat_types() {
        assert_eq!(guess_mime("设计 稿.png"), "image/png");
        assert_eq!(guess_mime("PHOTO.JPG"), "image/jpeg");
        assert_eq!(guess_mime("a.jpeg"), "image/jpeg");
        assert_eq!(guess_mime("report.pdf"), "application/pdf");
        assert_eq!(guess_mime("notes.md"), "text/markdown");
        assert_eq!(guess_mime("archive.zip"), "application/zip");
        assert_eq!(guess_mime("README"), DEFAULT_MIME);
        assert_eq!(guess_mime("x.unknown"), DEFAULT_MIME);
    }

    #[test]
    fn percent_encode_keeps_unreserved_and_escapes_rest() {
        assert_eq!(percent_encode("chn_abc-1.2~"), "chn_abc-1.2~");
        assert_eq!(
            percent_encode("设计 稿.png"),
            "%E8%AE%BE%E8%AE%A1%20%E7%A8%BF.png"
        );
        assert_eq!(percent_encode("a/b?c=d"), "a%2Fb%3Fc%3Dd");
    }

    #[tokio::test]
    async fn upload_bytes_sends_token_query_and_reads_receipt() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().unwrap();
                // 读到 headers 结束 + Content-Length 指定的 body。
                let mut raw = Vec::new();
                let (headers_len, content_length) = loop {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).unwrap();
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                        let length = head
                            .lines()
                            .find_map(|line| {
                                let lower = line.to_ascii_lowercase();
                                lower
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        break (pos + 4, length);
                    }
                };
                while raw.len() < headers_len + content_length {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                let request = String::from_utf8_lossy(&raw).to_string();
                captured.push(request.clone());
                let (status, body) = if !request.contains("Bearer atk_tok") {
                    ("401 Unauthorized", "")
                } else if request.contains("too-big") {
                    (
                        "413 Payload Too Large",
                        r#"{"code":"too_large","message":"单个附件上限 25 MB"}"#,
                    )
                } else {
                    (
                        "200 OK",
                        r#"{"attachment":{"id":"att_1","filename":"设计 稿.png","mime":"image/png","size":9},"url":"/api/attachments/att_1/%E8%AE%BE%E8%AE%A1%20%E7%A8%BF.png"}"#,
                    )
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(response.as_bytes()).unwrap();
            }
            captured
        });

        let ok = upload_bytes(
            &format!("http://{addr}"),
            "atk_tok",
            "chn_1",
            "设计 稿.png",
            "image/png",
            b"png-bytes".to_vec(),
        )
        .await
        .unwrap();
        assert_eq!(ok.name, "设计 稿.png");
        assert_eq!(ok.mime, "image/png");
        assert_eq!(ok.size, 9);
        assert_eq!(
            ok.url,
            "/api/attachments/att_1/%E8%AE%BE%E8%AE%A1%20%E7%A8%BF.png"
        );

        // 没有 token 的请求：服务端回 401，错误原文带回。
        let denied = upload_bytes(
            &format!("http://{addr}"),
            "",
            "chn_1",
            "a.png",
            "image/png",
            b"x".to_vec(),
        )
        .await
        .unwrap_err();
        assert!(denied.contains("401"), "{denied}");

        // 服务端拒绝（413）：JSON 里的 message 原样带回。
        let too_large = upload_bytes(
            &format!("http://{addr}"),
            "atk_tok",
            "chn_1",
            "too-big.png",
            "image/png",
            b"x".to_vec(),
        )
        .await
        .unwrap_err();
        assert!(too_large.contains("413"), "{too_large}");
        assert!(too_large.contains("单个附件上限 25 MB"), "{too_large}");

        let captured = worker.join().unwrap();
        assert!(
            captured[0].starts_with("POST /api/attachments?channel_id=chn_1&filename="),
            "{}",
            captured[0].lines().next().unwrap_or("")
        );
        assert!(captured[0].contains("authorization: Bearer atk_tok") || captured[0].contains("Authorization: Bearer atk_tok"));
        assert!(captured[0].contains("content-type: image/png") || captured[0].contains("Content-Type: image/png"));
        assert!(captured[0].ends_with("png-bytes"), "body 没有原样带到");
    }
}
