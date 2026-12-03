#pragma once

#include <array>
#include <compare>
#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <variant>
#include <vector>

namespace aegis {

// ============================================================================
// Exact 128-bit Fixed-Scale Decimal (9 fractional digits, zero IEEE-754 drift)
// ============================================================================
struct Decimal128 {
    static constexpr uint64_t SCALE = 1'000'000'000ULL; // 10^9

    uint64_t lo = 0;
    uint64_t hi = 0;
    bool neg = false;

    constexpr Decimal128() = default;
    constexpr Decimal128(uint64_t lo_val, uint64_t hi_val, bool negative)
        : lo(lo_val), hi(hi_val), neg(negative && (lo_val != 0 || hi_val != 0)) {}

    [[nodiscard]] constexpr bool is_zero() const noexcept {
        return lo == 0 && hi == 0;
    }

    static Decimal128 from_int64(int64_t v);
    static std::optional<Decimal128> from_double(double v);
    static std::optional<Decimal128> parse(std::string_view s);
    static Decimal128 from_string(std::string_view s);

    [[nodiscard]] std::string to_string() const;
    [[nodiscard]] double to_double() const;

    [[nodiscard]] Decimal128 abs() const noexcept {
        return Decimal128{lo, hi, false};
    }

    [[nodiscard]] Decimal128 operator-() const noexcept {
        if (is_zero()) return *this;
        return Decimal128{lo, hi, !neg};
    }

    [[nodiscard]] bool operator==(const Decimal128& rhs) const noexcept {
        if (is_zero() && rhs.is_zero()) return true;
        return neg == rhs.neg && hi == rhs.hi && lo == rhs.lo;
    }

    [[nodiscard]] std::strong_ordering operator<=>(const Decimal128& rhs) const noexcept;

    [[nodiscard]] Decimal128 operator+(const Decimal128& rhs) const;
    [[nodiscard]] Decimal128 operator-(const Decimal128& rhs) const;
    [[nodiscard]] Decimal128 operator*(const Decimal128& rhs) const;
    [[nodiscard]] std::optional<Decimal128> checked_div(const Decimal128& rhs) const;
    // operator+ throws std::overflow_error past the 128-bit range; aggregations running on
    // recalculation worker threads use this instead and report the overflow as a value
    [[nodiscard]] std::optional<Decimal128> checked_add(const Decimal128& rhs) const noexcept;
    [[nodiscard]] Decimal128 operator/(const Decimal128& rhs) const;
};

// ============================================================================
// Strong Types & Error Codes
// ============================================================================
enum class StrongType : uint8_t {
    Any = 0,
    Int64,
    Double,
    Decimal128,
    String,
    IsoDate,
    Bool
};

[[nodiscard]] std::string_view to_string(StrongType t) noexcept;
[[nodiscard]] std::optional<StrongType> parse_strong_type(std::string_view s) noexcept;

enum class ErrorCode : uint8_t {
    None = 0,
    Ref,
    DivZero,
    UnitMismatch,
    Cycle,
    TypeError,
    ValueError,
    NameError,
    WasmTrap,
    WasmLimit,
    SecurityBlocked,
    NA,
    Num,
    Spill
};

[[nodiscard]] std::optional<ErrorCode> parse_error_literal(std::string_view s) noexcept;

[[nodiscard]] std::string_view to_string(ErrorCode e) noexcept;

// ============================================================================
// Physical & Currency Unit Dimensional Analysis
// ============================================================================
// ISO 4217 alphabetic code packed into 15 bits ('AAA' = 1 ... 'ZZZ' = 17576)
[[nodiscard]] constexpr uint16_t currency_key(char a, char b, char c) noexcept {
    return static_cast<uint16_t>(1 + (a - 'A') * 676 + (b - 'A') * 26 + (c - 'A'));
}

enum class CurrencyCode : uint16_t {
    None = 0,
    KRW = currency_key('K', 'R', 'W'),
    USD = currency_key('U', 'S', 'D'),
    EUR = currency_key('E', 'U', 'R'),
    JPY = currency_key('J', 'P', 'Y')
    // every other active ISO 4217 code is a valid value too (see parse_currency)
};

[[nodiscard]] std::string_view to_string(CurrencyCode c) noexcept;
// Accepts any active ISO 4217 code in upper case ("CHF", "GBP"); the original
// four (KRW, USD, EUR, JPY) are also accepted in any case for compatibility.
[[nodiscard]] std::optional<CurrencyCode> parse_currency(std::string_view s) noexcept;
// ISO 4217 minor units (KRW/JPY 0, USD 2, KWD 3); 2 when the code has none
[[nodiscard]] int currency_minor_units(CurrencyCode c) noexcept;
[[nodiscard]] std::vector<std::string_view> iso4217_codes();

struct Unit {
    int8_t mass = 0;         // kg
    int8_t length = 0;       // m
    int8_t time = 0;         // s
    int8_t temp = 0;         // K
    CurrencyCode currency = CurrencyCode::None;
    int8_t currency_exp = 0;
    double scale_to_base = 1.0;
    std::string symbol;

    [[nodiscard]] bool is_empty() const noexcept {
        return is_dimensionless() && symbol.empty() && scale_to_base == 1.0;
    }

    [[nodiscard]] bool is_dimensionless() const noexcept {
        return mass == 0 && length == 0 && time == 0 && temp == 0 && currency_exp == 0;
    }

    [[nodiscard]] bool is_percent() const noexcept {
        return is_dimensionless() && symbol == "%";
    }

    // Exactly one currency to the first power and nothing else (e.g. "USD", not "USD/h")
    [[nodiscard]] bool is_pure_currency() const noexcept {
        return mass == 0 && length == 0 && time == 0 && temp == 0 && currency_exp == 1 &&
               currency != CurrencyCode::None;
    }
    static Unit currency_unit(CurrencyCode c);

    [[nodiscard]] bool same_dimensions(const Unit& other) const noexcept;
    [[nodiscard]] bool is_compatible_for_add(const Unit& other) const noexcept;
    [[nodiscard]] double conversion_factor_to(const Unit& target) const noexcept;

    [[nodiscard]] std::optional<Unit> multiply(const Unit& rhs, double& out_numeric_factor) const;
    [[nodiscard]] std::optional<Unit> divide(const Unit& rhs, double& out_numeric_factor) const;

    [[nodiscard]] std::string to_string() const;
    static std::optional<Unit> parse(std::string_view s);

    bool operator==(const Unit& rhs) const noexcept {
        return same_dimensions(rhs) &&
               std::abs(scale_to_base - rhs.scale_to_base) <= 1e-12 &&
               symbol == rhs.symbol;
    }
};

// ============================================================================
// Strict ISO-8601 Date (YYYY-MM-DD only; never guesses "1-2" as a date)
// ============================================================================
struct IsoDate {
    int32_t year = 1970;
    uint8_t month = 1;
    uint8_t day = 1;
    // Time of day in whole seconds (0..86399), or -1 for a plain date. A value with a time is a
    // date-time: "2026-03-15 18:30" in cells, a fractional serial in Excel files.
    int32_t secs = -1;

    [[nodiscard]] bool has_time() const noexcept { return secs >= 0; }
    [[nodiscard]] IsoDate date_only() const noexcept { return IsoDate{year, month, day}; }
    // Days since 1970-01-01 including the time of day as a fraction
    [[nodiscard]] double to_days_fraction() const noexcept {
        return static_cast<double>(to_days()) + (secs > 0 ? secs / 86400.0 : 0.0);
    }
    // Date-time from a day number plus seconds (seconds may be negative or exceed a day)
    static IsoDate from_days_secs(int64_t days, int64_t secs) noexcept;

    static std::optional<IsoDate> parse(std::string_view s) noexcept;
    [[nodiscard]] std::string to_string() const;

    // Days since 1970-01-01 (proleptic Gregorian) for exact date arithmetic
    [[nodiscard]] int64_t to_days() const noexcept;
    static IsoDate from_days(int64_t days) noexcept;
    // Excel DATE() semantics: month/day overflow rolls into the next unit
    static std::optional<IsoDate> from_ymd(int64_t y, int64_t m, int64_t d) noexcept;

    // Excel 1900 date-system serial numbers (serial 1 = 1900-01-01, honours the 1900 leap-year quirk)
    [[nodiscard]] double to_excel_serial() const noexcept;
    static std::optional<IsoDate> from_excel_serial(double serial) noexcept;

    auto operator<=>(const IsoDate&) const noexcept = default;
    bool operator==(const IsoDate&) const noexcept = default;
};

// ============================================================================
// 64-bit Row Cell Coordinates (Breaks Excel's 1,048,576 Row Cap)
// ============================================================================
struct CellCoord {
    uint64_t row = 0; // 0-based
    uint32_t col = 0; // 0-based

    [[nodiscard]] std::string to_a1() const;
    static std::optional<CellCoord> from_a1(std::string_view s) noexcept;

    auto operator<=>(const CellCoord&) const noexcept = default;
    bool operator==(const CellCoord&) const noexcept = default;
};

struct CellCoordHash {
    size_t operator()(const CellCoord& c) const noexcept {
        uint64_t h = c.row * 0x9e3779b97f4a7c15ULL;
        h ^= static_cast<uint64_t>(c.col) + 0x9e3779b97f4a7c15ULL + (h << 6) + (h >> 2);
        return static_cast<size_t>(h);
    }
};

// ============================================================================
// Tagged CellValue Variant + Unit
// ============================================================================
struct ArrayValue;

struct CellValue {
    using Storage = std::variant<
        std::monostate,
        int64_t,
        double,
        Decimal128,
        std::string,
        IsoDate,
        bool,
        ErrorCode,
        std::shared_ptr<const ArrayValue> // dynamic-array intermediate (never stored in cells)
    >;

    Storage data{};
    Unit unit{};

    CellValue() = default;
    static CellValue empty() { return CellValue{}; }
    static CellValue from_int(int64_t v, Unit u = {}) {
        CellValue c;
        c.data = v;
        c.unit = std::move(u);
        return c;
    }
    static CellValue from_double(double v, Unit u = {}) {
        CellValue c;
        c.data = v;
        c.unit = std::move(u);
        return c;
    }
    static CellValue from_decimal(Decimal128 v, Unit u = {}) {
        CellValue c;
        c.data = v;
        c.unit = std::move(u);
        return c;
    }
    static CellValue from_string(std::string s) {
        CellValue c;
        c.data = std::move(s);
        return c;
    }
    static CellValue from_date(IsoDate d) {
        CellValue c;
        c.data = d;
        return c;
    }
    static CellValue from_bool(bool b) {
        CellValue c;
        c.data = b;
        return c;
    }
    static CellValue from_error(ErrorCode e) {
        CellValue c;
        c.data = e;
        return c;
    }

    [[nodiscard]] bool is_empty() const noexcept { return std::holds_alternative<std::monostate>(data); }
    [[nodiscard]] bool is_int() const noexcept { return std::holds_alternative<int64_t>(data); }
    [[nodiscard]] bool is_double() const noexcept { return std::holds_alternative<double>(data); }
    [[nodiscard]] bool is_decimal() const noexcept { return std::holds_alternative<Decimal128>(data); }
    [[nodiscard]] bool is_string() const noexcept { return std::holds_alternative<std::string>(data); }
    [[nodiscard]] bool is_date() const noexcept { return std::holds_alternative<IsoDate>(data); }
    [[nodiscard]] bool is_bool() const noexcept { return std::holds_alternative<bool>(data); }
    [[nodiscard]] bool is_error() const noexcept { return std::holds_alternative<ErrorCode>(data); }
    [[nodiscard]] bool is_numeric() const noexcept { return is_int() || is_double() || is_decimal(); }

    [[nodiscard]] ErrorCode error() const noexcept {
        return is_error() ? std::get<ErrorCode>(data) : ErrorCode::None;
    }

    [[nodiscard]] StrongType inferred_type() const noexcept;
    [[nodiscard]] std::optional<double> as_double() const noexcept;
    [[nodiscard]] std::optional<Decimal128> as_decimal() const noexcept;
    [[nodiscard]] std::string to_display_string(bool include_unit = true) const;
    [[nodiscard]] std::string to_raw_string() const;
    // Lossless text form used for persistence, undo and re-parsing (doubles round-trip exactly)
    [[nodiscard]] std::string to_storage_string(bool include_unit = true) const;
    // Excel-style text coercion used by & / CONCAT / TEXT (15 significant digits, no unit)
    [[nodiscard]] std::string to_text_value() const;

    [[nodiscard]] bool is_array() const noexcept { return std::holds_alternative<std::shared_ptr<const ArrayValue>>(data); }
    [[nodiscard]] const ArrayValue& array() const { return *std::get<std::shared_ptr<const ArrayValue>>(data); }
    static CellValue from_array(std::shared_ptr<const ArrayValue> a) {
        CellValue c;
        c.data = std::move(a);
        return c;
    }

    bool operator==(const CellValue& rhs) const noexcept {
        return data == rhs.data && unit == rhs.unit;
    }
};

// Row-major 2-D result of a dynamic-array expression (SORT, FILTER, A1:A5*2 ...)
struct ArrayValue {
    uint32_t rows = 0;
    uint32_t cols = 0;
    std::vector<CellValue> cells;

    [[nodiscard]] const CellValue& at(uint32_t r, uint32_t c) const { return cells[static_cast<size_t>(r) * cols + c]; }
    static std::shared_ptr<const ArrayValue> make(uint32_t r, uint32_t c, std::vector<CellValue> v) {
        auto a = std::make_shared<ArrayValue>();
        a->rows = r;
        a->cols = c;
        a->cells = std::move(v);
        return a;
    }
};

// Strict input parser preventing Excel's silent coercion bugs ("00123", "1-2").
struct ParseResult {
    bool ok = true;
    CellValue value{};
    std::string error_message;
};

[[nodiscard]] ParseResult parse_cell_input(std::string_view raw, StrongType type, const Unit& unit);
[[nodiscard]] std::string cell_input_text(const CellValue& value);

[[nodiscard]] ParseResult parse_strict_value(
    std::string_view raw,
    StrongType target_type,
    const Unit& col_unit = {});

// Helper for case-insensitive ASCII comparisons
[[nodiscard]] std::string ascii_upper(std::string_view s);
[[nodiscard]] std::string ascii_lower(std::string_view s);
[[nodiscard]] std::string_view trim_sv(std::string_view s) noexcept;

// Exact shortest round-trip formatting of a double in fixed notation (never uses exponents)
[[nodiscard]] std::string format_double_roundtrip(double v);

// UTF-8 helpers (Korean text must be counted / sliced by code point, not by byte)
[[nodiscard]] std::u32string utf8_to_u32(std::string_view s);
[[nodiscard]] std::string u32_to_utf8(std::u32string_view s);
[[nodiscard]] size_t utf8_length(std::string_view s) noexcept;
// A unit conversion factor as an exact Decimal128, or nullopt when 9 fraction digits cannot hold
// it (mm^4 -> m^4 is 1e-12, which would round to 0); callers then use double arithmetic or refuse.
[[nodiscard]] std::optional<Decimal128> exact_decimal_factor(double factor) noexcept;

// Strict RFC 3629 check: rejects truncated sequences, overlong forms, surrogates and code points > U+10FFFF
[[nodiscard]] bool is_valid_utf8(std::string_view s) noexcept;

// ============================================================================
// Cell Presentation Style (shared by Workbook, Scenario Branches, and 3-Way Merge)
// ============================================================================
enum class HAlign : uint8_t { General = 0, Left, Center, Right };

struct BorderPen {
    uint8_t pattern = 1; // SpreadsheetML border style, 1 = thin
    std::optional<uint32_t> rgb;
    auto operator<=>(const BorderPen&) const = default;
};

struct BorderFormat {
    uint8_t borders = 0; // left, right, top, bottom (bits 0..3)
    std::array<BorderPen, 4> pens{};
    auto operator<=>(const BorderFormat&) const = default;
};

struct CellStyle : BorderFormat {
    bool bold = false;
    bool italic = false;
    bool underline = false;
    std::optional<uint32_t> font_color; // 0xRRGGBB, nullopt = automatic
    std::optional<uint32_t> fill_color; // 0xRRGGBB, nullopt = no fill
    HAlign align = HAlign::General;
    std::string num_format;             // Excel-style pattern ("#,##0", "0.0%", "yyyy-mm-dd"), empty = General
    std::string font_name;
    int font_tenths = 0; // Point size in tenths, zero uses the grid default.
    bool wrap = false;                  // wrap text inside the cell (Excel "Wrap Text")

    [[nodiscard]] bool is_default() const noexcept {
        return !borders && !bold && !italic && !underline && !font_color && !fill_color && align == HAlign::General &&
               num_format.empty() && font_name.empty() && !font_tenths && !wrap;
    }
    bool operator==(const CellStyle&) const = default;
};

} // namespace aegis
