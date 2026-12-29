use crate::wire::{self, Action};
use anyhow::{bail, ensure, Context, Result};
use bitcoin::{
    secp256k1::XOnlyPublicKey, Address, Network, OutPoint, Script, ScriptBuf, Transaction, TxOut,
    Txid,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

const MAX_SATS: u64 = 21_000_000 * 100_000_000;
pub const POSTAGE: u64 = 546;
pub const MAP: &[u8; 262501] = include_bytes!("../plots.bin");
const CANONICAL_TERRACES_JSON: &str = include_str!("../terraces.json");
const MONUMENTS: &[u32] = &[
    0, 170, 57_043, 74_638, 173_805, 225_430, 478_558, 481_824, 709_632, 767_430, 774_628,
];

pub fn buildable(plot: u32) -> bool {
    plot <= 2_100_000 && MAP[plot as usize / 8] & (1 << (plot % 8)) != 0
}

fn is_monument_or_halving(plot: u32) -> bool {
    plot % 210_000 == 0 || MONUMENTS.contains(&plot)
}

pub fn validate_terrace_heights(terraces: &[u32]) -> Result<()> {
    let mut prev: Option<u32> = None;
    for &plot in terraces {
        if let Some(last) = prev {
            ensure!(
                plot > last,
                "terraces must be strictly ascending without duplicates"
            );
        }
        ensure!(plot <= 2_100_000, "terrace plot {plot} outside map range");
        ensure!(
            !is_monument_or_halving(plot),
            "terrace plot {plot} is a protected monument or halving beacon"
        );
        ensure!(
            !buildable(plot),
            "terrace plot {plot} is already buildable in plots.bin"
        );
        prev = Some(plot);
    }
    Ok(())
}

pub(crate) fn parse_canonical_terraces(raw: &str) -> Result<Vec<u32>> {
    let list: Vec<u32> = serde_json::from_str(raw).context("invalid canonical terraces.json")?;
    validate_terrace_heights(&list).context("invalid canonical terraces.json")?;
    Ok(list)
}

pub fn canonical_terraces() -> Result<&'static [u32]> {
    static CANONICAL: OnceLock<std::result::Result<Vec<u32>, String>> = OnceLock::new();
    match CANONICAL.get_or_init(|| {
        parse_canonical_terraces(CANONICAL_TERRACES_JSON).map_err(|e| format!("{e:#}"))
    }) {
        Ok(list) => Ok(list.as_slice()),
        Err(msg) => bail!("{msg}"),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Epoch {
    pub height: u32,
    pub mint_sats: u64,
    pub btc_usd: u32,
}

impl Epoch {
    // Round $2 to the nearest sat using the agreed historical exchange rate.
    pub fn service_sats(&self) -> u64 {
        let rate = u64::from(self.btc_usd);
        (200_000_000 + rate / 2) / rate
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub network: Network,
    pub treasury: String,
    pub epochs: Vec<Epoch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terraces: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrace_height: Option<u32>,
}

impl Rules {
    pub fn validate(&self) -> Result<ScriptBuf> {
        let address: Address<_> = self.treasury.parse().context("invalid treasury address")?;
        let script = address.require_network(self.network)?.script_pubkey();
        // The treasury only receives payments. Title and commit outputs remain Taproot.
        ensure!(
            taproot(&script) || (self.network == Network::Bitcoin && script.is_p2sh()),
            "treasury must be P2TR or, on Bitcoin mainnet, P2SH"
        );
        let mut last = 0;
        for epoch in &self.epochs {
            ensure!(
                epoch.height > last,
                "epoch heights must be positive and strictly increasing"
            );
            ensure!(
                (1..=400_000_000).contains(&epoch.btc_usd),
                "invalid BTC/USD rate"
            );
            ensure!(
                (10_000..MAX_SATS - POSTAGE - epoch.service_sats()).contains(&epoch.mint_sats),
                "mint price outside protocol range"
            );
            last = epoch.height;
        }
        ensure!(last != 0, "missing price schedule");
        if self.terraces.is_empty() {
            ensure!(
                self.terrace_height.is_none(),
                "terrace_height requires a non-empty terraces list"
            );
        } else {
            let activation = self
                .terrace_height
                .context("non-empty terraces list requires explicit terrace_height")?;
            ensure!(
                activation >= self.epochs[0].height,
                "terrace_height must be at or after the first mint epoch"
            );
            validate_terrace_heights(&self.terraces)?;
            let canonical = canonical_terraces()?;
            ensure!(
                self.terraces.as_slice() == canonical,
                "terraces must match the canonical approved list"
            );
        }
        Ok(script)
    }

    pub fn epoch(&self, height: u32) -> Option<&Epoch> {
        self.epochs.iter().rev().find(|e| e.height <= height)
    }

    pub fn terraces_active_at(&self, height: u32) -> bool {
        !self.terraces.is_empty()
            && self
                .terrace_height
                .is_some_and(|activation| height >= activation)
    }

    pub fn is_terrace_at(&self, plot: u32, height: u32) -> bool {
        self.terraces_active_at(height) && self.terraces.binary_search(&plot).is_ok()
    }

    pub fn buildable_at(&self, plot: u32, height: u32) -> bool {
        buildable(plot) || self.is_terrace_at(plot, height)
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct Quote {
    pub price_sats: u64,
    pub seller_sats: u64,
    pub service_sats: u64,
}

pub fn quote(previous: u64) -> Option<Quote> {
    let price = previous.checked_mul(13)?.checked_add(5)? / 10;
    if price > MAX_SATS - POSTAGE {
        return None;
    }
    let fee = (price - previous) / 5;
    Some(Quote {
        price_sats: price,
        seller_sats: price - fee,
        service_sats: fee,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Title {
    pub deed: Txid,
    pub owner: ScriptBuf,
    pub paid_sats: u64,
    pub listed: bool,
    #[serde(default)]
    pub open_sale: bool,
    // None means no live rights. Retain the last recognized owner for audit, not authorization.
    pub anchor: Option<OutPoint>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Claim,
    List,
    Unlist,
    Sale,
    Freeze,
    Build,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Event {
    pub height: u32,
    pub tx_index: u32,
    pub txid: Txid,
    pub plot: u32,
    pub kind: Kind,
    pub title: Title,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<Box<Build>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Build {
    pub plots: Vec<u32>,
    // Retain original UTF-8 bytes: layout coordinates must not be reserialized.
    pub body: String,
}

impl Build {
    pub fn parse(bytes: Vec<u8>) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Blueprint {
            p: String,
            op: String,
            v: u8,
            source: Option<String>,
            estate: Estate,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Estate {
            v: u8,
            h: u32,
            name: String,
            plots: Vec<(u32, Vec<String>)>,
            items: Vec<(Option<String>, f64, f64, f64, f64, serde_json::Value)>,
            models: Vec<serde_json::Value>,
        }
        let doc: Blueprint = serde_json::from_slice(&bytes).ok()?;
        let e = doc.estate;
        if doc.p != "blockline"
            || doc.op != "build"
            || doc.v != 1
            || e.v != 1
            || e.name.encode_utf16().count() > 64
            || e.items.len() > 256
            || e.models.len() > 16
            || !(1..=32).contains(&e.plots.len())
            || doc.source.is_some_and(|s| {
                !matches!(s.split_once('i'), Some((tx, n)) if tx.parse::<Txid>().is_ok()
                    && n.parse::<u32>().is_ok_and(|i| i.to_string() == n))
            })
        {
            return None;
        }
        let plots: Vec<_> = e.plots.into_iter().map(|(h, _)| h).collect();
        if !plots.contains(&e.h) || !plots.windows(2).all(|p| p[0] < p[1]) {
            return None;
        }
        Some(Self {
            plots,
            body: String::from_utf8(bytes).ok()?,
        })
    }
}

fn taproot(script: &Script) -> bool {
    script.is_p2tr() && XOnlyPublicKey::from_slice(&script.as_bytes()[2..]).is_ok()
}

fn pays(out: &TxOut, script: &Script, sats: u64) -> bool {
    out.value.to_sat() == sats && out.script_pubkey.as_script() == script
}

pub struct Registry<'a> {
    rules: &'a Rules,
    treasury: ScriptBuf,
    live: HashMap<OutPoint, u32>,
    pub titles: BTreeMap<u32, Title>,
}

impl<'a> Registry<'a> {
    pub fn new(rules: &'a Rules, history: &[Event]) -> Result<Self> {
        let mut registry = Self {
            rules,
            treasury: rules.validate()?,
            live: HashMap::new(),
            titles: BTreeMap::new(),
        };
        for event in history {
            registry.apply(event);
        }
        Ok(registry)
    }

    fn apply(&mut self, event: &Event) {
        if event.kind == Kind::Build {
            return;
        }
        if let Some(old) = self.titles.insert(event.plot, event.title.clone()) {
            if let Some(anchor) = old.anchor {
                self.live.remove(&anchor);
            }
        }
        if let Some(anchor) = event.title.anchor {
            self.live.insert(anchor, event.plot);
        }
    }

    // Confirmed blocks and the advisory mempool use the same claim predicate.
    // Resolve a previous output only after checking the cheap syntactic filters.
    pub fn candidate(
        &self,
        height: u32,
        tx: &Transaction,
        previous: impl FnOnce(OutPoint) -> Result<TxOut>,
    ) -> Result<Option<u32>> {
        let Some(plot) = wire::claim(tx) else {
            return Ok(None);
        };
        let Some(epoch) = self.rules.epoch(height) else {
            return Ok(None);
        };
        if plot >= height
            || !self.rules.buildable_at(plot, height)
            || self.titles.contains_key(&plot)
            || self.live.contains_key(&tx.input[0].previous_output)
            || tx.output.len() != 2
            || !self.recipient(&tx.output[0])
            || !pays(
                &tx.output[1],
                &self.treasury,
                epoch.mint_sats + epoch.service_sats(),
            )
        {
            return Ok(None);
        }
        let prev = previous(tx.input[0].previous_output)?;
        if !taproot(&prev.script_pubkey)
            || prev.value.to_sat() < POSTAGE + epoch.mint_sats + epoch.service_sats()
        {
            return Ok(None);
        }
        Ok(Some(plot))
    }

    fn buy_transition(
        &self,
        buy: &wire::Buy,
        tx: &Transaction,
        previous: impl FnOnce(OutPoint) -> Result<TxOut>,
    ) -> Result<Option<Title>> {
        let Some(old) = self.titles.get(&buy.plot) else {
            return Ok(None);
        };
        let Some(q) = quote(old.paid_sats) else {
            return Ok(None);
        };
        if !old.listed
            || !old.open_sale
            || old.deed != buy.prev
            || old.anchor != Some(buy.listing)
            || self.live.contains_key(&tx.input[0].previous_output)
            || tx.output.len() != 3
            || !self.recipient(&tx.output[0])
            || tx.output[0].script_pubkey == old.owner
            || !pays(&tx.output[1], &old.owner, q.seller_sats)
            || !pays(&tx.output[2], &self.treasury, q.service_sats)
        {
            return Ok(None);
        }
        if !taproot(&previous(tx.input[0].previous_output)?.script_pubkey) {
            return Ok(None);
        }
        let txid = tx.compute_txid();
        Ok(Some(Title {
            deed: txid,
            owner: tx.output[0].script_pubkey.clone(),
            paid_sats: q.price_sats,
            listed: false,
            open_sale: false,
            anchor: Some(OutPoint::new(txid, 0)),
        }))
    }

    // Confirmed blocks and the advisory mempool use the same purchase predicate.
    pub fn buy_candidate(
        &self,
        tx: &Transaction,
        previous: impl FnOnce(OutPoint) -> Result<TxOut>,
    ) -> Result<Option<u32>> {
        let Some(buy) = wire::buy(tx) else {
            return Ok(None);
        };
        Ok(self.buy_transition(&buy, tx, previous)?.map(|_| buy.plot))
    }

    fn recipient(&self, out: &TxOut) -> bool {
        out.value.to_sat() == POSTAGE
            && taproot(&out.script_pubkey)
            && out.script_pubkey != self.treasury
    }

    fn transition(&self, tx: &Transaction, old: &Title) -> Option<(Kind, Title)> {
        if Some(tx.input.first()?.previous_output) != old.anchor || tx.input.len() < 2 {
            return None;
        }
        let destination = tx.output.first()?;
        if !self.recipient(destination) {
            return None;
        }
        let mut next = old.clone();
        next.anchor = Some(OutPoint::new(tx.compute_txid(), 0));
        let kind = match wire::action(tx)? {
            action @ (Action::List | Action::OpenList | Action::Unlist) => {
                let list = action != Action::Unlist;
                if old.listed == list
                    || destination.script_pubkey != old.owner
                    || !(2..=3).contains(&tx.output.len())
                {
                    return None;
                }
                next.listed = list;
                next.open_sale = action == Action::OpenList;
                if list {
                    Kind::List
                } else {
                    Kind::Unlist
                }
            }
            Action::Sell => {
                let q = quote(old.paid_sats)?;
                if !old.listed
                    || old.open_sale
                    || destination.script_pubkey == old.owner
                    || !(4..=5).contains(&tx.output.len())
                    || !pays(&tx.output[1], &old.owner, q.seller_sats)
                    || !pays(&tx.output[2], &self.treasury, q.service_sats)
                    || (tx.output.len() == 5
                        && tx.output[3].script_pubkey != destination.script_pubkey)
                {
                    return None;
                }
                next.owner = destination.script_pubkey.clone();
                next.paid_sats = q.price_sats;
                next.listed = false;
                next.open_sale = false;
                Kind::Sale
            }
        };
        Some((kind, next))
    }

    pub fn index(
        &mut self,
        height: u32,
        tx_index: u32,
        tx: &Transaction,
        previous: impl FnOnce(OutPoint) -> Result<TxOut>,
        history: &mut Vec<Event>,
    ) -> Result<()> {
        let mut spent = tx
            .input
            .iter()
            .filter_map(|input| self.live.get(&input.previous_output).copied());
        if let Some(first) = spent.next() {
            let others: Vec<_> = spent.collect();
            let single = others.is_empty();
            let txid = tx.compute_txid();
            for plot in std::iter::once(first).chain(others) {
                let old = &self.titles[&plot];
                let valid = if single {
                    self.transition(tx, old)
                } else {
                    None
                };
                let (kind, title) = valid.unwrap_or_else(|| {
                    (
                        Kind::Freeze,
                        Title {
                            anchor: None,
                            listed: false,
                            open_sale: false,
                            ..old.clone()
                        },
                    )
                });
                let event = Event {
                    height,
                    tx_index,
                    txid,
                    plot,
                    kind,
                    title,
                    build: None,
                };
                self.apply(&event);
                history.push(event);
            }
        } else if let Some(build) = wire::build(tx) {
            let owner = &tx.output[0].script_pubkey;
            if build.plots.iter().all(|h| {
                self.titles
                    .get(h)
                    .is_some_and(|t| t.anchor.is_some() && t.owner == *owner)
            }) && taproot(&previous(tx.input[0].previous_output)?.script_pubkey)
            {
                let plot = build.plots[0];
                history.push(Event {
                    height,
                    tx_index,
                    txid: tx.compute_txid(),
                    plot,
                    kind: Kind::Build,
                    title: self.titles[&plot].clone(),
                    build: Some(Box::new(build)),
                });
            }
        } else if let Some(buy) = wire::buy(tx) {
            if let Some(title) = self.buy_transition(&buy, tx, previous)? {
                let event = Event {
                    height,
                    tx_index,
                    txid: title.deed,
                    plot: buy.plot,
                    kind: Kind::Sale,
                    title,
                    build: None,
                };
                self.apply(&event);
                history.push(event);
            }
        } else if let Some(plot) = self.candidate(height, tx, previous)? {
            let txid = tx.compute_txid();
            let title = Title {
                deed: txid,
                owner: tx.output[0].script_pubkey.clone(),
                paid_sats: self.rules.epoch(height).unwrap().mint_sats,
                listed: false,
                open_sale: false,
                anchor: Some(OutPoint::new(txid, 0)),
            };
            let event = Event {
                height,
                tx_index,
                txid,
                plot,
                kind: Kind::Claim,
                title,
                build: None,
            };
            self.apply(&event);
            history.push(event);
        }
        Ok(())
    }
}
