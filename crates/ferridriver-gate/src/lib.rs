//! Gate orchestration library hooks for `ferridriver`, including first-class
//! `ferrimock-verify` pre-flight mock suite proofs and post-run browser HAR
//! trace runtime verification.

#[cfg(feature = "mock-verify")]
pub mod mock_verify;

#[cfg(feature = "mock-verify")]
pub use ferrimock_verify;
#[cfg(feature = "mock-verify")]
pub use mock_verify::{MockGateOutcome, check_browser_har_trace, check_mock_router, check_mock_router_with_specs};
