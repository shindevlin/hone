//! Golden vectors: every Flipper frame format ever shipped, from the shared file at the repo
//! root (tests/vectors/flipper_frames.jsonl, byte for byte the hone-firmware copy; check with
//! tests/vectors/sync-check.sh). Each vector must verify exactly as "expect" says, BLE
//! fragments must reassemble to the frame, and every test-key vector must be reproduced byte
//! for byte by this crate's own signer path.

use ed25519_dalek::{Signer, SigningKey};
use hone_record::*;

fn vectors() -> Vec<serde_json::Value> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors/flipper_frames.jsonl");
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    s.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).expect("vector line is JSON")).collect()
}

fn h(v: &serde_json::Value, k: &str) -> Vec<u8> { hex::decode(v[k].as_str().unwrap()).unwrap() }

#[test]
fn every_vector_verifies_as_expected() {
    let vs = vectors();
    assert!(vs.len() >= 13, "vector file shrank: {}", vs.len());
    let mut kinds = std::collections::BTreeSet::new();
    let (mut ok, mut neg) = (0, 0);
    for v in &vs {
        let name = v["name"].as_str().unwrap();
        let kind = v["kind"].as_str().unwrap();
        kinds.insert(kind.to_owned());
        let frame = h(v, "frame_hex");
        let pk: [u8; 32] = h(v, "pubkey_hex").try_into().unwrap();
        let owner = v["owner"].as_str().unwrap();
        let expect = v["expect"].as_bool().unwrap();
        let env = Envelope::from_frame(&frame, Some(&pk), owner).unwrap_or_else(|e| panic!("{name}: {e}"));
        let want_kind = match kind { "announce" => Kind::FlipperAnnounce, "commit_c" => Kind::FlipperCommit, "commit_s" => Kind::FlipperCommitSeq, k => panic!("{name}: unknown kind {k}") };
        assert_eq!(env.kind, want_kind, "{name}");
        let got = env.open();
        assert_eq!(got.is_ok(), expect, "{name}: {:?}", got.as_ref().err());
        if let Ok(r) = got {
            ok += 1;
            assert_eq!(r.owner, owner, "{name}");
            assert_eq!(r.origin, pk, "{name}");
            // The envelope survives JSON (every transport carries it as JSON).
            let back: Envelope = serde_json::from_str(&serde_json::to_string(&env).unwrap()).unwrap();
            assert_eq!(back.open().unwrap().hash, r.hash, "{name}");
            // A commit's record hash is the same whether it travels as a frame or as JSON.
            if let Some(c) = &r.commit {
                let j = Envelope::from_commit(c, &hex::encode(pk), &r.sig_hex()).open().unwrap();
                assert_eq!(j.hash, r.hash, "{name}");
                assert_eq!(c.sensor_id, format!("flipper-{}-{}", hex::encode(&pk[..8]), GROUPS[frame[8] as usize]), "{name}");
            }
        } else {
            neg += 1;
        }
    }
    for k in ["announce", "commit_c", "commit_s"] { assert!(kinds.contains(k), "no {k} vector"); }
    assert!(neg >= 2, "negative vectors missing");
    eprintln!("hone-record golden vectors: {} verified, {} rejected as expected", ok, neg);
}

#[test]
fn fragments_reassemble_to_the_frame() {
    let mut n = 0;
    for v in vectors() {
        let Some(frags) = v["fragments"].as_array() else { continue };
        let frame = h(&v, "frame_hex");
        let mut a = Assembler::new(10_000, 5_000, 64);
        let mut out = None;
        // any order works
        for (i, f) in frags.iter().rev().enumerate() {
            let b = hex::decode(f.as_str().unwrap()).unwrap();
            let fr = parse_fragment(&b).expect("fragment parses");
            out = a.add("dev", &fr, i as u64).or(out);
        }
        assert_eq!(out.as_deref(), Some(&frame[..]), "{}", v["name"]);
        n += 1;
    }
    assert!(n >= 4, "live captures with fragments: {n}");
}

#[test]
fn test_key_vectors_are_reproduced_byte_for_byte() {
    let mut n = 0;
    for v in vectors() {
        let Some(seed) = v["seed_hex"].as_str() else { continue };
        if !v["expect"].as_bool().unwrap() { continue; }
        let sk = SigningKey::from_bytes(&hex::decode(seed).unwrap().try_into().unwrap());
        assert_eq!(sk.verifying_key().to_bytes().to_vec(), h(&v, "pubkey_hex"), "{}", v["name"]);
        let frame = h(&v, "frame_hex");
        let pk = sk.verifying_key().to_bytes();
        let r = Envelope::from_frame(&frame, Some(&pk), v["owner"].as_str().unwrap()).unwrap().open().unwrap();
        let (signed, sig_at) = match &r.commit {
            Some(c) => (c.message(CHAIN_ID).into_bytes(), frame.len() - 64),
            None => (r.announce.as_ref().unwrap().signed.clone(), frame.len() - 64),
        };
        assert_eq!(sk.sign(&signed).to_bytes().to_vec(), frame[sig_at..].to_vec(), "{}", v["name"]);
        n += 1;
    }
    assert!(n >= 7, "test-key vectors: {n}");
}

#[test]
fn every_single_bit_flip_in_a_commit_fails() {
    for v in vectors() {
        if v["kind"] == "announce" || !v["expect"].as_bool().unwrap() { continue; }
        let frame = h(&v, "frame_hex");
        let pk: [u8; 32] = h(&v, "pubkey_hex").try_into().unwrap();
        let owner = v["owner"].as_str().unwrap();
        // A seq'd commit with has_prev = 0 carries 32 unsigned pad bytes (48..80) that the
        // firmware does not sign (and may not zero): they are not part of the record.
        let pad = if frame.len() == SEQD_LEN && frame[47] == 0 { 48 * 8..80 * 8 } else { 0..0 };
        for i in (0..frame.len() * 8).filter(|i| !pad.contains(i)) {
            let mut f = frame.clone();
            f[i / 8] ^= 1 << (i % 8);
            let ok = Envelope::from_frame(&f, Some(&pk), owner).and_then(|e| e.open()).is_ok();
            assert!(!ok, "{}: bit {i} flipped still verifies", v["name"]);
        }
    }
}
