//! Wallet-side control bridge to the supervisor's Unix socket.
//! The supervisor owns the disposable `zakurad` PR #3029 node, the zero-PIR
//! streaming server, and the opt-in Discovery PIR server.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "rpcUrl")]
    rpc_url: String,
    #[serde(rename = "streamUrl")]
    stream_url: String,
    genesis: String,
    result: Value,
}

async fn call(req: &Value) -> Result<Reply> {
    let path = std::env::var_os("VIZOR_NU9_SOCKET").context("missing supervisor")?;
    let mut socket = UnixStream::connect(path).await?;
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    socket.write_all(&line).await?;
    let mut buf = String::new();
    BufReader::new(socket).read_line(&mut buf).await?;
    Ok(serde_json::from_str(&buf)?)
}

pub struct Network {
    pub rpc_url: String,
    pub stream_url: String,
    pub genesis: [u8; 32],
}

impl Network {
    pub async fn open() -> Result<Self> {
        let reply = call(&json!({"action": "attach"})).await?;
        let rpc = reqwest::Url::parse(&reply.rpc_url)?;
        let stream = reqwest::Url::parse(&reply.stream_url)?;
        ensure!(
            rpc.scheme() == "http" && rpc.host_str() == Some("127.0.0.1") && rpc.port().is_some(),
            "rpc url must be loopback"
        );
        ensure!(
            stream.scheme() == "http"
                && stream.host_str() == Some("127.0.0.1")
                && stream.port().is_some(),
            "stream url must be loopback"
        );
        let genesis: [u8; 32] = hex::decode(&reply.genesis)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("genesis must be 32 bytes"))?;
        Ok(Self {
            rpc_url: reply.rpc_url,
            stream_url: reply.stream_url,
            genesis,
        })
    }

    pub async fn stats(&self) -> Result<Value> {
        Ok(call(&json!({"action": "stats"})).await?.result)
    }

    pub async fn publish_discovery(&self, start_height: u32, end_height: u32) -> Result<Value> {
        Ok(call(&json!({
            "action": "publish_discovery",
            "start_height": start_height,
            "end_height": end_height,
        }))
        .await?
        .result)
    }
}
