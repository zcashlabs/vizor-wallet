//! Operations for Vizor's isolated 5-case live `zakurad` PR #3029 regtest session.
//! Pure non-PIR `hybrid-direct` vs. opt-in `ironwood-pki-discovery` Native P8 PIR.
use crate::{
    chain::{
        IronwoodTreeTracker, build_coin_to_ironwood_tx, build_ironwood_hybrid_spend_tx,
        memo_from_str, memo_prefix_str, pr3029_fee,
    },
    network::Network,
    request_qr,
    rpc::RpcNode,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bip0039::{English, Mnemonic};
use hybrid_direct::{
    DeliveryMode, HybridReceiver, HybridSpendingKey, HybridViewingKey, MlKem768DeliveryScheme,
    RecoveryOutcome, RequestedOutput, ScanMode, ScanOutcome,
    constants::{EK_LEN, ENTRY_LEN_INTEROP_DISCOVERY, ENTRY_LEN_STRICT, HYBRID_RECEIVER_LEN},
    receiver::{bech32m_char_len, encode_bech32m},
    scan_action,
    stream::HybridStreamClient,
};
use ironwood_pki_discovery::{DiscoveryPirClient, DiscoveryPirEngine};
use ironwood_pki_protocol::{DiscoveryTag, verify_delivery_entry_against_digest};
use orchard::Note;
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::time::Instant;
use zakura_pir_adapter::{
    DiscoveryPayload1120, LocalRegtestParams, TestMinerKey, local_regtest_network,
};
use zcash_address::{
    ConversionError, ToAddress, TryFromAddress, ZcashAddress,
    unified::{self, Container as _, Encoding as _, Revision, Uitem},
};
use zcash_protocol::consensus::NetworkType;
use zeroize::{ZeroizeOnDrop, Zeroizing};

const CAROL_TAG_BYTES: [u8; 16] = [0x42; 16];
const CAROL_HINT_BYTES: [u8; 16] = [0x99; 16];

fn carol_aux() -> [u8; 32] {
    let mut aux = [0u8; 32];
    aux[0..16].copy_from_slice(&CAROL_TAG_BYTES);
    aux[16..32].copy_from_slice(&CAROL_HINT_BYTES);
    aux
}

#[derive(Deserialize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub op: String,
    #[serde(default)]
    phrase: String,
    #[serde(default)]
    input: String,
    #[serde(default)]
    amount: u64,
    #[serde(default, rename = "fragmentLength")]
    fragment_length: usize,
}

fn derive_hybrid(phrase: &str, account_index: u32) -> Result<(HybridSpendingKey, HybridViewingKey)> {
    let mnemonic = Mnemonic::<English>::from_phrase(phrase)
        .map_err(|_| anyhow!("invalid BIP-39 mnemonic"))?;
    let seed = Zeroizing::new(mnemonic.to_seed(""));
    let sk = HybridSpendingKey::from_seed(&seed[..], 1, account_index)
        .map_err(|e| anyhow!("hybrid key derivation: {e}"))?;
    let hvk = sk.to_hybrid_viewing_key();
    Ok((sk, hvk))
}

fn ua_string(addr: &orchard::Address) -> Result<String> {
    let ua = unified::Address::try_from_items(
        Revision::R0,
        vec![Uitem::Data(unified::Receiver::Orchard(
            addr.to_raw_address_bytes(),
        ))],
    )
    .map_err(|e| anyhow!("build unified address: {e:?}"))?;
    Ok(ZcashAddress::from_unified(NetworkType::Regtest, ua).encode())
}

fn hybrid_uri(recv: &HybridReceiver) -> Result<String> {
    let addr = ua_string(&recv.address())?;
    let ek_b64 = URL_SAFE_NO_PAD.encode(recv.ek_bytes());
    Ok(format!("zcash:{addr}?req-pqek={ek_b64}"))
}

struct RawUa(unified::Address);

impl TryFromAddress for RawUa {
    type Error = Infallible;

    fn try_from_unified(
        _net: NetworkType,
        data: unified::Address,
    ) -> std::result::Result<Self, ConversionError<Self::Error>> {
        Ok(Self(data))
    }
}

fn parse_hybrid_uri(uri: &str) -> Result<HybridReceiver> {
    let req = reqwest::Url::parse(uri).context("invalid payment request URI")?;
    ensure!(
        req.scheme() == "zcash" && req.path().starts_with("uregtest1") && req.host_str().is_none(),
        "expected zcash:uregtest1 URI"
    );
    let mut found_ek = None;
    for (k, v) in req.query_pairs() {
        if k == "req-pqek" {
            ensure!(found_ek.is_none(), "duplicate req-pqek");
            found_ek = Some(v.into_owned());
        }
    }
    let ek_b64 = found_ek.context("missing req-pqek")?;
    let ek_raw = URL_SAFE_NO_PAD
        .decode(ek_b64.as_bytes())
        .context("invalid req-pqek base64url")?;
    let ek_bytes: [u8; EK_LEN] = ek_raw
        .try_into()
        .map_err(|v: Vec<u8>| anyhow!("expected {EK_LEN} B ek, got {}", v.len()))?;
    let parsed_addr = ZcashAddress::try_from_encoded(req.path())
        .map_err(|e| anyhow!("invalid zcash address: {e}"))?;
    let ua = parsed_addr
        .convert_if_network::<RawUa>(NetworkType::Regtest)
        .map_err(|e| anyhow!("invalid regtest unified address: {e:?}"))?
        .0;
    let orchard_raw = ua
        .items()
        .into_iter()
        .find_map(|item| match item {
            unified::Receiver::Orchard(raw) => Some(raw),
            _ => None,
        })
        .context("URI missing Orchard/Ironwood receiver")?;
    let address = Option::from(orchard::Address::from_raw_address_bytes(&orchard_raw))
        .ok_or_else(|| anyhow!("invalid Ironwood address bytes"))?;
    HybridReceiver::new(address, ek_bytes).map_err(|e| anyhow!("invalid FIPS 203 ek: {e}"))
}

fn ek_digest(ek_bytes: &[u8; EK_LEN], genesis: &[u8; 32]) -> String {
    let d = ironwood_pki_protocol::KeyDigest::compute_from_validated_bytes(genesis, ek_bytes);
    hex::encode(d.as_bytes())
}

struct Account {
    sk: HybridSpendingKey,
    hvk: HybridViewingKey,
    recv: HybridReceiver,
    uri: String,
    address: String,
    digest: String,
}

impl Account {
    fn from_phrase(phrase: &str, genesis: &[u8; 32]) -> Result<Self> {
        let (sk, hvk) = derive_hybrid(phrase, 0)?;
        let recv = hvk.external_receiver(0);
        let uri = hybrid_uri(&recv)?;
        let address = ua_string(&recv.address())?;
        let digest = ek_digest(recv.ek_bytes(), genesis);
        Ok(Self {
            sk,
            hvk,
            recv,
            uri,
            address,
            digest,
        })
    }

    fn size_metrics(&self) -> Result<Value> {
        let raw = self.recv.to_raw_bytes();
        ensure!(raw.len() == HYBRID_RECEIVER_LEN);
        // Round-trip validation through hybrid-direct parser.
        let rt = HybridReceiver::from_raw_bytes(&raw)
            .map_err(|e| anyhow!("raw HybridReceiver round-trip failed: {e}"))?;
        ensure!(rt.to_raw_bytes() == raw);
        let raw_ur_parts = request_qr::encode_bytes(&raw, 140)?;
        let bech32m_mainnet = encode_bech32m("u", &raw)
            .map_err(|e| anyhow!("bech32m mainnet encode: {e}"))?;
        let bech32m_regtest = encode_bech32m("uregtest", &raw)
            .map_err(|e| anyhow!("bech32m regtest encode: {e}"))?;
        ensure!(bech32m_mainnet.len() == bech32m_char_len(1, HYBRID_RECEIVER_LEN));
        Ok(json!({
            "keyBytes": EK_LEN,
            "rawReceiverBytes": HYBRID_RECEIVER_LEN,
            "rawReceiverUrParts": raw_ur_parts.len(),
            "bech32mChars": bech32m_mainnet.len(),
            "bech32mRegtestChars": bech32m_regtest.len(),
        }))
    }
}

struct MorganState {
    start_height: u32,
    digest: String,
    uri: String,
    saved_tx_count: usize,
    saved_balance: u64,
    sent_txid: String,
    sent_amount: u64,
    sent_fee: u64,
    sent_memo: String,
}

struct RefusedState {
    note: Note,
    cmx_hex: String,
    txid: String,
    amount: u64,
}

struct BurstState {
    start_height: u32,
    end_height: u32,
    tx_count: u32,
    action_count: u32,
    bob_expected: u64,
    carol_expected: u64,
    pir_url: String,
    anchor_height: u32,
    anchor_hash: [u8; 32],
    direct_raw_bytes: u64,
    direct_zstd_bytes: u64,
    direct_ms: u64,
    direct_found: u32,
    pir_wire_bytes: u64,
    pir_stream_bytes: u64,
    pir_queries: u64,
    pir_ms: u64,
    pir_found: u32,
}

pub struct Session {
    net: Network,
    rpc: RpcNode,
    params: LocalRegtestParams,
    miner: TestMinerKey,
    tree: IronwoodTreeTracker,
    stream: HybridStreamClient,
    next_coin_height: u32,
    // Participants
    alice: Account,
    bob: Option<Account>,
    bob_settled_balance: u64,
    bob_direct_dest: Option<HybridReceiver>,
    last_direct_tx: Option<(String, u32, u64)>, // (txid, height, amount)
    // Case 02
    morgan: Option<Account>,
    morgan_meta: Option<MorganState>,
    // Case 03
    sam: Option<Account>,
    refused: Option<RefusedState>,
    // Case 04
    carol: Option<Account>,
    mixed_tx: Option<(String, u32, u64, u64, String, [u8; 32], u32)>, // (txid, height, bob_amt, carol_amt, pir_url, anchor_hash, anchor_height)
    // Case 05
    burst: Option<BurstState>,
}

impl Session {
    pub async fn start(cmd: &Command) -> Result<(Self, Value)> {
        ensure!(cmd.op == "fund");
        let net = Network::open().await?;
        let rpc = RpcNode::new(net.rpc_url.clone())?;
        let params = local_regtest_network(1, 1);
        let miner = TestMinerKey::default();
        let tip = rpc.get_block_count().await?;
        let mut tree = IronwoodTreeTracker::default();
        tree.sync_to(&rpc, tip).await?;
        let stream = HybridStreamClient::new(net.stream_url.clone())?;
        let alice = Account::from_phrase(&cmd.phrase, &net.genesis)?;
        let tip_hash = rpc.get_block_hash(tip).await?;

        let reply = json!({
            "tip": tip,
            "tipHash": tip_hash,
            "genesis": hex::encode(net.genesis),
            "address": alice.address,
            "uri": alice.uri,
            "balance": 0,
        });
        Ok((
            Self {
                net,
                rpc,
                params,
                miner,
                tree,
                stream,
                next_coin_height: 1,
                alice,
                bob: None,
                bob_settled_balance: 0,
                bob_direct_dest: None,
                last_direct_tx: None,
                morgan: None,
                morgan_meta: None,
                sam: None,
                refused: None,
                carol: None,
                mixed_tx: None,
                burst: None,
            },
            reply,
        ))
    }

    async fn take_coin(&mut self) -> Result<zakura_pir_adapter::TransparentCoin> {
        let h = self.next_coin_height;
        self.next_coin_height += 1;
        self.rpc.coinbase_coin_at(h, &self.miner).await
    }

    async fn mine_one(&mut self) -> Result<(u32, String)> {
        self.rpc.generate(1).await?;
        let tip = self.rpc.get_block_count().await?;
        self.tree.sync_to(&self.rpc, tip).await?;
        let hash = self.rpc.get_block_hash(tip).await?;
        Ok((tip, hash))
    }

    pub async fn run(&mut self, cmd: &Command) -> Result<Value> {
        match cmd.op.as_str() {
            // ---------------- Case 01: Full-key hybrid direct payment ----------------
            "createBob" => {
                let bob = Account::from_phrase(&cmd.phrase, &self.net.genesis)?;
                let frag = if cmd.fragment_length > 0 {
                    cmd.fragment_length
                } else {
                    140
                };
                let parts = request_qr::encode(&bob.uri, frag)?;
                ensure!(request_qr::decode(&parts)? == bob.uri.as_bytes());
                let tip = self.rpc.get_block_count().await?;
                let mut res = bob.size_metrics()?;
                res["uri"] = json!(bob.uri);
                res["address"] = json!(bob.address);
                res["digest"] = json!(bob.digest);
                res["frames"] = json!(parts);
                res["uriUrParts"] = json!(parts.len());
                res["uriBytes"] = json!(bob.uri.len());
                res["balance"] = json!(0);
                res["registered"] = json!(0);
                res["pirRequests"] = json!(0);
                res["registryHttp"] = json!(0);
                res["tip"] = json!(tip);
                self.bob = Some(bob);
                Ok(res)
            }
            "pasteDirect" => {
                let bob = self.bob.as_ref().context("missing Bob")?;
                let recv = parse_hybrid_uri(&cmd.input)?;
                ensure!(
                    recv.ek_bytes() == bob.recv.ek_bytes() && recv.address() == bob.recv.address(),
                    "pasted URI does not match Bob"
                );
                let tip = self.rpc.get_block_count().await?;
                let fee = pr3029_fee(&self.params, tip + 1, 1, 2, Some(ENTRY_LEN_STRICT))?;
                let coin = self.rpc.coinbase_coin_at(self.next_coin_height, &self.miner).await?;
                self.bob_direct_dest = Some(recv);
                Ok(json!({
                    "digest": bob.digest,
                    "balance": coin.value_zat,
                    "bytes": cmd.input.len(),
                    "fee": fee,
                    "outputs": 2,
                    "logical": 11,
                    "marginal": 5000,
                    "extra": 8,
                    "pirRequests": 0,
                    "registryHttp": 0,
                    "tip": tip,
                }))
            }
            "payDirect" => {
                let recv = self
                    .bob_direct_dest
                    .take()
                    .context("missing verified direct destination")?;
                let bob_digest = self.bob.as_ref().context("missing Bob")?.digest.clone();
                let coin = self.take_coin().await?;
                let tip = self.rpc.get_block_count().await?;
                let next_h = tip + 1;
                let fee = pr3029_fee(&self.params, next_h, 1, 2, Some(ENTRY_LEN_STRICT))?;
                let amount = cmd.amount;
                let change = coin
                    .value_zat
                    .checked_sub(amount + fee)
                    .context("coinbase too small")?;
                let scheme = MlKem768DeliveryScheme::new(
                    DeliveryMode::Strict1088,
                    vec![
                        RequestedOutput::hybrid(recv.clone()),
                        RequestedOutput::hybrid(self.alice.hvk.change_receiver()),
                    ],
                )?;
                let (txid, raw) = build_coin_to_ironwood_tx(
                    &self.params,
                    next_h,
                    self.tree.anchor(),
                    &self.miner,
                    &coin,
                    self.alice.hvk.ovk_hybrid(),
                    vec![
                        (recv.address(), amount, memo_from_str("direct-case-01")),
                        (
                            self.alice.hvk.change_receiver().address(),
                            change,
                            memo_from_str("change"),
                        ),
                    ],
                    Some(scheme),
                )?;
                ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw)).await? == txid);
                let (new_tip, _) = self.mine_one().await?;
                self.last_direct_tx = Some((txid.clone(), new_tip, amount));
                Ok(json!({
                    "txid": txid,
                    "height": new_tip,
                    "tip": new_tip,
                    "amount": amount,
                    "fee": fee,
                    "change": change,
                    "variant": 2,
                    "bytes": ENTRY_LEN_STRICT,
                    "outputs": 2,
                    "logical": 11,
                    "marginal": 5000,
                    "extra": 8,
                    "digest": bob_digest,
                    "pirRequests": 0,
                    "registryHttp": 0,
                }))
            }
            "receiveDirect" => {
                let bob = self.bob.as_ref().context("missing Bob")?;
                let (txid, height, expected_amt) = self
                    .last_direct_tx
                    .as_ref()
                    .context("missing direct payment")?
                    .clone();
                self.stream.reset_stats();
                self.stream.set_zstd_level(None);
                let hits = self
                    .stream
                    .sync_and_scan(&bob.hvk, height, height, ScanMode::Strict1088, true)
                    .await?;
                let raw_stats = self.stream.stats();

                self.stream.reset_stats();
                self.stream.set_zstd_level(Some(3));
                let _ = self.stream.fetch_full(height, height, true).await?;
                let zstd_stats = self.stream.stats();
                self.stream.set_zstd_level(None);

                ensure!(hits.len() == 1, "expected 1 direct note for Bob");
                let (_, ref act, ref outcome) = hits[0];
                ensure!(act.txid == txid && act.delivery_len == Some(ENTRY_LEN_STRICT as u32));
                match outcome {
                    ScanOutcome::CreditedHybrid { note, memo, .. } => {
                        ensure!(note.value().inner() == expected_amt);
                        ensure!(memo_prefix_str(memo) == "direct-case-01");
                    }
                    other => bail!("expected CreditedHybrid, got {other:?}"),
                }
                self.bob_settled_balance += expected_amt;
                let tip = self.rpc.get_block_count().await?;
                let tip_hash = self.rpc.get_block_hash(tip).await?;
                Ok(json!({
                    "balance": self.bob_settled_balance,
                    "amount": expected_amt,
                    "txid": txid,
                    "height": height,
                    "tip": tip,
                    "tipHash": tip_hash,
                    "confirmations": tip - height + 1,
                    "digest": bob.digest,
                    "pirRequests": 0,
                    "registryHttp": 0,
                    "rawWireBytes": raw_stats.wire_body_bytes,
                    "zstdWireBytes": zstd_stats.wire_body_bytes,
                }))
            }

            // ---------------- Case 02: Direct seed restore & ovk_hybrid recovery ----------------
            "prepareBackup" => {
                let morgan = Account::from_phrase(&cmd.phrase, &self.net.genesis)?;
                let bob_recv = self
                    .bob
                    .as_ref()
                    .context("missing Bob for Morgan's sent payment")?
                    .recv
                    .clone();
                let start_height = self.rpc.get_block_count().await? + 1;

                // 1) Alice funds Morgan with 400,000 zat (strict 1,088 B)
                let coin = self.take_coin().await?;
                let next_h = start_height;
                let fee1 = pr3029_fee(&self.params, next_h, 1, 2, Some(ENTRY_LEN_STRICT))?;
                let recv_amt = 400_000u64;
                let change1 = coin.value_zat - recv_amt - fee1;
                let scheme1 = MlKem768DeliveryScheme::new(
                    DeliveryMode::Strict1088,
                    vec![
                        RequestedOutput::hybrid(morgan.recv.clone()),
                        RequestedOutput::hybrid(self.alice.hvk.change_receiver()),
                    ],
                )?;
                let (txid1, raw1) = build_coin_to_ironwood_tx(
                    &self.params,
                    next_h,
                    self.tree.anchor(),
                    &self.miner,
                    &coin,
                    self.alice.hvk.ovk_hybrid(),
                    vec![
                        (
                            morgan.recv.address(),
                            recv_amt,
                            memo_from_str("morgan-received-1"),
                        ),
                        (
                            self.alice.hvk.change_receiver().address(),
                            change1,
                            memo_from_str("change"),
                        ),
                    ],
                    Some(scheme1),
                )?;
                ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw1)).await? == txid1);
                let (h1, _) = self.mine_one().await?;

                // Discover Morgan's spendable note so Morgan can send to Bob with ovk_hybrid
                let hits1 = self
                    .stream
                    .sync_and_scan(&morgan.hvk, h1, h1, ScanMode::Strict1088, true)
                    .await?;
                ensure!(hits1.len() == 1);
                let (note_to_spend, cmx_hex) = match &hits1[0] {
                    (_, act, ScanOutcome::CreditedHybrid { note, .. }) => {
                        (*note, act.cmx_hex.clone())
                    }
                    _ => bail!("expected Morgan note"),
                };
                let cmx_bytes: [u8; 32] = hex::decode(&cmx_hex)?
                    .try_into()
                    .map_err(|_| anyhow!("bad cmx"))?;
                let path = self.tree.witness_for_cmx(cmx_bytes)?;

                // 2) Morgan sends 150,000 zat to Bob (memo "morgan-sent-1", ovk_hybrid encrypted!)
                let sent_amt = 150_000u64;
                let sent_memo = "morgan-sent-1".to_owned();
                let h2_next = h1 + 1;
                let fee2 = pr3029_fee(&self.params, h2_next, 0, 2, Some(ENTRY_LEN_STRICT))?;
                let (txid2, raw2) = build_ironwood_hybrid_spend_tx(
                    &self.params,
                    h2_next,
                    self.tree.anchor(),
                    &morgan.sk,
                    &morgan.hvk,
                    note_to_spend,
                    path,
                    DeliveryMode::Strict1088,
                    vec![(bob_recv, sent_amt, memo_from_str(&sent_memo), None)],
                    fee2,
                )?;
                ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw2)).await? == txid2);
                let (h2, _) = self.mine_one().await?;

                let saved_balance = recv_amt - sent_amt - fee2;
                let meta = MorganState {
                    start_height,
                    digest: morgan.digest.clone(),
                    uri: morgan.uri.clone(),
                    saved_tx_count: 2,
                    saved_balance,
                    sent_txid: txid2.clone(),
                    sent_amount: sent_amt,
                    sent_fee: fee2,
                    sent_memo,
                };
                let res = json!({
                    "address": morgan.address,
                    "uri": morgan.uri,
                    "digest": morgan.digest,
                    "balance": saved_balance,
                    "txid": txid2,
                    "height": h2,
                    "tip": h2,
                    "notes": 2,
                    "pirRequests": 0,
                });
                self.morgan = Some(morgan);
                self.morgan_meta = Some(meta);
                Ok(res)
            }
            "wipe" => {
                let meta = self.morgan_meta.as_ref().context("missing backup")?;
                // Drop Morgan's in-memory keys and caches completely.
                self.morgan = None;
                let tip = self.rpc.get_block_count().await?;
                Ok(json!({
                    "digest": meta.digest,
                    "erased": true,
                    "tip": tip,
                }))
            }
            "offlineArrival" => {
                let morgan_uri = self
                    .morgan_meta
                    .as_ref()
                    .context("missing backup meta")?
                    .uri
                    .clone();
                let morgan_recv = parse_hybrid_uri(&morgan_uri)?;
                let coin = self.take_coin().await?;
                let tip = self.rpc.get_block_count().await?;
                let next_h = tip + 1;
                let fee = pr3029_fee(&self.params, next_h, 1, 2, Some(ENTRY_LEN_STRICT))?;
                let amount = cmd.amount;
                let change = coin.value_zat - amount - fee;
                let memo = if cmd.input.is_empty() {
                    "morgan-offline"
                } else {
                    cmd.input.as_str()
                };
                let scheme = MlKem768DeliveryScheme::new(
                    DeliveryMode::Strict1088,
                    vec![
                        RequestedOutput::hybrid(morgan_recv.clone()),
                        RequestedOutput::hybrid(self.alice.hvk.change_receiver()),
                    ],
                )?;
                let (txid, raw) = build_coin_to_ironwood_tx(
                    &self.params,
                    next_h,
                    self.tree.anchor(),
                    &self.miner,
                    &coin,
                    self.alice.hvk.ovk_hybrid(),
                    vec![
                        (morgan_recv.address(), amount, memo_from_str(memo)),
                        (
                            self.alice.hvk.change_receiver().address(),
                            change,
                            memo_from_str("change"),
                        ),
                    ],
                    Some(scheme),
                )?;
                ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw)).await? == txid);
                let (new_tip, _) = self.mine_one().await?;
                Ok(json!({
                    "txid": txid,
                    "height": new_tip,
                    "tip": new_tip,
                    "amount": amount,
                    "fee": fee,
                    "variant": 2,
                    "bytes": ENTRY_LEN_STRICT,
                }))
            }
            "restoreDirect" => {
                let meta = self.morgan_meta.as_ref().context("missing backup meta")?;
                let restored = Account::from_phrase(&cmd.phrase, &self.net.genesis)?;
                ensure!(restored.digest == meta.digest && restored.uri == meta.uri);
                let tip = self.rpc.get_block_count().await?;

                self.stream.reset_stats();
                self.stream.set_zstd_level(None);
                let blocks = self
                    .stream
                    .fetch_full(meta.start_height, tip, true)
                    .await?;
                let raw_stats = self.stream.stats();

                self.stream.reset_stats();
                self.stream.set_zstd_level(Some(3));
                let _ = self
                    .stream
                    .fetch_full(meta.start_height, tip, true)
                    .await?;
                let zstd_stats = self.stream.stats();
                self.stream.set_zstd_level(None);

                let ovk = restored.hvk.ovk_hybrid();
                let mut received_notes: Vec<(String, u32, u64, String)> = Vec::new();
                let mut sent_entries: Vec<(String, u32, u64, u64, String)> = Vec::new();
                let mut sent_txids = std::collections::HashSet::new();
                let mut spent_or_change_seen = 0u64;
                let mut received_count = 0usize;
                let mut change_notes = 0usize;
                let mut offline_received_sum = 0u64;

                for block in &blocks {
                    for act in &block.actions {
                        if act.delivery_len.is_some() {
                            act.verify_delivery_proof()?;
                        }
                        let orchard_act = act.to_orchard_action()?;
                        let entry = act.delivery_bytes()?;
                        // 1) Try receiving with Morgan's dk + ivk
                        if let ScanOutcome::CreditedHybrid { note, memo, .. } = scan_action(
                            &restored.hvk,
                            &orchard_act,
                            entry.as_deref(),
                            act.is_coinbase,
                            ScanMode::Strict1088,
                        ) {
                            let val = note.value().inner();
                            let memo_str = memo_prefix_str(&memo);
                            if memo_str != "morgan-received-1" {
                                spent_or_change_seen += val;
                                if memo_str.starts_with("morgan-offline") {
                                    offline_received_sum += val;
                                }
                            }
                            received_count += 1;
                            received_notes.push((act.txid.clone(), block.height, val, memo_str));
                        }
                        // 2) Try recovering sent outputs with ovk_hybrid (zero KEM secret!)
                        if let RecoveryOutcome::Hybrid { note, memo, .. } =
                            hybrid_direct::recover_output(&ovk, &orchard_act, entry.as_deref())
                        {
                            let memo_str = memo_prefix_str(&memo);
                            if memo_str == meta.sent_memo {
                                sent_txids.insert(act.txid.clone());
                                sent_entries.push((
                                    act.txid.clone(),
                                    block.height,
                                    note.value().inner(),
                                    meta.sent_fee,
                                    memo_str,
                                ));
                            }
                        }
                    }
                }
                ensure!(
                    sent_entries.len() == 1
                        && sent_entries[0].0 == meta.sent_txid
                        && sent_entries[0].2 == meta.sent_amount,
                    "ovk_hybrid failed to recover Morgan's sent payment"
                );
                ensure!(
                    received_count >= 3,
                    "expected >= 3 received notes (original + change + 2 offline), got {received_count}"
                );
                let expected_bal = meta.saved_balance + offline_received_sum;
                ensure!(
                    spent_or_change_seen == expected_bal,
                    "restored balance mismatch: {spent_or_change_seen} != {expected_bal}"
                );

                // Build Activity list in chronological order without listing Morgan's
                // own change output as a separate received payment.
                let mut history_items: Vec<(u32, serde_json::Value)> = Vec::new();
                let mut activity_net: i128 = 0;
                for (txid, height, val, memo_str) in received_notes {
                    if sent_txids.contains(&txid) {
                        change_notes += 1;
                        continue;
                    }
                    activity_net += i128::from(val);
                    history_items.push((
                        height,
                        json!({
                            "kind": "received",
                            "txid": txid,
                            "height": height,
                            "value": val,
                            "memo": memo_str,
                        }),
                    ));
                }
                for (txid, height, val, fee, memo_str) in &sent_entries {
                    let total_debit = val + fee;
                    activity_net -= i128::from(total_debit);
                    history_items.push((
                        *height,
                        json!({
                            "kind": "sent",
                            "txid": txid,
                            "height": height,
                            "value": val,
                            "fee": fee,
                            "total": total_debit,
                            "memo": memo_str,
                        }),
                    ));
                }
                history_items.sort_by_key(|(h, _)| *h);
                ensure!(
                    activity_net == i128::from(expected_bal),
                    "Activity sum ({activity_net}) != restored balance ({expected_bal})"
                );
                let history: Vec<serde_json::Value> =
                    history_items.into_iter().map(|(_, v)| v).collect();
                let tip_hash = self.rpc.get_block_hash(tip).await?;
                self.morgan = Some(restored);
                let res_acct = self.morgan.as_ref().unwrap();
                Ok(json!({
                    "address": res_acct.address,
                    "uri": res_acct.uri,
                    "digest": res_acct.digest,
                    "balance": expected_bal,
                    "receivedCount": received_count,
                    "receivedPayments": received_count - change_notes,
                    "changeNotes": change_notes,
                    "sentRecovered": sent_entries.len(),
                    "sentAmount": sent_entries[0].2,
                    "sentFee": meta.sent_fee,
                    "sentMemo": sent_entries[0].4,
                    "transactions": history.len(),
                    "notes": history.len(),
                    "expectedNotes": history.len(),
                    "history": history,
                    "savedTxCount": meta.saved_tx_count,
                    "pirRequests": 0,
                    "registryHttp": 0,
                    "rawWireBytes": raw_stats.wire_body_bytes,
                    "zstdWireBytes": zstd_stats.wire_body_bytes,
                    "height": tip,
                    "tip": tip,
                    "tipHash": tip_hash,
                }))
            }

            // ---------------- Case 03: Refused ECDH-only payment & sweep (+ coinbase exemption) ----------------
            "detectRefused" => {
                let sam = Account::from_phrase(&cmd.phrase, &self.net.genesis)?;
                let coin = self.take_coin().await?;
                let tip = self.rpc.get_block_count().await?;
                let next_h = tip + 1;
                let amount = cmd.amount;
                let fee = pr3029_fee(&self.params, next_h, 1, 2, None)?;
                let change = coin.value_zat - amount - fee;

                // Legacy sender sends ECDH-only (4, 0) payment to Sam's hybrid address!
                let (txid, raw) = build_coin_to_ironwood_tx(
                    &self.params,
                    next_h,
                    self.tree.anchor(),
                    &self.miner,
                    &coin,
                    self.alice.hvk.ovk_hybrid(),
                    vec![
                        (
                            sam.recv.address(),
                            amount,
                            memo_from_str("legacy-ecdh-only"),
                        ),
                        (
                            self.alice.hvk.change_receiver().address(),
                            change,
                            memo_from_str("change"),
                        ),
                    ],
                    None,
                )?;
                ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw)).await? == txid);
                let (height, _) = self.mine_one().await?;

                let hits = self
                    .stream
                    .sync_and_scan(&sam.hvk, height, height, ScanMode::Strict1088, false)
                    .await?;
                ensure!(hits.len() == 1);
                let (_, ref act, ref outcome) = hits[0];
                ensure!(
                    !outcome.is_spendable() && outcome.is_refused(),
                    "ECDH-only payment MUST be refused and excluded from spendable balance"
                );
                let refused_note = *outcome.note().context("refused note missing")?;
                ensure!(refused_note.value().inner() == amount);

                // Verify shielded coinbase exemption on the exact same ordinary (4, 0) action.
                let cb = scan_action(
                    &sam.hvk,
                    &act.to_orchard_action()?,
                    None,
                    true,
                    ScanMode::Strict1088,
                );
                ensure!(
                    matches!(cb, ScanOutcome::CreditedCoinbase { .. }) && cb.is_spendable(),
                    "coinbase exemption must be spendable"
                );

                let digest = sam.digest.clone();
                let address = sam.address.clone();
                self.refused = Some(RefusedState {
                    note: refused_note,
                    cmx_hex: act.cmx_hex.clone(),
                    txid: txid.clone(),
                    amount,
                });
                self.sam = Some(sam);
                Ok(json!({
                    "address": address,
                    "digest": digest,
                    "refused": true,
                    "rejected": true,
                    "coinbaseExempt": true,
                    "pending": amount,
                    "amount": amount,
                    "balance": 0,
                    "txid": txid,
                    "height": height,
                    "tip": height,
                    "variant": 0,
                    "fee": fee,
                    "pirRequests": 0,
                }))
            }
            "quoteSweep" => {
                let refused = self.refused.as_ref().context("missing refused note")?;
                let tip = self.rpc.get_block_count().await?;
                let fee = pr3029_fee(&self.params, tip + 1, 0, 2, Some(ENTRY_LEN_STRICT))?;
                let net_amt = refused.amount.checked_sub(fee).context("refused below fee")?;
                Ok(json!({
                    "amount": net_amt,
                    "grossAmount": refused.amount,
                    "fee": fee,
                    "outputs": 2,
                    "logical": 10,
                    "extra": 8,
                    "marginal": 5000,
                    "bytes": ENTRY_LEN_STRICT,
                    "tip": tip,
                }))
            }
            "sweepRefused" => {
                let (sam_sk_bytes, sam_hvk_bytes, sam_digest) = {
                    let sam = self.sam.as_ref().context("missing Sam")?;
                    (*sam.sk.to_bytes(), sam.hvk.to_raw_bytes(), sam.digest.clone())
                };
                let sam_sk = HybridSpendingKey::from_bytes(sam_sk_bytes)
                    .map_err(|e| anyhow!("sam sk: {e}"))?;
                let sam_hvk = HybridViewingKey::from_raw_bytes(sam_hvk_bytes.as_slice())
                    .map_err(|e| anyhow!("sam hvk: {e}"))?;
                let refused = self.refused.take().context("missing refused note")?;
                let cmx_bytes: [u8; 32] = hex::decode(&refused.cmx_hex)?
                    .try_into()
                    .map_err(|_| anyhow!("bad cmx"))?;
                let path = self.tree.witness_for_cmx(cmx_bytes)?;
                let tip = self.rpc.get_block_count().await?;
                let next_h = tip + 1;
                let fee = pr3029_fee(&self.params, next_h, 0, 2, Some(ENTRY_LEN_STRICT))?;
                let net_amt = refused.amount - fee;
                let (txid, raw) = build_ironwood_hybrid_spend_tx(
                    &self.params,
                    next_h,
                    self.tree.anchor(),
                    &sam_sk,
                    &sam_hvk,
                    refused.note,
                    path,
                    DeliveryMode::Strict1088,
                    vec![(
                        sam_hvk.change_receiver(),
                        net_amt,
                        memo_from_str("swept-hybrid"),
                        None,
                    )],
                    fee,
                )?;
                ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw)).await? == txid);
                let (height, tip_hash) = self.mine_one().await?;

                let swept_hits = self
                    .stream
                    .sync_and_scan(&sam_hvk, height, height, ScanMode::Strict1088, true)
                    .await?;
                ensure!(swept_hits.len() == 1);
                match &swept_hits[0].2 {
                    ScanOutcome::CreditedHybrid { note, memo, .. } => {
                        ensure!(note.value().inner() == net_amt);
                        ensure!(memo_prefix_str(memo) == "swept-hybrid");
                    }
                    other => bail!("expected CreditedHybrid after sweep, got {other:?}"),
                }
                Ok(json!({
                    "txid": txid,
                    "funding": refused.txid,
                    "height": height,
                    "tip": height,
                    "tipHash": tip_hash,
                    "amount": net_amt,
                    "grossAmount": refused.amount,
                    "fee": fee,
                    "balance": net_amt,
                    "variant": 2,
                    "bytes": ENTRY_LEN_STRICT,
                    "outputs": 2,
                    "logical": 10,
                    "extra": 8,
                    "marginal": 5000,
                    "coinbaseExempt": true,
                    "digest": sam_digest,
                    "pirRequests": 0,
                }))
            }

            // ---------------- Case 04: Mixed 1,120 B transaction interop ----------------
            "quoteMixed" => {
                let carol = Account::from_phrase(&cmd.phrase, &self.net.genesis)?;
                let tip = self.rpc.get_block_count().await?;
                let fee = pr3029_fee(&self.params, tip + 1, 1, 3, Some(ENTRY_LEN_INTEROP_DISCOVERY))?;
                let bob_amt = cmd.amount;
                let carol_amt = bob_amt / 2;
                self.carol = Some(carol);
                Ok(json!({
                    "outputs": 3,
                    "logical": 19,
                    "ironwoodLogical": 18,
                    "inputLogical": 1,
                    "extra": 15,
                    "marginal": 5000,
                    "fee": fee,
                    "pq": bob_amt,
                    "pirAmount": carol_amt,
                    "bytes": ENTRY_LEN_INTEROP_DISCOVERY,
                    "tip": tip,
                }))
            }
            "sendMixed" => {
                let (bob_recv, carol_recv, carol_addr, bob_addr) = {
                    let bob = self.bob.as_ref().context("missing Bob")?;
                    let carol = self.carol.as_ref().context("missing Carol")?;
                    (
                        bob.recv.clone(),
                        carol.recv.clone(),
                        carol.recv.address(),
                        bob.recv.address(),
                    )
                };
                let coin = self.take_coin().await?;
                let tip = self.rpc.get_block_count().await?;
                let next_h = tip + 1;
                let fee = pr3029_fee(&self.params, next_h, 1, 3, Some(ENTRY_LEN_INTEROP_DISCOVERY))?;
                let bob_amt = cmd.amount;
                let carol_amt = bob_amt / 2;
                let change = coin.value_zat - bob_amt - carol_amt - fee;

                let scheme = MlKem768DeliveryScheme::new(
                    DeliveryMode::Interop1120,
                    vec![
                        RequestedOutput::hybrid(bob_recv.clone()),
                        RequestedOutput::hybrid_with_aux(carol_recv.clone(), carol_aux()),
                        RequestedOutput::hybrid(self.alice.hvk.change_receiver()),
                    ],
                )?;
                let (txid, raw) = build_coin_to_ironwood_tx(
                    &self.params,
                    next_h,
                    self.tree.anchor(),
                    &self.miner,
                    &coin,
                    self.alice.hvk.ovk_hybrid(),
                    vec![
                        (bob_addr, bob_amt, memo_from_str("mixed-bob-direct")),
                        (carol_addr, carol_amt, memo_from_str("mixed-carol-pir")),
                        (
                            self.alice.hvk.change_receiver().address(),
                            change,
                            memo_from_str("change"),
                        ),
                    ],
                    Some(scheme),
                )?;
                ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw)).await? == txid);
                let (height, _) = self.mine_one().await?;

                let pub_info = self.net.publish_discovery(height, height).await?;
                let pir_url = pub_info["pirUrl"]
                    .as_str()
                    .context("missing pirUrl")?
                    .to_owned();
                let anchor_height =
                    u32::try_from(pub_info["anchorHeight"].as_u64().context("missing anchorHeight")?)?;
                let anchor_hash: [u8; 32] =
                    hex::decode(pub_info["anchorHash"].as_str().context("missing anchorHash")?)?
                        .try_into()
                        .map_err(|_| anyhow!("bad anchor hash"))?;

                self.mixed_tx = Some((
                    txid.clone(),
                    height,
                    bob_amt,
                    carol_amt,
                    pir_url,
                    anchor_hash,
                    anchor_height,
                ));
                Ok(json!({
                    "txid": txid,
                    "height": height,
                    "tip": height,
                    "amount": bob_amt + carol_amt,
                    "pq": bob_amt,
                    "pirAmount": carol_amt,
                    "change": change,
                    "fee": fee,
                    "outputs": 3,
                    "logical": 19,
                    "ironwoodLogical": 18,
                    "inputLogical": 1,
                    "extra": 15,
                    "marginal": 5000,
                    "bytes": ENTRY_LEN_INTEROP_DISCOVERY,
                    "variant": 2,
                }))
            }
            "receiveMixedDirect" => {
                let bob = self.bob.as_ref().context("missing Bob")?;
                let (txid, height, bob_amt, ..) =
                    self.mixed_tx.as_ref().context("missing mixed tx")?.clone();
                self.stream.reset_stats();
                let hits = self
                    .stream
                    .sync_and_scan(&bob.hvk, height, height, ScanMode::Interop1120, true)
                    .await?;
                let stats = self.stream.stats();
                ensure!(hits.len() == 1);
                ensure!(hits[0].1.txid == txid);
                match &hits[0].2 {
                    ScanOutcome::CreditedHybrid { note, memo, .. } => {
                        ensure!(note.value().inner() == bob_amt);
                        ensure!(memo_prefix_str(memo) == "mixed-bob-direct");
                    }
                    other => bail!("expected Bob CreditedHybrid, got {other:?}"),
                }
                self.bob_settled_balance += bob_amt;
                let tip = self.rpc.get_block_count().await?;
                Ok(json!({
                    "txid": txid,
                    "height": height,
                    "tip": tip,
                    "amount": bob_amt,
                    "balance": bob_amt,
                    "pirRequests": 0,
                    "deliveryLen": ENTRY_LEN_INTEROP_DISCOVERY,
                    "wireBytes": stats.wire_body_bytes,
                    "digest": bob.digest,
                }))
            }
            "receiveMixedPir" => {
                let carol = self.carol.as_ref().context("missing Carol")?;
                let (txid, height, _, carol_amt, pir_url, anchor_hash, anchor_height) =
                    self.mixed_tx.as_ref().context("missing mixed tx")?.clone();

                let before = self.net.stats().await?;
                let engine = DiscoveryPirEngine::native_p8(self.net.genesis);
                let mut pir_client = DiscoveryPirClient::new_http(&pir_url, engine)?;
                let carol_tag = DiscoveryTag::from_bytes(CAROL_TAG_BYTES);
                let entries = pir_client
                    .query_verified_tag(0, carol_tag, anchor_height, &anchor_hash)
                    .await?;
                let after = self.net.stats().await?;
                ensure!(entries.len() == 1, "expected 1 PIR entry for Carol");
                let found = &entries[0];
                let payload = DiscoveryPayload1120 {
                    kem_ct: found.kem_ciphertext,
                    tag: *found.tag.as_bytes(),
                    hint: found.hint,
                }
                .to_bytes();

                let proof = self
                    .stream
                    .fetch_entry_proof(&txid, found.action_index)
                    .await?;
                let siblings: Vec<[u8; 32]> = proof
                    .sibling_entry_hashes_hex
                    .iter()
                    .map(|s| hex::decode(s).unwrap().try_into().unwrap())
                    .collect();
                let expected_digest: [u8; 32] = hex::decode(&proof.delivery_digest_hex)?
                    .try_into()
                    .map_err(|_| anyhow!("bad digest"))?;
                verify_delivery_entry_against_digest(
                    ENTRY_LEN_INTEROP_DISCOVERY as u32,
                    found.action_index,
                    &payload,
                    &siblings,
                    &expected_digest,
                )?;

                let blocks = self.stream.fetch_full(height, height, false).await?;
                let act = blocks[0]
                    .actions
                    .iter()
                    .find(|a| a.txid == txid && a.action_index == found.action_index)
                    .context("Carol action missing in block")?;
                match scan_action(
                    &carol.hvk,
                    &act.to_orchard_action()?,
                    Some(&payload),
                    false,
                    ScanMode::Interop1120,
                ) {
                    ScanOutcome::CreditedHybrid { note, memo, .. } => {
                        ensure!(note.value().inner() == carol_amt);
                        ensure!(memo_prefix_str(&memo) == "mixed-carol-pir");
                    }
                    other => bail!("expected Carol CreditedHybrid, got {other:?}"),
                }

                let q_delta = after["pirTraffic"]["queryRequests"].as_u64().unwrap_or(0)
                    - before["pirTraffic"]["queryRequests"].as_u64().unwrap_or(0);
                let b_delta = after["pirTraffic"]["wireBytes"].as_u64().unwrap_or(0)
                    - before["pirTraffic"]["wireBytes"].as_u64().unwrap_or(0);
                let tip = self.rpc.get_block_count().await?;
                let tip_hash = self.rpc.get_block_hash(tip).await?;
                Ok(json!({
                    "txid": txid,
                    "height": height,
                    "tip": tip,
                    "tipHash": tip_hash,
                    "amount": carol_amt,
                    "balance": carol_amt,
                    "discoveryRequests": q_delta.max(1),
                    "pirWireBytes": b_delta,
                    "deliveryLen": ENTRY_LEN_INTEROP_DISCOVERY,
                    "digest": carol.digest,
                }))
            }

            // ---------------- Case 05: High-volume sync comparison ----------------
            "mineBurst" => {
                let (bob_recv, carol_recv, bob_addr, carol_addr) = {
                    let bob = self.bob.as_ref().context("missing Bob")?;
                    let carol = self.carol.as_ref().context("missing Carol")?;
                    (
                        bob.recv.clone(),
                        carol.recv.clone(),
                        bob.recv.address(),
                        carol.recv.address(),
                    )
                };
                let start_height = self.rpc.get_block_count().await? + 1;
                let tx_count = 4u32;
                let per_bob = 30_000u64;
                let per_carol = 20_000u64;

                for i in 0..tx_count {
                    let coin = self.take_coin().await?;
                    let next_h = start_height + i;
                    let fee = pr3029_fee(&self.params, next_h, 1, 3, Some(ENTRY_LEN_INTEROP_DISCOVERY))?;
                    let change = coin.value_zat - per_bob - per_carol - fee;
                    let scheme = MlKem768DeliveryScheme::new(
                        DeliveryMode::Interop1120,
                        vec![
                            RequestedOutput::hybrid(bob_recv.clone()),
                            RequestedOutput::hybrid_with_aux(carol_recv.clone(), carol_aux()),
                            RequestedOutput::hybrid(self.alice.hvk.change_receiver()),
                        ],
                    )?;
                    let (txid, raw) = build_coin_to_ironwood_tx(
                        &self.params,
                        next_h,
                        self.tree.anchor(),
                        &self.miner,
                        &coin,
                        self.alice.hvk.ovk_hybrid(),
                        vec![
                            (
                                bob_addr,
                                per_bob,
                                memo_from_str(&format!("burst-bob-{i}")),
                            ),
                            (
                                carol_addr,
                                per_carol,
                                memo_from_str(&format!("burst-carol-{i}")),
                            ),
                            (
                                self.alice.hvk.change_receiver().address(),
                                change,
                                memo_from_str("change"),
                            ),
                        ],
                        Some(scheme),
                    )?;
                    ensure!(self.rpc.send_raw_transaction(&hex::encode(&raw)).await? == txid);
                    let _ = self.mine_one().await?;
                }
                let end_height = self.rpc.get_block_count().await?;
                let pub_info = self.net.publish_discovery(start_height, end_height).await?;
                let pir_url = pub_info["pirUrl"]
                    .as_str()
                    .context("missing pirUrl")?
                    .to_owned();
                let anchor_height =
                    u32::try_from(pub_info["anchorHeight"].as_u64().context("missing anchorHeight")?)?;
                let anchor_hash: [u8; 32] =
                    hex::decode(pub_info["anchorHash"].as_str().context("missing anchorHash")?)?
                        .try_into()
                        .map_err(|_| anyhow!("bad anchor hash"))?;

                self.burst = Some(BurstState {
                    start_height,
                    end_height,
                    tx_count,
                    action_count: tx_count * 3,
                    bob_expected: per_bob * u64::from(tx_count),
                    carol_expected: per_carol * u64::from(tx_count),
                    pir_url,
                    anchor_height,
                    anchor_hash,
                    direct_raw_bytes: 0,
                    direct_zstd_bytes: 0,
                    direct_ms: 0,
                    direct_found: 0,
                    pir_wire_bytes: 0,
                    pir_stream_bytes: 0,
                    pir_queries: 0,
                    pir_ms: 0,
                    pir_found: 0,
                });
                Ok(json!({
                    "burstStart": start_height,
                    "burstEnd": end_height,
                    "burstBlocks": end_height - start_height + 1,
                    "burstTxs": tx_count,
                    "burstActions": tx_count * 3,
                    "amount": per_bob * u64::from(tx_count),
                    "height": end_height,
                    "tip": end_height,
                }))
            }
            "runDirectSync" => {
                let bob = self.bob.as_ref().context("missing Bob")?;
                let burst = self.burst.as_mut().context("missing burst")?;

                // Measure uncompressed stream sync + trial decrypt
                self.stream.reset_stats();
                self.stream.set_zstd_level(None);
                let t0 = Instant::now();
                let hits = self
                    .stream
                    .sync_and_scan(
                        &bob.hvk,
                        burst.start_height,
                        burst.end_height,
                        ScanMode::Interop1120,
                        true,
                    )
                    .await?;
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                let raw_stats = self.stream.stats();

                // Measure zstd(3) wire bytes over exact same blocks
                self.stream.reset_stats();
                self.stream.set_zstd_level(Some(3));
                let _ = self
                    .stream
                    .fetch_full(burst.start_height, burst.end_height, true)
                    .await?;
                let zstd_stats = self.stream.stats();
                self.stream.set_zstd_level(None);

                let total: u64 = hits
                    .iter()
                    .filter_map(|(_, _, o)| o.note().map(|n| n.value().inner()))
                    .sum();
                ensure!(
                    hits.len() == burst.tx_count as usize && total == burst.bob_expected,
                    "direct burst mismatch: {} hits / {total} zat",
                    hits.len()
                );
                burst.direct_raw_bytes = raw_stats.wire_body_bytes;
                burst.direct_zstd_bytes = zstd_stats.wire_body_bytes;
                burst.direct_ms = elapsed_ms.max(1);
                burst.direct_found = hits.len() as u32;
                let tip = self.rpc.get_block_count().await?;
                Ok(json!({
                    "burstStart": burst.start_height,
                    "burstEnd": burst.end_height,
                    "burstBlocks": burst.end_height - burst.start_height + 1,
                    "burstActions": burst.action_count,
                    "directRawBytes": burst.direct_raw_bytes,
                    "directZstdBytes": burst.direct_zstd_bytes,
                    "directMs": burst.direct_ms,
                    "directFound": burst.direct_found,
                    "amount": total,
                    "height": burst.end_height,
                    "tip": tip,
                }))
            }
            "runPirSync" => {
                let carol = self.carol.as_ref().context("missing Carol")?;
                let burst = self.burst.as_mut().context("missing burst")?;

                let before = self.net.stats().await?;
                self.stream.reset_stats();
                self.stream.set_zstd_level(None);
                let t0 = Instant::now();
                let engine = DiscoveryPirEngine::native_p8(self.net.genesis);
                let mut pir_client = DiscoveryPirClient::new_http(&burst.pir_url, engine)?;
                let carol_tag = DiscoveryTag::from_bytes(CAROL_TAG_BYTES);
                let entries = pir_client
                    .query_verified_tag(0, carol_tag, burst.anchor_height, &burst.anchor_hash)
                    .await?;
                let blocks = self
                    .stream
                    .fetch_full(burst.start_height, burst.end_height, false)
                    .await?;
                let stream_stats = self.stream.stats();
                let mut found_sum = 0u64;
                for entry in &entries {
                    let payload = DiscoveryPayload1120 {
                        kem_ct: entry.kem_ciphertext,
                        tag: *entry.tag.as_bytes(),
                        hint: entry.hint,
                    }
                    .to_bytes();
                    let block = blocks
                        .iter()
                        .find(|b| b.height == entry.height)
                        .context("burst block missing")?;
                    let act = block
                        .actions
                        .iter()
                        .find(|a| a.tx_index == entry.tx_index && a.action_index == entry.action_index)
                        .context("burst action missing")?;
                    if let ScanOutcome::CreditedHybrid { note, .. } = scan_action(
                        &carol.hvk,
                        &act.to_orchard_action()?,
                        Some(&payload),
                        false,
                        ScanMode::Interop1120,
                    ) {
                        found_sum += note.value().inner();
                    }
                }
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                let after = self.net.stats().await?;
                ensure!(
                    entries.len() == burst.tx_count as usize && found_sum == burst.carol_expected,
                    "PIR burst mismatch: {} entries / {found_sum} zat",
                    entries.len()
                );

                burst.pir_queries = after["pirTraffic"]["queryRequests"].as_u64().unwrap_or(0)
                    - before["pirTraffic"]["queryRequests"].as_u64().unwrap_or(0);
                burst.pir_wire_bytes = after["pirTraffic"]["wireBytes"].as_u64().unwrap_or(0)
                    - before["pirTraffic"]["wireBytes"].as_u64().unwrap_or(0);
                burst.pir_stream_bytes = stream_stats.wire_body_bytes;
                burst.pir_ms = elapsed_ms.max(1);
                burst.pir_found = entries.len() as u32;
                let tip = self.rpc.get_block_count().await?;
                let tip_hash = self.rpc.get_block_hash(tip).await?;
                Ok(json!({
                    "burstStart": burst.start_height,
                    "burstEnd": burst.end_height,
                    "burstBlocks": burst.end_height - burst.start_height + 1,
                    "burstActions": burst.action_count,
                    "pirWireBytes": burst.pir_wire_bytes,
                    "pirStreamBytes": burst.pir_stream_bytes,
                    "pirTotalBytes": burst.pir_wire_bytes + burst.pir_stream_bytes,
                    "pirQueries": burst.pir_queries.max(1),
                    "pirMs": burst.pir_ms,
                    "pirFound": burst.pir_found,
                    "amount": found_sum,
                    "height": burst.end_height,
                    "tip": tip,
                    "tipHash": tip_hash,
                }))
            }
            "syncSummary" => {
                let burst = self.burst.as_ref().context("missing burst")?;
                let tip = self.rpc.get_block_count().await?;
                let tip_hash = self.rpc.get_block_hash(tip).await?;
                Ok(json!({
                    "burstStart": burst.start_height,
                    "burstEnd": burst.end_height,
                    "burstBlocks": burst.end_height - burst.start_height + 1,
                    "burstTxs": burst.tx_count,
                    "burstActions": burst.action_count,
                    "directRawBytes": burst.direct_raw_bytes,
                    "directZstdBytes": burst.direct_zstd_bytes,
                    "directMs": burst.direct_ms,
                    "directFound": burst.direct_found,
                    "pirWireBytes": burst.pir_wire_bytes,
                    "pirStreamBytes": burst.pir_stream_bytes,
                    "pirTotalBytes": burst.pir_wire_bytes + burst.pir_stream_bytes,
                    "pirQueries": burst.pir_queries.max(1),
                    "pirMs": burst.pir_ms,
                    "pirFound": burst.pir_found,
                    "balance": burst.bob_expected,
                    "amount": burst.bob_expected,
                    "height": burst.end_height,
                    "tip": tip,
                    "tipHash": tip_hash,
                }))
            }
            "agree" => {
                let tip = self.rpc.get_block_count().await?;
                let tip_hash = self.rpc.get_block_hash(tip).await?;
                Ok(json!({
                    "height": tip,
                    "tip": tip,
                    "hash": tip_hash,
                }))
            }
            other => bail!("unknown wallet operation: {other}"),
        }
    }
}
