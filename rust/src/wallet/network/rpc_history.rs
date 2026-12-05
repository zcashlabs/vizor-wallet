//! Durable, network-wide consensus observations, independent of wallet resets.
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::WalletNetwork;

#[derive(Serialize, Deserialize)]
pub(super) struct History {
    pub heights: Vec<u32>,
    pub endpoint: Option<String>,
    pub observed_tip: u32,
}

fn open(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("Open RPC upgrade history: {e}"))?;
    conn.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(|e| format!("Configure RPC upgrade history: {e}"))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS rpc_upgrade_history (
            network TEXT PRIMARY KEY NOT NULL,
            history TEXT NOT NULL
        );",
    )
    .map_err(|e| format!("Initialize RPC upgrade history: {e}"))?;
    Ok(conn)
}

pub(super) fn load(path: &Path, network: WalletNetwork) -> Result<Option<History>, String> {
    let conn = open(path)?;
    let json: Option<String> = conn
        .query_row(
            "SELECT history FROM rpc_upgrade_history WHERE network = ?1",
            [network.chain_name()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("Read RPC upgrade history: {e}"))?;
    json.map(|json| {
        serde_json::from_str(&json).map_err(|e| format!("Decode RPC upgrade history: {e}"))
    })
    .transpose()
}

pub(super) fn save(path: &Path, network: WalletNetwork, history: &History) -> Result<(), String> {
    let json =
        serde_json::to_string(history).map_err(|e| format!("Encode RPC upgrade history: {e}"))?;
    open(path)?
        .execute(
            "INSERT INTO rpc_upgrade_history (network, history) VALUES (?1, ?2)
         ON CONFLICT(network) DO UPDATE SET history = excluded.history",
            params![network.chain_name(), json],
        )
        .map_err(|e| format!("Save RPC upgrade history: {e}"))?;
    Ok(())
}
