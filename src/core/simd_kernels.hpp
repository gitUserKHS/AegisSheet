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

// Runtime CPUID + OSXSAVE check so AVX2 code only executes when supported.
[[nodiscard]] bool cpu_supports_avx2() noexcept;

// Dense double kernels
[[nodiscard]] SimdAggResult avx2_agg_f64_dense(const double* data, size_t n) noexcept;
[[nodiscard]] SimdAggResult scalar_agg_f64_dense(const double* data, size_t n) noexcept;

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
