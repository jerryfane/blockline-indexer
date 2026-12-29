use super::*;
use crate::land::{buildable, Epoch, Kind, Quote};
use bitcoin::{
    absolute::LockTime,
    hashes::Hash,
    secp256k1::{PublicKey, Secp256k1, SecretKey},
    transaction::Version,
    Amount, Network, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Witness,
};

fn owner(n: u8) -> Address {
    let secp = Secp256k1::new();
    let key = PublicKey::from_secret_key(&secp, &SecretKey::from_slice(&[n; 32]).unwrap());
    Address::p2tr(&secp, key.x_only_public_key().0, None, Network::Regtest)
}
fn rules() -> Rules {
    Rules {
        network: Network::Regtest,
        treasury: owner(3).to_string(),
        epochs: vec![
            Epoch {
                height: 105,
                mint_sats: 10_000,
                btc_usd: 100_000,
            },
            Epoch {
                height: 110,
                mint_sats: 20_000,
                btc_usd: 80_000,
            },
        ],
        terraces: vec![],
        terrace_height: None,
    }
}
fn out(n: u8, sats: u64) -> TxOut {
    TxOut {
        value: Amount::from_sat(sats),
        script_pubkey: owner(n).script_pubkey(),
    }
}
fn input(point: OutPoint, witness: Witness) -> TxIn {
    TxIn {
        previous_output: point,
        witness,
        ..Default::default()
    }
}
fn claim(plot: u32, buyer: u8) -> Transaction {
    Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![input(
            OutPoint::new(Txid::from_byte_array([buyer; 32]), 0),
            wire::claim_witness(plot),
        )],
        output: vec![out(buyer, 546), out(3, 12_000)],
    }
}
fn action(anchor: OutPoint, code: u8, mut output: Vec<TxOut>) -> Transaction {
    output.push(TxOut {
        value: Amount::ZERO,
        script_pubkey: ScriptBuf::from_bytes(vec![0x6a, 4, b'B', b'L', b'1', code]),
    });
    Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![
            input(anchor, Witness::from_slice(&[[4; 64]])),
            input(
                OutPoint::new(Txid::from_byte_array([5; 32]), 0),
                Witness::new(),
            ),
        ],
        output,
    }
}
fn apply(registry: &mut Registry, log: &mut Vec<Event>, tx: &Transaction) {
    registry
        .index(105, log.len() as u32 + 1, tx, |_| Ok(out(7, 15_000)), log)
        .unwrap();
}
fn anchor(registry: &Registry) -> OutPoint {
    registry.titles[&104].anchor.unwrap()
}

#[test]
fn lake_reservations_cover_new_water_and_expanded_banks_but_not_dry_corners() {
    let rules = rules();
    let registry = Registry::new(&rules, &[]).unwrap();
    for (plot, expected) in [
        (1583, Some(1583)),
        (2191, None),
        (3892, None),
        (45824, None),
    ] {
        let mut tx = claim(plot, 1);
        tx.output[1] = out(3, 22500);
        assert_eq!(
            registry
                .candidate(46000, &tx, |_| Ok(out(7, 25000)))
                .unwrap(),
            expected
        );
    }
}

#[test]
fn first_valid_reveal_wins_even_with_competing_candidates() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut log = vec![];
    for plot in [
        0, 4, 14, 41, 162, 576, 755, 1019, 210000, 842105, 900000, 2_100_001,
    ] {
        assert!(!buildable(plot), "{plot}")
    }
    let first = claim(104, 1);
    let second = claim(104, 2);
    for tx in [&second, &first] {
        assert_eq!(
            r.candidate(105, tx, |_| Ok(out(7, 15_000))).unwrap(),
            Some(104)
        )
    }
    let mut invalid = first.clone();
    invalid.output[1].value = Amount::from_sat(9999);
    for tx in [invalid, claim(0, 1), claim(105, 1), claim(104, 3)] {
        apply(&mut r, &mut log, &tx)
    }
    assert!(r.titles.is_empty());
    apply(&mut r, &mut log, &first);
    apply(&mut r, &mut log, &second);
    assert_eq!(r.titles[&104].deed, first.compute_txid());
    assert!(!r.titles[&104].listed);
    assert_eq!(
        r.candidate(105, &second, |_| panic!("claimed")).unwrap(),
        None
    );
    let mut alternate = Registry::new(&rules, &[]).unwrap();
    apply(&mut alternate, &mut vec![], &second);
    apply(&mut alternate, &mut vec![], &first);
    assert_eq!(alternate.titles[&104].owner, owner(2).script_pubkey());
}

#[test]
fn exact_postage_and_two_dollar_service_are_separate_from_price() {
    let mut rules = rules();
    rules.epochs[0].btc_usd = 46_631;
    let mut registry = Registry::new(&rules, &[]).unwrap();
    let mut tx = claim(104, 1);
    for (postage, payment) in [
        (545, 14289),
        (547, 14289),
        (1000, 14289),
        (546, 10000),
        (546, 14288),
        (546, 14290),
        (546, 14289),
    ] {
        tx.output = vec![out(1, postage), out(3, payment)];
        apply(&mut registry, &mut vec![], &tx);
        assert_eq!(
            registry.titles.contains_key(&104),
            postage == 546 && payment == 14289
        );
    }
    assert_eq!(registry.titles[&104].paid_sats, 10_000);
    rules.epochs[0].btc_usd = 0;
    assert!(rules.validate().is_err());
}

#[test]
fn historical_price_changes_at_boundary_and_prevout_must_be_taproot() {
    let rules = rules();
    let r = Registry::new(&rules, &[]).unwrap();
    let mut tx = claim(104, 1);
    assert_eq!(
        r.candidate(109, &tx, |_| Ok(out(7, 25000))).unwrap(),
        Some(104)
    );
    assert_eq!(r.candidate(110, &tx, |_| Ok(out(7, 25000))).unwrap(), None);
    tx.output[1] = out(3, 22500);
    assert_eq!(
        r.candidate(110, &tx, |_| Ok(out(7, 25000))).unwrap(),
        Some(104)
    );
    assert_eq!(
        r.candidate(110, &tx, |_| Ok(TxOut {
            value: Amount::from_sat(25000),
            script_pubkey: ScriptBuf::new()
        }))
        .unwrap(),
        None
    );
    assert!(r
        .candidate(110, &tx, |_| bail!("node unavailable"))
        .is_err());
    tx.output[1] = out(2, 22500);
    assert_eq!(r.candidate(110, &tx, |_| Ok(out(7, 25000))).unwrap(), None);
}

#[test]
fn listing_is_opt_in_and_each_sale_resets_it() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut log = vec![];
    let tx = claim(104, 1);
    apply(&mut r, &mut log, &tx);
    for code in *b"LU" {
        let t = action(anchor(&r), code, vec![out(1, 546)]);
        apply(&mut r, &mut log, &t);
        assert_eq!(r.titles[&104].listed, code == b'L');
    }
    let mut price = 10000;
    for i in 0..24 {
        let seller = 1 + i % 2;
        let buyer = 3 - seller;
        let listing = action(anchor(&r), b'L', vec![out(seller, 546)]);
        apply(&mut r, &mut log, &listing);
        let next = (price * 13 + 5) / 10;
        let fee = (next - price) / 5;
        let sale = action(
            anchor(&r),
            b'S',
            vec![
                out(buyer, 546),
                out(seller, next - fee),
                out(3, fee),
                out(buyer, 3000),
            ],
        );
        apply(&mut r, &mut log, &sale);
        let title = &r.titles[&104];
        assert_eq!(title.paid_sats, next);
        assert_eq!(title.owner, owner(buyer).script_pubkey());
        assert!(!title.listed);
        assert_eq!(title.deed, tx.compute_txid());
        price = next;
    }
    assert_eq!(price, 5427936);
    assert_eq!(
        quote(21970),
        Some(Quote {
            price_sats: 28561,
            seller_sats: 27243,
            service_sats: 1318
        })
    );
    assert!(quote(u64::MAX).is_none());
}

#[test]
fn invalid_spends_never_transfer_rights_or_reopen_claims() {
    let rules = rules();
    for case in 0..11 {
        let mut r = Registry::new(&rules, &[]).unwrap();
        let mut log = vec![];
        apply(&mut r, &mut log, &claim(104, 1));
        if case != 0 {
            let list = action(anchor(&r), b'L', vec![out(1, 546)]);
            apply(&mut r, &mut log, &list);
        }
        let mut sale = action(
            anchor(&r),
            b'S',
            vec![out(2, 546), out(1, 12400), out(3, 600)],
        );
        match case {
            0 => {}
            1 => sale.output[2] = out(3, 599),
            2 => sale.output[2] = out(2, 600),
            3 => sale.output[1] = out(1, 12401),
            4 => sale.output[1] = out(2, 12400),
            5 => sale.output.truncate(1),
            6 => sale.input.swap(0, 1),
            7 => sale.output[0] = out(1, 546),
            8 => sale.output[0] = out(2, 1000),
            9 => sale.output.insert(3, out(1, 500)),
            _ => sale.output[2] = out(3, 601),
        }
        apply(&mut r, &mut log, &sale);
        apply(&mut r, &mut log, &claim(104, 2));
        let title = &r.titles[&104];
        assert_eq!(title.anchor, None, "{case}");
        assert_eq!(title.owner, owner(1).script_pubkey());
        assert!(!title.listed);
        assert_eq!(title.paid_sats, 10000);
        assert_eq!(log.last().unwrap().kind, Kind::Freeze);
    }
}

#[test]
fn a_monument_can_never_be_claimed() {
    let rules = rules();
    let registry = Registry::new(&rules, &[]).unwrap();
    // Correctly paid claims, so only the map can refuse them.
    let candidate = |plot| {
        let mut tx = claim(plot, 1);
        tx.output[1] = out(3, 22_500);
        registry
            .candidate(2_000_000, &tx, |_| Ok(out(7, 25_000)))
            .unwrap()
    };
    for plot in [
        170, 57_043, 74_638, 173_805, 210_000, 225_430, 420_000, 478_558, 481_824, 630_000,
        709_632, 767_430, 774_628, 840_000, 1_050_000, 1_890_000,
    ] {
        assert_eq!(candidate(plot), None, "{plot}");
    }
    assert_eq!(candidate(57_044), Some(57_044));
}

fn reveal(owner_id: u8, plots: &[u32], sequence: u32) -> Transaction {
    let output = out(owner_id, 546);
    let mut tx = claim(104, owner_id);
    tx.output = vec![output];
    tx.input[0].previous_output.vout = sequence;
    let body = json!({
        "p":"blockline", "v":1, "op":"build", "source":null,
        "estate":{"v":1,"h":plots[0],"name":"Orchard","models":[],"items":[],
                  "plots":plots.iter().map(|p|json!([p,[]])).collect::<Vec<_>>()}
    })
    .to_string();
    let w = &tx.input[0].witness;
    let prefix = w.nth(1).unwrap();
    let mut script = prefix[..prefix.iter().position(|&b| b == b'{').unwrap() - 1].to_vec();
    script[1..33].copy_from_slice(&tx.output[0].script_pubkey.as_bytes()[2..]);
    script.extend([0x4c, body.len() as u8]);
    script.extend(body.bytes());
    script.push(0x68);
    tx.input[0].witness = Witness::from_slice(&[w.nth(0).unwrap(), &script, w.nth(2).unwrap()]);
    tx
}

#[test]
fn joined_build_requires_every_deed_and_never_revives_after_a_sale() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut log = vec![];
    apply(&mut r, &mut log, &claim(104, 1));
    let mut second = claim(8, 1);
    second.input[0].previous_output.vout = 2;
    apply(&mut r, &mut log, &second);
    apply(&mut r, &mut log, &claim(9, 2));
    let first = reveal(1, &[104], 5);
    apply(&mut r, &mut log, &first);
    let joined = reveal(1, &[8, 104], 6);
    apply(&mut r, &mut log, &joined);
    let count = log.len();
    for bad in [
        reveal(2, &[8, 104], 7),
        reveal(1, &[8, 9], 8),
        reveal(1, &[8, 8], 9),
        reveal(1, &[8, 17], 10),
    ] {
        apply(&mut r, &mut log, &bad);
    }
    assert_eq!(log.len(), count);
    assert_eq!(anchor(&r).txid, claim(104, 1).compute_txid());
    let a = BlockHash::from_byte_array([1; 32]);
    let b = BlockHash::from_byte_array([2; 32]);
    let mut state = State {
        version: STATE_VERSION,
        rules: rules.clone(),
        height: 106,
        tip: b,
        blocks: vec![a, b],
        history: log,
        pending: None,
    };
    let id = format!("{}i0", joined.compute_txid());
    for h in [8, 104] {
        assert_eq!(state.plot(h).unwrap()["build"], id);
    }
    let list = action(anchor(&r), b'L', vec![out(1, 546)]);
    apply(&mut r, &mut state.history, &list);
    assert_eq!(state.plot(8).unwrap()["build"], id);
    let sale = action(
        anchor(&r),
        b'S',
        vec![out(2, 546), out(1, 12400), out(3, 600)],
    );
    r.index(106, 1, &sale, |_| unreachable!(), &mut state.history)
        .unwrap();
    r.index(
        106,
        2,
        &reveal(1, &[104], 11),
        |_| Ok(out(5, 800)),
        &mut state.history,
    )
    .unwrap();
    for h in [8, 104] {
        assert!(state.plot(h).unwrap()["build"].is_null());
    }
    state.truncate_fork(105, |_| Ok(a)).unwrap();
    assert_eq!(state.plot(8).unwrap()["build"], id);
    let mut rebuilt = Registry::new(&rules, &state.history).unwrap();
    let invalid = action(anchor(&rebuilt), b'X', vec![out(1, 546)]);
    apply(&mut rebuilt, &mut state.history, &invalid);
    assert!(state.plot(8).unwrap()["build"].is_null());
}

#[test]
fn build_reveals_reject_damaged_envelopes_and_wrong_signers() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut log = vec![];
    apply(&mut r, &mut log, &claim(104, 1));
    let mut seed = 0xdecadeu32;
    for i in 1..=240 {
        let mut tx = reveal(1, &[104], i);
        apply(&mut r, &mut log, &tx);
        assert_eq!(log.last().unwrap().txid, tx.compute_txid());
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let w = &tx.input[0].witness;
        let mut script = w.nth(1).unwrap().to_vec();
        let k = seed as usize % 61;
        script[k] ^= 1;
        tx.input[0].witness = Witness::from_slice(&[w.nth(0).unwrap(), &script, w.nth(2).unwrap()]);
        let before = log.len();
        apply(&mut r, &mut log, &tx);
        assert_eq!(log.len(), before, "mutated byte {k}");
    }
}

#[test]
fn reorg_restores_listing_and_discards_pending_view() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut history = vec![];
    apply(&mut r, &mut history, &claim(104, 1));
    let listing = action(anchor(&r), b'L', vec![out(1, 546)]);
    apply(&mut r, &mut history, &listing);
    let sale = action(
        anchor(&r),
        b'S',
        vec![out(2, 546), out(1, 12400), out(3, 600)],
    );
    r.index(106, 1, &sale, |_| unreachable!(), &mut history)
        .unwrap();
    let a = BlockHash::from_byte_array([1; 32]);
    let b = BlockHash::from_byte_array([2; 32]);
    let mut state = State {
        version: STATE_VERSION,
        rules,
        height: 106,
        tip: b,
        blocks: vec![a, b],
        history,
        pending: Some(BTreeMap::new()),
    };
    assert_eq!(state.plot(104).unwrap()["owner"], owner(2).to_string());
    state
        .truncate_fork(106, |h| {
            Ok(if h == 105 {
                a
            } else {
                BlockHash::from_byte_array([3; 32])
            })
        })
        .unwrap();
    assert_eq!(state.plot(104).unwrap()["status"], "listed");
    assert_eq!(state.plot(104).unwrap()["owner"], owner(1).to_string());
    assert!(state.pending.is_none());
    state.truncate_fork(104, |_| unreachable!()).unwrap();
    assert_eq!(state.plot(104).unwrap()["status"], "unclaimed");
    state.pending = Some(BTreeMap::from([(104, vec![sale.compute_txid()])]));
    assert_eq!(state.plot(104).unwrap()["status"], "pending");
    state.pending = Some(BTreeMap::new());
    assert_eq!(state.plot(104).unwrap()["status"], "available");
}

fn open_list(anchor: OutPoint, seller: u8) -> Transaction {
    Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![
            input(anchor, Witness::from_slice(&[[4; 64]])),
            input(
                OutPoint::new(Txid::from_byte_array([6; 32]), 0),
                Witness::new(),
            ),
        ],
        output: vec![
            out(seller, 546),
            TxOut {
                value: Amount::ZERO,
                script_pubkey: ScriptBuf::from_bytes(vec![0x6a, 4, b'B', b'L', b'2', b'L']),
            },
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn buy_tx(
    plot: u32,
    buyer: u8,
    seller: u8,
    prev: Txid,
    listing: Txid,
    seller_sats: u64,
    service_sats: u64,
    nonce: u32,
) -> Transaction {
    // Signed by a one-time key, never the buyer's.
    let signer = owner(9).script_pubkey();
    let key: [u8; 32] = signer.as_bytes()[2..].try_into().unwrap();
    Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![input(
            OutPoint::new(Txid::from_byte_array([buyer.wrapping_add(10); 32]), nonce),
            wire::buy_witness(&key, plot, prev, listing),
        )],
        output: vec![
            out(buyer, 546),
            out(seller, seller_sats),
            out(3, service_sats),
        ],
    }
}

#[test]
fn bitcoin_p2sh_treasury_only_receives_the_exact_claim_and_resale_payments() {
    let redeem = ScriptBuf::from_bytes(vec![0x51]);
    let treasury = Address::p2sh(&redeem, Network::Bitcoin).unwrap();
    let mut config = rules();
    config.treasury = treasury.to_string();
    assert!(config.validate().is_err());
    config.treasury = Address::p2sh(&redeem, Network::Regtest)
        .unwrap()
        .to_string();
    assert!(config.validate().is_err());
    config.network = Network::Signet;
    assert!(config.validate().is_err());
    config.network = Network::Bitcoin;
    assert!(config.validate().is_err());
    config.treasury = treasury.to_string();
    let mut registry = Registry::new(&config, &[]).unwrap();
    let mut log = vec![];
    let mut mint = claim(104, 1);
    apply(&mut registry, &mut log, &mint);
    mint.output[1].script_pubkey = treasury.script_pubkey();
    mint.output[1].value = Amount::from_sat(2_000);
    apply(&mut registry, &mut log, &mint);
    mint.output[1].value = Amount::from_sat(12_000);
    mint.output[0].script_pubkey = treasury.script_pubkey();
    apply(&mut registry, &mut log, &mint);
    assert!(log.is_empty());
    mint.output[0] = out(1, 546);
    apply(&mut registry, &mut log, &mint);
    assert_eq!(registry.titles[&104].paid_sats, 10_000);
    let list = open_list(anchor(&registry), 1);
    apply(&mut registry, &mut log, &list);
    let mut sale = buy_tx(
        104,
        2,
        1,
        mint.compute_txid(),
        list.compute_txid(),
        12_400,
        600,
        1,
    );
    apply(&mut registry, &mut log, &sale);
    assert_eq!(registry.titles[&104].owner, owner(1).script_pubkey());
    sale.output[2].script_pubkey = treasury.script_pubkey();
    apply(&mut registry, &mut log, &sale);
    assert_eq!(registry.titles[&104].owner, owner(2).script_pubkey());
    assert_eq!(registry.titles[&104].paid_sats, 13_000);
}

#[test]
fn successor_deed_open_sale_same_block_order_and_invalid_first() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut log = vec![];
    let claim_tx = claim(104, 1);
    apply(&mut r, &mut log, &claim_tx);
    let deed0 = claim_tx.compute_txid();

    // v1 BL1L listing must NOT allow v2 buy.
    let v1_list = action(anchor(&r), b'L', vec![out(1, 546)]);
    apply(&mut r, &mut log, &v1_list);
    assert!(r.titles[&104].listed);
    assert!(!r.titles[&104].open_sale);
    let v1_buy = buy_tx(104, 2, 1, deed0, v1_list.compute_txid(), 12_400, 600, 1);
    apply(&mut r, &mut log, &v1_buy);
    assert_eq!(r.titles[&104].owner, owner(1).script_pubkey());
    assert_eq!(r.titles[&104].deed, deed0);

    // BL1U cancels v1 listing, then BL2L opens fixed-price successor sale.
    let unlist1 = action(anchor(&r), b'U', vec![out(1, 546)]);
    apply(&mut r, &mut log, &unlist1);
    assert!(!r.titles[&104].listed && !r.titles[&104].open_sale);

    let list2 = open_list(anchor(&r), 1);
    apply(&mut r, &mut log, &list2);
    assert_eq!(log.last().unwrap().kind, Kind::List);
    assert!(r.titles[&104].listed);
    assert!(r.titles[&104].open_sale);
    let listing_txid = list2.compute_txid();

    // BL1S must NOT sell an open listing (attempting to spend anchor with BL1S freezes).
    {
        let mut r_clone = Registry::new(&rules, &log).unwrap();
        let mut log_clone = vec![];
        let bl1s = action(
            anchor(&r_clone),
            b'S',
            vec![out(2, 546), out(1, 12_400), out(3, 600)],
        );
        apply(&mut r_clone, &mut log_clone, &bl1s);
        assert_eq!(log_clone.last().unwrap().kind, Kind::Freeze);
        assert_eq!(r_clone.titles[&104].anchor, None);
        assert!(!r_clone.titles[&104].open_sale);
    }

    // Invalid buys placed before valid buys must be rejected without closing the listing.
    let valid_a = buy_tx(104, 2, 1, deed0, listing_txid, 12_400, 600, 1);
    let valid_b = buy_tx(104, 4, 1, deed0, listing_txid, 12_400, 600, 2);

    let mut wrong_seller_amt = valid_a.clone();
    wrong_seller_amt.output[1].value = Amount::from_sat(12_399);
    let mut wrong_fee_amt = valid_a.clone();
    wrong_fee_amt.output[2].value = Amount::from_sat(601);
    let mut wrong_seller_dest = valid_a.clone();
    wrong_seller_dest.output[1] = out(4, 12_400);
    let mut wrong_treasury_dest = valid_a.clone();
    wrong_treasury_dest.output[2] = out(4, 600);
    let mut extra_change = valid_a.clone();
    extra_change.output.push(out(2, 1000));
    let buyer_is_seller = buy_tx(104, 1, 1, deed0, listing_txid, 12_400, 600, 3);
    let buyer_is_treasury = buy_tx(104, 3, 1, deed0, listing_txid, 12_400, 600, 4);
    let wrong_prev = buy_tx(104, 2, 1, listing_txid, listing_txid, 12_400, 600, 5);
    let wrong_listing = buy_tx(104, 2, 1, deed0, deed0, 12_400, 600, 6);

    let before_invalid = log.len();
    for bad in [
        wrong_seller_amt,
        wrong_fee_amt,
        wrong_seller_dest,
        wrong_treasury_dest,
        extra_change,
        buyer_is_seller,
        buyer_is_treasury,
        wrong_prev,
        wrong_listing,
    ] {
        apply(&mut r, &mut log, &bad);
    }
    // Non-Taproot prevout must also be rejected.
    r.index(
        105,
        99,
        &valid_a,
        |_| {
            Ok(TxOut {
                value: Amount::from_sat(20_000),
                script_pubkey: ScriptBuf::new(),
            })
        },
        &mut log,
    )
    .unwrap();
    // Buy spending the live listing anchor must be rejected as a candidate.
    let mut spends_anchor = valid_a.clone();
    spends_anchor.input[0].previous_output = anchor(&r);
    assert_eq!(
        r.buy_candidate(&spends_anchor, |_| Ok(out(7, 20_000)))
            .unwrap(),
        None
    );
    assert_eq!(log.len(), before_invalid);
    assert!(r.titles[&104].listed && r.titles[&104].open_sale);

    // Competing valid buys in the same block: lower tx_index (valid_a) wins, loser (valid_b) ignored.
    let mut r_rev = Registry::new(&rules, &log).unwrap();
    r.index(106, 1, &valid_a, |_| Ok(out(7, 20_000)), &mut log)
        .unwrap();
    r.index(106, 2, &valid_b, |_| Ok(out(7, 20_000)), &mut log)
        .unwrap();
    let title = &r.titles[&104];
    assert_eq!(title.deed, valid_a.compute_txid());
    assert_eq!(title.anchor, Some(OutPoint::new(valid_a.compute_txid(), 0)));
    assert_eq!(title.owner, owner(2).script_pubkey());
    assert_eq!(title.paid_sats, 13_000);
    assert!(!title.listed);
    assert!(!title.open_sale);
    assert_eq!(log.last().unwrap().kind, Kind::Sale);
    assert_eq!(log.last().unwrap().txid, valid_a.compute_txid());

    // Spending the retired old listing anchor later does NOT freeze the new owner's title.
    let late_unlist = action(OutPoint::new(listing_txid, 0), b'U', vec![out(1, 546)]);
    r.index(106, 3, &late_unlist, |_| Ok(out(7, 20_000)), &mut log)
        .unwrap();
    assert_eq!(r.titles[&104].owner, owner(2).script_pubkey());
    assert_eq!(
        r.titles[&104].anchor,
        Some(OutPoint::new(valid_a.compute_txid(), 0))
    );

    // Reverse same-block order: valid_b at lower tx_index wins instead.
    let mut log_rev = vec![];
    r_rev
        .index(106, 1, &valid_b, |_| Ok(out(7, 20_000)), &mut log_rev)
        .unwrap();
    r_rev
        .index(106, 2, &valid_a, |_| Ok(out(7, 20_000)), &mut log_rev)
        .unwrap();
    assert_eq!(r_rev.titles[&104].owner, owner(4).script_pubkey());
    assert_eq!(r_rev.titles[&104].deed, valid_b.compute_txid());
}

#[test]
fn successor_deed_cancellation_stale_relist_and_builds() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut log = vec![];
    let claim104 = claim(104, 1);
    apply(&mut r, &mut log, &claim104);
    let mut claim8 = claim(8, 1);
    claim8.input[0].previous_output.vout = 2;
    apply(&mut r, &mut log, &claim8);
    let joined = reveal(1, &[8, 104], 5);
    apply(&mut r, &mut log, &joined);

    // Open-list, cancel with BL1U, verify cancelled listing rejects buy.
    let list1 = open_list(anchor(&r), 1);
    apply(&mut r, &mut log, &list1);
    let cancel = action(anchor(&r), b'U', vec![out(1, 546)]);
    apply(&mut r, &mut log, &cancel);
    assert_eq!(log.last().unwrap().kind, Kind::Unlist);
    assert!(!r.titles[&104].listed && !r.titles[&104].open_sale);

    let stale_buy = buy_tx(
        104,
        2,
        1,
        claim104.compute_txid(),
        list1.compute_txid(),
        12_400,
        600,
        1,
    );
    apply(&mut r, &mut log, &stale_buy);
    assert_eq!(r.titles[&104].owner, owner(1).script_pubkey());

    // Relist with BL2L: stale_buy targeting list1 must still be rejected; fresh buy targeting list2 succeeds.
    let list2 = open_list(anchor(&r), 1);
    apply(&mut r, &mut log, &list2);
    apply(&mut r, &mut log, &stale_buy);
    assert_eq!(r.titles[&104].owner, owner(1).script_pubkey());

    let fresh_buy = buy_tx(
        104,
        2,
        1,
        claim104.compute_txid(),
        list2.compute_txid(),
        12_400,
        600,
        2,
    );
    apply(&mut r, &mut log, &fresh_buy);
    let deed1 = fresh_buy.compute_txid();
    assert_eq!(r.titles[&104].deed, deed1);
    assert_eq!(r.titles[&104].owner, owner(2).script_pubkey());

    let a = BlockHash::from_byte_array([1; 32]);
    let mut state = State {
        version: STATE_VERSION,
        rules: rules.clone(),
        height: 105,
        tip: a,
        blocks: vec![a],
        history: log,
        pending: None,
    };
    // Successor sale cleared the joined build on both plots.
    for h in [8, 104] {
        assert!(state.plot(h).unwrap()["build"].is_null());
    }
    // Previous owner's build is rejected; new buyer's build is accepted and world exports successor deed.
    let old_owner_build = reveal(1, &[104], 10);
    apply(&mut r, &mut state.history, &old_owner_build);
    assert!(state.plot(104).unwrap()["build"].is_null());

    let new_owner_build = reveal(2, &[104], 11);
    apply(&mut r, &mut state.history, &new_owner_build);
    assert_eq!(
        state.plot(104).unwrap()["build"],
        format!("{}i0", new_owner_build.compute_txid())
    );
    let world = state.world().unwrap();
    assert_eq!(
        world["builds"][0]["deeds"],
        json!([[104, format!("{deed1}i0")]])
    );
    assert_eq!(world["builds"][0]["owner"], owner(2).to_string());
    let game = state.export(true).unwrap();
    let current = game["titles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["plot"] == 104)
        .unwrap();
    assert_eq!(current["deed"], game["builds"][0]["deeds"][0][1]);
    assert_eq!(current["owner"], owner(2).to_string());
    assert_eq!(current["paid_sats"], 13_000);
    assert_eq!(current["anchor"], format!("{deed1}:0"));
    assert_eq!(current["status"], "owned");
    assert_eq!(current["open_sale"], false);

    // Second-generation successor sale must reference deed1 (not original claim104).
    let list3 = open_list(anchor(&r), 2);
    apply(&mut r, &mut state.history, &list3);
    let q2 = quote(13_000).unwrap();
    let stale_prev_buy = buy_tx(
        104,
        4,
        2,
        claim104.compute_txid(),
        list3.compute_txid(),
        q2.seller_sats,
        q2.service_sats,
        3,
    );
    apply(&mut r, &mut state.history, &stale_prev_buy);
    assert_eq!(r.titles[&104].owner, owner(2).script_pubkey());

    let gen2_buy = buy_tx(
        104,
        4,
        2,
        deed1,
        list3.compute_txid(),
        q2.seller_sats,
        q2.service_sats,
        4,
    );
    apply(&mut r, &mut state.history, &gen2_buy);
    assert_eq!(r.titles[&104].owner, owner(4).script_pubkey());
    assert_eq!(r.titles[&104].deed, gen2_buy.compute_txid());
    assert_eq!(r.titles[&104].paid_sats, 16_900);
}

#[test]
fn successor_deed_mempool_candidates_plot_view_and_reorg() {
    let rules = rules();
    let mut r = Registry::new(&rules, &[]).unwrap();
    let mut history = vec![];
    let claim_tx = claim(104, 1);
    apply(&mut r, &mut history, &claim_tx);
    let list2 = open_list(anchor(&r), 1);
    apply(&mut r, &mut history, &list2);

    // Both competing valid buys are recognized by buy_candidate for mempool scanning.
    let buy_a = buy_tx(
        104,
        2,
        1,
        claim_tx.compute_txid(),
        list2.compute_txid(),
        12_400,
        600,
        1,
    );
    let buy_b = buy_tx(
        104,
        4,
        1,
        claim_tx.compute_txid(),
        list2.compute_txid(),
        12_400,
        600,
        2,
    );
    assert_eq!(
        r.buy_candidate(&buy_a, |_| Ok(out(7, 20_000))).unwrap(),
        Some(104)
    );
    assert_eq!(
        r.buy_candidate(&buy_b, |_| Ok(out(7, 20_000))).unwrap(),
        Some(104)
    );

    let mut pending_ids = vec![buy_a.compute_txid(), buy_b.compute_txid()];
    pending_ids.sort_unstable();
    let a = BlockHash::from_byte_array([1; 32]);
    let b = BlockHash::from_byte_array([2; 32]);
    let mut state = State {
        version: STATE_VERSION,
        rules: rules.clone(),
        height: 105,
        tip: a,
        blocks: vec![a],
        history,
        pending: Some(BTreeMap::from([(104, pending_ids.clone())])),
    };

    // Plot command exposes open_sale=true and pending purchase candidates without changing status from "listed".
    let view = state.plot(104).unwrap();
    assert_eq!(view["status"], "listed");
    assert_eq!(view["open_sale"], true);
    assert_eq!(view["owner"], owner(1).to_string());
    assert_eq!(view["candidates"], json!(pending_ids));
    assert_eq!(view["mempool_checked"], true);

    // v1 BL1L listing exposes open_sale=false and does not expose pending purchase candidates.
    {
        let mut r_v1 = Registry::new(&rules, &[]).unwrap();
        let mut h_v1 = vec![];
        apply(&mut r_v1, &mut h_v1, &claim(104, 1));
        let v1_list = action(anchor(&r_v1), b'L', vec![out(1, 546)]);
        apply(&mut r_v1, &mut h_v1, &v1_list);
        assert_eq!(
            r_v1.buy_candidate(&buy_a, |_| Ok(out(7, 20_000))).unwrap(),
            None
        );
        let v1_state = State {
            version: STATE_VERSION,
            rules: rules.clone(),
            height: 105,
            tip: a,
            blocks: vec![a],
            history: h_v1,
            pending: Some(BTreeMap::from([(104, pending_ids.clone())])),
        };
        let v1_view = v1_state.plot(104).unwrap();
        assert_eq!(v1_view["status"], "listed");
        assert_eq!(v1_view["open_sale"], false);
        assert!(v1_view["candidates"].is_null());
    }

    // Serde default: a Title JSON omitting open_sale deserializes with open_sale=false.
    let legacy_title: land::Title = serde_json::from_value(json!({
        "deed": claim_tx.compute_txid(),
        "owner": owner(1).script_pubkey(),
        "paid_sats": 10_000,
        "listed": true,
        "anchor": anchor(&r),
    }))
    .unwrap();
    assert!(!legacy_title.open_sale);

    // Confirm buy_a in block 106, then reorg back to 105: restores open_sale listing and clears pending.
    r.index(106, 1, &buy_a, |_| Ok(out(7, 20_000)), &mut state.history)
        .unwrap();
    state.height = 106;
    state.tip = b;
    state.blocks.push(b);
    let sold = state.plot(104).unwrap();
    assert_eq!(sold["status"], "owned");
    assert_eq!(sold["open_sale"], false);
    assert_eq!(sold["owner"], owner(2).to_string());
    assert_eq!(sold["deed"], format!("{}i0", buy_a.compute_txid()));
    assert!(sold["candidates"].is_null());

    state
        .truncate_fork(106, |h| {
            Ok(if h == 105 {
                a
            } else {
                BlockHash::from_byte_array([3; 32])
            })
        })
        .unwrap();
    let restored = state.plot(104).unwrap();
    assert_eq!(restored["status"], "listed");
    assert_eq!(restored["open_sale"], true);
    assert_eq!(restored["owner"], owner(1).to_string());
    assert_eq!(restored["deed"], format!("{}i0", claim_tx.compute_txid()));
    assert!(state.pending.is_none());
}

#[derive(Clone, Copy, Debug)]
enum Mined {
    Never,
    // Block 107 arrives right after sync reads the tip, before the mempool read.
    WhileIndexing,
    // Block 107 arrives while the mempool is being read.
    DuringMempoolRead,
}

// bitcoin-cli stub at height 106 (blocks a, b); block 107 (on top of b) is mined at `mined`.
fn tip_advance_sync(scan_pool: bool, mined: Mined) -> (Result<()>, State) {
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::consensus::encode::serialize_hex;
    use bitcoin::{Block, CompactTarget, Sequence, TxMerkleNode};
    use std::os::unix::fs::PermissionsExt;
    let a = BlockHash::from_byte_array([1; 32]);
    let b = BlockHash::from_byte_array([2; 32]);
    let coinbase = Transaction {
        version: Version::ONE,
        lock_time: LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint::null(),
            script_sig: ScriptBuf::from_bytes(vec![1, 107]),
            sequence: Sequence::MAX,
            witness: Witness::new(),
        }],
        output: vec![out(1, 0)],
    };
    let mut block = Block {
        header: Header {
            version: BlockVersion::ONE,
            prev_blockhash: b,
            merkle_root: TxMerkleNode::all_zeros(),
            time: 0,
            bits: CompactTarget::from_consensus(0x207f_ffff),
            nonce: 0,
        },
        txdata: vec![coinbase],
    };
    block.header.merkle_root = block.compute_merkle_root().unwrap();
    let c = block.block_hash();
    let dir = std::env::temp_dir().join(format!(
        "blockline-tip-advance-{}-{scan_pool}-{mined:?}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let flag = dir.join("mined");
    let f = flag.display();
    let (count, pool) = match mined {
        Mined::Never => ("echo 106".to_string(), ":".to_string()),
        Mined::WhileIndexing => (
            format!("if [ -e '{f}' ]; then echo 107; else touch '{f}'; echo 106; fi"),
            ":".to_string(),
        ),
        Mined::DuringMempoolRead => (
            format!("if [ -e '{f}' ]; then echo 107; else echo 106; fi"),
            format!("touch '{f}'"),
        ),
    };
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\n\
         getblockcount) {count} ;;\n\
         getblockhash) case \"$2\" in 105) echo {a} ;; 106) echo {b} ;; 107) echo {c} ;; *) exit 1 ;; esac ;;\n\
         getblock) echo {hex} ;;\n\
         getrawmempool) {pool}; echo '[]' ;;\n\
         *) exit 1 ;;\nesac\n",
        hex = serialize_hex(&block)
    );
    let cli = dir.join("bitcoin-cli");
    fs::write(&cli, script).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let mut state = State {
        version: STATE_VERSION,
        rules: rules(),
        height: 106,
        tip: b,
        blocks: vec![a, b],
        history: vec![],
        pending: None,
    };
    let result = state.sync(&Core::new(cli, vec![]).unwrap(), scan_pool);
    fs::remove_dir_all(&dir).unwrap();
    (result, state)
}

#[test]
fn mempool_scan_is_discarded_when_a_block_lands_on_the_tip() {
    let (result, _) = tip_advance_sync(true, Mined::DuringMempoolRead);
    let err = result.expect_err("height 106 must not be saved with height 107's mempool");
    assert!(err.to_string().contains("chain changed during sync"));

    let (result, state) = tip_advance_sync(true, Mined::Never);
    result.unwrap();
    assert_eq!((state.height, state.pending), (106, Some(BTreeMap::new())));

    // Without a mempool view, the blocks up to 106 are still a consistent checkpoint.
    let (result, state) = tip_advance_sync(false, Mined::DuringMempoolRead);
    result.unwrap();
    assert_eq!((state.height, state.pending), (106, None));
}

#[test]
fn block_mined_before_the_mempool_read_is_indexed_not_discarded() {
    let (result, state) = tip_advance_sync(true, Mined::WhileIndexing);
    result.expect("a block mined while indexing must be caught up, not fail the sync");
    assert_eq!(state.height, 107);
    assert_eq!(state.blocks.len(), 3);
    assert_eq!(state.tip, state.blocks[2]);
    assert_eq!(state.pending, Some(BTreeMap::new()));
}

#[test]
fn canonical_terraces_list_is_valid_and_disjoint_from_plots_and_monuments() {
    let canonical = land::canonical_terraces().expect("compiled terraces.json must be valid");
    assert!(
        !canonical.is_empty(),
        "compiled terraces.json must not be empty"
    );
    assert!(canonical.windows(2).all(|w| w[0] < w[1]));
    for &plot in canonical {
        assert!(plot <= 2_100_000, "plot {plot} out of range");
        assert!(!buildable(plot), "plot {plot} duplicates plots.bin");
        assert!(plot % 210_000 != 0, "plot {plot} is a halving beacon");
    }

    for bad in [
        "[43, 27]",
        "[27, 27]",
        "[104]",
        "[0]",
        "[170]",
        "[57043]",
        "[210000]",
        "[840000]",
        "[2100001]",
        r#"["27"]"#,
        "[27.5]",
        "{}",
    ] {
        assert!(
            land::parse_canonical_terraces(bad).is_err(),
            "expected canonical parser to reject {bad}"
        );
    }
}

#[test]
fn terrace_rules_validation_rejects_inconsistent_and_unapproved_configs() {
    let canonical = land::canonical_terraces().unwrap().to_vec();
    let base = rules();
    base.validate().unwrap();

    // Omitting terraces and terrace_height in JSON defaults to empty/None.
    let legacy_json = json!({
        "network": "regtest",
        "treasury": owner(3).to_string(),
        "epochs": [{ "height": 105, "mint_sats": 10_000, "btc_usd": 100_000 }],
    });
    let parsed: Rules = serde_json::from_value(legacy_json).unwrap();
    assert!(parsed.terraces.is_empty());
    assert_eq!(parsed.terrace_height, None);
    parsed.validate().unwrap();

    // Empty terraces with terrace_height set is rejected.
    let mut empty_with_height = base.clone();
    empty_with_height.terrace_height = Some(105);
    assert!(empty_with_height.validate().is_err());

    // Non-empty terraces without terrace_height is rejected.
    let mut missing_height = base.clone();
    missing_height.terraces = canonical.clone();
    assert!(missing_height.validate().is_err());

    // Activation height before first epoch is rejected.
    let mut early_height = base.clone();
    early_height.terraces = canonical.clone();
    early_height.terrace_height = Some(104);
    assert!(early_height.validate().is_err());

    // Zero activation height is rejected.
    let mut zero_height = base.clone();
    zero_height.terraces = canonical.clone();
    zero_height.terrace_height = Some(0);
    assert!(zero_height.validate().is_err());

    // Unsorted, duplicate, already-buildable, monument, halving, and mismatched lists are rejected.
    let mut valid_with_terraces = base.clone();
    valid_with_terraces.terraces = canonical.clone();
    valid_with_terraces.terrace_height = Some(110);
    valid_with_terraces.validate().unwrap();

    let mut invalid_lists: Vec<Vec<u32>> = vec![
        vec![canonical[0], canonical[0]],
        vec![104],
        vec![170],
        vec![210_000],
        vec![2_100_001],
    ];
    if canonical.len() >= 2 {
        let mut reversed = canonical.clone();
        reversed.reverse();
        invalid_lists.push(reversed);
        invalid_lists.push(vec![canonical[0]]);
    }
    let unapproved_protected = (1..2_100_000)
        .find(|&p| !buildable(p) && p % 210_000 != 0 && !canonical.contains(&p))
        .unwrap();
    let mut with_extra = canonical.clone();
    with_extra.push(unapproved_protected);
    with_extra.sort_unstable();
    invalid_lists.push(with_extra);

    for bad_list in invalid_lists {
        let mut bad = valid_with_terraces.clone();
        bad.terraces = bad_list.clone();
        assert!(
            bad.validate().is_err(),
            "expected rules.validate to reject terraces {bad_list:?}"
        );
    }
}

#[test]
fn terraces_activate_at_height_without_retroactive_claims_and_preserve_existing_titles() {
    let canonical = land::canonical_terraces().unwrap().to_vec();
    let t0 = canonical[0];
    let first_epoch = t0.max(105) + 1;
    let activation = first_epoch + 5;
    let terrace_rules = Rules {
        network: Network::Regtest,
        treasury: owner(3).to_string(),
        epochs: vec![Epoch {
            height: first_epoch,
            mint_sats: 10_000,
            btc_usd: 100_000,
        }],
        terraces: canonical,
        terrace_height: Some(activation),
    };
    terrace_rules.validate().unwrap();

    let mut r = Registry::new(&terrace_rules, &[]).unwrap();
    let mut history = vec![];

    // Existing plots.bin land works before activation.
    let ordinary_claim = claim(104, 1);
    r.index(
        first_epoch,
        1,
        &ordinary_claim,
        |_| Ok(out(7, 15_000)),
        &mut history,
    )
    .unwrap();
    assert_eq!(r.titles[&104].owner, owner(1).script_pubkey());

    // Terrace plot cannot be claimed before activation (no retroactive land).
    let early_terrace_claim = claim(t0, 2);
    assert_eq!(
        r.candidate(activation - 1, &early_terrace_claim, |_| Ok(out(7, 15_000)))
            .unwrap(),
        None
    );
    r.index(
        activation - 1,
        1,
        &early_terrace_claim,
        |_| Ok(out(7, 15_000)),
        &mut history,
    )
    .unwrap();
    assert!(!r.titles.contains_key(&t0));

    // At activation height, terrace plot becomes claimable.
    let active_terrace_claim = claim(t0, 4);
    assert_eq!(
        r.candidate(activation, &active_terrace_claim, |_| Ok(out(7, 15_000)))
            .unwrap(),
        Some(t0)
    );
    r.index(
        activation,
        1,
        &active_terrace_claim,
        |_| Ok(out(7, 15_000)),
        &mut history,
    )
    .unwrap();
    assert_eq!(r.titles[&t0].owner, owner(4).script_pubkey());
    assert_eq!(r.titles[&t0].deed, active_terrace_claim.compute_txid());

    // Duplicate claim on the terrace plot is rejected; existing title on 104 is untouched.
    r.index(
        activation,
        2,
        &early_terrace_claim,
        |_| Ok(out(7, 15_000)),
        &mut history,
    )
    .unwrap();
    assert_eq!(r.titles[&t0].owner, owner(4).script_pubkey());
    assert_eq!(r.titles[&104].owner, owner(1).script_pubkey());

    // Monuments and halvings remain unclaimable even after terrace activation.
    for protected in [0, 170, 57_043, 210_000] {
        let tx = claim(protected, 2);
        assert_eq!(
            r.candidate(activation.max(210_001), &tx, |_| Ok(out(7, 15_000)))
                .unwrap(),
            None
        );
    }

    // Deterministic replay from history reproduces identical registry state.
    let replayed = Registry::new(&terrace_rules, &history).unwrap();
    assert_eq!(replayed.titles, r.titles);
}

#[test]
fn world_and_plot_emit_terraces_only_when_next_block_payment_is_safe_and_migrate_cleanly() {
    let canonical = land::canonical_terraces().unwrap().to_vec();
    let t0 = canonical[0];
    let first_epoch = t0.max(105) + 1;
    let activation = first_epoch + 3;
    let a = BlockHash::from_byte_array([1; 32]);
    let b = BlockHash::from_byte_array([2; 32]);
    let c = BlockHash::from_byte_array([3; 32]);
    let d = BlockHash::from_byte_array([4; 32]);

    // Legacy v7 snapshot JSON (without terraces/terrace_height in rules) loads cleanly.
    let dir = std::env::temp_dir().join(format!("blockline-terrace-mig-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let legacy_path = dir.join("legacy-v7.json");
    let legacy_state = json!({
        "version": STATE_VERSION,
        "rules": {
            "network": "regtest",
            "treasury": owner(3).to_string(),
            "epochs": [{ "height": first_epoch, "mint_sats": 10_000, "btc_usd": 100_000 }]
        },
        "height": first_epoch,
        "tip": a,
        "blocks": [a],
        "history": [],
        "pending": null
    });
    fs::write(&legacy_path, serde_json::to_vec(&legacy_state).unwrap()).unwrap();
    let loaded_legacy = State::load(&legacy_path).unwrap();
    assert!(loaded_legacy.rules.terraces.is_empty());
    assert_eq!(loaded_legacy.rules.terrace_height, None);
    let legacy_world = loaded_legacy.world().unwrap();
    assert!(legacy_world.get("terraces").is_none());
    assert_eq!(loaded_legacy.plot(t0).unwrap()["status"], "protected");

    // Snapshot with terrace rules: before activation - 1, next block is still < activation.
    let terrace_rules = Rules {
        network: Network::Regtest,
        treasury: owner(3).to_string(),
        epochs: vec![Epoch {
            height: first_epoch,
            mint_sats: 10_000,
            btc_usd: 100_000,
        }],
        terraces: canonical.clone(),
        terrace_height: Some(activation),
    };
    let mut state = State {
        version: STATE_VERSION,
        rules: terrace_rules,
        height: activation - 2,
        tip: b,
        blocks: vec![a, b],
        history: vec![],
        pending: Some(BTreeMap::new()),
    };
    let pre_world = state.world().unwrap();
    assert!(
        pre_world.get("terraces").is_none(),
        "must not emit terraces when next block is below terrace_height"
    );
    assert_eq!(state.plot(t0).unwrap()["status"], "protected");

    // At height == activation - 1, next block == activation, so next-block payment is safe.
    state.height = activation - 1;
    state.tip = c;
    state.blocks.push(c);
    let ready_world = state.world().unwrap();
    assert_eq!(ready_world["terraces"], json!(canonical));
    assert_eq!(state.plot(t0).unwrap()["status"], "available");

    // At height == activation, terraces remain emitted and snapshot round-trips cleanly.
    state.height = activation;
    state.tip = d;
    state.blocks.push(d);
    let active_world = state.world().unwrap();
    assert_eq!(active_world["terraces"], json!(canonical));
    let terrace_path = dir.join("terrace-v7.json");
    // A previous container with the same PID died during an atomic save.
    for suffix in ["", ".0"] {
        let orphan = dir.join(format!(
            "terrace-v7.json.{}{suffix}.tmp",
            std::process::id()
        ));
        fs::write(orphan, b"partial").unwrap();
    }
    state.write(&terrace_path).unwrap();
    let reloaded = State::load(&terrace_path).unwrap();
    assert_eq!(reloaded.rules, state.rules);
    assert_eq!(reloaded.world().unwrap()["terraces"], json!(canonical));

    fs::remove_dir_all(&dir).unwrap();
}
