#include "core/storage.hpp"

#include <algorithm>
#include <bit>
#include <cstring>
#include <limits>
#include <random>

namespace aegis {

std::string generate_column_uid() {
    static constexpr char kHex[] = "0123456789abcdef";
    std::random_device rd;
    std::string out;
    out.reserve(32);
    for (int i = 0; i < 4; ++i) {
        uint32_t w = rd();
        for (int k = 0; k < 8; ++k) {
            out.push_back(kHex[w & 0xF]);
            w >>= 4;
        }
    }
    return out;
}

Column Column::clone() const {
    Column c(schema);
    for (const auto& [cid, ch] : chunks_) {
        c.chunks_.emplace(cid, std::make_unique<ColumnChunk>(*ch));
    }
    c.formulas_ = formulas_;
    c.compiled_formulas_ = compiled_formulas_;
    c.computed_cache_ = computed_cache_;
    c.encrypted_blobs_ = encrypted_blobs_;
    c.spill_cache_ = spill_cache_;
    return c;
}

bool Column::has_real_cell(uint64_t row) const noexcept {
    if (formulas_.count(row) || encrypted_blobs_.count(row)) return true;
    const ColumnChunk* ch = find_chunk(row / CHUNK_ROWS);
    return ch && ch->is_present(static_cast<size_t>(row % CHUNK_ROWS));
}

uint64_t Column::cell_count() const noexcept {
    uint64_t n = formulas_.size() + encrypted_blobs_.size();
    for (const auto& [_, ch] : chunks_) n += ch->non_empty_count;
    return n;
}

ColumnChunk::ColumnChunk(StrongType type) {
    switch (type) {
        case StrongType::Double:
            f64.assign(CHUNK_ROWS, 0.0);
            break;
        case StrongType::Int64:
            i64.assign(CHUNK_ROWS, 0);
            break;
        case StrongType::Decimal128:
            dec.assign(CHUNK_ROWS, Decimal128{});
            break;
        case StrongType::String:
            str.resize(CHUNK_ROWS);
            break;
        case StrongType::IsoDate:
            date.assign(CHUNK_ROWS, IsoDate{});
            break;
        case StrongType::Bool:
            bl.assign(CHUNK_ROWS, 0);
            break;
        case StrongType::Any:
        default:
            any_kind.assign(CHUNK_ROWS, static_cast<uint8_t>(AnyKind::Empty));
            any_word.assign(CHUNK_ROWS, 0);
            break;
    }
}

namespace {

// Only a value with no unit at all fits the compact slots; anything else keeps its full CellValue
bool unitless(const Unit& u) noexcept {
    return u.mass == 0 && u.length == 0 && u.time == 0 && u.temp == 0 && u.currency == CurrencyCode::None &&
           u.currency_exp == 0 && u.scale_to_base == 1.0 && u.symbol.empty();
}

// IsoDate packed into 64 bits: year (24-bit signed), month (4), day (5), secs + 1 (18)
std::optional<uint64_t> pack_date(const IsoDate& d) noexcept {
    if (d.year < -(1 << 23) || d.year >= (1 << 23) || d.month > 15 || d.day > 31 || d.secs < -1 || d.secs >= (1 << 18) - 1)
        return std::nullopt;
    return (static_cast<uint64_t>(static_cast<uint32_t>(d.year) & 0xFFFFFFu) << 27) |
           (static_cast<uint64_t>(d.month) << 23) | (static_cast<uint64_t>(d.day) << 18) |
           static_cast<uint64_t>(d.secs + 1);
}

IsoDate unpack_date(uint64_t w) noexcept {
    IsoDate d;
    int32_t y = static_cast<int32_t>((w >> 27) & 0xFFFFFFu);
    if (y & 0x800000) y -= 0x1000000; // sign-extend 24 bits
    d.year = y;
    d.month = static_cast<uint8_t>((w >> 23) & 0xF);
    d.day = static_cast<uint8_t>((w >> 18) & 0x1F);
    d.secs = static_cast<int32_t>(w & 0x3FFFF) - 1;
    return d;
}

} // namespace

CellValue ColumnChunk::any_get(size_t local) const {
    if (local >= any_kind.size()) return CellValue::empty();
    const uint64_t w = any_word[local];
    switch (static_cast<AnyKind>(any_kind[local])) {
        case AnyKind::Empty: return CellValue::empty();
        case AnyKind::Int: return CellValue::from_int(static_cast<int64_t>(w));
        case AnyKind::Double: return CellValue::from_double(std::bit_cast<double>(w));
        case AnyKind::Text: return CellValue::from_string(any_str[local]);
        case AnyKind::Date: return CellValue::from_date(unpack_date(w));
        case AnyKind::Bool: return CellValue::from_bool(w != 0);
        case AnyKind::Error: return CellValue::from_error(static_cast<ErrorCode>(w));
        case AnyKind::Object: return any_obj[local];
    }
    return CellValue::empty();
}

void ColumnChunk::any_clear(size_t local) {
    if (local >= any_kind.size()) return;
    const auto kind = static_cast<AnyKind>(any_kind[local]);
    if (kind == AnyKind::Text) std::string().swap(any_str[local]);
    else if (kind == AnyKind::Object) any_obj[local] = CellValue::empty();
    any_kind[local] = static_cast<uint8_t>(AnyKind::Empty);
    any_word[local] = 0;
}

void ColumnChunk::any_set(size_t local, const CellValue& v) {
    if (any_kind.empty()) { // a chunk created for another type: give it the Any slots
        any_kind.assign(CHUNK_ROWS, static_cast<uint8_t>(AnyKind::Empty));
        any_word.assign(CHUNK_ROWS, 0);
    }
    any_clear(local);
    AnyKind kind = AnyKind::Object;
    uint64_t w = 0;
    if (v.is_empty()) {
        kind = AnyKind::Empty;
    } else if (unitless(v.unit)) {
        if (const auto* i = std::get_if<int64_t>(&v.data)) {
            kind = AnyKind::Int, w = static_cast<uint64_t>(*i);
        } else if (const auto* d = std::get_if<double>(&v.data)) {
            kind = AnyKind::Double, w = std::bit_cast<uint64_t>(*d);
        } else if (const auto* s = std::get_if<std::string>(&v.data)) {
            if (any_str.empty()) any_str.resize(CHUNK_ROWS);
            any_str[local] = *s;
            kind = AnyKind::Text;
        } else if (const auto* dt = std::get_if<IsoDate>(&v.data)) {
            if (auto p = pack_date(*dt)) kind = AnyKind::Date, w = *p;
        } else if (const auto* b = std::get_if<bool>(&v.data)) {
            kind = AnyKind::Bool, w = *b ? 1 : 0;
        } else if (const auto* e = std::get_if<ErrorCode>(&v.data)) {
            kind = AnyKind::Error, w = static_cast<uint64_t>(*e);
        }
    }
    if (kind == AnyKind::Object) {
        if (any_obj.empty()) any_obj.resize(CHUNK_ROWS);
        any_obj[local] = v;
    }
    any_kind[local] = static_cast<uint8_t>(kind);
    any_word[local] = w;
}

void ColumnChunk::set_present(size_t local_row, bool present) noexcept {
    const size_t word = local_row >> 6;
    const uint64_t bit = 1ULL << (local_row & 63);
    const bool was_present = (present_bits[word] & bit) != 0;
    if (present && !was_present) {
        present_bits[word] |= bit;
        ++non_empty_count;
    } else if (!present && was_present) {
        present_bits[word] &= ~bit;
        if (non_empty_count > 0) --non_empty_count;
    }
}

size_t ColumnChunk::memory_bytes() const noexcept {
    size_t bytes = sizeof(*this);
    bytes += f64.capacity() * sizeof(double);
    bytes += i64.capacity() * sizeof(int64_t);
    bytes += dec.capacity() * sizeof(Decimal128);
    bytes += date.capacity() * sizeof(IsoDate);
    bytes += bl.capacity() * sizeof(uint8_t);
    bytes += any_kind.capacity() + any_word.capacity() * sizeof(uint64_t);
    bytes += any_obj.capacity() * sizeof(CellValue);
    bytes += str.capacity() * sizeof(std::string) + any_str.capacity() * sizeof(std::string);
    for (const auto* pool : {&str, &any_str})
        for (const auto& s : *pool) {
            if (s.capacity() > 15) bytes += s.capacity();
        }
    return bytes;
}

ColumnChunk& Column::get_or_create_chunk(uint64_t chunk_id) {
    auto it = chunks_.find(chunk_id);
    if (it != chunks_.end()) return *it->second;
    auto inserted = chunks_.emplace(chunk_id, std::make_unique<ColumnChunk>(schema.type));
    return *inserted.first->second;
}

const ColumnChunk* Column::find_chunk(uint64_t chunk_id) const noexcept {
    auto it = chunks_.find(chunk_id);
    return (it == chunks_.end()) ? nullptr : it->second.get();
}

void Column::prune_chunk_if_empty(uint64_t chunk_id) {
    auto it = chunks_.find(chunk_id);
    if (it != chunks_.end() && it->second->non_empty_count == 0) {
        chunks_.erase(it);
    }
}

bool Column::has_formula(uint64_t row) const noexcept {
    return formulas_.find(row) != formulas_.end();
}

std::optional<std::string> Column::get_formula(uint64_t row) const {
    auto it = formulas_.find(row);
    if (it == formulas_.end()) return std::nullopt;
    return it->second;
}

std::shared_ptr<const CompiledFormula> Column::get_compiled_formula(uint64_t row) const {
    auto it = compiled_formulas_.find(row);
    if (it == compiled_formulas_.end()) return nullptr;
    return it->second;
}

void Column::set_value(uint64_t row, const CellValue& val) {
    formulas_.erase(row);
    compiled_formulas_.erase(row);
    computed_cache_.erase(row);

    const uint64_t chunk_id = row / CHUNK_ROWS;
    const size_t local = static_cast<size_t>(row % CHUNK_ROWS);

    if (val.is_empty()) {
        auto* ch = const_cast<ColumnChunk*>(find_chunk(chunk_id));
        if (ch) {
            ch->set_present(local, false);
            if (schema.type == StrongType::String && local < ch->str.size()) ch->str[local].clear();
            if (schema.type == StrongType::Any) ch->any_clear(local);
            prune_chunk_if_empty(chunk_id);
        }
        return;
    }

    auto& ch = get_or_create_chunk(chunk_id);
    ch.set_present(local, true);

    switch (schema.type) {
        case StrongType::Double:
            ch.f64[local] = val.as_double().value_or(0.0);
            break;
        case StrongType::Int64:
            if (val.is_int()) ch.i64[local] = std::get<int64_t>(val.data);
            else ch.i64[local] = static_cast<int64_t>(val.as_double().value_or(0.0));
            break;
        case StrongType::Decimal128:
            ch.dec[local] = val.as_decimal().value_or(Decimal128{});
            break;
        case StrongType::String:
            ch.str[local] = val.is_string() ? std::get<std::string>(val.data) : val.to_raw_string();
            break;
        case StrongType::IsoDate:
            ch.date[local] = val.is_date() ? std::get<IsoDate>(val.data) : IsoDate{};
            break;
        case StrongType::Bool:
            ch.bl[local] = (val.is_bool() && std::get<bool>(val.data)) ? 1 : 0;
            break;
        case StrongType::Any:
        default:
            ch.any_set(local, val);
            break;
    }
}

void Column::set_formula(uint64_t row, std::string raw_formula, std::shared_ptr<const CompiledFormula> compiled) {
    // Remove non-formula raw value if previously present
    const uint64_t chunk_id = row / CHUNK_ROWS;
    if (auto* ch = const_cast<ColumnChunk*>(find_chunk(chunk_id))) {
        ch->set_present(static_cast<size_t>(row % CHUNK_ROWS), false);
        prune_chunk_if_empty(chunk_id);
    }
    formulas_[row] = std::move(raw_formula);
    compiled_formulas_[row] = std::move(compiled);
}

void Column::set_computed_value(uint64_t row, const CellValue& val) {
    computed_cache_[row] = val;
}

void Column::clear_cell(uint64_t row) {
    formulas_.erase(row);
    compiled_formulas_.erase(row);
    computed_cache_.erase(row);
    encrypted_blobs_.erase(row);

    const uint64_t chunk_id = row / CHUNK_ROWS;
    const size_t local = static_cast<size_t>(row % CHUNK_ROWS);
    if (auto* ch = const_cast<ColumnChunk*>(find_chunk(chunk_id))) {
        ch->set_present(local, false);
        if (schema.type == StrongType::String && local < ch->str.size()) ch->str[local].clear();
        if (schema.type == StrongType::Any) ch->any_clear(local);
        prune_chunk_if_empty(chunk_id);
    }
}

CellValue Column::get_raw_non_formula_value(uint64_t row) const {
    const uint64_t chunk_id = row / CHUNK_ROWS;
    const size_t local = static_cast<size_t>(row % CHUNK_ROWS);
    const ColumnChunk* ch = find_chunk(chunk_id);
    if (!ch || !ch->is_present(local)) {
        return CellValue::empty();
    }
    switch (schema.type) {
        case StrongType::Double:
            return CellValue::from_double(ch->f64[local], schema.unit);
        case StrongType::Int64:
            return CellValue::from_int(ch->i64[local], schema.unit);
        case StrongType::Decimal128:
            return CellValue::from_decimal(ch->dec[local], schema.unit);
        case StrongType::String:
            return CellValue::from_string(ch->str[local]);
        case StrongType::IsoDate:
            return CellValue::from_date(ch->date[local]);
        case StrongType::Bool:
            return CellValue::from_bool(ch->bl[local] != 0);
        case StrongType::Any:
        default:
            return ch->any_get(local);
    }
}

CellValue Column::get_value(uint64_t row) const {
    if (auto it = formulas_.find(row); it != formulas_.end()) {
        if (auto cit = computed_cache_.find(row); cit != computed_cache_.end()) {
            return cit->second;
        }
        return CellValue::empty();
    }
    CellValue raw = get_raw_non_formula_value(row);
    if (raw.is_empty() && !spill_cache_.empty()) {
        if (auto sit = spill_cache_.find(row); sit != spill_cache_.end()) return sit->second;
    }
    return raw;
}

void Column::set_encrypted_blob(uint64_t row, EncryptedCellBlob blob) {
    clear_cell(row);
    encrypted_blobs_[row] = std::move(blob);
}

const EncryptedCellBlob* Column::get_encrypted_blob(uint64_t row) const noexcept {
    auto it = encrypted_blobs_.find(row);
    return (it == encrypted_blobs_.end()) ? nullptr : &it->second;
}

void Column::clear_encrypted_blob(uint64_t row) {
    encrypted_blobs_.erase(row);
}

std::vector<uint64_t> Column::encrypted_rows() const {
    std::vector<uint64_t> rows;
    rows.reserve(encrypted_blobs_.size());
    for (const auto& [r, _] : encrypted_blobs_) {
        rows.push_back(r);
    }
    std::sort(rows.begin(), rows.end());
    return rows;
}

void Column::bulk_load_doubles(uint64_t start_row, std::span<const double> values) {
    if (values.empty()) return;
    if (schema.type != StrongType::Double && schema.type != StrongType::Any) {
        for (size_t i = 0; i < values.size(); ++i) {
            set_value(start_row + i, CellValue::from_double(values[i], schema.unit));
        }
        return;
    }

    size_t idx = 0;
    const size_t total = values.size();
    while (idx < total) {
        const uint64_t row = start_row + idx;
        const uint64_t chunk_id = row / CHUNK_ROWS;
        const size_t local = static_cast<size_t>(row % CHUNK_ROWS);
        const size_t take = std::min(total - idx, static_cast<size_t>(CHUNK_ROWS) - local);

        auto& ch = get_or_create_chunk(chunk_id);
        if (schema.type == StrongType::Double) {
            if (local == 0 && take == CHUNK_ROWS) {
                std::memcpy(ch.f64.data(), values.data() + idx, take * sizeof(double));
                ch.present_bits.fill(~0ULL);
                ch.non_empty_count = static_cast<uint32_t>(CHUNK_ROWS);
            } else {
                for (size_t j = 0; j < take; ++j) {
                    ch.f64[local + j] = values[idx + j];
                    ch.set_present(local + j, true);
                }
            }
        } else {
            for (size_t j = 0; j < take; ++j) {
                ch.any_set(local + j, CellValue::from_double(values[idx + j], schema.unit));
                ch.set_present(local + j, true);
            }
        }
        idx += take;
    }
}

void Column::bulk_load_ints(uint64_t start_row, std::span<const int64_t> values) {
    if (values.empty()) return;
    if (schema.type != StrongType::Int64 && schema.type != StrongType::Any) {
        for (size_t i = 0; i < values.size(); ++i) {
            set_value(start_row + i, CellValue::from_int(values[i], schema.unit));
        }
        return;
    }

    size_t idx = 0;
    const size_t total = values.size();
    while (idx < total) {
        const uint64_t row = start_row + idx;
        const uint64_t chunk_id = row / CHUNK_ROWS;
        const size_t local = static_cast<size_t>(row % CHUNK_ROWS);
        const size_t take = std::min(total - idx, static_cast<size_t>(CHUNK_ROWS) - local);

        auto& ch = get_or_create_chunk(chunk_id);
        if (schema.type == StrongType::Int64) {
            if (local == 0 && take == CHUNK_ROWS) {
                std::memcpy(ch.i64.data(), values.data() + idx, take * sizeof(int64_t));
                ch.present_bits.fill(~0ULL);
                ch.non_empty_count = static_cast<uint32_t>(CHUNK_ROWS);
            } else {
                for (size_t j = 0; j < take; ++j) {
                    ch.i64[local + j] = values[idx + j];
                    ch.set_present(local + j, true);
                }
            }
        } else {
            for (size_t j = 0; j < take; ++j) {
                ch.any_set(local + j, CellValue::from_int(values[idx + j], schema.unit));
                ch.set_present(local + j, true);
            }
        }
        idx += take;
    }
}

void Column::visit_numbers(uint64_t first, uint64_t last, const std::function<void(double)>& visit) const {
    if (first > last || schema.encrypted) return;
    auto add = [&](const CellValue& v) {
        if (v.is_numeric()) visit(*v.as_double());
    };
    if (last - first < CHUNK_ROWS) {
        for (uint64_t i = 0; i <= last - first; ++i)
            add(get_value(first + i));
        return;
    }
    for (auto it = chunks_.lower_bound(first / CHUNK_ROWS); it != chunks_.end() && it->first <= last / CHUNK_ROWS; ++it) {
        const uint64_t start = it->first * CHUNK_ROWS;
        for (uint64_t i = 0; i < CHUNK_ROWS; ++i)
            if (it->second->is_present(i) && start + i >= first && start + i <= last) add(get_raw_non_formula_value(start + i));
    }
    for (const auto& [r, v] : computed_cache_)
        if (r >= first && r <= last) add(v);
    for (const auto& [r, v] : spill_cache_)
        if (r >= first && r <= last && !has_real_cell(r)) add(v);
}

RangeAggResult Column::aggregate_range(uint64_t r0, uint64_t r1, bool use_avx2) const {
    RangeAggResult out{};
    out.unit = schema.unit;
    if (r0 > r1) return out;

    if (schema.encrypted) {
        out.error = ErrorCode::SecurityBlocked;
        return out;
    }

    // Only plain numeric storage has a columnar summary that matches SUM/MIN/MAX/COUNT cell by cell
    if (schema.type != StrongType::Double && schema.type != StrongType::Int64 &&
        schema.type != StrongType::Decimal128 && schema.type != StrongType::Any) {
        out.needs_general = true;
        return out;
    }
    // A value that is a date or carries its own unit (Any cells, formula results) is counted and
    // unit-checked by the general function, never summed blindly under the column's unit
    auto exact_here = [&](const CellValue& v) {
        if (v.is_date()) return false;
        if (v.is_numeric() && !(v.unit == schema.unit)) return false;
        return true;
    };

    const uint64_t first_chunk = r0 / CHUNK_ROWS;
    const uint64_t last_chunk = r1 / CHUNK_ROWS;
    const bool avx2_ok = use_avx2 && simd::cpu_supports_avx2();

    double mn = std::numeric_limits<double>::infinity();
    double mx = -std::numeric_limits<double>::infinity();
    double sum = 0.0;
    uint64_t count = 0;
    Decimal128 dec_sum{};
    Decimal128 dec_mn{};
    Decimal128 dec_mx{};
    bool has_dec = false;

    auto it = chunks_.lower_bound(first_chunk);
    for (; it != chunks_.end() && it->first <= last_chunk; ++it) {
        const uint64_t cid = it->first;
        const ColumnChunk& ch = *it->second;
        const uint64_t chunk_base = cid * CHUNK_ROWS;
        const size_t s = (cid == first_chunk) ? static_cast<size_t>(r0 - chunk_base) : 0;
        const size_t e = (cid == last_chunk) ? static_cast<size_t>(r1 - chunk_base + 1) : static_cast<size_t>(CHUNK_ROWS);
        if (s >= e) continue;

        if (schema.type == StrongType::Double) {
            simd::SimdAggResult part{};
            if (ch.is_full()) {
                if (avx2_ok) {
                    part = simd::avx2_agg_f64_dense(ch.f64.data() + s, e - s);
                    out.used_avx2 = true;
                } else {
                    part = simd::scalar_agg_f64_dense(ch.f64.data() + s, e - s);
                }
            } else {
                part = simd::agg_f64_masked(ch.f64.data(), ch.present_bits.data(), s, e);
            }
            if (part.count > 0) {
                sum += part.sum;
                mn = std::min(mn, part.min_val);
                mx = std::max(mx, part.max_val);
                count += part.count;
            }
        } else if (schema.type == StrongType::Int64) {
            simd::SimdAggResult part{};
            if (ch.is_full()) {
                if (avx2_ok) {
                    int64_t s64 = simd::avx2_sum_i64_dense(ch.i64.data() + s, e - s);
                    part = simd::scalar_agg_i64_dense(ch.i64.data() + s, e - s);
                    part.sum = static_cast<double>(s64);
                    out.used_avx2 = true;
                } else {
                    part = simd::scalar_agg_i64_dense(ch.i64.data() + s, e - s);
                }
            } else {
                part = simd::agg_i64_masked(ch.i64.data(), ch.present_bits.data(), s, e);
            }
            if (part.count > 0) {
                sum += part.sum;
                mn = std::min(mn, part.min_val);
                mx = std::max(mx, part.max_val);
                count += part.count;
            }
        } else if (schema.type == StrongType::Decimal128) {
            out.used_decimal = true;
            for (size_t i = s; i < e; ++i) {
                if (!ch.is_present(i)) continue;
                const Decimal128& v = ch.dec[i];
                auto next = dec_sum.checked_add(v);
                if (!next) { out.error = ErrorCode::Num; return out; } // Decimal128 overflow
                dec_sum = *next;
                if (!has_dec) {
                    dec_mn = v;
                    dec_mx = v;
                    has_dec = true;
                } else {
                    if (v < dec_mn) dec_mn = v;
                    if (v > dec_mx) dec_mx = v;
                }
                ++count;
            }
        } else if (schema.type == StrongType::Any) {
            for (size_t i = s; i < e; ++i) {
                if (!ch.is_present(i)) continue;
                const CellValue v = ch.any_get(i);
                if (!exact_here(v)) {
                    out.needs_general = true;
                    return out;
                }
                if (auto dv = v.as_double(); dv.has_value() && v.is_numeric()) {
                    sum += *dv;
                    mn = std::min(mn, *dv);
                    mx = std::max(mx, *dv);
                    ++count;
                }
            }
        }
    }

    // Include formula results and dynamic-array spill values whose row lies inside [r0, r1].
    // Every call used to collect pointers to all of them into a fresh vector; now a short range
    // looks its rows up and a long one walks the caches in place.
    bool stop = false;
    auto add_extra = [&](const CellValue& val) {
        if (val.is_error()) {
            out.error = val.error();
            stop = true;
            return;
        }
        if (!exact_here(val)) {
            out.needs_general = true;
            stop = true;
            return;
        }
        if (schema.type == StrongType::Decimal128 && val.as_decimal().has_value()) {
            out.used_decimal = true;
            Decimal128 dv = *val.as_decimal();
            auto next = dec_sum.checked_add(dv);
            if (!next) { out.error = ErrorCode::Num; stop = true; return; }
            dec_sum = *next;
            if (!has_dec) {
                dec_mn = dv;
                dec_mx = dv;
                has_dec = true;
            } else {
                if (dv < dec_mn) dec_mn = dv;
                if (dv > dec_mx) dec_mx = dv;
            }
            ++count;
        } else if (auto dv = val.as_double(); dv.has_value() && val.is_numeric()) {
            sum += *dv;
            mn = std::min(mn, *dv);
            mx = std::max(mx, *dv);
            ++count;
        }
    };
    const uint64_t span = r1 - r0 + 1;
    if (span != 0 && span <= computed_cache_.size() + spill_cache_.size()) {
        for (uint64_t row = r0; row <= r1 && !stop; ++row) {
            if (auto c = computed_cache_.find(row); c != computed_cache_.end()) add_extra(c->second);
            else if (auto sp = spill_cache_.find(row); sp != spill_cache_.end() && !has_real_cell(row)) add_extra(sp->second);
            if (row == UINT64_MAX) break;
        }
    } else {
        for (const auto& [row, val] : computed_cache_) {
            if (stop) break;
            if (row >= r0 && row <= r1) add_extra(val);
        }
        for (const auto& [row, val] : spill_cache_) {
            if (stop) break;
            if (row >= r0 && row <= r1 && !has_real_cell(row)) add_extra(val);
        }
    }
    if (stop) return out;

    if (out.used_decimal) {
        out.dec_sum = dec_sum;
        out.sum = dec_sum.to_double();
        out.min_val = has_dec ? dec_mn.to_double() : 0.0;
        out.max_val = has_dec ? dec_mx.to_double() : 0.0;
        out.dec_min = dec_mn;
        out.dec_max = dec_mx;
    } else if (count > 0) {
        out.sum = sum;
        out.min_val = mn;
        out.max_val = mx;
    }
    out.count = count;
    return out;
}

ColumnStats Column::compute_stats(uint64_t sheet_max_row) const {
    ColumnStats st;
    st.allocated_chunks = chunks_.size();
    st.memory_bytes = sizeof(*this);
    for (const auto& [_, ch] : chunks_) {
        st.non_empty_count += ch->non_empty_count;
        st.memory_bytes += ch->memory_bytes();
    }
    st.non_empty_count += formulas_.size() + encrypted_blobs_.size();
    st.memory_bytes += formulas_.size() * 64 + computed_cache_.size() * sizeof(CellValue);

    uint64_t span_rows = std::max(sheet_max_row, max_row_index() + 1);
    st.null_count = (span_rows > st.non_empty_count) ? (span_rows - st.non_empty_count) : 0;

    if (!schema.encrypted &&
        (schema.type == StrongType::Double || schema.type == StrongType::Int64 ||
         schema.type == StrongType::Decimal128 || schema.type == StrongType::Any)) {
        auto agg = aggregate_range(0, max_row_index(), true);
        if (agg.count > 0 && agg.error == ErrorCode::None) {
            st.min_val = agg.min_val;
            st.max_val = agg.max_val;
        }
    }
    return st;
}

uint64_t Column::max_row_index() const noexcept {
    uint64_t mx = 0;
    if (!chunks_.empty()) {
        const auto& last = *chunks_.rbegin();
        const uint64_t base = last.first * CHUNK_ROWS;
        const auto& bits = last.second->present_bits;
        for (int w = static_cast<int>(bits.size()) - 1; w >= 0; --w) {
            if (bits[static_cast<size_t>(w)] != 0) {
                unsigned high_bit = 63U - static_cast<unsigned>(std::countl_zero(bits[static_cast<size_t>(w)]));
                mx = std::max<uint64_t>(mx, base + static_cast<uint64_t>(w) * 64ULL + high_bit);
                break;
            }
        }
    }
    for (const auto& [r, _] : formulas_) mx = std::max(mx, r);
    for (const auto& [r, _] : encrypted_blobs_) mx = std::max(mx, r);
    return mx;
}

std::vector<uint64_t> Column::occupied_rows() const {
    std::vector<uint64_t> rows;
    for (const auto& [cid, ch] : chunks_) {
        const uint64_t base = cid * CHUNK_ROWS;
        for (size_t w = 0; w < ch->present_bits.size(); ++w) {
            uint64_t mask = ch->present_bits[w];
            while (mask != 0) {
                unsigned bit = static_cast<unsigned>(std::countr_zero(mask));
                rows.push_back(base + w * 64ULL + bit);
                mask &= (mask - 1ULL);
            }
        }
    }
    for (const auto& [r, _] : formulas_) rows.push_back(r);
    for (const auto& [r, _] : encrypted_blobs_) rows.push_back(r);
    std::sort(rows.begin(), rows.end());
    rows.erase(std::unique(rows.begin(), rows.end()), rows.end());
    return rows;
}

bool Column::insert_row(uint64_t at_row, std::string& out_error) {
    auto rows = occupied_rows();
    if (rows.size() > 250'000) {
        out_error = "Row insertion blocked on columns with >250,000 occupied rows";
        return false;
    }
    struct SavedEntry {
        uint64_t new_row;
        bool is_formula = false;
        bool is_enc = false;
        std::string formula;
        std::shared_ptr<const CompiledFormula> compiled;
        CellValue val;
        EncryptedCellBlob blob;
    };
    std::vector<SavedEntry> moved;
    for (uint64_t r : rows) {
        if (r < at_row) continue;
        SavedEntry se;
        se.new_row = r + 1;
        if (auto f = get_formula(r)) {
            se.is_formula = true;
            se.formula = *f;
            se.compiled = get_compiled_formula(r);
        } else if (const auto* b = get_encrypted_blob(r)) {
            se.is_enc = true;
            se.blob = *b;
        } else {
            se.val = get_raw_non_formula_value(r);
        }
        moved.push_back(std::move(se));
    }
    for (uint64_t r : rows) {
        if (r >= at_row) clear_cell(r);
    }
    for (auto& se : moved) {
        if (se.is_formula) set_formula(se.new_row, std::move(se.formula), std::move(se.compiled));
        else if (se.is_enc) set_encrypted_blob(se.new_row, std::move(se.blob));
        else set_value(se.new_row, se.val);
    }
    return true;
}

bool Column::delete_row(uint64_t at_row, std::string& out_error) {
    auto rows = occupied_rows();
    if (rows.size() > 250'000) {
        out_error = "Row deletion blocked on columns with >250,000 occupied rows";
        return false;
    }
    struct SavedEntry {
        uint64_t new_row;
        bool is_formula = false;
        bool is_enc = false;
        std::string formula;
        std::shared_ptr<const CompiledFormula> compiled;
        CellValue val;
        EncryptedCellBlob blob;
    };
    std::vector<SavedEntry> moved;
    for (uint64_t r : rows) {
        if (r <= at_row) continue;
        SavedEntry se;
        se.new_row = r - 1;
        if (auto f = get_formula(r)) {
            se.is_formula = true;
            se.formula = *f;
            se.compiled = get_compiled_formula(r);
        } else if (const auto* b = get_encrypted_blob(r)) {
            se.is_enc = true;
            se.blob = *b;
        } else {
            se.val = get_raw_non_formula_value(r);
        }
        moved.push_back(std::move(se));
    }
    for (uint64_t r : rows) {
        if (r >= at_row) clear_cell(r);
    }
    for (auto& se : moved) {
        if (se.is_formula) set_formula(se.new_row, std::move(se.formula), std::move(se.compiled));
        else if (se.is_enc) set_encrypted_blob(se.new_row, std::move(se.blob));
        else set_value(se.new_row, se.val);
    }
    return true;
}

bool Column::delete_rows(const std::vector<uint64_t>& rows_asc, std::string& out_error) {
    if (rows_asc.empty()) return true;
    auto rows = occupied_rows();
    if (rows.size() > 2'000'000) {
        out_error = "Row deletion blocked on columns with >2,000,000 occupied rows";
        return false;
    }
    struct SavedEntry {
        uint64_t new_row;
        bool is_formula = false;
        bool is_enc = false;
        std::string formula;
        std::shared_ptr<const CompiledFormula> compiled;
        CellValue val;
        EncryptedCellBlob blob;
    };
    const uint64_t first_deleted = rows_asc.front();
    std::vector<SavedEntry> moved;
    for (uint64_t r : rows) {
        if (r <= first_deleted) continue;
        const auto it = std::lower_bound(rows_asc.begin(), rows_asc.end(), r);
        if (it != rows_asc.end() && *it == r) continue; // deleted
        SavedEntry se;
        se.new_row = r - static_cast<uint64_t>(it - rows_asc.begin());
        if (auto f = get_formula(r)) {
            se.is_formula = true;
            se.formula = *f;
            se.compiled = get_compiled_formula(r);
        } else if (const auto* b = get_encrypted_blob(r)) {
            se.is_enc = true;
            se.blob = *b;
        } else {
            se.val = get_raw_non_formula_value(r);
        }
        moved.push_back(std::move(se));
    }
    for (uint64_t r : rows) {
        if (r >= first_deleted) clear_cell(r);
    }
    for (auto& se : moved) {
        if (se.is_formula) set_formula(se.new_row, std::move(se.formula), std::move(se.compiled));
        else if (se.is_enc) set_encrypted_blob(se.new_row, std::move(se.blob));
        else set_value(se.new_row, se.val);
    }
    return true;
}

size_t Column::memory_bytes() const noexcept {
    size_t mem = sizeof(*this);
    for (const auto& [_, ch] : chunks_) {
        mem += ch->memory_bytes() + 64;
    }
    for (const auto& [_, f] : formulas_) {
        mem += sizeof(uint64_t) + sizeof(std::string) + f.capacity() + 48;
    }
    mem += compiled_formulas_.size() * 256;
    mem += computed_cache_.size() * (sizeof(uint64_t) + sizeof(CellValue) + 32);
    mem += spill_cache_.size() * (sizeof(uint64_t) + sizeof(CellValue) + 32);
    for (const auto& [_, b] : encrypted_blobs_) {
        mem += b.nonce.size() + b.ciphertext.size() + b.tag.size() + 64;
    }
    return mem;
}

size_t Column::compact() {
    const size_t before = memory_bytes();
    for (auto it = chunks_.begin(); it != chunks_.end();) {
        if (it->second->non_empty_count == 0) {
            it = chunks_.erase(it);
        } else {
            ++it;
        }
    }
    if (formulas_.empty() && formulas_.bucket_count() > 16) {
        std::unordered_map<uint64_t, std::string>().swap(formulas_);
        std::unordered_map<uint64_t, std::shared_ptr<const CompiledFormula>>().swap(compiled_formulas_);
        std::unordered_map<uint64_t, CellValue>().swap(computed_cache_);
    } else if (formulas_.size() * 4 < formulas_.bucket_count() && formulas_.bucket_count() > 64) {
        std::unordered_map<uint64_t, std::string>(formulas_.begin(), formulas_.end()).swap(formulas_);
        std::unordered_map<uint64_t, std::shared_ptr<const CompiledFormula>>(compiled_formulas_.begin(), compiled_formulas_.end()).swap(compiled_formulas_);
        std::unordered_map<uint64_t, CellValue>(computed_cache_.begin(), computed_cache_.end()).swap(computed_cache_);
    }
    const size_t after = memory_bytes();
    return (before > after) ? (before - after) : 0;
}

void Column::for_each_chunk(const std::function<void(uint64_t chunk_id, const ColumnChunk&)>& fn) const {
    for (const auto& [cid, ch] : chunks_) {
        fn(cid, *ch);
    }
}

} // namespace aegis
