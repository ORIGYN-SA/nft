//! The pure parts of serving a built-in file over HTTP.

/// Bytes carried by one response or one streaming callback. A message payload
/// is capped at 3 MiB; 2 MiB leaves room for headers and candid framing.
pub const SLICE_BYTES: u64 = 2 * 1024 * 1024;

/// A public built-in file never changes once finalized.
pub const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// A private file is re-encrypted in place when its readers change, so a cache
/// must check back rather than keep bytes the new key cannot open.
pub const REVALIDATE_CACHE_CONTROL: &str = "public, no-cache";

/// The headers of a built-in file response: the set a storage canister sends
/// with its files, then `additional`.
///
/// It differs from the collection's own set in two places a page embedding
/// the file depends on. `media-src` lets audio and video load from blob and
/// data URLs, and `cross-origin-resource-policy: cross-origin` lets a page
/// that requires CORP, any cross-origin isolated app, embed the file.
pub fn file_headers(additional: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = [
        (
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        ),
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'self'; img-src 'self' data:; media-src 'self' blob: data:; form-action 'self'; object-src 'none'; frame-ancestors 'none'; upgrade-insecure-requests; block-all-mixed-content",
        ),
        ("referrer-policy", "no-referrer"),
        (
            "permissions-policy",
            "accelerometer=(),ambient-light-sensor=(),autoplay=(),battery=(),camera=(),display-capture=(),document-domain=(),encrypted-media=(),fullscreen=(),gamepad=(),geolocation=(),gyroscope=(),layout-animations=(self),legacy-image-formats=(self),magnetometer=(),microphone=(),midi=(),oversized-images=(self),payment=(),picture-in-picture=(),publickey-credentials-get=(),speaker-selection=(),sync-xhr=(self),unoptimized-images=(self),unsized-media=(self),usb=(),screen-wake-lock=(),web-share=(),xr-spatial-tracking=()",
        ),
        ("cross-origin-embedder-policy", "require-corp"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "cross-origin"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    headers.extend(additional);
    headers
}

/// Where the certified domain sends a request for a built-in file.
///
/// `rendered` is the URL `finalize_upload` handed out, kept when its host is
/// already raw. Otherwise (a `base_url` on the certified or a custom domain,
/// or the default test URL) it would send the browser straight back, so the
/// raw host follows the request's own: a local replica's `localhost` keeps
/// its port, and anything else goes to the mainnet raw domain. Test mode says
/// nothing about where a collection runs; staging is on mainnet.
pub fn raw_url(
    rendered: &str,
    request_host: Option<&str>,
    canister_id: &str,
    path: &str,
) -> String {
    if host_of(rendered).contains(".raw.") {
        return rendered.to_string();
    }
    let host = request_host.unwrap_or("").trim().to_ascii_lowercase();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (name, Some(port))
        }
        _ => (host.as_str(), None),
    };
    let local = name == "localhost" || name.ends_with(".localhost") || name == "127.0.0.1";
    match (local, port) {
        (true, Some(port)) => format!("http://{canister_id}.raw.localhost:{port}{path}"),
        (true, None) => format!("http://{canister_id}.raw.localhost{path}"),
        (false, _) => format!("https://{canister_id}.raw.icp0.io{path}"),
    }
}

/// The host part of a URL, or the whole string when it has no scheme.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

/// The first and last byte a `Range` header asks for, at most [SLICE_BYTES]
/// of them. `None` when the header cannot be honoured, and the whole file is
/// served instead.
///
/// One range only: `bytes=a-b`, the open `bytes=a-` and the suffix `bytes=-n`.
/// A client asking for more than one slice gets the first one and requests
/// the rest itself.
pub fn parse_range(range: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = range.trim().strip_prefix("bytes=")?;
    let (first, last) = spec.split_once('-')?;
    let (start, end) = if first.is_empty() {
        let suffix: u64 = last.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        (total - suffix.min(total), total - 1)
    } else {
        let start: u64 = first.trim().parse().ok()?;
        let end = if last.trim().is_empty() {
            total - 1
        } else {
            last.trim().parse::<u64>().ok()?.min(total - 1)
        };
        (start, end)
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end.min(start + SLICE_BYTES - 1)))
}

/// The content type of a file, from its extension.
pub fn content_type_for_path(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((_, ext)) = name.rsplit_once('.') else {
        return "application/octet-stream";
    };
    match ext.to_ascii_lowercase().as_str() {
        "mp4" => "video/mp4",
        "m4v" => "video/x-m4v",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "mkv" => "video/x-matroska",
        "3gp" => "video/3gpp",
        "3g2" => "video/3gpp2",
        "ts" => "video/mp2t",

        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",

        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",

        "pdf" => "application/pdf",
        "html" => "text/html",
        "css" => "text/css",
        "js" => "application/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" => "text/plain",
        "csv" => "text/csv",

        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "eot" => "application/vnd.ms-fontobject",
        "otf" => "font/otf",

        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn file_headers_let_other_origins_embed_media() {
        let headers = file_headers(vec![("content-type".to_string(), "video/mp4".to_string())]);
        assert_eq!(
            header(&headers, "cross-origin-resource-policy"),
            Some("cross-origin")
        );
        assert!(header(&headers, "content-security-policy")
            .unwrap()
            .contains("media-src 'self' blob: data:;"));
        assert_eq!(header(&headers, "content-type"), Some("video/mp4"));
        assert_eq!(headers.last().unwrap().0, "content-type");
    }

    #[test]
    fn a_rendered_raw_url_is_kept() {
        assert_eq!(
            raw_url(
                "https://x.raw.icp0.io/a.png",
                Some("x.icp0.io"),
                "x",
                "/a.png"
            ),
            "https://x.raw.icp0.io/a.png"
        );
    }

    #[test]
    fn a_mainnet_request_goes_to_the_mainnet_raw_domain() {
        for host in [
            Some("x.icp0.io"),
            Some("x.ic0.app"),
            Some("X.ICP0.IO:443"),
            None,
        ] {
            assert_eq!(
                raw_url("https://x.icp0.io/a.png", host, "x", "/a.png"),
                "https://x.raw.icp0.io/a.png",
                "{host:?}"
            );
        }
        // A test-mode collection on mainnet renders the local default URL.
        assert_eq!(
            raw_url(
                "http://x.localhost:4943/a.png",
                Some("x.icp0.io"),
                "x",
                "/a.png"
            ),
            "https://x.raw.icp0.io/a.png"
        );
    }

    #[test]
    fn a_local_request_stays_on_the_local_replica() {
        assert_eq!(
            raw_url(
                "http://x.localhost:4943/a.png",
                Some("x.localhost:4943"),
                "x",
                "/a.png"
            ),
            "http://x.raw.localhost:4943/a.png"
        );
        assert_eq!(
            raw_url(
                "http://x.localhost:4943/a.png",
                Some("localhost:8080"),
                "x",
                "/a.png"
            ),
            "http://x.raw.localhost:8080/a.png"
        );
        assert_eq!(
            raw_url(
                "http://x.localhost/a.png",
                Some("x.localhost"),
                "x",
                "/a.png"
            ),
            "http://x.raw.localhost/a.png"
        );
        assert_eq!(
            raw_url("test/a.png", Some("127.0.0.1:4943"), "x", "/a.png"),
            "http://x.raw.localhost:4943/a.png"
        );
    }

    #[test]
    fn a_closed_range_is_served_as_asked() {
        assert_eq!(parse_range("bytes=0-99", 1_000), Some((0, 99)));
        assert_eq!(parse_range("bytes=10-10", 1_000), Some((10, 10)));
        assert_eq!(parse_range(" bytes=5-9 ", 1_000), Some((5, 9)));
    }

    #[test]
    fn a_range_past_the_end_is_clamped_to_it() {
        assert_eq!(parse_range("bytes=900-5000", 1_000), Some((900, 999)));
    }

    #[test]
    fn an_open_range_runs_to_the_end_within_one_slice() {
        assert_eq!(parse_range("bytes=100-", 1_000), Some((100, 999)));
        let total = 10 * SLICE_BYTES;
        assert_eq!(parse_range("bytes=1-", total), Some((1, SLICE_BYTES)));
    }

    #[test]
    fn a_long_closed_range_is_cut_to_one_slice() {
        let total = 10 * SLICE_BYTES;
        assert_eq!(
            parse_range(&format!("bytes=0-{}", total - 1), total),
            Some((0, SLICE_BYTES - 1))
        );
    }

    #[test]
    fn a_suffix_range_is_the_last_bytes() {
        assert_eq!(parse_range("bytes=-100", 1_000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-5000", 1_000), Some((0, 999)));
        assert_eq!(parse_range("bytes=-0", 1_000), None);
    }

    #[test]
    fn ranges_that_cannot_be_served_are_ignored() {
        assert_eq!(parse_range("bytes=1000-", 1_000), None);
        assert_eq!(parse_range("bytes=9-3", 1_000), None);
        assert_eq!(parse_range("bytes=0-1,5-6", 1_000), None);
        assert_eq!(parse_range("items=0-1", 1_000), None);
        assert_eq!(parse_range("bytes=a-b", 1_000), None);
        assert_eq!(parse_range("bytes=0-", 0), None);
    }

    #[test]
    fn content_type_comes_from_the_extension() {
        assert_eq!(content_type_for_path("/img/photo.PNG"), "image/png");
        assert_eq!(content_type_for_path("12/report.pdf"), "application/pdf");
        assert_eq!(content_type_for_path("a.json"), "application/json");
        assert_eq!(content_type_for_path("clip.mp4"), "video/mp4");
        assert_eq!(
            content_type_for_path("p/0123abcd"),
            "application/octet-stream"
        );
        assert_eq!(
            content_type_for_path("dir.v2/file"),
            "application/octet-stream"
        );
        assert_eq!(
            content_type_for_path("archive.xyz"),
            "application/octet-stream"
        );
    }
}
