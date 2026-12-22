// Copyright 2025 - Nym Technologies SA <contact@nymtech.net>
// SPDX-License-Identifier: GPL-3.0-only

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
#[cfg(feature = "typescript-bindings")]
use ts_rs::TS;

#[cfg(feature = "nym-type-conversions")]
use crate::{Mnemonic, StorableAccount, StoredAccountMode};

use crate::{GatewayType, UserAgent};

#[derive(Debug)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
pub struct ListGatewaysOptions {
    pub gw_type: GatewayType,
    #[allow(unused)]
    pub user_agent: Option<UserAgent>,
}

/// Account-import request carried across the FFI and RPC boundaries.
///
/// This type deliberately has no custom `Drop` impl: `uniffi::Enum` lowering
/// moves the `mnemonic` field out of the value, which is rejected (E0509) for
/// `Drop` types. Use [`ZeroizingStoreAccountRequest`] on the RPC path so the
/// phrase is still zeroized on every cancellation/drop path.
#[derive(zeroize::Zeroize)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Enum))]
pub enum StoreAccountRequest {
    Vpn { mnemonic: String },
    Privy { mnemonic: String },
    Decentralised { mnemonic: String },
}

impl StoreAccountRequest {
    pub fn centralised(&self) -> bool {
        !matches!(self, Self::Decentralised { .. })
    }
}

impl std::fmt::Debug for StoreAccountRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreVpnAccountRequest")
            .field("mnemonic", &"[redacted]")
            .finish()
    }
}

/// Zeroize-on-drop wrapper for [`StoreAccountRequest`] used on the RPC path.
///
/// Keeping the `Drop` impl on this non-uniffi wrapper preserves the
/// uniffi-derived enum's move semantics while ensuring a queued, timed-out or
/// cancelled RPC request still zeroizes the recovery phrase. `Debug` is
/// redacted like the inner request.
pub struct ZeroizingStoreAccountRequest(Option<StoreAccountRequest>);

impl ZeroizingStoreAccountRequest {
    pub fn new(request: StoreAccountRequest) -> Self {
        Self(Some(request))
    }

    pub fn vpn(mnemonic: String) -> Self {
        Self::new(StoreAccountRequest::Vpn { mnemonic })
    }

    pub fn request(&self) -> &StoreAccountRequest {
        self.0
            .as_ref()
            .expect("zeroizing store account request already consumed")
    }

    pub fn request_mut(&mut self) -> &mut StoreAccountRequest {
        self.0
            .as_mut()
            .expect("zeroizing store account request already consumed")
    }

    /// Takes the inner request back out; the wrapper's later drop then has
    /// nothing left to zeroize, so the caller owns the phrase from here.
    pub fn into_inner(mut self) -> StoreAccountRequest {
        self.0
            .take()
            .expect("zeroizing store account request already consumed")
    }
}

impl std::fmt::Debug for ZeroizingStoreAccountRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ZeroizingStoreAccountRequest([redacted])")
    }
}

impl Drop for ZeroizingStoreAccountRequest {
    fn drop(&mut self) {
        if let Some(request) = self.0.as_mut() {
            zeroize::Zeroize::zeroize(request);
            #[cfg(test)]
            ZEROIZE_DROP_COUNT.with(|count| count.set(count.get() + 1));
        }
    }
}

#[cfg(test)]
thread_local! {
    static ZEROIZE_DROP_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "nym-type-conversions")]
impl TryFrom<StoreAccountRequest> for StorableAccount {
    type Error = bip39::Error;

    fn try_from(value: StoreAccountRequest) -> Result<Self, Self::Error> {
        let (mnemonic, mode) = match value {
            StoreAccountRequest::Vpn { mnemonic } => (mnemonic, StoredAccountMode::Api),
            StoreAccountRequest::Privy { mnemonic } => (mnemonic, StoredAccountMode::Privy),
            StoreAccountRequest::Decentralised { mnemonic } => {
                (mnemonic, StoredAccountMode::Decentralised)
            }
        };
        // The moved phrase only lives in this zeroizing temporary until parsed.
        let mnemonic = zeroize::Zeroizing::new(mnemonic);
        Ok(StorableAccount::new(
            Mnemonic::parse(mnemonic.as_str())?,
            mode,
        ))
    }
}

#[cfg(feature = "nym-type-conversions")]
impl TryFrom<ZeroizingStoreAccountRequest> for StorableAccount {
    type Error = bip39::Error;

    fn try_from(value: ZeroizingStoreAccountRequest) -> Result<Self, Self::Error> {
        Self::try_from(value.into_inner())
    }
}

#[derive(Debug)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
pub struct AccountCommandResponse {
    pub error: Option<crate::AccountCommandError>,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
#[cfg_attr(
    feature = "typescript-bindings",
    derive(TS),
    ts(export),
    ts(export_to = "bindings.ts")
)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "typescript-bindings", serde(rename_all = "camelCase"))]
pub struct Coin {
    pub amount: u128,
    pub denom: String,
}

impl Coin {
    pub fn new(amount: u128, denom: String) -> Self {
        Self { amount, denom }
    }
}

impl std::fmt::Display for Coin {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}{}", self.amount, self.denom)
    }
}

#[cfg(feature = "nym-type-conversions")]
impl From<nym_validator_client::nyxd::Coin> for Coin {
    fn from(value: nym_validator_client::nyxd::Coin) -> Self {
        Self {
            amount: value.amount,
            denom: value.denom,
        }
    }
}

// todo: figure out how to pass Result over uniffi
#[derive(Debug)]
//#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
pub struct AccountBalanceResponse {
    pub result: Result<Vec<Coin>, crate::AccountCommandError>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct WatchingAllocator;
    static WATCH_PTR: AtomicUsize = AtomicUsize::new(0);
    static WATCH_LEN: AtomicUsize = AtomicUsize::new(0);
    static WATCH_RESULT: AtomicUsize = AtomicUsize::new(0);

    unsafe impl GlobalAlloc for WatchingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            let watch_ptr = WATCH_PTR.load(Ordering::SeqCst);
            if watch_ptr != 0
                && watch_ptr == ptr as usize
                && WATCH_LEN.load(Ordering::SeqCst) == layout.size()
            {
                let bytes = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
                let all_zero = bytes.iter().all(|byte| *byte == 0);
                WATCH_RESULT.store(if all_zero { 1 } else { 2 }, Ordering::SeqCst);
                WATCH_PTR.store(0, Ordering::SeqCst);
            }
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: WatchingAllocator = WatchingAllocator;

    fn backing_bytes(request: &StoreAccountRequest) -> (*const u8, usize) {
        match request {
            StoreAccountRequest::Vpn { mnemonic }
            | StoreAccountRequest::Privy { mnemonic }
            | StoreAccountRequest::Decentralised { mnemonic } => {
                (mnemonic.as_ptr(), mnemonic.capacity())
            }
        }
    }

    fn arm_watch(ptr: *const u8, len: usize) {
        WATCH_RESULT.store(0, Ordering::SeqCst);
        WATCH_LEN.store(len, Ordering::SeqCst);
        WATCH_PTR.store(ptr as usize, Ordering::SeqCst);
    }

    #[test]
    fn zeroize_clears_full_mnemonic_backing_allocation() {
        let mut request = StoreAccountRequest::Vpn {
            mnemonic: "dummy phrase alpha beta gamma delta".to_owned(),
        };
        let (ptr, capacity) = backing_bytes(&request);
        assert!(capacity > 0);

        zeroize::Zeroize::zeroize(&mut request);
        // The String is empty after zeroization, but its backing allocation is
        // still owned by `request`; assert every byte (including spare
        // capacity) was zeroed rather than merely clearing the length.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, capacity) };
        assert!(
            bytes.iter().all(|byte| *byte == 0),
            "zeroize must clear the backing allocation, not just the length"
        );
        assert!(matches!(
            &request,
            StoreAccountRequest::Vpn { mnemonic } if mnemonic.is_empty()
        ));
    }

    #[test]
    fn store_account_request_allows_moving_mnemonic_field_for_uniffi() {
        // uniffi's derived FfiConverter moves enum fields out by value; this
        // must keep compiling without E0509.
        fn take_mnemonic(request: StoreAccountRequest) -> String {
            match request {
                StoreAccountRequest::Vpn { mnemonic }
                | StoreAccountRequest::Privy { mnemonic }
                | StoreAccountRequest::Decentralised { mnemonic } => mnemonic,
            }
        }

        let phrase = "dummy move semantics phrase";
        let moved = take_mnemonic(StoreAccountRequest::Vpn {
            mnemonic: phrase.to_owned(),
        });
        assert_eq!(moved, phrase);
    }

    #[test]
    fn wrapper_drop_runs_zeroize_for_every_variant() {
        let before = ZEROIZE_DROP_COUNT.with(|count| count.get());
        for request in [
            ZeroizingStoreAccountRequest::new(StoreAccountRequest::Vpn {
                mnemonic: "dummy vpn phrase".to_owned(),
            }),
            ZeroizingStoreAccountRequest::new(StoreAccountRequest::Privy {
                mnemonic: "dummy privy phrase".to_owned(),
            }),
            ZeroizingStoreAccountRequest::new(StoreAccountRequest::Decentralised {
                mnemonic: "dummy decentralised phrase".to_owned(),
            }),
        ] {
            drop(request);
        }
        let after = ZEROIZE_DROP_COUNT.with(|count| count.get());
        assert_eq!(after, before + 3, "Drop must invoke the zeroizing path");
    }

    #[test]
    fn dropping_wrapper_zeroizes_full_mnemonic_backing_allocation() {
        let wrapper = ZeroizingStoreAccountRequest::vpn(
            "dummy wrapper drop phrase alpha beta gamma delta".to_owned(),
        );
        let (ptr, capacity) = backing_bytes(wrapper.request());
        assert!(capacity > 0);
        assert!(std::mem::needs_drop::<ZeroizingStoreAccountRequest>());

        arm_watch(ptr, capacity);
        drop(wrapper);
        assert_eq!(
            WATCH_RESULT.load(Ordering::SeqCst),
            1,
            "wrapper Drop must zero the mnemonic backing allocation before deallocation"
        );
    }

    #[test]
    fn wrapper_debug_is_redacted() {
        let wrapper = ZeroizingStoreAccountRequest::vpn("dummy debug phrase".to_owned());
        let debug = format!("{wrapper:?}");
        assert!(!debug.contains("dummy"));
        assert!(debug.contains("redacted"));
    }
}
