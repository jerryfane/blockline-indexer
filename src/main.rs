mod core;
mod land;
mod serve;
mod wire;

use anyhow::{bail, ensure, Context, Result};
use bitcoin::{blockdata::constants::genesis_block, Address, BlockHash, Txid};
use core::Core;
use land::{quote, Event, Registry, Rules};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::Path,
};

const STATE_VERSION: u32 = 7;
const USAGE: &str = "blockline-indexer sync RULES.json STATE.json [--mempool] [-- BITCOIN-CLI-OPTIONS...]\nblockline-indexer serve RULES.json STATE_DIR [--port PORT] [--interval SECONDS] [-- BITCOIN-CLI-OPTIONS...]\nblockline-indexer plot STATE.json HEIGHT\nblockline-indexer world STATE.json\nblockline-indexer quote PREVIOUS_SATS";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u32,
    rules: Rules,
    height: u32,
    tip: BlockHash,
    // Hashes start at activation. Keep no unrelated transactions.
    blocks: Vec<BlockHash>,
    history: Vec<Event>,
    pending: Option<BTreeMap<u32, Vec<Txid>>>,
}

impl State {
    fn open(path: &Path, rules: &Rules) -> Result<Self> {
        if path.try_exists()? {
            let saved = Self::load(path)?;
            ensure!(
                saved.rules == *rules,
                "different protocol settings; rebuild in a separate state file"
            );
            return Ok(saved);
        }
        Ok(Self {
            version: STATE_VERSION,
            rules: rules.clone(),
            height: 0,
            tip: genesis_block(rules.network).block_hash(),
            blocks: vec![],
            history: vec![],
            pending: None,
        })
    }

    fn load(path: &Path) -> Result<Self> {
        let state: Self = serde_json::from_reader(BufReader::new(File::open(path)?))?;
        state.rules.validate()?;
        ensure!(
            state.version == STATE_VERSION,
            "registry version changed; rebuild into a new file"
        );
        let expected = (state.height + 1).saturating_sub(state.rules.epochs[0].height) as usize;
        ensure!(
            state.blocks.len() == expected
                && state.blocks.last().is_none_or(|hash| *hash == state.tip),
            "inconsistent checkpoint; rebuild into a new file"
        );
        Ok(state)
    }

    fn write(&self, path: &Path) -> Result<()> {
        let mut name = path.as_os_str().to_os_string();
        let mut attempt = 0u64;
        let mut file = loop {
            let mut candidate = name.clone();
            candidate.push(format!(".{}.{attempt}.tmp", std::process::id()));
            match File::create_new(&candidate) {
                Ok(file) => {
                    name = candidate;
                    break BufWriter::new(file);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
                Err(e) => return Err(e.into()),
            }
        };
        let result = (|| -> Result<()> {
            serde_json::to_writer(&mut file, self)?;
            file.flush()?;
            file.get_ref().sync_all()?;
            fs::rename(&name, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&name);
        }
        result
    }

    fn truncate_fork(&mut self, tip: u32, hash: impl Fn(u32) -> Result<BlockHash>) -> Result<()> {
        let first = self.rules.epochs[0].height;
        self.blocks
            .truncate((tip + 1).saturating_sub(first) as usize);
        while let Some(last) = self.blocks.last() {
            if hash(first + self.blocks.len() as u32 - 1)? == *last {
                break;
            }
            self.blocks.pop();
        }
        let resume = first + self.blocks.len() as u32;
        self.history
            .truncate(self.history.partition_point(|event| event.height < resume));
        self.pending = None;
        Ok(())
    }

    fn sync(&mut self, core: &Core, scan_pool: bool) -> Result<()> {
        let mut tip = core.tip()?;
        let mut target = core.hash(tip)?;
        self.truncate_fork(tip, |h| core.hash(h))?;
        let mut registry = Registry::new(&self.rules, &self.history)?;
        let mut height = self.rules.epochs[0].height + self.blocks.len() as u32;
        loop {
            if height > tip {
                // Blocks mined while indexing are indexed too, so the mempool is read at the
                // current tip; only a block landing during the mempool read discards the attempt.
                let now = if scan_pool { core.tip()? } else { tip };
                if now == tip {
                    break;
                }
                tip = now;
                target = core.hash(tip)?;
                continue;
            }
            let hash = core.hash(height)?;
            let block = core.block(hash)?;
            if let Some(last) = self.blocks.last() {
                ensure!(
                    *last == block.header.prev_blockhash,
                    "chain changed at {height}; sync again"
                );
            }
            for (position, tx) in block.txdata.iter().enumerate().skip(1) {
                registry.index(
                    height,
                    position as u32,
                    tx,
                    |out| core.previous(out),
                    &mut self.history,
                )?;
            }
            self.blocks.push(hash);
            height += 1;
        }
        if scan_pool {
            let mut candidates: BTreeMap<u32, Vec<Txid>> = BTreeMap::new();
            for tx in core.mempool()? {
                let plot = if let Some(plot) =
                    registry.candidate(tip + 1, &tx, |out| core.previous(out))?
                {
                    Some(plot)
                } else {
                    registry.buy_candidate(&tx, |out| core.previous(out))?
                };
                if let Some(plot) = plot {
                    candidates.entry(plot).or_default().push(tx.compute_txid());
                }
            }
            for ids in candidates.values_mut() {
                ids.sort_unstable()
            }
            self.pending = Some(candidates);
        }
        // A block mined on top of `tip` during the mempool read keeps `hash(tip)` but removes
        // its transactions from the mempool, so a mempool view also needs the same tip.
        ensure!(
            self.blocks.last().is_none_or(|hash| *hash == target)
                && core.hash(tip)? == target
                && (!scan_pool || core.tip()? == tip),
            "chain changed during sync; discard attempt and retry"
        );
        self.height = tip;
        self.tip = target;
        Ok(())
    }

    fn displays(&self) -> BTreeMap<u32, &Event> {
        use land::Kind;
        let mut active: BTreeMap<u32, &Event> = BTreeMap::new();
        // Replacement and revocation are atomic across every joined plot.
        // Never uncover a superseded build when a later estate is split.
        for event in &self.history {
            if matches!(event.kind, Kind::List | Kind::Unlist | Kind::Claim) {
                continue;
            }
            let plots = event
                .build
                .as_ref()
                .map_or_else(|| std::slice::from_ref(&event.plot), |b| b.plots.as_slice());
            for h in plots {
                if let Some(old) = active.get(h).copied() {
                    for k in &old.build.as_ref().unwrap().plots {
                        active.remove(k);
                    }
                }
            }
            if event.kind == Kind::Build {
                for &h in plots {
                    active.insert(h, event);
                }
            }
        }
        active
    }

    fn world(&self) -> Result<Value> {
        self.export(false)
    }

    fn export(&self, with_titles: bool) -> Result<Value> {
        let registry = Registry::new(&self.rules, &self.history)?;
        let mut builds = Vec::new();
        for (h, event) in self.displays() {
            if event.plot != h {
                continue;
            }
            let build = event.build.as_ref().context("missing indexed build")?;
            let mut deeds = Vec::with_capacity(build.plots.len());
            for plot in &build.plots {
                let t = registry.titles.get(plot).context("missing build title")?;
                ensure!(
                    t.anchor.is_some() && t.owner == event.title.owner,
                    "inconsistent build title"
                );
                deeds.push((plot, format!("{}i0", t.deed)));
            }
            builds.push(json!({
                "id":format!("{}i0",event.txid),"height":event.height,
                "position":event.tx_index,"deeds":deeds,"body":build.body,
                "owner":Address::from_script(&event.title.owner,self.rules.network)?.to_string()
            }));
        }
        let mut world = json!({
            "protocol":"blockline-world/1","network":self.rules.network,
            "height":self.height,"tip":self.tip,"treasury":self.rules.treasury,
            "claimed":registry.titles.keys().collect::<Vec<_>>(),"builds":builds
        });
        let next_height = self.height.saturating_add(1);
        if self.rules.terraces_active_at(next_height) && self.rules.epoch(next_height).is_some() {
            world["terraces"] = json!(self.rules.terraces);
        }
        if with_titles {
            let mut titles = Vec::with_capacity(registry.titles.len());
            for (plot, t) in &registry.titles {
                let status = if t.anchor.is_none() {
                    "frozen"
                } else if t.listed {
                    "listed"
                } else {
                    "owned"
                };
                titles.push(json!({
                    "plot":plot, "status":status, "owner":Address::from_script(&t.owner,self.rules.network)?.to_string(),
                    "anchor":t.anchor.map(|a| a.to_string()), "deed":format!("{}i0",t.deed),
                    "paid_sats":t.paid_sats, "open_sale":t.open_sale
                }));
            }
            world["titles"] = Value::Array(titles);
        }
        Ok(world)
    }

    fn plot(&self, plot: u32) -> Result<Value> {
        let history: Vec<_> = self
            .history
            .iter()
            .filter(|e| e.plot == plot && e.build.is_none())
            .collect();
        let mut record = json!({"plot":plot,"height":self.height,"tip":self.tip,"network":self.rules.network,"history":history,"mempool_checked":self.pending.is_some()});
        let next_height = self.height.saturating_add(1);
        let status = if plot > self.height {
            "unformed"
        } else if !self.rules.buildable_at(plot, next_height) {
            "protected"
        } else if let Some(event) = history.last() {
            let t = &event.title;
            record["deed"] = json!(format!("{}i0", t.deed));
            record["paid_sats"] = json!(t.paid_sats);
            record["anchor"] = json!(t.anchor);
            record["open_sale"] = json!(t.open_sale);
            if t.anchor.is_none() {
                "frozen"
            } else {
                record["owner"] =
                    json!(Address::from_script(&t.owner, self.rules.network)?.to_string());
                record["next_sale"] = json!(quote(t.paid_sats));
                if t.listed {
                    if t.open_sale {
                        if let Some(ids) = self
                            .pending
                            .as_ref()
                            .and_then(|pool| pool.get(&plot))
                            .filter(|ids| !ids.is_empty())
                        {
                            record["candidates"] = json!(ids);
                        }
                    }
                    "listed"
                } else {
                    "owned"
                }
            }
        } else if let Some(epoch) = self.rules.epoch(self.height + 1) {
            record["mint_sats"] = json!(epoch.mint_sats);
            record["service_sats"] = json!(epoch.service_sats());
            record["postage_sats"] = json!(land::POSTAGE);
            record["btc_usd"] = json!(epoch.btc_usd);
            if let Some(ids) = self.pending.as_ref().and_then(|pool| pool.get(&plot)) {
                record["candidates"] = json!(ids);
                "pending"
            } else if self.pending.is_some() {
                "available"
            } else {
                "unclaimed"
            }
        } else {
            "inactive"
        };
        if let Some(event) = self.displays().get(&plot) {
            record["build"] = json!(format!("{}i0", event.txid));
        }
        record["status"] = json!(status);
        Ok(record)
    }
}

fn inputs(config: &str, options: &[String]) -> Result<(Rules, Core)> {
    let flags = match options {
        [] => vec![],
        [dash, opts @ ..] if dash == "--" => opts.to_vec(),
        _ => bail!(USAGE),
    };
    let core = Core::new(
        env::var_os("BITCOIN_CLI")
            .unwrap_or_else(|| "bitcoin-cli".into())
            .into(),
        flags,
    )?;
    let rules: Rules = serde_json::from_reader(File::open(config)?)?;
    rules.validate()?;
    Ok((rules, core))
}

fn run(args: &[String]) -> Result<Value> {
    match args {
        [cmd, amount] if cmd == "quote" => {
            let previous = amount.parse()?;
            ensure!(previous >= 10_000, "price below minimum mint");
            Ok(json!(quote(previous).context("no representable sale")?))
        }
        [cmd, path] if cmd == "world" => State::load(Path::new(path))?.world(),
        [cmd, path, plot] if cmd == "plot" => State::load(Path::new(path))?.plot(plot.parse()?),
        [cmd, config, path, rest @ ..] if cmd == "sync" => {
            let scan_pool = rest.first().is_some_and(|s| s == "--mempool");
            let options = &rest[usize::from(scan_pool)..];
            let (rules, core) = inputs(config, options)?;
            let genesis = core.hash(0)?;
            ensure!(
                genesis == genesis_block(rules.network).block_hash(),
                "node is on a different network"
            );
            let path = Path::new(path);
            let mut state = State::open(path, &rules)?;
            state.sync(&core, scan_pool)?;
            state.write(path)?;
            Ok(
                json!({"tip":state.tip,"height":state.height,"events":state.history.len(),"postage_sats":land::POSTAGE,"service_sats":state.rules.epoch(state.height + 1).map(land::Epoch::service_sats),"pending_plots":state.pending.as_ref().map(BTreeMap::len)}),
            )
        }
        _ => bail!(USAGE),
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.first().is_some_and(|cmd| cmd == "serve") {
        return serve::run(&args[1..]);
    }
    println!("{}", serde_json::to_string_pretty(&run(&args)?)?);
    Ok(())
}

#[cfg(test)]
mod tests;
