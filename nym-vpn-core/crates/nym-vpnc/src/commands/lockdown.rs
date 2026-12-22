// Copyright 2026 - Nym Technologies SA <contact@nymtech.net>
// SPDX-License-Identifier: GPL-3.0-only

use anyhow::Result;
use clap::builder::ValueParserFactory;

use nym_vpn_proto::rpc_client::RpcClient;

use crate::{boolean_option::BooleanOption, display_helpers::display_on_off};

#[derive(Debug, Clone, clap::Subcommand)]
pub enum Command {
    /// Get current lockdown mode state
    Get,

    /// Enable or disable lockdown mode.
    ///
    /// While enabled, all traffic is blocked whenever the tunnel is not
    /// connected (disconnected, offline or error), except for traffic to the
    /// Nym VPN API endpoints. Setting it to `off` immediately lifts the block
    /// while disconnected, which also serves as the recovery escape hatch.
    Set {
        /// Enable or disable keeping the firewall blocked while not connected
        #[arg(value_parser = BooleanOption::value_parser())]
        enabled: BooleanOption,
    },
}

impl Command {
    pub async fn execute(self, mut rpc_client: RpcClient) -> Result<()> {
        match self {
            Command::Get => {
                let config = rpc_client.get_config().await?;
                println!("Lockdown mode: {}", display_on_off(config.lockdown_mode));
                Ok(())
            }
            Command::Set { enabled } => {
                rpc_client.set_lockdown_mode(*enabled).await?;
                Ok(())
            }
        }
    }
}
