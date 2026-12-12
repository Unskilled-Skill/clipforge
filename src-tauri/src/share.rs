//! Share a clip as a link instead of a file.
//!
//! Every host gets a high-quality H.264 copy of the editor's selection (same
//! trim and audio tracks as a Discord export, but sized for quality, not for
//! a 10 MB cap), which plays everywhere, including inline in Discord.
//! - Cloudflare R2: the user's own bucket over the S3 API (SigV4), public
//!   link copied. Free up to 10 GB, no expiry, full quality.
//! - Litterbox: catbox's temporary host, no account, 1 GB, link expires.
//! - catbox.moe: uploaded here, link copied. No expiry, 200 MB max. Goes to
//!   the user's catbox account when a userhash is set, else anonymous.
//! - Streamable: its API no longer accepts uploads, so the copy is prepared,
//!   streamable.com opens and the file is highlighted in Explorer to drag in.
//!   (Free uploads there are deleted after 90 days.)
//!
//! Links are remembered per clip so they can be copied again later.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

const CATBOX_MAX_MB: f64 = 200.0;
const STREAMABLE_MAX_MB: f64 = 250.0;
/// Near-original quality for 1080p game footage in H.264; the size cap only
/// bites on long selections.
const SHARE_MAX_VIDEO_KBPS: f64 = 16_000.0;

#[derive(Serialize, Deserialize, Clone)]
pub struct ShareLink {
    pub host: String,
    pub url: String,
    pub start: f64,
    pub end: f64,
    /// Unix seconds.
    pub at: u64,
}

fn links_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("share-links.json"))
}

type LinkMap = std::collections::HashMap<String, Vec<ShareLink>>;

fn read_links(app: &AppHandle) -> LinkMap {
    links_path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn remember(app: &AppHandle, clip: &str, link: ShareLink) {
    let mut links = read_links(app);
    links.entry(clip.to_string()).or_default().insert(0, link);
    if let (Ok(path), Ok(raw)) = (links_path(app), serde_json::to_string_pretty(&links)) {
        let _ = std::fs::write(path, raw);
    }
}

/// Links made for this clip, newest first.
#[tauri::command]
pub fn list_share_links(app: AppHandle, input: String) -> Vec<ShareLink> {
    read_links(&app).remove(&input).unwrap_or_default()
}

/// Encode the share copy into ClipForge's cache (not the clips folder, so it
/// never shows up in the library).
async fn share_copy(
    app: &AppHandle,
    input: &str,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
    max_mb: f64,
) -> Result<PathBuf, String> {
    share_copy_at(app, input, start, end, audio_tracks, max_mb, SHARE_MAX_VIDEO_KBPS, None).await
}

/// `share_copy` with its own bitrate cap and an optional fixed output height.
#[allow(clippy::too_many_arguments)]
async fn share_copy_at(
    app: &AppHandle,
    input: &str,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
    max_mb: f64,
    max_video_kbps: f64,
    out_height: Option<u32>,
) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("share");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = PathBuf::from(input)
        .file_stem()
        .ok_or("bad input path")?
        .to_string_lossy()
        .into_owned();
    let name = if end > start {
        format!("{stem} ({:.0}-{:.0}s).mp4", start, end)
    } else {
        format!("{stem}.mp4")
    };
    let out = crate::clips::encode_selection(
        app,
        input,
        start,
        end,
        audio_tracks,
        // Headroom for the host's limit; encode_selection also re-encodes
        // smaller if the GPU encoder overshoots.
        max_mb * 0.95,
        Some(max_video_kbps),
        dir.join(name),
        "share",
        out_height,
    )
    .await?;
    Ok(PathBuf::from(out))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Upload the selection to catbox.moe and copy the link.
#[tauri::command]
pub async fn share_catbox(
    app: AppHandle,
    input: String,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
) -> Result<String, String> {
    let file = share_copy(&app, &input, start, end, audio_tracks, CATBOX_MAX_MB).await?;
    let userhash = crate::clips::load_settings_inner(&app).catbox_userhash.trim().to_string();
    let mut fields = vec![("reqtype", "fileupload".to_string())];
    if !userhash.is_empty() {
        fields.push(("userhash", userhash.clone()));
    }
    let result = upload_multipart(&app, &file, CATBOX_API, "catbox.moe", fields).await;
    let _ = std::fs::remove_file(&file);
    let url = result.map_err(|e| catbox_hint(e, !userhash.is_empty()))?;
    finish(&app, &input, "catbox", url, start, end)
}

/// Upload the selection to Litterbox (catbox's temporary host, no account,
/// up to 1 GB) and copy the link. `expiry`: 1h, 12h, 24h or 72h.
#[tauri::command]
pub async fn share_litterbox(
    app: AppHandle,
    input: String,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
    expiry: String,
) -> Result<String, String> {
    if !LITTERBOX_EXPIRY.contains(&expiry.as_str()) {
        return Err(format!("Litterbox expiry must be one of {}", LITTERBOX_EXPIRY.join(", ")));
    }
    let file = share_copy(&app, &input, start, end, audio_tracks, LITTERBOX_MAX_MB).await?;
    let fields = vec![("reqtype", "fileupload".to_string()), ("time", expiry)];
    let result = upload_multipart(&app, &file, LITTERBOX_API, "Litterbox", fields).await;
    let _ = std::fs::remove_file(&file);
    let url = result.map_err(|e| catbox_hint(e, false))?;
    finish(&app, &input, "litterbox", url, start, end)
}

/// Upload the selection to the user's Cloudflare R2 bucket and copy its
/// public link. Full quality, no expiry, free up to 10 GB stored.
#[tauri::command]
pub async fn share_r2(
    app: AppHandle,
    input: String,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
) -> Result<String, String> {
    let cfg = R2Config::from_settings(&crate::clips::load_settings_inner(&app))?;
    let file = share_copy(&app, &input, start, end, audio_tracks, R2_MAX_MB).await?;
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let key = format!("clipforge/{}-{}.mp4", now_secs(), slug(&stem));
    let result = upload_r2(&app, &cfg, &file, &key).await;
    let _ = std::fs::remove_file(&file);
    result?;
    let url = format!("{}/{}", cfg.public_url, key);
    finish(&app, &input, "r2", url, start, end)
}

fn finish(app: &AppHandle, input: &str, host: &str, url: String, start: f64, end: f64) -> Result<String, String> {
    crate::logs::line(&format!("shared to {host}: {url}"));
    remember(app, input, ShareLink { host: host.into(), url: url.clone(), start, end, at: now_secs() });
    let _ = copy_text_to_clipboard(&url);
    Ok(url)
}

const CATBOX_API: &str = "https://catbox.moe/user/api.php";
const LITTERBOX_API: &str = "https://litterbox.catbox.moe/resources/internals/api.php";
const LITTERBOX_EXPIRY: [&str; 4] = ["1h", "12h", "24h", "72h"];

/// Explain catbox/Litterbox refusals. As of Dec 2026 both answer every
/// upload (any client, any key, anonymous too) with `412 Invalid uploader`
/// while catbox has "uploads paused" for storage issues, so a refusal is
/// usually on their side, not the user's key.
fn catbox_hint(err: String, with_key: bool) -> String {
    let lower = err.to_lowercase();
    if lower.contains("invalid uploader") || lower.contains("paused") {
        format!(
            "{err}. catbox/Litterbox are refusing uploads on their side right now (this happens for everyone, \
             not just your {}). Use R2 or Streamable instead.",
            if with_key { "account key" } else { "connection" }
        )
    } else if with_key {
        format!("{err}. Check the catbox account key in Settings → Storage.")
    } else {
        err
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("ClipForge/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())
}

/// The file as a streamed body that reports `export-progress` ("upload").
fn progress_body(app: &AppHandle, bytes: Vec<u8>) -> (reqwest::Body, u64) {
    use futures_util::StreamExt;
    let total = bytes.len() as u64;
    const CHUNK: usize = 256 * 1024;
    let chunks: Vec<Vec<u8>> = bytes.chunks(CHUNK).map(<[u8]>::to_vec).collect();
    let progress_app = app.clone();
    let mut sent = 0u64;
    let mut last_pct = u64::MAX;
    let stream = futures_util::stream::iter(chunks).map(move |chunk| {
        sent += chunk.len() as u64;
        let pct = sent * 100 / total.max(1);
        if pct != last_pct {
            last_pct = pct;
            let _ = progress_app.emit("export-progress", serde_json::json!({ "label": "upload", "pct": pct }));
        }
        Ok::<_, std::io::Error>(chunk)
    });
    (reqwest::Body::wrap_stream(stream), total)
}

/// catbox-style multipart upload: text `fields`, then `fileToUpload`; the
/// response body is the link.
async fn upload_multipart(
    app: &AppHandle,
    file: &std::path::Path,
    endpoint: &str,
    host_name: &str,
    fields: Vec<(&'static str, String)>,
) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "clip.mp4".into());
    let (body, total) = progress_body(app, bytes);
    let part = reqwest::multipart::Part::stream_with_length(body, total)
        .file_name(name)
        .mime_str("video/mp4")
        .map_err(|e| e.to_string())?;
    let mut form = reqwest::multipart::Form::new();
    for (k, v) in fields {
        form = form.text(k, v);
    }
    let form = form.part("fileToUpload", part);
    let response = client()?
        .post(endpoint)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("Upload to {host_name} failed: {e}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let url = body.trim();
    if status.is_success() && url.starts_with("https://") {
        Ok(url.to_string())
    } else {
        let reason = if url.is_empty() { "no response" } else { url };
        crate::logs::line(&format!("{host_name} upload refused ({status}): {reason}"));
        Err(format!("{host_name} didn't accept the upload ({status}): {reason}"))
    }
}

const R2_MAX_MB: f64 = 1000.0;
const LITTERBOX_MAX_MB: f64 = 1000.0;

struct R2Config {
    account_id: String,
    access_key_id: String,
    secret: String,
    bucket: String,
    public_url: String,
}

impl R2Config {
    fn from_settings(s: &crate::clips::Settings) -> Result<Self, String> {
        let cfg = R2Config {
            account_id: s.r2_account_id.trim().to_string(),
            access_key_id: s.r2_access_key_id.trim().to_string(),
            secret: s.r2_secret.trim().to_string(),
            bucket: s.r2_bucket.trim().to_string(),
            public_url: s.r2_public_url.trim().trim_end_matches('/').to_string(),
        };
        if [&cfg.account_id, &cfg.access_key_id, &cfg.secret, &cfg.bucket, &cfg.public_url]
            .iter()
            .any(|v| v.is_empty())
        {
            return Err("R2 isn't set up yet. Fill in all five R2 fields in Settings → Storage.".into());
        }
        if !cfg.public_url.starts_with("https://") {
            return Err("The R2 public URL should start with https:// (your r2.dev or custom domain).".into());
        }
        Ok(cfg)
    }
}

/// Object-key-safe ASCII version of a clip name.
fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    let out: String = out.chars().take(60).collect();
    if out.is_empty() { "clip".into() } else { out }
}

async fn upload_r2(app: &AppHandle, cfg: &R2Config, file: &std::path::Path, key: &str) -> Result<(), String> {
    use sha2::Digest;
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let payload_hash = hex::encode(sha2::Sha256::digest(&bytes));
    let host = format!("{}.r2.cloudflarestorage.com", cfg.account_id);
    let path = format!("/{}/{}", cfg.bucket, key);
    let amz_date = amz_date(now_secs());
    let headers = vec![
        ("content-type".to_string(), "video/mp4".to_string()),
        ("host".to_string(), host.clone()),
        ("x-amz-content-sha256".to_string(), payload_hash.clone()),
        ("x-amz-date".to_string(), amz_date.clone()),
    ];
    let auth = sigv4_authorization(&SigV4 {
        method: "PUT",
        path: &path,
        query: "",
        headers: &headers,
        payload_hash: &payload_hash,
        amz_date: &amz_date,
        region: "auto",
        service: "s3",
        access_key_id: &cfg.access_key_id,
        secret: &cfg.secret,
    });
    let (body, total) = progress_body(app, bytes);
    let response = client()?
        .put(format!("https://{host}{path}"))
        .header("content-type", "video/mp4")
        .header("x-amz-content-sha256", &payload_hash)
        .header("x-amz-date", &amz_date)
        .header("authorization", auth)
        // S3 needs a length, not a chunked body.
        .header("content-length", total)
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Upload to R2 failed: {e}"))?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let body = response.text().await.unwrap_or_default();
    let code = body
        .split("<Code>")
        .nth(1)
        .and_then(|r| r.split("</Code>").next())
        .unwrap_or("")
        .to_string();
    crate::logs::line(&format!("R2 upload refused ({status}) {code}: {}", body.chars().take(300).collect::<String>()));
    let hint = match status.as_u16() {
        401 | 403 => "Check the R2 access key id and secret (token needs Object Read & Write on this bucket).",
        404 => "Check the R2 account id and bucket name.",
        _ => "Check the R2 settings in Settings → Storage.",
    };
    Err(format!("R2 didn't accept the upload ({status}{}). {hint}", if code.is_empty() { String::new() } else { format!(", {code}") }))
}

/// `YYYYMMDDTHHMMSSZ` for a unix time (UTC).
fn amz_date(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

struct SigV4<'a> {
    method: &'a str,
    /// Already URI-encoded.
    path: &'a str,
    /// Canonical query string (sorted, encoded), "" for none.
    query: &'a str,
    /// Lowercase names; every header to sign.
    headers: &'a [(String, String)],
    payload_hash: &'a str,
    amz_date: &'a str,
    region: &'a str,
    service: &'a str,
    access_key_id: &'a str,
    secret: &'a str,
}

/// AWS Signature Version 4 `Authorization` header value.
fn sigv4_authorization(r: &SigV4) -> String {
    use hmac::{Hmac, Mac};
    use sha2::{Digest, Sha256};
    fn hmac(key: &[u8], data: &str) -> Vec<u8> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("hmac takes any key length");
        mac.update(data.as_bytes());
        mac.finalize().into_bytes().to_vec()
    }
    let mut headers: Vec<(String, String)> =
        r.headers.iter().map(|(k, v)| (k.to_lowercase(), v.trim().to_string())).collect();
    headers.sort();
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed_headers = headers.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        r.method, r.path, r.query, canonical_headers, signed_headers, r.payload_hash
    );
    let date = &r.amz_date[..8];
    let scope = format!("{date}/{}/{}/aws4_request", r.region, r.service);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{scope}\n{}",
        r.amz_date,
        hex::encode(Sha256::digest(canonical.as_bytes()))
    );
    let k = hmac(format!("AWS4{}", r.secret).as_bytes(), date);
    let k = hmac(&k, r.region);
    let k = hmac(&k, r.service);
    let k = hmac(&k, "aws4_request");
    let signature = hex::encode(hmac(&k, &to_sign));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        r.access_key_id
    )
}

/// Prepare the selection for Streamable: encode it, open streamable.com,
/// highlight the file in Explorer. Returns the prepared file's path.
#[tauri::command]
pub async fn share_streamable(
    app: AppHandle,
    input: String,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let file = share_copy(&app, &input, start, end, audio_tracks, STREAMABLE_MAX_MB).await?;
    let path = file.to_string_lossy().replace('\\', "/");
    crate::clips::show_in_folder(path.clone())?;
    app.opener()
        .open_url("https://streamable.com/", None::<&str>)
        .map_err(|e| e.to_string())?;
    Ok(path)
}

/// Prepare the selection for an unlisted YouTube upload: encode it (upscaled
/// to 1440p when asked, which gets YouTube's better VP9/AV1 encode and
/// bitrate), open youtube.com/upload, highlight the file in Explorer.
/// YouTube's API forces uploads from unaudited apps to private, so this is
/// assisted. Returns the prepared file's path.
#[tauri::command]
pub async fn share_youtube(
    app: AppHandle,
    input: String,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
    upscale_1440: bool,
) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let (kbps, height) = if upscale_1440 { (YOUTUBE_1440_KBPS, Some(1440)) } else { (SHARE_MAX_VIDEO_KBPS, None) };
    let file = share_copy_at(&app, &input, start, end, audio_tracks, YOUTUBE_MAX_MB, kbps, height).await?;
    let path = file.to_string_lossy().replace('\\', "/");
    crate::clips::show_in_folder(path.clone())?;
    app.opener()
        .open_url("https://www.youtube.com/upload", None::<&str>)
        .map_err(|e| e.to_string())?;
    Ok(path)
}

/// YouTube re-encodes anyway; this is just "near lossless" for 1440p60.
const YOUTUBE_1440_KBPS: f64 = 40_000.0;
const YOUTUBE_MAX_MB: f64 = 4_000.0;

/// Remember a link pasted back from Streamable, so it shows with the clip.
#[tauri::command]
pub fn save_share_link(app: AppHandle, input: String, host: String, url: String, start: f64, end: f64) -> Result<(), String> {
    let url = url.trim();
    if !url.starts_with("https://") {
        return Err("That doesn't look like a link.".into());
    }
    remember(&app, &input, ShareLink { host, url: url.to_string(), start, end, at: now_secs() });
    Ok(())
}

#[tauri::command]
pub fn copy_link(url: String) -> Result<(), String> {
    copy_text_to_clipboard(&url)
}

fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    let wide: Vec<u16> = text.encode_utf16().chain([0u16]).collect();
    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).map_err(|e| e.to_string())?;
        let ptr = GlobalLock(hglobal) as *mut u16;
        if ptr.is_null() {
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hglobal);
        OpenClipboard(None).map_err(|e| e.to_string())?;
        let _ = EmptyClipboard();
        let result = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hglobal.0)));
        let _ = CloseClipboard();
        result.map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's published S3 SigV4 example ("GET Object" with a Range header).
    #[test]
    fn sigv4_matches_aws_example() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let headers = vec![
            ("host".to_string(), "examplebucket.s3.amazonaws.com".to_string()),
            ("range".to_string(), "bytes=0-9".to_string()),
            ("x-amz-content-sha256".to_string(), empty.to_string()),
            ("x-amz-date".to_string(), "20130524T000000Z".to_string()),
        ];
        let auth = sigv4_authorization(&SigV4 {
            method: "GET",
            path: "/test.txt",
            query: "",
            headers: &headers,
            payload_hash: empty,
            amz_date: "20130524T000000Z",
            region: "us-east-1",
            service: "s3",
            access_key_id: "AKIAIOSFODNN7EXAMPLE",
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        });
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn amz_date_formats_utc() {
        assert_eq!(amz_date(1_369_353_600), "20130524T000000Z");
        assert_eq!(amz_date(951_782_400 + 3_661), "20000229T010101Z");
    }

    #[test]
    fn slug_is_key_safe() {
        assert_eq!(slug("VALORANT 2026-12-12 (3-14s)"), "valorant-2026-12-12-3-14s");
        assert_eq!(slug("ééé"), "clip");
    }
}
