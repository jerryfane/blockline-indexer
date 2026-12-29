use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::str::FromStr;

use anyhow::{bail, Context, Result};
use bitcoin::consensus::encode::deserialize_hex;
use bitcoin::{Block, BlockHash, OutPoint, Transaction, TxOut, Txid};
use serde::Deserialize;

const MAX_STDERR_BYTES: usize = 256;

const DISALLOWED_CLI_FLAGS: &[&str] = &[
    "addrinfo", "generate", "getinfo", "help", "named", "netinfo", "stdin", "version", "?",
];

const SENSITIVE_CLI_FLAGS: &[&str] = &["rpcpassword", "stdinrpcpass", "stdinwalletpassphrase"];

#[derive(Debug, Clone, Deserialize)]
pub struct BlockchainInfo {
    pub chain: String,
    pub blocks: u32,
    pub headers: u32,
    pub bestblockhash: BlockHash,
    pub time: Option<u64>,
    pub mediantime: u64,
    pub initialblockdownload: bool,
    pub pruned: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TxIndexInfo {
    pub synced: bool,
    pub best_block_height: u32,
}

pub struct Core {
    cli: PathBuf,
    args: Vec<String>,
}

impl fmt::Debug for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Core")
            .field("cli", &self.cli)
            .field("arg_count", &self.args.len())
            .finish()
    }
}

struct CliFailure {
    exit_code: Option<i32>,
    stderr: String,
}

impl Core {
    pub fn new(cli: PathBuf, args: Vec<String>) -> Result<Self> {
        if cli.as_os_str().is_empty() {
            bail!("bitcoin-cli path must not be empty");
        }
        for arg in &args {
            validate_cli_arg(arg)?;
        }
        Ok(Self { cli, args })
    }

    pub fn blockchain_info(&self) -> Result<BlockchainInfo> {
        let out = self
            .run_rpc("getblockchaininfo", &[])
            .map_err(|err| format_cli_failure("getblockchaininfo", err))?;
        let trimmed = out.trim();
        if trimmed.is_empty() {
            bail!("bitcoin-cli getblockchaininfo returned empty output");
        }
        serde_json::from_str(trimmed).context("invalid JSON from bitcoin-cli getblockchaininfo")
    }

    pub fn txindex_info(&self) -> Result<Option<TxIndexInfo>> {
        let out = self
            .run_rpc("getindexinfo", &["txindex"])
            .map_err(|err| format_cli_failure("getindexinfo", err))?;
        let trimmed = out.trim();
        if trimmed.is_empty() {
            bail!("bitcoin-cli getindexinfo txindex returned empty output");
        }
        let mut map: BTreeMap<String, TxIndexInfo> = serde_json::from_str(trimmed)
            .context("invalid JSON from bitcoin-cli getindexinfo txindex")?;
        Ok(map.remove("txindex"))
    }

    pub fn tip(&self) -> Result<u32> {
        let out = self
            .run_rpc("getblockcount", &[])
            .map_err(|err| format_cli_failure("getblockcount", err))?;
        let trimmed = out.trim();
        if trimmed.is_empty() {
            bail!("bitcoin-cli getblockcount returned empty output");
        }
        trimmed
            .parse::<u32>()
            .with_context(|| format!("invalid block height from getblockcount: {trimmed:?}"))
    }

    pub fn hash(&self, height: u32) -> Result<BlockHash> {
        let height_arg = height.to_string();
        let out = self
            .run_rpc("getblockhash", &[height_arg.as_str()])
            .map_err(|err| format_cli_failure("getblockhash", err))?;
        let trimmed = out.trim();
        if trimmed.is_empty() {
            bail!("bitcoin-cli getblockhash {height} returned empty output");
        }
        BlockHash::from_str(trimmed)
            .with_context(|| format!("invalid block hash from getblockhash {height}"))
    }

    pub fn block(&self, hash: BlockHash) -> Result<Block> {
        let hash_arg = hash.to_string();
        let out = self
            .run_rpc("getblock", &[hash_arg.as_str(), "0"])
            .map_err(|err| format_cli_failure("getblock", err))?;
        decode_verified_block(hash, &out)
    }

    pub fn mempool(&self) -> Result<Vec<Transaction>> {
        let out = self
            .run_rpc("getrawmempool", &["false"])
            .map_err(|err| format_cli_failure("getrawmempool", err))?;
        let txids = parse_mempool_txids(&out)?;
        let mut txs = Vec::with_capacity(txids.len());
        for txid in txids {
            let txid_arg = txid.to_string();
            match self.run_rpc("getrawtransaction", &[txid_arg.as_str(), "false"]) {
                Ok(raw_hex) => {
                    let tx = decode_verified_tx(txid, &raw_hex)?;
                    txs.push(tx);
                }
                Err(RpcError::Cli(failure)) if is_tx_not_found(&failure) => {
                    continue;
                }
                Err(err) => {
                    return Err(format_cli_failure("getrawtransaction", err))
                        .with_context(|| format!("failed to fetch mempool transaction {txid}"));
                }
            }
        }
        Ok(txs)
    }

    pub fn previous(&self, outpoint: OutPoint) -> Result<TxOut> {
        let txid_arg = outpoint.txid.to_string();
        let raw_hex = match self.run_rpc("getrawtransaction", &[txid_arg.as_str(), "false"]) {
            Ok(raw) => raw,
            Err(RpcError::Cli(failure)) if is_tx_not_found(&failure) => {
                bail!(
                    "previous transaction {} not found (Bitcoin Core requires txindex=1)",
                    outpoint.txid
                );
            }
            Err(err) => {
                return Err(format_cli_failure("getrawtransaction", err)).with_context(|| {
                    format!("failed to fetch previous transaction {}", outpoint.txid)
                });
            }
        };
        let tx = decode_verified_tx(outpoint.txid, &raw_hex)?;
        let vout = usize::try_from(outpoint.vout)
            .with_context(|| format!("vout {} out of range", outpoint.vout))?;
        tx.output.into_iter().nth(vout).with_context(|| {
            format!(
                "output index {} out of bounds for transaction {}",
                outpoint.vout, outpoint.txid
            )
        })
    }

    fn run_rpc(&self, method: &str, rpc_args: &[&str]) -> std::result::Result<String, RpcError> {
        let output = Command::new(&self.cli)
            .args(&self.args)
            .arg(method)
            .args(rpc_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| RpcError::Io(anyhow::Error::new(err)))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            return Err(RpcError::Cli(CliFailure {
                exit_code: output.status.code(),
                stderr,
            }));
        }

        String::from_utf8(output.stdout).map_err(|err| {
            RpcError::Io(
                anyhow::Error::new(err)
                    .context(format!("bitcoin-cli {method} produced non-UTF-8 stdout")),
            )
        })
    }
}

enum RpcError {
    Io(anyhow::Error),
    Cli(CliFailure),
}

fn format_cli_failure(method: &str, err: RpcError) -> anyhow::Error {
    match err {
        RpcError::Io(io_err) => io_err.context(format!("failed to execute bitcoin-cli {method}")),
        RpcError::Cli(failure) => {
            let summary = sanitize_stderr(&failure.stderr);
            match (failure.exit_code, summary.is_empty()) {
                (Some(code), false) => {
                    anyhow::anyhow!("bitcoin-cli {method} failed (exit {code}): {summary}")
                }
                (Some(code), true) => anyhow::anyhow!("bitcoin-cli {method} failed (exit {code})"),
                (None, false) => {
                    anyhow::anyhow!("bitcoin-cli {method} terminated by signal: {summary}")
                }
                (None, true) => anyhow::anyhow!("bitcoin-cli {method} terminated by signal"),
            }
        }
    }
}

fn validate_cli_arg(arg: &str) -> Result<()> {
    if arg.is_empty() {
        bail!("bitcoin-cli config arg must not be empty");
    }
    if arg.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
        bail!("bitcoin-cli config arg contains disallowed control characters");
    }
    if !arg.starts_with('-') {
        bail!("bitcoin-cli config args must be option flags starting with '-'");
    }
    let body = arg
        .strip_prefix("--")
        .or_else(|| arg.strip_prefix('-'))
        .unwrap_or("");
    if body.is_empty() || body.starts_with('-') {
        bail!("bitcoin-cli config arg is not a valid option flag");
    }
    let name = body.split_once('=').map_or(body, |(k, _)| k);
    if name.is_empty() {
        bail!("bitcoin-cli config arg has empty option name");
    }
    let lower = name.to_ascii_lowercase();
    if SENSITIVE_CLI_FLAGS.contains(&lower.as_str()) {
        bail!("bitcoin-cli -{lower} option is not allowed; use cookie auth or bitcoin.conf");
    }
    if DISALLOWED_CLI_FLAGS.contains(&lower.as_str()) {
        bail!("bitcoin-cli -{lower} option is not allowed in config args");
    }
    Ok(())
}

fn is_tx_not_found(failure: &CliFailure) -> bool {
    let lower = failure.stderr.to_ascii_lowercase();
    let has_code = failure.exit_code == Some(5) || lower.contains("error code: -5");
    has_code && lower.contains("no such mempool")
}

fn sanitize_stderr(stderr: &str) -> String {
    let collapsed = stderr.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() <= MAX_STDERR_BYTES {
        return collapsed;
    }
    let mut end = MAX_STDERR_BYTES;
    while end > 0 && !collapsed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &collapsed[..end])
}

fn parse_mempool_txids(raw_json: &str) -> Result<Vec<Txid>> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        bail!("bitcoin-cli getrawmempool returned empty output");
    }
    let raw_ids: Vec<String> = serde_json::from_str(trimmed)
        .context("invalid JSON array from bitcoin-cli getrawmempool")?;
    let mut txids = Vec::with_capacity(raw_ids.len());
    for raw_id in raw_ids {
        let txid = Txid::from_str(&raw_id)
            .with_context(|| format!("invalid txid in getrawmempool response: {raw_id:?}"))?;
        txids.push(txid);
    }
    Ok(txids)
}

fn decode_verified_block(expected_hash: BlockHash, raw_hex: &str) -> Result<Block> {
    let hex = raw_hex.trim();
    if hex.is_empty() {
        bail!("bitcoin-cli getblock {expected_hash} returned empty output");
    }
    let block: Block = deserialize_hex(hex)
        .with_context(|| format!("failed to deserialize block {expected_hash}"))?;
    let actual_hash = block.block_hash();
    if actual_hash != expected_hash {
        bail!("block hash mismatch: expected {expected_hash}, got {actual_hash}");
    }
    if !block.check_merkle_root() {
        bail!("block {expected_hash} failed merkle root verification");
    }
    if !block.check_witness_commitment() {
        bail!("block {expected_hash} failed witness commitment verification");
    }
    Ok(block)
}

fn decode_verified_tx(expected_txid: Txid, raw_hex: &str) -> Result<Transaction> {
    let hex = raw_hex.trim();
    if hex.is_empty() {
        bail!("bitcoin-cli getrawtransaction {expected_txid} returned empty output");
    }
    let tx: Transaction = deserialize_hex(hex)
        .with_context(|| format!("failed to deserialize transaction {expected_txid}"))?;
    let actual_txid = tx.compute_txid();
    if actual_txid != expected_txid {
        bail!("transaction id mismatch: expected {expected_txid}, got {actual_txid}");
    }
    Ok(tx)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    const GENESIS_HASH: &str = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
    const GENESIS_TXID: &str = "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";
    const GENESIS_TX_HEX: &str = concat!(
        "01000000010000000000000000000000000000000000000000000000000000000000000000",
        "ffffffff4d04ffff001d0104455468652054696d65732030332f4a616e2f32303039204368",
        "616e63656c6c6f72206f6e206272696e6b206f66207365636f6e64206261696c6f75742066",
        "6f722062616e6b73ffffffff0100f2052a01000000434104678afdb0fe5548271967f1a671",
        "30b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4cef38c4f35504e51ec112de5c38",
        "4df7ba0b8d578a4c702b6bf11d5fac00000000"
    );
    const GENESIS_BLOCK_HEX: &str = concat!(
        "010000000000000000000000000000000000000000000000000000000000000000000000",
        "3ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa4b1e5e4a",
        "29ab5f49ffff001d1dac2b7c01",
        "01000000010000000000000000000000000000000000000000000000000000000000000000",
        "ffffffff4d04ffff001d0104455468652054696d65732030332f4a616e2f32303039204368",
        "616e63656c6c6f72206f6e206272696e6b206f66207365636f6e64206261696c6f75742066",
        "6f722062616e6b73ffffffff0100f2052a01000000434104678afdb0fe5548271967f1a671",
        "30b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4cef38c4f35504e51ec112de5c38",
        "4df7ba0b8d578a4c702b6bf11d5fac00000000"
    );

    static SCRIPT_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct StubCli {
        path: PathBuf,
    }

    impl StubCli {
        fn new(body: &str) -> Self {
            let id = SCRIPT_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "blockline-core-test-{}-{id}.sh",
                std::process::id()
            ));
            let script = format!("#!/bin/sh\n{body}\n");
            use std::io::Write;
            fs::File::create_new(&path)
                .unwrap()
                .write_all(script.as_bytes())
                .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod stub cli");
            Self { path }
        }

        fn core(&self, args: Vec<String>) -> Core {
            Core::new(self.path.clone(), args).expect("construct Core")
        }
    }

    impl Drop for StubCli {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    #[test]
    fn new_accepts_config_flags_and_rejects_unsafe_args() {
        let ok = Core::new(
            PathBuf::from("bitcoin-cli"),
            vec![
                "-regtest".into(),
                "-datadir=/var/lib/bitcoin".into(),
                "--rpcport=18443".into(),
            ],
        );
        assert!(ok.is_ok());

        let empty_cli = Core::new(PathBuf::new(), vec![]);
        assert!(empty_cli.is_err());

        for bad in [
            "getblockcount",
            "",
            "-",
            "--",
            "-=val",
            "-named",
            "-stdin",
            "-generate",
            "-regtest\ngetblockcount",
        ] {
            let res = Core::new(PathBuf::from("bitcoin-cli"), vec![bad.into()]);
            assert!(res.is_err(), "expected arg {bad:?} to be rejected");
        }

        for secret_arg in [
            "-rpcpassword=supersecret",
            "--rpcpassword=supersecret",
            "-RPCPASSWORD=supersecret",
            "-rpcpassword",
            "-stdinrpcpass",
        ] {
            let err = Core::new(PathBuf::from("bitcoin-cli"), vec![secret_arg.into()])
                .expect_err("rpcpassword must be rejected");
            assert!(
                !err.to_string().contains("supersecret"),
                "error leaked secret value: {err}"
            );
        }
    }

    #[test]
    fn block_decodes_genesis_and_rejects_hash_merkle_and_truncation() {
        let genesis_hash = BlockHash::from_str(GENESIS_HASH).unwrap();
        let expected_txid = Txid::from_str(GENESIS_TXID).unwrap();

        let stub = StubCli::new(&format!(
            r#"if [ "$1" = "-regtest" ] && [ "$2" = "getblock" ] && [ "$4" = "0" ]; then
    printf '%s\n' '{GENESIS_BLOCK_HEX}'
else
    echo "unexpected args: $*" >&2
    exit 1
fi"#
        ));
        let core = stub.core(vec!["-regtest".into()]);
        let block = core.block(genesis_hash).expect("decode genesis block");
        assert_eq!(block.block_hash(), genesis_hash);
        assert_eq!(block.txdata.len(), 1);
        assert_eq!(block.txdata[0].compute_txid(), expected_txid);
        assert_eq!(block.txdata[0].output[0].value.to_sat(), 5_000_000_000);

        let wrong_hash =
            BlockHash::from_str("00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048")
                .unwrap();
        let err = core
            .block(wrong_hash)
            .expect_err("wrong block hash must be rejected");
        assert!(err.to_string().contains("block hash mismatch"));

        let mut tampered_hex = GENESIS_BLOCK_HEX.to_string();
        tampered_hex.pop();
        tampered_hex.push('1');
        let bad_merkle_stub = StubCli::new(&format!("printf '%s\\n' '{tampered_hex}'"));
        let err = bad_merkle_stub
            .core(vec![])
            .block(genesis_hash)
            .expect_err("tampered merkle root must be rejected");
        assert!(err.to_string().contains("merkle root"));

        let truncated_hex = &GENESIS_BLOCK_HEX[..GENESIS_BLOCK_HEX.len() - 10];
        let truncated_stub = StubCli::new(&format!("printf '%s\\n' '{truncated_hex}'"));
        assert!(truncated_stub.core(vec![]).block(genesis_hash).is_err());
    }

    #[test]
    fn mempool_skips_dropped_tx_and_rejects_errors_and_wrong_txid() {
        let missing_txid = "0000000000000000000000000000000000000000000000000000000000000001";
        let stub = StubCli::new(&format!(
            r#"case "$1" in
    getrawmempool)
        printf '["%s","%s"]\n' '{missing_txid}' '{GENESIS_TXID}'
        ;;
    getrawtransaction)
        if [ "$2" = "{missing_txid}" ]; then
            printf 'error code: -5\nerror message:\nNo such mempool transaction. Use -txindex\n' >&2
            exit 5
        elif [ "$2" = "{GENESIS_TXID}" ]; then
            printf '%s\n' '{GENESIS_TX_HEX}'
        else
            exit 1
        fi
        ;;
    *)
        exit 1
        ;;
esac"#
        ));
        let txs = stub
            .core(vec![])
            .mempool()
            .expect("mempool with dropped tx");
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0].compute_txid(), Txid::from_str(GENESIS_TXID).unwrap());

        let rpc_err_stub = StubCli::new(
            r#"echo "error: Could not connect to the server 127.0.0.1:8332" >&2
exit 1"#,
        );
        assert!(rpc_err_stub.core(vec![]).mempool().is_err());

        let tx_fetch_err_stub = StubCli::new(&format!(
            r#"if [ "$1" = "getrawmempool" ]; then
    printf '["%s"]\n' '{GENESIS_TXID}'
else
    echo "error: timeout on transient error" >&2
    exit 1
fi"#
        ));
        assert!(tx_fetch_err_stub.core(vec![]).mempool().is_err());

        let wrong_txid_stub = StubCli::new(&format!(
            r#"if [ "$1" = "getrawmempool" ]; then
    printf '["%s"]\n' '{missing_txid}'
else
    printf '%s\n' '{GENESIS_TX_HEX}'
fi"#
        ));
        let err = wrong_txid_stub
            .core(vec![])
            .mempool()
            .expect_err("wrong txid must be rejected");
        assert!(err.to_string().contains("transaction id mismatch"));
    }

    #[test]
    fn previous_returns_txout_and_rejects_missing_out_of_bounds_or_truncated() {
        let txid = Txid::from_str(GENESIS_TXID).unwrap();
        let stub = StubCli::new(&format!("printf '%s\\n' '{GENESIS_TX_HEX}'"));
        let core = stub.core(vec![]);

        let txout = core
            .previous(OutPoint { txid, vout: 0 })
            .expect("fetch previous output");
        assert_eq!(txout.value.to_sat(), 5_000_000_000);

        let oob = core
            .previous(OutPoint { txid, vout: 1 })
            .expect_err("out-of-bounds vout must fail");
        assert!(oob.to_string().contains("out of bounds"));

        let no_txindex = StubCli::new(
            r#"printf 'error code: -5\nerror message:\nNo such mempool transaction. Use -txindex\n' >&2
exit 5"#,
        );
        let err = no_txindex
            .core(vec![])
            .previous(OutPoint { txid, vout: 0 })
            .expect_err("missing tx must fail");
        assert!(err.to_string().contains("txindex=1"));

        let truncated_tx = &GENESIS_TX_HEX[..GENESIS_TX_HEX.len() - 8];
        let truncated_stub = StubCli::new(&format!("printf '%s\\n' '{truncated_tx}'"));
        assert!(truncated_stub
            .core(vec![])
            .previous(OutPoint { txid, vout: 0 })
            .is_err());
    }

    #[test]
    fn tip_and_hash_parse_valid_and_reject_malformed() {
        let stub = StubCli::new(&format!(
            r#"case "$1" in
    getblockcount) printf '840000\n' ;;
    getblockhash)
        if [ "$2" = "0" ]; then
            printf '%s\n' '{GENESIS_HASH}'
        else
            printf 'not-a-hash\n'
        fi
        ;;
    *) exit 1 ;;
esac"#
        ));
        let core = stub.core(vec![]);
        assert_eq!(core.tip().expect("parse tip"), 840_000);
        assert_eq!(
            core.hash(0).expect("parse genesis hash"),
            BlockHash::from_str(GENESIS_HASH).unwrap()
        );
        assert!(core.hash(1).is_err());

        let bad_tip = StubCli::new("printf 'not-a-number\\n'");
        assert!(bad_tip.core(vec![]).tip().is_err());
    }

    #[test]
    fn blockchain_and_txindex_info_parse_valid_and_reject_malformed() {
        let stub = StubCli::new(&format!(
            r#"case "$1" in
    getblockchaininfo)
        printf '{{"chain":"signet","blocks":337200,"headers":337200,"bestblockhash":"%s","time":1767000000,"mediantime":1766999400,"verificationprogress":0.999999,"initialblockdownload":false,"pruned":false}}\n' '{GENESIS_HASH}'
        ;;
    getindexinfo)
        if [ "$2" = "txindex" ]; then
            printf '{{"txindex":{{"synced":true,"best_block_height":337200}}}}\n'
        else
            exit 1
        fi
        ;;
    *) exit 1 ;;
esac"#
        ));
        let core = stub.core(vec![]);
        let info = core.blockchain_info().expect("parse getblockchaininfo");
        assert_eq!(info.chain, "signet");
        assert_eq!(info.blocks, 337_200);
        assert_eq!(info.headers, 337_200);
        assert_eq!(info.time, Some(1_767_000_000));
        assert!(!info.initialblockdownload);
        assert!(!info.pruned);

        let txindex = core
            .txindex_info()
            .expect("parse getindexinfo")
            .expect("txindex present");
        assert_eq!(
            txindex,
            TxIndexInfo {
                synced: true,
                best_block_height: 337_200,
            }
        );

        let no_txindex = StubCli::new("printf '{}\\n'");
        assert_eq!(no_txindex.core(vec![]).txindex_info().unwrap(), None);

        let bad_json = StubCli::new("printf 'not-json\\n'");
        assert!(bad_json.core(vec![]).blockchain_info().is_err());
        assert!(bad_json.core(vec![]).txindex_info().is_err());
    }
}
