<p align="center">
  <img src="assets/blockline.png" width="100%" alt="Blockline Land Indexer — a steam train crossing a mountain valley at sunset">
</p>

<p align="center">
  <strong>Who owns plot #104? Ask Bitcoin Core.</strong><br>
  A Rust reference indexer for land deeds in <a href="https://app.ordstudio.app/d/ZLOu5FCFSIoh">Blockline</a>.
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#serve-a-local-registry-for-blockline">Serve for Blockline</a> ·
  <a href="#run-a-local-index">CLI snapshots</a> ·
  <a href="#protocol">Protocol</a> ·
  <a href="#contributing">Contributing</a> ·
  <a href="LICENSE">MIT license</a>
</p>

A Bitcoin block height is a place on the Blockline map. A player can claim a buildable plot by inscribing a deed. From then on, the indexer follows that deed through listings, sales and chain reorganizations.

Anyone with the same rules and Bitcoin blocks can reconstruct the registry. No publisher database, privileged minter or `ord` index required. The CLI reads transactions; it never signs or broadcasts them.

> [!WARNING]
> **Signet rules are live; Bitcoin mainnet activation is not yet published.** Official Signet rules are shipped in [`rules-signet.json`](rules-signet.json) (Signet test sats only). Do not guess a Bitcoin mainnet activation height or treasury address—wait for published mainnet rules. A losing claim or open-sale purchase can still pay, and an ordinary wallet transfer can permanently freeze a deed.

## Quickstart

Try a resale quote with **Rust 1.85+**. No node or wallet needed.

```sh
git clone https://github.com/jerryfane/blockline-indexer.git
cd blockline-indexer
cargo run --locked -- quote 10000
```

A plot last bought for **10,000 sats** can sell for **13,000 sats**. The seller receives **12,400** and the treasury receives **600**. The fee is 20% of the gain, not 20% of the sale price. Bitcoin transaction fees are separate.

## Serve a local registry for Blockline

Run your own land registry against Bitcoin Core. The game uses its host by default. Choosing another registry changes where it reads ownership, listings and buildings, not the rules or the fee recipient.

### Requirements

- A synced, non-pruned Bitcoin Core node with `txindex=1` (transaction index fully synced).
- `bitcoin-cli` on `PATH` (or set `BITCOIN_CLI` to its executable path), using cookie auth or `bitcoin.conf` rather than `-rpcpassword` on the command line.
- The official rules file for your network ([`rules-signet.json`](rules-signet.json) for Signet; official Bitcoin mainnet rules will be published when mainnet activates).
- A dedicated writable state directory owned by `serve` (reusing a directory with different rules is rejected).

### Run on Signet

```sh
cargo build --locked --release
./target/release/blockline-indexer serve rules-signet.json ../blockline-signet-state --port 47822 -- -signet
```

`serve` binds only to loopback (`127.0.0.1:<port>`, default `47822`), syncs continuously in the background (default `--interval 15`, range `1–120` seconds), persists `index.json` atomically inside `STATE_DIR`, and exposes only two read-only HTTP routes:

| Route | Content |
| :--- | :--- |
| `/r/blockline-signet` (or `/r/blockline-bitcoin`) | Live `blockline-world/1` JSON feed (`claimed`, `titles`, `builds`, active `terraces`, and `checked` ms). |
| `/r/blockline-plots` | Raw [`plots.bin`](plots.bin) plot survey bitmap (`application/octet-stream`). |

- **No private RPC is exposed.** Only `GET`, `HEAD`, and `OPTIONS` on those two routes are accepted; everything else returns `404` or `405`.
- **Browser CORS & loopback preflight.** Responses include read-only CORS headers (`Access-Control-Allow-Origin: *`) and Private Network Access preflight (`Access-Control-Allow-Private-Network: true`) so the browser game can read `http://127.0.0.1:<port>` directly.
- **Safe failure.** If Bitcoin Core is unreachable, in initial block download, pruned, behind headers, stale, on the wrong network, or missing a synced `txindex`, the feed refuses to stamp `checked` and serves `503 Service Unavailable` with no internal error details.

In Blockline, choose **Settings → Servers → Land registry → Other…**, enter `http://127.0.0.1:47822` and choose **Use**. Allow local network access if your browser asks. The game checks the map, network, fee address and current block before saving the setting and reloading. On a different device, use an HTTPS reverse proxy for just the two routes above, never the Bitcoin RPC port. For phone wallet approvals, set the same registry in the wallet browser too.

Only select an indexer you trust: matching the block hash does not prove that the server reported every deed honestly. An unavailable custom registry leaves land actions offline. Choose **This site** to return to the default.

## Run a local index

For one-shot CLI snapshots or local regtest development, use an isolated Bitcoin Core node with `txindex=1`, a synced transaction index and historical blocks available. Put `bitcoin-cli` on `PATH` or set `BITCOIN_CLI` to its executable path. Use cookie authentication rather than putting passwords on the command line.

### 1. Choose the rules once

This example uses a loaded regtest wallet to generate a test treasury address. **Reuse the resulting file** across runs and peers. Generating another address creates a different registry. Reading the chain doesn't require a wallet.

```sh
mkdir -p ../blockline-data
address=$(bitcoin-cli -regtest getnewaddress '' bech32m)
printf '{"network":"regtest","treasury":"%s","epochs":[{"height":105,"mint_sats":10000,"btc_usd":46631}]}\n' \
  "$address" > ../blockline-data/rules.json
```

### 2. Sync and look up a plot

```sh
cargo build --locked
./target/debug/blockline-indexer sync ../blockline-data/rules.json ../blockline-data/index.json --mempool -- -regtest
./target/debug/blockline-indexer plot ../blockline-data/index.json 104
```

`plot` reads the saved snapshot, not the live node. Plot #104 is buildable, but its block must exist before it can be claimed. Under these rules the first eligible reveal is in block #105.

| Status | What a client should show |
| :--- | :--- |
| `protected` | Reserved terrain. Never offer a claim. |
| `unformed` | The chain hasn't reached this plot yet. |
| `inactive` | Minting hasn't started under these rules. |
| `unclaimed` | No confirmed deed. The mempool wasn't checked. |
| `available` | No confirmed deed or valid pending claim in this scan. |
| `pending` | One or more valid candidates seen. Disable minting; nobody has won yet. |
| `owned` / `listed` | An active deed, off market or explicitly offered for sale (`open_sale: true` for `BL2L` open listings, `false` for `BL1L`). Open listings may include advisory `candidates` from `--mempool` without changing `listed` status or picking a winner. |
| `frozen` | An invalid spend ended the deed's rights. The plot cannot be reclaimed. |

<details>
<summary><strong>Sync, reorgs and snapshot safety</strong></summary>

```text
blockline-indexer sync RULES.json STATE.json [--mempool] [-- BITCOIN-CLI-OPTIONS...]
blockline-indexer serve RULES.json STATE_DIR [--port PORT] [--interval SECONDS] [-- BITCOIN-CLI-OPTIONS...]
blockline-indexer plot STATE.json HEIGHT
blockline-indexer world STATE.json
blockline-indexer quote LAST_PAID_SATS
```

- The first sync starts at the first mint epoch. Later runs find the common ancestor, discard orphaned events and replay the active chain in order. A successful sync replaces the snapshot atomically.
- Use one writer per snapshot. Only load trusted local state. To rebuild independently, sync to a fresh path. If sync fails, don't present an old snapshot as current.
- `--mempool` adds a point-in-time view, not a reservation. Nodes can disagree. Refresh it with each sync. This reference scanner makes a CLI call per pending transaction and is intended for small test networks.
- Arguments after `--` go to Bitcoin Core. Keep the network consistent with the rules file.

</details>

## Protocol

**One plot, one winning reveal, one active title output.** A deed starts off market. Listing is opt-in and every sale returns the plot to the unlisted state. Existing v1 (`BL1L`) listings remain v1-only and are never reinterpreted as open-sale consent. Neighbouring plots can look like one estate in the world while retaining independent deeds.

| Action | Required state | Result |
| :--- | :--- | :--- |
| Claim | Buildable, unclaimed | First valid confirmed reveal creates the deed. |
| List · `BL1L` | Owned | Same owner, listed for seller-signed `BL1S` sale (`open_sale: false`). |
| Open list · `BL2L` | Owned | Same owner, listed for fixed-price successor-deed `buy` (`open_sale: true`). |
| Withdraw · `BL1U` | Listed (`BL1L` or `BL2L`) | Same owner, off market (`open_sale: false`). |
| Sell · `BL1S` | Listed (`BL1L` only) | Buyer owns the deed, off market at the new last-paid price. Rejected (freezes) on `BL2L` open listings. |
| Buy (v2) | Listed (`BL2L` only) | First valid confirmed successor-deed reveal replaces deed and anchor, transfers ownership off market (`open_sale: false`), clears builds, and retires the old listing anchor. |
| Any other title spend | Owned or listed | Frozen. No active rights remain. |

### Map and registry identity

Plot `h` is keyed by **height**, not block hash. The [base survey](plots.bin) fixes **1,188,106 buildable plots** across heights `0..=2,100,000`. A registry can also activate **832 hillside terraces**. Nothing is pre-minted. The Tree of Life (#0), stations, lakes and their banks, home and reserved corridors such as #842105 stay public. So do the monuments to Bitcoin's history: #170, #57043, #74638, #173805, #225430, #478558, #481824, #709632, #767430, #774628 and every halving.

A registry is defined by the network, protocol version, survey bitmap, treasury address and ordered mint epochs. Changing any of these requires explicit agreement and a separate snapshot. The treasury can receive payments at a Taproot address or, on Bitcoin mainnet only, a P2SH address. Titles still require Taproot.

Each epoch pins a whole-dollar BTC/USD rate (`btc_usd`, 1–400,000,000) alongside the land price. A new deed costs an additional **$2**, converted to sats as `floor((200000000 + floor(btc_usd / 2)) / btc_usd)`. Only the land price counts toward resale. Never use a live price during historical validation. To change the rate, agree on a new epoch and activation height before accepting claims. Rebuild previous test snapshots into a new file (state format 7); this format accepts v2 successor-deed purchases signed by a one-time key.

<details>
<summary><strong>Bitmap encoding and mint epochs</strong></summary>

**Hillside terraces.** Without additional rules only the bitmap applies. To enable the hillside survey, include the exact sorted array from [`terraces.json`](terraces.json) as `terraces` and set `terrace_height` to the first block accepting these claims (not before the first mint epoch). The list and activation height are part of the registry identity. Agree on them and use a separate snapshot. From the activation block onward, a plot is eligible if its bitmap bit is set **or** its height is in that array. Earlier claims cannot become valid retroactively. A terrace still has to be formed, unclaimed and paid for like any other plot.

`world` includes the `terraces` array only when the next block can accept these claims. Clients must not offer them earlier. The Signet registry activates at #337143. The terrain survey checks the actual hillside, landing, building space, walkable approach and clearance from the shore, not merely a change of bitmap between versions. Twenty terraces were buildable in v23 but reserved in v24; the addition does not restore the old survey.

[`plots.bin`](plots.bin) is normative. Read byte `h / 8`, bit `h % 8`, least significant bit first. A set bit means buildable. The frozen v24 survey used `landSurvey(blockline.scene.walk).reason(h)` with the frontier at 2,100,000, no live updates and no edits. An empty reason meant buildable. Each lake and its protected banks fit within one district. The 2,230 lakes occupy non-neighbouring districts. Compared with v23, 808 plots became buildable and 28,347 became reserved. For example, #2191 is new public water and #3892 is part of an expanded lake reserve. The new survey is for a fresh test registry, not a change to existing live deeds. The monuments then took six more plots out: #57043, #74638, #173805, #225430, #478558 and #774628; none had a deed on Signet. The v24 bitmap itself had SHA-256 `a0263b0ddafa81befca12b7fa8f4301205c708f0e383d21e9eb2c3522813440d`.

```text
SHA-256  4cf7d674d4cfab922376896210232c89b87821c46bb979e50083bb6c2f7262d3
```
Epoch heights must be positive and strictly increasing. Use the last epoch whose height is at or below the containing block. The minimum mint is 10,000 sats. A claim in block `H` must refer to a plot `h < H`.

</details>

### Deed-backed builds

`blockline-indexer world STATE.json` exports the current `blockline-world/1` JSON view. It contains the network, treasury, tip, claimed plots (including frozen titles), and one entry per active estate with its original JSON body, build ID, owner address, block position and plot/deed pairs. `plot` also returns `build` when active. Only serve exports from a successful sync of a trusted node. The export is not a cryptographic proof.

A build is a **separate inscription**, never a spend of a deed. On this test network a qualifying reveal uses the claim tapscript below, but:

- Use the **current P2TR output key** of every covered title for `OP_CHECKSIG`. The reveal spends its own P2TR commit and pays exactly one 546-sat output to that same key. Bitcoin Core validates the signature. Merely sending a copy to the owner's address, signing with an inscription service's key or holding a personal blueprint does not qualify.
- The UTF-8 body is a Blockline v1 build, at most 49,408 bytes. Split into 520-byte pushes and one final 1–520-byte push, using the shortest length encoding (direct, PUSHDATA1, PUSHDATA2). Example:

```json
{"p":"blockline","op":"build","v":1,"source":null,"estate":{"v":1,"h":8,"name":"Garden","plots":[[8,[]],[9,[]]],"items":[["lamp",0,0,1,0,0]],"models":[]}}
```

Plots must be unique, sorted and include `h` (1–32 plots, at most 256 items and 16 models). A different owner on plot 9 invalidates this entire reveal. The indexer checks authorization and structure, not game geometry: clients independently check adjacency, protected sites, models, clearances and entry paths before rendering. An incompatible estate stays blank, not replaced by a guest build.

The last qualifying reveal in block/transaction order replaces any intersecting estate in full. Listing keeps it visible. Sale or freeze of **any** covered plot removes it from the world, without deleting the inscription or resurrecting older editions. The buyer can publish a fresh layout. Reorgs replay the surviving history. Rebuild pre-v5 snapshots before use; they never recorded build reveals.

### Claim priority

The first valid reveal wins by **block height → transaction position → inscription index**. V1 accepts only `i0`. The winning inscription ID stays with the plot through resales. Commit time, fee rate, mempool arrival and transaction ID don't break ties.

```json
{"p":"blockline","v":1,"op":"claim","block":104}
```

<details>
<summary><strong>Exact reveal and title format</strong></summary>

The body is canonical ASCII, byte for byte as above. Only the unsigned decimal height varies. No leading zeroes, whitespace, extra fields or trailing newline.

The reveal spends one P2TR input with empty `scriptSig` and exactly three witness items:

1. A 64-byte signature.
2. The following tapscript, using direct length pushes (the tag is `01 01`, not `OP_1`):

   ```text
   <32-byte x-only key> OP_CHECKSIG OP_0 OP_IF <ord> <01> <application/json> OP_0 <body> OP_ENDIF
   ```

3. A 33-byte control block with leaf version `0xc0`, either parity. No annex.

There are exactly two outputs, in order:

| Index | Destination | Value |
| ---: | :--- | ---: |
| 0 | Owner's P2TR title | 546 sats |
| 1 | Configured treasury | Epoch mint price + $2 service fee |

At the example $46,631/BTC rate, a 10,000 sat plot pays 14,289 sats to the treasury. Fund the commit for postage, mint, service and network fees. There is no reveal change output. Every live title is output 0 with exactly 546 sats, at a P2TR script distinct from the treasury. The script identifies the owner. The inscribed sat stays at offset zero.

</details>

### Resale pricing

Every valid resale uses **1.3× the last paid price**, rounded to the nearest sat with halves rounded up. The service fee rounds down. These are consecutive sales of the same plot, in sats:

| Last paid | Buyer pays | Seller receives | Treasury receives |
| ---: | ---: | ---: | ---: |
| 10,000 | 13,000 | 12,400 | 600 |
| 13,000 | 16,900 | 16,120 | 780 |
| 16,900 | 21,970 | 20,956 | 1,014 |
| 21,970 | 28,561 | 27,243 | 1,318 |

```text
price   = floor((13 × last_paid + 5) / 10)
service = floor((price − last_paid) / 5)
seller  = price − service
```

Quotes above Bitcoin's total supply minus title postage are rejected.

<details>
<summary><strong>Strict transfer format and output order</strong></summary>

The holder signs to list or withdraw. A legacy `BL1L` sale also requires the holder to sign the transfer. With `BL2L`, the listing itself is consent: the buyer inscribes a successor instead of spending the seller's deed.

- Input 0 spends the authoritative title outpoint. It has an empty `scriptSig` and a single 64-byte Taproot key-path signature with default sighash. Bitcoin Core validates the spend.
- Include at least one additional funding input. No other active title may be spent.
- Output 0 recreates the title. The final output is zero-value `OP_RETURN 04` followed by the four ASCII marker bytes. No other outputs are permitted beyond the sequence below.

| Marker | Outputs in order, before the marker |
| :--- | :--- |
| `BL1L` | Same owner's title, optional change (`open_sale: false`) |
| `BL2L` | Same owner's title, optional change (`open_sale: true`, authorizes v2 `buy` without seller reapproval) |
| `BL1U` | Same owner's title, optional change (cancels either `BL1L` or `BL2L`) |
| `BL1S` | New owner's title, exact seller proceeds to the previous owner script, exact service fee to the treasury, optional change to the new owner script only (`BL1L` listings only) |

The indexer checks outputs, not identities, private-key transfers or side payments. These rules govern recognition in Blockline, not Bitcoin consensus.

</details>

### Fixed-price successor deeds (v2 `buy`)

When an owner lists a plot with `BL2L`, any buyer can purchase it at the fixed resale quote without seller reapproval by inscribing a v2 successor deed. The earliest valid confirmed purchase wins by **block height → transaction position**. Competing losing purchases may still pay the seller and treasury.

```json
{"p":"blockline","v":2,"op":"buy","block":47,"prev":"<lowercase64hextxid>i0","listing":"<lowercase64hextxid>:0"}
```

<details>
<summary><strong>Exact successor-deed purchase format</strong></summary>

- The body is canonical ASCII with lowercase 64-hex transaction IDs, matching the plot height, current deed inscription (`<deed>i0`), and current `BL2L` listing anchor (`<listing_txid>:0`). No leading zeroes, whitespace, extra fields or trailing newline.
- One P2TR commit input (never spending a live title), empty `scriptSig`, and three witness items: a 64-byte default-sighash Schnorr signature, the same tapscript form as `build` (with one canonical `OP_PUSHDATA1` body push, and any valid x-only key for `OP_CHECKSIG`: like a claim, a purchase may be signed by a one-time key, so the buyer's wallet only signs the commit), and a 33-byte control block (`0xc0`/`0xc1`, no annex).
- Exactly three outputs, in order (no change output):

| Index | Destination | Value |
| ---: | :--- | ---: |
| 0 | Buyer's P2TR successor title (distinct from treasury and seller) | 546 sats |
| 1 | Current owner's P2TR script | Quoted seller proceeds |
| 2 | Configured treasury | Quoted service fee |

On the first valid confirmed `buy`, the deed and live anchor become `<buy_txid>i0` and `<buy_txid>:0`, ownership transfers to the buyer at the new `paid_sats`, `listed` and `open_sale` reset to `false`, active builds on the plot are cleared, and the previous listing anchor is retired (later spends of the retired anchor do not freeze the successor deed). Stale, unlisted, or `BL1L`-listed purchases are ignored. With `--mempool`, valid unconfirmed purchases are recorded in the snapshot's `pending` map and shown in `plot` as advisory `candidates` while `status` stays `"listed"`.

</details>

### What freezes a deed?

**Keep title UTXOs separate from ordinary wallet funds.** A gift, consolidation, move to another address in the same wallet, ordinary marketplace transfer, bundled sale, unlisted sale or incorrect payout can spend a valid Bitcoin UTXO while permanently invalidating the Blockline title.

A frozen record keeps the last recognized owner for audit only. Clients must check the active indexed title, not just possession of the inscription. There is no reclaim, relisting or recovery transaction in v1. Only a reorg that removes the spend can undo it under these rules.

## Contributing

Start with the [CLI](src/main.rs), [Core reader](src/core.rs), [wire format](src/wire.rs) or [land rules](src/land.rs). Run the [test vectors](src/tests.rs) before submitting a change:

```sh
cargo test --locked
```

Found a case where two indexers could disagree? [Open an issue](https://github.com/jerryfane/blockline-indexer/issues/new) with the regtest rules, ordered transactions and expected plot state. For a consensus-rule change, include a valid example and a near miss that must be rejected.

## License

[MIT](LICENSE) © 2026 jerryfane and Blockline contributors.
