use bity_ic_canister_logger::LogEntry;
use bity_ic_storage_canister_api::queries::http_request::{
    CallbackFunc, HttpStreamingResponse, StreamingCallbackHttpResponse, StreamingCallbackToken,
    StreamingStrategy,
};
use bity_ic_storage_canister_api::types::storage::UploadState;
use candid::Principal;
use core_nft_common::types::http::{
    add_redirection, get_asset_headers, ASSET_ROUTER, HTTP_TREE, NO_CACHE_ASSET_CACHE_CONTROL,
};
use ic_cdk::api::data_certificate;
use ic_cdk::update;
use ic_cdk_macros::query;
use ic_http_certification::{
    utils::add_v2_certificate_header, DefaultCelBuilder, HttpCertification, HttpCertificationPath,
    HttpCertificationTreeEntry, HttpRequest, HttpResponse, HttpUpdateRequest, HttpUpdateResponse,
    StatusCode, CERTIFICATE_EXPRESSION_HEADER_NAME,
};
use serde_bytes::ByteBuf;

use crate::built_in_storage::serving::{
    content_type_for_path, file_headers, parse_range, IMMUTABLE_CACHE_CONTROL,
    REVALIDATE_CACHE_CONTROL, SLICE_BYTES,
};
use crate::built_in_storage::{with_chunks, FileKind};
use crate::state::{mutate_state, read_state, RuntimeState};
use crate::utils::{normalize_media_path, render_media_url_from_state};

/// Returns the streaming response type for every path: the certification
/// crate's response has no `streaming_strategy`, and built-in files larger
/// than one message need it.
#[query(hidden = true)]
fn http_request(req: HttpRequest<'static>) -> HttpStreamingResponse {
    let path = req.get_path().expect("Failed to parse request path");

    match path.as_str() {
        "/logs" => serve_logs(bity_ic_canister_logger::export_logs()).into(),
        "/traces" => serve_logs(bity_ic_canister_logger::export_traces()).into(),
        "/metrics" => serve_metrics().into(),
        _ => serve_media(&req, &path),
    }
}

/// Answers a request for a stored file.
///
/// A file in the built-in store is looked up first and never goes through the
/// asset router: on the raw domain its bytes are served from stable memory,
/// and on the certified domain the update call redirects to the raw domain.
///
/// Any other file lives in a storage sub-canister, and a request is answered
/// with a redirect to the one holding it. Normally that redirect is already
/// certified in the asset router, registered by `finalize_upload`. When it is
/// not, the canister still knows where the file is from its own bookkeeping,
/// so the path is resolved rather than failed.
fn serve_media(req: &HttpRequest, path: &str) -> HttpStreamingResponse {
    let raw = is_raw_request(req);

    if read_state(|state| state.data.built_in_store.holds(path)) {
        return if raw {
            serve_built_in_file(req, path)
        } else {
            // An uncertified redirect from a query is rejected on the
            // certified domain; the update call's answer is trusted.
            upgrade_to_update_call()
        };
    }

    if let Some(response) = serve_asset(req) {
        return response.into();
    }

    if raw {
        // Nothing is certification-verified on the raw domain, so a redirect
        // built here is served as-is.
        match read_state(|state| resolve_media_url(state, path)) {
            Some(url) => redirect_to(url).into(),
            None => not_found().into(),
        }
    } else {
        // On the certified domain an uncertified response is rejected by the
        // boundary node, and that includes a 404. Hand the request to the
        // update call, whose response goes through consensus and is trusted.
        upgrade_to_update_call()
    }
}

fn upgrade_to_update_call() -> HttpStreamingResponse {
    HttpResponse::builder().with_upgrade(true).build().into()
}

/// Serves a built-in file from stable memory, the way a storage canister
/// serves its files: one slice per response, the streaming callback for the
/// rest, and a single `Range` per request.
///
/// No `content-length` on a full response: the HTTP gateway assembles a
/// streamed body from the callbacks and works the length out itself.
fn serve_built_in_file(req: &HttpRequest, path: &str) -> HttpStreamingResponse {
    let Some((total, kind)) = read_state(|state| state.data.built_in_store.file_info(path)) else {
        return not_found().into();
    };
    let content_type = content_type_for_path(path);
    let cache_control = match kind {
        FileKind::Public => IMMUTABLE_CACHE_CONTROL,
        FileKind::Private => REVALIDATE_CACHE_CONTROL,
    };
    let mut headers = file_headers(vec![
        ("content-type".to_string(), content_type.to_string()),
        ("cache-control".to_string(), cache_control.to_string()),
        ("accept-ranges".to_string(), "bytes".to_string()),
    ]);

    let range = req
        .headers()
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("range"))
        .and_then(|(_, value)| parse_range(value, total));

    if let Some((start, end)) = range {
        let Some(body) = read_built_in(path, start, end - start + 1) else {
            return not_found().into();
        };
        headers.push((
            "content-range".to_string(),
            format!("bytes {}-{}/{}", start, end, total),
        ));
        headers.push(("content-length".to_string(), body.len().to_string()));
        return HttpStreamingResponse {
            status_code: StatusCode::PARTIAL_CONTENT.as_u16(),
            headers,
            body: ByteBuf::from(body),
            upgrade: None,
            streaming_strategy: None,
        };
    }

    let Some(body) = read_built_in(path, 0, SLICE_BYTES) else {
        return not_found().into();
    };
    let streaming_strategy = ((body.len() as u64) < total).then(|| StreamingStrategy::Callback {
        callback: CallbackFunc::new(
            ic_cdk::api::canister_self(),
            "http_request_streaming_callback".to_string(),
        ),
        token: StreamingCallbackToken {
            path: path.to_string(),
            index: body.len() as u64,
            content_type: content_type.to_string(),
            total_length: total,
        },
    });

    HttpStreamingResponse {
        status_code: StatusCode::OK.as_u16(),
        headers,
        body: ByteBuf::from(body),
        upgrade: None,
        streaming_strategy,
    }
}

fn read_built_in(path: &str, offset: u64, len: u64) -> Option<Vec<u8>> {
    read_state(|state| {
        with_chunks(|chunks| state.data.built_in_store.read(chunks, path, offset, len))
    })
}

/// Hands the HTTP gateway the next slice of a built-in file it is streaming.
#[query(hidden = true)]
fn http_request_streaming_callback(token: StreamingCallbackToken) -> StreamingCallbackHttpResponse {
    let end_of_stream = StreamingCallbackHttpResponse {
        body: ByteBuf::new(),
        token: None,
    };

    // An empty slice means the offset is at or past the end. Handing a token
    // back then would make the gateway call forever.
    let body = match read_built_in(&token.path, token.index, SLICE_BYTES) {
        Some(body) if !body.is_empty() => body,
        _ => return end_of_stream,
    };

    let next_index = token.index.saturating_add(body.len() as u64);
    let next_token = (next_index < token.total_length).then(|| StreamingCallbackToken {
        index: next_index,
        ..token
    });

    StreamingCallbackHttpResponse {
        body: ByteBuf::from(body),
        token: next_token,
    }
}

/// Resolves and certifies a media path that was missing from the asset router.
///
/// Registering the redirect here is what makes the miss self-healing: the next
/// request for the same path is served straight from the router, and persisting
/// it in `media_redirections` means it also survives the next upgrade, since
/// `post_upgrade` rebuilds the router from that map.
#[update(hidden = true)]
async fn http_request_update(req: HttpUpdateRequest<'static>) -> HttpUpdateResponse<'static> {
    let path = req.get_path().expect("Failed to parse request path");

    // A built-in file is served on the raw domain, never through the router.
    // Registering its redirect would put a self-redirect in the router and in
    // `media_redirections`, which survives upgrades.
    if let Some(url) = read_state(|state| built_in_raw_url(state, &path)) {
        return HttpUpdateResponse::from(redirect_to(url));
    }

    let Some(url) = read_state(|state| resolve_media_url(state, &path)) else {
        return HttpUpdateResponse::from(not_found());
    };

    let key = normalize_media_path(&path);
    add_redirection(key.clone(), url.clone());
    mutate_state(|state| {
        state.data.media_redirections.insert(key, url.clone());
    });

    HttpUpdateResponse::from(redirect_to(url))
}

/// The raw-domain URL of a built-in file, or `None` if the store does not
/// hold the path.
///
/// It is the URL `finalize_upload` handed out when that one is on a raw
/// domain. A `base_url` on the certified domain, or the default local test
/// URL, would send the browser straight back here, so those fall back to the
/// collection's own raw host.
fn built_in_raw_url(state: &RuntimeState, path: &str) -> Option<String> {
    if !state.data.built_in_store.holds(path) {
        return None;
    }
    let this = ic_cdk::api::canister_self();
    let path = normalize_media_path(path);
    let rendered = render_media_url_from_state(state, this, &path);
    if host_of(&rendered).contains(".raw.") {
        return Some(rendered);
    }
    Some(if state.env.is_test_mode() {
        format!("http://{}.raw.localhost:4943{}", this, path)
    } else {
        format!("https://{}.raw.icp0.io{}", this, path)
    })
}

/// The host part of a URL, or the whole string when it has no scheme.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

/// Where a stored file is served from, or `None` if this collection does not
/// know the path.
fn resolve_media_url(state: &RuntimeState, path: &str) -> Option<String> {
    let slashed = normalize_media_path(path);
    let bare = path.trim_start_matches('/').to_string();

    // An already-rendered target wins: it is exactly what finalize_upload
    // handed out, so a stale base_url template cannot make it drift.
    if let Some(url) = state
        .data
        .media_redirections
        .get(&slashed)
        .or_else(|| state.data.media_redirections.get(&bare))
    {
        return Some(url.clone());
    }

    let storage_canister_id = resolve_storage_canister(state, &slashed, &bare)?;
    Some(render_media_url_from_state(
        state,
        storage_canister_id,
        &slashed,
    ))
}

/// Finds the storage sub-canister holding `path`.
///
/// Paths are looked up both with and without their leading slash: the router
/// and `media_redirections` are keyed leading-slashed, but the content
/// bookkeeping is keyed by the upload's original `file_path`, which may not be.
fn resolve_storage_canister(state: &RuntimeState, slashed: &str, bare: &str) -> Option<Principal> {
    // An entry naming this collection is a built-in upload. It is served by
    // the store or not at all; a redirect to ourselves would loop.
    let this = ic_cdk::api::canister_self();
    let found = find_storage_canister(state, slashed, bare);
    found.filter(|canister| *canister != this)
}

fn find_storage_canister(state: &RuntimeState, slashed: &str, bare: &str) -> Option<Principal> {
    for key in [slashed, bare] {
        if let Some(entry) = state
            .data
            .public_content_system
            .get_public_file_by_path(key)
        {
            if entry.state == UploadState::Finalized {
                return Some(entry.storage_canister_id);
            }
        }
    }

    // Uploads from before the content system existed.
    for key in [slashed, bare] {
        if let Some(data) = state.internal_filestorage.get(key) {
            if data.state == UploadState::Finalized {
                return Some(data.canister);
            }
        }
    }

    let matches = |candidate: &str| candidate == slashed || candidate == bare;

    for record in state.data.private_content_system.nft_private.values() {
        for entry in record.entries.values() {
            if matches(&entry.storage_path) {
                return Some(entry.storage_canister_id);
            }
        }
    }
    for entry in state.data.private_content_system.temp_file_cache.values() {
        if matches(&entry.storage_path) {
            return Some(entry.storage_canister_id);
        }
    }

    None
}

fn is_raw_request(req: &HttpRequest) -> bool {
    req.headers()
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("host") && v.contains(".raw."))
}

fn redirect_to(url: String) -> HttpResponse<'static> {
    HttpResponse::temporary_redirect(
        url,
        get_asset_headers(vec![
            (
                "cache-control".to_string(),
                NO_CACHE_ASSET_CACHE_CONTROL.to_string(),
            ),
            ("content-type".to_string(), "text/plain".to_string()),
        ]),
    )
    .build()
}

fn not_found() -> HttpResponse<'static> {
    HttpResponse::builder()
        .with_status_code(StatusCode::NOT_FOUND)
        .build()
}

fn serve_logs(logs: Vec<LogEntry>) -> HttpResponse<'static> {
    ASSET_ROUTER.with_borrow(|_| {
        let body = serde_json::to_vec(&logs).expect("Failed to serialize metrics");
        let headers = get_asset_headers(vec![
            (
                CERTIFICATE_EXPRESSION_HEADER_NAME.to_string(),
                DefaultCelBuilder::skip_certification().to_string(),
            ),
            ("content-type".to_string(), "application/json".to_string()),
            (
                "cache-control".to_string(),
                NO_CACHE_ASSET_CACHE_CONTROL.to_string(),
            ),
        ]);
        let mut response = HttpResponse::builder()
            .with_status_code(StatusCode::OK)
            .with_body(body)
            .with_headers(headers)
            .build();

        HTTP_TREE.with(|tree| {
            let tree = tree.borrow();

            let metrics_tree_path = HttpCertificationPath::exact("/metrics");
            let metrics_certification = HttpCertification::skip();
            let metrics_tree_entry =
                HttpCertificationTreeEntry::new(&metrics_tree_path, metrics_certification);
            add_v2_certificate_header(
                &data_certificate().expect("No data certificate available"),
                &mut response,
                &tree.witness(&metrics_tree_entry, "/metrics").unwrap(),
                &metrics_tree_path.to_expr_path(),
            );

            response
        })
    })
}

fn serve_metrics() -> HttpResponse<'static> {
    ASSET_ROUTER.with_borrow(|_| {
        let metrics = read_state(|state| state.metrics());
        let body = serde_json::to_vec(&metrics).expect("Failed to serialize metrics");
        let headers = get_asset_headers(vec![
            (
                CERTIFICATE_EXPRESSION_HEADER_NAME.to_string(),
                DefaultCelBuilder::skip_certification().to_string(),
            ),
            ("content-type".to_string(), "application/json".to_string()),
            (
                "cache-control".to_string(),
                NO_CACHE_ASSET_CACHE_CONTROL.to_string(),
            ),
        ]);
        let mut response = HttpResponse::builder()
            .with_status_code(StatusCode::OK)
            .with_body(body)
            .with_headers(headers)
            .build();

        HTTP_TREE.with(|tree| {
            let tree = tree.borrow();

            let metrics_tree_path = HttpCertificationPath::exact("/metrics");
            let metrics_certification = HttpCertification::skip();
            let metrics_tree_entry =
                HttpCertificationTreeEntry::new(&metrics_tree_path, metrics_certification);
            add_v2_certificate_header(
                &data_certificate().expect("No data certificate available"),
                &mut response,
                &tree.witness(&metrics_tree_entry, "/metrics").unwrap(),
                &metrics_tree_path.to_expr_path(),
            );

            response
        })
    })
}

/// Serves a redirect already certified in the asset router.
///
/// Returns `None` on a miss rather than trapping. A trap surfaces as a 503,
/// which is indistinguishable from the canister being down and leaves the
/// caller no way to tell an unknown path from an outage.
fn serve_asset(req: &HttpRequest) -> Option<HttpResponse<'static>> {
    ASSET_ROUTER.with_borrow(|asset_router| {
        let data_cert = data_certificate().expect("No data certificate available");
        asset_router.serve_asset(&data_cert, req).ok()
    })
}
