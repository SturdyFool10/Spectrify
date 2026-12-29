//! A tiny fake HTTP server for tests: one handler closure decides every response.
#![allow(dead_code)]
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// `handler(method, path, headers (lower-cased, one blob), body) -> (status, json body)`.
pub type Handler = Arc<dyn Fn(&str, &str, &str, &[u8]) -> (u16, String) + Send + Sync>;

pub async fn serve(handler: Handler) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let handler = handler.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                loop {
                    let Ok(n) = s.read(&mut tmp).await else { return };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let Some(end) = text.find("\r\n\r\n") else { continue };
                    let len: usize = text.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if buf.len() < end + 4 + len {
                        continue;
                    }
                    let mut first = text.lines().next().unwrap().split(' ');
                    let (method, path) = (first.next().unwrap().to_string(), first.next().unwrap().to_string());
                    let headers = text[..end].to_lowercase();
                    let (status, body) = handler(&method, &path, &headers, &buf[end + 4..end + 4 + len]);
                    let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = s.write_all(resp.as_bytes()).await;
                    return;
                }
            });
        }
    });
    port
}

/// Like [`serve`], but the handler also returns extra response headers.
pub type HeaderHandler = Arc<dyn Fn(&str, &str, &str, &[u8]) -> (u16, String, Vec<(String, String)>) + Send + Sync>;

pub async fn serve_with_headers(handler: HeaderHandler) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let handler = handler.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                loop {
                    let Ok(n) = s.read(&mut tmp).await else { return };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let Some(end) = text.find("\r\n\r\n") else { continue };
                    let len: usize = text.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if buf.len() < end + 4 + len {
                        continue;
                    }
                    let mut first = text.lines().next().unwrap().split(' ');
                    let (method, path) = (first.next().unwrap().to_string(), first.next().unwrap().to_string());
                    let (status, body, extra) = handler(&method, &path, &text[..end].to_lowercase(), &buf[end + 4..end + 4 + len]);
                    let extra: String = extra.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                    let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = s.write_all(resp.as_bytes()).await;
                    return;
                }
            });
        }
    });
    port
}
