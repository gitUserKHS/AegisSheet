#pragma once

#include <cstddef>
#include <cstdint>

namespace aegis::simd {

struct SimdAggResult {
    double sum = 0.0;
    double min_val = 0.0;
    double max_val = 0.0;
    uint64_t count = 0;
};

struct SimdMomentResult {
    double sum = 0.0;
    double min_val = 0.0;
    double max_val = 0.0;
    double mean = 0.0;
    double m2 = 0.0;      // sum((x - mean)^2)
    double m3 = 0.0;      // sum((x - mean)^3)
    double variance = 0.0;
    double stddev = 0.0;
    double skewness = 0.0;
    uint64_t count = 0;
    bool used_avx2 = false;
};

// Runtime CPUID + OSXSAVE check so AVX2 code only executes when supported.
[[nodiscard]] bool cpu_supports_avx2() noexcept;

// Dense double kernels
[[nodiscard]] SimdAggResult avx2_agg_f64_dense(const double* data, size_t n) noexcept;
[[nodiscard]] SimdAggResult scalar_agg_f64_dense(const double* data, size_t n) noexcept;

// 2-pass numerically stable variance/stddev/skewness kernels (AVX2 with scalar fallback)
void avx2_moments_f64_pass2(const double* data, size_t n, double mean, double& out_m2, double& out_m3) noexcept;
void scalar_moments_f64_pass2(const double* data, size_t n, double mean, double& out_m2, double& out_m3) noexcept;
[[nodiscard]] SimdMomentResult avx2_moments_f64_dense(const double* data, size_t n) noexcept;
[[nodiscard]] SimdMomentResult scalar_moments_f64_dense(const double* data, size_t n) noexcept;

// 16-bin histogram accumulation over [min_val, max_val] (adds into bins[16])
void avx2_histogram_f64_dense(const double* data, size_t n, double min_val, double max_val, uint64_t bins[16]) noexcept;
void scalar_histogram_f64_dense(const double* data, size_t n, double min_val, double max_val, uint64_t bins[16]) noexcept;

// Centered dot product for Pearson correlation (adds into out_sxy, out_sxx, out_syy)
void avx2_dot_centered_f64(
    const double* x, const double* y, size_t n,
    double mx, double my,
    double& out_sxy, double& out_sxx, double& out_syy) noexcept;
void scalar_dot_centered_f64(
    const double* x, const double* y, size_t n,
    double mx, double my,
    double& out_sxy, double& out_sxx, double& out_syy) noexcept;

// Dense int64 kernels
[[nodiscard]] int64_t avx2_sum_i64_dense(const int64_t* data, size_t n) noexcept;
[[nodiscard]] int64_t scalar_sum_i64_dense(const int64_t* data, size_t n) noexcept;
[[nodiscard]] SimdAggResult scalar_agg_i64_dense(const int64_t* data, size_t n) noexcept;

// Masked partial/sparse chunk kernels (iterating set bits in 64-bit bitmap)
[[nodiscard]] SimdAggResult agg_f64_masked(
    const double* data,
    const uint64_t* present_bits,
    size_t start_idx,
    size_t end_idx) noexcept;

[[nodiscard]] SimdAggResult agg_i64_masked(
    const int64_t* data,
    const uint64_t* present_bits,
    size_t start_idx,
    size_t end_idx) noexcept;

} // namespace aegis::simd
