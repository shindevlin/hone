//! Golden pre-v2 state. One scenario runs through `validate_and_apply` and `release_due`, and
//! the whole store (every column family, keys and values hex-encoded) is dumped. The fixture
//! `testdata/trust_golden_e578fe02.txt` was produced by this same file on e578fe02 (the live
//! trust-fix code); this branch must reproduce it byte for byte below the v2 epoch.
//! Regenerate (only on the live code): TRUST_GOLDEN_WRITE=<path> cargo test golden_pre_v2.
use crate::chain::Chain;
use crate::tx::{canonical_signing_message, validate_and_apply};
use crate::usefulness::{release_due, ring1, trust, unix_at};
use ed25519_dalek::{Signer, SigningKey};
use hone_types::{LedgerEntry, NATIVE_TOKEN};

const C: &str = "896d75d960bffff";
const PM: &str = "air.pm25";

fn fund(chain: &Chain, account: &str) -> SigningKey {
    chain.apply_entry(&LedgerEntry::AccountCreate { account: account.into(), keys: Default::default(),
        chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None }).unwrap();
    let sk = SigningKey::from_bytes(&[account.as_bytes()[0]; 32]);
    chain.apply_entry(&LedgerEntry::AccountUpdateKey { account: account.into(), role: "posting".into(),
        new_public_key: hex::encode(sk.verifying_key().to_bytes()), epoch: 0, signed_by: account.into() }).unwrap();
    chain.apply_entry(&LedgerEntry::GenesisAlloc { account: account.into(), amount: 10_000_000_000_000, token: NATIVE_TOKEN.into() }).unwrap();
    sk
}

/// res-9 cells near C, pairwise at least 3 rings apart.
fn cells(n: usize) -> Vec<String> {
    let c = h3o::CellIndex::try_from(u64::from_str_radix(C, 16).unwrap()).unwrap();
    let mut disk: Vec<h3o::CellIndex> = c.grid_disk::<Vec<_>>(20);
    disk.sort();
    let mut out: Vec<h3o::CellIndex> = vec![];
    for x in disk {
        if out.iter().all(|y| x.grid_distance(*y).map(|d| d >= 3).unwrap_or(true)) { out.push(x); }
        if out.len() == n { break; }
    }
    out.into_iter().map(|x| format!("{:x}", u64::from(x))).collect()
}

fn summary(chain: &Chain, log: &mut String, who: &str, sensor: &str, cell: &str, w: u64, metrics: &[(&str, i64)], epoch: u64) {
    let e = LedgerEntry::SensorSummary { gateway_account: None, sensor_id: sensor.into(), owner: who.into(), batch_hash: String::new(), cell: cell.into(),
        window: w, metrics: metrics.iter().map(|(k, v)| (k.to_string(), *v)).collect(), epoch, signed_by: who.into() };
    let sk = SigningKey::from_bytes(&[who.as_bytes()[0]; 32]);
    let sig = hex::encode(sk.sign(canonical_signing_message(&e, &chain.chain_id).unwrap().as_bytes()).to_bytes());
    let r = validate_and_apply(chain, &e, Some(&sig));
    log.push_str(&format!("{who} {sensor} {cell} w{w} e{epoch}: {}\n", match r { Ok(_) => "ok".to_owned(), Err(x) => format!("err {x}") }));
}

/// The scenario: corroboration and contradiction, decide-by verdicts under the old rule and
/// under the trust fix, trust moves, the josh reset (trust-fix test epoch 370,000) and the
/// reset of all trust (test epoch 380,000).
pub fn scenario(chain: &Chain) -> String {
    let mut log = String::new();
    for a in ["josh", "ann", "bob", "carol", "dave"] { fund(chain, a); }
    let cs = cells(4);
    let (c2, c3, c4) = (&cs[1], &cs[2], &cs[3]);
    // Before the trust fix (decide-by active from 360,000): old verdict rule.
    let e1 = 365_000;
    let w1 = unix_at(e1) / 900;
    let r0 = ring1(C)[0].clone();
    summary(chain, &mut log, "josh", "js", C, w1, &[(PM, 50), ("wifi.ap_count", 12)], e1);
    summary(chain, &mut log, "ann", "as", C, w1 + 1, &[(PM, 150), ("wifi.ap_count", 12)], e1);
    summary(chain, &mut log, "bob", "bs", C, w1 + 2, &[(PM, 150)], e1 + 1);
    summary(chain, &mut log, "carol", "cs", &r0, w1 + 1, &[(PM, 50)], e1 + 1);
    summary(chain, &mut log, "ann", "as", c2, w1, &[("wifi.ap_count", 10), ("ble.crowd", 30)], e1 + 2);
    summary(chain, &mut log, "bob", "bs", c2, w1 + 1, &[("wifi.ap_count", 10)], e1 + 2);
    summary(chain, &mut log, "josh", "js", C, w1, &[(PM, 50), ("wifi.ap_count", 12)], e1 + 3); // re-dated replay
    log.push_str(&format!("release {} -> {}\n", e1 + 2_880, release_due(chain, e1 + 2_880)));
    log.push_str(&format!("trust josh {} ann {} bob {}\n", trust(chain, "josh"), trust(chain, "ann"), trust(chain, "bob")));
    log.push_str(&format!("release 370000 -> {}\n", release_due(chain, 370_000)));
    log.push_str(&format!("release 380000 -> {}\n", release_due(chain, 380_000)));
    log.push_str(&format!("trust josh {} ann {} bob {}\n", trust(chain, "josh"), trust(chain, "ann"), trust(chain, "bob")));
    // After the trust fix: 3+ owners, 2+ contradicting and outnumbering.
    let e2 = 381_000;
    let w2 = unix_at(e2) / 900;
    let r3 = ring1(c3)[0].clone();
    summary(chain, &mut log, "dave", "ds", c3, w2, &[(PM, 40)], e2);
    summary(chain, &mut log, "josh", "js", c3, w2 + 1, &[(PM, 120)], e2);
    summary(chain, &mut log, "ann", "as", c3, w2 + 2, &[(PM, 120)], e2 + 1);
    summary(chain, &mut log, "bob", "bs", c3, w2 + 1, &[(PM, 120)], e2 + 1);
    summary(chain, &mut log, "carol", "cs", &r3, w2 + 1, &[(PM, 40)], e2 + 1);
    summary(chain, &mut log, "carol", "cs", c4, w2, &[("wifi.ap_count", 20)], e2 + 2);
    summary(chain, &mut log, "dave", "ds", c4, w2 + 1, &[("wifi.ap_count", 21)], e2 + 2);
    summary(chain, &mut log, "josh", "js", c4, w2 + 2, &[("wifi.ap_count", 60)], e2 + 3);
    log.push_str(&format!("release {} -> {}\n", e2 + 2_880, release_due(chain, e2 + 2_880)));
    for a in ["josh", "ann", "bob", "carol", "dave"] { log.push_str(&format!("trust {a} {}\n", trust(chain, a))); }
    log
}

#[test]
fn golden_pre_v2_state_matches_e578fe02() {
    let d = tempfile::tempdir().unwrap();
    let chain = Chain::new(crate::store::Store::open(d.path()).unwrap(), "golden".into(), "hone-testnet".into());
    let got = format!("{}---\n{}", scenario(&chain), chain.store.dump_all());
    if let Ok(p) = std::env::var("TRUST_GOLDEN_WRITE") { std::fs::write(p, &got).unwrap(); return; }
    let want = include_str!("testdata/trust_golden_e578fe02.txt").replace("\r\n", "\n");
    if got != want {
        let (g, w): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
        let i = g.iter().zip(&w).position(|(a, b)| a != b).unwrap_or(g.len().min(w.len()));
        panic!("state differs from e578fe02 at line {i} (got {} lines, want {}):\n got: {:?}\nwant: {:?}",
            g.len(), w.len(), g.get(i), w.get(i));
    }
}
