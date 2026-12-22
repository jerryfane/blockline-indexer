use bitcoin::{OutPoint, Transaction, Txid, XOnlyPublicKey};

const OP_0: u8 = 0x00;
const OP_IF: u8 = 0x63;
const OP_ENDIF: u8 = 0x68;
const OP_RETURN: u8 = 0x6a;
const OP_CHECKSIG: u8 = 0xac;
const PUSH_32: u8 = 0x20;
const TAPSCRIPT_LEAF_EVEN: u8 = 0xc0;
const TAPSCRIPT_LEAF_ODD: u8 = 0xc1;
const CONTROL_BLOCK_LEN: usize = 33;
const SCHNORR_DEFAULT_SIG_LEN: usize = 64;

const ENVELOPE_HEADER_AFTER_PUBKEY: &[u8] = &[
    OP_CHECKSIG,
    OP_0,
    OP_IF,
    0x03,
    b'o',
    b'r',
    b'd',
    0x01,
    0x01,
    0x10,
    b'a',
    b'p',
    b'p',
    b'l',
    b'i',
    b'c',
    b'a',
    b't',
    b'i',
    b'o',
    b'n',
    b'/',
    b'j',
    b's',
    b'o',
    b'n',
    OP_0,
];

const BODY_PREFIX: &[u8] = br#"{"p":"blockline","v":1,"op":"claim","block":"#;
const BODY_SUFFIX: &[u8] = b"}";
const MIN_BODY_LEN: usize = BODY_PREFIX.len() + 1 + BODY_SUFFIX.len();
const MAX_BODY_LEN: usize = BODY_PREFIX.len() + 10 + BODY_SUFFIX.len();
const SCRIPT_HEADER_LEN: usize = 1 + 32 + ENVELOPE_HEADER_AFTER_PUBKEY.len();
const MIN_SCRIPT_LEN: usize = SCRIPT_HEADER_LEN + 1 + MIN_BODY_LEN + 1;
const MAX_SCRIPT_LEN: usize = SCRIPT_HEADER_LEN + 1 + MAX_BODY_LEN + 1;

const BUY_PREFIX: &[u8] = br#"{"p":"blockline","v":2,"op":"buy","block":"#;
const BUY_PREV_MID: &[u8] = br#","prev":""#;
const BUY_LISTING_MID: &[u8] = br#"i0","listing":""#;
const BUY_SUFFIX: &[u8] = br#":0"}"#;
const TXID_HEX_LEN: usize = 64;
const MIN_BUY_BODY_LEN: usize = BUY_PREFIX.len()
    + 1
    + BUY_PREV_MID.len()
    + TXID_HEX_LEN
    + BUY_LISTING_MID.len()
    + TXID_HEX_LEN
    + BUY_SUFFIX.len();
const MAX_BUY_BODY_LEN: usize = MIN_BUY_BODY_LEN + 9;

#[derive(Copy, Debug, Clone, PartialEq, Eq)]
pub enum Action {
    List,
    OpenList,
    Unlist,
    Sell,
}

#[derive(Copy, Debug, Clone, PartialEq, Eq)]
pub struct Buy {
    pub plot: u32,
    pub prev: Txid,
    pub listing: OutPoint,
}

pub fn claim(tx: &Transaction) -> Option<u32> {
    if tx.input.len() != 1 {
        return None;
    }
    let input = &tx.input[0];
    if !input.script_sig.is_empty() || input.witness.len() != 3 {
        return None;
    }
    let sig = input.witness.nth(0)?;
    let script = input.witness.nth(1)?;
    let control_block = input.witness.nth(2)?;

    if sig.len() != SCHNORR_DEFAULT_SIG_LEN || control_block.len() != CONTROL_BLOCK_LEN {
        return None;
    }
    if !matches!(control_block[0], TAPSCRIPT_LEAF_EVEN | TAPSCRIPT_LEAF_ODD) {
        return None;
    }

    parse_claim_script(script)
}

// The key that signs the reveal, and the body pushes it commits to.
fn envelope(tx: &Transaction, outputs: usize) -> Option<(&[u8], &[u8])> {
    if tx.output.len() != outputs {
        return None;
    }
    let [input] = tx.input.as_slice() else {
        return None;
    };
    let w = &input.witness;
    if !input.script_sig.is_empty()
        || w.len() != 3
        || w.nth(0)?.len() != SCHNORR_DEFAULT_SIG_LEN
        || !matches!(w.nth(2)?, [0xc0 | 0xc1, tail @ ..] if tail.len() == 32)
    {
        return None;
    }
    let script = w.nth(1)?;
    let [PUSH_32, rest @ ..] = script else {
        return None;
    };
    let (key, rest) = rest.split_at_checked(32)?;
    if tx.output[0].value.to_sat() != crate::land::POSTAGE || !tx.output[0].script_pubkey.is_p2tr()
    {
        return None;
    }
    XOnlyPublicKey::from_slice(key).ok()?;
    let pushes = rest
        .strip_prefix(ENVELOPE_HEADER_AFTER_PUBKEY)?
        .strip_suffix(&[OP_ENDIF])?;
    Some((key, pushes))
}

pub fn build(tx: &Transaction) -> Option<crate::land::Build> {
    let (key, mut pushes) = envelope(tx, 1)?;
    // Only the owner may change a plot: their key signs, not a one-time key.
    if &tx.output[0].script_pubkey.as_bytes()[2..] != key {
        return None;
    }
    const MAX: usize = 48 * 1024 + 256;
    if pushes.len() > MAX + MAX.div_ceil(520) * 3 {
        return None;
    }
    let mut body = Vec::with_capacity(pushes.len());
    while !pushes.is_empty() {
        let (size, bytes) = match pushes {
            [n @ 1..=75, bytes @ ..] => (*n as usize, bytes),
            [0x4c, n @ 76..=255, bytes @ ..] => (*n as usize, bytes),
            [0x4d, a, b, bytes @ ..] => {
                let size = u16::from_le_bytes([*a, *b]) as usize;
                if !(256..=520).contains(&size) {
                    return None;
                }
                (size, bytes)
            }
            _ => return None,
        };
        let (chunk, tail) = bytes.split_at_checked(size)?;
        if (!tail.is_empty() && size != 520) || body.len() + size > MAX {
            return None;
        }
        body.extend_from_slice(chunk);
        pushes = tail;
    }
    crate::land::Build::parse(body)
}

// Paying is the buyer's consent, so any key may sign, as in a claim.
pub fn buy(tx: &Transaction) -> Option<Buy> {
    let (_, [0x4c, len, body @ ..]) = envelope(tx, 3)? else {
        return None;
    };
    if body.len() != usize::from(*len)
        || !(MIN_BUY_BODY_LEN..=MAX_BUY_BODY_LEN).contains(&body.len())
    {
        return None;
    }
    parse_canonical_buy_body(body)
}

pub fn action(tx: &Transaction) -> Option<Action> {
    let input = tx.input.first()?;
    if !input.script_sig.is_empty() || input.witness.len() != 1 {
        return None;
    }
    if input.witness.nth(0)?.len() != SCHNORR_DEFAULT_SIG_LEN {
        return None;
    }
    let output = tx.output.last()?;
    if output.value.to_sat() != 0 {
        return None;
    }
    match output.script_pubkey.as_bytes() {
        [OP_RETURN, 0x04, b'B', b'L', b'1', b'L'] => Some(Action::List),
        [OP_RETURN, 0x04, b'B', b'L', b'2', b'L'] => Some(Action::OpenList),
        [OP_RETURN, 0x04, b'B', b'L', b'1', b'U'] => Some(Action::Unlist),
        [OP_RETURN, 0x04, b'B', b'L', b'1', b'S'] => Some(Action::Sell),
        _ => None,
    }
}

fn parse_claim_script(script: &[u8]) -> Option<u32> {
    if script.len() < MIN_SCRIPT_LEN || script.len() > MAX_SCRIPT_LEN {
        return None;
    }
    let rest = script.strip_prefix(&[PUSH_32])?;
    if rest.len() < 32 {
        return None;
    }
    let (pubkey_bytes, rest) = rest.split_at(32);
    XOnlyPublicKey::from_slice(pubkey_bytes).ok()?;

    let rest = rest.strip_prefix(ENVELOPE_HEADER_AFTER_PUBKEY)?;
    let (&body_len_byte, rest) = rest.split_first()?;
    let body_len = usize::from(body_len_byte);
    if !(MIN_BODY_LEN..=MAX_BODY_LEN).contains(&body_len) {
        return None;
    }
    if rest.len() != body_len + 1 {
        return None;
    }
    let (body, tail) = rest.split_at(body_len);
    if tail != [OP_ENDIF] {
        return None;
    }

    parse_canonical_claim_body(body)
}

fn parse_canonical_claim_body(body: &[u8]) -> Option<u32> {
    let digits = body.strip_prefix(BODY_PREFIX)?.strip_suffix(BODY_SUFFIX)?;
    parse_canonical_u32(digits)
}

fn parse_canonical_buy_body(body: &[u8]) -> Option<Buy> {
    let rest = body.strip_prefix(BUY_PREFIX)?.strip_suffix(BUY_SUFFIX)?;
    let tail_len = BUY_PREV_MID.len() + TXID_HEX_LEN + BUY_LISTING_MID.len() + TXID_HEX_LEN;
    if rest.len() <= tail_len {
        return None;
    }
    let (digits, tail) = rest.split_at(rest.len() - tail_len);
    let plot = parse_canonical_u32(digits)?;
    let tail = tail.strip_prefix(BUY_PREV_MID)?;
    let (prev_hex, tail) = tail.split_at(TXID_HEX_LEN);
    let prev = parse_lowercase_txid(prev_hex)?;
    let listing_hex = tail.strip_prefix(BUY_LISTING_MID)?;
    let listing_txid = parse_lowercase_txid(listing_hex)?;
    Some(Buy {
        plot,
        prev,
        listing: OutPoint::new(listing_txid, 0),
    })
}

fn parse_lowercase_txid(hex: &[u8]) -> Option<Txid> {
    if hex.len() != TXID_HEX_LEN || !hex.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    std::str::from_utf8(hex).ok()?.parse().ok()
}

fn parse_canonical_u32(digits: &[u8]) -> Option<u32> {
    if digits.is_empty() || digits.len() > 10 {
        return None;
    }
    if digits.len() > 1 && digits[0] == b'0' {
        return None;
    }
    let mut value: u32 = 0;
    for &byte in digits {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

#[cfg(test)]
const TEST_XONLY_PUBKEY: [u8; 32] = [
    0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87, 0x0b, 0x07,
    0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16, 0xf8, 0x17, 0x98,
];

#[cfg(test)]
pub(crate) fn claim_witness(plot: u32) -> bitcoin::Witness {
    let body = format!(r#"{{"p":"blockline","v":1,"op":"claim","block":{plot}}}"#);
    let body_bytes = body.as_bytes();
    let mut script = Vec::with_capacity(SCRIPT_HEADER_LEN + 1 + body_bytes.len() + 1);
    script.push(PUSH_32);
    script.extend_from_slice(&TEST_XONLY_PUBKEY);
    script.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
    script.push(body_bytes.len() as u8);
    script.extend_from_slice(body_bytes);
    script.push(OP_ENDIF);

    let mut control_block = [0u8; CONTROL_BLOCK_LEN];
    control_block[0] = TAPSCRIPT_LEAF_EVEN;
    control_block[1..].copy_from_slice(&TEST_XONLY_PUBKEY);

    let mut witness = bitcoin::Witness::new();
    witness.push([0x11u8; SCHNORR_DEFAULT_SIG_LEN]);
    witness.push(script);
    witness.push(control_block);
    witness
}

#[cfg(test)]
pub(crate) fn buy_witness(
    key: &[u8; 32],
    plot: u32,
    prev: Txid,
    listing: Txid,
) -> bitcoin::Witness {
    let body = format!(
        r#"{{"p":"blockline","v":2,"op":"buy","block":{plot},"prev":"{prev}i0","listing":"{listing}:0"}}"#
    );
    let body_bytes = body.as_bytes();
    let mut script = Vec::with_capacity(SCRIPT_HEADER_LEN + 2 + body_bytes.len() + 1);
    script.push(PUSH_32);
    script.extend_from_slice(key);
    script.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
    script.push(0x4c);
    script.push(body_bytes.len() as u8);
    script.extend_from_slice(body_bytes);
    script.push(OP_ENDIF);

    let mut control_block = [0u8; CONTROL_BLOCK_LEN];
    control_block[0] = TAPSCRIPT_LEAF_EVEN;
    control_block[1..].copy_from_slice(&TEST_XONLY_PUBKEY);

    let mut witness = bitcoin::Witness::new();
    witness.push([0x11u8; SCHNORR_DEFAULT_SIG_LEN]);
    witness.push(script);
    witness.push(control_block);
    witness
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::absolute::LockTime;
    use bitcoin::transaction::Version;
    use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, TxIn, TxOut, Witness};

    fn tx_with_witness(witness: Witness) -> Transaction {
        Transaction {
            version: Version::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint::null(),
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness,
            }],
            output: vec![TxOut {
                value: Amount::from_sat(546),
                script_pubkey: ScriptBuf::new(),
            }],
        }
    }

    fn claim_script_with_body(body: &[u8]) -> Vec<u8> {
        let mut script = Vec::with_capacity(SCRIPT_HEADER_LEN + 1 + body.len() + 1);
        script.push(PUSH_32);
        script.extend_from_slice(&TEST_XONLY_PUBKEY);
        script.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
        script.push(body.len() as u8);
        script.extend_from_slice(body);
        script.push(OP_ENDIF);
        script
    }

    fn witness_parts(sig: &[u8], script: &[u8], control_block: &[u8]) -> Witness {
        let mut witness = Witness::new();
        witness.push(sig);
        witness.push(script);
        witness.push(control_block);
        witness
    }

    fn valid_control_block(leaf_version: u8) -> [u8; CONTROL_BLOCK_LEN] {
        let mut cb = [0u8; CONTROL_BLOCK_LEN];
        cb[0] = leaf_version;
        cb[1..].copy_from_slice(&TEST_XONLY_PUBKEY);
        cb
    }

    fn keypath_witness(sig: &[u8]) -> Witness {
        let mut witness = Witness::new();
        witness.push(sig);
        witness
    }

    fn op_return_tx(script_pubkey: Vec<u8>, value: Amount) -> Transaction {
        Transaction {
            version: Version::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint::null(),
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: keypath_witness(&[0x22u8; SCHNORR_DEFAULT_SIG_LEN]),
            }],
            output: vec![TxOut {
                value,
                script_pubkey: ScriptBuf::from_bytes(script_pubkey),
            }],
        }
    }

    #[test]
    fn claim_accepts_seeded_256_valid_and_boundary_plots() {
        let mut plots: Vec<u32> = vec![
            0,
            1,
            9,
            10,
            99,
            100,
            104,
            999,
            1_000,
            65_535,
            65_536,
            999_999,
            1_000_000,
            i32::MAX as u32,
            u32::MAX - 1,
            u32::MAX,
        ];
        let mut state: u64 = 0x5eed_b10c_411e_2026;
        while plots.len() < 256 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            plots.push((state as u32) ^ ((state >> 32) as u32));
        }
        assert_eq!(plots.len(), 256);

        for (idx, plot) in plots.into_iter().enumerate() {
            let mut witness = claim_witness(plot);
            if idx % 2 == 1 {
                let sig = witness.nth(0).unwrap().to_vec();
                let script = witness.nth(1).unwrap().to_vec();
                let cb = valid_control_block(TAPSCRIPT_LEAF_ODD);
                witness = witness_parts(&sig, &script, &cb);
            }
            let tx = tx_with_witness(witness);
            assert_eq!(claim(&tx), Some(plot), "plot {plot} at idx {idx}");
        }
    }

    #[test]
    fn claim_rejects_malformed_envelopes() {
        let valid_sig = [0x11u8; SCHNORR_DEFAULT_SIG_LEN];
        let valid_cb = valid_control_block(TAPSCRIPT_LEAF_EVEN);
        let valid_body = br#"{"p":"blockline","v":1,"op":"claim","block":104}"#;

        // Zero inputs and multiple inputs.
        let mut empty_in = tx_with_witness(claim_witness(104));
        empty_in.input.clear();
        assert_eq!(claim(&empty_in), None);

        let mut two_in = tx_with_witness(claim_witness(104));
        two_in.input.push(TxIn {
            previous_output: OutPoint::null(),
            script_sig: ScriptBuf::new(),
            sequence: Sequence::MAX,
            witness: Witness::new(),
        });
        assert_eq!(claim(&two_in), None);

        // Non-empty scriptSig.
        let mut non_empty_sig = tx_with_witness(claim_witness(104));
        non_empty_sig.input[0].script_sig = ScriptBuf::from_bytes(vec![0x00]);
        assert_eq!(claim(&non_empty_sig), None);

        // Control block length and leaf version checks.
        let valid_script = claim_script_with_body(valid_body);
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &valid_script,
                &valid_cb[..32]
            ))),
            None
        );
        let mut long_cb = valid_cb.to_vec();
        long_cb.push(0x00);
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &valid_script,
                &long_cb
            ))),
            None
        );
        for bad_leaf in [0x00u8, 0x50, 0xbe, 0xc2, 0xff] {
            let cb = valid_control_block(bad_leaf);
            assert_eq!(
                claim(&tx_with_witness(witness_parts(
                    &valid_sig,
                    &valid_script,
                    &cb
                ))),
                None
            );
        }

        // Invalid x-only pubkey (>= secp256k1 field prime).
        let mut bad_pk_script = valid_script.clone();
        bad_pk_script[1..33].fill(0xff);
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &bad_pk_script,
                &valid_cb
            ))),
            None
        );

        // OP_1 (0x51) instead of literal 01 01.
        let mut op1_script = Vec::new();
        op1_script.push(PUSH_32);
        op1_script.extend_from_slice(&TEST_XONLY_PUBKEY);
        op1_script.extend_from_slice(&[OP_CHECKSIG, OP_0, OP_IF, 0x03, b'o', b'r', b'd', 0x51]);
        op1_script.push(0x10);
        op1_script.extend_from_slice(b"application/json");
        op1_script.push(OP_0);
        op1_script.push(valid_body.len() as u8);
        op1_script.extend_from_slice(valid_body);
        op1_script.push(OP_ENDIF);
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &op1_script,
                &valid_cb
            ))),
            None
        );

        // Non-minimal OP_PUSHDATA1 for body.
        let mut pushdata1_script = Vec::new();
        pushdata1_script.push(PUSH_32);
        pushdata1_script.extend_from_slice(&TEST_XONLY_PUBKEY);
        pushdata1_script.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
        pushdata1_script.push(0x4c);
        pushdata1_script.push(valid_body.len() as u8);
        pushdata1_script.extend_from_slice(valid_body);
        pushdata1_script.push(OP_ENDIF);
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &pushdata1_script,
                &valid_cb
            ))),
            None
        );

        // Wrong protocol marker and wrong content type.
        let mut wrong_ord = valid_script.clone();
        wrong_ord[39] = b'c';
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig, &wrong_ord, &valid_cb
            ))),
            None
        );

        let mut wrong_mime = valid_script.clone();
        wrong_mime[43] = b'A';
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &wrong_mime,
                &valid_cb
            ))),
            None
        );

        // Malformed canonical JSON bodies.
        let bad_bodies: &[&[u8]] = &[
            br#"{"p":"blockline","v":1,"op":"claim","block":00}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":0104}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":-1}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":+1}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":4294967296}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block": 104}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":104 }"#,
            br#"{"v":1,"p":"blockline","op":"claim","block":104}"#,
            br#"{"p":"blockline","v":2,"op":"claim","block":104}"#,
            br#"{"p":"blockline","v":1,"op":"list","block":104}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":104,"x":1}"#,
            br#"{"p":"blockline","v":1,"op":"claim","block":1,"block":2}"#,
        ];
        for body in bad_bodies {
            let script = claim_script_with_body(body);
            assert_eq!(
                claim(&tx_with_witness(witness_parts(
                    &valid_sig, &script, &valid_cb
                ))),
                None
            );
        }
    }

    #[test]
    fn claim_rejects_non_default_sighash() {
        let valid_cb = valid_control_block(TAPSCRIPT_LEAF_EVEN);
        let valid_script =
            claim_script_with_body(br#"{"p":"blockline","v":1,"op":"claim","block":104}"#);

        for sig in [
            vec![],
            vec![0x11u8; 63],
            [&[0x11u8; 64][..], &[0x01]].concat(),
            [&[0x11u8; 64][..], &[0x81]].concat(),
        ] {
            assert_eq!(
                claim(&tx_with_witness(witness_parts(
                    &sig,
                    &valid_script,
                    &valid_cb
                ))),
                None
            );
        }
    }

    #[test]
    fn claim_rejects_duplicate_and_trailing_data() {
        let valid_sig = [0x11u8; SCHNORR_DEFAULT_SIG_LEN];
        let valid_cb = valid_control_block(TAPSCRIPT_LEAF_EVEN);
        let body = br#"{"p":"blockline","v":1,"op":"claim","block":104}"#;

        // Trailing opcode after OP_ENDIF.
        let mut trailing_op = claim_script_with_body(body);
        trailing_op.push(0x61); // OP_NOP
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &trailing_op,
                &valid_cb
            ))),
            None
        );

        // Two body pushes before OP_ENDIF.
        let mut split_body = Vec::new();
        split_body.push(PUSH_32);
        split_body.extend_from_slice(&TEST_XONLY_PUBKEY);
        split_body.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
        split_body.push(20);
        split_body.extend_from_slice(&body[..20]);
        split_body.push((body.len() - 20) as u8);
        split_body.extend_from_slice(&body[20..]);
        split_body.push(OP_ENDIF);
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &split_body,
                &valid_cb
            ))),
            None
        );

        // Duplicate envelope appended after OP_ENDIF.
        let mut dup_envelope = claim_script_with_body(body);
        dup_envelope.extend_from_slice(&ENVELOPE_HEADER_AFTER_PUBKEY[1..]);
        dup_envelope.push(body.len() as u8);
        dup_envelope.extend_from_slice(body);
        dup_envelope.push(OP_ENDIF);
        assert_eq!(
            claim(&tx_with_witness(witness_parts(
                &valid_sig,
                &dup_envelope,
                &valid_cb
            ))),
            None
        );

        // Extra 4th witness item (e.g. Taproot annex).
        let mut annex_witness = claim_witness(104);
        annex_witness.push([0x50, 0x01, 0x02]);
        assert_eq!(claim(&tx_with_witness(annex_witness)), None);
    }

    #[test]
    fn action_parses_valid_actions_and_allows_extra_inputs_and_earlier_outputs() {
        for (tag, expected) in [
            (b"BL1L", Action::List),
            (b"BL2L", Action::OpenList),
            (b"BL1U", Action::Unlist),
            (b"BL1S", Action::Sell),
        ] {
            let mut spk = vec![OP_RETURN, 0x04];
            spk.extend_from_slice(tag);
            let mut tx = op_return_tx(spk, Amount::ZERO);
            assert_eq!(action(&tx), Some(expected));

            // Additional buyer/fee input and payment output before the final OP_RETURN.
            tx.input.push(TxIn {
                previous_output: OutPoint::null(),
                script_sig: ScriptBuf::from_bytes(vec![0x01, 0x02]),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            });
            tx.output.insert(
                0,
                TxOut {
                    value: Amount::from_sat(10_000),
                    script_pubkey: ScriptBuf::new(),
                },
            );
            assert_eq!(action(&tx), Some(expected));
        }
    }

    #[test]
    fn action_rejects_malformed_inputs_sighash_and_outputs() {
        let valid_spk = vec![OP_RETURN, 0x04, b'B', b'L', b'1', b'L'];

        // Missing inputs or outputs.
        let mut no_in = op_return_tx(valid_spk.clone(), Amount::ZERO);
        no_in.input.clear();
        assert_eq!(action(&no_in), None);

        let mut no_out = op_return_tx(valid_spk.clone(), Amount::ZERO);
        no_out.output.clear();
        assert_eq!(action(&no_out), None);

        // Non-empty scriptSig on first input.
        let mut bad_script_sig = op_return_tx(valid_spk.clone(), Amount::ZERO);
        bad_script_sig.input[0].script_sig = ScriptBuf::from_bytes(vec![0x00]);
        assert_eq!(action(&bad_script_sig), None);

        // Witness count and sighash length checks.
        for bad_witness in [
            Witness::new(),
            keypath_witness(&[0x22u8; 63]),
            keypath_witness(&[&[0x22u8; 64][..], &[0x01]].concat()),
            {
                let mut w = keypath_witness(&[0x22u8; 64]);
                w.push([0x33u8; 32]);
                w
            },
        ] {
            let mut tx = op_return_tx(valid_spk.clone(), Amount::ZERO);
            tx.input[0].witness = bad_witness;
            assert_eq!(action(&tx), None);
        }

        // Non-zero value on OP_RETURN output.
        assert_eq!(
            action(&op_return_tx(valid_spk.clone(), Amount::from_sat(1))),
            None
        );

        // OP_RETURN not in the last output.
        let mut not_last = op_return_tx(valid_spk.clone(), Amount::ZERO);
        not_last.output.push(TxOut {
            value: Amount::from_sat(546),
            script_pubkey: ScriptBuf::new(),
        });
        assert_eq!(action(&not_last), None);

        // Malformed OP_RETURN scripts: non-minimal push, trailing bytes, duplicate push, unknown tag.
        let bad_scripts: &[&[u8]] = &[
            &[OP_RETURN, 0x4c, 0x04, b'B', b'L', b'1', b'L'],
            &[OP_RETURN, 0x04, b'B', b'L', b'1', b'L', 0x00],
            &[OP_RETURN, 0x05, b'B', b'L', b'1', b'L', b'!'],
            &[
                OP_RETURN, 0x04, b'B', b'L', b'1', b'L', 0x04, b'B', b'L', b'1', b'L',
            ],
            &[OP_RETURN, 0x04, b'B', b'L', b'1', b'X'],
            &[OP_RETURN, 0x04, b'b', b'l', b'1', b'l'],
            &[OP_RETURN, 0x03, b'B', b'L', b'1'],
        ];
        for spk in bad_scripts {
            assert_eq!(action(&op_return_tx(spk.to_vec(), Amount::ZERO)), None);
        }
    }

    fn p2tr_spk(key: &[u8; 32]) -> ScriptBuf {
        let mut bytes = Vec::with_capacity(34);
        bytes.push(0x51);
        bytes.push(0x20);
        bytes.extend_from_slice(key);
        ScriptBuf::from_bytes(bytes)
    }

    fn buy_tx_with_witness(key: &[u8; 32], witness: Witness) -> Transaction {
        Transaction {
            version: Version::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint::null(),
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness,
            }],
            output: vec![
                TxOut {
                    value: Amount::from_sat(546),
                    script_pubkey: p2tr_spk(key),
                },
                TxOut {
                    value: Amount::from_sat(12_400),
                    script_pubkey: p2tr_spk(&TEST_XONLY_PUBKEY),
                },
                TxOut {
                    value: Amount::from_sat(600),
                    script_pubkey: p2tr_spk(&TEST_XONLY_PUBKEY),
                },
            ],
        }
    }

    fn buy_script_with_body(key: &[u8; 32], body: &[u8]) -> Vec<u8> {
        let mut script = Vec::with_capacity(SCRIPT_HEADER_LEN + 2 + body.len() + 1);
        script.push(PUSH_32);
        script.extend_from_slice(key);
        script.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
        script.push(0x4c);
        script.push(body.len() as u8);
        script.extend_from_slice(body);
        script.push(OP_ENDIF);
        script
    }

    #[test]
    fn buy_accepts_seeded_256_valid_and_boundary_inputs() {
        use bitcoin::hashes::Hash;
        let mut plots: Vec<u32> = vec![
            0,
            1,
            9,
            10,
            47,
            99,
            100,
            104,
            999,
            1_000,
            65_535,
            65_536,
            999_999,
            1_000_000,
            i32::MAX as u32,
            u32::MAX - 1,
            u32::MAX,
        ];
        let mut state: u64 = 0x5eed_b0c2_b070_2026;
        while plots.len() < 256 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            plots.push((state as u32) ^ ((state >> 32) as u32));
        }
        assert_eq!(plots.len(), 256);

        for (idx, plot) in plots.into_iter().enumerate() {
            let mut prev_bytes = [0u8; 32];
            let mut list_bytes = [0u8; 32];
            if idx == 0 {
                prev_bytes.fill(0x00);
                list_bytes.fill(0xff);
            } else {
                for b in &mut prev_bytes {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    *b = state as u8;
                }
                for b in &mut list_bytes {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    *b = state as u8;
                }
            }
            let prev = Txid::from_byte_array(prev_bytes);
            let listing_txid = Txid::from_byte_array(list_bytes);
            let mut witness = buy_witness(&TEST_XONLY_PUBKEY, plot, prev, listing_txid);
            if idx % 2 == 1 {
                let sig = witness.nth(0).unwrap().to_vec();
                let script = witness.nth(1).unwrap().to_vec();
                let cb = valid_control_block(TAPSCRIPT_LEAF_ODD);
                witness = witness_parts(&sig, &script, &cb);
            }
            let tx = buy_tx_with_witness(&TEST_XONLY_PUBKEY, witness);
            assert_eq!(
                buy(&tx),
                Some(Buy {
                    plot,
                    prev,
                    listing: OutPoint::new(listing_txid, 0),
                }),
                "buy idx {idx} plot {plot}"
            );
        }
    }

    #[test]
    fn buy_rejects_malformed_envelopes_and_seeded_mutations() {
        use bitcoin::hashes::Hash;
        let valid_sig = [0x11u8; SCHNORR_DEFAULT_SIG_LEN];
        let valid_cb = valid_control_block(TAPSCRIPT_LEAF_EVEN);
        let prev = Txid::from_byte_array([0xab; 32]);
        let listing = Txid::from_byte_array([0xcd; 32]);
        let valid_body = format!(
            r#"{{"p":"blockline","v":2,"op":"buy","block":47,"prev":"{prev}i0","listing":"{listing}:0"}}"#
        );
        let valid_script = buy_script_with_body(&TEST_XONLY_PUBKEY, valid_body.as_bytes());
        let base_tx = buy_tx_with_witness(
            &TEST_XONLY_PUBKEY,
            witness_parts(&valid_sig, &valid_script, &valid_cb),
        );
        assert!(buy(&base_tx).is_some());

        // Input / output count, postage, recipient, scriptSig, witness checks.
        let mut no_in = base_tx.clone();
        no_in.input.clear();
        assert_eq!(buy(&no_in), None);

        let mut two_in = base_tx.clone();
        two_in.input.push(TxIn {
            previous_output: OutPoint::null(),
            script_sig: ScriptBuf::new(),
            sequence: Sequence::MAX,
            witness: Witness::new(),
        });
        assert_eq!(buy(&two_in), None);

        let mut bad_scriptsig = base_tx.clone();
        bad_scriptsig.input[0].script_sig = ScriptBuf::from_bytes(vec![0x00]);
        assert_eq!(buy(&bad_scriptsig), None);

        let mut two_out = base_tx.clone();
        two_out.output.pop();
        assert_eq!(buy(&two_out), None);

        let mut four_out = base_tx.clone();
        four_out.output.push(TxOut {
            value: Amount::from_sat(1000),
            script_pubkey: p2tr_spk(&TEST_XONLY_PUBKEY),
        });
        assert_eq!(buy(&four_out), None);

        let mut bad_postage = base_tx.clone();
        bad_postage.output[0].value = Amount::from_sat(547);
        assert_eq!(buy(&bad_postage), None);

        // A one-time key may sign for a buyer who receives the deed elsewhere.
        let mut one_time_key = base_tx.clone();
        let mut other_key = TEST_XONLY_PUBKEY;
        other_key[0] ^= 1;
        one_time_key.output[0].script_pubkey = p2tr_spk(&other_key);
        assert_eq!(buy(&one_time_key), buy(&base_tx));

        let mut not_taproot = base_tx.clone();
        not_taproot.output[0].script_pubkey = ScriptBuf::new();
        assert_eq!(buy(&not_taproot), None);

        let mut bad_pk_script = valid_script.clone();
        bad_pk_script[1..33].fill(0xff);
        assert_eq!(
            buy(&buy_tx_with_witness(
                &[0xff; 32],
                witness_parts(&valid_sig, &bad_pk_script, &valid_cb)
            )),
            None
        );

        // Non-default sighash and annex.
        let sig65 = [&[0x11u8; 64][..], &[0x01]].concat();
        assert_eq!(
            buy(&buy_tx_with_witness(
                &TEST_XONLY_PUBKEY,
                witness_parts(&sig65, &valid_script, &valid_cb)
            )),
            None
        );
        let mut annex = base_tx.clone();
        annex.input[0].witness.push([0x50, 0x01]);
        assert_eq!(buy(&annex), None);

        // Non-minimal OP_PUSHDATA2 push instead of OP_PUSHDATA1.
        let mut pushdata2 = Vec::new();
        pushdata2.push(PUSH_32);
        pushdata2.extend_from_slice(&TEST_XONLY_PUBKEY);
        pushdata2.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
        pushdata2.push(0x4d);
        pushdata2.extend_from_slice(&(valid_body.len() as u16).to_le_bytes());
        pushdata2.extend_from_slice(valid_body.as_bytes());
        pushdata2.push(OP_ENDIF);
        assert_eq!(
            buy(&buy_tx_with_witness(
                &TEST_XONLY_PUBKEY,
                witness_parts(&valid_sig, &pushdata2, &valid_cb)
            )),
            None
        );

        // Split body into two pushes.
        let mut split = Vec::new();
        split.push(PUSH_32);
        split.extend_from_slice(&TEST_XONLY_PUBKEY);
        split.extend_from_slice(ENVELOPE_HEADER_AFTER_PUBKEY);
        split.push(0x4c);
        split.push(100);
        split.extend_from_slice(&valid_body.as_bytes()[..100]);
        split.push(0x4c);
        split.push((valid_body.len() - 100) as u8);
        split.extend_from_slice(&valid_body.as_bytes()[100..]);
        split.push(OP_ENDIF);
        assert_eq!(
            buy(&buy_tx_with_witness(
                &TEST_XONLY_PUBKEY,
                witness_parts(&valid_sig, &split, &valid_cb)
            )),
            None
        );

        // Trailing opcode after OP_ENDIF.
        let mut trailing = valid_script.clone();
        trailing.push(0x61);
        assert_eq!(
            buy(&buy_tx_with_witness(
                &TEST_XONLY_PUBKEY,
                witness_parts(&valid_sig, &trailing, &valid_cb)
            )),
            None
        );

        // Malformed canonical JSON bodies (uppercase hex, wrong suffix, leading zero, whitespace, version, etc.).
        let upper_prev = prev.to_string().to_ascii_uppercase();
        let upper_listing = listing.to_string().to_ascii_uppercase();
        let bad_bodies = [
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":047,"prev":"{prev}i0","listing":"{listing}:0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":47,"prev":"{upper_prev}i0","listing":"{listing}:0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":47,"prev":"{prev}i0","listing":"{upper_listing}:0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":47,"prev":"{prev}i1","listing":"{listing}:0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":47,"prev":"{prev}i0","listing":"{listing}:1"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":1,"op":"buy","block":47,"prev":"{prev}i0","listing":"{listing}:0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"claim","block":47,"prev":"{prev}i0","listing":"{listing}:0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block": 47,"prev":"{prev}i0","listing":"{listing}:0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":47,"listing":"{listing}:0","prev":"{prev}i0"}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":47,"prev":"{prev}i0","listing":"{listing}:0","x":1}}"#
            ),
            format!(
                r#"{{"p":"blockline","v":2,"op":"buy","block":4294967296,"prev":"{prev}i0","listing":"{listing}:0"}}"#
            ),
        ];
        for body in &bad_bodies {
            let script = buy_script_with_body(&TEST_XONLY_PUBKEY, body.as_bytes());
            assert_eq!(
                buy(&buy_tx_with_witness(
                    &TEST_XONLY_PUBKEY,
                    witness_parts(&valid_sig, &script, &valid_cb)
                )),
                None,
                "expected rejection for {body}"
            );
        }

        // Seeded single-byte mutations across every header/envelope/push/endif byte.
        // The signing key is free, so its 32 bytes are left out.
        let mut seed = 0x5eed_cafeu32;
        for _ in 0..256 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut mutated = valid_script.clone();
            let idx = if seed & 1 == 0 {
                match (seed as usize >> 1) % (SCRIPT_HEADER_LEN + 2 - 32) {
                    0 => 0,
                    i => i + 32,
                }
            } else {
                mutated.len() - 1
            };
            mutated[idx] ^= 1;
            assert_eq!(
                buy(&buy_tx_with_witness(
                    &TEST_XONLY_PUBKEY,
                    witness_parts(&valid_sig, &mutated, &valid_cb)
                )),
                None,
                "mutated byte {idx}"
            );
        }
    }
}
