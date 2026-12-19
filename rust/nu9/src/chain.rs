//! Live `zakurad` PR #3029 Ironwood commitment tree tracking and v7 transaction builders.
use std::convert::Infallible;

use anyhow::{Result, anyhow};
use hybrid_direct::{
    DeliveryMode, HybridSpendingKey, HybridViewingKey, MlKem768DeliveryScheme, RequestedOutput,
};
use incrementalmerkletree::{frontier::CommitmentTree, witness::IncrementalWitness};
use orchard::{
    Address, Note,
    keys::{OutgoingViewingKey, SpendAuthorizingKey},
    note::ExtractedNoteCommitment,
    tree::{Anchor, MerkleHashOrchard, MerklePath},
};
use crate::rpc::RpcNode;
use zakura_pir_adapter::{
    LocalRegtestParams, TestMinerKey, TransparentCoin,
    pr3029_ironwood_logical_actions,
};
use zcash_primitives::transaction::{
    TxVersion,
    builder::{BuildConfig, Builder, BundlePadding},
    fees::{FeeRule as _, transparent::InputSize, zip317::FeeRule},
};
use zcash_protocol::{consensus::BlockHeight, memo::MemoBytes, value::Zatoshis};
use zcash_transparent::{builder::TransparentSigningSet, bundle::TxOut};

/// Satisfies the builder's Sapling prover bounds (our demo builds no Sapling bundles).
pub struct NoSaplingProver;

impl sapling::prover::SpendProver for NoSaplingProver {
    type Proof = Infallible;

    fn prepare_circuit(
        _: sapling::ProofGenerationKey,
        _: sapling::Diversifier,
        _: sapling::Rseed,
        _: sapling::value::NoteValue,
        _: jubjub::Fr,
        _: sapling::value::ValueCommitTrapdoor,
        _: bls12_381::Scalar,
        _: sapling::MerklePath,
    ) -> Option<sapling::circuit::Spend> {
        unreachable!("no Sapling spends")
    }

    fn create_proof<R: rand::Rng>(&self, _: sapling::circuit::Spend, _: &mut R) -> Self::Proof {
        unreachable!("no Sapling spends")
    }

    fn encode_proof(proof: Self::Proof) -> sapling::bundle::GrothProofBytes {
        match proof {}
    }
}

impl sapling::prover::OutputProver for NoSaplingProver {
    type Proof = Infallible;

    fn prepare_circuit(
        _: &sapling::keys::EphemeralSecretKey,
        _: sapling::PaymentAddress,
        _: jubjub::Fr,
        _: sapling::value::NoteValue,
        _: sapling::value::ValueCommitTrapdoor,
    ) -> sapling::circuit::Output {
        unreachable!("no Sapling outputs")
    }

    fn create_proof<R: rand::Rng>(&self, _: sapling::circuit::Output, _: &mut R) -> Self::Proof {
        unreachable!("no Sapling outputs")
    }

    fn encode_proof(proof: Self::Proof) -> sapling::bundle::GrothProofBytes {
        match proof {}
    }
}

pub fn memo_from_str(s: &str) -> MemoBytes {
    let mut raw = [0u8; 512];
    let bytes = s.as_bytes();
    let n = bytes.len().min(512);
    raw[..n].copy_from_slice(&bytes[..n]);
    MemoBytes::from_bytes(&raw).expect("512-byte memo valid")
}

pub fn memo_prefix_str(memo: &[u8; 512]) -> String {
    let end = memo.iter().position(|&b| b == 0).unwrap_or(512);
    String::from_utf8_lossy(&memo[..end]).into_owned()
}

pub fn pr3029_fee(
    params: &LocalRegtestParams,
    height: u32,
    transparent_inputs: usize,
    ironwood_actions: usize,
    entry_len: Option<usize>,
) -> Result<u64> {
    let logical = pr3029_ironwood_logical_actions(ironwood_actions.max(2), entry_len);
    let inputs = vec![InputSize::STANDARD_P2PKH; transparent_inputs];
    let fee = FeeRule::standard()
        .fee_required(
            params,
            BlockHeight::from_u32(height),
            inputs,
            std::iter::empty::<usize>(),
            0,
            0,
            0,
            logical,
        )
        .map_err(|e| anyhow!("fee calc failed: {e:?}"))?;
    Ok(u64::from(fee))
}

/// Tracks the Ironwood note commitment tree across mined blocks fetched from `zakurad`.
pub struct IronwoodTreeTracker {
    tree: CommitmentTree<MerkleHashOrchard, 32>,
    commitments: Vec<(u32, String, MerkleHashOrchard)>,
    synced_to: u32,
}

impl Default for IronwoodTreeTracker {
    fn default() -> Self {
        Self {
            tree: CommitmentTree::empty(),
            commitments: Vec::new(),
            synced_to: 0,
        }
    }
}

impl IronwoodTreeTracker {
    pub async fn sync_to(&mut self, node: &RpcNode, target: u32) -> Result<()> {
        if target <= self.synced_to {
            return Ok(());
        }
        let start = self.synced_to + 1;
        for h in start..=target {
            let block = node.get_block_v2_by_height(h).await?;
            self.add_block_json(&block)?;
            self.synced_to = h;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn synced_to(&self) -> u32 {
        self.synced_to
    }

    fn add_block_json(&mut self, block_json: &serde_json::Value) -> Result<()> {
        let height = u32::try_from(
            block_json["height"]
                .as_u64()
                .ok_or_else(|| anyhow!("block missing height"))?,
        )?;
        let txs = block_json["tx"]
            .as_array()
            .ok_or_else(|| anyhow!("block missing tx array"))?;
        for tx in txs {
            let Some(actions) = tx["ironwood"]["actions"].as_array() else {
                continue;
            };
            let txid = tx["txid"].as_str().unwrap_or("").to_owned();
            for a in actions {
                let cmx_hex = a["cmx"]
                    .as_str()
                    .ok_or_else(|| anyhow!("action missing cmx"))?;
                let cmx_bytes: [u8; 32] = hex::decode(cmx_hex)?
                    .try_into()
                    .map_err(|_| anyhow!("cmx not 32 bytes"))?;
                let cmx = Option::from(ExtractedNoteCommitment::from_bytes(&cmx_bytes))
                    .ok_or_else(|| anyhow!("invalid cmx"))?;
                let leaf = MerkleHashOrchard::from_cmx(&cmx);
                self.tree
                    .append(leaf)
                    .map_err(|_| anyhow!("Ironwood tree full"))?;
                self.commitments.push((height, txid.clone(), leaf));
            }
        }
        Ok(())
    }

    pub fn anchor(&self) -> Anchor {
        self.tree.root().into()
    }

    pub fn witness_for_cmx(&self, target_cmx: [u8; 32]) -> Result<MerklePath> {
        let target_opt = Option::from(ExtractedNoteCommitment::from_bytes(&target_cmx))
            .ok_or_else(|| anyhow!("invalid target cmx"))?;
        let target_leaf = MerkleHashOrchard::from_cmx(&target_opt);

        let mut tree = CommitmentTree::<MerkleHashOrchard, 32>::empty();
        let mut witness: Option<IncrementalWitness<MerkleHashOrchard, 32>> = None;
        for (_, _, leaf) in &self.commitments {
            match &mut witness {
                None => {
                    tree.append(*leaf)
                        .map_err(|_| anyhow!("tree append failed"))?;
                    if *leaf == target_leaf {
                        witness = IncrementalWitness::from_tree(tree.clone());
                    }
                }
                Some(w) => {
                    w.append(*leaf)
                        .map_err(|_| anyhow!("witness append failed"))?;
                }
            }
        }
        let witness = witness.ok_or_else(|| anyhow!("cmx not found in commitment tree"))?;
        witness
            .path()
            .ok_or_else(|| anyhow!("witness has no path"))
            .map(Into::into)
    }
}

/// Builds a v7 transaction spending one transparent P2PKH coinbase coin into one or more
/// Ironwood outputs (with or without a delivery scheme).
#[allow(clippy::too_many_arguments)]
pub fn build_coin_to_ironwood_tx(
    params: &LocalRegtestParams,
    height: u32,
    anchor: Anchor,
    miner: &TestMinerKey,
    coin: &TransparentCoin,
    ovk: OutgoingViewingKey,
    outputs: Vec<(Address, u64, MemoBytes)>,
    delivery: Option<MlKem768DeliveryScheme>,
) -> Result<(String, Vec<u8>)> {
    let mut builder = Builder::new(
        *params,
        BlockHeight::from_u32(height),
        BuildConfig::Standard {
            sapling_anchor: None,
            orchard_anchor: None,
            ironwood_anchor: Some(anchor),
            orchard_padding: BundlePadding::DEFAULT,
            ironwood_padding: BundlePadding::DEFAULT,
        },
    );
    builder
        .propose_version::<Infallible>(TxVersion::V7)
        .map_err(|e| anyhow!("propose v7 failed: {e:?}"))?;
    if let Some(scheme) = delivery {
        builder
            .enable_ironwood_delivery::<Infallible>(Box::new(scheme))
            .map_err(|e| anyhow!("enable_ironwood_delivery failed: {e:?}"))?;
    }

    let mut signing_set = TransparentSigningSet::new();
    signing_set.add_key(miner.secret);
    builder
        .add_transparent_p2pkh_input(
            miner.pubkey,
            coin.outpoint.clone(),
            TxOut::new(
                Zatoshis::from_u64(coin.value_zat)?,
                miner.transparent_address().script().into(),
            ),
        )
        .map_err(|e| anyhow!("add transparent input failed: {e:?}"))?;

    for (addr, value_zat, memo) in outputs {
        builder
            .add_ironwood_output::<Infallible>(
                Some(ovk.clone()),
                addr,
                Zatoshis::from_u64(value_zat)?,
                memo,
            )
            .map_err(|e| anyhow!("add ironwood output failed: {e:?}"))?;
    }

    let built = builder
        .build(
            &signing_set,
            &[],
            &[],
            rand::rng(),
            &NoSaplingProver,
            &NoSaplingProver,
            &FeeRule::standard(),
        )
        .map_err(|e| anyhow!("build tx failed: {e:?}"))?;

    let mut raw_bytes = Vec::new();
    built.transaction().write(&mut raw_bytes)?;
    Ok((built.transaction().txid().to_string(), raw_bytes))
}

/// Builds a v7 `(4, 2)` transaction spending one Ironwood note into one or more hybrid outputs
/// (plus automatic shielded change back to `sender_hvk.change_receiver()` if `change > 0`).
#[allow(clippy::too_many_arguments)]
pub fn build_ironwood_hybrid_spend_tx(
    params: &LocalRegtestParams,
    height: u32,
    anchor: Anchor,
    sender_sk: &HybridSpendingKey,
    sender_hvk: &HybridViewingKey,
    spend_note: Note,
    merkle_path: MerklePath,
    mode: DeliveryMode,
    outputs: Vec<(hybrid_direct::HybridReceiver, u64, MemoBytes, Option<[u8; 32]>)>,
    fee: u64,
) -> Result<(String, Vec<u8>)> {
    let total_out: u64 = outputs.iter().map(|(_, v, _, _)| *v).sum();
    let change = spend_note
        .value()
        .inner()
        .checked_sub(total_out + fee)
        .ok_or_else(|| anyhow!("insufficient spend balance"))?;

    let mut builder = Builder::new(
        *params,
        BlockHeight::from_u32(height),
        BuildConfig::Standard {
            sapling_anchor: None,
            orchard_anchor: None,
            ironwood_anchor: Some(anchor),
            orchard_padding: BundlePadding::DEFAULT,
            ironwood_padding: BundlePadding::DEFAULT,
        },
    );
    builder
        .propose_version::<Infallible>(TxVersion::V7)
        .map_err(|e| anyhow!("propose v7 failed: {e:?}"))?;

    let mut requested = Vec::with_capacity(outputs.len() + usize::from(change > 0));
    for (recv, _, _, aux) in &outputs {
        if let Some(aux_bytes) = aux {
            requested.push(RequestedOutput::hybrid_with_aux(recv.clone(), *aux_bytes));
        } else {
            requested.push(RequestedOutput::hybrid(recv.clone()));
        }
    }
    let change_recv = sender_hvk.change_receiver();
    if change > 0 {
        requested.push(RequestedOutput::hybrid(change_recv.clone()));
    }
    let scheme = MlKem768DeliveryScheme::new(mode, requested)?;
    builder
        .enable_ironwood_delivery::<Infallible>(Box::new(scheme))
        .map_err(|e| anyhow!("enable delivery failed: {e:?}"))?;

    builder
        .add_ironwood_spend::<Infallible>(sender_hvk.fvk().clone(), spend_note, merkle_path)
        .map_err(|e| anyhow!("add ironwood spend failed: {e:?}"))?;

    let ovk = sender_hvk.ovk_hybrid();
    for (recv, val, memo, _) in outputs {
        builder
            .add_ironwood_output::<Infallible>(
                Some(ovk.clone()),
                recv.address(),
                Zatoshis::from_u64(val)?,
                memo,
            )
            .map_err(|e| anyhow!("add ironwood output failed: {e:?}"))?;
    }
    if change > 0 {
        builder
            .add_ironwood_output::<Infallible>(
                Some(ovk),
                change_recv.address(),
                Zatoshis::from_u64(change)?,
                memo_from_str("change"),
            )
            .map_err(|e| anyhow!("add change output failed: {e:?}"))?;
    }

    let sak = SpendAuthorizingKey::from(sender_sk.as_orchard());
    let built = builder
        .build(
            &TransparentSigningSet::new(),
            &[],
            &[sak],
            rand::rng(),
            &NoSaplingProver,
            &NoSaplingProver,
            &FeeRule::standard(),
        )
        .map_err(|e| anyhow!("build spend tx failed: {e:?}"))?;

    let mut raw_bytes = Vec::new();
    built.transaction().write(&mut raw_bytes)?;
    Ok((built.transaction().txid().to_string(), raw_bytes))
}
