//! The pure parts of serving a built-in file over HTTP.

/// Bytes carried by one response or one streaming callback. A message payload
/// is capped at 3 MiB; 2 MiB leaves room for headers and candid framing.
pub const SLICE_BYTES: u64 = 2 * 1024 * 1024;

/// A public built-in file never changes once finalized.
pub const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// A private file is re-encrypted in place when its readers change, so a cache
/// must check back rather than keep bytes the new key cannot open.
pub const REVALIDATE_CACHE_CONTROL: &str = "public, no-cache";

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
