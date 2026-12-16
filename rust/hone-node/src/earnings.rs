//! GET /api/account/:account/earnings — what an account was paid, split by machine and by
//! kind of work. Read-only: it sums the `txhist:` rows chain::index_tx_history already writes.
//!
//! A phone's clock seat is paid as "{owner}@{key}". The money goes to the owner but the row is
//! filed under the seat id, so /history (exact account only) misses it. Here both are read.

use std::collections::BTreeMap;

use hone_types::EPOCH_MS;
use serde::Deserialize;

use crate::store::Store;

const EPOCHS_PER_DAY: u64 = 86_400_000 / EPOCH_MS;
const WINDOWS: [(&str, u64); 3] = [("today", 1), ("7d", 7), ("30d", 30)];
const KINDS: [&str; 5] = ["clock", "storage", "inference", "sensors", "other"];
pub const MAX_DAYS: u64 = 30;

/// Income rows only: transfers, stakes, genesis and slashes are not earnings.
fn kind(role: &str) -> Option<usize> {
    Some(match role {
        "clock_reward" => 0,
        "storage_reward" => 1,
        "mine_reward" | "inference_fee" | "verifier_fee" | "verify_reward" => 2,
        "sensor_reward" => 3,
        "service_reward" => 4,
        _ => return None,
    })
}

#[derive(Deserialize)]
struct Row { entry: Paid }

#[derive(Deserialize)]
struct Paid {
    #[serde(default)] amount: u64,
    #[serde(default)] worker_amount: u64,
    #[serde(default)] verifier_payments: Vec<(String, u64)>,
}

impl Paid {
    fn to(&self, id: &str, role: &str) -> u64 {
        match role {
            "inference_fee" => self.worker_amount,
            "verifier_fee" => self.verifier_payments.iter().filter(|(a, _)| a == id).map(|(_, v)| v).sum(),
            _ => self.amount,
        }
    }
}

/// Hunits per window, per kind.
type Sums = [[u64; KINDS.len()]; WINDOWS.len()];

/// A window longer than the days asked for is null, never a partial sum.
fn sums_json(s: &Sums, days: u64) -> serde_json::Map<String, serde_json::Value> {
    WINDOWS.iter().zip(s).map(|((name, d), row)| {
        let v = if *d > days { serde_json::Value::Null } else {
            let by: BTreeMap<_, _> = KINDS.iter().zip(row).collect();
            serde_json::json!({ "total": row.iter().sum::<u64>(), "by_kind": by })
        };
        (name.to_string(), v)
    }).collect()
}

/// The account itself, then every device seat "{account}@{key}" that has history.
fn signing_names(store: &Store, account: &str) -> Vec<String> {
    let mut names = vec![account.to_owned()];
    let prefix = format!("txhist:{account}@");
    let mut from = prefix.clone();
    loop {
        let mut next = None;
        store.for_each_meta_from(&prefix, &from, |key, _| {
            next = key["txhist:".len()..].split(':').next().map(str::to_owned);
            false
        });
        let Some(id) = next else { return names };
        from = format!("txhist:{id};"); // ';' follows ':', so this skips the rest of this seat
        names.push(id);
    }
}

/// `now` is the chain's current epoch. Windows are rolling: "today" is the last 24 hours.
/// Amounts are the rewards as paid to the machine, before any share it gives its backers.
// ponytail: scans up to 30 days of rows per call (about 86,400 per clock); keep daily sums
// per seat if this route gets busy.
pub fn view(store: &Store, account: &str, now: u64, days: u64) -> serde_json::Value {
    let days = days.clamp(1, MAX_DAYS);
    let first = (now + 1).saturating_sub(days * EPOCHS_PER_DAY);
    let mut total: Sums = Default::default();
    let mut machines = Vec::new();
    for id in signing_names(store, account) {
        let prefix = format!("txhist:{id}:");
        let mut sums: Sums = Default::default();
        // Per kind: sensor pay is filed under the account too, and must not make a dead clock look alive.
        let mut last: BTreeMap<&str, u64> = BTreeMap::new();
        store.for_each_meta_from(&prefix, &format!("{prefix}{first:016x}"), |key, val| {
            let mut parts = key[prefix.len()..].split(':');
            let Some(epoch) = parts.next().and_then(|e| u64::from_str_radix(e, 16).ok()) else { return true };
            if epoch > now { return false; }
            let role = parts.next().unwrap_or("");
            let Some(k) = kind(role) else { return true };
            let Ok(row) = serde_json::from_slice::<Row>(val) else { return true };
            let paid = row.entry.to(&id, role);
            for (w, (_, d)) in WINDOWS.iter().enumerate() {
                if epoch + d * EPOCHS_PER_DAY > now {
                    sums[w][k] += paid;
                    total[w][k] += paid;
                }
            }
            last.insert(KINDS[k], epoch);
            true
        });
        if !last.is_empty() {
            let mut m = sums_json(&sums, days);
            m.insert("device_seat".into(), (id != account).into());
            m.insert("machine".into(), id.into());
            m.insert("last_paid_epoch".into(), serde_json::json!(last));
            machines.push(serde_json::Value::Object(m));
        }
    }
    serde_json::json!({
        "account": account, "days": days, "now_epoch": now, "epoch_ms": EPOCH_MS, "unit": "hunits",
        "totals": sums_json(&total, days), "machines": machines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::Chain;
    use hone_types::LedgerEntry;

    const NOW: u64 = 400_000; // past DEVICE_CLOCK_ACTIVATION_EPOCH

    fn chain() -> (Chain, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (Chain::new(store, "earn".into(), "hone-testnet".into()), dir)
    }

    fn clock(c: &Chain, node: &str, amount: u64, epoch: u64) {
        c.apply_entry(&LedgerEntry::ClockReward { node_id: node.into(), amount, epoch }).unwrap();
    }

    #[test]
    fn splits_by_machine_kind_and_window_and_includes_the_phone_seat() {
        assert!(NOW > hone_types::DEVICE_CLOCK_ACTIVATION_EPOCH);
        let (c, _d) = chain();
        let phone = format!("josh@{}", "a".repeat(64));
        let phone2 = format!("josh@{}", "b".repeat(64));
        clock(&c, "josh", 10, NOW);
        clock(&c, "josh", 20, NOW - EPOCHS_PER_DAY);          // just outside today
        clock(&c, "josh", 40, NOW - 7 * EPOCHS_PER_DAY);      // just outside 7d
        clock(&c, "josh", 80, NOW - 30 * EPOCHS_PER_DAY);     // outside everything
        clock(&c, &phone, 100, NOW - EPOCHS_PER_DAY + 1);     // oldest epoch still in today
        clock(&c, &phone2, 1_000, NOW - 1);
        clock(&c, "joshua", 5_000, NOW);                      // another account, same start
        c.apply_entry(&LedgerEntry::SensorReward { node_id: "josh".into(), amount: 3, epoch: NOW }).unwrap();
        c.apply_entry(&LedgerEntry::StorageReward { node_id: "josh".into(), amount: 5, epoch: NOW }).unwrap();

        let v = view(&c.store, "josh", NOW, 30);
        assert_eq!(v["totals"]["today"]["total"], 1_118);
        assert_eq!(v["totals"]["today"]["by_kind"]["clock"], 1_110);
        assert_eq!(v["totals"]["today"]["by_kind"]["sensors"], 3);
        assert_eq!(v["totals"]["today"]["by_kind"]["storage"], 5);
        assert_eq!(v["totals"]["7d"]["total"], 1_138);
        assert_eq!(v["totals"]["30d"]["total"], 1_178);
        let m = v["machines"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!((m[0]["machine"].as_str(), m[0]["device_seat"].as_bool()), (Some("josh"), Some(false)));
        assert_eq!((m[1]["machine"].as_str(), m[1]["today"]["total"].as_u64()), (Some(phone.as_str()), Some(100)));
        assert_eq!(m[2]["last_paid_epoch"], serde_json::json!({ "clock": NOW - 1 }));

        // Asking for fewer days never passes a part off as a whole.
        let v = view(&c.store, "josh", NOW, 7);
        assert_eq!(v["totals"]["7d"]["total"], 1_138);
        assert!(v["totals"]["30d"].is_null());
        assert_eq!(view(&c.store, "josh", NOW, 999)["days"], 30);
    }

    #[test]
    fn inference_pay_takes_only_this_accounts_share_and_transfers_are_not_income() {
        let (c, _d) = chain();
        let put = |role: &str, entry: serde_json::Value| {
            let row = serde_json::json!({ "epoch": NOW, "type": "X", "entry": entry });
            c.store.state_set(&format!("txhist:josh:{NOW:016x}:{role}:deadbeef"), row.to_string().as_bytes()).unwrap();
        };
        let pay = serde_json::to_value(LedgerEntry::InferenceJobPay {
            job_id: "j".into(), worker: "josh".into(), worker_amount: 70,
            verifier_payments: vec![("josh".into(), 4), ("shindevlin".into(), 9)],
            reviewer_payments: vec![], recycle_amount: 1, refund_amount: 2, dissenter_slashes: vec![], epoch: NOW,
        }).unwrap();
        put("inference_fee", pay.clone());
        put("verifier_fee", pay);
        put("recipient", serde_json::json!({ "amount": 999 }));
        put("role_stake", serde_json::json!({ "amount": 999 }));
        let v = view(&c.store, "josh", NOW, 1);
        assert_eq!(v["totals"]["today"]["total"], 74);
        assert_eq!(v["totals"]["today"]["by_kind"]["inference"], 74);
    }

    #[test]
    fn an_account_with_no_pay_is_all_zero() {
        let (c, _d) = chain();
        let v = view(&c.store, "nobody", 5, 30);
        assert_eq!(v["totals"]["30d"]["total"], 0);
        assert_eq!(v["machines"].as_array().unwrap().len(), 0);
    }
}
