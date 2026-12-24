//! 入站附件（图片 / 文件）：把 EchoTeam 消息里的附件变成 Core 能用的形态。
//!
//! EchoTeam 的附件是服务端上的资源（`Block::Attachment { name, url, mime, size }`）。
//! Agent 要真正"看到"它们，得先取回本地：
//!
//! - **图片**（`image/*`）：落盘后交给 Core 的媒体库（`core_api.store_media`），
//!   拿回 `/media/<id>` 引用放进 `images`——视觉模型才能看到（与 QQ 适配器
//!   同一套做法）。图片同时也会进 `files`，模型也可以用文件工具读它。
//! - **文件**：下载到本机的下载目录，把绝对路径放进 `files`，模型可以用
//!   shell / 文件工具去读。
//!
//! 下载用 Agent 自己的令牌（`Authorization: Bearer atk_…`）：服务端的附件
//! 下载端点同时接受成员令牌与 Agent 令牌，权限仍是「这个 Agent 能读这个频道」。

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use echo_module_sdk::HostClient;
use echoteam_domain::model::Block;
use serde_json::{json, Value};

/// Core 的模块实例宿主服务名（与 serve.rs 同值）。
const CORE_API_SERVICE: &str = "core_api";
/// 单个附件下载上限：服务端默认上限 25 MB，这里留一点余量；超限只在该条
/// `files` 里留 `error`，不拦整条任务。
pub const MAX_ATTACHMENT_BYTES: u64 = 32 * 1024 * 1024;
/// 连接超时 / 整体下载超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// 消息里的附件清单：`(名称, MIME, 字节数, URL)`（按块出现顺序）。
pub fn attachments_of(blocks: &[Block]) -> Vec<(String, String, u64, String)> {
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Attachment {
                name,
                url,
                mime,
                size,
            } => Some((name.clone(), mime.clone(), *size, url.clone())),
            _ => None,
        })
        .collect()
}

/// 把 Agent 网关的 ws 地址换成同源的 HTTP 基点（下载附件用）。
///
/// `ws://127.0.0.1:8788/ws/agent` → `http://127.0.0.1:8788`；
/// `wss://…` → `https://…`；带路径前缀的地址（`https://host/echoteam`）保留前缀。
/// 地址里没有 host 时返回 `None`。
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
    // 去掉 `/ws/agent` 这类网关路径：附件 URL 是 `/api/attachments/...`（站内绝对路径）。
    let mut parts = rest.splitn(2, '/');
    let host = parts.next().unwrap_or("").trim();
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{host}"))
}

/// 把附件 URL 拼成绝对地址：已是 http(s) 的原样返回，否则接在 `origin` 后面。
pub fn absolute_attachment_url(origin: &str, url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else if url.starts_with('/') {
        format!("{origin}{url}")
    } else {
        format!("{origin}/{url}")
    }
}

/// 消毒文件名：剥掉路径成分（防穿越）、控制字符与开头点号（防隐藏文件），
/// 限制长度；全部剥光后用 `attachment` 兜底。
pub fn sanitize_file_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = base
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    let truncated: String = cleaned.chars().take(120).collect();
    if truncated.is_empty() {
        "attachment".to_string()
    } else {
        truncated
    }
}

/// 下载目录：模块数据目录下的 `downloads/`（宿主给的 `ECHO_MODULE_DATA_DIR`），
/// 兜底用系统临时目录。
pub fn download_dir() -> PathBuf {
    let base = std::env::var_os("ECHO_MODULE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("downloads")
}

/// 下载一条消息里的附件，产出 Core 入站消息的 `images` 与 `files` 两个字段。
///
/// 没有附件时直接返回（不建 HTTP 客户端，零开销）。
pub async fn prepare_attachments(
    host: &HostClient,
    origin: &str,
    token: &str,
    blocks: &[Block],
) -> (Vec<String>, Vec<Value>) {
    let attachments = attachments_of(blocks);
    if attachments.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let client = match reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            let message = format!("初始化下载器失败：{error}");
            let files = attachments
                .iter()
                .map(|(name, _, size, _)| json!({"name": name, "size": size, "error": message}))
                .collect();
            return (Vec::new(), files);
        }
    };

    let dir = download_dir();
    let mut images: Vec<String> = Vec::new();
    let mut files: Vec<Value> = Vec::with_capacity(attachments.len());
    for (name, mime, declared_size, url) in attachments {
        let absolute = absolute_attachment_url(origin, &url);
        match fetch_limited(&client, &absolute, token, MAX_ATTACHMENT_BYTES).await {
            Ok(bytes) => match save_file(&dir, &name, &bytes) {
                Ok(path) => {
                    let path_text = path.to_string_lossy().to_string();
                    if mime.starts_with("image/") {
                        match store_image(host, &path_text, &mime).await {
                            Ok(reference) => images.push(reference),
                            Err(error) => {
                                tracing::warn!(%error, %name, "图片入库 Core 媒体库失败，保留文件路径")
                            }
                        }
                    }
                    files.push(json!({
                        "name": name,
                        "path": path_text,
                        "size": bytes.len(),
                    }));
                }
                Err(error) => files.push(json!({
                    "name": name,
                    "size": bytes.len(),
                    "error": format!("写入本地失败：{error}"),
                })),
            },
            Err(error) => {
                tracing::warn!(%error, %name, %absolute, "入站附件下载失败");
                files.push(json!({"name": name, "size": declared_size, "error": error}));
            }
        }
    }
    (images, files)
}

/// 下载字节；按 `Content-Length` 先拒超限，流式读体时再累计校验一次。
async fn fetch_limited(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let mut request = client.get(url);
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    let mut response = request
        .send()
        .await
        .map_err(|error| format!("请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("服务端返回 HTTP {}", response.status()));
    }
    if let Some(length) = response.content_length() {
        if length > max_bytes {
            return Err(format!("附件过大（{length} 字节 > 上限 {max_bytes} 字节）"));
        }
    }
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("下载中断：{error}"))?
    {
        if bytes.len() as u64 + chunk.len() as u64 > max_bytes {
            return Err(format!("附件过大（超过上限 {max_bytes} 字节）"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// 落盘到下载目录：`<毫秒时间戳>-<消毒后的名字>`，返回绝对路径。
fn save_file(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("{stamp}-{}", sanitize_file_name(name)));
    std::fs::write(&path, bytes)?;
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

/// 把图片交给 Core 的媒体库（`core_api.store_media`），返回 `/media/<id>` 引用。
async fn store_image(host: &HostClient, path: &str, mime: &str) -> Result<String, String> {
    let value = host
        .call(
            CORE_API_SERVICE,
            "store_media",
            json!({"path": path, "mime": mime}),
        )
        .await
        .map_err(|error| error.to_string())?;
    value
        .get("ref")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "store_media 回执里没有 ref".to_string())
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
            http_origin("ws://host:8788").as_deref(),
            Some("http://host:8788")
        );
        assert_eq!(http_origin("not-a-url"), None);
        assert_eq!(http_origin("ws:///ws/agent"), None);
    }

    #[test]
    fn absolute_attachment_url_joins_relative_paths() {
        assert_eq!(
            absolute_attachment_url("http://h:8788", "/api/attachments/att_1/a.png"),
            "http://h:8788/api/attachments/att_1/a.png"
        );
        assert_eq!(
            absolute_attachment_url("http://h:8788", "https://cdn.example.com/x.png"),
            "https://cdn.example.com/x.png"
        );
    }

    #[test]
    fn sanitize_file_name_strips_paths_and_controls() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("a\\b\\c.txt"), "c.txt");
        assert_eq!(sanitize_file_name(".hidden"), "hidden");
        assert_eq!(sanitize_file_name("设计 稿.png"), "设计 稿.png");
        assert_eq!(sanitize_file_name("   "), "attachment");
        assert_eq!(sanitize_file_name("bad\u{0007}name"), "badname");
    }

    #[tokio::test]
    async fn fetch_limited_sends_token_and_enforces_size() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, body) = if request.contains("/big") {
                    ("200 OK", "x".repeat(64))
                } else if request.contains("Bearer atk_tok") {
                    ("200 OK", "hello".to_string())
                } else {
                    ("401 Unauthorized", String::new())
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(response.as_bytes()).unwrap();
            }
        });

        let client = reqwest::Client::new();
        let ok = fetch_limited(&client, &format!("http://{addr}/a"), "atk_tok", 1024)
            .await
            .unwrap();
        assert_eq!(ok, b"hello");

        let too_big = fetch_limited(&client, &format!("http://{addr}/big"), "atk_tok", 16)
            .await
            .unwrap_err();
        assert!(too_big.contains("过大"), "{too_big}");

        worker.join().unwrap();
    }

    #[test]
    fn attachments_of_reads_only_attachment_blocks() {
        let blocks = vec![
            Block::text("@alice 看图"),
            Block::Attachment {
                name: "photo.png".into(),
                url: "/api/attachments/att_1/photo.png".into(),
                mime: "image/png".into(),
                size: 12,
            },
            Block::notice("x"),
        ];
        let list = attachments_of(&blocks);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].0, "photo.png");
        assert_eq!(list[0].1, "image/png");
        assert_eq!(list[0].2, 12);
        assert_eq!(list[0].3, "/api/attachments/att_1/photo.png");
    }
}
