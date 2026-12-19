//! Test infrastructure host. Runs in its own process and owns the disposable
//! `zakurad` PR #3029 node, the zero-PIR `hybrid-direct::stream` HTTP server,
//! and the opt-in `ironwood-pki-discovery` Native P8 HTTP server.
//! Wallet seeds and spending keys never enter this process.
use anyhow::{Context, Result, anyhow, ensure};
use axum::{
    body::to_bytes,
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use hybrid_direct::stream::{HybridStreamServer, ZakuraRpcBackend};
use ironwood_pki_discovery::{
    DiscoveryConfig, DiscoveryPirEngine, DiscoveryPirHost, DiscoveryStateMachine,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::net::TcpListener;
use zakura_pir_adapter::{
    COINBASE_MATURITY, DEFAULT_ZAKURAD_BIN, ZakuraChainSource, ZakuraNode, ZakuraNodeConfig,
};

#[derive(Deserialize)]
struct Operation {
    action: String,
    #[serde(default)]
    zakurad_bin: Option<PathBuf>,
    #[serde(default)]
    start_height: Option<u32>,
    #[serde(default)]
    end_height: Option<u32>,
}

#[derive(Default)]
struct PirTraffic {
    requests: AtomicU64,
    query_requests: AtomicU64,
    map_requests: AtomicU64,
    overflow_requests: AtomicU64,
    wire_bytes: AtomicU64,
}

impl PirTraffic {
    fn snapshot(&self) -> serde_json::Value {
        json!({
            "requests": self.requests.load(Ordering::Relaxed),
            "queryRequests": self.query_requests.load(Ordering::Relaxed),
            "mapRequests": self.map_requests.load(Ordering::Relaxed),
            "overflowRequests": self.overflow_requests.load(Ordering::Relaxed),
            "wireBytes": self.wire_bytes.load(Ordering::Relaxed),
        })
    }
}

async fn spawn_pir_http_server(
    host: Arc<DiscoveryPirHost>,
    traffic: Arc<PirTraffic>,
) -> Result<(String, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let router = host
        .router()
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            let traffic = Arc::clone(&traffic);
            async move {
                let path = request.uri().path().to_owned();
                traffic.requests.fetch_add(1, Ordering::Relaxed);
                if path.starts_with("/discovery/v1/query/") {
                    traffic.query_requests.fetch_add(1, Ordering::Relaxed);
                } else if path == "/discovery/v1/map" {
                    traffic.map_requests.fetch_add(1, Ordering::Relaxed);
                } else if path.starts_with("/discovery/v1/overflow/") {
                    traffic.overflow_requests.fetch_add(1, Ordering::Relaxed);
                }
                let response = next.run(request).await;
                let (parts, body) = response.into_parts();
                let bytes = to_bytes(body, 64 * 1024 * 1024)
                    .await
                    .unwrap_or_default();
                traffic
                    .wire_bytes
                    .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                Response::from_parts(parts, axum::body::Body::from(bytes))
            }
        }));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((format!("http://{addr}"), handle))
}

async fn sync_discovery_to(
    state: &mut DiscoveryStateMachine,
    src: &ZakuraChainSource,
    target_height: u32,
) -> Result<()> {
    for _ in 0..64 {
        let progressed = state.sync_from_source(src, u32::MAX)?;
        if state.last_height() == Some(target_height) {
            state.finish_catchup();
            return Ok(());
        }
        if progressed == 0 {
            break;
        }
    }
    Err(anyhow!(
        "discovery state stalled at {:?}, expected {target_height}",
        state.last_height()
    ))
}

pub async fn run() -> Result<()> {
    let mut input = io::stdin().lock().lines();
    let start: Operation =
        serde_json::from_str(&input.next().context("missing host configuration")??)?;
    ensure!(start.action == "start");

    let binary = start
        .zakurad_bin
        .or_else(|| std::env::var_os("ZAKURAD_BIN").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_ZAKURAD_BIN));
    ensure!(
        binary.is_file(),
        "zakurad binary not found at {}",
        binary.display()
    );

    let cfg = ZakuraNodeConfig {
        zakurad_bin: binary,
        ..ZakuraNodeConfig::default()
    };
    let node = ZakuraNode::start(cfg)
        .await
        .context("spawn zakurad PR #3029 regtest node")?;
    let genesis = node.genesis_hash_internal().await?;

    // Mine enough mature coinbase outputs for all 5 cases.
    let initial_tip = COINBASE_MATURITY + 20;
    if let Err(e) = node.generate(initial_tip).await {
        eprintln!("zakurad logs:\n{}", node.recent_logs());
        return Err(e);
    }
    let tip = node.get_block_count().await?;
    ensure!(tip == initial_tip);

    // Zero-PIR HTTP streaming server reading live from `zakurad`.
    let stream_backend = ZakuraRpcBackend::new(node.rpc_url().to_owned())?;
    let (stream_addr, stream_handle) = HybridStreamServer::new(stream_backend)
        .spawn_loopback()
        .await?;
    let stream_url = format!("http://{stream_addr}");

    // Opt-in Discovery PIR server (Native P8 HTTP), populated on demand via `publish_discovery`.
    let pir_traffic = Arc::new(PirTraffic::default());
    let mut current_pir: Option<(String, tokio::task::JoinHandle<()>)> = None;

    println!(
        "{}",
        json!({
            "rpcUrl": node.rpc_url(),
            "streamUrl": stream_url,
            "genesis": hex::encode(genesis),
            "tip": tip,
            "activation": 1,
        })
    );
    io::stdout().flush()?;

    for line in input {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let op: Operation = serde_json::from_str(&line)?;
        let mut result = json!({});
        match op.action.as_str() {
            "stats" => {}
            "publish_discovery" => {
                let start_h = op.start_height.context("missing start_height")?;
                let end_h = op.end_height.context("missing end_height")?;
                ensure!(start_h >= 1 && end_h >= start_h);
                if let Some((_, handle)) = current_pir.take() {
                    handle.abort();
                }
                let chain_src = ZakuraChainSource::new(node.rpc_url().to_owned(), genesis)?;
                let span_blocks = (end_h - start_h + 1).max(4);
                let disc_cfg = DiscoveryConfig::new(genesis, start_h, span_blocks);
                let mut disc_state = DiscoveryStateMachine::new(disc_cfg);
                sync_discovery_to(&mut disc_state, &chain_src, end_h).await?;
                let engine = DiscoveryPirEngine::native_p8(genesis);
                let pir_host = Arc::new(DiscoveryPirHost::new(engine));
                let map = pir_host.publish_from_state(&mut disc_state)?;
                let (url, handle) = spawn_pir_http_server(pir_host, Arc::clone(&pir_traffic)).await?;
                current_pir = Some((url.clone(), handle));
                result["pirUrl"] = json!(url);
                result["anchorHeight"] = json!(map.anchor_height);
                result["anchorHash"] = json!(hex::encode(map.anchor_hash));
                result["totalEntries"] = json!(map.total_entries_count);
                result["spanBlocks"] = json!(span_blocks);
                result["spanStart"] = json!(start_h);
                result["spanEnd"] = json!(end_h);
            }
            other => anyhow::bail!("unknown host operation: {other}"),
        }
        result["pirTraffic"] = pir_traffic.snapshot();
        println!("{result}");
        io::stdout().flush()?;
    }

    if let Some((_, handle)) = current_pir {
        handle.abort();
    }
    stream_handle.shutdown();
    drop(node);
    Ok(())
}
