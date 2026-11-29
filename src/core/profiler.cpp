#include "core/profiler.hpp"
#include "core/simd_kernels.hpp"
#include "core/tidy_engine.hpp"

#include <bit>
#include <algorithm>
#include <chrono>
#include <cmath>
#include <limits>
#include <map>
#include <unordered_map>

namespace aegis {

namespace {

constexpr size_t kExactQuantileCap = 65'536;
constexpr size_t kSampleTarget = 32'768;
constexpr size_t kMaxOutlierSamples = 200;

double quantile_from_sorted(const std::vector<double>& sorted, double p) noexcept {
    if (sorted.empty()) return 0.0;
    if (sorted.size() == 1) return sorted[0];
    const double idx = p * static_cast<double>(sorted.size() - 1);
    const size_t lo = static_cast<size_t>(idx);
    const size_t hi = std::min(lo + 1, sorted.size() - 1);
    const double frac = idx - static_cast<double>(lo);
    return sorted[lo] * (1.0 - frac) + sorted[hi] * frac;
}

uint64_t fnv1a_hash(uint64_t h, std::string_view sv) noexcept {
    for (unsigned char c : sv) {
        h ^= static_cast<uint64_t>(c);
        h *= 1099511628211ULL;
    }
    return h;
}

// Fast numeric extraction for dense columns without constructing CellValue per row
bool is_fast_dense_f64(const Column& col) noexcept {
    return !col.schema.encrypted &&
           col.schema.type == StrongType::Double &&
           col.formulas_map().empty() &&
           col.chunk_count() > 0;
}

bool is_fast_dense_i64(const Column& col) noexcept {
    return !col.schema.encrypted &&
           col.schema.type == StrongType::Int64 &&
           col.formulas_map().empty() &&
           col.chunk_count() > 0;
}

// Computes exact/sampled quartiles, MAD, and Top-5 from a sample buffer
void finalize_quantiles_and_mad(std::vector<double>& sample, ColumnProfile& prof) {
    if (sample.empty()) return;
    std::sort(sample.begin(), sample.end());
    prof.q1 = quantile_from_sorted(sample, 0.25);
    prof.median = quantile_from_sorted(sample, 0.50);
    prof.q3 = quantile_from_sorted(sample, 0.75);
    prof.iqr = prof.q3 - prof.q1;
    prof.iqr_lower = prof.q1 - 1.5 * prof.iqr;
    prof.iqr_upper = prof.q3 + 1.5 * prof.iqr;

    // Distinct count & Top-5 on sorted numeric sample (fast run-length scan)
    std::vector<std::pair<uint64_t, double>> freq;
    uint64_t distinct = 0;
    size_t i = 0;
    while (i < sample.size()) {
        size_t j = i + 1;
        while (j < sample.size() && sample[j] == sample[i]) ++j;
        ++distinct;
        const uint64_t cnt = static_cast<uint64_t>(j - i);
        if (freq.size() < 32 || cnt > freq.back().first) {
            freq.emplace_back(cnt, sample[i]);
            if (freq.size() > 64) {
                std::partial_sort(freq.begin(), freq.begin() + 5, freq.end(),
                                  [](const auto& a, const auto& b) { return a.first > b.first; });
                freq.resize(5);
            }
        }
        i = j;
    }
    prof.distinct_count = distinct;
    std::sort(freq.begin(), freq.end(), [](const auto& a, const auto& b) { return a.first > b.first; });
    const size_t top_n = std::min<size_t>(freq.size(), 5);
    prof.top_values.clear();
    for (size_t k = 0; k < top_n; ++k) {
        prof.top_values.push_back({format_double_roundtrip(freq[k].second), freq[k].first});
    }

    // MAD = median(|x - median|)
    std::vector<double> abs_dev(sample.size());
    for (size_t k = 0; k < sample.size(); ++k) {
        abs_dev[k] = std::abs(sample[k] - prof.median);
    }
    std::nth_element(abs_dev.begin(), abs_dev.begin() + abs_dev.size() / 2, abs_dev.end());
    prof.mad = abs_dev[abs_dev.size() / 2];
}

void compute_pearson_fast_pair(
    const Sheet& sh,
    uint32_t ca, uint32_t cb,
    double mean_a, double mean_b,
    double& out_r, uint64_t& out_n) {
    out_r = 0.0;
    out_n = 0;
    const Column& col_a = sh.columns[ca];
    const Column& col_b = sh.columns[cb];

    // Fast AVX2 chunk-aligned path when both columns are dense Double without formulas
    if (is_fast_dense_f64(col_a) && is_fast_dense_f64(col_b)) {
        std::map<uint64_t, const ColumnChunk*> map_b;
        col_b.for_each_chunk([&](uint64_t cid, const ColumnChunk& ch) { map_b[cid] = &ch; });

        // First compute exact paired means over shared rows (handles sparse alignment accurately)
        double sum_x = 0.0, sum_y = 0.0;
        uint64_t n = 0;
        bool all_full_aligned = true;
        col_a.for_each_chunk([&](uint64_t cid, const ColumnChunk& cha) {
            auto it = map_b.find(cid);
            if (it == map_b.end()) { all_full_aligned = false; return; }
            const ColumnChunk& chb = *it->second;
            if (cha.is_full() && chb.is_full()) {
                auto aa = simd::avx2_agg_f64_dense(cha.f64.data(), CHUNK_ROWS);
                auto ab = simd::avx2_agg_f64_dense(chb.f64.data(), CHUNK_ROWS);
                sum_x += aa.sum;
                sum_y += ab.sum;
                n += CHUNK_ROWS;
            } else {
                all_full_aligned = false;
                for (size_t w = 0; w < cha.present_bits.size(); ++w) {
                    uint64_t mask = cha.present_bits[w] & chb.present_bits[w];
                    while (mask) {
                        unsigned bit = static_cast<unsigned>(std::countr_zero(mask));
                        size_t idx = w * 64 + bit;
                        sum_x += cha.f64[idx];
                        sum_y += chb.f64[idx];
                        ++n;
                        mask &= (mask - 1ULL);
                    }
                }
            }
        });
        if (n < 2) return;
        // Means over the paired rows only: a column may have values in chunks the other one
        // lacks, and its whole-column mean would then bias r.
        (void)all_full_aligned;
        (void)mean_a;
        (void)mean_b;
        const double mx = sum_x / static_cast<double>(n);
        const double my = sum_y / static_cast<double>(n);
        double sxy = 0.0, sxx = 0.0, syy = 0.0;
        col_a.for_each_chunk([&](uint64_t cid, const ColumnChunk& cha) {
            auto it = map_b.find(cid);
            if (it == map_b.end()) return;
            const ColumnChunk& chb = *it->second;
            if (cha.is_full() && chb.is_full()) {
                simd::avx2_dot_centered_f64(cha.f64.data(), chb.f64.data(), CHUNK_ROWS, mx, my, sxy, sxx, syy);
            } else {
                for (size_t w = 0; w < cha.present_bits.size(); ++w) {
                    uint64_t mask = cha.present_bits[w] & chb.present_bits[w];
                    while (mask) {
                        unsigned bit = static_cast<unsigned>(std::countr_zero(mask));
                        size_t idx = w * 64 + bit;
                        double dx = cha.f64[idx] - mx;
                        double dy = chb.f64[idx] - my;
                        sxy += dx * dy;
                        sxx += dx * dx;
                        syy += dy * dy;
                        mask &= (mask - 1ULL);
                    }
                }
            }
        });
        out_n = n;
        const double denom = std::sqrt(sxx * syy);
        if (denom > 1e-15) {
            out_r = std::clamp(sxy / denom, -1.0, 1.0);
        }
        return;
    }

    // General path for Decimal128 / Int64 / Any / formula columns
    const uint64_t nrows = sh.max_row;
    const uint64_t stride = (nrows > 200'000) ? (nrows / 100'000) : 1;
    std::vector<double> xs, ys;
    xs.reserve(static_cast<size_t>(std::min<uint64_t>(nrows, 100'000)));
    ys.reserve(xs.capacity());
    double sum_x = 0.0, sum_y = 0.0;
    for (uint64_t r = 0; r < nrows; r += stride) {
        CellValue va = col_a.get_value(r);
        CellValue vb = col_b.get_value(r);
        if (va.is_numeric() && vb.is_numeric()) {
            double x = va.as_double().value_or(0.0);
            double y = vb.as_double().value_or(0.0);
            if (std::isfinite(x) && std::isfinite(y)) {
                xs.push_back(x);
                ys.push_back(y);
                sum_x += x;
                sum_y += y;
            }
        }
    }
    if (xs.size() < 2) return;
    const double mx = sum_x / static_cast<double>(xs.size());
    const double my = sum_y / static_cast<double>(ys.size());
    double sxy = 0.0, sxx = 0.0, syy = 0.0;
    simd::avx2_dot_centered_f64(xs.data(), ys.data(), xs.size(), mx, my, sxy, sxx, syy);
    out_n = xs.size();
    const double denom = std::sqrt(sxx * syy);
    if (denom > 1e-15) {
        out_r = std::clamp(sxy / denom, -1.0, 1.0);
    }
}

} // namespace

// ============================================================================
// SmartOutline O(log G) row mapping
// ============================================================================
uint64_t SmartOutline::visible_row_count(uint64_t total_sheet_rows) const noexcept {
    if (!active || groups.empty()) return total_sheet_rows;
    uint64_t hidden = 0;
    for (const auto& g : groups) {
        if (g.collapsed && g.count > 1) {
            hidden += (g.count - 1);
        }
    }
    return (total_sheet_rows > hidden) ? (total_sheet_rows - hidden) : 0;
}

SmartOutline::ViewRowMapping SmartOutline::map_view_row(uint64_t view_row) const noexcept {
    if (!active || groups.empty() || view_row < header_rows) {
        return {view_row, -1, false};
    }
    uint64_t cur_view = header_rows;
    for (size_t i = 0; i < groups.size(); ++i) {
        const auto& g = groups[i];
        const uint64_t span = g.collapsed ? 1ULL : g.count;
        if (view_row < cur_view + span) {
            if (g.collapsed) {
                return {g.start_row, static_cast<int>(i), true};
            }
            return {g.start_row + (view_row - cur_view), static_cast<int>(i), (view_row == cur_view)};
        }
        cur_view += span;
    }
    // Rows past the last group
    const uint64_t last_end = groups.back().end_row + 1;
    return {last_end + (view_row - cur_view), -1, false};
}

void SmartOutline::set_all_collapsed(bool collapsed) {
    for (auto& g : groups) g.collapsed = collapsed;
}

// ============================================================================
// ScientificProfiler
// ============================================================================
ColumnProfile ScientificProfiler::profile_column(const Sheet& sh, uint32_t col_idx, uint64_t start_row) {
    ColumnProfile prof;
    if (col_idx >= sh.columns.size()) return prof;
    const Column& col = sh.columns[col_idx];
    prof.col_idx = col_idx;
    prof.col_name = col.schema.name;
    prof.schema_type = col.schema.type;
    prof.unit = col.schema.unit.to_string();
    prof.total_rows = (sh.max_row > start_row) ? (sh.max_row - start_row) : 0;

    // Security invariant: NEVER decrypt or expose any statistic of an encrypted column!
    if (col.schema.encrypted) {
        prof.encrypted = true;
        prof.badge = "Encrypted (****)";
        return prof;
    }

    // Fast AVX2 path for dense Double columns (1M rows in ~6-10 ms!)
    if (start_row == 0 && is_fast_dense_f64(col)) {
        const bool avx2_ok = simd::cpu_supports_avx2();
        double sum = 0.0;
        double mn = std::numeric_limits<double>::infinity();
        double mx = -std::numeric_limits<double>::infinity();
        uint64_t cnt = 0;

        // Pass 1: AVX2 sum / min / max / count
        col.for_each_chunk([&](uint64_t, const ColumnChunk& ch) {
            if (ch.non_empty_count == 0) return;
            simd::SimdAggResult agg = ch.is_full()
                ? (avx2_ok ? simd::avx2_agg_f64_dense(ch.f64.data(), CHUNK_ROWS)
                           : simd::scalar_agg_f64_dense(ch.f64.data(), CHUNK_ROWS))
                : simd::agg_f64_masked(ch.f64.data(), ch.present_bits.data(), 0, CHUNK_ROWS);
            if (agg.count > 0) {
                sum += agg.sum;
                if (agg.min_val < mn) mn = agg.min_val;
                if (agg.max_val > mx) mx = agg.max_val;
                cnt += agg.count;
            }
        });

        prof.non_empty_count = cnt;
        prof.numeric_count = cnt;
        prof.null_count = (prof.total_rows > cnt) ? (prof.total_rows - cnt) : 0;
        prof.missing_pct = (prof.total_rows > 0) ? (100.0 * static_cast<double>(prof.null_count) / static_cast<double>(prof.total_rows)) : 0.0;
        if (cnt == 0) return prof;

        prof.has_numeric_stats = true;
        prof.used_avx2 = avx2_ok;
        prof.min_val = mn;
        prof.max_val = mx;
        prof.mean = sum / static_cast<double>(cnt);

        // Pass 2: AVX2 2-pass variance/skewness + 16-bin histogram + deterministic sample for quartiles/MAD
        double m2 = 0.0, m3 = 0.0;
        const bool exact_q = (cnt <= kExactQuantileCap);
        const uint64_t step = exact_q ? 1ULL : std::max<uint64_t>(1ULL, cnt / kSampleTarget);
        prof.distinct_is_approx = !exact_q;
        std::vector<double> sample;
        sample.reserve(exact_q ? static_cast<size_t>(cnt) : (kSampleTarget + 1024));
        uint64_t seen = 0;

        col.for_each_chunk([&](uint64_t, const ColumnChunk& ch) {
            if (ch.non_empty_count == 0) return;
            if (ch.is_full()) {
                simd::avx2_moments_f64_pass2(ch.f64.data(), CHUNK_ROWS, prof.mean, m2, m3);
                simd::avx2_histogram_f64_dense(ch.f64.data(), CHUNK_ROWS, mn, mx, prof.histogram.data());
                if (exact_q) {
                    sample.insert(sample.end(), ch.f64.begin(), ch.f64.end());
                } else {
                    for (size_t i = static_cast<size_t>((step - (seen % step)) % step); i < CHUNK_ROWS; i += static_cast<size_t>(step)) {
                        sample.push_back(ch.f64[i]);
                    }
                    seen += CHUNK_ROWS;
                }
            } else {
                const double span = mx - mn;
                const double scale = (span > 0.0) ? (16.0 / span) : 0.0;
                for (size_t w = 0; w < ch.present_bits.size(); ++w) {
                    uint64_t mask = ch.present_bits[w];
                    while (mask) {
                        unsigned bit = static_cast<unsigned>(std::countr_zero(mask));
                        double v = ch.f64[w * 64 + bit];
                        double d = v - prof.mean;
                        double d2 = d * d;
                        m2 += d2;
                        m3 += d2 * d;
                        int b = (span > 0.0) ? std::clamp(static_cast<int>((v - mn) * scale), 0, 15) : 0;
                        ++prof.histogram[static_cast<size_t>(b)];
                        if (exact_q || (seen % step == 0)) sample.push_back(v);
                        ++seen;
                        mask &= (mask - 1ULL);
                    }
                }
            }
        });

        const double variance = (cnt > 1) ? (m2 / static_cast<double>(cnt - 1)) : 0.0;
        prof.stddev = std::sqrt(std::max(0.0, variance));
        const double pop_sd = std::sqrt(std::max(0.0, m2 / static_cast<double>(cnt)));
        prof.skewness = (pop_sd > 1e-15) ? ((m3 / static_cast<double>(cnt)) / (pop_sd * pop_sd * pop_sd)) : 0.0;

        finalize_quantiles_and_mad(sample, prof);

        // Pass 3: Exact IQR & MAD outlier count + sample row indices
        const bool use_iqr = prof.iqr > 0.0;
        const bool use_mad = prof.mad > 1e-12;
        const double inv_mad = use_mad ? (0.67448975 / prof.mad) : 0.0;
        if (use_iqr || use_mad) {
            col.for_each_chunk([&](uint64_t cid, const ColumnChunk& ch) {
                const uint64_t base = cid * CHUNK_ROWS;
                if (ch.is_full()) {
                    const double* p = ch.f64.data();
                    for (size_t i = 0; i < CHUNK_ROWS; ++i) {
                        const double v = p[i];
                        bool is_iqr_out = use_iqr && (v < prof.iqr_lower || v > prof.iqr_upper);
                        bool is_mad_out = use_mad && (std::abs(v - prof.median) * inv_mad > 3.5);
                        if (is_iqr_out) ++prof.iqr_outlier_count;
                        if (is_mad_out) ++prof.mad_outlier_count;
                        if ((is_iqr_out || is_mad_out) && prof.outlier_sample_rows.size() < kMaxOutlierSamples) {
                            prof.outlier_sample_rows.push_back(base + i);
                        }
                    }
                } else {
                    for (size_t w = 0; w < ch.present_bits.size(); ++w) {
                        uint64_t mask = ch.present_bits[w];
                        while (mask) {
                            unsigned bit = static_cast<unsigned>(std::countr_zero(mask));
                            size_t idx = w * 64 + bit;
                            const double v = ch.f64[idx];
                            bool is_iqr_out = use_iqr && (v < prof.iqr_lower || v > prof.iqr_upper);
                            bool is_mad_out = use_mad && (std::abs(v - prof.median) * inv_mad > 3.5);
                            if (is_iqr_out) ++prof.iqr_outlier_count;
                            if (is_mad_out) ++prof.mad_outlier_count;
                            if ((is_iqr_out || is_mad_out) && prof.outlier_sample_rows.size() < kMaxOutlierSamples) {
                                prof.outlier_sample_rows.push_back(base + idx);
                            }
                            mask &= (mask - 1ULL);
                        }
                    }
                }
            });
        }
        return prof;
    }

    // General path (Int64 / Decimal128 / String / IsoDate / Bool / Any / Formulas)
    std::vector<double> nums;
    std::vector<uint64_t> num_rows;
    std::unordered_map<std::string, uint64_t> str_counts;
    const uint64_t max_r = sh.max_row;
    const uint64_t cap_rows = 200'000;
    const uint64_t stride = (prof.total_rows > cap_rows) ? (prof.total_rows / cap_rows) : 1;
    prof.distinct_is_approx = (stride > 1);

    for (uint64_t r = start_row; r < max_r; r += stride) {
        CellValue v = col.get_value(r);
        if (v.is_empty()) continue;
        ++prof.non_empty_count;
        if (v.is_error()) {
            ++prof.error_count;
        } else if (v.is_numeric()) {
            ++prof.numeric_count;
            double dv = v.as_double().value_or(0.0);
            if (std::isfinite(dv)) {
                nums.push_back(dv);
                num_rows.push_back(r);
            }
        } else if (v.is_date()) {
            ++prof.date_count;
            if (str_counts.size() < 50'000) ++str_counts[v.to_display_string(false)];
        } else if (v.is_bool()) {
            ++prof.bool_count;
            ++str_counts[std::get<bool>(v.data) ? "TRUE" : "FALSE"];
        } else if (v.is_string()) {
            ++prof.string_count;
            if (str_counts.size() < 50'000) ++str_counts[std::get<std::string>(v.data)];
        }
    }

    const uint64_t scanned_slots = (stride == 1) ? prof.total_rows : ((prof.total_rows + stride - 1) / stride);
    prof.null_count = (scanned_slots > prof.non_empty_count) ? (scanned_slots - prof.non_empty_count) : 0;
    prof.missing_pct = (scanned_slots > 0) ? (100.0 * static_cast<double>(prof.null_count) / static_cast<double>(scanned_slots)) : 0.0;

    if (!nums.empty()) {
        auto m = simd::avx2_moments_f64_dense(nums.data(), nums.size());
        prof.has_numeric_stats = true;
        prof.used_avx2 = m.used_avx2;
        prof.min_val = m.min_val;
        prof.max_val = m.max_val;
        prof.mean = m.mean;
        prof.stddev = m.stddev;
        prof.skewness = m.skewness;
        simd::avx2_histogram_f64_dense(nums.data(), nums.size(), m.min_val, m.max_val, prof.histogram.data());

        std::vector<double> sorted = nums;
        finalize_quantiles_and_mad(sorted, prof);

        for (size_t i = 0; i < nums.size(); ++i) {
            const double v = nums[i];
            const bool iqr_out = prof.iqr > 0.0 && (v < prof.iqr_lower || v > prof.iqr_upper);
            const bool mad_out = prof.mad > 1e-12 && (0.67448975 * std::abs(v - prof.median) / prof.mad > 3.5);
            if (iqr_out) ++prof.iqr_outlier_count;
            if (mad_out) ++prof.mad_outlier_count;
            if ((iqr_out || mad_out) && prof.outlier_sample_rows.size() < kMaxOutlierSamples) {
                prof.outlier_sample_rows.push_back(num_rows[i]);
            }
        }
    }

    if (!str_counts.empty()) {
        prof.distinct_count += str_counts.size();
        std::vector<TopValueEntry> tv;
        tv.reserve(str_counts.size());
        for (const auto& [k, cnt] : str_counts) tv.push_back({k, cnt});
        std::sort(tv.begin(), tv.end(), [](const auto& a, const auto& b) { return a.count > b.count; });
        if (tv.size() > 5) tv.resize(5);
        if (prof.top_values.empty() || prof.string_count >= prof.numeric_count) {
            prof.top_values = std::move(tv);
        }
    }

    return prof;
}

SheetProfile ScientificProfiler::profile_sheet(
    const Workbook& wb,
    std::string_view sheet_name,
    const ProfileOptions& opts) {
    using clock = std::chrono::steady_clock;
    const auto t0 = clock::now();

    SheetProfile rep;
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh) {
        rep.ok = false;
        rep.error = "Sheet not found: " + std::string(sheet_name);
        return rep;
    }
    rep.sheet = sh->name;
    rep.row_count = sh->max_row;
    rep.col_count = static_cast<uint32_t>(sh->columns.size());

    // 1. Per-column profiling (encrypted columns skipped & badged)
    rep.columns.reserve(sh->columns.size());
    std::vector<uint32_t> numeric_cols;
    for (uint32_t c = 0; c < rep.col_count; ++c) {
        ColumnProfile cp = profile_column(*sh, c, 0);
        if (!cp.encrypted && cp.has_numeric_stats && cp.non_empty_count >= 2) {
            numeric_cols.push_back(c);
        }
        rep.columns.push_back(std::move(cp));
    }

    // 2. Row-level duplicate detection (full row or key columns; encrypted columns strictly excluded!)
    if (opts.compute_duplicates && sh->max_row > 1 && sh->max_row <= opts.max_duplicate_scan_rows) {
        std::vector<uint32_t> scan_cols;
        if (!opts.key_cols.empty()) {
            for (uint32_t c : opts.key_cols) {
                if (c < rep.col_count && !sh->columns[c].schema.encrypted) scan_cols.push_back(c);
            }
        } else {
            for (uint32_t c = 0; c < rep.col_count; ++c) {
                if (!sh->columns[c].schema.encrypted) scan_cols.push_back(c);
            }
        }
        if (!scan_cols.empty()) {
            struct Bucket {
                std::string sig;
                uint64_t first_row = 0;
                uint64_t count = 0;
                std::vector<uint64_t> rows;
            };
            std::unordered_map<uint64_t, std::vector<Bucket>> table;
            table.reserve(static_cast<size_t>(std::min<uint64_t>(sh->max_row, 65'536)));

            for (uint64_t r = 0; r < sh->max_row; ++r) {
                bool any = false;
                std::string sig;
                for (uint32_t c : scan_cols) {
                    CellValue v = sh->columns[c].get_value(r);
                    if (!v.is_empty()) any = true;
                    sig += v.to_storage_string(false);
                    sig.push_back('\x1F');
                }
                if (!any) continue;
                uint64_t h = fnv1a_hash(14695981039346656037ULL, sig);
                auto& vec = table[h];
                bool matched = false;
                for (auto& b : vec) {
                    if (b.sig == sig) {
                        ++b.count;
                        ++rep.duplicate_row_count;
                        if (b.rows.size() < 10) b.rows.push_back(r);
                        matched = true;
                        break;
                    }
                }
                if (!matched) {
                    vec.push_back(Bucket{std::move(sig), r, 1, {r}});
                }
            }
            for (const auto& [_, vec] : table) {
                for (const auto& b : vec) {
                    if (b.count > 1) {
                        DuplicateCluster dc;
                        dc.first_row = b.first_row;
                        dc.count = b.count;
                        dc.sample_rows = b.rows;
                        // Preview first non-empty field
                        auto sep = b.sig.find('\x1F');
                        dc.key_preview = (sep != std::string::npos) ? b.sig.substr(0, std::min<size_t>(sep, 40)) : "";
                        rep.duplicate_clusters.push_back(std::move(dc));
                    }
                }
            }
            std::sort(rep.duplicate_clusters.begin(), rep.duplicate_clusters.end(),
                      [](const auto& a, const auto& b) { return a.count > b.count; });
            if (rep.duplicate_clusters.size() > 50) rep.duplicate_clusters.resize(50);
        }
    }

    // 3. Cross-column Pearson correlation matrix (non-encrypted numeric pairs)
    if (opts.compute_correlations && numeric_cols.size() >= 2) {
        const size_t max_cols = std::min<size_t>(numeric_cols.size(), 24);
        for (size_t i = 0; i < max_cols; ++i) {
            for (size_t j = i + 1; j < max_cols; ++j) {
                const uint32_t ca = numeric_cols[i];
                const uint32_t cb = numeric_cols[j];
                double r = 0.0;
                uint64_t n = 0;
                compute_pearson_fast_pair(*sh, ca, cb, rep.columns[ca].mean, rep.columns[cb].mean, r, n);
                if (n >= 2) {
                    rep.correlations.push_back(CorrelationEntry{
                        ca, cb, rep.columns[ca].col_name, rep.columns[cb].col_name, r, n
                    });
                }
            }
        }
        std::sort(rep.correlations.begin(), rep.correlations.end(),
                  [](const auto& a, const auto& b) { return std::abs(a.pearson_r) > std::abs(b.pearson_r); });
    }

    rep.elapsed_ms = std::chrono::duration<double, std::milli>(clock::now() - t0).count();
    return rep;
}

bool ScientificProfiler::populate_digest_sheet(Workbook& wb, const SheetProfile& profile) {
    if (!profile.ok || profile.sheet.empty()) return false;
    const std::string dname = digest_sheet_name(profile.sheet);
    wb.create_or_replace_sheet(dname, {
        ColumnSchema{"Column", StrongType::String, {}, false, "", 160},
        ColumnSchema{"Status / Type", StrongType::String, {}, false, "", 140},
        ColumnSchema{"Missing %", StrongType::Any, {}, false, "", 96},
        ColumnSchema{"Distinct", StrongType::Any, {}, false, "", 96},
        ColumnSchema{"Min", StrongType::Any, {}, false, "", 100},
        ColumnSchema{"Median", StrongType::Any, {}, false, "", 100},
        ColumnSchema{"Max", StrongType::Any, {}, false, "", 100},
        ColumnSchema{"StdDev", StrongType::Any, {}, false, "", 100},
        ColumnSchema{"Outliers (IQR/MAD)", StrongType::String, {}, false, "", 140}
    });
    Sheet* dig = wb.get_sheet(dname);
    if (!dig) return false;

    uint64_t r = 0;
    for (uint32_t c = 0; c < static_cast<uint32_t>(dig->columns.size()); ++c) {
        dig->columns[c].set_value(r, CellValue::from_string(dig->columns[c].schema.name));
    }
    ++r;

    for (const auto& cp : profile.columns) {
        dig->columns[0].set_value(r, CellValue::from_string(cp.col_name));
        if (cp.encrypted) {
            // Security invariant: ZERO stats, only Encrypted (****) badge
            dig->columns[1].set_value(r, CellValue::from_string("Encrypted (****)"));
            for (uint32_t c = 2; c < 9; ++c) dig->columns[c].set_value(r, CellValue::from_string("****"));
        } else {
            dig->columns[1].set_value(r, CellValue::from_string(std::string(to_string(cp.schema_type))));
            dig->columns[2].set_value(r, CellValue::from_double(std::round(cp.missing_pct * 100.0) / 100.0));
            dig->columns[3].set_value(r, CellValue::from_int(static_cast<int64_t>(cp.distinct_count)));
            if (cp.has_numeric_stats) {
                dig->columns[4].set_value(r, CellValue::from_double(cp.min_val));
                dig->columns[5].set_value(r, CellValue::from_double(cp.median));
                dig->columns[6].set_value(r, CellValue::from_double(cp.max_val));
                dig->columns[7].set_value(r, CellValue::from_double(cp.stddev));
                dig->columns[8].set_value(r, CellValue::from_string(
                    std::to_string(cp.iqr_outlier_count) + " / " + std::to_string(cp.mad_outlier_count)));
            }
        }
        ++r;
    }

    ++r; // blank separator
    dig->columns[0].set_value(r, CellValue::from_string("Duplicate Rows"));
    dig->columns[1].set_value(r, CellValue::from_int(static_cast<int64_t>(profile.duplicate_row_count)));
    dig->columns[2].set_value(r, CellValue::from_string("Clusters: " + std::to_string(profile.duplicate_clusters.size())));
    ++r;

    if (!profile.correlations.empty()) {
        dig->columns[0].set_value(r, CellValue::from_string("Top Correlations"));
        dig->columns[1].set_value(r, CellValue::from_string("Col A"));
        dig->columns[2].set_value(r, CellValue::from_string("Col B"));
        dig->columns[3].set_value(r, CellValue::from_string("Pearson r"));
        ++r;
        const size_t shown = std::min<size_t>(profile.correlations.size(), 10);
        for (size_t i = 0; i < shown; ++i) {
            const auto& corr = profile.correlations[i];
            dig->columns[1].set_value(r, CellValue::from_string(corr.name_a));
            dig->columns[2].set_value(r, CellValue::from_string(corr.name_b));
            dig->columns[3].set_value(r, CellValue::from_double(std::round(corr.pearson_r * 10000.0) / 10000.0));
            ++r;
        }
    }

    dig->max_row = r;
    dig->frozen_rows = 1;
    dig->layer_link = LayerLink{SheetLayer::Digest, profile.sheet, false};
    return true;
}

SmartOutline ScientificProfiler::build_smart_outline(
    const Workbook& wb,
    std::string_view sheet_name,
    uint32_t group_col,
    uint64_t header_rows,
    bool initially_collapsed) {
    SmartOutline out;
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh || group_col >= sh->columns.size() || sh->max_row <= header_rows) return out;
    if (sh->columns[group_col].schema.encrypted) return out; // Fail-closed: never group by encrypted column

    // Find first non-encrypted numeric column (different from group_col) to summarize in group headers
    uint32_t val_col = UINT32_MAX;
    for (uint32_t c = 0; c < static_cast<uint32_t>(sh->columns.size()); ++c) {
        if (c == group_col || sh->columns[c].schema.encrypted) continue;
        auto t = sh->columns[c].schema.type;
        if (t == StrongType::Decimal128 || t == StrongType::Double || t == StrongType::Int64) {
            val_col = c;
            break;
        }
        if (t == StrongType::Any && sh->max_row > header_rows && sh->columns[c].get_value(header_rows).is_numeric()) {
            val_col = c;
            break;
        }
    }

    out.active = true;
    out.sheet = sh->name;
    out.group_col = group_col;
    out.value_col = val_col;
    out.header_rows = header_rows;

    const Column& gcol = sh->columns[group_col];
    const Column* vcol = (val_col < sh->columns.size()) ? &sh->columns[val_col] : nullptr;

    uint64_t r = header_rows;
    while (r < sh->max_row) {
        std::string cur_lbl = gcol.get_value(r).to_display_string(false);
        OutlineGroup grp;
        grp.start_row = r;
        grp.label = cur_lbl.empty() ? "(빈 값)" : cur_lbl;
        grp.collapsed = initially_collapsed;
        double num_sum = 0.0;
        uint64_t num_cnt = 0;

        while (r < sh->max_row) {
            std::string next_lbl = gcol.get_value(r).to_display_string(false);
            if (next_lbl != cur_lbl) break;
            if (vcol) {
                CellValue vv = vcol->get_value(r);
                if (vv.is_numeric()) {
                    double dv = vv.as_double().value_or(0.0);
                    num_sum += dv;
                    std::optional<Decimal128> dec = vv.as_decimal();
                    if (!dec) dec = Decimal128::from_double(dv);
                    if (dec) {
                        if (auto next = grp.sum.checked_add(*dec)) grp.sum = *next;
                    }
                    ++num_cnt;
                }
            }
            ++r;
        }
        grp.end_row = r - 1;
        grp.count = grp.end_row - grp.start_row + 1;
        if (num_cnt > 0) {
            grp.has_numeric_agg = true;
            grp.avg = num_sum / static_cast<double>(num_cnt);
        }
        out.groups.push_back(std::move(grp));
    }

    return out;
}

KpiSummary ScientificProfiler::compute_kpi_summary(
    const Workbook& wb,
    std::string_view sheet_name,
    CellCoord sel_start,
    CellCoord sel_end,
    const SheetProfile* cached_profile) {
    KpiSummary kpi;
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh || sh->columns.empty()) return kpi;

    const bool single_cell = (sel_start == sel_end);
    const uint32_t c0 = std::min<uint32_t>(sel_start.col, static_cast<uint32_t>(sh->columns.size() - 1));
    const uint32_t c1 = std::min<uint32_t>(sel_end.col, static_cast<uint32_t>(sh->columns.size() - 1));
    const uint64_t r0 = single_cell ? 0ULL : sel_start.row;
    const uint64_t r1 = single_cell ? (sh->max_row > 0 ? sh->max_row - 1 : 0ULL)
                                    : std::min<uint64_t>(sel_end.row, sh->max_row > 0 ? sh->max_row - 1 : 0ULL);

    kpi.scope_label = single_cell
        ? ("열 " + sh->columns[c0].schema.name)
        : (sel_start.to_a1() + ":" + sel_end.to_a1());

    // Fail-closed: if any column in scope is encrypted, redact
    for (uint32_t c = c0; c <= c1; ++c) {
        if (sh->columns[c].schema.encrypted) {
            kpi.encrypted_redacted = true;
            kpi.row_count = (sh->max_row > 0 && r1 >= r0) ? (r1 - r0 + 1) : 0;
            return kpi;
        }
    }

    const bool filtered = sh->filter.active;
    if (sh->max_row == 0 || r1 < r0) return kpi;

    // Fast path: unfiltered single-column full-column scope using AVX2 aggregate + cached profile
    if (single_cell && !filtered) {
        const Column& col = sh->columns[c0];
        kpi.row_count = sh->max_row;
        kpi.unit = col.schema.unit.to_string();
        if (cached_profile && cached_profile->sheet == sh->name && c0 < cached_profile->columns.size()) {
            const auto& cp = cached_profile->columns[c0];
            kpi.missing_count = cp.null_count;
            kpi.outlier_count = cp.iqr_outlier_count;
            kpi.numeric_count = cp.numeric_count;
            if (cp.has_numeric_stats) {
                kpi.has_median = true;
                kpi.median = cp.median;
            }
        }
        auto agg = col.aggregate_range(0, sh->max_row - 1, true);
        if (agg.error == ErrorCode::None && agg.count > 0) {
            kpi.has_sum = true;
            kpi.numeric_count = agg.count;
            kpi.sum_double = agg.sum;
            kpi.sum_dec = agg.used_decimal ? agg.dec_sum : Decimal128::from_double(agg.sum).value_or(Decimal128{});
            kpi.missing_count = (sh->max_row > agg.count) ? (sh->max_row - agg.count) : 0;
        }
        if (!kpi.has_median && kpi.numeric_count > 0) {
            // Bounded uniform sample for instant median even on 500k rows
            const uint64_t step = (sh->max_row > 16384) ? (sh->max_row / 8192) : 1;
            std::vector<double> sample;
            sample.reserve(8192);
            for (uint64_t r = 0; r < sh->max_row; r += step) {
                CellValue v = col.get_value(r);
                if (v.is_numeric()) sample.push_back(v.as_double().value_or(0.0));
            }
            if (!sample.empty()) {
                std::nth_element(sample.begin(), sample.begin() + sample.size() / 2, sample.end());
                kpi.has_median = true;
                kpi.median = sample[sample.size() / 2];
            }
        }
        return kpi;
    }

    // General selection or filtered-rows path (bounded sampling for median so 500k rows stay < 5ms)
    const uint64_t total_span = r1 - r0 + 1;
    const uint64_t sample_step = (total_span > 16384) ? (total_span / 8192) : 1;
    std::vector<double> sample;
    sample.reserve(static_cast<size_t>(std::min<uint64_t>(total_span, 16384)));

    const ColumnProfile* col0_prof = (c0 == c1 && cached_profile && cached_profile->sheet == sh->name &&
                                      c0 < cached_profile->columns.size())
                                         ? &cached_profile->columns[c0]
                                         : nullptr;
    if (c0 == c1) kpi.unit = sh->columns[c0].schema.unit.to_string();

    for (uint64_t r = r0; r <= r1; ++r) {
        if (filtered && wb.row_hidden(*sh, r)) continue;
        ++kpi.row_count;
        for (uint32_t c = c0; c <= c1; ++c) {
            CellValue v = sh->columns[c].get_value(r);
            if (v.is_empty()) {
                ++kpi.missing_count;
                continue;
            }
            if (v.is_numeric()) {
                ++kpi.numeric_count;
                kpi.has_sum = true;
                const double dv = v.as_double().value_or(0.0);
                kpi.sum_double += dv;
                std::optional<Decimal128> dec = v.as_decimal();
                if (!dec) dec = Decimal128::from_double(dv);
                if (dec) {
                    if (auto next = kpi.sum_dec.checked_add(*dec)) kpi.sum_dec = *next;
                }
                if (((r - r0) % sample_step) == 0 && sample.size() < 16384) sample.push_back(dv);
                if (col0_prof && col0_prof->is_numeric_outlier(dv)) ++kpi.outlier_count;
            }
        }
    }
    if (!sample.empty()) {
        std::nth_element(sample.begin(), sample.begin() + sample.size() / 2, sample.end());
        kpi.has_median = true;
        kpi.median = sample[sample.size() / 2];
    }
    return kpi;
}

} // namespace aegis
