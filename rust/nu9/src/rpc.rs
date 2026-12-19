//! Lightweight loopback JSON-RPC client for the supervisor's `zakurad` PR #3029 node.
use anyhow::{Context, Result, anyhow, bail};
use reqwest::Client;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use zakura_pir_adapter::{TestMinerKey, TransparentCoin, display_hash_to_internal};
use zcash_transparent::bundle::OutPoint;

pub struct RpcNode {
    url: String,
    client: Client,
    seq: AtomicU64,
}

impl RpcNode {
    pub fn new(url: String) -> Result<Self> {
        let parsed = reqwest::Url::parse(&url)?;
        if parsed.scheme() != "http"
            || parsed.host_str() != Some("127.0.0.1")
            || parsed.port().is_none()
        {
            bail!("zakurad RPC URL must be loopback HTTP: {url}");
        }
        Ok(Self {
            url,
            client: Client::builder().no_proxy().build()?,
            seq: AtomicU64::new(1),
        })
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let resp: Value = self
            .client
            .post(&self.url)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("RPC {method} send failed"))?
            .error_for_status()
            .with_context(|| format!("RPC {method} HTTP error"))?
            .json()
            .await
            .with_context(|| format!("RPC {method} invalid JSON"))?;
        if let Some(err) = resp.get("error").filter(|v| !v.is_null()) {
            bail!("RPC {method} error: {err}");
        }
        resp.get("result")
            .cloned()
            .ok_or_else(|| anyhow!("RPC {method} missing result"))
    }

    pub async fn generate(&self, count: u32) -> Result<Vec<String>> {
        let v = self.call("generate", json!([count])).await?;
        let arr = v
            .as_array()
            .ok_or_else(|| anyhow!("generate did not return array"))?;
        arr.iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| anyhow!("generate hash not string"))
            })
            .collect()
    }

    pub async fn get_block_count(&self) -> Result<u32> {
        let v = self.call("getblockcount", json!([])).await?;
        let h = v
            .as_u64()
            .ok_or_else(|| anyhow!("getblockcount not integer"))?;
        Ok(u32::try_from(h)?)
    }

    pub async fn get_block_hash(&self, height: u32) -> Result<String> {
        let v = self.call("getblockhash", json!([height])).await?;
        v.as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("getblockhash not string"))
    }

    pub async fn get_block_v2_by_height(&self, height: u32) -> Result<Value> {
        self.call("getblock", json!([height.to_string(), 2])).await
    }

    pub async fn send_raw_transaction(&self, tx_hex: &str) -> Result<String> {
        let v = self.call("sendrawtransaction", json!([tx_hex])).await?;
        v.as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("sendrawtransaction did not return txid"))
    }

    pub async fn coinbase_coin_at(
        &self,
        height: u32,
        miner: &TestMinerKey,
    ) -> Result<TransparentCoin> {
        let block = self.get_block_v2_by_height(height).await?;
        let coinbase = block["tx"]
            .as_array()
            .and_then(|txs| txs.first())
            .ok_or_else(|| anyhow!("block {height} missing coinbase tx"))?;
        let txid_display = coinbase["txid"]
            .as_str()
            .ok_or_else(|| anyhow!("coinbase tx at {height} missing txid"))?
            .to_owned();
        let txid_internal = display_hash_to_internal(&txid_display)?;
        let expected_script = miner.script_pubkey_bytes();
        let expected_script_hex = hex::encode(&expected_script);
        let vouts = coinbase["vout"]
            .as_array()
            .ok_or_else(|| anyhow!("coinbase tx at {height} missing vout"))?;
        for vout in vouts {
            let script_hex = vout["scriptPubKey"]["hex"].as_str().unwrap_or("");
            if script_hex.eq_ignore_ascii_case(&expected_script_hex) {
                let value_zat = vout["valueZat"]
                    .as_u64()
                    .ok_or_else(|| anyhow!("coinbase vout missing valueZat"))?;
                let n = vout["n"]
                    .as_u64()
                    .ok_or_else(|| anyhow!("coinbase vout missing n"))?;
                return Ok(TransparentCoin {
                    txid_display,
                    outpoint: OutPoint::new(txid_internal, u32::try_from(n)?),
                    value_zat,
                    script_pubkey: expected_script,
                });
            }
        }
        bail!("no coinbase output paying test miner at height {height}")
    }
}
