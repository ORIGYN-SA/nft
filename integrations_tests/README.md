# Integration Tests

A comprehensive test suite for the ICRC7/ICRC37 implementation, ensuring reliability and correctness of the Core NFT and Storage Canisters.

## Overview

The integration tests provide complete coverage of the ICRC7/ICRC37 implementation, testing all aspects of NFT management and storage functionality. These tests are essential for ensuring the reliability and correctness of the implementation.

## Prerequisites

- Rust toolchain with the `wasm32-unknown-unknown` target
- `ic-wasm` and `candid-extractor` (used by `scripts/build.sh`)

The PocketIC server needs no setup. The `pocket-ic` crate downloads the exact
server version it requires into the system temp directory on first use. To use
a binary you already have, point `POCKET_IC_BIN` at it; a binary of any other
version is ignored and the right one is downloaded.

## Running Tests

From the repository root:

```bash
./scripts/run_integration_tests.sh
```

It builds the release wasms and the `inttest` build of core_nft that the tests
load, then runs the suite. Useful variants:

```bash
# Skip the wasm builds (CI does this; its build job already made them).
./scripts/run_integration_tests.sh --no-build

# Run a subset: arguments after `--` go to the test binary.
./scripts/run_integration_tests.sh --no-build -- test_icrc37

# Show canister logs (muted by default) and run one test at a time.
POCKET_IC_MUTE_SERVER= TEST_THREADS=1 ./scripts/run_integration_tests.sh --no-build -- test_icrc37
```

## Writing tests

Every `#[test]` starts its own PocketIC instance, and each instance compiles
the core_nft wasm from scratch, which costs a few seconds. Prefer adding
assertions to an existing test that already has the right setup over adding a
new test.

Setups in `core_suite/setup/mod.rs` install collections with built-in storage
(files kept in the collection's own stable memory). Use a `legacy_*` setup, or
`old_test_setup`, only when the test is about storage sub-canisters or about
collections created before built-in storage: each sub-canister a test spawns is
another wasm to compile.

## Common issues and solutions

1. **Test failures**
   - Rerun the failing test alone with canister logs shown (see above)
   - Check that `src/core_nft/wasm/core_nft_canister_inttest.wasm.gz` was
     rebuilt after your last change to the canister (`./scripts/build.sh --inttest`)

## Contributing

We welcome contributions to improve the test suite. Please:

1. Follow existing test patterns
2. Add comprehensive documentation
3. Ensure all tests pass
4. Submit pull requests with clear descriptions

## Resources

- [PocketIC Documentation](https://github.com/dfinity/pocket-ic)
- [Rust Testing Guide](https://doc.rust-lang.org/book/ch11-00-testing.html)
- [ICRC7 Standard](https://github.com/dfinity/ICRC-7) 