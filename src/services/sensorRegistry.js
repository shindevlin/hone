"use strict";

/**
 * BTCPC Sensor Registry — v2.15-alpha
 * Shin Devlin
 *
 * In-memory registry of IoT sensor devices that report environmental
 * data to the BTCPC chain. A sensor is essentially an oracle feed
 * where readings come from a physical device instead of an API.
 *
 * Median consensus for epoch finalization delegates to oracleFeeds._median()
 * so the math stays in one place.
 *
 * Sensor ID format: "<owner>/<device-name>"
 *   - same slug rules as serviceRegistry and oracleFeeds
 *
 * Pay-for-delivery rule (same as storage): sensors are never slashed for
 * going offline. A sensor that stops reporting just stops earning. Its
 * reputation dips over time if it is chronically flaky, but its on-chain
 * balance is untouched. See feedback_storage_no_slash.md.
 *
 * Sensor states:
 *   active  — registered and sending readings recently
 *   idle    — no readings for >= IDLE_EPOCH_THRESHOLD epochs
 *   retired — removed from active lifecycle by owner
 */

var oracle = require('./oracleFeeds');
var stateStore = require('../chain/stateStore');
var normalizeHardwareIdentity = require('./hardwareIdentity').normalizeHardwareIdentity;
var hardwareClaims = require('./hardwareClaims');

// sensor_id → sensor record
var sensors = new Map();
// hardware_hash → sensor_id (active lifecycle only)
var sensorsByHardwareHash = new Map();

// "<sensor_id>|<epoch>" → array of reading records
var readingsByEpoch = new Map();

// "<sensor_id>|<epoch>" → finalized consensus record
var finalizedReadings = new Map();

// sensor_id → stats accumulator
var sensorStats = new Map();

// Fraud prevention: per-sensor rolling history of last 10 values
var readingHistory = new Map(); // sensorId → array of last 10 numeric values

// Fraud prevention: rate-limit tracking — last epoch a sensor submitted
var lastEpochBySensor = new Map(); // sensorId → epoch number

// Multi-gateway witnessing: sensorId+"|"+epoch → Set of gateway_ids that already submitted
// Different gateways witnessing the same reading is intentional and strengthens the data point.
// Same gateway submitting twice for the same epoch is still blocked as spam.
var witnessedByGateway = new Map(); // sensorId+"|"+epoch → Set<gatewayId>

// Sensor divergence strikes: sensorId → { strikes, window_start_epoch }
var divergenceStrikes = new Map();
var DIVERGENCE_WINDOW_EPOCHS = 2880;  // 24h at 30s epochs
var DIVERGENCE_STRIKE_THRESHOLD = 5;
var GEO_CORROBORATION_RADIUS_KM = 0.1; // 100m
var GEO_CORROBORATION_TOLERANCE = 0.10; // 10%
var GEO_MIN_CORROBORATORS = 2;

var SLUG_PATTERN = /^[a-z0-9][a-z0-9-]{0,62}$/;
var VALID_TYPES = [
  // environmental
  "temperature", "humidity", "air_quality", "soil", "noise", "light", "pressure",
  // location / positioning
  "gps", "gps-location", "uwb_position", "uwb_range",
  // motion / IMU (phone sensors)
  "accelerometer", "linear-acceleration", "gravity",
  "gyroscope", "gyroscope-raw",
  "orientation", "orientation-game", "orientation-geo",
  "magnetometer", "magnetometer-raw",
  "barometer",
  "proximity", "heading", "hinge-angle",
  // activity / biometrics
  "motion", "stationary", "steps", "step-detector", "heart-rate",
  // power / infrastructure
  "power", "battery",
  // other
  "rf-scanner", "custom",
  // bird listeners and other event-only devices
  "event"
];

// Sensor location: an H3 cell (15 lowercase hex chars) plus where it came from.
// Off-chain registry field; not part of consensus.
var LOC_SOURCES = ["gps", "phone", "fixed", "gnss"];
var H3_CELL_PATTERN = /^[0-9a-f]{15}$/;
var METADATA_MAX_BYTES = 512;

function _normalizeLocation(loc, epoch) {
  if (!loc || typeof loc !== "object") throw new Error("spec.location must be an object");
  if (typeof loc.cell !== "string" || !H3_CELL_PATTERN.test(loc.cell)) {
    throw new Error("spec.location.cell must be an H3 index (15 lowercase hex chars)");
  }
  if (LOC_SOURCES.indexOf(loc.loc_src) < 0) {
    throw new Error("spec.location.loc_src must be one of: " + LOC_SOURCES.join(", "));
  }
  return { cell: loc.cell, loc_src: loc.loc_src, updated_epoch: epoch || 0 };
}

function _normalizeMetadata(meta) {
  if (!meta || typeof meta !== "object" || Array.isArray(meta)) {
    throw new Error("spec.metadata must be an object");
  }
  if (Buffer.byteLength(JSON.stringify(meta), "utf8") > METADATA_MAX_BYTES) {
    throw new Error("spec.metadata exceeds " + METADATA_MAX_BYTES + " bytes");
  }
  return meta;
}

// Number of epochs of silence before a sensor transitions to "idle"
var IDLE_EPOCH_THRESHOLD = 100;

function _readingsKey(sensorId, epoch) {
  return sensorId + "|" + epoch;
}

function _clearSensorState(sensorId) {
  var existing = sensors.get(sensorId);
  var prefix = sensorId + "|";

  for (var key of Array.from(readingsByEpoch.keys())) {
    if (key.indexOf(prefix) === 0) readingsByEpoch.delete(key);
  }
  for (var key2 of Array.from(finalizedReadings.keys())) {
    if (key2.indexOf(prefix) === 0) finalizedReadings.delete(key2);
  }
  for (var key3 of Array.from(witnessedByGateway.keys())) {
    if (key3.indexOf(prefix) === 0) witnessedByGateway.delete(key3);
  }

  sensors.delete(sensorId);
  if (existing && existing.hardware_hash) {
    var mapped = sensorsByHardwareHash.get(existing.hardware_hash);
    if (mapped === sensorId) {
      sensorsByHardwareHash.delete(existing.hardware_hash);
    }
  }
  sensorStats.delete(sensorId);
  readingHistory.delete(sensorId);
  lastEpochBySensor.delete(sensorId);
  divergenceStrikes.delete(sensorId);
}

function _assertHardwareClaimUsable(record, label) {
  if (!record || !record.hardware_hash) return;
  var claim = hardwareClaims.getHardwareClaim(record.hardware_hash);
  if (!claim) return;
  if (claim.status === "revoked" || claim.status === "bad_actor") {
    throw new Error(label + " hardware hash is " + claim.status + " and cannot be used");
  }
}

function parseSensorId(sensorId) {
  if (typeof sensorId !== "string") {
    return { ok: false, error: "sensor_id must be a string" };
  }
  var parts = sensorId.split("/");
  if (parts.length !== 2) {
    return { ok: false, error: "sensor_id must be <owner>/<device-name>" };
  }
  if (!SLUG_PATTERN.test(parts[0])) return { ok: false, error: "invalid owner name" };
  if (!SLUG_PATTERN.test(parts[1])) return { ok: false, error: "invalid device name" };
  return { ok: true, owner: parts[0], name: parts[1] };
}

/**
 * Register a new IoT sensor. Can also update an existing sensor's spec
 * (owner cannot change on update).
 * If the previous sensor was retired, re-registration starts a fresh
 * lifecycle and clears its buffered history so retired records do not
 * linger as zombie state.
 *
 * @param {string} owner — BTCPC account that owns this sensor
 * @param {string} sensorId — "<owner>/<device-name>"
 * @param {object} spec
 * @param {string} spec.type — one of VALID_TYPES
 * @param {string} spec.unit — e.g., "celsius", "pct", "ppm", "degrees"
 * @param {number} spec.decimals — decimal precision (0-10)
 * @param {string} spec.region — geographic region identifier
 * @param {string} [spec.lora_gateway] — gateway_id relaying this sensor
 * @param {string} [spec.hardware_model] — e.g., "raspberry-pi-4", "esp32", "helium-miner"
 * @param {string} [spec.firmware_version] — semver string
 * @param {object} [options]
 * @param {number} [options.epoch] — current epoch
 */
function registerSensor(owner, sensorId, spec, options) {
  options = options || {};
  if (!owner) throw new Error("owner required");

  var parsed = parseSensorId(sensorId);
  if (!parsed.ok) throw new Error("invalid sensor_id: " + parsed.error);
  if (parsed.owner !== owner) {
    throw new Error("sensor_id owner prefix must match the registering account");
  }
  if (!spec || typeof spec !== "object") throw new Error("spec required");

  if (VALID_TYPES.indexOf(spec.type) < 0) {
    throw new Error("spec.type must be one of: " + VALID_TYPES.join(", "));
  }
  if (typeof spec.unit !== "string" || spec.unit.length === 0) {
    throw new Error("spec.unit required");
  }
  var decimals = parseInt(spec.decimals, 10);
  if (!Number.isFinite(decimals) || decimals < 0 || decimals > 10) {
    throw new Error("spec.decimals must be 0-10");
  }
  if (typeof spec.region !== "string" || spec.region.length === 0) {
    throw new Error("spec.region required");
  }
  var epoch = options.epoch || 0;
  // Validate before any side effects (hardware claim below).
  var location = spec.location !== undefined && spec.location !== null
    ? _normalizeLocation(spec.location, epoch) : undefined;
  var metadata = spec.metadata !== undefined && spec.metadata !== null
    ? _normalizeMetadata(spec.metadata) : undefined;

  var hardware = normalizeHardwareIdentity(spec, sensorId, "sensor_id");
  var existing = sensors.get(sensorId);
  var record;
  var takeover = spec.hardware_takeover || null;
  var postingKey = "";
  try {
    var acct = stateStore.getAccount(owner);
    postingKey = acct && acct.public_keys && acct.public_keys.posting ? String(acct.public_keys.posting) : "";
  } catch (_) {}

  var hardwareClaim = hardwareClaims.claimHardware(owner, hardware.hardware_hash, {
    posting_key: postingKey,
    hardware_id_kind: hardware.hardware_id_kind,
    hardware_id: hardware.hardware_id,
    takeover: takeover,
    epoch: epoch,
  });

  if (hardware.hardware_hash) {
    var mappedSensorId = sensorsByHardwareHash.get(hardware.hardware_hash);
    if (mappedSensorId && mappedSensorId !== sensorId) {
      var mappedSensor = sensors.get(mappedSensorId);
      if (mappedSensor && mappedSensor.status !== "retired" && !takeover) {
        throw new Error("hardware_hash already registered to active sensor " + mappedSensorId);
      }
      if (!mappedSensor) {
        sensorsByHardwareHash.delete(hardware.hardware_hash);
      }
    }
  }

  if (existing) {
    if (existing.owner !== owner) {
      throw new Error("only the original owner can update this sensor");
    }
    if (existing.status === "retired") {
      _clearSensorState(sensorId);
      existing = null;
    } else if (existing.hardware_hash && existing.hardware_hash !== hardware.hardware_hash) {
      var oldMappedSensor = sensorsByHardwareHash.get(existing.hardware_hash);
      if (oldMappedSensor === sensorId) {
        sensorsByHardwareHash.delete(existing.hardware_hash);
      }
    }
  }

  if (existing && existing.hardware_hash) {
    _assertHardwareClaimUsable(existing, "sensor");
  }

  if (existing) {
    record = existing;
    record.type = spec.type;
    record.unit = spec.unit;
    record.decimals = decimals;
    record.region = spec.region;
    record.lora_gateway = spec.lora_gateway || record.lora_gateway || null;
    record.hardware_model = spec.hardware_model || record.hardware_model || null;
    record.firmware_version = spec.firmware_version || record.firmware_version || null;
    record.device_name = spec.device_name || record.device_name || null;
    if (location) record.location = location;
    if (metadata) record.metadata = metadata;
    record.allow_precise_location = spec.allow_precise_location === true ? true : (record.allow_precise_location || false);
    record.hardware_hash = hardware.hardware_hash || record.hardware_hash || null;
    record.hardware_id_kind = hardware.hardware_id_kind || record.hardware_id_kind || null;
    record.hardware_id = hardware.hardware_id || record.hardware_id || null;
    record.posting_key_hash = hardwareClaim.posting_key_hash || record.posting_key_hash || null;
    record.hardware_owner = hardwareClaim.owner || record.hardware_owner || owner;
    record.hardware_takeover_token = hardwareClaim.takeover_token || null;
    record.hardware_takeover_usd = hardwareClaim.takeover_usd || null;
    record.hardware_takeover_tx_hash = hardwareClaim.takeover_tx_hash || null;
    record.last_updated_epoch = epoch;
    record.status = "active";
  } else {
    record = {
      sensor_id: sensorId,
      owner: owner,
      type: spec.type,
      unit: spec.unit,
      decimals: decimals,
      region: spec.region,
      lora_gateway: spec.lora_gateway || null,
      hardware_model: spec.hardware_model || null,
      firmware_version: spec.firmware_version || null,
      device_name: spec.device_name || null,
      location: location || null,
      metadata: metadata || null,
      allow_precise_location: spec.allow_precise_location === true,
      hardware_hash: hardware.hardware_hash || null,
      hardware_id_kind: hardware.hardware_id_kind || null,
      hardware_id: hardware.hardware_id || null,
      posting_key_hash: hardwareClaim.posting_key_hash || null,
      hardware_owner: hardwareClaim.owner || owner,
      hardware_takeover_token: hardwareClaim.takeover_token || null,
      hardware_takeover_usd: hardwareClaim.takeover_usd || null,
      hardware_takeover_tx_hash: hardwareClaim.takeover_tx_hash || null,
      status: "active",
      created_epoch: epoch,
      last_updated_epoch: epoch,
      last_reading_epoch: null,
      total_readings: 0,
      total_epochs_active: 0,
      total_outliers: 0,
    };
    // Initialize stats accumulator
    sensorStats.set(sensorId, {
      total_readings: 0,
      epochs_with_readings: new Set(),
      total_outliers: 0,
      last_reading_epoch: null,
      outlier_epochs: new Set(),
    });
  }

  sensors.set(sensorId, record);
  if (record.hardware_hash) {
    sensorsByHardwareHash.set(record.hardware_hash, sensorId);
  }
  return record;
}

/**
 * Retire a sensor from the active lifecycle. Only the current owner can
 * retire. The retired record blocks readings until the owner re-registers
 * the same sensor_id, at which point the registry starts a fresh lifecycle
 * with clean buffered state.
 * Sets both status = "retired" and retired = true (explicit flag for
 * getDeviceStatus() in stateStore to detect without Map lookup of status).
 */
function retireSensor(owner, sensorId, epoch) {
  var record = sensors.get(sensorId);
  if (!record) throw new Error("sensor not found");
  if (record.owner !== owner) {
    throw new Error("only the owner can retire this sensor");
  }
  if (record.status === "retired") return record;
  if (record.hardware_hash) {
    var mapped = sensorsByHardwareHash.get(record.hardware_hash);
    if (mapped === sensorId) sensorsByHardwareHash.delete(record.hardware_hash);
  }
  record.status = "retired";
  record.retired = true;
  record.retired_epoch = epoch || 0;
  sensors.set(sensorId, record);
  return record;
}

/**
 * Submit a sensor reading for an epoch.
 *
 * @param {string} sensorId
 * @param {number} value — the measurement value
 * @param {object} metadata — { latitude, longitude, altitude, battery_pct, signal_strength_dbm, gateway_id }
 * @param {number} epoch
 */
function submitReading(sensorId, value, metadata, epoch) {
  var record = sensors.get(sensorId);
  if (!record) throw new Error("sensor not found");
  if (record.status === "retired") {
    throw new Error("cannot submit reading for a retired sensor");
  }
  _assertHardwareClaimUsable(record, "sensor");

  var numeric = Number(value);
  if (!Number.isFinite(numeric)) {
    throw new Error("reading value must be a finite number");
  }

  var ep = epoch || 0;
  var meta = metadata || {};

  // Identify the submitting gateway (or "direct" if no gateway)
  var gatewayId = (meta.gateway_id && String(meta.gateway_id)) ||
                  (meta.relay_account && String(meta.relay_account)) ||
                  "direct";

  // ── Multi-gateway witnessing ───────────────────────────────────────────────
  // Different gateways independently receiving the same Flipper broadcast each
  // add evidence. Block only the same gateway submitting twice in one epoch.
  var witnessKey = sensorId + "|" + ep;
  var witnesses = witnessedByGateway.get(witnessKey) || new Set();

  if (witnesses.has(gatewayId)) {
    throw new Error("duplicate reading: " + gatewayId + " already witnessed sensor " + sensorId + " in epoch " + ep);
  }

  var key = _readingsKey(sensorId, ep);
  var readings = readingsByEpoch.get(key) || [];

  // If a primary reading already exists for this epoch, fold this in as a witness
  if (readings.length > 0) {
    var primary = readings[0];
    if (!primary.witnesses) {
      // Bootstrap the witnesses array from the primary reading's own gateway
      var firstGateway = (primary.metadata && (primary.metadata.gateway_id || primary.metadata.relay_account)) || "direct";
      primary.witnesses = [{
        gateway_id: firstGateway,
        relay_account: primary.metadata && primary.metadata.relay_account,
        value: primary.value,
        submitted_at: primary.submitted_at,
      }];
    }
    primary.witnesses.push({
      gateway_id: gatewayId,
      relay_account: meta.relay_account || null,
      value: numeric,
      submitted_at: Date.now(),
    });
    primary.witness_count = primary.witnesses.length;
    // Recompute median across all witnessed values — more witnesses = more robust value
    var wValues = primary.witnesses.map(function(w) { return w.value; }).sort(function(a, b) { return a - b; });
    var mid = Math.floor(wValues.length / 2);
    primary.witnessed_median = wValues.length % 2 === 0
      ? (wValues[mid - 1] + wValues[mid]) / 2
      : wValues[mid];
    // Trust weight scales up with independent witnesses (capped at 2.0)
    primary.trust_weight = Math.min(2.0, (primary.trust_weight || 1) + 0.25);

    witnesses.add(gatewayId);
    witnessedByGateway.set(witnessKey, witnesses);
    readingsByEpoch.set(key, readings);
    return primary; // return updated reading, not a new one
  }

  // ── First submission for this epoch — create the primary reading ──────────

  // Rate-limit tracking (still useful for lifecycle state detection)
  lastEpochBySensor.set(sensorId, ep);

  // ── Fraud prevention: outlier detection (3-sigma on rolling window) ──
  var history = readingHistory.get(sensorId) || [];
  var outlier = false;
  if (history.length >= 3) {
    var sum = 0;
    for (var h = 0; h < history.length; h++) sum += history[h];
    var mean = sum / history.length;
    var sqSum = 0;
    for (var h2 = 0; h2 < history.length; h2++) sqSum += (history[h2] - mean) * (history[h2] - mean);
    var stddev = Math.sqrt(sqSum / history.length);
    if (stddev > 0 && Math.abs(numeric - mean) > 3 * stddev) {
      outlier = true;
    }
  }
  // Update rolling buffer (keep last 10)
  history.push(numeric);
  if (history.length > 10) history.shift();
  readingHistory.set(sensorId, history);

  // ── Fraud prevention: gateway attestation + signature verification ──
  var gatewayVerified = false;
  var gatewaySigValid = false;
  var trustWeight = 1;
  if (meta.gateway_id) {
    if (record.lora_gateway && meta.gateway_id === record.lora_gateway) {
      gatewayVerified = true;
    }
    // Phase alpha: verify gateway signature if provided.
    if (meta.gateway_sig) {
      try {
        var gatewayReg = require("./loraGatewayRegistry");
        var gwRecord = gatewayReg.getGateway(meta.gateway_id);
        if (gwRecord && gwRecord.public_key) {
          gatewaySigValid = gatewayReg.verifyGatewaySignature(meta.gateway_id, {
            sensor_id: sensorId, epoch: ep, value: numeric, nonce: meta.nonce || ""
          }, meta.gateway_sig);
          if (!gatewaySigValid) {
            trustWeight = 0.25;
            console.warn("[BTCPC Sensor] Bad gateway sig from " + meta.gateway_id +
              " for sensor " + sensorId + " epoch " + ep);
          }
        } else if (gwRecord) {
          gatewaySigValid = gatewayVerified; // no key registered, trust by ID
        }
      } catch (_) { /* non-fatal */ }
    }
  } else {
    trustWeight = 0.5;
  }

  var reading = {
    sensor_id: sensorId,
    epoch: ep,
    value: numeric,
    metadata: meta,
    submitted_at: Date.now(),
    outlier: outlier,
    gateway_verified: gatewayVerified,
    gateway_sig_valid: gatewaySigValid,
    trust_weight: trustWeight,
    witness_count: 1,
    witnesses: null, // populated lazily when a second witness arrives
    witnessed_median: numeric,
    confirmation_status: "pending",
  };

  witnesses.add(gatewayId);
  witnessedByGateway.set(witnessKey, witnesses);

  readings.push(reading);
  readingsByEpoch.set(key, readings);

  // Detect lifecycle state before updating last_reading_epoch so we can log recovery.
  var dormantThreshold = stateStore.DORMANT_THRESHOLD || 5760;
  var claimableThreshold = stateStore.CLAIMABLE_THRESHOLD || 201600;
  var prevLifecycle = null;
  if (record.last_reading_epoch !== null && record.last_reading_epoch !== undefined) {
    var prevGap = ep - record.last_reading_epoch;
    if (prevGap >= claimableThreshold) prevLifecycle = "claimable";
    else if (prevGap >= dormantThreshold) prevLifecycle = "dormant";
  }

  // Update sensor record
  record.total_readings = (record.total_readings || 0) + 1;
  record.last_reading_epoch = ep;

  // Auto-recover to active from any non-active, non-retired state.
  if (record.status !== "active" && record.status !== "retired") {
    console.log("[BTCPC Sensor] Auto-recovered " + sensorId +
      " from '" + record.status + "' to 'active' at epoch " + ep);
    record.status = "active";
  } else if (prevLifecycle) {
    // Record was stored as active but epoch-gap said otherwise — recover and log.
    console.log("[BTCPC Sensor] Auto-recovered " + sensorId +
      " from lifecycle state '" + prevLifecycle + "' to 'active' at epoch " + ep);
    record.status = "active";
  }

  sensors.set(sensorId, record);

  // Update stats accumulator
  var stats = sensorStats.get(sensorId);
  if (stats) {
    stats.total_readings += 1;
    stats.epochs_with_readings.add(ep);
    stats.last_reading_epoch = ep;
  }

  return reading;
}

/**
 * Finalize epoch readings for a sensor — compute median consensus across
 * all readings from sensors in the same region+type for this epoch,
 * flag outliers using oracleFeeds._median().
 *
 * Returns the finalized consensus record or throws if no readings exist.
 */
function finalizeEpochReadings(sensorId, epoch) {
  var record = sensors.get(sensorId);
  if (!record) throw new Error("sensor not found");

  var ep = epoch || 0;
  var key = _readingsKey(sensorId, ep);

  // Idempotent
  if (finalizedReadings.has(key)) {
    return finalizedReadings.get(key);
  }

  var readings = readingsByEpoch.get(key) || [];
  if (readings.length === 0) {
    throw new Error("no readings for sensor " + sensorId + " in epoch " + ep);
  }

  // Gather all readings from same region+type for this epoch (cross-sensor consensus)
  // Phase beta: also collect peer sensor locations for geographic corroboration.
  var regionValues = [];
  var peerSensorData = []; // { sensor_id, value, lat, lon }
  for (var entry of sensors) {
    var s = entry[1];
    if (s.type !== record.type || s.region !== record.region) continue;
    var peerKey = _readingsKey(s.sensor_id, ep);
    var peerReadings = readingsByEpoch.get(peerKey) || [];
    for (var i = 0; i < peerReadings.length; i++) {
      regionValues.push(peerReadings[i].value);
      var pMeta = peerReadings[i].metadata || {};
      peerSensorData.push({
        sensor_id: s.sensor_id,
        value: peerReadings[i].value,
        lat: Number(pMeta.latitude) || null,
        lon: Number(pMeta.longitude) || null
      });
    }
  }

  var median = oracle._median(regionValues.length > 0 ? regionValues : readings.map(function(r) { return r.value; }));
  var medianRounded = parseFloat(Number(median).toFixed(record.decimals));

  // Flag outlier readings for this sensor (5% threshold)
  var OUTLIER_BPS = 500;
  var outliers = [];
  var insiders = [];

  for (var j = 0; j < readings.length; j++) {
    var r = readings[j];
    var isOutlier = false;
    if (medianRounded === 0) {
      isOutlier = r.value !== 0;
    } else {
      var deviation = Math.abs((r.value - medianRounded) / medianRounded) * 10000;
      if (deviation > OUTLIER_BPS) isOutlier = true;
    }
    if (isOutlier) {
      outliers.push({ value: r.value, deviation_bps: medianRounded === 0 ? Infinity : Math.abs((r.value - medianRounded) / medianRounded) * 10000 });
    } else {
      insiders.push(r.value);
    }
  }

  // Phase beta: geographic corroboration.
  // Reading is "confirmed" if 2+ independent sensors within 100m agree within 10% of median.
  var myMeta = readings[0] && readings[0].metadata ? readings[0].metadata : {};
  var myLat = Number(myMeta.latitude) || null;
  var myLon = Number(myMeta.longitude) || null;
  var confirmationStatus = "unconfirmed";
  var corroboratorCount = 0;

  if (Number.isFinite(myLat) && Number.isFinite(myLon)) {
    for (var pi = 0; pi < peerSensorData.length; pi++) {
      var peer = peerSensorData[pi];
      if (peer.sensor_id === sensorId) continue;
      if (!Number.isFinite(peer.lat) || !Number.isFinite(peer.lon)) continue;
      var dLat = (peer.lat - myLat) * Math.PI / 180;
      var dLon = (peer.lon - myLon) * Math.PI / 180;
      var a = Math.sin(dLat / 2) * Math.sin(dLat / 2) +
        Math.cos(myLat * Math.PI / 180) * Math.cos(peer.lat * Math.PI / 180) *
        Math.sin(dLon / 2) * Math.sin(dLon / 2);
      var distKm = 6371 * 2 * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a));
      if (distKm > GEO_CORROBORATION_RADIUS_KM) continue;
      var peerDev = medianRounded === 0 ? (peer.value === 0 ? 0 : 1) :
        Math.abs((peer.value - medianRounded) / medianRounded);
      if (peerDev <= GEO_CORROBORATION_TOLERANCE) corroboratorCount++;
    }
    if (corroboratorCount >= GEO_MIN_CORROBORATORS) confirmationStatus = "confirmed";
  } else {
    confirmationStatus = "location_unknown";
  }

  // Phase gamma: divergence strike tracking + slashing.
  var allOutlier = outliers.length > 0 && insiders.length === 0;
  var diverged = allOutlier || (confirmationStatus === "unconfirmed" &&
    corroboratorCount === 0 && peerSensorData.length >= GEO_MIN_CORROBORATORS);

  if (diverged) {
    var strikeRec = divergenceStrikes.get(sensorId) || { strikes: 0, window_start_epoch: ep };
    if (ep - strikeRec.window_start_epoch > DIVERGENCE_WINDOW_EPOCHS) {
      strikeRec = { strikes: 0, window_start_epoch: ep };
    }
    strikeRec.strikes++;
    divergenceStrikes.set(sensorId, strikeRec);
    if (strikeRec.strikes >= DIVERGENCE_STRIKE_THRESHOLD) {
      divergenceStrikes.set(sensorId, { strikes: 0, window_start_epoch: ep });
      (function (ownerId, sid, epNum, why) {
        try {
          var slashing = require("./slashing");
          slashing.recordOffense(ownerId, "SENSOR_DIVERGENCE", { sensor_id: sid, epoch: epNum, divergence_type: why })
            .catch(function (err) { console.error("[BTCPC Sensor] Divergence slash failed:", err.message); });
          console.warn("[BTCPC Sensor] SENSOR_DIVERGENCE slash for " + ownerId + " sensor=" + sid + " epoch=" + epNum);
        } catch (_) { /* non-fatal */ }
      })(record.owner, sensorId, ep, allOutlier ? "all_outlier" : "unconfirmed_solo");
    }
  } else {
    var existing = divergenceStrikes.get(sensorId);
    if (existing && existing.strikes > 0) {
      existing.strikes = Math.max(0, existing.strikes - 1);
      divergenceStrikes.set(sensorId, existing);
    }
  }

  // Update sensor stats
  var stats = sensorStats.get(sensorId);
  if (stats && outliers.length > 0) {
    stats.total_outliers += outliers.length;
    stats.outlier_epochs.add(ep);
    record.total_outliers = (record.total_outliers || 0) + outliers.length;
    sensors.set(sensorId, record);
  }
  if (stats) {
    stats.total_epochs_active = stats.epochs_with_readings.size;
  }
  record.total_epochs_active = stats ? stats.epochs_with_readings.size : 0;
  sensors.set(sensorId, record);

  var finalization = {
    sensor_id: sensorId,
    epoch: ep,
    median: medianRounded,
    reading_count: readings.length,
    region_value_count: regionValues.length,
    insiders: insiders,
    outliers: outliers,
    confirmation_status: confirmationStatus,
    corroborator_count: corroboratorCount,
    finalized_at: Date.now(),
  };

  finalizedReadings.set(key, finalization);
  return finalization;
}

/**
 * Check and apply idle state transition for a sensor.
 * Called with the current epoch; if the sensor's last_reading_epoch
 * is more than IDLE_EPOCH_THRESHOLD epochs ago, set status to "idle".
 * No penalty — just not earning.
 */
function _checkIdleTransition(sensorId, currentEpoch) {
  var record = sensors.get(sensorId);
  if (!record || record.status === "retired") return;
  if (record.last_reading_epoch === null) return;
  var gap = (currentEpoch || 0) - record.last_reading_epoch;
  if (gap >= IDLE_EPOCH_THRESHOLD && record.status === "active") {
    record.status = "idle";
    sensors.set(sensorId, record);
  }
}

// ─────────────────────────────────────────────────────────────────
// Read accessors
// ─────────────────────────────────────────────────────────────────

function getSensor(sensorId) {
  return sensors.get(sensorId) || null;
}

function getSensorByHardwareHash(hardwareHash) {
  if (!hardwareHash) return null;
  var sensorId = sensorsByHardwareHash.get(String(hardwareHash).toLowerCase());
  if (!sensorId) {
    for (var entry of sensors) {
      var sensor = entry[1];
      if (sensor && sensor.hardware_hash && sensor.hardware_hash === String(hardwareHash).toLowerCase()) {
        return sensor;
      }
    }
    return null;
  }
  return getSensor(sensorId);
}

function getAllSensors(filter) {
  var result = [];
  for (var entry of sensors) {
    var s = entry[1];
    if (filter) {
      if (filter.region && s.region !== filter.region) continue;
      if (filter.type && s.type !== filter.type) continue;
      if (filter.owner && s.owner !== filter.owner) continue;
      if (filter.status && s.status !== filter.status) continue;
    }
    result.push(s);
  }
  return result;
}

function getSensorsInRegion(region) {
  return getAllSensors({ region: region });
}

function getReadingsForEpoch(sensorId, epoch) {
  var key = _readingsKey(sensorId, epoch || 0);
  return (readingsByEpoch.get(key) || []).slice();
}

function getFinalizedReading(sensorId, epoch) {
  var key = _readingsKey(sensorId, epoch || 0);
  return finalizedReadings.get(key) || null;
}

/**
 * Return aggregated stats for a sensor.
 * uptime_pct is based on epochs_with_readings / total_epochs since creation.
 */
function getSensorStats(sensorId, currentEpoch) {
  var record = sensors.get(sensorId);
  if (!record) return null;

  var stats = sensorStats.get(sensorId) || {
    total_readings: 0,
    epochs_with_readings: new Set(),
    total_outliers: 0,
    last_reading_epoch: null,
  };

  var totalReadings = stats.total_readings;
  var totalEpochsActive = stats.epochs_with_readings.size;
  var outlierRate = totalReadings > 0 ? stats.total_outliers / totalReadings : 0;

  // Uptime: fraction of epochs (since creation) where we got at least one reading
  var epochSpan = currentEpoch !== undefined
    ? Math.max(1, (currentEpoch || 0) - record.created_epoch + 1)
    : Math.max(1, totalEpochsActive);
  var uptimePct = Math.min(1, totalEpochsActive / epochSpan);

  return {
    sensor_id: sensorId,
    total_readings: totalReadings,
    total_epochs_active: totalEpochsActive,
    outlier_rate: outlierRate,
    last_reading_epoch: stats.last_reading_epoch,
    uptime_pct: uptimePct,
  };
}

function resetForTests() {
  sensors.clear();
  sensorsByHardwareHash.clear();
  try { hardwareClaims.resetForTests(); } catch (_) {}
  readingsByEpoch.clear();
  finalizedReadings.clear();
  sensorStats.clear();
  readingHistory.clear();
  lastEpochBySensor.clear();
  divergenceStrikes.clear();
  witnessedByGateway.clear();
}

function revokeHardwareClaim(hardwareHash, options) {
  return hardwareClaims.revokeHardwareClaim(hardwareHash, options || {});
}

function markHardwareBadActor(hardwareHash, options) {
  return hardwareClaims.markHardwareBadActor(hardwareHash, options || {});
}

module.exports = {
  // Mutators
  registerSensor: registerSensor,
  retireSensor: retireSensor,
  submitReading: submitReading,
  finalizeEpochReadings: finalizeEpochReadings,
  // Readers
  getSensor: getSensor,
  getSensorByHardwareHash: getSensorByHardwareHash,
  getAllSensors: getAllSensors,
  getSensorsInRegion: getSensorsInRegion,
  getReadingsForEpoch: getReadingsForEpoch,
  getFinalizedReading: getFinalizedReading,
  getSensorStats: getSensorStats,
  revokeHardwareClaim: revokeHardwareClaim,
  markHardwareBadActor: markHardwareBadActor,
  // Helpers
  parseSensorId: parseSensorId,
  _checkIdleTransition: _checkIdleTransition,
  resetForTests: resetForTests,
  SLUG_PATTERN: SLUG_PATTERN,
  VALID_TYPES: VALID_TYPES,
  IDLE_EPOCH_THRESHOLD: IDLE_EPOCH_THRESHOLD,
  // Lifecycle thresholds (mirrors stateStore constants — source of truth is stateStore)
  DORMANT_THRESHOLD: 5760,
  CLAIMABLE_THRESHOLD: 201600,
};
