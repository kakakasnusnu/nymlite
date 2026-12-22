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

#[derive(zeroize::Zeroize)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Enum))]
pub enum StoreAccountRequest {
    Vpn { mnemonic: String },
    Privy { mnemonic: String },
    Decentralised { mnemonic: String },
}

impl zeroize::ZeroizeOnDrop for StoreAccountRequest {}

impl Drop for StoreAccountRequest {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(self);
        #[cfg(test)]
        ZEROIZE_DROP_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
static ZEROIZE_DROP_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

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

#[cfg(feature = "nym-type-conversions")]
impl TryFrom<StoreAccountRequest> for StorableAccount {
    type Error = bip39::Error;

    fn try_from(mut value: StoreAccountRequest) -> Result<Self, Self::Error> {
        // `StoreAccountRequest` is zeroize-on-drop, so take the mnemonic out
        // into a zeroizing local rather than moving the field directly.
        let (mnemonic, mode) = match &mut value {
            StoreAccountRequest::Vpn { mnemonic } => {
                (std::mem::take(mnemonic), StoredAccountMode::Api)
            }
            StoreAccountRequest::Privy { mnemonic } => {
                (std::mem::take(mnemonic), StoredAccountMode::Privy)
            }
            StoreAccountRequest::Decentralised { mnemonic } => {
                (std::mem::take(mnemonic), StoredAccountMode::Decentralised)
            }
        };
        let mnemonic = zeroize::Zeroizing::new(mnemonic);
        Ok(StorableAccount::new(
            Mnemonic::parse(mnemonic.as_str())?,
            mode,
        ))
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

    fn backing_bytes(request: &StoreAccountRequest) -> (*const u8, usize) {
        match request {
            StoreAccountRequest::Vpn { mnemonic }
            | StoreAccountRequest::Privy { mnemonic }
            | StoreAccountRequest::Decentralised { mnemonic } => {
                (mnemonic.as_ptr(), mnemonic.capacity())
            }
        }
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
    fn drop_runs_zeroize_for_every_variant() {
        assert!(std::mem::needs_drop::<StoreAccountRequest>());
        let before = ZEROIZE_DROP_COUNT.load(std::sync::atomic::Ordering::Relaxed);
        for request in [
            StoreAccountRequest::Vpn {
                mnemonic: "dummy vpn phrase".to_owned(),
            },
            StoreAccountRequest::Privy {
                mnemonic: "dummy privy phrase".to_owned(),
            },
            StoreAccountRequest::Decentralised {
                mnemonic: "dummy decentralised phrase".to_owned(),
            },
        ] {
            drop(request);
        }
        let after = ZEROIZE_DROP_COUNT.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(after, before + 3, "Drop must invoke the zeroizing path");
    }
}
