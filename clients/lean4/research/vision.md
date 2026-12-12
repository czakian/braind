---
title: "Test visual fidelity with independent metric datums"
kind: insight
tags: ["lean4", "vision"]
summary: "A 100 mm panel at 1000 mm and a 110 mm panel at 1100 mm have identical projected widths at the same focal length. A projection or inverse proof leaves common scale and origin errors unchecked. Use typed frames, check handedness separately from isometry, preserve OpenCV object-to-camera and renderer pose conventions, survey independent datums and hold out features. TEASER certifies its optimization problem. Select BOP metrics for visibility, surface or projection error and test color under separate capture conditions."
---

# Vision, registration and visual fidelity

## What Lean can establish today

Use Lean 4 to verify the mathematical contract between calibrated observations, coordinate frames and an engineering decision. Mathlib already provides `AffineIsometryEquiv`, inverse and composition laws, and distance preservation. These are usable foundations for registration bookkeeping. An affine isometry can include reflection, so a physical rotation contract also needs an orientation condition. Give camera, CAD, surveyed floor and component frames distinct types, and state units explicitly. These application contracts are proposed extensions, not an existing verified vision pipeline. [Mathlib affine isometry implementation](https://github.com/leanprover-community/mathlib4/blob/master/Mathlib/Analysis/Normed/Affine/Isometry.lean)

Inspect artifacts before adopting a library because its name mentions formal verification. The small Lean `computervision` project contains image, colour and sensor calculations, while its own documentation disclaims verified EMVA compliance and says its demo does not validate the pipeline with assertions. It is a learning artifact, not evidence that camera calibration or image-to-CAD reconstruction has been proved. No software from this research was built or executed. [Upstream implementation atlas and limitations](https://github.com/vukimlien4706-cpu/computervision/blob/master/docs/architecture/README.md)

## Calibrate and register against independent evidence

Start with measured target geometry and multiple calibration views. Record camera identity, image dimensions, focus, intrinsic matrix, distortion model and target dimensions. OpenCV supplies calibration, per-view residuals, estimated parameter standard deviations and `solvePnP` for object-to-camera pose. Preserve its transform direction. Recommended validation uses additional views and independently measured features. A fitted reprojection residual measures agreement with the fitted data. Estimated standard deviations are not deterministic error bounds. [OpenCV camera models and calibration API](https://docs.opencv.org/4.x/d9/d0c/group__calib3d.html)

For scanned parts, generate correspondences and estimate registration outside Lean. TEASER formulates robust point registration using truncated least squares, separates scale, rotation and translation, and provides optimization certificates under its mathematical formulation. That certification concerns the supplied registration problem. It does not establish that correspondences identify the intended physical features or that the scan has correct scale. [TEASER robotics registration paper](https://arxiv.org/abs/2001.07715)

The released TEASER++ library includes a C++ registration example. Rust should own manifests, data parsing, provenance, unit conversion and acceptance calculations, using a narrow native boundary where needed. Preserve solver settings, noise assumptions and certificate outcomes. A future Lean certificate checker would need its own proved semantics and numerical error treatment before solver output becomes a kernel-checked result. [TEASER++ implementation and runnable example](https://github.com/MIT-SPARK/TEASER-plusplus)

For cockpit matching, survey floor height and identifiable landmarks independently of the CAD fit. Reserve some observations for validation. Fitting the camera and then validating against those same features cannot independently validate the installed datum. Record remaining unobservable directions and uncertainty instead of choosing convenient camera parameters.

## Worked example and counterexample

Consider a distortion-free camera with focal length 1000 pixels and a front-facing panel of width 100 mm at depth 1000 mm. Its projected width is 100 pixels. A 110 mm panel at depth 1100 mm gives the same width. Scaling every camera-relative scene coordinate by the same positive factor preserves the full pinhole image. Thus an exact overlay can coexist with incorrect dimensions.

A useful proposed Lean exercise proves `(s*x)/(s*z) = x/z` under nonzero scale and depth, then applies it to projection. An independently measured length or known baseline can remove this scale ambiguity. A separate surveyed transform is still needed to relate the reconstruction to the cockpit floor. This is an algebraic worked example and proposed formalization, not an executed Lean proof or physical measurement.

## Render and assess the declared property

Match rendering intrinsics and extrinsics explicitly. BlenderProc accepts a camera matrix and camera-to-world poses, and documents the OpenCV-to-OpenGL axis conversion. Proving inverse and axis-conversion identities is a suitable Lean task. Rust should retain the exact camera, geometry, image and render-setting hashes. [BlenderProc camera configuration](https://dlr-rm.github.io/BlenderProc/docs/tutorials/camera.html)

Select metrics by the engineering outcome. BOP distinguishes visible-surface discrepancy, symmetry-aware surface distance and symmetry-aware projection distance. Its documentation explicitly notes projection distance's missing depth assessment and that its shape evaluation excludes colour alignment. Do not transfer benchmark thresholds directly into manufacturing acceptance. Treat appearance, metric fit and hidden interfaces as separate obligations. Physical colour and finish claims additionally require controlled illumination, exposure and colour handling. A Lean theorem about declared geometry cannot establish those capture conditions or prove that rendered pixels represent the physical cockpit. [BOP pose evaluation definitions and limitations](https://bop.felk.cvut.cz/challenges/bop-challenge-2019/)
