//! Query-stream locus — a per-brain EMA centroid of the queries agents aim at
//! it, with drift telemetry for dilution-aware dispatch routing (DESIGN §10.3).
//!
//! The locus answers "where has attention on this brain been pointing?" so an
//! orchestrator can ask, before dispatching, "would this work dilute it?".
//! Each semantic choice below is load-bearing:
//!
//! - **`step_drift` is measured against the PRIOR centroid, before the EMA
//!   update** (SRM ordering): it gauges how far the incoming query sits from
//!   the trajectory *so far*. Updating first would let the query absorb into
//!   the centroid and mask its own drift — the moving-centroid failure mode
//!   the OLINDDA line warns about ("a centroid that absorbs everything masks
//!   the drift it should detect").
//! - **`seam` is a RELATIVE boundary**: `step_drift > μ + sensitivity·σ` over
//!   this locus's own rolling window (the surprisal-style `H_t > μ + ασ`
//!   segmentation signal, applied to the query stream). Cosines are not
//!   calibrated across queries or corpora (§5.5 focus doctrine), so there is
//!   no absolute threshold anywhere — a seam is "unusual *for this stream*".
//!   It cannot fire before `min_history` observations.
//! - **`anchor_drift` reads the UPDATED centroid against the brain's manifest
//!   centroid** — the SSGM dual-track: the locus is the mutable trajectory,
//!   the manifest is the pinned reference that moves only on explicit refresh
//!   (`maintenance {op:"apply", task:"manifest"}`), so reconciliation and
//!   re-pinning the anchor are the same act.
//! - **The locus is telemetry, not knowledge** (§11.1 doctrine): advisory for
//!   the caller's routing/reconciliation policy, never a server-side gate;
//!   not journaled, not exported; reset without ceremony when the encoder
//!   changes (§5.1: geometries never mix).

use std::collections::VecDeque;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ModelId;
use brain_core::config::LocusConfig;

/// Persistent locus state, sidecar-serialized to `<brain_dir>/locus.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocusState {
    /// Encoder that produced `vector`; a mismatch with the live embedder
    /// resets the locus (§5.1 geometry guard, same rule as the manifest
    /// centroid in `suggest_brains`).
    pub encoder: ModelId,
    /// L2-normalized EMA centroid of observed query embeddings.
    pub vector: Vec<f32>,
    /// Total queries observed since the locus was (re)initialized.
    pub observations: u64,
    /// Rolling step-drift history backing the relative seam boundary.
    pub drift_window: VecDeque<f32>,
    pub updated_at: DateTime<Utc>,
}

/// Advisory drift telemetry returned inside the focus report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocusTelemetry {
    /// `1 − cos(query, prior locus)` — absent on the first observation.
    /// Raw and uncalibrated; compare only within this stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_drift: Option<f32>,
    /// `1 − cos(updated locus, manifest centroid)` — absent when the brain
    /// has no manifest centroid or its encoder mismatches the live one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor_drift: Option<f32>,
    /// True when `step_drift` exceeded this stream's own rolling
    /// `μ + sensitivity·σ` boundary — a semantic phase transition signal.
    pub seam: bool,
    /// Observations since (re)initialization, including this one.
    pub observations: u64,
}

impl LocusState {
    pub fn new(encoder: ModelId) -> Self {
        Self {
            encoder,
            vector: Vec::new(),
            observations: 0,
            drift_window: VecDeque::new(),
            updated_at: Utc::now(),
        }
    }

    /// Observe one focused query embedding. Order is the contract (module
    /// docs): drift vs the prior centroid → seam vs the prior window → push
    /// drift → EMA update + renormalize → anchor reading on the new centroid.
    pub fn observe(
        &mut self,
        query: &[f32],
        anchor: Option<&[f32]>,
        cfg: &LocusConfig,
    ) -> LocusTelemetry {
        // 0. Guards. A non-finite embedding (CUDA edge case) must not enter
        //    the EMA — NaN absorbed into one component never renormalizes
        //    out, poisoning every later reading until a restart. Observe
        //    nothing, report nothing.
        if query.is_empty() || query.iter().any(|x| !x.is_finite()) {
            return LocusTelemetry {
                step_drift: None,
                anchor_drift: None,
                seam: false,
                observations: self.observations,
            };
        }
        //    A dimension mismatch means the sidecar predates a geometry
        //    change the encoder id failed to capture (hand-edited or
        //    corrupt): zip would silently truncate — reset instead (§5.1:
        //    geometries never mix).
        if !self.vector.is_empty() && self.vector.len() != query.len() {
            self.vector.clear();
            self.drift_window.clear();
            self.observations = 0;
        }

        // 1. Step drift against the PRIOR centroid.
        let step_drift = if self.observations == 0 || self.vector.is_empty() {
            None
        } else {
            Some(1.0 - cosine(query, &self.vector))
        };

        // 2. Seam against the PRIOR window's statistics — the incoming
        //    outlier must not inflate the σ that judges it.
        let seam = match step_drift {
            Some(d) if self.drift_window.len() >= cfg.min_history => {
                let (mean, sd) = crate::mean_sd(self.drift_window.iter());
                d > mean + cfg.seam_sensitivity * sd
            }
            _ => false,
        };

        // 3. Record the drift observation.
        if let Some(d) = step_drift {
            self.drift_window.push_back(d);
            while self.drift_window.len() > cfg.window {
                self.drift_window.pop_front();
            }
        }

        // 4. EMA update (first observation initializes), then renormalize —
        //    an EMA of unit vectors is not unit, and a shrinking norm would
        //    quietly distort every later cosine.
        if self.vector.is_empty() {
            self.vector = query.to_vec();
        } else {
            for (c, q) in self.vector.iter_mut().zip(query) {
                *c = cfg.alpha * q + (1.0 - cfg.alpha) * *c;
            }
        }
        normalize(&mut self.vector);
        self.observations += 1;
        self.updated_at = Utc::now();

        // 5. Anchor reading on the UPDATED centroid (SSGM δ(c_t, K)).
        let anchor_drift = anchor.map(|a| 1.0 - cosine(&self.vector, a));

        LocusTelemetry {
            step_drift,
            anchor_drift,
            seam,
            observations: self.observations,
        }
    }
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na < 1e-8 || nb < 1e-8 {
        return 0.0;
    }
    dot / (na * nb)
}

use crate::normalize;

#[cfg(test)]
mod tests {
    use super::*;

    fn pin() -> ModelId {
        ModelId {
            model: "test".into(),
            revision: "r".into(),
            dim: 3,
        }
    }

    fn cfg() -> LocusConfig {
        LocusConfig::default()
    }

    #[test]
    fn first_observation_initializes_without_drift() {
        let mut l = LocusState::new(pin());
        let t = l.observe(&[1.0, 0.0, 0.0], None, &cfg());
        assert!(t.step_drift.is_none(), "no prior centroid → no drift");
        assert!(!t.seam);
        assert_eq!(t.observations, 1);
        // Initialized to the (normalized) query.
        assert!((l.vector[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn drift_is_measured_against_the_prior_centroid() {
        // SRM ordering: an orthogonal query must read drift ≈ 1.0 — the
        // update happening first would shrink it.
        let mut l = LocusState::new(pin());
        l.observe(&[1.0, 0.0, 0.0], None, &cfg());
        let t = l.observe(&[0.0, 1.0, 0.0], None, &cfg());
        let d = t.step_drift.unwrap();
        assert!(
            (d - 1.0).abs() < 1e-5,
            "orthogonal drift should be ~1.0, got {d}"
        );
    }

    #[test]
    fn ema_moves_toward_the_query_and_stays_unit() {
        let mut l = LocusState::new(pin());
        l.observe(&[1.0, 0.0, 0.0], None, &cfg());
        l.observe(&[0.0, 1.0, 0.0], None, &cfg());
        let norm: f32 = l.vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "locus must stay unit-norm");
        // α=0.35 pull toward y: y component > 0, x still dominant.
        assert!(l.vector[1] > 0.0 && l.vector[0] > l.vector[1]);
    }

    #[test]
    fn seam_requires_history_and_fires_on_an_outlier() {
        let c = cfg();
        let mut l = LocusState::new(pin());
        // A steady on-locus stream: tiny jitter around x.
        l.observe(&[1.0, 0.0, 0.0], None, &c);
        for i in 0..c.min_history + 2 {
            let jitter = 0.01 + 0.001 * i as f32;
            let t = l.observe(&[1.0, jitter, 0.0], None, &c);
            assert!(!t.seam, "steady stream must not seam (obs {i})");
        }
        // An orthogonal jump is unusual *for this stream* → seam.
        let t = l.observe(&[0.0, 0.0, 1.0], None, &c);
        assert!(t.seam, "orthogonal jump after steady history must seam");
    }

    #[test]
    fn seam_cannot_fire_before_min_history() {
        let c = cfg();
        let mut l = LocusState::new(pin());
        l.observe(&[1.0, 0.0, 0.0], None, &c);
        // Immediate orthogonal jump: huge drift, but no history yet.
        let t = l.observe(&[0.0, 1.0, 0.0], None, &c);
        assert!(t.step_drift.unwrap() > 0.9);
        assert!(!t.seam, "seam needs min_history observations");
    }

    #[test]
    fn anchor_drift_reads_the_updated_centroid() {
        let mut l = LocusState::new(pin());
        let anchor = [1.0, 0.0, 0.0];
        let t = l.observe(&[1.0, 0.0, 0.0], Some(&anchor), &cfg());
        assert!(
            t.anchor_drift.unwrap() < 1e-5,
            "on-anchor stream → ~0 drift"
        );
        // Drift the stream away from the anchor; the reading must grow.
        let mut last = 0.0;
        let mut l2 = LocusState::new(pin());
        l2.observe(&[1.0, 0.0, 0.0], Some(&anchor), &cfg());
        for _ in 0..8 {
            let t = l2.observe(&[0.0, 1.0, 0.0], Some(&anchor), &cfg());
            last = t.anchor_drift.unwrap();
        }
        assert!(
            last > 0.3,
            "sustained off-anchor stream must raise anchor_drift, got {last}"
        );
    }

    #[test]
    fn window_is_bounded() {
        let c = cfg();
        let mut l = LocusState::new(pin());
        l.observe(&[1.0, 0.0, 0.0], None, &c);
        for i in 0..(c.window * 3) {
            let x = (i % 7) as f32 * 0.01;
            l.observe(&[1.0, x, 0.0], None, &c);
        }
        assert!(l.drift_window.len() <= c.window);
    }
}
