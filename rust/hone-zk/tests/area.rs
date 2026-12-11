use hone_zk::*;
use serde_json::json;

const SAN_SALVADOR: (i64, i64) = (13_692_940, -89_218_190);

fn reading() -> serde_json::Value {
    json!({"t": 1796960000, "observed_at": 1796960000, "device": "!a35c39e0", "value": 21.5, "kind": "temp"})
}

#[test]
fn proves_and_verifies_in_default_cell() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    assert!(area.contains(lat, lon));
    assert_eq!(area.lat_hi - area.lat_lo + 1, DEFAULT_CELL_E6);
    let (p, o) = prove(lat, lon, &area, b"ctx").unwrap();
    verify(&p, b"ctx").unwrap();
    check_opening(&p, &o).unwrap();
    // Small enough to carry in a batch body.
    assert!(hex::decode(&p.proof).unwrap().len() < 800, "proof {} bytes", p.proof.len() / 2);
}

#[test]
fn refuses_point_outside_area() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    assert_eq!(prove(area.lat_hi + 1, lon, &area, b"c").unwrap_err(), ZkError::OutOfArea);
    assert_eq!(prove(lat, area.lon_lo - 1, &area, b"c").unwrap_err(), ZkError::OutOfArea);
}

#[test]
fn edges_of_the_area_are_inside() {
    let area = Area::grid_cell(0, 0, DEFAULT_CELL_E6).unwrap();
    for (la, lo) in [(area.lat_lo, area.lon_lo), (area.lat_hi, area.lon_hi), (area.lat_lo, area.lon_hi)] {
        let (p, _) = prove(la, lo, &area, b"e").unwrap();
        verify(&p, b"e").unwrap();
    }
}

#[test]
fn world_edges() {
    for (lat, lon) in [(-90_000_000, -180_000_000), (90_000_000, 179_999_999), (-33_868_820, 151_209_290)] {
        let a = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
        let (p, _) = prove(lat, lon, &a, b"w").unwrap();
        verify(&p, b"w").unwrap();
    }
}

#[test]
fn proof_does_not_move_to_another_area() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (mut p, _) = prove(lat, lon, &area, b"c").unwrap();
    // Claim the neighbouring cell instead.
    p.area.lat_lo += DEFAULT_CELL_E6;
    p.area.lat_hi += DEFAULT_CELL_E6;
    assert_eq!(verify(&p, b"c").unwrap_err(), ZkError::Invalid);
}

#[test]
fn proof_does_not_widen_or_shrink() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (p, _) = prove(lat, lon, &area, b"c").unwrap();
    let mut wider = p.clone();
    wider.area.lat_lo -= 5_000;
    assert!(verify(&wider, b"c").is_err());
    let mut narrower = p.clone();
    narrower.area.lon_hi -= 1;
    assert!(verify(&narrower, b"c").is_err());
}

#[test]
fn proof_is_bound_to_its_context() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (p, _) = prove(lat, lon, &area, b"reading-1").unwrap();
    assert_eq!(verify(&p, b"reading-2").unwrap_err(), ZkError::Invalid);
}

#[test]
fn swapped_or_foreign_commitments_fail() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (p1, _) = prove(lat, lon, &area, b"c").unwrap();
    let (p2, _) = prove(lat + 10, lon + 10, &area, b"c").unwrap();
    let mut mix = p1.clone();
    mix.c_lat = p2.c_lat.clone();
    assert!(verify(&mix, b"c").is_err());
    let mut swapped = p1.clone();
    std::mem::swap(&mut swapped.c_lat, &mut swapped.c_lon);
    assert!(verify(&swapped, b"c").is_err());
}

#[test]
fn commitments_hide_the_spot() {
    // Same spot twice gives different commitments (random blinding), so equal
    // positions cannot be linked by comparing proofs.
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (a, _) = prove(lat, lon, &area, b"c").unwrap();
    let (b, _) = prove(lat, lon, &area, b"c").unwrap();
    assert_ne!(a.c_lat, b.c_lat);
    assert_ne!(a.c_lon, b.c_lon);
    assert_ne!(a.proof, b.proof);
}

#[test]
fn wrong_opening_is_rejected() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (p, mut o) = prove(lat, lon, &area, b"c").unwrap();
    o.lat_e6 += 1;
    assert_eq!(check_opening(&p, &o).unwrap_err(), ZkError::Invalid);
}

#[test]
fn tiny_or_bad_areas_are_refused() {
    let (lat, lon) = SAN_SALVADOR;
    let tiny = Area { lat_lo: lat - 10, lat_hi: lat + 10, lon_lo: lon - 10, lon_hi: lon + 10 };
    assert!(matches!(prove(lat, lon, &tiny, b"c"), Err(ZkError::BadArea(_))));
    let upside = Area { lat_lo: lat + 5_000, lat_hi: lat - 5_000, lon_lo: lon - 5_000, lon_hi: lon + 5_000 };
    assert!(matches!(prove(lat, lon, &upside, b"c"), Err(ZkError::BadArea(_))));
    assert!(Area::grid_cell(lat, lon, 10).is_err());
    assert!(Area::grid_cell(91_000_000, 0, DEFAULT_CELL_E6).is_err());
}

#[test]
fn verifier_rejects_tiny_area_even_if_proof_is_sent() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (mut p, _) = prove(lat, lon, &area, b"c").unwrap();
    p.area = Area { lat_lo: lat, lat_hi: lat, lon_lo: lon, lon_hi: lon };
    assert!(matches!(verify(&p, b"c"), Err(ZkError::BadArea(_))));
}

#[test]
fn clearing_point_box_works() {
    // A clearing point's own box (not a grid cell), 0.02 x 0.03 deg.
    let (lat, lon) = SAN_SALVADOR;
    let area = Area { lat_lo: lat - 10_000, lat_hi: lat + 9_999, lon_lo: lon - 15_000, lon_hi: lon + 14_999 };
    let (p, _) = prove(lat + 9_999, lon - 15_000, &area, b"cp").unwrap();
    verify(&p, b"cp").unwrap();
    assert_eq!(area.centre(), (lat - 1, lon - 1));
}

#[test]
fn reading_roundtrip_and_tamper() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let mut r = reading();
    let o = attach_to_reading("josh/nebra-gps", &mut r, lat, lon, &area).unwrap();
    assert_eq!(verify_reading("josh/nebra-gps", &r).unwrap(), Some(area));
    // Opening never rides in the reading.
    assert!(!r.to_string().contains(&o.r_lat));
    // Change the value: proof no longer fits.
    let mut bad = r.clone();
    bad["value"] = json!(99.0);
    assert!(verify_reading("josh/nebra-gps", &bad).is_err());
    // Claim it for another sensor: fails.
    assert!(verify_reading("someone/else", &r).is_err());
    // Key order does not matter.
    let reordered: serde_json::Value = serde_json::from_str(&canonical_json(&r)).unwrap();
    assert!(verify_reading("josh/nebra-gps", &reordered).is_ok());
    // No proof: Ok(None).
    assert_eq!(verify_reading("josh/nebra-gps", &reading()).unwrap(), None);
}

#[test]
fn garbage_is_rejected_not_panicking() {
    let (lat, lon) = SAN_SALVADOR;
    let area = Area::grid_cell(lat, lon, DEFAULT_CELL_E6).unwrap();
    let (p, _) = prove(lat, lon, &area, b"c").unwrap();
    let mut a = p.clone();
    a.proof = "00".repeat(10);
    assert!(verify(&a, b"c").is_err());
    let mut b = p.clone();
    b.c_lat = "zz".into();
    assert!(verify(&b, b"c").is_err());
    let mut c = p.clone();
    c.v = "hone-area-proof/0".into();
    assert_eq!(verify(&c, b"c").unwrap_err(), ZkError::Unsupported);
    let mut d = p.clone();
    let mut bytes = hex::decode(&d.proof).unwrap();
    bytes[40] ^= 1;
    d.proof = hex::encode(bytes);
    assert!(verify(&d, b"c").is_err());
}

#[test]
fn grid_ids_are_stable() {
    let a = Area::grid_cell(13_692_940, -89_218_190, DEFAULT_CELL_E6).unwrap();
    assert_eq!(a.grid_id(DEFAULT_CELL_E6), "g10000:10369:9078");
    assert_eq!(a.lat_lo, 13_690_000);
    assert_eq!(a.lon_lo, -89_220_000);
}
