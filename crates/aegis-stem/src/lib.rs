//! AegisSheet STEM engine — Rust standard library only.
//!
//! The four core solvers the spreadsheet builds on:
//! * time evolution: [`ode`] (Euler, RK4, adaptive Dormand–Prince, implicit) and [`pde`]
//! * stochastic: [`rng`], [`montecarlo`], [`finance`]
//! * matrices: [`linalg`] (LU/QR/Cholesky/eigen/SVD, Markov, Leontief) and [`fem`]
//! * optimization: [`optimize`] (Nelder–Mead, BFGS, DE, GA, constraints) and [`lp`]
//!
//! plus the [`expr`] equation compiler, [`calculus`], [`stats`] and [`sensitivity`] analysis.

// NaN-aware guards such as `!(x > 0.0)` are deliberate (they also reject NaN), published
// coefficients keep their full printed precision, and solver entry points mirror the
// mathematical signature (S, K, T, r, sigma, q, ...).
#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::excessive_precision, clippy::too_many_arguments, clippy::type_complexity, clippy::manual_range_contains)]
pub mod calculus;
pub mod expr;
pub mod fem;
pub mod finance;
pub mod linalg;
pub mod lp;
pub mod montecarlo;
pub mod ode;
pub mod optimize;
pub mod pde;
pub mod rng;
pub mod sensitivity;
pub mod special;
pub mod stats;
