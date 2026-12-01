#pragma once

#include "core/simd_kernels.hpp"
#include "core/types.hpp"

#include <array>
#include <cstdint>
#include <map>
#include <functional>
#include <memory>
#include <span>
#include <string>
#include <unordered_map>
#include <vector>

namespace aegis {

struct CompiledFormula;

constexpr uint64_t CHUNK_ROWS = 4096;

enum class AggOp : uint8_t {
    Sum = 0,
    Avg,
    Min,
    Max,
    Count
};

struct EncryptedCellBlob {
    std::vector<uint8_t> nonce;      // 12 bytes for AES-256-GCM
    std::vector<uint8_t> ciphertext; // UTF-8 raw value bytes
    std::vector<uint8_t> tag;        // 16-byte GCM authentication tag
};

struct ColumnSchema {
    std::string name;
    StrongType type = StrongType::Any;
    Unit unit{};
    bool encrypted = false;
    std::string key_id;
    uint32_t width_px = 132;
    // Immutable random ID bound into each cell's AES-GCM AAD. Unlike the legacy
    // "sheet:column:row" AAD it survives renames, row inserts/deletes and sorting.
    // Empty on an encrypted column = legacy v1 AAD (migrated on first unlock).
    std::string enc_uid;

    // ---- Data contract (enforced on edits, imports and pastes; see core/schema_contract.hpp) ----
    bool not_null = false;      // blank values are rejected
    bool unique = false;        // no two non-blank values may be equal
    std::string regex_pattern;  // whole-value match (RegexLite syntax); empty = none
    std::string min_val;        // inclusive bound: Decimal128 for numbers, YYYY-MM-DD for dates
    std::string max_val;

    [[nodiscard]] bool has_contract() const noexcept {
        return not_null || unique || !regex_pattern.empty() || !min_val.empty() || !max_val.empty();
    }
};

// Generates a random 128-bit hex identifier (not secret; uniqueness only)
[[nodiscard]] std::string generate_column_uid();

struct ColumnStats {
    uint64_t non_empty_count = 0;
    uint64_t null_count = 0;
    uint64_t allocated_chunks = 0;
    size_t memory_bytes = 0;
    std::optional<double> min_val;
    std::optional<double> max_val;
};

struct RangeAggResult {
    double sum = 0.0;
    double min_val = 0.0;
    double max_val = 0.0;
    uint64_t count = 0;
    Decimal128 dec_sum{};
    bool used_decimal = false;
    bool used_avx2 = false;
    Unit unit{};
    ErrorCode error = ErrorCode::None;
    // Exact extremes of a Decimal128 column (min_val/max_val are only their double images)
    Decimal128 dec_min{};
    Decimal128 dec_max{};
    // The columnar summary cannot be exact for this slice (dates, values whose unit differs from
    // the column's, non-numeric column types): the caller must use the cell-by-cell function
    bool needs_general = false;
};

// Sparse 4096-row Columnar Chunk with SoA layout for SIMD vectorization
struct ColumnChunk {
    std::array<uint64_t, CHUNK_ROWS / 64> present_bits{};
    uint32_t non_empty_count = 0;

    // Only the buffer matching ColumnSchema::type is allocated
    std::vector<double> f64;
    std::vector<int64_t> i64;
    std::vector<Decimal128> dec;
    std::vector<std::string> str;
    std::vector<IsoDate> date;
    std::vector<uint8_t> bl;

    // Any-typed cells (every column of an imported Excel file) are kept compact: a 1-byte kind and an
    // 8-byte payload per row hold numbers, dates, booleans and errors; text lives in any_str and
    // anything else (values with a unit, Decimal128, ...) in any_obj, both allocated only when such a
    // value first appears in the chunk. A full CellValue per row was 88 bytes.
    enum class AnyKind : uint8_t { Empty = 0, Int, Double, Text, Date, Bool, Error, Object };
    std::vector<uint8_t> any_kind;
    std::vector<uint64_t> any_word;
    std::vector<std::string> any_str;
    std::vector<CellValue> any_obj;

    [[nodiscard]] CellValue any_get(size_t local) const;
    void any_set(size_t local, const CellValue& v);
    void any_clear(size_t local);

    explicit ColumnChunk(StrongType type);

    [[nodiscard]] bool is_present(size_t local_row) const noexcept {
        return (present_bits[local_row >> 6] & (1ULL << (local_row & 63))) != 0;
    }

    void set_present(size_t local_row, bool present) noexcept;

    [[nodiscard]] bool is_full() const noexcept {
        return non_empty_count == CHUNK_ROWS;
    }

    [[nodiscard]] size_t memory_bytes() const noexcept;
};

class Column {
public:
    ColumnSchema schema;

    Column() = default;
    explicit Column(ColumnSchema s) : schema(std::move(s)) {}
    Column(const Column&) = delete;
    Column& operator=(const Column&) = delete;
    Column(Column&&) noexcept = default;
    Column& operator=(Column&&) noexcept = default;
    ~Column() = default;

    // Deep copy (used for undo snapshots of structural edits)
    [[nodiscard]] Column clone() const;
    // Number of stored cells (values + formulas + encrypted blobs) without materialising row lists
    [[nodiscard]] uint64_t cell_count() const noexcept;

    // Value access (raw values stored in SoA chunks; computed formulas live in computed_cache)
    [[nodiscard]] bool has_formula(uint64_t row) const noexcept;
    [[nodiscard]] std::optional<std::string> get_formula(uint64_t row) const;
    [[nodiscard]] std::shared_ptr<const CompiledFormula> get_compiled_formula(uint64_t row) const;

    void set_value(uint64_t row, const CellValue& val);
    void set_formula(uint64_t row, std::string raw_formula, std::shared_ptr<const CompiledFormula> compiled);
    void set_computed_value(uint64_t row, const CellValue& val);
    void clear_cell(uint64_t row);

    [[nodiscard]] CellValue get_value(uint64_t row) const;
    [[nodiscard]] CellValue get_raw_non_formula_value(uint64_t row) const;

    // Dynamic-array spill values written by an anchor formula into neighbouring empty cells.
    // get_value() falls back to them; they are never persisted and never count as "occupied".
    void set_spill_value(uint64_t row, const CellValue& v) { spill_cache_[row] = v; }
    void clear_spill_value(uint64_t row) { spill_cache_.erase(row); }
    void clear_all_spills() { spill_cache_.clear(); }
    [[nodiscard]] bool has_spill(uint64_t row) const noexcept { return spill_cache_.count(row) > 0; }
    // True when a real cell (value, formula or ciphertext) exists - such a cell blocks a spill
    [[nodiscard]] bool has_real_cell(uint64_t row) const noexcept;

    // Encrypted cell storage
    void set_encrypted_blob(uint64_t row, EncryptedCellBlob blob);
    [[nodiscard]] const EncryptedCellBlob* get_encrypted_blob(uint64_t row) const noexcept;
    void clear_encrypted_blob(uint64_t row);
    [[nodiscard]] std::vector<uint64_t> encrypted_rows() const;

    // Fast bulk ingestion (breaks 1M row barrier cleanly in ms)
    void bulk_load_doubles(uint64_t start_row, std::span<const double> values);
    void bulk_load_ints(uint64_t start_row, std::span<const int64_t> values);

    // Visit numeric cells once, including current formula and spill results.
    void visit_numbers(uint64_t first, uint64_t last, const std::function<void(double)>& visit) const;

    // Columnar SIMD aggregation across [r0, r1] inclusive
    [[nodiscard]] RangeAggResult aggregate_range(uint64_t r0, uint64_t r1, bool use_avx2 = true) const;

    [[nodiscard]] ColumnStats compute_stats(uint64_t sheet_max_row) const;
    [[nodiscard]] size_t memory_bytes() const noexcept;
    size_t compact();
    void for_each_chunk(const std::function<void(uint64_t chunk_id, const ColumnChunk&)>& fn) const;
    [[nodiscard]] uint64_t max_row_index() const noexcept;
    [[nodiscard]] size_t chunk_count() const noexcept { return chunks_.size(); }

    // Iterates present non-formula rows in sorted chunk order
    [[nodiscard]] std::vector<uint64_t> occupied_rows() const;

    // Interactive row insertion / deletion (guarded for >250k occupied cells)
    bool insert_row(uint64_t at_row, std::string& out_error);
    bool delete_row(uint64_t at_row, std::string& out_error);
    // Removes several rows (sorted ascending, unique) in one pass over the occupied cells
    bool delete_rows(const std::vector<uint64_t>& rows_asc, std::string& out_error);

    [[nodiscard]] const std::unordered_map<uint64_t, std::string>& formulas_map() const noexcept { return formulas_; }
    [[nodiscard]] const std::unordered_map<uint64_t, EncryptedCellBlob>& encrypted_blobs_map() const noexcept { return encrypted_blobs_; }

private:
    std::map<uint64_t, std::unique_ptr<ColumnChunk>> chunks_;
    std::unordered_map<uint64_t, std::string> formulas_;
    std::unordered_map<uint64_t, std::shared_ptr<const CompiledFormula>> compiled_formulas_;
    std::unordered_map<uint64_t, CellValue> computed_cache_;
    std::unordered_map<uint64_t, EncryptedCellBlob> encrypted_blobs_;
    std::unordered_map<uint64_t, CellValue> spill_cache_;

    ColumnChunk& get_or_create_chunk(uint64_t chunk_id);
    [[nodiscard]] const ColumnChunk* find_chunk(uint64_t chunk_id) const noexcept;
    void prune_chunk_if_empty(uint64_t chunk_id);
};

} // namespace aegis
