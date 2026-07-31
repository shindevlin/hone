//! Deterministic, public-only reputation counter export and comparison.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::store::Store;

pub const FORMAT: &str = "hone-reputation-counters-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct EpochRange {
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct DeviceAttend {
    pub node: String,
    pub sealed: u64,
    pub epochs: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct EpochNodeSeal {
    pub epoch: u64,
    pub node: String,
    pub present: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CounterExport {
    pub format: String,
    pub epoch_range: EpochRange,
    pub device_attend: Vec<DeviceAttend>,
    pub epoch_node_seal: Vec<EpochNodeSeal>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ValueDelta<T> {
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    pub left: Option<T>,
    pub right: Option<T>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RawDelta {
    pub format: String,
    pub left_epoch_range: EpochRange,
    pub right_epoch_range: EpochRange,
    pub device_attend: Vec<ValueDelta<DeviceAttendValue>>,
    pub epoch_node_seal: Vec<ValueDelta<bool>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DeviceAttendValue {
    pub sealed: u64,
    pub epochs: u64,
}

#[derive(Deserialize)]
struct StoredAttend {
    sealed: u64,
    epochs: u64,
}

pub fn export(store: &Store, start: u64, end: u64) -> Result<CounterExport> {
    if start > end {
        bail!("start epoch must not exceed end epoch");
    }

    let mut attendance = Vec::new();
    let mut nodes = BTreeSet::new();
    for (key, raw) in store.state_scan_prefix("device_attend:") {
        let node = key.strip_prefix("device_attend:").unwrap_or_default();
        if node.is_empty() {
            bail!("empty node id in state key {key:?}");
        }
        let stored: StoredAttend = serde_json::from_slice(&raw)
            .with_context(|| format!("invalid attendance JSON for {node}"))?;
        nodes.insert(node.to_owned());
        attendance.push(DeviceAttend {
            node: node.to_owned(),
            sealed: stored.sealed,
            epochs: stored.epochs,
        });
    }

    // Include nodes that have a seal in-range even if attendance has not yet
    // accrued. The BTreeSet fixes node order independently of RocksDB order.
    for epoch in start..=end {
        let prefix = format!("epoch_node_seal:{epoch}:");
        for (key, _) in store.state_scan_prefix(&prefix) {
            let node = key.strip_prefix(&prefix).unwrap_or_default();
            if node.is_empty() {
                bail!("empty node id in state key {key:?}");
            }
            nodes.insert(node.to_owned());
        }
    }
    attendance.sort();

    let mut seals = Vec::new();
    for epoch in start..=end {
        for node in &nodes {
            seals.push(EpochNodeSeal {
                epoch,
                node: node.clone(),
                present: store
                    .state_get(&format!("epoch_node_seal:{epoch}:{node}"))
                    .is_some(),
            });
        }
    }

    Ok(CounterExport {
        format: FORMAT.to_owned(),
        epoch_range: EpochRange { start, end },
        device_attend: attendance,
        epoch_node_seal: seals,
    })
}

pub fn canonical_json<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn parse_export(bytes: &[u8]) -> Result<CounterExport> {
    let value: CounterExport = serde_json::from_slice(bytes).context("invalid export JSON")?;
    if value.format != FORMAT {
        bail!("unsupported export format {:?}", value.format);
    }
    if value.epoch_range.start > value.epoch_range.end {
        bail!("invalid export epoch range");
    }
    ensure_canonical_order(&value)?;
    Ok(value)
}

fn ensure_canonical_order(value: &CounterExport) -> Result<()> {
    if value.device_attend.windows(2).any(|w| w[0] >= w[1]) {
        bail!("device_attend is not strictly canonical-ordered");
    }
    if value.epoch_node_seal.windows(2).any(|w| w[0] >= w[1]) {
        bail!("epoch_node_seal is not strictly canonical-ordered");
    }
    Ok(())
}

pub fn compare(left: &CounterExport, right: &CounterExport) -> RawDelta {
    let left_attend: BTreeMap<_, _> = left
        .device_attend
        .iter()
        .map(|v| {
            (
                v.node.clone(),
                DeviceAttendValue {
                    sealed: v.sealed,
                    epochs: v.epochs,
                },
            )
        })
        .collect();
    let right_attend: BTreeMap<_, _> = right
        .device_attend
        .iter()
        .map(|v| {
            (
                v.node.clone(),
                DeviceAttendValue {
                    sealed: v.sealed,
                    epochs: v.epochs,
                },
            )
        })
        .collect();
    let attend_nodes: BTreeSet<_> = left_attend.keys().chain(right_attend.keys()).cloned().collect();
    let device_attend = attend_nodes
        .into_iter()
        .filter_map(|node| {
            let l = left_attend.get(&node).cloned();
            let r = right_attend.get(&node).cloned();
            (l != r).then_some(ValueDelta {
                node,
                epoch: None,
                left: l,
                right: r,
            })
        })
        .collect();

    let left_seals: BTreeMap<_, _> = left.epoch_node_seal.iter()
        .map(|v| ((v.epoch, v.node.clone()), v.present)).collect();
    let right_seals: BTreeMap<_, _> = right.epoch_node_seal.iter()
        .map(|v| ((v.epoch, v.node.clone()), v.present)).collect();
    let seal_keys: BTreeSet<_> = left_seals.keys().chain(right_seals.keys()).cloned().collect();
    let epoch_node_seal = seal_keys.into_iter().filter_map(|(epoch, node)| {
        let l = left_seals.get(&(epoch, node.clone())).copied();
        let r = right_seals.get(&(epoch, node.clone())).copied();
        (l != r).then_some(ValueDelta { node, epoch: Some(epoch), left: l, right: r })
    }).collect();

    RawDelta {
        format: "hone-reputation-counter-raw-delta-v1".to_owned(),
        left_epoch_range: left.epoch_range.clone(),
        right_epoch_range: right.epoch_range.clone(),
        device_attend,
        epoch_node_seal,
    }
}

pub fn parse_epoch(value: &str, label: &str) -> Result<u64> {
    value
        .parse()
        .map_err(|_| anyhow!("{label} must be an unsigned integer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(reverse: bool) -> CounterExport {
        let mut attendance = vec![
            DeviceAttend {
                node: "zeta".into(),
                sealed: 1,
                epochs: 2,
            },
            DeviceAttend {
                node: "alpha".into(),
                sealed: 2,
                epochs: 2,
            },
        ];
        let mut seals = vec![
            EpochNodeSeal { epoch: 8, node: "zeta".into(), present: false },
            EpochNodeSeal { epoch: 7, node: "alpha".into(), present: true },
            EpochNodeSeal { epoch: 8, node: "alpha".into(), present: true },
            EpochNodeSeal { epoch: 7, node: "zeta".into(), present: true },
        ];
        if !reverse {
            attendance.sort();
            seals.sort();
        }
        CounterExport {
            format: FORMAT.into(),
            epoch_range: EpochRange { start: 7, end: 8 },
            device_attend: attendance,
            epoch_node_seal: seals,
        }
    }

    #[test]
    fn wire_format_is_locked() {
        let got = String::from_utf8(canonical_json(&fixture(false)).unwrap()).unwrap();
        assert_eq!(got, concat!(
            "{\n  \"format\": \"hone-reputation-counters-v1\",\n  \"epoch_range\": {\n    \"start\": 7,\n    \"end\": 8\n  },\n",
            "  \"device_attend\": [\n    {\n      \"node\": \"alpha\",\n      \"sealed\": 2,\n      \"epochs\": 2\n    },\n",
            "    {\n      \"node\": \"zeta\",\n      \"sealed\": 1,\n      \"epochs\": 2\n    }\n  ],\n",
            "  \"epoch_node_seal\": [\n    {\n      \"epoch\": 7,\n      \"node\": \"alpha\",\n      \"present\": true\n    },\n",
            "    {\n      \"epoch\": 7,\n      \"node\": \"zeta\",\n      \"present\": true\n    },\n",
            "    {\n      \"epoch\": 8,\n      \"node\": \"alpha\",\n      \"present\": true\n    },\n",
            "    {\n      \"epoch\": 8,\n      \"node\": \"zeta\",\n      \"present\": false\n    }\n  ]\n}\n"
        ));
    }

    #[test]
    fn parser_rejects_noncanonical_or_duplicate_records() {
        let bytes = canonical_json(&fixture(true)).unwrap();
        assert!(parse_export(&bytes).unwrap_err().to_string().contains("canonical-ordered"));
    }

    #[test]
    fn comparator_emits_only_raw_deltas_in_stable_order() {
        let left = fixture(false);
        let mut right = fixture(false);
        right.device_attend[0].sealed = 1;
        right.epoch_node_seal[3].present = true;
        let raw = canonical_json(&compare(&left, &right)).unwrap();
        let text = String::from_utf8(raw).unwrap();
        assert!(text.contains("hone-reputation-counter-raw-delta-v1"));
        assert!(text.contains("\"node\": \"alpha\""));
        assert!(text.contains("\"node\": \"zeta\""));
        assert!(!text.contains("verdict"));
        assert!(!text.contains("pass"));
        assert!(!text.contains("fail"));
    }

    #[test]
    fn identical_exports_have_empty_delta_arrays() {
        let export = fixture(false);
        let delta = compare(&export, &export);
        assert!(delta.device_attend.is_empty());
        assert!(delta.epoch_node_seal.is_empty());
    }
}
