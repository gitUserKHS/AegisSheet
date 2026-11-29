#include "core/simd_kernels.hpp"

#include <algorithm>
#include <bit>
#include <cmath>
#include <limits>

// AVX2 kernels exist only on x86/x64. Elsewhere (ARM64 Windows, Apple silicon, Linux on ARM) every
// avx2_* entry point forwards to its scalar twin and cpu_supports_avx2() reports false.
#if (defined(__x86_64__) || defined(_M_X64) || defined(__i386__) || defined(_M_IX86)) && !defined(AEGIS_NO_X86_SIMD)
#define AEGIS_SIMD_X86 1
#include <immintrin.h>
#ifdef _MSC_VER
#include <intrin.h>
#endif
#else
#define AEGIS_SIMD_X86 0
#endif

namespace aegis::simd {

bool cpu_supports_avx2() noexcept {
    static const bool supported = []() noexcept -> bool {
#if !AEGIS_SIMD_X86
        return false;
#elif defined(_MSC_VER)
        int cpu_info[4]{};
        __cpuid(cpu_info, 0);
        if (cpu_info[0] < 7) return false;

        __cpuid(cpu_info, 1);
        const bool has_osxsave = (cpu_info[2] & (1 << 27)) != 0;
        const bool has_avx = (cpu_info[2] & (1 << 28)) != 0;
        if (!has_osxsave || !has_avx) return false;

        unsigned long long xcr0 = _xgetbv(0);
        if ((xcr0 & 0x6ULL) != 0x6ULL) return false; // XMM & YMM state enabled by OS

        __cpuidex(cpu_info, 7, 0);
        return (cpu_info[1] & (1 << 5)) != 0; // AVX2 bit
#else
        return __builtin_cpu_supports("avx2");
#endif
    }();
    return supported;
}

SimdAggResult scalar_agg_f64_dense(const double* data, size_t n) noexcept {
    SimdAggResult res{};
    if (!data || n == 0) return res;

    double sum = 0.0;
    double mn = data[0];
    double mx = data[0];
    for (size_t i = 0; i < n; ++i) {
        double v = data[i];
        sum += v;
        if (v < mn) mn = v;
        if (v > mx) mx = v;
    }
    res.sum = sum;
    res.min_val = mn;
    res.max_val = mx;
    res.count = n;
    return res;
}

#if AEGIS_SIMD_X86
SimdAggResult avx2_agg_f64_dense(const double* data, size_t n) noexcept {
    if (!data || n == 0) return {};
    if (!cpu_supports_avx2() || n < 8) {
        return scalar_agg_f64_dense(data, n);
    }

    __m256d v_sum0 = _mm256_setzero_pd();
    __m256d v_sum1 = _mm256_setzero_pd();
    __m256d v_min0 = _mm256_set1_pd(data[0]);
    __m256d v_min1 = v_min0;
    __m256d v_max0 = _mm256_set1_pd(data[0]);
    __m256d v_max1 = v_max0;

    size_t i = 0;
    for (; i + 8 <= n; i += 8) {
        __m256d a = _mm256_loadu_pd(data + i);
        __m256d b = _mm256_loadu_pd(data + i + 4);
        v_sum0 = _mm256_add_pd(v_sum0, a);
        v_sum1 = _mm256_add_pd(v_sum1, b);
        v_min0 = _mm256_min_pd(v_min0, a);
        v_min1 = _mm256_min_pd(v_min1, b);
        v_max0 = _mm256_max_pd(v_max0, a);
        v_max1 = _mm256_max_pd(v_max1, b);
    }

    __m256d v_sum = _mm256_add_pd(v_sum0, v_sum1);
    __m256d v_min = _mm256_min_pd(v_min0, v_min1);
    __m256d v_max = _mm256_max_pd(v_max0, v_max1);

    alignas(32) double s_arr[4]{};
    alignas(32) double mn_arr[4]{};
    alignas(32) double mx_arr[4]{};
    _mm256_store_pd(s_arr, v_sum);
    _mm256_store_pd(mn_arr, v_min);
    _mm256_store_pd(mx_arr, v_max);

    double total = s_arr[0] + s_arr[1] + s_arr[2] + s_arr[3];
    double mn = std::min({mn_arr[0], mn_arr[1], mn_arr[2], mn_arr[3]});
    double mx = std::max({mx_arr[0], mx_arr[1], mx_arr[2], mx_arr[3]});

    for (; i < n; ++i) {
        double v = data[i];
        total += v;
        if (v < mn) mn = v;
        if (v > mx) mx = v;
    }

    return SimdAggResult{total, mn, mx, n};
}
#else
SimdAggResult avx2_agg_f64_dense(const double* data, size_t n) noexcept {
    return scalar_agg_f64_dense(data, n);
}
#endif

int64_t scalar_sum_i64_dense(const int64_t* data, size_t n) noexcept {
    if (!data || n == 0) return 0;
    uint64_t sum = 0;
    for (size_t i = 0; i < n; ++i) {
        sum += static_cast<uint64_t>(data[i]);
    }
    return static_cast<int64_t>(sum);
}

#if AEGIS_SIMD_X86
int64_t avx2_sum_i64_dense(const int64_t* data, size_t n) noexcept {
    if (!data || n == 0) return 0;
    if (!cpu_supports_avx2() || n < 8) {
        return scalar_sum_i64_dense(data, n);
    }

    __m256i v_sum0 = _mm256_setzero_si256();
    __m256i v_sum1 = _mm256_setzero_si256();

    size_t i = 0;
    for (; i + 8 <= n; i += 8) {
        __m256i a = _mm256_loadu_si256(reinterpret_cast<const __m256i*>(data + i));
        __m256i b = _mm256_loadu_si256(reinterpret_cast<const __m256i*>(data + i + 4));
        v_sum0 = _mm256_add_epi64(v_sum0, a);
        v_sum1 = _mm256_add_epi64(v_sum1, b);
    }

    __m256i v_sum = _mm256_add_epi64(v_sum0, v_sum1);
    alignas(32) int64_t lanes[4]{};
    _mm256_store_si256(reinterpret_cast<__m256i*>(lanes), v_sum);

    uint64_t total = static_cast<uint64_t>(lanes[0]) +
                     static_cast<uint64_t>(lanes[1]) +
                     static_cast<uint64_t>(lanes[2]) +
                     static_cast<uint64_t>(lanes[3]);
    for (; i < n; ++i) {
        total += static_cast<uint64_t>(data[i]);
    }
    return static_cast<int64_t>(total);
}
#else
int64_t avx2_sum_i64_dense(const int64_t* data, size_t n) noexcept {
    return scalar_sum_i64_dense(data, n);
}
#endif

SimdAggResult scalar_agg_i64_dense(const int64_t* data, size_t n) noexcept {
    SimdAggResult res{};
    if (!data || n == 0) return res;
    int64_t mn = data[0];
    int64_t mx = data[0];
    double sum = 0.0;
    for (size_t i = 0; i < n; ++i) {
        int64_t v = data[i];
        sum += static_cast<double>(v);
        if (v < mn) mn = v;
        if (v > mx) mx = v;
    }
    res.sum = sum;
    res.min_val = static_cast<double>(mn);
    res.max_val = static_cast<double>(mx);
    res.count = n;
    return res;
}

SimdAggResult agg_f64_masked(
    const double* data,
    const uint64_t* present_bits,
    size_t start_idx,
    size_t end_idx) noexcept {
    SimdAggResult res{};
    if (!data || !present_bits || start_idx >= end_idx) return res;

    double sum = 0.0;
    double mn = std::numeric_limits<double>::infinity();
    double mx = -std::numeric_limits<double>::infinity();
    uint64_t count = 0;

    size_t first_word = start_idx / 64;
    size_t last_word = (end_idx - 1) / 64;

    for (size_t w = first_word; w <= last_word; ++w) {
        uint64_t mask = present_bits[w];
        if (w == first_word) {
            mask &= (~0ULL << (start_idx % 64));
        }
        if (w == last_word && (end_idx % 64) != 0) {
            mask &= ((1ULL << (end_idx % 64)) - 1ULL);
        }
        while (mask != 0) {
            unsigned bit = static_cast<unsigned>(std::countr_zero(mask));
            size_t idx = w * 64 + bit;
            double v = data[idx];
            sum += v;
            if (v < mn) mn = v;
            if (v > mx) mx = v;
            ++count;
            mask &= (mask - 1ULL);
        }
    }

    if (count > 0) {
        res.sum = sum;
        res.min_val = mn;
        res.max_val = mx;
        res.count = count;
    }
    return res;
}

SimdAggResult agg_i64_masked(
    const int64_t* data,
    const uint64_t* present_bits,
    size_t start_idx,
    size_t end_idx) noexcept {
    SimdAggResult res{};
    if (!data || !present_bits || start_idx >= end_idx) return res;

    double sum = 0.0;
    double mn = std::numeric_limits<double>::infinity();
    double mx = -std::numeric_limits<double>::infinity();
    uint64_t count = 0;

    size_t first_word = start_idx / 64;
    size_t last_word = (end_idx - 1) / 64;

    for (size_t w = first_word; w <= last_word; ++w) {
        uint64_t mask = present_bits[w];
        if (w == first_word) {
            mask &= (~0ULL << (start_idx % 64));
        }
        if (w == last_word && (end_idx % 64) != 0) {
            mask &= ((1ULL << (end_idx % 64)) - 1ULL);
        }
        while (mask != 0) {
            unsigned bit = static_cast<unsigned>(std::countr_zero(mask));
            size_t idx = w * 64 + bit;
            double v = static_cast<double>(data[idx]);
            sum += v;
            if (v < mn) mn = v;
            if (v > mx) mx = v;
            ++count;
            mask &= (mask - 1ULL);
        }
    }

    if (count > 0) {
        res.sum = sum;
        res.min_val = mn;
        res.max_val = mx;
        res.count = count;
    }
    return res;
}

void scalar_moments_f64_pass2(const double* data, size_t n, double mean, double& out_m2, double& out_m3) noexcept {
    if (!data || n == 0) return;
    double m2 = 0.0;
    double m3 = 0.0;
    for (size_t i = 0; i < n; ++i) {
        const double d = data[i] - mean;
        const double d2 = d * d;
        m2 += d2;
        m3 += d2 * d;
    }
    out_m2 += m2;
    out_m3 += m3;
}

#if AEGIS_SIMD_X86
void avx2_moments_f64_pass2(const double* data, size_t n, double mean, double& out_m2, double& out_m3) noexcept {
    if (!data || n == 0) return;
    if (!cpu_supports_avx2() || n < 8) {
        scalar_moments_f64_pass2(data, n, mean, out_m2, out_m3);
        return;
    }

    const __m256d v_mean = _mm256_set1_pd(mean);
    __m256d v_m2_0 = _mm256_setzero_pd();
    __m256d v_m2_1 = _mm256_setzero_pd();
    __m256d v_m3_0 = _mm256_setzero_pd();
    __m256d v_m3_1 = _mm256_setzero_pd();

    size_t i = 0;
    for (; i + 8 <= n; i += 8) {
        const __m256d d0 = _mm256_sub_pd(_mm256_loadu_pd(data + i), v_mean);
        const __m256d d1 = _mm256_sub_pd(_mm256_loadu_pd(data + i + 4), v_mean);
        const __m256d d0_2 = _mm256_mul_pd(d0, d0);
        const __m256d d1_2 = _mm256_mul_pd(d1, d1);
        v_m2_0 = _mm256_add_pd(v_m2_0, d0_2);
        v_m2_1 = _mm256_add_pd(v_m2_1, d1_2);
        v_m3_0 = _mm256_add_pd(v_m3_0, _mm256_mul_pd(d0_2, d0));
        v_m3_1 = _mm256_add_pd(v_m3_1, _mm256_mul_pd(d1_2, d1));
    }

    const __m256d v_m2 = _mm256_add_pd(v_m2_0, v_m2_1);
    const __m256d v_m3 = _mm256_add_pd(v_m3_0, v_m3_1);
    alignas(32) double a2[4]{};
    alignas(32) double a3[4]{};
    _mm256_store_pd(a2, v_m2);
    _mm256_store_pd(a3, v_m3);

    double m2 = a2[0] + a2[1] + a2[2] + a2[3];
    double m3 = a3[0] + a3[1] + a3[2] + a3[3];
    for (; i < n; ++i) {
        const double d = data[i] - mean;
        const double d2 = d * d;
        m2 += d2;
        m3 += d2 * d;
    }
    out_m2 += m2;
    out_m3 += m3;
}
#else
void avx2_moments_f64_pass2(const double* data, size_t n, double mean, double& out_m2, double& out_m3) noexcept {
    scalar_moments_f64_pass2(data, n, mean, out_m2, out_m3);
}
#endif

SimdMomentResult scalar_moments_f64_dense(const double* data, size_t n) noexcept {
    SimdMomentResult res{};
    if (!data || n == 0) return res;
    const SimdAggResult agg = scalar_agg_f64_dense(data, n);
    res.sum = agg.sum;
    res.min_val = agg.min_val;
    res.max_val = agg.max_val;
    res.count = agg.count;
    res.mean = agg.sum / static_cast<double>(agg.count);
    scalar_moments_f64_pass2(data, n, res.mean, res.m2, res.m3);
    res.variance = (res.count > 1) ? (res.m2 / static_cast<double>(res.count - 1)) : 0.0;
    res.stddev = std::sqrt(std::max(0.0, res.variance));
    const double pop_sd = std::sqrt(std::max(0.0, res.m2 / static_cast<double>(res.count)));
    res.skewness = (pop_sd > 1e-15) ? ((res.m3 / static_cast<double>(res.count)) / (pop_sd * pop_sd * pop_sd)) : 0.0;
    res.used_avx2 = false;
    return res;
}

SimdMomentResult avx2_moments_f64_dense(const double* data, size_t n) noexcept {
    if (!data || n == 0) return {};
    if (!cpu_supports_avx2() || n < 8) {
        return scalar_moments_f64_dense(data, n);
    }
    SimdMomentResult res{};
    const SimdAggResult agg = avx2_agg_f64_dense(data, n);
    res.sum = agg.sum;
    res.min_val = agg.min_val;
    res.max_val = agg.max_val;
    res.count = agg.count;
    res.mean = agg.sum / static_cast<double>(agg.count);
    avx2_moments_f64_pass2(data, n, res.mean, res.m2, res.m3);
    res.variance = (res.count > 1) ? (res.m2 / static_cast<double>(res.count - 1)) : 0.0;
    res.stddev = std::sqrt(std::max(0.0, res.variance));
    const double pop_sd = std::sqrt(std::max(0.0, res.m2 / static_cast<double>(res.count)));
    res.skewness = (pop_sd > 1e-15) ? ((res.m3 / static_cast<double>(res.count)) / (pop_sd * pop_sd * pop_sd)) : 0.0;
    res.used_avx2 = true;
    return res;
}

void scalar_histogram_f64_dense(const double* data, size_t n, double min_val, double max_val, uint64_t bins[16]) noexcept {
    if (!data || n == 0 || !bins) return;
    const double span = max_val - min_val;
    if (!(span > 0.0) || !std::isfinite(span)) {
        bins[0] += n;
        return;
    }
    const double scale = 16.0 / span;
    for (size_t i = 0; i < n; ++i) {
        // Clamp in floating point first: converting NaN or an out-of-range double to int is UB.
        // Matches the AVX2 path (max_pd/min_pd map NaN to bin 0 and +inf to bin 15).
        double pos = (data[i] - min_val) * scale;
        if (!(pos > 0.0)) pos = 0.0;
        else if (pos > 15.0) pos = 15.0;
        ++bins[static_cast<int>(pos)];
    }
}

#if AEGIS_SIMD_X86
void avx2_histogram_f64_dense(const double* data, size_t n, double min_val, double max_val, uint64_t bins[16]) noexcept {
    if (!data || n == 0 || !bins) return;
    const double span = max_val - min_val;
    if (!(span > 0.0) || !std::isfinite(span)) {
        bins[0] += n;
        return;
    }
    if (!cpu_supports_avx2() || n < 8) {
        scalar_histogram_f64_dense(data, n, min_val, max_val, bins);
        return;
    }

    const __m256d v_min = _mm256_set1_pd(min_val);
    const __m256d v_scale = _mm256_set1_pd(16.0 / span);
    const __m256d v_zero = _mm256_setzero_pd();
    const __m256d v_maxb = _mm256_set1_pd(15.0);

    size_t i = 0;
    alignas(16) int32_t idx_a[4]{};
    alignas(16) int32_t idx_b[4]{};
    for (; i + 8 <= n; i += 8) {
        __m256d a = _mm256_mul_pd(_mm256_sub_pd(_mm256_loadu_pd(data + i), v_min), v_scale);
        __m256d b = _mm256_mul_pd(_mm256_sub_pd(_mm256_loadu_pd(data + i + 4), v_min), v_scale);
        a = _mm256_min_pd(_mm256_max_pd(a, v_zero), v_maxb);
        b = _mm256_min_pd(_mm256_max_pd(b, v_zero), v_maxb);
        __m128i ia = _mm256_cvttpd_epi32(a);
        __m128i ib = _mm256_cvttpd_epi32(b);
        _mm_store_si128(reinterpret_cast<__m128i*>(idx_a), ia);
        _mm_store_si128(reinterpret_cast<__m128i*>(idx_b), ib);
        ++bins[idx_a[0]]; ++bins[idx_a[1]]; ++bins[idx_a[2]]; ++bins[idx_a[3]];
        ++bins[idx_b[0]]; ++bins[idx_b[1]]; ++bins[idx_b[2]]; ++bins[idx_b[3]];
    }
    if (i < n) {
        scalar_histogram_f64_dense(data + i, n - i, min_val, max_val, bins);
    }
}
#else
void avx2_histogram_f64_dense(const double* data, size_t n, double min_val, double max_val, uint64_t bins[16]) noexcept {
    scalar_histogram_f64_dense(data, n, min_val, max_val, bins);
}
#endif

void scalar_dot_centered_f64(
    const double* x, const double* y, size_t n,
    double mx, double my,
    double& out_sxy, double& out_sxx, double& out_syy) noexcept {
    if (!x || !y || n == 0) return;
    double sxy = 0.0, sxx = 0.0, syy = 0.0;
    for (size_t i = 0; i < n; ++i) {
        const double dx = x[i] - mx;
        const double dy = y[i] - my;
        sxy += dx * dy;
        sxx += dx * dx;
        syy += dy * dy;
    }
    out_sxy += sxy;
    out_sxx += sxx;
    out_syy += syy;
}

#if AEGIS_SIMD_X86
void avx2_dot_centered_f64(
    const double* x, const double* y, size_t n,
    double mx, double my,
    double& out_sxy, double& out_sxx, double& out_syy) noexcept {
    if (!x || !y || n == 0) return;
    if (!cpu_supports_avx2() || n < 8) {
        scalar_dot_centered_f64(x, y, n, mx, my, out_sxy, out_sxx, out_syy);
        return;
    }
    const __m256d v_mx = _mm256_set1_pd(mx);
    const __m256d v_my = _mm256_set1_pd(my);
    __m256d v_xy = _mm256_setzero_pd();
    __m256d v_xx = _mm256_setzero_pd();
    __m256d v_yy = _mm256_setzero_pd();

    size_t i = 0;
    for (; i + 4 <= n; i += 4) {
        const __m256d dx = _mm256_sub_pd(_mm256_loadu_pd(x + i), v_mx);
        const __m256d dy = _mm256_sub_pd(_mm256_loadu_pd(y + i), v_my);
        v_xy = _mm256_add_pd(v_xy, _mm256_mul_pd(dx, dy));
        v_xx = _mm256_add_pd(v_xx, _mm256_mul_pd(dx, dx));
        v_yy = _mm256_add_pd(v_yy, _mm256_mul_pd(dy, dy));
    }
    alignas(32) double xy[4]{}, xx[4]{}, yy[4]{};
    _mm256_store_pd(xy, v_xy);
    _mm256_store_pd(xx, v_xx);
    _mm256_store_pd(yy, v_yy);
    double sxy = xy[0] + xy[1] + xy[2] + xy[3];
    double sxx = xx[0] + xx[1] + xx[2] + xx[3];
    double syy = yy[0] + yy[1] + yy[2] + yy[3];
    for (; i < n; ++i) {
        const double dx = x[i] - mx;
        const double dy = y[i] - my;
        sxy += dx * dy;
        sxx += dx * dx;
        syy += dy * dy;
    }
    out_sxy += sxy;
    out_sxx += sxx;
    out_syy += syy;
}
#else
void avx2_dot_centered_f64(
    const double* x, const double* y, size_t n,
    double mx, double my,
    double& out_sxy, double& out_sxx, double& out_syy) noexcept {
    scalar_dot_centered_f64(x, y, n, mx, my, out_sxy, out_sxx, out_syy);
}
#endif

} // namespace aegis::simd
