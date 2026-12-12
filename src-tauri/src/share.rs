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
    let result = match r2_check_room(&cfg, &file).await {
        Ok(()) => upload_r2(&app, &cfg, &file, &key).await,
        Err(e) => Err(e),
    };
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

/// A signed request to the R2 S3 endpoint. `key` "" addresses the bucket;
/// `query` must already be canonical (sorted, SigV4-encoded).
async fn r2_send(
    cfg: &R2Config,
    method: reqwest::Method,
    key: &str,
    query: &str,
    content_type: Option<&str>,
    payload_hash: &str,
    body: Option<(reqwest::Body, u64)>,
) -> Result<reqwest::Response, String> {
    let host = format!("{}.r2.cloudflarestorage.com", cfg.account_id);
    let path = if key.is_empty() { format!("/{}", cfg.bucket) } else { format!("/{}/{}", cfg.bucket, key) };
    let amz_date = amz_date(now_secs());
    let mut headers = vec![
        ("host".to_string(), host.clone()),
        ("x-amz-content-sha256".to_string(), payload_hash.to_string()),
        ("x-amz-date".to_string(), amz_date.clone()),
    ];
    if let Some(ct) = content_type {
        headers.push(("content-type".to_string(), ct.to_string()));
    }
    let auth = sigv4_authorization(&SigV4 {
        method: method.as_str(),
        path: &path,
        query,
        headers: &headers,
        payload_hash,
        amz_date: &amz_date,
        region: "auto",
        service: "s3",
        access_key_id: &cfg.access_key_id,
        secret: &cfg.secret,
    });
    let url = if query.is_empty() { format!("https://{host}{path}") } else { format!("https://{host}{path}?{query}") };
    let mut request = client()?
        .request(method, url)
        .header("x-amz-content-sha256", payload_hash)
        .header("x-amz-date", &amz_date)
        .header("authorization", auth);
    if let Some(ct) = content_type {
        request = request.header("content-type", ct);
    }
    if let Some((body, len)) = body {
        // S3 needs a length, not a chunked body.
        request = request.header("content-length", len).body(body);
    }
    request.send().await.map_err(|e| format!("Couldn't reach R2: {e}"))
}

/// What to fix for an R2 error status / S3 error code.
fn r2_error_hint(status: u16, code: &str) -> &'static str {
    match code {
        "InvalidAccessKeyId" => "The Access Key ID isn't valid. Copy it again from the R2 API token page.",
        "SignatureDoesNotMatch" => "The Secret Access Key doesn't match the Access Key ID. Copy both again from the same token.",
        "NoSuchBucket" => "No bucket with that name in this account. Check the Bucket field (exact name, lowercase).",
        "AccessDenied" | "Unauthorized" => {
            "The token can't use this bucket. Give it Object Read & Write and include this bucket."
        }
        _ => match status {
            401 | 403 => "Check the Access Key ID and Secret (token needs Object Read & Write on this bucket).",
            404 => "Check the Account ID and Bucket name.",
            _ => "Check the R2 settings in Settings → Storage.",
        },
    }
}

/// `(status, code, hint)` of a failed R2 response, logged.
async fn r2_failure(what: &str, response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let code = xml_tag(&body, "Code").unwrap_or("").to_string();
    crate::logs::line(&format!("R2 {what} refused ({status}) {code}: {}", body.chars().take(300).collect::<String>()));
    let code_part = if code.is_empty() { String::new() } else { format!(", {code}") };
    format!("R2 refused the {what} ({status}{code_part}). {}", r2_error_hint(status.as_u16(), &code))
}

fn xml_tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{name}>"))?;
    Some(&xml[start..start + end])
}

async fn upload_r2(app: &AppHandle, cfg: &R2Config, file: &std::path::Path, key: &str) -> Result<(), String> {
    use sha2::Digest;
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let payload_hash = hex::encode(sha2::Sha256::digest(&bytes));
    let body = progress_body(app, bytes);
    let response = r2_send(cfg, reqwest::Method::PUT, key, "", Some("video/mp4"), &payload_hash, Some(body)).await?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(r2_failure("upload", response).await)
    }
}

/// Hard cap on what ClipForge will store in the R2 bucket, kept under R2's
/// 10 GB free tier. Decimal bytes, the smaller reading of "GB".
const R2_CAP_BYTES: u64 = 9_500_000_000;

/// Refuse the upload if the bucket plus this file would pass `R2_CAP_BYTES`.
/// Fails closed: if the bucket can't be listed, nothing is uploaded.
async fn r2_check_room(cfg: &R2Config, file: &std::path::Path) -> Result<(), String> {
    let new_bytes = std::fs::metadata(file).map_err(|e| e.to_string())?.len();
    let used = r2_bucket_bytes(cfg)
        .await
        .map_err(|e| format!("{e} Nothing was uploaded (ClipForge checks the bucket size first)."))?;
    let gb = |b: u64| b as f64 / 1e9;
    crate::logs::line(&format!(
        "R2 bucket holds {:.2} GB; clip {:.1} MB; cap {:.1} GB",
        gb(used),
        new_bytes as f64 / 1e6,
        gb(R2_CAP_BYTES)
    ));
    if used.saturating_add(new_bytes) > R2_CAP_BYTES {
        return Err(format!(
            "R2 bucket is at {:.2} GB of ClipForge's {:.1} GB cap and this clip ({:.0} MB) would go over. \
             Delete old clips in the Cloudflare dashboard (or add a lifecycle rule) to free space.",
            gb(used),
            gb(R2_CAP_BYTES),
            new_bytes as f64 / 1e6
        ));
    }
    Ok(())
}

/// Total size of every object in the bucket (ListObjectsV2, paginated).
async fn r2_bucket_bytes(cfg: &R2Config) -> Result<u64, String> {
    let mut total = 0u64;
    let mut token: Option<String> = None;
    for _ in 0..10_000 {
        let query = match &token {
            Some(t) => format!("continuation-token={}&list-type=2", uri_encode(t)),
            None => "list-type=2".to_string(),
        };
        let response = r2_send(cfg, reqwest::Method::GET, "", &query, None, EMPTY_SHA256, None).await?;
        if !response.status().is_success() {
            return Err(r2_failure("bucket listing", response).await);
        }
        let body = response.text().await.unwrap_or_default();
        let (bytes, next) = parse_list_page(&body);
        total += bytes;
        match next {
            Some(t) => token = Some(t),
            None => return Ok(total),
        }
    }
    Err("R2 bucket listing didn't end.".into())
}

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Sum of `<Size>` in one ListObjectsV2 page, plus the continuation token
/// when the page is truncated.
fn parse_list_page(xml: &str) -> (u64, Option<String>) {
    let total = xml
        .split("<Size>")
        .skip(1)
        .filter_map(|r| r.split("</Size>").next()?.trim().parse::<u64>().ok())
        .sum();
    let truncated = xml_tag(xml, "IsTruncated").is_some_and(|v| v.trim() == "true");
    let next = if truncated {
        xml_tag(xml, "NextContinuationToken").map(|t| {
            t.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
        })
    } else {
        None
    };
    (total, next)
}

/// SigV4 URI encoding: unreserved characters kept, everything else %XX.
fn uri_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One line of a sharing health check.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct HealthItem {
    pub label: String,
    /// "ok", "warn", "fail" or "skip".
    pub status: &'static str,
    pub detail: String,
    /// What to do about it; empty when ok.
    pub fix: String,
}

fn item(label: &str, status: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> HealthItem {
    HealthItem { label: label.into(), status, detail: detail.into(), fix: fix.into() }
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Offline checks of the five R2 fields: catches the usual paste mistakes
/// (whole URLs, the S3 endpoint as public URL, truncated keys) before any
/// network call. Lengths that don't match today's R2 formats are warnings,
/// since the live checks are what decide.
fn r2_field_checks(cfg: &R2Config) -> Vec<HealthItem> {
    let mut out = Vec::new();
    let a = &cfg.account_id;
    out.push(if a.is_empty() {
        item("Account ID", "fail", "empty", "Copy the Account ID from the R2 overview page (right side).")
    } else if a.contains('.') || a.contains('/') {
        item("Account ID", "fail", "looks like a URL", "Paste only the 32-character id, e.g. the part before .r2.cloudflarestorage.com.")
    } else if !is_hex(a, 32) {
        item("Account ID", "warn", format!("{} characters, expected 32 hex", a.len()), "Check it was copied whole from the R2 overview page.")
    } else {
        item("Account ID", "ok", "format looks right", "")
    });
    let k = &cfg.access_key_id;
    out.push(if k.is_empty() {
        item("Access Key ID", "fail", "empty", "Create an R2 API token and copy its Access Key ID.")
    } else if k.len() != 32 {
        item("Access Key ID", "warn", format!("{} characters, expected 32", k.len()), "Copy the Access Key ID again (not the token value).")
    } else {
        item("Access Key ID", "ok", "format looks right", "")
    });
    let sec = &cfg.secret;
    out.push(if sec.is_empty() {
        item("Secret Access Key", "fail", "empty", "Copy the Secret Access Key shown once when the token is created.")
    } else if sec.len() != 64 {
        item("Secret Access Key", "warn", format!("{} characters, expected 64", sec.len()), "Copy the Secret Access Key again; if lost, create a new token.")
    } else {
        item("Secret Access Key", "ok", "format looks right", "")
    });
    let b = &cfg.bucket;
    let bucket_ok = (3..=63).contains(&b.len())
        && b.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !b.starts_with('-')
        && !b.ends_with('-');
    out.push(if b.is_empty() {
        item("Bucket", "fail", "empty", "Type the bucket's exact name, e.g. clips.")
    } else if !bucket_ok {
        item("Bucket", "fail", format!("\"{b}\" isn't a valid bucket name"), "Bucket names are 3-63 lowercase letters, digits and hyphens.")
    } else {
        item("Bucket", "ok", b.clone(), "")
    });
    let u = &cfg.public_url;
    out.push(if u.is_empty() {
        item("Public URL", "fail", "empty", "Bucket → Settings → Public Development URL → Enable, then paste the https://pub-….r2.dev URL.")
    } else if u.contains("r2.cloudflarestorage.com") {
        item("Public URL", "fail", "this is the private S3 API URL", "Use the Public Development URL (https://pub-….r2.dev) or a custom domain instead.")
    } else if !u.starts_with("https://") {
        item("Public URL", "fail", "must start with https://", "Paste the full https://pub-….r2.dev URL.")
    } else if u.trim_start_matches("https://").contains('/') {
        item("Public URL", "warn", "has a path after the domain", "Usually just https://pub-….r2.dev with nothing after it.")
    } else {
        item("Public URL", "ok", u.clone(), "")
    });
    out
}

/// Full R2 check with the given (possibly unsaved) values: field formats,
/// signed listing (keys, bucket, permission, space used), then write a tiny
/// file, read it through the public URL, and delete it.
#[tauri::command]
pub async fn test_r2(
    account_id: String,
    access_key_id: String,
    secret: String,
    bucket: String,
    public_url: String,
) -> Vec<HealthItem> {
    let cfg = R2Config {
        account_id: account_id.trim().to_string(),
        access_key_id: access_key_id.trim().to_string(),
        secret: secret.trim().to_string(),
        bucket: bucket.trim().to_string(),
        public_url: public_url.trim().trim_end_matches('/').to_string(),
    };
    let mut out = r2_field_checks(&cfg);
    let field_fail = out.iter().any(|i| i.status == "fail");
    let skip = |out: &mut Vec<HealthItem>, labels: &[&str], why: &str| {
        for l in labels {
            out.push(item(l, "skip", why, ""));
        }
    };
    const LIVE: [&str; 4] = ["Keys and bucket", "Upload", "Public link", "Cleanup"];
    if field_fail {
        skip(&mut out, &LIVE, "fix the fields above first");
        return out;
    }
    // 1. Signed listing: proves account, keys, bucket and read permission.
    match r2_bucket_bytes(&cfg).await {
        Ok(used) => {
            let pct = used as f64 * 100.0 / R2_CAP_BYTES as f64;
            let detail = format!("signed in · {:.2} GB of {:.1} GB cap used ({pct:.0}%)", used as f64 / 1e9, R2_CAP_BYTES as f64 / 1e9);
            out.push(if pct >= 90.0 {
                item(LIVE[0], "warn", detail, "Nearly full: delete old clips or add a lifecycle rule in the bucket settings.")
            } else {
                item(LIVE[0], "ok", detail, "")
            });
        }
        Err(e) => {
            out.push(item(LIVE[0], "fail", "R2 refused the credentials", e));
            skip(&mut out, &LIVE[1..], "needs working keys first");
            return out;
        }
    }
    // 2. Write a tiny object.
    use sha2::Digest;
    let key = format!("clipforge/.health-check-{}.txt", now_secs());
    let content = format!("ClipForge health check {}", now_secs());
    let hash = hex::encode(sha2::Sha256::digest(content.as_bytes()));
    let len = content.len() as u64;
    let put = r2_send(&cfg, reqwest::Method::PUT, &key, "", Some("text/plain"), &hash, Some((content.clone().into(), len))).await;
    match put {
        Ok(r) if r.status().is_success() => out.push(item(LIVE[1], "ok", "test file written", "")),
        Ok(r) => {
            let e = r2_failure("test upload", r).await;
            out.push(item(LIVE[1], "fail", "can list but not write", e));
            skip(&mut out, &LIVE[2..], "needs upload first");
            return out;
        }
        Err(e) => {
            out.push(item(LIVE[1], "fail", "upload failed", e));
            skip(&mut out, &LIVE[2..], "needs upload first");
            return out;
        }
    }
    // 3. Read it back through the public URL, as a viewer would.
    let public = format!("{}/{key}", cfg.public_url);
    let read = match client() {
        Ok(c) => c.get(&public).send().await.map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };
    match read {
        Ok(r) if r.status().is_success() => {
            let body = r.text().await.unwrap_or_default();
            out.push(if body == content {
                item(LIVE[2], "ok", "public link serves the file", "")
            } else {
                item(LIVE[2], "fail", "public URL serves something else", "The Public URL points at a different bucket. Copy it from this bucket's Settings.")
            });
        }
        Ok(r) => out.push(item(
            LIVE[2],
            "fail",
            format!("public URL answered {}", r.status()),
            "Bucket → Settings → Public Development URL must be Enabled, and the Public URL must be this bucket's. A new r2.dev URL can take a minute to start working.",
        )),
        Err(e) => out.push(item(LIVE[2], "fail", "public URL unreachable", format!("{e}. Check the Public URL."))),
    }
    // 4. Delete the test object.
    match r2_send(&cfg, reqwest::Method::DELETE, &key, "", None, EMPTY_SHA256, None).await {
        Ok(r) if r.status().is_success() => out.push(item(LIVE[3], "ok", "test file deleted", "")),
        Ok(r) => {
            let e = r2_failure("test cleanup", r).await;
            out.push(item(LIVE[3], "warn", format!("couldn't delete {key}"), e));
        }
        Err(e) => out.push(item(LIVE[3], "warn", format!("couldn't delete {key}"), e)),
    }
    crate::logs::line(&format!(
        "R2 health check: {}",
        out.iter().map(|i| format!("{}={}", i.label, i.status)).collect::<Vec<_>>().join(", ")
    ));
    out
}

/// Whether a catbox-style host takes uploads right now, without storing
/// anything: a file-less request is refused either way, but the wording
/// tells "uploads paused / invalid uploader" apart from "no file".
async fn probe_catbox_host(label: &str, endpoint: &str) -> HealthItem {
    let form = reqwest::multipart::Form::new().text("reqtype", "fileupload");
    let response = match client() {
        Ok(c) => c.post(endpoint).multipart(form).timeout(std::time::Duration::from_secs(20)).send().await,
        Err(e) => return item(label, "fail", e, ""),
    };
    match response {
        Ok(r) => {
            let status = r.status();
            let body = r.text().await.unwrap_or_default();
            catbox_probe_verdict(label, status.as_u16(), &body)
        }
        Err(e) => item(label, "fail", "unreachable", format!("{e}. Use R2 instead.")),
    }
}

fn catbox_probe_verdict(label: &str, status: u16, body: &str) -> HealthItem {
    // Without a file catbox answers "No files given" (412) when it's up,
    // while a host that refuses uploads says "Invalid uploader" first.
    let lower = body.to_lowercase();
    let why = body.trim().chars().take(80).collect::<String>();
    if lower.contains("invalid uploader") || lower.contains("paused") || status >= 500 {
        let why = if why.is_empty() { String::new() } else { format!(": {why}") };
        item(label, "fail", format!("refusing uploads ({status}{why})"), "Down on their side for everyone. Use R2 instead.")
    } else if lower.contains("no file") {
        item(label, "ok", "reachable (a real share is the final proof)", "")
    } else {
        item(label, "warn", format!("unexpected answer ({status}): {why}"), "May not accept uploads right now. R2 is the reliable option.")
    }
}

/// Every share target at once: the H.264 encoder shares use, R2 (when set
/// up), catbox and Litterbox.
#[tauri::command]
pub async fn share_health(app: AppHandle) -> Vec<HealthItem> {
    let mut out = Vec::new();
    let encoder = tauri::async_runtime::spawn_blocking(crate::clips::share_encoder).await.unwrap_or(None);
    out.push(match encoder.as_deref() {
        None => item("H.264 encoder", "fail", "ffmpeg is missing", "Install ffmpeg from the health panel above."),
        Some("libx264") => item("H.264 encoder", "warn", "libx264 (CPU, slower)", "No GPU H.264 encoder worked; check the GPU driver."),
        Some(e) => item("H.264 encoder", "ok", format!("{e} (GPU)"), ""),
    });
    let s = crate::clips::load_settings_inner(&app);
    let configured = [&s.r2_account_id, &s.r2_access_key_id, &s.r2_secret, &s.r2_bucket, &s.r2_public_url]
        .iter()
        .any(|v| !v.trim().is_empty());
    if configured {
        let r2 = test_r2(
            s.r2_account_id.clone(),
            s.r2_access_key_id.clone(),
            s.r2_secret.clone(),
            s.r2_bucket.clone(),
            s.r2_public_url.clone(),
        )
        .await;
        let worst = ["fail", "warn", "ok"].into_iter().find(|w| r2.iter().any(|i| i.status == *w)).unwrap_or("skip");
        let first_bad = r2.iter().find(|i| i.status == worst && worst != "ok");
        out.push(match first_bad {
            Some(bad) => item("Cloudflare R2", worst, format!("{}: {}", bad.label, bad.detail), bad.fix.clone()),
            None => item(
                "Cloudflare R2",
                "ok",
                r2.iter().find(|i| i.label == "Keys and bucket").map(|i| i.detail.clone()).unwrap_or_default(),
                "",
            ),
        });
    } else {
        out.push(item("Cloudflare R2", "skip", "not set up", "Recommended: set it up below (free, full quality, no expiry)."));
    }
    out.push(probe_catbox_host("catbox.moe", CATBOX_API).await);
    out.push(probe_catbox_host("Litterbox", LITTERBOX_API).await);
    out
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

    /// AWS's published S3 SigV4 "GET Bucket (List Objects)" example: signing
    /// with a query string, as the R2 size check does.
    #[test]
    fn sigv4_matches_aws_list_example() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let headers = vec![
            ("host".to_string(), "examplebucket.s3.amazonaws.com".to_string()),
            ("x-amz-content-sha256".to_string(), empty.to_string()),
            ("x-amz-date".to_string(), "20130524T000000Z".to_string()),
        ];
        let auth = sigv4_authorization(&SigV4 {
            method: "GET",
            path: "/",
            query: "max-keys=2&prefix=J",
            headers: &headers,
            payload_hash: empty,
            amz_date: "20130524T000000Z",
            region: "us-east-1",
            service: "s3",
            access_key_id: "AKIAIOSFODNN7EXAMPLE",
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        });
        assert!(auth.ends_with("Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"), "{auth}");
    }

    #[test]
    fn list_page_sums_sizes_and_follows_token() {
        let page = "<ListBucketResult><IsTruncated>true</IsTruncated>\
            <Contents><Key>a.mp4</Key><Size>1000</Size></Contents>\
            <Contents><Key>b.mp4</Key><Size>2500</Size></Contents>\
            <NextContinuationToken>ab+c/d=&amp;e</NextContinuationToken></ListBucketResult>";
        assert_eq!(parse_list_page(page), (3500, Some("ab+c/d=&e".to_string())));
        let last = "<ListBucketResult><IsTruncated>false</IsTruncated>\
            <Contents><Key>c.mp4</Key><Size>7</Size></Contents></ListBucketResult>";
        assert_eq!(parse_list_page(last), (7, None));
        assert_eq!(parse_list_page("<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>"), (0, None));
    }

    #[test]
    fn uri_encode_matches_sigv4() {
        assert_eq!(uri_encode("ab+c/d=e~_.-"), "ab%2Bc%2Fd%3De~_.-");
    }

    /// Live check against the user's real bucket, using the R2 values in
    /// settings.json (`R2_BUCKET` env overrides the bucket). Run by hand:
    /// `cargo test --lib r2_live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn r2_live_list() {
        let path = std::path::PathBuf::from(std::env::var("APPDATA").unwrap()).join("com.roche.clipforge/settings.json");
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let get = |k: &str| j[k].as_str().unwrap_or("").trim().to_string();
        let cfg = R2Config {
            account_id: get("r2_account_id"),
            access_key_id: get("r2_access_key_id"),
            secret: get("r2_secret"),
            bucket: std::env::var("R2_BUCKET").unwrap_or_else(|_| get("r2_bucket")),
            public_url: get("r2_public_url").trim_end_matches('/').to_string(),
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let items = rt.block_on(test_r2(cfg.account_id, cfg.access_key_id, cfg.secret, cfg.bucket, cfg.public_url));
        for i in &items {
            println!("{:<18} {:<5} {} {}", i.label, i.status, i.detail, i.fix);
        }
        assert!(items.iter().all(|i| i.status == "ok"));
    }

    fn cfg(account: &str, key: &str, secret: &str, bucket: &str, url: &str) -> R2Config {
        R2Config {
            account_id: account.into(),
            access_key_id: key.into(),
            secret: secret.into(),
            bucket: bucket.into(),
            public_url: url.into(),
        }
    }

    fn statuses(items: &[HealthItem]) -> Vec<&'static str> {
        items.iter().map(|i| i.status).collect()
    }

    #[test]
    fn r2_fields_good() {
        let c = cfg(&"a".repeat(32), &"b".repeat(32), &"c".repeat(64), "clips", "https://pub-123.r2.dev");
        assert_eq!(statuses(&r2_field_checks(&c)), ["ok"; 5]);
    }

    #[test]
    fn r2_fields_catch_paste_mistakes() {
        let c = cfg(
            "https://abf50359f567dd42987dd25393f927f0.r2.cloudflarestorage.com",
            "short",
            "",
            "My Clips",
            "https://abf.r2.cloudflarestorage.com/clips",
        );
        assert_eq!(statuses(&r2_field_checks(&c)), ["fail", "warn", "fail", "fail", "fail"]);
        let c = cfg(&"a".repeat(32), &"b".repeat(32), &"c".repeat(64), "", "pub-123.r2.dev");
        assert_eq!(statuses(&r2_field_checks(&c)), ["ok", "ok", "ok", "fail", "fail"]);
    }

    #[test]
    fn r2_hints_name_the_field() {
        assert!(r2_error_hint(403, "SignatureDoesNotMatch").contains("Secret"));
        assert!(r2_error_hint(404, "NoSuchBucket").contains("Bucket"));
        assert!(r2_error_hint(403, "").contains("Access Key"));
    }

    #[test]
    fn catbox_probe_reads_refusals() {
        // Real answers to a file-less probe, Dec 2026.
        assert_eq!(catbox_probe_verdict("x", 412, "Invalid uploader").status, "fail");
        assert_eq!(catbox_probe_verdict("x", 412, "No files given.").status, "ok");
        assert_eq!(catbox_probe_verdict("x", 200, "Uploads paused").status, "fail");
        assert_eq!(catbox_probe_verdict("x", 503, "").status, "fail");
        assert_eq!(catbox_probe_verdict("x", 418, "teapot").status, "warn");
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
