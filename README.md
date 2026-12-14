# Blockline land indexer

An independent Rust reader for Blockline deeds. It derives titles from Bitcoin blocks, not from a publisher database. No parent inscription, privileged issuer, pre-mint, wallet connection or OrdStudio account is required. The indexer never signs, reserves plots or broadcasts transactions.

**Experimental protocol v1. No production deployment or official treasury. Use regtest.** A transfer of the physical inscription outside the protocol freezes the plot. A losing claim still pays its Bitcoin outputs. Do not send funds or list a real inscription using these rules.

## Run

Use Rust 1.85+ and Bitcoin Core with `txindex=1`, available block data and `bitcoin-cli` on PATH (or set `BITCOIN_CLI` to its path). Wait for Core to finish syncing the transaction index. The node validates Bitcoin; this reader parses a strict subset of Ord envelopes directly. No second ord database is required. Use only a trusted local node, configuration and state directory.

```sh
cargo test --locked
cargo build --locked
./target/debug/blockline-indexer quote 10000
```

This returns a 13,000 sat sale: 12,400 to the seller and 600 to the treasury. It is not a request for payment.

For an isolated regtest chain with a loaded wallet, create a **test** treasury address. All participants must use the same rules file, including the same address. Keep local files outside this checkout.

```sh
mkdir -p ../blockline-data
address=$(bitcoin-cli -regtest getnewaddress '' bech32m)
printf '{"network":"regtest","treasury":"%s","epochs":[{"height":105,"mint_sats":10000}]}\n' "$address" > ../blockline-data/rules.json
./target/debug/blockline-indexer sync ../blockline-data/rules.json ../blockline-data/index.json --mempool -- -regtest
./target/debug/blockline-indexer plot ../blockline-data/index.json 104
```

`sync` takes a snapshot, not a subscription. Run again for new blocks or mempool changes. Only one writer per index. Bitcoin CLI options follow `--`; use cookie authentication, not passwords on the command line. The first run reads blocks from the first epoch height. Each later run checks the chain, removes events after the common ancestor, builds forward in block order and replaces the state file atomically. Use a fresh path to rebuild; never import a peer's state as proof. `plot` reads that local snapshot and includes its hash and height. It is not a live check.

`--mempool` inspects this node's view, including conflicting candidates for the same plot. A positive match makes a plot **pending**, not owned. No pending record survives a successful fresh scan unless observed again. Without a scan the status is **unclaimed**, not **available**. A failure is not an empty pool: check the command's exit code and don't present an old snapshot as current. A full scan makes one CLI call per pending transaction; it is intended for small networks, not a busy public explorer.

## Consensus rules for the experiment

### Identity, land and amounts

* The deployment is identified by the Bitcoin network, protocol version, eligibility bitmap and exact rules (treasury and ordered mint epochs). There is no default mainnet deployment. Different settings are different registries. A rule change requires explicit agreement and a new snapshot; never reprice historical transactions using a live USD feed.
* `plots.bin` is the canonical v21 survey, not a mint. For plot `h` in `0..=2100000`, bit `h % 8` of byte `h / 8` (least significant bit first) is one iff buildable. Everything else is protected. The map contains 1,240,819 eligible plots. SHA-256: `2b4af62a076dd28d5c565927a1368573a911bcf53aa5f16a7192ea5d3b18d515`. It freezes results from the v21 local world's `landSurvey(blockline.scene.walk).reason(h)` with frontier height 2,100,000, no live updates, and no edits: empty reason means eligible. Stations, the Tree of Life, roads, homes and other public space stay out. Future cosmetic or terrain changes cannot rewrite titles. Examples: #104 buildable; #0 protected; #842105 rail corridor.
* A plot maps to a Bitcoin **height**, not a block hash. Only plots below the containing block's height exist for this purpose. Epoch heights are positive, strictly increasing; use the last epoch effective at or before the containing height. Minimum mint 10,000 sats. The inaugural purchase goes to the configured P2TR treasury. The separate proposed $2 asset creation fee does **not** apply to deeds.
* All title outputs are exactly 1,000 sats at output 0, to a valid Taproot key other than the treasury. Postage follows the inscription. The owner is the exact output script, not an account, identity or wallet label.

### Claim

The first valid reveal wins by `(height, transaction position, inscription index)` on the active chain, never by arrival time, transaction ID, commit order or fee rate. V1 allows only one envelope, so the index is always `i0`. Its inscription ID is permanent. A claim transaction has one input spending a P2TR output, empty scriptSig and exactly three witness items: a 64-byte signature, the script below, and a 33-byte control block with leaf version `0xc0` (either parity). No annex. All pushes use direct byte lengths, including `01 01` for the tag. The script is:

```text
<32-byte x-only key> OP_CHECKSIG OP_0 OP_IF <ord> <01> <application/json> OP_0 <body> OP_ENDIF
```

The body must be byte-for-byte this ASCII form, substituting a canonical unsigned decimal height without leading zeros:

```json
{"p":"blockline","v":1,"op":"claim","block":104}
```

Exactly two outputs: the title, then the full mint price to the treasury. Fund the commit appropriately; no reveal change. A different inscription with the same body is not another title. Indexers cannot prevent a competing reveal, refund losing transactions or guarantee exclusivity in the mempool.

### Opt-in listing, withdrawal and settlement

The current outpoint is authoritative. A transaction spending it must put it first, keep the sat at offset zero in output 0, have at least one additional funding input, and spend no other active title. Input 0 must have empty scriptSig and one 64-byte Taproot key-path signature (default sighash). Core enforces the signature. The last output is exactly zero sats and `OP_RETURN 04` followed by four ASCII bytes:

| Bytes | Preconditions | Outputs before the marker, in order |
|---|---|---|
| `BL1L` | Owned, not listed | Same owner title; optional change |
| `BL1U` | Listed | Same owner title; optional change |
| `BL1S` | Listed | New owner title; exact seller proceeds to the previous owner script; exact service fee to treasury; optional change to the new owner script |

A listing is **not** a spending authorization. The current holder still signs the specific settlement. List and withdraw cost a transaction each. A new owner always starts unlisted. No bundled sales. Prices use integer sats:

```text
price   = floor((13 * last_paid + 5) / 10)
service = floor((price - last_paid) / 5)
seller  = price - service
```

The service fee is 20% of appreciation, not of the entire purchase. Network fees are separate. No quote is valid beyond Bitcoin's supply less postage. Example sequence `(price, seller, service)`: `(13000,12400,600)`, `(16900,16120,780)`, `(21970,20956,1014)`, `(28561,27243,1318)`.

**Every other spend freezes the title.** That includes a gift, an ordinary marketplace transfer, moving to another address in the same wallet, consolidation, an incorrect fee, a sale without listing, or spending multiple deeds together. The snapshot retains the last recognized owner for audit but grants no active rights, cannot be relisted and cannot be reclaimed. Only a chain reorganization removing that spend can reverse this in v1. Wallets must isolate these outputs. A recovery policy would require a protocol change.

Bitcoin can move the sat independently of these game rules. The indexer enforces observable outputs, not the parties' identity, private agreements or side payments. It cannot stop control of a key changing hands. Listings and gameplay must consume only live indexed titles, never bare wallet possession.
