use crate::client::core_nft::mint;
use crate::client::storage::{finalize_upload, init_upload, store_chunk};
use crate::core_suite::setup::setup::MINUTE_IN_MS;

use bity_ic_storage_canister_api::{finalize_upload, init_upload, store_chunk};
use bity_ic_types::Cycles;
use bytes::Bytes;
use candid::{Nat, Principal};
use core_nft_common::types::management::mint::{
    Args as MintArgs, MintRequest, Response as MintResponse,
};
use http::Request;
use http_body_util::BodyExt;
use ic_agent::Agent;
use ic_http_gateway::{HttpGatewayClient, HttpGatewayRequestArgs};
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::{PocketIc, PocketIcBuilder};
use rand::{rng, RngCore};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;
use tempfile::NamedTempFile;
use url::Url;

pub fn random_principal() -> Principal {
    let mut bytes = [0u8; 29];
    rng().fill_bytes(&mut bytes);
    Principal::from_slice(&bytes)
}

pub fn tick_n_blocks(pic: &PocketIc, times: u32) {
    for _ in 0..times {
        pic.tick();
    }
}

pub fn mint_nft(
    pic: &mut PocketIc,
    owner: Account,
    controller: Principal,
    collection_canister_id: Principal,
    metadata: Vec<(String, ICRC3Value)>,
) -> MintResponse {
    let mint_args: MintArgs = MintArgs {
        mint_requests: vec![MintRequest {
            token_owner: owner,
            memo: Some(serde_bytes::ByteBuf::from("memo")),
            metadata,
            private_content: None,
            public_content: None,
        }],
    };

    let mint_call = mint(pic, controller, collection_canister_id, &mint_args);

    pic.tick();
    pic.advance_time(Duration::from_millis(MINUTE_IN_MS * 30));

    return mint_call;
}

pub fn upload_file(
    pic: &mut PocketIc,
    controller: Principal,
    storage_canister_id: Principal,
    file_path: &str,
    upload_path: &str,
) -> Result<Vec<u8>, String> {
    let file_path = Path::new(file_path);
    let mut file = File::open(&file_path).map_err(|e| format!("Failed to open file: {:?}", e))?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)
        .map_err(|e| format!("Failed to read file: {:?}", e))?;

    upload_bytes(pic, controller, storage_canister_id, &buffer, upload_path)?;

    Ok(buffer)
}

/// Uploads bytes already held in memory through the same init / chunk / finalize
/// sequence as [`upload_file`], without staging a file on disk first.
///
/// The tests that have to fill a storage canister up to its capacity ceiling move
/// hundreds of megabytes. Writing that into the working tree and reading it back
/// leaves large artifacts behind whenever a test fails part way through, which is
/// how `temp_20mb.bin` and friends kept turning up as untracked files.
pub fn upload_bytes(
    pic: &mut PocketIc,
    controller: Principal,
    storage_canister_id: Principal,
    buffer: &[u8],
    upload_path: &str,
) -> Result<(), String> {
    let file_size = buffer.len() as u64;

    // Calculate SHA-256 hash
    let mut hasher = Sha256::new();
    hasher.update(&buffer);
    let file_hash = hasher.finalize();

    let init_upload_resp = init_upload(
        pic,
        controller,
        storage_canister_id,
        &(init_upload::Args {
            file_path: upload_path.to_string(),
            file_hash: Some(format!("{:x}", file_hash)),
            file_size,
            chunk_size: None,
        }),
    )
    .map_err(|e| format!("init_upload error: {:?}", e))?;

    println!("init_upload_resp: {:?}", init_upload_resp);

    let mut offset = 0;
    let chunk_size = 1024 * 1024;
    let mut chunk_index = 0;

    while offset < buffer.len() {
        let chunk = &buffer[offset..(offset + (chunk_size as usize)).min(buffer.len())];
        // Deliberately not logged: a fill-to-capacity upload is hundreds of
        // chunks, and one line each buries everything else in the test output.
        store_chunk(
            pic,
            controller,
            storage_canister_id,
            &(store_chunk::Args {
                file_path: upload_path.to_string(),
                chunk_id: Nat::from(chunk_index as u64),
                chunk_data: chunk.to_vec(),
            }),
        )
        .map_err(|e| format!("store_chunk error: {:?}", e))?;

        offset += chunk_size as usize;
        chunk_index += 1;
    }

    let finalize_upload_resp = finalize_upload(
        pic,
        controller,
        storage_canister_id,
        &(finalize_upload::Args {
            file_path: upload_path.to_string(),
        }),
    )
    .map_err(|e| format!("finalize_upload error: {:?}", e))?;

    println!("finalize_upload_resp: {:?}", finalize_upload_resp);

    Ok(())
}

pub fn upload_metadata(
    pic: &mut PocketIc,
    controller: Principal,
    storage_canister_id: Principal,
    metadata: serde_json::Value,
) -> Result<Url, String> {
    println!("metadata: {:?}", metadata);
    let metadata_json_str = serde_json::to_string_pretty(&metadata).unwrap();

    let mut temp_file = NamedTempFile::new().expect("Failed to create temp file");
    write!(temp_file, "{}", metadata_json_str).expect("Failed to write to temp file");

    println!("metadata_json_str: {}", metadata_json_str);

    let mut hasher = Sha256::new();
    hasher.update(metadata_json_str.as_bytes());
    let file_hash = hasher.finalize();
    let hash_string = format!("{:x}", file_hash);

    let upload_path = format!("{}.json", hash_string);

    upload_file(
        pic,
        controller,
        storage_canister_id,
        temp_file.path().to_str().unwrap(),
        &upload_path,
    )
    .map_err(|e| format!("upload_file error: {:?}", e))?;

    Ok(Url::parse(&format!(
        "https://{}.localhost:4943/{}",
        storage_canister_id, upload_path
    ))
    .unwrap())
}

pub const T: Cycles = 1_000_000_000_000;

/// Capacity ceiling of a storage sub-canister created in test mode.
///
/// Mirrors `max_storage_size_for(true)` in the storage canister
/// (`canister/src/lifecycle/mod.rs`), which is compiled into the wasm the tests
/// install and is not settable through the init args. The collection's own
/// `max_canister_storage_threshold` init arg is stored in state but never read
/// by `StorageSubCanisterManager::init_upload`, so it cannot be used to lower
/// this for a test.
pub const TEST_MODE_STORAGE_CEILING_BYTES: u128 = 500 * 1024 * 1024;

/// Bytes a storage sub-canister will still accept.
///
/// The canister rejects an `init_upload` whose declared size exceeds
/// `ceiling - stable_size()`, and stable memory only ever grows, so this is what
/// the splitting decision actually turns on. Reading it back rather than
/// hardcoding it keeps the tests honest about a canister that has already been
/// written to, and about any change to the wasm's pre-allocated pages.
pub fn free_storage_bytes(
    pic: &PocketIc,
    controller: Principal,
    storage_canister_id: Principal,
) -> u128 {
    let used = crate::client::storage::get_storage_size(pic, controller, storage_canister_id, &());
    TEST_MODE_STORAGE_CEILING_BYTES.saturating_sub(used)
}

/// Resolves the storage sub-canister holding `upload_path` by asking the
/// collection directly.
///
/// The collection holds no file bytes and answers a media path with a 307 to the
/// sub-canister that does. Reading that through a plain query call rather than
/// `auto_progress()` plus an HTTP gateway keeps the instance on its deterministic
/// tick loop, which matters for a test that has to make hundreds of update calls
/// in a loop and check where each one landed.
pub fn storage_canister_for_path(
    pic: &PocketIc,
    controller: Principal,
    collection_canister_id: Principal,
    upload_path: &str,
) -> Principal {
    let request = bity_ic_storage_canister_api::queries::http_request::Args::get(upload_path)
        .with_certificate_version(2)
        .build();

    let response =
        crate::client::storage::http_request(pic, controller, collection_canister_id, &request);

    assert_eq!(
        response.status_code, 307,
        "{} must redirect to the storage canister holding it, got {}",
        upload_path, response.status_code
    );

    let location = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("location"))
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| panic!("redirect for {} carried no location header", upload_path));

    Principal::from_str(
        location
            .split('.')
            .next()
            .unwrap()
            .replace("http://", "")
            .replace("https://", "")
            .as_str(),
    )
    .unwrap_or_else(|e| panic!("location {location} is not a canister url: {e}"))
}

/// A fresh PocketIC instance with the only two subnets the canisters need, its
/// clock already pinned to wall time (see [`pin_clock_to_wall_time`]).
///
/// The fiduciary subnet holds the threshold keys, `dfx_test_key` among them, that
/// the vetKD calls of the private-content flow sign with. The application subnet
/// is where every canister created without an explicit id lands: the collection,
/// the index, and the storage sub-canisters a collection spawns. core_nft calls
/// nothing on the NNS, so no NNS, SNS or system subnet is built: each extra subnet
/// costs every test memory, setup time and work on every `tick()`.
pub fn new_pocket_ic() -> PocketIc {
    let pic = PocketIcBuilder::new()
        .with_fiduciary_subnet()
        .with_application_subnet()
        .build();
    pin_clock_to_wall_time(&pic);
    pic
}

/// Moves a fresh PocketIC instance from its 2021 genesis clock up to (roughly)
/// wall time, before any canister exists.
///
/// `auto_progress()` hands the instance to a real-time ticker, which snaps the
/// clock to the host date. A canister created while the instance still sat in
/// 2021 is then charged for every year in between in a single round, and a
/// test-mode storage canister holds 0.5 T (`INITIAL_CYCLES_BALANCE_TEST_MODE`),
/// which does not survive that. It drains to zero, the IC uninstalls it, and the
/// next call against it comes back rejected rather than answered.
///
/// The instance is left a day behind wall time rather than exactly on it: setup
/// goes on to call `advance_time` twice (10 min, then 30 min) and `auto_progress`
/// only moves the clock forward, so the instance has to stay behind the host for
/// the snap to be monotonic. A day of retroactive storage cost is about 1.3 B
/// cycles, roughly 0.26% of the endowment.
pub fn pin_clock_to_wall_time(pic: &PocketIc) {
    let one_day_ago = std::time::SystemTime::now() - Duration::from_secs(24 * 60 * 60);
    pic.set_time(pocket_ic::Time::from(one_day_ago));
}

// Helper function to setup HTTP client
pub fn setup_http_client(pic: &mut PocketIc) -> (tokio::runtime::Runtime, HttpGatewayClient) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let url = pic.auto_progress();
    println!("url: {:?}", url);

    let agent = Agent::builder().with_url(url).build().unwrap();
    rt.block_on(async {
        agent.fetch_root_key().await.unwrap();
    });
    let http_gateway = HttpGatewayClient::builder()
        .with_agent(agent)
        .build()
        .unwrap();

    (rt, http_gateway)
}

// Helper function to extract file path from metadata URL
pub fn extract_metadata_file_path(metadata_url: &Url) -> String {
    let metadata_file_path = metadata_url
        .to_string()
        .split("://")
        .nth(1)
        .unwrap_or(&metadata_url.to_string())
        .split('/')
        .skip(1)
        .collect::<Vec<&str>>()
        .join("/");
    format!("/{}", metadata_file_path)
}

/// GETs a canister path the way a browser reaches the raw domain in production.
///
/// Two things the gateway test client does not do on its own and the real
/// boundary node does: it derives no `host` header from the request uri, so the
/// canister cannot tell a raw request from a certified one, and it always
/// verifies certification, which the raw domain never does. Storage canisters
/// only serve file bytes on raw, so a redirect has to be followed this way.
///
/// `target` may be a bare path or a full url such as a `location` header.
pub fn raw_get(
    rt: &tokio::runtime::Runtime,
    http_gateway: &HttpGatewayClient,
    canister_id: Principal,
    target: &str,
) -> ic_http_gateway::HttpGatewayResponse {
    let path = match target.find("://") {
        Some(i) => match target[i + 3..].find('/') {
            Some(j) => &target[i + 3 + j..],
            None => "/",
        },
        None => target,
    }
    .to_string();

    rt.block_on(async {
        let mut request = http_gateway.request(HttpGatewayRequestArgs {
            canister_id,
            canister_request: Request::builder()
                .uri(path.as_str())
                .header("host", format!("{}.raw.icp0.io", canister_id.to_text()))
                .body(Bytes::new())
                .unwrap(),
        });
        request.unsafe_set_skip_verification(true);
        request.send().await
    })
}

/// The canister a redirect `location` points at: the first label of its host,
/// whichever scheme it carries. A storage canister's redirect follows the
/// collection's test mode, the built-in store's follows the request's host, so
/// the scheme says nothing about which canister answered.
pub fn canister_of_url(url: &str) -> Principal {
    let host = url.split("://").last().unwrap_or(url);
    let label = host.split(['.', '/', ':']).next().unwrap_or(host);
    Principal::from_str(label).unwrap_or_else(|e| panic!("{url} names no canister: {e}"))
}

// Helper function to fetch JSON metadata via HTTP with redirections
pub fn fetch_metadata_json(
    rt: &tokio::runtime::Runtime,
    http_gateway: &HttpGatewayClient,
    collection_canister_id: Principal,
    metadata_file_path: &str,
    _test_mode: bool,
) -> serde_json::Value {
    println!("metadata_file_path : {}", metadata_file_path);

    let response = rt.block_on(async {
        http_gateway
            .request(HttpGatewayRequestArgs {
                canister_id: collection_canister_id.clone(),
                canister_request: Request::builder()
                    .uri(metadata_file_path)
                    .body(Bytes::new())
                    .unwrap(),
            })
            .send()
            .await
    });

    assert_eq!(
        response.canister_response.status(),
        307,
        "should return a redirection"
    );

    if let Some(location) = response.canister_response.headers().get("location") {
        let location_str = location.to_str().unwrap();

        println!("Redirection to: {}", location_str);

        let canister_id = canister_of_url(location_str);

        println!("Canister_id: {}", canister_id);

        let redirected_response = raw_get(rt, http_gateway, canister_id, location_str);

        println!(
            "Status of the first redirection: {}",
            redirected_response.canister_response.status()
        );

        if redirected_response.canister_response.status() == 307 {
            if let Some(location_bis) = redirected_response
                .canister_response
                .headers()
                .get("location")
            {
                let location_str = location_bis.to_str().unwrap();
                println!("Second redirection to: {}", location_str);

                let canister_id = canister_of_url(location_str);

                let second_redirected_response =
                    raw_get(rt, http_gateway, canister_id, location_str);

                assert_eq!(
                    second_redirected_response.canister_response.status(),
                    200,
                    "should retrieve the file with success"
                );

                return rt.block_on(async {
                    let body = second_redirected_response
                        .canister_response
                        .into_body()
                        .collect()
                        .await
                        .unwrap()
                        .to_bytes()
                        .to_vec();

                    let json_content =
                        String::from_utf8(body).expect("The content should be valid JSON");
                    println!("Retrieved JSON content: {}", json_content);

                    serde_json::from_str(&json_content).expect("The JSON should be parsable")
                });
            }
        } else if redirected_response.canister_response.status() == 200 {
            return rt.block_on(async {
                let body = redirected_response
                    .canister_response
                    .into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec();

                let json_content =
                    String::from_utf8(body).expect("The content should be valid JSON");
                println!("Retrieved JSON content: {}", json_content);

                serde_json::from_str(&json_content).expect("The JSON should be parsable")
            });
        } else {
            panic!(
                "Unexpected status: {}",
                redirected_response.canister_response.status()
            );
        }
    }

    panic!("No location header found in redirection response");
}

pub fn create_default_metadata() -> Vec<(String, ICRC3Value)> {
    vec![
        ("name".to_string(), ICRC3Value::Text("test".to_string())),
        (
            "description".to_string(),
            ICRC3Value::Text("test".to_string()),
        ),
        ("test".to_string(), ICRC3Value::Text("test".to_string())),
    ]
}

pub fn create_default_icrc97_metadata(url: Url) -> Vec<(String, ICRC3Value)> {
    vec![(
        "icrc97:metadata".to_string(),
        ICRC3Value::Array(vec![ICRC3Value::Text(url.to_string())]),
    )]
}
