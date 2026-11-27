#include "core/simd_kernels.hpp"

#include <algorithm>
#include <bit>
#include <immintrin.h>
#include <limits>

#ifdef _MSC_VER
#include <intrin.h>
#endif

namespace aegis::simd {

bool cpu_supports_avx2() noexcept {
    static const bool supported = []() noexcept -> bool {
#ifdef _MSC_VER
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

int64_t scalar_sum_i64_dense(const int64_t* data, size_t n) noexcept {
    if (!data || n == 0) return 0;
    uint64_t sum = 0;
    for (size_t i = 0; i < n; ++i) {
        sum += static_cast<uint64_t>(data[i]);
    }
    return static_cast<int64_t>(sum);
}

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

} // namespace aegis::simd
