mod rpc_history;

#[cfg(test)]
use std::cell::{Cell, RefCell};
#[cfg(not(test))]
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Mutex, OnceLock,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use zcash_client_backend::proto::service::LightdInfo;
use zcash_protocol::consensus::{
    BlockHeight, BranchId, Network, NetworkType, NetworkUpgrade, Parameters,
};

// Keep ordinary regtest builds Orchard-only unless an Ironwood E2E explicitly
// configures a controlled activation height.
const DEFAULT_REGTEST_NU6_3_ACTIVATION_HEIGHT: u32 = u32::MAX;
#[cfg(not(test))]
static REGTEST_NU6_3_ACTIVATION_HEIGHT: AtomicU32 =
    AtomicU32::new(DEFAULT_REGTEST_NU6_3_ACTIVATION_HEIGHT);

// NU7 stays inactive on regtest unless an NU7 E2E configures its height.
const DEFAULT_REGTEST_NU7_ACTIVATION_HEIGHT: u32 = u32::MAX;
#[cfg(not(test))]
static REGTEST_NU7_ACTIVATION_HEIGHT: AtomicU32 =
    AtomicU32::new(DEFAULT_REGTEST_NU7_ACTIVATION_HEIGHT);

const UNSET_RPC_HEIGHT: u32 = u32::MAX;
const NETWORK_COUNT: usize = 3;
const UPGRADE_COUNT: usize = 12;
const RPC_UPGRADE_CHECK_INTERVAL: Duration = Duration::from_secs(60);

const UPGRADES_IN_ORDER: [NetworkUpgrade; UPGRADE_COUNT] = [
    NetworkUpgrade::Overwinter,
    NetworkUpgrade::Sapling,
    NetworkUpgrade::Blossom,
    NetworkUpgrade::Heartwood,
    NetworkUpgrade::Canopy,
    NetworkUpgrade::Nu5,
    NetworkUpgrade::Nu6,
    NetworkUpgrade::Nu6_1,
    NetworkUpgrade::Nu6_2,
    NetworkUpgrade::Nu6_3,
    NetworkUpgrade::Nu7,
    NetworkUpgrade::Nu8,
];

/// Compiled-in upgrades whose activation height may be learned from the active
/// server's `GetLightdInfo` reply when the network has no static height.
///
/// Once `zakura-protocol` includes `NetworkUpgrade::Nu8` (branch ID
/// `0x42e13092`, `zakura-core/common#787`) with `activation_height = None` on
/// Mainnet/Testnet, adding `NetworkUpgrade::Nu8` here lets shipped Vizor builds
/// adopt an emergency NU8 activation without waiting on an app store release.
///
/// Security invariants enforced by [`WalletNetwork::observe_lightd_info`]:
/// - Allowlist only: unknown branch IDs and unlisted upgrades are ignored, so
///   a server cannot direct signing to a foreign chain or fork.
/// - Forward only: static heights are immutable, and RPC-learned heights must
///   strictly follow every prior upgrade height and never roll backward on the
///   same or a lagging server.
const ALLOWLISTED_RPC_UPGRADES: &[NetworkUpgrade] = &[NetworkUpgrade::Nu8];

#[derive(Default)]
struct RpcUpgradeMeta {
    override_endpoint: Option<String>,
    override_observed_tip: u32,
    last_checked: Option<(String, Instant)>,
    storage_path: Option<PathBuf>,
    selected_endpoint: Option<String>,
    endpoint_revision: u64,
}

#[cfg(not(test))]
static RPC_ACTIVATION_HEIGHTS: [[AtomicU32; UPGRADE_COUNT]; NETWORK_COUNT] = [
    [const { AtomicU32::new(UNSET_RPC_HEIGHT) }; UPGRADE_COUNT],
    [const { AtomicU32::new(UNSET_RPC_HEIGHT) }; UPGRADE_COUNT],
    [const { AtomicU32::new(UNSET_RPC_HEIGHT) }; UPGRADE_COUNT],
];

#[cfg(not(test))]
static RPC_UPGRADE_META: OnceLock<Mutex<[RpcUpgradeMeta; NETWORK_COUNT]>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static REGTEST_NU6_3_ACTIVATION_HEIGHT: Cell<u32> =
        const { Cell::new(DEFAULT_REGTEST_NU6_3_ACTIVATION_HEIGHT) };
    static REGTEST_NU7_ACTIVATION_HEIGHT: Cell<u32> =
        const { Cell::new(DEFAULT_REGTEST_NU7_ACTIVATION_HEIGHT) };
    static RPC_ACTIVATION_HEIGHTS: [[Cell<u32>; UPGRADE_COUNT]; NETWORK_COUNT] = const {
        [
            [const { Cell::new(UNSET_RPC_HEIGHT) }; UPGRADE_COUNT],
            [const { Cell::new(UNSET_RPC_HEIGHT) }; UPGRADE_COUNT],
            [const { Cell::new(UNSET_RPC_HEIGHT) }; UPGRADE_COUNT],
        ]
    };
    static TEST_RPC_UPGRADES: Cell<bool> = const { Cell::new(false) };
    static RPC_UPGRADE_META: RefCell<[RpcUpgradeMeta; NETWORK_COUNT]> =
        RefCell::new(std::array::from_fn(|_| RpcUpgradeMeta::default()));
}

#[cfg(test)]
pub(crate) struct TestRpcUpgrades;

#[cfg(test)]
impl TestRpcUpgrades {
    pub(crate) fn enable() -> Self {
        TEST_RPC_UPGRADES.set(true);
        Self
    }
}

#[cfg(test)]
impl Drop for TestRpcUpgrades {
    fn drop(&mut self) {
        TEST_RPC_UPGRADES.set(false);
    }
}

fn rpc_upgrade_allowlist() -> &'static [NetworkUpgrade] {
    #[cfg(test)]
    if TEST_RPC_UPGRADES.get() {
        return &[NetworkUpgrade::Nu7];
    }
    ALLOWLISTED_RPC_UPGRADES
}

/// Ownership captured before opening a channel. Endpoint changes revoke even
/// A -> B -> A requests; a matching URL alone is insufficient.
#[derive(Clone)]
pub(crate) struct RpcUpgradeObservation {
    endpoint: String,
    endpoint_revision: u64,
    route_revision: u64,
}

impl RpcUpgradeObservation {
    pub(crate) fn with_endpoint_revision(mut self, revision: u64) -> Self {
        self.endpoint_revision = revision;
        self
    }
}

fn network_slot(network: WalletNetwork) -> usize {
    match network {
        WalletNetwork::Main => 0,
        WalletNetwork::Test => 1,
        WalletNetwork::Regtest => 2,
    }
}

fn upgrade_slot(nu: NetworkUpgrade) -> usize {
    match nu {
        NetworkUpgrade::Overwinter => 0,
        NetworkUpgrade::Sapling => 1,
        NetworkUpgrade::Blossom => 2,
        NetworkUpgrade::Heartwood => 3,
        NetworkUpgrade::Canopy => 4,
        NetworkUpgrade::Nu5 => 5,
        NetworkUpgrade::Nu6 => 6,
        NetworkUpgrade::Nu6_1 => 7,
        NetworkUpgrade::Nu6_2 => 8,
        NetworkUpgrade::Nu6_3 => 9,
        NetworkUpgrade::Nu7 => 10,
        NetworkUpgrade::Nu8 => 11,
    }
}

fn load_rpc_height(network: WalletNetwork, nu: NetworkUpgrade) -> Option<BlockHeight> {
    let n = network_slot(network);
    let u = upgrade_slot(nu);
    #[cfg(not(test))]
    let height = RPC_ACTIVATION_HEIGHTS[n][u].load(Ordering::Acquire);
    #[cfg(test)]
    let height = RPC_ACTIVATION_HEIGHTS.with(|slots| slots[n][u].get());
    (height != UNSET_RPC_HEIGHT).then(|| BlockHeight::from_u32(height))
}

fn store_rpc_height(network: WalletNetwork, nu: NetworkUpgrade, height: u32) {
    let n = network_slot(network);
    let u = upgrade_slot(nu);
    #[cfg(not(test))]
    RPC_ACTIVATION_HEIGHTS[n][u].store(height, Ordering::Release);
    #[cfg(test)]
    RPC_ACTIVATION_HEIGHTS.with(|slots| slots[n][u].set(height));
}

#[cfg(test)]
fn clear_rpc_heights(network: WalletNetwork) {
    let n = network_slot(network);
    #[cfg(not(test))]
    for slot in &RPC_ACTIVATION_HEIGHTS[n] {
        slot.store(UNSET_RPC_HEIGHT, Ordering::Release);
    }
    #[cfg(test)]
    RPC_ACTIVATION_HEIGHTS.with(|slots| {
        for slot in &slots[n] {
            slot.set(UNSET_RPC_HEIGHT);
        }
    });
}

fn with_rpc_meta<T>(network: WalletNetwork, f: impl FnOnce(&mut RpcUpgradeMeta) -> T) -> T {
    let n = network_slot(network);
    #[cfg(not(test))]
    {
        let mutex = RPC_UPGRADE_META
            .get_or_init(|| Mutex::new(std::array::from_fn(|_| RpcUpgradeMeta::default())));
        let mut guard = mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard[n])
    }
    #[cfg(test)]
    {
        RPC_UPGRADE_META.with(|cell| f(&mut cell.borrow_mut()[n]))
    }
}

fn publish_rpc_history(
    network: WalletNetwork,
    meta: &mut RpcUpgradeMeta,
    heights: [u32; UPGRADE_COUNT],
    endpoint: Option<String>,
    observed_tip: u32,
) -> Result<(), String> {
    if let Some(path) = &meta.storage_path {
        rpc_history::save(
            path,
            network,
            &rpc_history::History {
                heights: heights.to_vec(),
                endpoint: endpoint.clone(),
                observed_tip,
            },
        )?;
    } else {
        // Unit tests use isolated thread-local state. App observations require
        // storage to have been loaded before they can become consensus history.
        #[cfg(not(test))]
        return Err("RPC upgrade history is not initialized".to_string());
    }
    for (nu, height) in UPGRADES_IN_ORDER.into_iter().zip(heights) {
        store_rpc_height(network, nu, height);
    }
    meta.override_endpoint = endpoint;
    meta.override_observed_tip = observed_tip;
    Ok(())
}

fn rpc_heights(network: WalletNetwork) -> [u32; UPGRADE_COUNT] {
    UPGRADES_IN_ORDER.map(|nu| {
        load_rpc_height(network, nu)
            .map(u32::from)
            .unwrap_or(UNSET_RPC_HEIGHT)
    })
}

/// Load public consensus history before wallet bootstrap or network requests.
/// An empty production allowlist needs neither storage nor extra I/O.
pub(crate) fn configure_rpc_upgrade_storage(directory: &Path) -> Result<(), String> {
    for network in [
        WalletNetwork::Main,
        WalletNetwork::Test,
        WalletNetwork::Regtest,
    ] {
        network
            .configure_rpc_upgrade_storage_with_allowlist(directory, ALLOWLISTED_RPC_UPGRADES)?;
    }
    Ok(())
}

fn upgrade_name_matches(raw: &str, nu: NetworkUpgrade) -> bool {
    let normalize = |s: &str| s.trim().replace('_', ".");
    let candidate = normalize(raw);
    !candidate.is_empty() && candidate.eq_ignore_ascii_case(&normalize(&nu.to_string()))
}

fn parse_branch_id_hex(raw: &str) -> Result<Option<BranchId>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 8 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(());
    }
    let value = u32::from_str_radix(trimmed, 16).map_err(|_| ())?;
    BranchId::try_from(value).map(Some).map_err(|_| ())
}

pub fn configure_regtest_nu6_3_activation_height(height: u32) -> Result<(), String> {
    if height < 2 {
        return Err("Regtest NU6.3 activation height must be at least 2".to_string());
    }
    #[cfg(not(test))]
    REGTEST_NU6_3_ACTIVATION_HEIGHT.store(height, Ordering::SeqCst);
    #[cfg(test)]
    REGTEST_NU6_3_ACTIVATION_HEIGHT.set(height);
    Ok(())
}

fn regtest_nu6_3_activation_height() -> BlockHeight {
    #[cfg(not(test))]
    let height = REGTEST_NU6_3_ACTIVATION_HEIGHT.load(Ordering::SeqCst);
    #[cfg(test)]
    let height = REGTEST_NU6_3_ACTIVATION_HEIGHT.get();
    BlockHeight::from_u32(height)
}

/// Activates NU7 on regtest. It must follow NU6.3, which carries Ironwood.
pub fn configure_regtest_nu7_activation_height(height: u32) -> Result<(), String> {
    if height <= u32::from(regtest_nu6_3_activation_height()) {
        return Err("Regtest NU7 activation height must follow NU6.3".to_string());
    }
    #[cfg(not(test))]
    REGTEST_NU7_ACTIVATION_HEIGHT.store(height, Ordering::SeqCst);
    #[cfg(test)]
    REGTEST_NU7_ACTIVATION_HEIGHT.set(height);
    Ok(())
}

fn regtest_nu7_activation_height() -> Option<BlockHeight> {
    #[cfg(not(test))]
    let height = REGTEST_NU7_ACTIVATION_HEIGHT.load(Ordering::SeqCst);
    #[cfg(test)]
    let height = REGTEST_NU7_ACTIVATION_HEIGHT.get();
    (height != DEFAULT_REGTEST_NU7_ACTIVATION_HEIGHT).then(|| BlockHeight::from_u32(height))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WalletNetwork {
    Main,
    Test,
    Regtest,
}

impl WalletNetwork {
    pub fn from_str(network: &str) -> Option<Self> {
        match network {
            "main" => Some(Self::Main),
            "test" => Some(Self::Test),
            "regtest" => Some(Self::Regtest),
            _ => None,
        }
    }

    pub(crate) fn chain_name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Test => "test",
            Self::Regtest => "regtest",
        }
    }

    fn static_activation_height(self, nu: NetworkUpgrade) -> Option<BlockHeight> {
        match self {
            Self::Main => Network::MainNetwork.activation_height(nu),
            Self::Test => Network::TestNetwork.activation_height(nu),
            Self::Regtest => match nu {
                NetworkUpgrade::Overwinter
                | NetworkUpgrade::Sapling
                | NetworkUpgrade::Blossom
                | NetworkUpgrade::Heartwood
                | NetworkUpgrade::Canopy
                | NetworkUpgrade::Nu5
                | NetworkUpgrade::Nu6
                | NetworkUpgrade::Nu6_1
                | NetworkUpgrade::Nu6_2 => Some(BlockHeight::from_u32(1)),
                NetworkUpgrade::Nu6_3 => Some(regtest_nu6_3_activation_height()),
                NetworkUpgrade::Nu7 => regtest_nu7_activation_height(),
                NetworkUpgrade::Nu8 => None,
            },
        }
    }

    fn configure_rpc_upgrade_storage_with_allowlist(
        self,
        directory: &Path,
        allowlist: &[NetworkUpgrade],
    ) -> Result<(), String> {
        if !allowlist
            .iter()
            .any(|&nu| self.static_activation_height(nu).is_none())
        {
            return Ok(());
        }
        let path = directory.join("rpc-upgrade-history.sqlite");
        with_rpc_meta(self, |meta| {
            if meta.storage_path.as_ref() == Some(&path) {
                return Ok(());
            }
            let history = rpc_history::load(&path, self)?;
            // Filter against this build's allowlist and immutable schedule.
            let mut heights = [UNSET_RPC_HEIGHT; UPGRADE_COUNT];
            if let Some(history) = history {
                let mut floor = 0;
                for nu in UPGRADES_IN_ORDER {
                    let height = history
                        .heights
                        .get(upgrade_slot(nu))
                        .copied()
                        .unwrap_or(UNSET_RPC_HEIGHT);
                    if allowlist.contains(&nu)
                        && self.static_activation_height(nu).is_none()
                        && height != UNSET_RPC_HEIGHT
                        && height > floor
                    {
                        heights[upgrade_slot(nu)] = height;
                    }
                    if let Some(height) = self
                        .static_activation_height(nu)
                        .map(u32::from)
                        .filter(|&height| height != UNSET_RPC_HEIGHT)
                        .or_else(|| {
                            (heights[upgrade_slot(nu)] != UNSET_RPC_HEIGHT)
                                .then_some(heights[upgrade_slot(nu)])
                        })
                    {
                        floor = floor.max(height);
                    }
                }
                meta.override_endpoint = history.endpoint;
                meta.override_observed_tip = history.observed_tip;
            }
            for (nu, height) in UPGRADES_IN_ORDER.into_iter().zip(heights) {
                store_rpc_height(self, nu, height);
            }
            meta.storage_path = Some(path);
            Ok(())
        })
    }

    pub(crate) fn set_rpc_upgrade_endpoint(self, endpoint: &str) {
        with_rpc_meta(self, |meta| {
            let endpoint = (!endpoint.is_empty()).then(|| endpoint.to_owned());
            if meta.selected_endpoint != endpoint {
                meta.selected_endpoint = endpoint;
                meta.endpoint_revision += 1;
            }
        });
    }

    pub(crate) fn rpc_upgrade_revision(self) -> u64 {
        with_rpc_meta(self, |meta| meta.endpoint_revision)
    }

    pub(crate) fn rpc_upgrade_observation(self, endpoint: &str) -> RpcUpgradeObservation {
        with_rpc_meta(self, |meta| RpcUpgradeObservation {
            endpoint: endpoint.to_owned(),
            endpoint_revision: meta.endpoint_revision,
            route_revision: crate::network_privacy::route_revision(),
        })
    }

    /// Highest real activation height (< `u32::MAX`) among upgrades strictly
    /// preceding `target`. Any RPC-learned height for `target` must exceed this.
    fn prior_upgrade_floor(self, target: NetworkUpgrade) -> u32 {
        UPGRADES_IN_ORDER
            .iter()
            .copied()
            .take_while(|&nu| nu != target)
            .filter_map(|nu| self.activation_height(nu).map(u32::from))
            .filter(|&h| h < u32::MAX)
            .max()
            .unwrap_or(0)
    }

    /// Whether sync should call `GetLightdInfo` on the active endpoint to check
    /// for an allowlisted unscheduled upgrade.
    pub(crate) fn needs_rpc_upgrade_check(self, endpoint_url: &str) -> bool {
        self.needs_rpc_upgrade_check_with_allowlist(endpoint_url, rpc_upgrade_allowlist())
    }

    fn needs_rpc_upgrade_check_with_allowlist(
        self,
        endpoint_url: &str,
        allowlist: &[NetworkUpgrade],
    ) -> bool {
        if !allowlist
            .iter()
            .any(|&nu| self.static_activation_height(nu).is_none())
        {
            return false;
        }
        with_rpc_meta(self, |meta| match &meta.last_checked {
            Some((last_url, checked_at))
                if last_url == endpoint_url
                    && checked_at.elapsed() < RPC_UPGRADE_CHECK_INTERVAL =>
            {
                false
            }
            _ => true,
        })
    }

    /// Inspects a `GetLightdInfo` reply from the currently selected endpoint
    /// and applies any allowlisted, forward-only unscheduled upgrade height.
    ///
    /// Never call this from untrusted candidate-selection or settings probes.
    pub(crate) fn observe_lightd_info(
        self,
        observation: RpcUpgradeObservation,
        info: &LightdInfo,
    ) -> Result<(), String> {
        self.observe_lightd_info_owned(
            &observation.endpoint,
            info,
            rpc_upgrade_allowlist(),
            Some(&observation),
        )
    }

    #[cfg(test)]
    fn observe_lightd_info_with_allowlist(
        self,
        endpoint_url: &str,
        info: &LightdInfo,
        allowlist: &[NetworkUpgrade],
    ) -> Result<(), String> {
        self.observe_lightd_info_owned(endpoint_url, info, allowlist, None)
    }

    fn observe_lightd_info_owned(
        self,
        endpoint_url: &str,
        info: &LightdInfo,
        allowlist: &[NetworkUpgrade],
        observation: Option<&RpcUpgradeObservation>,
    ) -> Result<(), String> {
        if info.chain_name != self.chain_name() {
            return Ok(());
        }
        let Ok(tip) = u32::try_from(info.block_height) else {
            return Ok(());
        };
        if tip == 0 || tip == UNSET_RPC_HEIGHT {
            return Ok(());
        }
        let Ok(active_branch) = parse_branch_id_hex(&info.consensus_branch_id) else {
            // Unknown or malformed branch ID: never adopt and never roll back.
            return Ok(());
        };

        with_rpc_meta(self, |meta| {
            if let Some(observation) = observation {
                if meta.selected_endpoint.as_deref() != Some(endpoint_url)
                    || meta.endpoint_revision != observation.endpoint_revision
                    || crate::network_privacy::route_revision() != observation.route_revision
                {
                    return Ok(());
                }
            }
            let result = (|| {
                // 1. Active allowlisted upgrade reported via consensusBranchId.
                if let Some(nu) = active_branch.and_then(|branch| branch.network_upgrade()) {
                    if allowlist.contains(&nu) && self.static_activation_height(nu).is_none() {
                        let floor = self.prior_upgrade_floor(nu);
                        if tip <= floor {
                            return Ok(());
                        }
                        // Preserve an earlier pre-announced activation height if it
                        // has already passed; otherwise anchor activation at `tip`.
                        let height = load_rpc_height(self, nu)
                            .map(u32::from)
                            .filter(|&prev| {
                                prev > floor && prev <= tip.max(meta.override_observed_tip)
                            })
                            .unwrap_or(tip);
                        if load_rpc_height(self, nu).map(u32::from) != Some(height) {
                            log::info!(
                            "network({}): activated allowlisted upgrade {} at height {} from {}",
                            self.chain_name(),
                            nu,
                            height,
                            endpoint_url,
                        );
                        }
                        let mut heights = rpc_heights(self);
                        heights[upgrade_slot(nu)] = height;
                        publish_rpc_history(
                            self,
                            meta,
                            heights,
                            Some(endpoint_url.to_owned()),
                            meta.override_observed_tip.max(tip),
                        )?;
                        return Ok(());
                    }
                }

                // 2. Upcoming allowlisted upgrade reported via upgradeName + upgradeHeight.
                if info.upgrade_height > 0 {
                    if let Some(&nu) = allowlist.iter().find(|&&nu| {
                        upgrade_name_matches(&info.upgrade_name, nu)
                            && self.static_activation_height(nu).is_none()
                    }) {
                        let Ok(height) = u32::try_from(info.upgrade_height) else {
                            return Ok(());
                        };
                        let floor = self.prior_upgrade_floor(nu);
                        if height == UNSET_RPC_HEIGHT || height <= tip || height <= floor {
                            return Ok(());
                        }
                        // Never push an already-active upgrade back into the future.
                        if load_rpc_height(self, nu)
                            .map(u32::from)
                            .is_some_and(|prev| prev <= tip.max(meta.override_observed_tip))
                        {
                            return Ok(());
                        }
                        if load_rpc_height(self, nu).map(u32::from) != Some(height) {
                            log::info!(
                            "network({}): scheduled allowlisted upgrade {} at height {} from {}",
                            self.chain_name(),
                            nu,
                            height,
                            endpoint_url,
                        );
                        }
                        let mut heights = rpc_heights(self);
                        heights[upgrade_slot(nu)] = height;
                        publish_rpc_history(
                            self,
                            meta,
                            heights,
                            Some(endpoint_url.to_owned()),
                            meta.override_observed_tip.max(tip),
                        )?;
                        return Ok(());
                    }
                }

                // 3. Recover if the user switched away from an endpoint that set an
                // override to a non-lagging endpoint reporting a valid static branch.
                if active_branch.is_some()
                    && meta
                        .override_endpoint
                        .as_deref()
                        .is_some_and(|prev| prev != endpoint_url)
                    && tip >= meta.override_observed_tip
                {
                    publish_rpc_history(self, meta, [UNSET_RPC_HEIGHT; UPGRADE_COUNT], None, 0)?;
                    log::warn!(
                        "network({}): cleared RPC upgrade override after switching to {}",
                        self.chain_name(),
                        endpoint_url,
                    );
                }
                Ok(())
            })();
            if result.is_ok() {
                meta.last_checked = Some((endpoint_url.to_owned(), Instant::now()));
            }
            result
        })
    }
}

impl Parameters for WalletNetwork {
    fn network_type(&self) -> NetworkType {
        match self {
            Self::Main => NetworkType::Main,
            Self::Test => NetworkType::Test,
            Self::Regtest => NetworkType::Regtest,
        }
    }

    fn activation_height(&self, nu: NetworkUpgrade) -> Option<BlockHeight> {
        self.static_activation_height(nu)
            .or_else(|| load_rpc_height(*self, nu))
    }
}

#[cfg(test)]
mod regtest_tests {
    use super::*;
    use crate::wallet::network_upgrade;

    fn info(
        chain_name: &str,
        block_height: u64,
        consensus_branch_id: &str,
        upgrade_name: &str,
        upgrade_height: u64,
    ) -> LightdInfo {
        LightdInfo {
            chain_name: chain_name.to_string(),
            block_height,
            consensus_branch_id: consensus_branch_id.to_string(),
            upgrade_name: upgrade_name.to_string(),
            upgrade_height,
            ..Default::default()
        }
    }

    #[test]
    fn regtest_nu7_activates_only_when_configured_after_nu6_3() {
        let network = WalletNetwork::Regtest;
        assert_eq!(network.activation_height(NetworkUpgrade::Nu7), None);

        configure_regtest_nu6_3_activation_height(400).unwrap();
        assert!(configure_regtest_nu7_activation_height(400).is_err());
        configure_regtest_nu7_activation_height(1200).unwrap();
        assert_eq!(
            network.activation_height(NetworkUpgrade::Nu7),
            Some(BlockHeight::from_u32(1200))
        );
    }

    #[test]
    fn rpc_upgrade_schedules_and_preserves_height_across_activation() {
        let network = WalletNetwork::Regtest;
        configure_regtest_nu6_3_activation_height(400).unwrap();
        let allow = [NetworkUpgrade::Nu7];

        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_100, "37a5165b", "NU7", 1_200),
                &allow,
            )
            .unwrap();
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(1_199)),
            BranchId::Nu6_3
        );
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(1_200)),
            BranchId::Nu7
        );
        assert_eq!(
            network_upgrade::hold_heights(&network, 1_195)
                .unwrap()
                .next_activation_height,
            1_200
        );

        // Once active on-chain, preserve the pre-announced 1_200 activation height.
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_205, "77190ad9", "", 0),
                &allow,
            )
            .unwrap();
        assert_eq!(
            network.activation_height(NetworkUpgrade::Nu7),
            Some(BlockHeight::from_u32(1_200))
        );
    }

    #[test]
    fn lagging_announcement_cannot_reschedule_an_active_upgrade() {
        let network = WalletNetwork::Regtest;
        configure_regtest_nu6_3_activation_height(400).unwrap();
        let allow = [NetworkUpgrade::Nu7];
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_100, "37a5165b", "NU7", 1_200),
                &allow,
            )
            .unwrap();
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_205, "77190ad9", "", 0),
                &allow,
            )
            .unwrap();
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_100, "37a5165b", "NU7", 1_300),
                &allow,
            )
            .unwrap();
        assert_eq!(
            network.activation_height(NetworkUpgrade::Nu7),
            Some(1_200.into())
        );
        assert_eq!(BranchId::for_height(&network, 1_251.into()), BranchId::Nu7);
    }

    fn restart_rpc_state(network: WalletNetwork) {
        clear_rpc_heights(network);
        with_rpc_meta(network, |meta| *meta = RpcUpgradeMeta::default());
    }

    #[test]
    fn learned_activation_and_high_water_survive_restart() {
        let network = WalletNetwork::Regtest;
        let dir = tempfile::tempdir().unwrap();
        let allow = [NetworkUpgrade::Nu7];
        configure_regtest_nu6_3_activation_height(400).unwrap();
        network
            .configure_rpc_upgrade_storage_with_allowlist(dir.path(), &allow)
            .unwrap();
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_100, "37a5165b", "NU7", 1_200),
                &allow,
            )
            .unwrap();
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_205, "77190ad9", "", 0),
                &allow,
            )
            .unwrap();
        restart_rpc_state(network);
        network
            .configure_rpc_upgrade_storage_with_allowlist(dir.path(), &allow)
            .unwrap();
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_100, "37a5165b", "NU7", 1_300),
                &allow,
            )
            .unwrap();
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_300, "77190ad9", "", 0),
                &allow,
            )
            .unwrap();
        assert_eq!(
            network.activation_height(NetworkUpgrade::Nu7),
            Some(1_200.into())
        );
        assert!(!network_upgrade::crosses(&network, 1_251, 1_301));
        // Clearing a rogue override is durable too.
        network
            .observe_lightd_info_with_allowlist(
                "http://honest",
                &info("regtest", 1_301, "37a5165b", "", 0),
                &allow,
            )
            .unwrap();
        restart_rpc_state(network);
        network
            .configure_rpc_upgrade_storage_with_allowlist(dir.path(), &allow)
            .unwrap();
        assert_eq!(network.activation_height(NetworkUpgrade::Nu7), None);
    }

    #[test]
    fn failed_history_write_does_not_publish_or_throttle() {
        let network = WalletNetwork::Regtest;
        let dir = tempfile::tempdir().unwrap();
        configure_regtest_nu6_3_activation_height(400).unwrap();
        let allow = [NetworkUpgrade::Nu7];
        network
            .configure_rpc_upgrade_storage_with_allowlist(dir.path(), &allow)
            .unwrap();
        let path = dir.path().join("rpc-upgrade-history.sqlite");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_100, "37a5165b", "NU7", 1_200),
                &allow
            )
            .is_err());
        assert_eq!(network.activation_height(NetworkUpgrade::Nu7), None);
        assert!(network.needs_rpc_upgrade_check_with_allowlist("http://a", &allow));
    }

    #[test]
    fn obsolete_endpoint_reply_cannot_reinstall_cleared_history() {
        let _route = crate::network_privacy::test_route_policy::lock_route_policy();
        let network = WalletNetwork::Regtest;
        configure_regtest_nu6_3_activation_height(400).unwrap();
        let allow = [NetworkUpgrade::Nu7];
        network.set_rpc_upgrade_endpoint("http://a");
        let old = network.rpc_upgrade_observation("http://a");
        network
            .observe_lightd_info_owned(
                "http://a",
                &info("regtest", 1_205, "77190ad9", "", 0),
                &allow,
                Some(&old),
            )
            .unwrap();
        assert_eq!(
            network.activation_height(NetworkUpgrade::Nu7),
            Some(1_205.into())
        );
        network.set_rpc_upgrade_endpoint("http://b");
        let current = network.rpc_upgrade_observation("http://b");
        network
            .observe_lightd_info_owned(
                "http://b",
                &info("regtest", 1_300, "37a5165b", "", 0),
                &allow,
                Some(&current),
            )
            .unwrap();
        for endpoint in ["http://b", "http://a"] {
            network.set_rpc_upgrade_endpoint(endpoint);
            network
                .observe_lightd_info_owned(
                    "http://a",
                    &info("regtest", 1_305, "77190ad9", "", 0),
                    &allow,
                    Some(&old),
                )
                .unwrap();
            assert_eq!(network.activation_height(NetworkUpgrade::Nu7), None);
        }
    }

    #[test]
    fn route_change_revokes_upgrade_observation() {
        let _route = crate::network_privacy::test_route_policy::lock_route_policy();
        let network = WalletNetwork::Regtest;
        configure_regtest_nu6_3_activation_height(400).unwrap();
        network.set_rpc_upgrade_endpoint("http://a");
        let observation = network.rpc_upgrade_observation("http://a");
        crate::network_privacy::begin_tor_enable();
        crate::network_privacy::disable_tor();
        network
            .observe_lightd_info_owned(
                "http://a",
                &info("regtest", 1_205, "77190ad9", "", 0),
                &[NetworkUpgrade::Nu7],
                Some(&observation),
            )
            .unwrap();
        assert_eq!(network.activation_height(NetworkUpgrade::Nu7), None);
        assert!(network.needs_rpc_upgrade_check_with_allowlist("http://a", &[NetworkUpgrade::Nu7]));
    }

    #[test]
    fn rpc_upgrade_activates_after_fact_and_enforces_security_bounds() {
        let network = WalletNetwork::Regtest;
        configure_regtest_nu6_3_activation_height(400).unwrap();
        let allow = [NetworkUpgrade::Nu7];

        // Unknown branch ID, wrong chain, below-floor tip, and unlisted upgrade are ignored.
        for (reply, list) in [
            (info("regtest", 1_500, "deadbeef", "", 0), &allow[..]),
            (info("test", 1_500, "77190ad9", "", 0), &allow[..]),
            (info("regtest", 400, "77190ad9", "", 0), &allow[..]),
            (info("regtest", 1_500, "77190ad9", "", 0), &[][..]),
        ] {
            network
                .observe_lightd_info_with_allowlist("http://a", &reply, list)
                .unwrap();
            assert_eq!(network.activation_height(NetworkUpgrade::Nu7), None);
        }

        // Static Mainnet heights are immutable even if listed.
        let static_mainnet_nu7 = WalletNetwork::Main.activation_height(NetworkUpgrade::Nu7);
        WalletNetwork::Main
            .observe_lightd_info_with_allowlist(
                "https://lwd",
                &info("main", 9_000_000, "77190ad9", "NU7", 9_000_100),
                &allow,
            )
            .unwrap();
        assert_eq!(
            WalletNetwork::Main.activation_height(NetworkUpgrade::Nu7),
            static_mainnet_nu7
        );

        // Joining after activation anchors Nu7 at observed tip without altering earlier heights.
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_500, "77190ad9", "", 0),
                &allow,
            )
            .unwrap();
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(1_499)),
            BranchId::Nu6_3
        );
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(1_501)),
            BranchId::Nu7
        );

        // Same endpoint or lagging alternate endpoint cannot roll back.
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 1_505, "37a5165b", "", 0),
                &allow,
            )
            .unwrap();
        network
            .observe_lightd_info_with_allowlist(
                "http://lagging",
                &info("regtest", 1_490, "37a5165b", "", 0),
                &allow,
            )
            .unwrap();
        assert_eq!(
            network.activation_height(NetworkUpgrade::Nu7),
            Some(BlockHeight::from_u32(1_500))
        );

        // Switching to a non-lagging honest endpoint on a static branch clears the override.
        network
            .observe_lightd_info_with_allowlist(
                "http://honest",
                &info("regtest", 1_505, "37a5165b", "", 0),
                &allow,
            )
            .unwrap();
        assert_eq!(network.activation_height(NetworkUpgrade::Nu7), None);
    }

    #[test]
    fn rpc_upgrade_check_skips_when_unneeded_and_throttles_per_endpoint() {
        assert!(!WalletNetwork::Main.needs_rpc_upgrade_check_with_allowlist("https://lwd", &[]));
        assert!(WalletNetwork::Main.needs_rpc_upgrade_check("https://lwd"));
        assert!(upgrade_name_matches("Nu6_3", NetworkUpgrade::Nu6_3));
        assert!(upgrade_name_matches("NU6.3", NetworkUpgrade::Nu6_3));
        assert!(upgrade_name_matches("NU8", NetworkUpgrade::Nu8));
        assert!(!upgrade_name_matches("", NetworkUpgrade::Nu7));

        let network = WalletNetwork::Regtest;
        let allow = [NetworkUpgrade::Nu7];
        assert!(network.needs_rpc_upgrade_check_with_allowlist("http://a", &allow));
        network
            .observe_lightd_info_with_allowlist(
                "http://a",
                &info("regtest", 500, "37a5165b", "", 0),
                &allow,
            )
            .unwrap();
        assert!(!network.needs_rpc_upgrade_check_with_allowlist("http://a", &allow));
        assert!(network.needs_rpc_upgrade_check_with_allowlist("http://b", &allow));
    }

    #[test]
    fn mainnet_learns_allowlisted_nu8_before_activation() {
        let network = WalletNetwork::Main;
        let nu7 = u32::from(network.activation_height(NetworkUpgrade::Nu7).unwrap());
        let nu8 = nu7 + 50_000;

        assert_eq!(network.activation_height(NetworkUpgrade::Nu8), None);
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(nu8)),
            BranchId::Nu7
        );

        // Pre-activation announcement via upgradeName + upgradeHeight.
        network.set_rpc_upgrade_endpoint("https://rpc.fastz.cash");
        let obs = network.rpc_upgrade_observation("https://rpc.fastz.cash");
        network
            .observe_lightd_info(
                obs,
                &info("main", u64::from(nu8 - 100), "77190ad9", "NU8", u64::from(nu8)),
            )
            .unwrap();
        assert_eq!(
            network.activation_height(NetworkUpgrade::Nu8),
            Some(BlockHeight::from_u32(nu8))
        );
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(nu8 - 1)),
            BranchId::Nu7
        );
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(nu8)),
            BranchId::Nu8
        );
    }

    #[test]
    fn mainnet_learns_allowlisted_nu8_on_cold_boot_after_activation() {
        let network = WalletNetwork::Main;
        let nu7 = u32::from(network.activation_height(NetworkUpgrade::Nu7).unwrap());
        let nu8 = nu7 + 50_000;

        network.set_rpc_upgrade_endpoint("https://rpc.fastz.cash");
        let obs = network.rpc_upgrade_observation("https://rpc.fastz.cash");
        network
            .observe_lightd_info(obs, &info("main", u64::from(nu8 + 5), "42e13092", "", 0))
            .unwrap();
        assert_eq!(
            BranchId::for_height(&network, BlockHeight::from_u32(nu8 + 5)),
            BranchId::Nu8
        );
    }
}
