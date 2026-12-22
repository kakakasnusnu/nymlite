// Copyright 2024 - Nym Technologies SA <contact@nymtech.net>
// SPDX-License-Identifier: GPL-3.0-only

#[allow(clippy::large_enum_variant)]
pub mod proto {
    pub use prost_types::Timestamp;
    // remove when this bug is resolved: https://github.com/hyperium/tonic/issues/2388
    use std::primitive::{bool, i32, u32};

    tonic::include_proto!("nym_vpn_service");
}

/// Zeroizes the mnemonic carried by a store-account proto request.
///
/// The generated message is moved into tonic for serialization and dropped
/// when the RPC completes, fails, or is cancelled (including bridge timeouts
/// and panics), so zeroize-on-drop here covers every transport drop path where
/// the request is still owned by this crate.
pub(crate) fn zeroize_store_account_request(request: &mut proto::StoreAccountRequest) {
    use zeroize::Zeroize;
    if let Some(inner) = request.request.as_mut() {
        match inner {
            proto::store_account_request::Request::VpnAccountStore(account) => {
                account.mnemonic.zeroize()
            }
            proto::store_account_request::Request::DecentralisedAccountStore(account) => {
                account.mnemonic.zeroize()
            }
            proto::store_account_request::Request::PrivyAccountStore(account) => {
                account.mnemonic.zeroize()
            }
        }
    }
}

impl Drop for proto::StoreAccountRequest {
    fn drop(&mut self) {
        zeroize_store_account_request(self);
    }
}

#[cfg(feature = "conversions")]
pub mod conversions;

#[cfg(feature = "rpc_client")]
pub mod rpc_client;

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

    fn mnemonic_backing(request: &proto::StoreAccountRequest) -> (*const u8, usize) {
        match request.request.as_ref().expect("request set") {
            proto::store_account_request::Request::VpnAccountStore(account) => {
                (account.mnemonic.as_ptr(), account.mnemonic.capacity())
            }
            proto::store_account_request::Request::DecentralisedAccountStore(account) => {
                (account.mnemonic.as_ptr(), account.mnemonic.capacity())
            }
            proto::store_account_request::Request::PrivyAccountStore(account) => {
                (account.mnemonic.as_ptr(), account.mnemonic.capacity())
            }
        }
    }

    fn vpn_request(phrase: &str) -> proto::StoreAccountRequest {
        proto::StoreAccountRequest {
            request: Some(proto::store_account_request::Request::VpnAccountStore(
                proto::VpnAccountStoreRequest {
                    mnemonic: phrase.to_owned(),
                },
            )),
        }
    }

    #[test]
    fn proto_store_account_request_zeroizes_full_mnemonic_allocation() {
        let mut request = vpn_request("dummy proto phrase alpha beta gamma");
        let (ptr, capacity) = mnemonic_backing(&request);
        assert!(capacity > 0);
        assert!(std::mem::needs_drop::<proto::StoreAccountRequest>());

        zeroize_store_account_request(&mut request);
        let bytes = unsafe { std::slice::from_raw_parts(ptr, capacity) };
        assert!(
            bytes.iter().all(|byte| *byte == 0),
            "proto request zeroize must clear the mnemonic backing allocation"
        );
    }

    #[test]
    fn dropping_proto_store_account_request_zeroizes_mnemonic_allocation() {
        let request = vpn_request("dummy proto drop phrase alpha beta gamma");
        let (ptr, capacity) = mnemonic_backing(&request);
        assert!(capacity > 0);

        WATCH_RESULT.store(0, Ordering::SeqCst);
        WATCH_LEN.store(capacity, Ordering::SeqCst);
        WATCH_PTR.store(ptr as usize, Ordering::SeqCst);
        drop(request);
        assert_eq!(
            WATCH_RESULT.load(Ordering::SeqCst),
            1,
            "proto request Drop must zero the mnemonic backing allocation before deallocation"
        );
    }
}
