use super::*;
use crate::land::{Epoch, Kind, Quote};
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
