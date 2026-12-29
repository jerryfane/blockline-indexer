//! A local read-only gateway. HTTP requests never invoke bitcoin-cli or select files.
use crate::{
    core::Core,
    land::{Rules, MAP},
    State, USAGE,
};
use anyhow::{bail, ensure, Context, Result};
use bitcoin::{blockdata::constants::genesis_block, BlockHash, Network};
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    sync::{Arc, RwLock},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_AGE_MS: u64 = 300_000;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

struct World {
    height: u32,
    tip: BlockHash,
    json: Vec<u8>,
}

#[derive(Clone)]
struct Feed {
    checked: u64,
    world: Arc<World>,
}

type Published = RwLock<Option<Feed>>;

fn healthy(core: &Core, network: Network) -> Result<(u32, BlockHash)> {
    let info = core.blockchain_info()?;
    let chain = if network == Network::Bitcoin {
        "main"
    } else {
        "signet"
    };
    ensure!(
        info.chain == chain && core.hash(0)? == genesis_block(network).block_hash(),
        "wrong Core network"
    );
    ensure!(
        !info.pruned
            && !info.initialblockdownload
            && info.blocks == info.headers
            && info.blocks > 0,
        "need a synced, unpruned Core node"
    );
    let now = now_ms()? / 1000;
    let time = info.time.unwrap_or(info.mediantime);
    ensure!(
        time <= now + 7200 && now.saturating_sub(time) <= 21600,
        "Core tip time out of range"
    );
    let index = core.txindex_info()?.context("enable txindex=1")?;
    ensure!(
        index.synced && index.best_block_height >= info.blocks,
        "txindex is behind"
    );
    Ok((info.blocks, info.bestblockhash))
}

fn refresh(
    core: &Core,
    rules: &Rules,
    path: &Path,
    cached: &mut Option<Arc<World>>,
) -> Result<Feed> {
    let (height, tip) = healthy(core, rules.network)?;
    if let Some(world) = cached
        .as_ref()
        .filter(|w| (w.height, w.tip) == (height, tip))
    {
        return Ok(Feed {
            checked: now_ms()?,
            world: Arc::clone(world),
        });
    }
    // Sync mutates history as it goes. Only carry a fully verified checkpoint into the next poll.
    let mut state = State::open(path, rules)?;
    if height < state.height {
        let ancestor = height
            .checked_sub(rules.epochs[0].height)
            .and_then(|i| state.blocks.get(i as usize));
        ensure!(
            ancestor.is_some_and(|h| *h != tip),
            "Core returned a previous tip"
        );
    }
    state.sync(core, false)?;
    let json = serde_json::to_vec(&state.export(true)?)?;
    ensure!(
        healthy(core, rules.network)? == (state.height, state.tip),
        "Core moved during sync"
    );
    let checked = now_ms()?;
    state.write(path)?;
    let world = Arc::new(World {
        height: state.height,
        tip: state.tip,
        json,
    });
    *cached = Some(Arc::clone(&world));
    Ok(Feed { checked, world })
}

pub fn run(args: &[String]) -> Result<()> {
    let [config, dir, options @ ..] = args else {
        bail!(USAGE)
    };
    let mut rest = options;
    let (mut port, mut interval) = (47822u16, 15u64);
    while let [flag, val, more @ ..] = rest {
        match flag.as_str() {
            "--port" => port = val.parse().context("invalid port")?,
            "--interval" => interval = val.parse().context("invalid interval")?,
            "--" => break,
            _ => bail!(USAGE),
        }
        rest = more;
    }
    ensure!(
        (1..=300).contains(&interval),
        "interval must be 1–300 seconds"
    );
    let flags = match rest {
        [] => vec![],
        [dash, opts @ ..] if dash == "--" => opts.to_vec(),
        _ => bail!(USAGE),
    };
    let rules: Rules = serde_json::from_reader(File::open(config)?)?;
    rules.validate()?;
    let route = match rules.network {
        Network::Signet => "/r/blockline-signet",
        Network::Bitcoin => "/r/blockline-bitcoin",
        _ => bail!("serve requires Signet or Bitcoin rules"),
    };
    let core = Core::new(
        env::var_os("BITCOIN_CLI")
            .unwrap_or_else(|| "bitcoin-cli".into())
            .into(),
        flags,
    )?;
    fs::create_dir_all(dir)?;
    let path = Path::new(dir).join("index.json");
    if path.try_exists()? {
        State::open(&path, &rules)?;
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    eprintln!(
        "Blockline registry: http://{} ({route})",
        listener.local_addr()?
    );
    let shared = Arc::new(Published::new(None));
    let published = Arc::clone(&shared);
    thread::Builder::new().name("sync".into()).spawn(move || {
        let mut cached = None;
        loop {
            match refresh(&core, &rules, &path, &mut cached) {
                Ok(feed) => *published.write().unwrap() = Some(feed),
                Err(error) => {
                    *published.write().unwrap() = None;
                    let _ = writeln!(std::io::stderr(), "Registry unavailable: {error:#}");
                }
            }
            thread::sleep(Duration::from_secs(interval));
        }
    })?;
    // Bound the number of readers, even if a browser preconnects without sending a request.
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for stream in listener.incoming() {
                    match stream {
                        Ok(stream) => {
                            let _ = respond(stream, route, &shared);
                        }
                        Err(e) => {
                            eprintln!("Accept failed: {e}");
                            thread::sleep(Duration::from_secs(1));
                        }
                    }
                }
            });
        }
    });
    Ok(())
}

fn respond(mut stream: TcpStream, route: &str, shared: &Published) -> Result<()> {
    let mut buf = [0; 8192];
    let mut used = 0;
    let start = Instant::now();
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let (method, path) = loop {
        stream.set_read_timeout(Some(
            IO_TIMEOUT
                .checked_sub(start.elapsed())
                .context("request timed out")?,
        ))?;
        let n = stream.read(&mut buf[used..])?;
        if n == 0 {
            return Ok(());
        }
        used += n;
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut req = httparse::Request::new(&mut headers);
        match req.parse(&buf[..used]) {
            Ok(httparse::Status::Complete(_)) => break (req.method.unwrap(), req.path.unwrap()),
            Ok(httparse::Status::Partial) if used < buf.len() => continue,
            _ => return send(stream, "400 Bad Request", "text/plain", false, "", &[]),
        }
    };
    let head = method == "HEAD";
    if path != route && path != "/r/blockline-plots" {
        return send(stream, "404 Not Found", "text/plain", head, "", &[]);
    }
    match method {
        "OPTIONS" => return send(stream, "204 No Content", "text/plain", true, "", &[]),
        "GET" | "HEAD" => (),
        _ => {
            return send(
                stream,
                "405 Method Not Allowed",
                "text/plain",
                true,
                "",
                &[],
            )
        }
    }
    if path == "/r/blockline-plots" {
        return send(stream, "200 OK", "application/octet-stream", head, "", MAP);
    }
    let now = now_ms()?;
    let feed = shared.read().unwrap().clone();
    let Some(feed) = feed.filter(|f| now >= f.checked && now - f.checked < MAX_AGE_MS) else {
        return send(
            stream,
            "503 Service Unavailable",
            "application/json",
            head,
            "",
            &[],
        );
    };
    // Only the check time changes between blocks. Keep the serialized world shared, not the lock.
    let prefix = format!("{{\"checked\":{},", feed.checked);
    send(
        stream,
        "200 OK",
        "application/json",
        head,
        &prefix,
        &feed.world.json[1..],
    )
}

fn send(
    mut stream: TcpStream,
    status: &str,
    mime: &str,
    head: bool,
    prefix: &str,
    bytes: &[u8],
) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\n\
        Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
        Access-Control-Allow-Private-Network: true\r\nAllow: GET, HEAD, OPTIONS\r\n\
        X-Content-Type-Options: nosniff\r\n"
    )?;
    if !status.starts_with("204") {
        write!(
            stream,
            "Content-Type: {mime}\r\nContent-Length: {}\r\n",
            prefix.len() + bytes.len()
        )?;
    }
    stream.write_all(b"\r\n")?;
    if !head {
        stream.write_all(prefix.as_bytes())?;
        stream.write_all(bytes)?;
    }
    Ok(())
}
