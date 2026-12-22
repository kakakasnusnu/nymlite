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

    #[test]
    fn proto_store_account_request_zeroizes_full_mnemonic_allocation() {
        let mut request = proto::StoreAccountRequest {
            request: Some(proto::store_account_request::Request::VpnAccountStore(
                proto::VpnAccountStoreRequest {
                    mnemonic: "dummy proto phrase alpha beta gamma".to_owned(),
                },
            )),
        };
        let (ptr, capacity) = mnemonic_backing(&request);
        assert!(capacity > 0);
        assert!(std::mem::needs_drop::<proto::StoreAccountRequest>());

        zeroize_store_account_request(&mut request);
        let bytes = unsafe { std::slice::from_raw_parts(ptr, capacity) };
        assert!(
            bytes.iter().all(|byte| *byte == 0),
            "proto request drop path must zero the mnemonic backing allocation"
        );
    }
}
