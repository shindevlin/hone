use super::*;
use crate::tx::{canonical_signing_message, validate_and_apply, AsOfEpoch};
use ed25519_dalek::{Signer, SigningKey};

const G: u64 = 1_200_000; // gate, on a window boundary; W0 is its window
const W0: u64 = G / WINDOW;

/// `ips`: owner or device -> address it comes in from; everyone else has an address of their own.
struct Net { c: Chain, _d: tempfile::TempDir, blobs: BTreeMap<u64, Vec<u8>>, ips: BTreeMap<String, String> }
const OBS: &str = "natoshisakamoto";
fn signs(k: u8) -> impl Fn(&[u8]) -> Option<String> { move |m| Some(hex::encode(key(k).sign(m).to_bytes())) }
fn key(n: u8) -> SigningKey { SigningKey::from_bytes(&[n; 32]) }
fn pk(n: u8) -> String { hex::encode(key(n).verifying_key().to_bytes()) }
fn seat(owner: &str, n: u8) -> String { format!("{owner}@{}", pk(n)) }

impl Net {
    fn new(gate: Option<u64>) -> Net {
        TEST_EPOCH.with(|c| c.set(gate));
        let d = tempfile::tempdir().unwrap();
        let c = Chain::new(crate::store::Store::open(d.path()).unwrap(), "n".into(), "hone-test".into());
        for (o, k) in [(OBS, 90), ("shindevlin", 91), ("josh", 92)] {
            put(&c, &format!("clock_reg:{o}"), &serde_json::json!({ "pubkey": pk(k) })).unwrap();
        }
        Net { c, _d: d, blobs: BTreeMap::new(), ips: BTreeMap::new() }
    }
    fn note(&self, node: &str, w: u64) -> Vec<StorageSeen> {
        let h = Sha256::digest(owner_of(node));
        let own = format!("8.{}.{}.{}", h[0], h[1], h[2]);
        let ip = self.ips.get(node).or(self.ips.get(owner_of(node))).unwrap_or(&own);
        see("hone-test", OBS, node, ip.parse().ok(), w, signs(90)).into_iter().collect()
    }
    fn owner(&self, who: &str, k: u8) {
        self.c.apply_entry(&LedgerEntry::AccountCreate { account: who.into(),
            keys: [("posting".to_string(), pk(k)), ("active".to_string(), pk(k))].into_iter().collect(),
            chain_proofs: vec![], funded_by: None, epoch: 0, machine_fingerprint: None }).unwrap();
        self.c.store.credit(who, hone_types::NATIVE_TOKEN, 1_000 * hone_types::HUNITS_PER_HONE).unwrap();
    }
    fn stake(&self, node: &str, hone: u64) {
        self.c.store.state_set(&format!("role_stake:storage:{node}:{}", owner_of(node)),
            &serde_json::to_vec(&serde_json::json!({ "node": node, "amount": hone * hone_types::HUNITS_PER_HONE })).unwrap()).unwrap();
    }
    /// Certify one window of made-up history (deterministic per epoch).
    fn run_window(&mut self, w: u64) {
        for t in w * WINDOW..(w + 1) * WINDOW {
            let es: Vec<LedgerEntry> = (0..t % 3).map(|i| LedgerEntry::SensorSummary {
                sensor_id: format!("s{i}"), owner: "x".into(), batch_hash: "é\n".repeat(400), cell: "c".into(),
                window: t, metrics: Default::default(), epoch: t, signed_by: "x".into() }).collect();
            on_certified(&self.c, t, &format!("set{t}"), es.iter());
            self.blobs.entry(t / SEG_EPOCHS).or_default().extend(epoch_blob(t, es.iter()));
        }
    }
    fn send(&self, e: &LedgerEntry, k: u8, t: u64) -> Result<String> {
        let _g = AsOfEpoch::set(Some(t));
        let sig = hex::encode(key(k).sign(canonical_signing_message(e, "hone-test").unwrap().as_bytes()).to_bytes());
        validate_and_apply(&self.c, e, Some(&sig))
    }
    fn join(&self, node: &str, k: u8, cap: u64, t: u64) -> Result<String> {
        let mut e = proof(node, t / WINDOW, cap, t);
        if let LedgerEntry::StorageProof { seen, .. } = &mut e { *seen = self.note(node, t / WINDOW); }
        self.send(&e, k, t)
    }
    /// What an honest device does in a window: answer when asked, else check in once a day.
    fn tick(&self, node: &str, k: u8, w: u64) -> bool {
        if let Some(e) = self.answer(node, w) { self.send(&e, k, at(w)).unwrap(); return true; }
        if !noted(&self.c, node, w) { self.join(node, k, 1 << 40, at(w)).unwrap(); }
        false
    }
    /// The honest answer for `node` in window w.
    fn answer(&self, node: &str, w: u64) -> Option<LedgerEntry> {
        let c = window(&self.c, w)?.calls.get(node)?.clone();
        let (chunk, p) = answer(&self.blobs[&c.segment], c.index)?;
        let mut e = proof(node, w, 1 << 30, w * WINDOW + 20);
        if let LedgerEntry::StorageProof { segment, index, chunk_b64, path, seen, .. } = &mut e {
            (*segment, *index, *chunk_b64, *path, *seen) = (c.segment, c.index, chunk, p, self.note(node, w));
        }
        Some(e)
    }
}
fn proof(node: &str, w: u64, cap: u64, t: u64) -> LedgerEntry {
    LedgerEntry::StorageProof { node_id: node.into(), window: w, cap_bytes: cap, segment: 0, index: 0,
        chunk_b64: String::new(), path: vec![], seen: vec![], epoch: t, signed_by: node.into() }
}
fn at(w: u64) -> u64 { w * WINDOW + 20 }

/// Two operators, each with a staked phone, joined in W0; W0+1 is the first paid window.
fn two() -> (Net, String, String) {
    let mut n = Net::new(Some(G));
    n.owner("josh", 1);
    n.owner("ann", 2);
    let (a, b) = (seat("josh", 11), seat("ann", 12));
    for s in [&a, &b] { n.stake(s, 20); }
    n.join(&a, 11, 1 << 30, G + 1).unwrap();
    n.join(&b, 12, 1 << 30, G + 1).unwrap();
    n.run_window(W0);
    (n, a, b)
}

#[test]
fn an_honest_phone_passes_and_its_owner_is_paid() {
    let (n, a, b) = two();
    let e = n.answer(&a, W0 + 1).unwrap();
    n.send(&e, 11, at(W0 + 1)).unwrap();
    let (rows, held, full) = scores(&n.c, G + 2 * WINDOW);
    let bytes = segment(&n.c, W0).unwrap().bytes;
    // 2 of 10 copies exist, so the piece is at the top of the need scale.
    assert_eq!(rows, vec![("josh".to_string(), bytes * NEED_MAX / 1000)]);
    assert_eq!((held, full), (bytes, CALIBRATION_STORAGE));
    // Ann held the same pieces but did not answer: nothing. Nor does anyone before or after.
    assert!(!passed(&n.c, W0 + 1, &b));
    assert!(scores(&n.c, G + WINDOW).0.is_empty());
    assert!(scores(&n.c, G + 3 * WINDOW).0.is_empty());
}

#[test]
fn cheats_are_refused() {
    let (n, a, b) = two();
    let (w, t) = (W0 + 1, at(W0 + 1));
    let good = n.answer(&a, w).unwrap();
    let edit = |f: &dyn Fn(&mut u64, &mut u64, &mut String, &mut Vec<String>, &mut u64)| {
        let mut e = good.clone();
        if let LedgerEntry::StorageProof { segment, index, chunk_b64, path, window, .. } = &mut e { f(segment, index, chunk_b64, path, window) }
        e
    };
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let no = |e: &LedgerEntry, k: u8, t: u64, why: &str| {
        let r = n.send(e, k, t).unwrap_err().to_string();
        assert!(r.contains(why), "expected '{why}', got '{r}'");
    };
    no(&edit(&|_, _, c, _, _| *c = b64(b"made up")), 11, t, "anchored root");
    no(&edit(&|_, _, _, p, _| { p.pop(); }), 11, t, "anchored root");
    no(&edit(&|_, i, _, _, _| *i += 1), 11, t, "challenge is");
    no(&edit(&|s, _, _, _, _| *s += 1), 11, t, "challenge is");
    no(&edit(&|_, _, _, _, w| *w += 1), 11, t, "this is window");
    // An inner tree node passed off as a chunk with a shorter path.
    no(&edit(&|_, _, c, p, _| { p.remove(0); *c = b64(&[7u8; 64]); }), 11, t, "anchored root");
    // Someone else's key, and Ann replaying Josh's answer under her own name.
    no(&good, 12, t, "does not verify");
    let mut copy = good.clone();
    if let LedgerEntry::StorageProof { node_id, signed_by, .. } = &mut copy { *node_id = b.clone(); *signed_by = b.clone(); }
    let calls = window(&n.c, w).unwrap().calls;
    assert_ne!(calls[&a].index, calls[&b].index, "pick other keys: this check needs two different questions");
    no(&copy, 12, t, "challenge is");
    // Answered twice (a changed cap makes it a new entry), and an unstaked node.
    n.send(&good, 11, t).unwrap();
    let mut again = good.clone();
    if let LedgerEntry::StorageProof { cap_bytes, .. } = &mut again { *cap_bytes += 1; }
    no(&again, 11, t, "already answered");
    let poor = seat("josh", 13);
    n.stake(&poor, 19);
    assert!(n.join(&poor, 13, 1 << 30, t).unwrap_err().to_string().contains("staked"));
}

#[test]
fn empty_space_and_more_devices_earn_nothing_extra() {
    let (mut n, a, b) = two();
    // Ann offers a thousand times the space; Josh adds nine more phones.
    n.join(&b, 12, 1 << 40, at(W0) + 1).unwrap();
    let phones: Vec<(String, u8)> = (20..29).map(|k| (seat("josh", k), k)).collect();
    for (p, k) in &phones { n.stake(p, 20); n.join(p, *k, 1 << 40, at(W0) + 2).unwrap(); }
    let (mut josh, mut ann) = (0u64, 0u64);
    for w in W0 + 1..W0 + 41 {
        n.run_window(w);
        let w = w + 1;
        for (p, k) in phones.iter().map(|(p, k)| (p, *k)).chain([(&a, 11), (&b, 12)]) {
            if let Some(e) = n.answer(p, w) { n.send(&e, k, at(w)).unwrap(); }
        }
        for (o, s) in scores(&n.c, (w + 1) * WINDOW).0 { if o == "josh" { josh = s } else { ann = s } }
    }
    let total: u64 = segments(&n.c).iter().map(|s| s.bytes).sum();
    assert_eq!(ann, total * NEED_MAX / 1000, "1 TB offered pays exactly for the pieces held");
    assert_eq!(josh, ann, "ten devices of one owner are one copy");
}

#[test]
fn pay_follows_what_is_really_held() {
    let (mut n, a, _) = two();
    let mut hits = 0;
    for w in W0 + 1..W0 + 201 {
        n.run_window(w);
        let c = window(&n.c, w + 1).unwrap().calls[&a].clone();
        if c.segment % 2 == 0 { hits += 1; } // would pass if it kept only every other piece
        n.send(&n.answer(&a, w + 1).unwrap(), 11, at(w + 1)).unwrap();
    }
    assert!((70..=130).contains(&hits), "half the data should pass about half the time, got {hits}/200");
}

#[test]
fn scarce_pieces_pay_more_and_assignment_is_stable() {
    let win = |n: usize| Win { window: 1, seed: "s".into(), total: 1 << 30, calls: BTreeMap::new(),
        ops: (0..n).map(|i| (format!("o{i:04}"), [(format!("o{i:04}"), u64::MAX)].into_iter().collect())).collect() };
    assert_eq!(need(&win(2), 5), NEED_MAX);
    assert_eq!(need(&win(5), 5), 2_000);
    assert_eq!(need(&win(10), 5), 1_000);
    let (small, big) = (win(500), win(1000));
    let copies = |w: &Win, s: u64| w.ops.keys().filter(|o| assigned(w, s, o)).count() as u64;
    let avg = (0..200).map(|s| copies(&big, s)).sum::<u64>() / 200;
    assert!((9..=11).contains(&avg), "about {COPIES} copies each, got {avg}");
    assert!((0..200).all(|s| copies(&big, s) > 0));
    // Doubling the network only releases pieces, it never hands a holder new ones.
    for s in 0..100 { for o in small.ops.keys() { assert!(!assigned(&big, s, o) || assigned(&small, s, o)); } }
    // The offered space is respected (about a tenth of the load here).
    let mut tight = win(1);
    *tight.ops.get_mut("o0000").unwrap().get_mut("o0000").unwrap() = (1 << 30) / 10;
    let got = (0..1000).filter(|s| assigned(&tight, *s, "o0000")).count();
    assert!((70..=130).contains(&got), "got {got}/1000");
}

/// Everything the 16 Dec hostile review found that could pay someone for nothing.
#[test]
fn review_holes_stay_closed() {
    let (mut n, a, b) = two();
    // One stake on `x:y:z` must not count for `x` and `x:y`.
    n.owner("x", 3);
    n.stake("x:y:z", 20);
    assert_eq!((stake(&n.c, "x"), stake(&n.c, "x:y"), stake(&n.c, "x:y:z")), (0, 0, MIN_STAKE));
    assert!(n.join("x", 3, 1 << 30, at(W0)).unwrap_err().to_string().contains("staked"));

    // A signed join or leave sent again later, or with another epoch on it, does nothing.
    let t = at(W0 + 1);
    n.send(&n.answer(&a, W0 + 1).unwrap(), 11, t).unwrap();
    let leave = proof(&a, W0 + 1, 0, t + 1);
    n.send(&leave, 11, t + 1).unwrap();
    n.join(&a, 11, 1 << 30, t + 2).unwrap(); // it did work, so it may come straight back
    assert!(n.send(&leave, 11, t + 3).unwrap_err().to_string().contains("already committed"));
    let sig = hex::encode(key(11).sign(canonical_signing_message(&leave, "hone-test").unwrap().as_bytes()).to_bytes());
    let mut later = leave.clone();
    if let LedgerEntry::StorageProof { epoch, .. } = &mut later { *epoch = t + 3; }
    let _g = AsOfEpoch::set(Some(t + 3));
    assert!(validate_and_apply(&n.c, &later, Some(&sig)).unwrap_err().to_string().contains("does not verify"));
    drop(_g);
    assert!(enrolled(&n.c, &a).is_some());

    // The stake cannot leave while the node is listed, nor for two days after.
    let free = |node: &str| check_unstake(&n.c, node, MIN_STAKE).is_ok();
    assert!(!free(&a) && !free(&b) && free("x:y:z"));
    n.send(&proof(&a, W0 + 1, 0, t + 5), 11, t + 5).unwrap();
    assert!(!free(&a));
    for w in W0 + 1..W0 + 52 { n.run_window(w); }
    assert!(check_unstake(&n.c, &a, MIN_STAKE).is_ok());
}

/// With far more nodes than calls: nobody who answers is dropped, and nobody is dropped for
/// not being asked.
#[test]
fn a_big_network_drops_nobody_who_answers() {
    let mut n = Net::new(Some(G));
    let nodes: Vec<(String, u8)> = (1..=200u8).filter(|k| !(90..=92).contains(k)).map(|k| (seat(&format!("own{k:03}"), k), k)).collect();
    for (s, k) in &nodes { n.owner(owner_of(s), *k); n.stake(s, 20); n.join(s, *k, 1 << 40, G + 1).unwrap(); }
    n.run_window(W0);
    let (mut asked, mut pay) = (0, BTreeMap::<String, u64>::new());
    for w in W0 + 1..W0 + 31 {
        for (s, k) in &nodes { asked += n.tick(s, *k, w) as u32; }
        for (o, s) in scores(&n.c, (w + 1) * WINDOW).0 { *pay.entry(o).or_default() += s; }
        n.run_window(w);
    }
    let win = window(&n.c, W0 + 31).unwrap();
    assert_eq!(win.ops.len(), nodes.len(), "all still listed, each its own copy");
    // Fewer than 48 an hour at first: with little history many devices hold nothing yet.
    assert!((30 * 15..=30 * 60).contains(&asked), "at most about {CALLS_PER_WINDOW} calls an hour, got {asked} in 30");
    assert!(pay.len() > nodes.len() / 2, "most were paid at least once (30 pieces do not reach everyone), got {}", pay.len());
}

#[test]
fn one_connection_is_one_copy() {
    let mut n = Net::new(Some(G));
    // Ten accounts in one house, one elsewhere.
    let house: Vec<(String, u8)> = (20..30).map(|k| (seat(&format!("h{k}"), k), k)).collect();
    let far = (seat("ann", 12), 12u8);
    for (s, k) in house.iter().chain([&far]) { n.owner(owner_of(s), *k); n.stake(s, 20); }
    for (s, _) in &house { n.ips.insert(s.clone(), "93.184.216.34".into()); }
    for (s, k) in house.iter().chain([&far]) { n.join(s, *k, 1 << 40, G + 1).unwrap(); }
    n.run_window(W0);
    let (mut home, mut ann) = (0, 0);
    for w in W0 + 1..W0 + 61 {   // past two changes of the daily tag key
        let win = window(&n.c, w).unwrap();
        assert_eq!(win.ops.values().map(|d| d.len()).collect::<Vec<_>>(), vec![1, 10], "window {w}");
        for (s, k) in house.iter().chain([&far]) { n.tick(s, *k, w); }
        n.run_window(w);
        let s = scores(&n.c, (w + 1) * WINDOW).0;
        ann = s.iter().filter(|(o, _)| o == "ann").map(|x| x.1).sum::<u64>();
        home = s.iter().map(|x| x.1).sum::<u64>() - ann;
    }
    assert_eq!(home, ann, "ten accounts in one house earn together what one account elsewhere earns");
    // The chain holds no address and nothing to look one up with.
    let state = String::from_utf8_lossy(&n.c.store.state_scan_prefix("stor:node:").into_iter().flat_map(|x| x.1).collect::<Vec<_>>()).to_string();
    assert!(!state.contains("93.184"));
}

#[test]
fn connection_groups_cannot_be_dodged_or_forced() {
    let net = |v: &[(u64, &str, &str)]| { let mut m: Nets = BTreeMap::new(); for (d, o, t) in v { m.entry(*d).or_default().insert(o.to_string(), t.to_string()); } m };
    let of = |v: Vec<(&str, Nets)>| groups(&v.into_iter().map(|(n, m)| (n.to_string(), 1, m)).collect::<Vec<_>>(), 9);
    let count = |v| of(v).len();
    // Two accounts behind one connection; then one of them shows only another observer's tag.
    assert_eq!(count(vec![("a", net(&[(7, OBS, "t1")])), ("b", net(&[(7, OBS, "t1")])), ("c", net(&[(7, OBS, "t2")]))]), 2);
    assert_eq!(count(vec![("a", net(&[(7, OBS, "t1")])), ("b", net(&[(7, "shindevlin", "t9")])), ("c", net(&[(7, OBS, "t2")])), ("d", net(&[]))]), 3, "unseen ones share one group");
    // The observer's own devices and its own network are one place.
    assert_eq!(count(vec![(OBS, net(&[])), ("b", net(&[(7, OBS, LOCAL_TAG)])), ("c", net(&[(7, OBS, "t2")]))]), 2);
    // One owner in two places stays one copy and does not tie the two places together.
    let g = of(vec![("eve@1", net(&[(7, OBS, "t1")])), ("eve@2", net(&[(7, OBS, "t2")])), ("a", net(&[(7, OBS, "t1")])), ("b", net(&[(7, OBS, "t2")]))]);
    assert_eq!(g.len(), if hone_types::parse_device_clock_id("eve@1").is_some() { 2 } else { 2 });
    // Checked in on different days, still one house.
    assert_eq!(count(vec![("a", net(&[(7, OBS, "t1"), (8, OBS, "t2"), (9, OBS, "t3")])), ("b", net(&[(5, OBS, "s1"), (6, OBS, "s2"), (7, OBS, "t1")]))]), 1);
    // An observer that stopped today is not used tomorrow; a device unseen does not cost its owner the seen one.
    let gone = groups(&[("a", "1"), ("b", "2"), ("c", "3")].map(|(o, t)| (o.to_string(), 1, net(&[(6, "josh", t), (7, OBS, t), (8, OBS, t)]))), 9);
    assert_eq!(gone.len(), 3);
    let (pc, lost) = (seat("ann", 1), seat("ann", 2));
    let g = of(vec![(&pc, net(&[(7, OBS, "t1")])), (&lost, net(&[])), ("x", net(&[]))]);
    assert_eq!(g.values().map(|d| d.len()).collect::<Vec<_>>(), vec![2, 1]);

    // Only a trusted observer, run by someone else, about this node, for this window.
    let n = Net::new(Some(G));
    let ip = "8.8.8.8".parse().ok();
    let ok = |s: Option<StorageSeen>, node: &str| !note_seen(&n.c, node, &s.into_iter().collect::<Vec<_>>(), W0, &serde_json::Value::Null).is_empty();
    let good = see("hone-test", OBS, "ann", ip, W0, signs(90));
    assert!(ok(good.clone(), "ann"));
    assert!(!ok(good.clone(), "bob") && !ok(see("hone-test", OBS, "ann", ip, W0 - 2, signs(90)), "ann"));
    assert!(!ok(see("hone-test", OBS, "ann", ip, W0, signs(91)), "ann"), "wrong key");
    assert!(!ok(see("hone-test", "mallory", "ann", ip, W0, signs(90)), "ann"), "not an observer");
    assert!(see("hone-test", OBS, &seat(OBS, 5), ip, W0, signs(90)).is_none(), "no word about its own devices");
    assert!(!ok(good.map(|mut s| { s.tag = "ab".repeat(48); s }), "ann"), "altered tag");
    // Same house (IPv6 hands out many addresses), another house, home networks, next day.
    let tag = |ip: &str, w: u64| see("hone-test", OBS, "ann", ip.parse().ok(), w, signs(90)).unwrap().tag;
    assert_eq!(tag("2001:db8:1:2::5", W0), tag("2001:db8:1:2:ffff::9", W0));
    assert_eq!(tag("8.8.8.8", W0), tag("::ffff:8.8.8.8", W0));
    assert_ne!(tag("8.8.8.8", W0), tag("8.8.8.9", W0));
    assert_ne!(tag("8.8.8.8", W0), tag("8.8.8.8", W0 + NET_PERIOD));
    assert_eq!(tag("8.8.8.8", W0)[32..], tag("8.8.8.8", W0 + NET_PERIOD)[..64], "notes of different days still match");
    for local in ["192.168.1.4", "100.90.1.2", "127.0.0.1", "10.0.0.1", "fd00::1", "nonsense"] { assert_eq!(tag(local, W0), LOCAL_TAG.repeat(3)); }
}

#[test]
fn quiet_holders_are_dropped_and_rejoining_does_not_hide_it() {
    let (mut n, a, b) = two();
    let (mut josh, mut ann) = (0, 0);
    for w in W0 + 1..W0 + 101 {
        n.run_window(w);
        let ops = window(&n.c, w + 1).unwrap().ops;
        josh += ops.contains_key("josh") as u32;
        ann += ops.contains_key("ann") as u32;
        if let Some(e) = n.answer(&a, w + 1) { n.send(&e, 11, at(w + 1)).unwrap(); }
        let _ = n.join(&b, 12, (1 << 30) + w, at(w + 1));
    }
    assert_eq!(josh, 100);
    // 24 missed calls, 48 hours out, and again.
    assert!((24..=54).contains(&ann), "never proved anything, listed {ann}/100 windows however often it re-joins");
}

#[test]
fn every_node_gets_the_same_roots_and_a_rerun_changes_nothing() {
    let (mut x, mut y) = (Net::new(Some(G + 7)), Net::new(Some(G + 7)));
    for w in W0..W0 + 3 { x.run_window(w); y.run_window(w); }
    on_certified(&y.c, G + 3 * WINDOW - 1, "set", [].iter()); // run again after it was done
    assert_eq!(segments(&x.c), segments(&y.c));
    assert_eq!(get::<serde_json::Value>(&x.c, ACC), get::<serde_json::Value>(&y.c, ACC));
    // The gate fell inside W0, so that hour is incomplete and is not anchored.
    assert_eq!(segments(&x.c).iter().map(|s| s.seg).collect::<Vec<_>>(), vec![W0 + 1, W0 + 2]);
    let s = segment(&x.c, W0 + 1).unwrap();
    let mut b = x.blobs[&(W0 + 1)].clone();
    assert!(bytes_match(&s, &b));
    b[10] ^= 1;
    assert!(!bytes_match(&s, &b));
}

#[test]
fn off_by_default_and_old_pay_stops_at_the_gate() {
    let mut n = Net::new(None);
    assert_eq!(activation(), u64::MAX);
    n.owner("josh", 1);
    n.run_window(W0);
    assert!(segments(&n.c).is_empty() && window(&n.c, W0 + 1).is_none());
    n.stake("josh", 20);
    assert!(n.join("josh", 1, 1, G + 1).unwrap_err().to_string().contains("not active"));
    let beat = |t: u64| LedgerEntry::StorageHeartbeat { node_id: "josh".into(), epoch: t, bytes_proven: 1 << 40, query_count: 0,
        challenge_response: None, tier: Some(3), signed_by: "josh".into() };
    n.send(&beat(G - 1), 1, G - 1).unwrap();
    TEST_EPOCH.with(|c| c.set(Some(G)));
    assert!(n.send(&beat(G), 1, G).unwrap_err().to_string().contains("ended"));
    assert!(crate::phone_storage::apply_proof(&n.c, "josh", "d", "h", 1, G).is_err());
    n.blobs.clear();
    n.join("josh", 1, 1 << 30, G + 1).unwrap(); // a home node account works as well as a phone
    n.run_window(W0);
    assert!(n.send(&n.answer("josh", W0 + 1).unwrap(), 1, at(W0 + 1)).is_ok());
}

/// The phone (PhoneStorage.kt) checks the same file, so the two cannot drift apart.
#[test]
fn matches_the_vector_shared_with_the_phone() {
    let v: serde_json::Value = serde_json::from_str(include_str!("../../../tests/vectors/storage_proof.json")).unwrap();
    let seg = base64::engine::general_purpose::STANDARD.decode(v["segment_b64"].as_str().unwrap()).unwrap();
    assert_eq!(chunks(&seg).len() as u64, v["chunks"]);
    assert_eq!(root_of(&leaves_of(&seg)), v["root"]);
    for i in 0..chunks(&seg).len() as u64 {
        let (chunk, path) = answer(&seg, i).unwrap();
        assert_eq!(serde_json::json!(path), v["paths"][i as usize]);
        let c = Challenge { segment: 0, index: i, root: v["root"].as_str().unwrap().into(), chunks: v["chunks"].as_u64().unwrap(), held: 0, need: 0 };
        assert!(proof_ok(&c, &chunk, &path));
    }
    let (chunk_b64, path) = answer(&seg, v["index"].as_u64().unwrap()).unwrap();
    assert_eq!(chunk_b64, v["chunk_b64"]);
    let node: String = v["node_id"].as_str().unwrap().into();
    let e = LedgerEntry::StorageProof { node_id: node.clone(), window: v["window"].as_u64().unwrap(), cap_bytes: v["cap_bytes"].as_u64().unwrap(),
        segment: v["segment"].as_u64().unwrap(), index: v["index"].as_u64().unwrap(), chunk_b64, path,
        seen: vec![serde_json::from_value(v["seen"].clone()).unwrap()], epoch: v["epoch"].as_u64().unwrap(), signed_by: node };
    assert_eq!(canonical_signing_message(&e, "hone").unwrap(), v["message"]);
}

/// HONE a day per owner from the node's real reward function, storage lane alone, with the
/// critical mass the live chain has settled at (2 storage nodes).
fn pay_per_day(rows: &[(String, serde_json::Value)], gate: u64, e: u64, owners: &[&str]) -> Vec<f64> {
    TEST_EPOCH.with(|c| c.set(Some(gate)));
    let d = tempfile::tempdir().unwrap();
    let c = std::sync::Arc::new(Chain::new(crate::store::Store::open(d.path()).unwrap(), "n".into(), "hone-test".into()));
    put(&c, "ema_critical_mass:storage", &serde_json::json!({ "ema": 2 })).unwrap();
    for (k, v) in rows { put(&c, k, v).unwrap(); }
    crate::emit_epoch_rewards(e, &[], &c);
    owners.iter().map(|o| c.store.get_balance(o, hone_types::NATIVE_TOKEN) as f64 / 1e10 * 2880.0).collect()
}

/// Old rule against new, through the real reward function. `--nocapture` prints the table
/// used in the plan page (measured input: heartbeats and history size of 2026-12-16).
#[test]
fn old_and_new_pay_compared() {
    const E: u64 = 475_200;
    let beat = |n: &str, gb: f64| (format!("storage_beat:{E}:{n}"), serde_json::json!({ "node_id": n, "epoch": E,
        "bytes_proven": (gb * 1e9) as u64, "query_count": 0, "proof_valid": false, "tier": 1 }));
    let who = ["natoshisakamoto", "shindevlin", "josh", "moto"];
    let live = pay_per_day(&[beat(who[0], 5.28), beat(who[1], 1.89)], u64::MAX, E, &who);
    let k = (374.07 + 144.79) / (live[0] + live[1]); // live pay is lower: lane sharing and the health scalar
    println!("old rule, code {live:.1?}, live factor {k:.3}");
    let show = |label: &str, v: Vec<f64>| { println!("{label:<44}{:>8.1?}", v.iter().map(|x| x * k).collect::<Vec<_>>()); v };
    show("old, two homes", live.clone());
    let fake = show("old, phone offers an EMPTY 10 GB file", pay_per_day(&[beat(who[0], 5.28), beat(who[1], 1.89), beat(who[2], 10.0)], u64::MAX, E, &who));
    assert!(fake[2] > live[0], "the old rule pays an empty file more than the real node");

    let w = E / WINDOW - 1;
    let day = 5_566_587f64; // bytes of history a day
    let new = |days: f64, n: u64, idle: usize| {
        let total = (day * days) as u64;
        let win = Win { window: w, seed: "s".into(), total, calls: BTreeMap::new(), ops: (0..n).map(|i| {
            let o = who.get(i as usize).map(|s| s.to_string()).unwrap_or(format!("o{i:04}"));
            (o.clone(), [(o, 10_000_000_000)].into_iter().collect()) }).collect() };
        let held = total * COPIES.min(n) / n;
        let score = held as u128 * (1000 * COPIES / n.min(COPIES)).clamp(NEED_MIN, NEED_MAX) as u128 / 1000;
        let mut rows = vec![(win_key(w), serde_json::to_value(&win).unwrap())];
        for o in win.ops.keys().filter(|o| idle == 0 || *o != who[idle]) {
            rows.push((format!("{}{o}", pass_prefix(w)), serde_json::json!({ "owner": o, "held": held, "score": score as u64 })));
        }
        pay_per_day(&rows, E - WINDOW, E, &who)
    };
    for (n, d) in [(3, 1.0), (3, 30.0), (3, 180.0), (4, 1.0), (4, 30.0), (4, 180.0), (4, 365.0), (100, 365.0), (1000, 365.0)] {
        show(&format!("new, {n} holders, {d} days of history"), new(d, n, 0));
    }
    let off = show("new, 4 holders, 30 days, moto offline", new(30.0, 4, 3));
    assert_eq!(off[3], 0.0);
    let all = new(30.0, 4, 0);
    assert!((all[0] - all[2]).abs() < 0.01, "a phone and a home server earn the same for the same pieces");
}

#[test]
fn a_lost_phone_can_be_taken_off_and_strangers_stake_does_not_count() {
    let (n, a, _) = two();
    let by = |who: &str, k: u8, cap: u64, t: u64| {
        let mut e = proof(&a, W0 + 1, cap, t);
        if let LedgerEntry::StorageProof { signed_by, .. } = &mut e { *signed_by = who.into(); }
        n.send(&e, k, t)
    };
    let t = at(W0 + 1);
    assert!(by("ann", 2, 0, t).is_err(), "someone else");
    assert!(by("josh", 2, 0, t).is_err(), "wrong key");
    assert!(by("josh", 1, 5, t).is_err(), "the owner's key only takes it off");
    by("josh", 1, 0, t).unwrap();
    assert_eq!(enrolled(&n.c, &a), None);

    // Ann backs josh's own node: that neither qualifies it nor gets locked.
    n.c.store.state_set("role_stake:storage:josh:ann", &serde_json::to_vec(&serde_json::json!({ "node": "josh", "amount": MIN_STAKE })).unwrap()).unwrap();
    assert_eq!(stake(&n.c, "josh"), 0);

    // A join cannot carry a load of text for everybody to keep.
    let mut e = proof(&seat("ann", 12), W0 + 1, 1 << 30, t);
    if let LedgerEntry::StorageProof { path, .. } = &mut e { path.push("x".repeat(100)); }
    assert!(n.send(&e, 12, t).unwrap_err().to_string().contains("no proof"));
}
